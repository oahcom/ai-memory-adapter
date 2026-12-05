//! JSON-over-stdio entrypoint for the MA contract v0.1 and v0.2.
//!
//! Invocation: `memory-stdio --db <path>`; `MA_SQLITE_PATH` is the fallback.
//!
//! Framing: the first complete JSON request line is the only request processed
//! by this invocation. A newline terminates the request; EOF also terminates a
//! final non-empty request line. The process responds without waiting for EOF.
//! Subsequent input is never processed. The client does not have to close stdin.
//! Exactly one JSON response line is written to stdout; diagnostics go to stderr.

use std::io::{BufRead, Cursor, Read, Write};

use ai_memory_adapter::{
    adapter::{AdapterError, MemoryAdapter, MemoryEntry, Query},
    capability::VerifiedCapability,
    context::CharBudget,
    storage::{
        compute_flat_v02_payload_digest, content_hash,
        sqlite::{lexical_score, tokenize},
        typed_memory::{
            StoreMemory, TypedMemoryError, TypedMemoryFilter, TypedScope, TypedStoreRequest,
        },
        FlatStoreStatus, SqliteStorage,
    },
};
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const CONTRACT_VERSION: &str = "0.1";
const CONTRACT_VERSION_V2: &str = "0.2";
/// Reserved metadata key that carries SO provenance (contract §7).
const PROVENANCE_KEY: &str = "_so_contract";
const SOURCE_TYPES: [&str; 4] = [
    "conversation",
    "user_instruction",
    "execution_result",
    "external_reference",
];
const DEFAULT_LIMIT: usize = 10;
const DEFAULT_THRESHOLD: f32 = 0.34;
const MAX_REQUEST_BYTES: usize = 65_536;
const MAX_CONTENT_BYTES: usize = 8_192;
const MAX_QUERY_BYTES: usize = 8_192;
const MAX_METADATA_PROPERTIES: usize = 128;
const MAX_RESULTS: usize = 50;
const MAX_RESPONSE_BYTES: usize = 65_536;
const MAX_REQUEST_ID_BYTES: usize = 128;
const MAX_JSON_DEPTH: usize = 64;
const MAX_TYPED_RESULTS: usize = 50;

struct Failure {
    code: &'static str,
    message: String,
}

impl Failure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let require_capability = capability_required();
    let capability_key_path = match capability_key_path() {
        Ok(path) => path,
        Err(message) => {
            eprintln!("memory-stdio: {message}");
            std::process::exit(2);
        }
    };

    let args: Vec<String> = std::env::args().skip(1).collect();
    let (audit_mode, args) = match args.split_first() {
        Some((first, rest)) if first == "audit" => (true, rest.to_vec()),
        _ => (false, args),
    };

    let db_path = match database_path(args) {
        Ok(path) => path,
        Err(message) => {
            eprintln!("memory-stdio: {message}");
            std::process::exit(2);
        }
    };

    if audit_mode {
        audit_command(&db_path).await;
        return;
    }

    let mut stdout = std::io::stdout().lock();
    let mut storage = None;

    let line = match read_request() {
        Ok(line) => line,
        Err(error) => {
            eprintln!("memory-stdio: stdin read failed: {error}");
            std::process::exit(1);
        }
    };

    let response = if line == "{\"__frame_too_large\":true}" {
        error_response(
            "",
            &Failure::new(
                "INVALID_REQUEST",
                "request exceeds the 65536-byte frame limit",
            ),
        )
    } else if line == "{\"__invalid_utf8\":true}" {
        error_response(
            "",
            &Failure::new("INVALID_REQUEST", "request frame must be valid UTF-8"),
        )
    } else if line.trim().is_empty() {
        error_response(
            "",
            &Failure::new("INVALID_REQUEST", "one request line is required"),
        )
    } else {
        match serde_json::from_str::<Value>(&line) {
            Ok(request) if !json_depth_within(&request, 1) => error_response(
                "",
                &Failure::new(
                    "INVALID_REQUEST",
                    format!("JSON nesting exceeds {MAX_JSON_DEPTH} levels"),
                ),
            ),
            Ok(request) => {
                handle(
                    request,
                    &db_path,
                    &mut storage,
                    capability_key_path.as_deref(),
                    require_capability,
                )
                .await
            }
            Err(error) => error_response(
                "",
                &Failure::new(
                    "INVALID_REQUEST",
                    format!("request is not valid JSON: {error}"),
                ),
            ),
        }
    };

    let response = if json_depth_within(&response, 1) {
        response
    } else {
        let version = response
            .get("contract_version")
            .and_then(Value::as_str)
            .unwrap_or(CONTRACT_VERSION);
        let request_id = response.get("request_id").cloned().unwrap_or(Value::Null);
        error_response_with_envelope(
            version,
            request_id,
            &Failure::new(
                "SERIALIZATION_ERROR",
                format!("response JSON nesting exceeds {MAX_JSON_DEPTH} levels"),
            ),
        )
    };

    let mut response_buffer = [0u8; MAX_RESPONSE_BYTES - 1];
    let response_len = {
        let mut cursor = Cursor::new(&mut response_buffer[..]);
        serde_json::to_writer(&mut cursor, &response)
            .ok()
            .map(|()| cursor.position() as usize)
    };
    let rendered = match response_len {
        Some(length) => response_buffer[..length].to_vec(),
        None => {
            let version = response
                .get("contract_version")
                .and_then(Value::as_str)
                .unwrap_or(CONTRACT_VERSION);
            let request_id = response.get("request_id").cloned().unwrap_or(Value::Null);
            let fallback = error_response_with_envelope(
                version,
                request_id,
                &Failure::new(
                    "SERIALIZATION_ERROR",
                    "response exceeds the 65536-byte protocol frame limit",
                ),
            );
            serde_json::to_vec(&fallback).expect("bounded error envelope serializes")
        }
    };

    if stdout
        .write_all(&rendered)
        .and_then(|()| stdout.write_all(b"\n"))
        .and_then(|()| stdout.flush())
        .is_err()
    {
        eprintln!("memory-stdio: stdout write failed");
        std::process::exit(2);
    }
}

fn json_depth_within(value: &Value, depth: usize) -> bool {
    if depth > MAX_JSON_DEPTH {
        return false;
    }
    match value {
        Value::Array(items) => items.iter().all(|item| json_depth_within(item, depth + 1)),
        Value::Object(object) => object
            .values()
            .all(|item| json_depth_within(item, depth + 1)),
        _ => true,
    }
}

fn read_request() -> std::io::Result<String> {
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let mut bytes = Vec::with_capacity(8_192);
    reader
        .by_ref()
        .take((MAX_REQUEST_BYTES + 1) as u64)
        .read_until(b'\n', &mut bytes)?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Ok(String::from("{\"__frame_too_large\":true}"));
    }
    Ok(match String::from_utf8(bytes) {
        Ok(line) => line,
        Err(_) => String::from("{\"__invalid_utf8\":true}"),
    })
}

fn capability_required() -> bool {
    let flag_enabled = std::env::args()
        .skip(1)
        .any(|arg| arg == "--require-capability");
    let env_enabled = std::env::var("MA_REQUIRE_CAPABILITY").is_ok_and(|value| value == "1");
    flag_enabled || env_enabled
}

fn capability_key_path() -> Result<Option<String>, String> {
    let mut args = std::env::args().skip(1);
    let mut from_flag = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--capability-key-file" => {
                from_flag =
                    Some(args.next().ok_or_else(|| {
                        "--capability-key-file requires a path argument".to_owned()
                    })?);
            }
            other if other.starts_with("--capability-key-file=") => {
                from_flag = Some(other["--capability-key-file=".len()..].to_owned());
            }
            _ => {}
        }
    }

    let path = match from_flag {
        Some(path) => Some(path),
        None => std::env::var("MA_CAPABILITY_KEY_FILE")
            .ok()
            .filter(|value| !value.trim().is_empty()),
    };

    Ok(path)
}

fn database_path(args: Vec<String>) -> Result<String, String> {
    let mut args = args.into_iter();
    let mut from_flag = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => {
                from_flag = Some(
                    args.next()
                        .ok_or_else(|| "--db requires a path argument".to_owned())?,
                );
            }
            other if other.starts_with("--db=") => {
                from_flag = Some(other["--db=".len()..].to_owned());
            }
            "--capability-key-file" => {
                let _ = args
                    .next()
                    .ok_or_else(|| "--capability-key-file requires a path argument".to_owned())?;
            }
            other if other.starts_with("--capability-key-file=") => {}
            "--require-capability" => {}
            other => return Err(format!("unrecognized argument: {other}")),
        }
    }

    let path = match from_flag {
        Some(path) => path,
        None => std::env::var("MA_SQLITE_PATH")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| "--db <path> is required (or set MA_SQLITE_PATH)".to_owned())?,
    };

    if !std::path::Path::new(&path).is_absolute() {
        return Err(format!("database path must be absolute: {path}"));
    }
    Ok(path)
}

fn error_response(request_id: &str, failure: &Failure) -> Value {
    error_response_with_envelope(
        CONTRACT_VERSION,
        Value::String(request_id.to_owned()),
        failure,
    )
}

async fn audit_command(db_path: &str) {
    let report = async {
        let pool = content_hash::open_read_only(db_path).await?;
        let report = content_hash::audit(&pool).await;
        pool.close().await;
        report
    }
    .await;

    let (line, code) = match report {
        Ok(report) => (
            json!({ "ok": report.is_clean(), "audit": report }).to_string(),
            if report.is_clean() { 0 } else { 1 },
        ),
        Err(error) => (
            json!({
                "ok": false,
                "error": { "code": "AUDIT_FAILED", "message": error.to_string() },
            })
            .to_string(),
            2,
        ),
    };

    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{line}").and_then(|()| stdout.flush());
    std::process::exit(code);
}

fn ok_response_with_envelope(version: &str, request_id: Value, result: Value) -> Value {
    json!({
        "contract_version": version,
        "request_id": request_id,
        "ok": true,
        "result": result,
    })
}

fn error_response_with_envelope(version: &str, request_id: Value, failure: &Failure) -> Value {
    json!({
        "contract_version": version,
        "request_id": request_id,
        "ok": false,
        "error": {
            "code": failure.code,
            "message": failure.message,
            "retryable": is_retryable(failure.code),
        },
    })
}

/// Only transient adapter transport failures are retryable.
fn is_retryable(code: &str) -> bool {
    matches!(code, "ADAPTER_UNAVAILABLE" | "ADAPTER_TIMEOUT")
}

#[path = "memory_stdio/dispatch.rs"]
mod dispatch;
#[path = "memory_stdio/v01.rs"]
mod v01;
#[path = "memory_stdio/v02.rs"]
mod v02;

pub(crate) use dispatch::*;
pub(crate) use v01::*;
pub(crate) use v02::*;

include!("memory_stdio/tests.rs");
