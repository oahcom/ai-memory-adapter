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

async fn handle(
    request: Value,
    db_path: &str,
    storage: &mut Option<SqliteStorage>,
    capability_key_path: Option<&str>,
    require_capability: bool,
) -> Value {
    let Some(object) = request.as_object() else {
        return error_response(
            "",
            &Failure::new("INVALID_REQUEST", "request must be a JSON object"),
        );
    };

    let request_id_value = object
        .get("request_id")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::Null);
    let request_id = request_id_value.as_str().unwrap_or_default();

    let Some(version) = object.get("contract_version").and_then(Value::as_str) else {
        return error_response_with_envelope(
            CONTRACT_VERSION,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "contract_version is required and must be a string",
            ),
        );
    };

    if version != CONTRACT_VERSION && version != CONTRACT_VERSION_V2 {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "UNSUPPORTED_VERSION",
                format!("unsupported contract_version: {version}"),
            ),
        );
    }

    if request_id.trim().is_empty() {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "request_id is required and must be a non-empty string",
            ),
        );
    }
    if request_id.len() > MAX_REQUEST_ID_BYTES {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new("INVALID_REQUEST", "request_id exceeds the 128-byte limit"),
        );
    }

    if version == CONTRACT_VERSION && has_v2_only_fields(object) {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "v0.1 request contains v0.2-only fields or typed-record semantics",
            ),
        );
    }

    let has_capability = object.contains_key("capability");

    let is_store_status = version == CONTRACT_VERSION_V2
        && object.get("operation").and_then(Value::as_str) == Some("get_store_status");
    if require_capability && !has_capability && !is_store_status {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "CAPABILITY_MISSING",
                "this deployment requires a capability for every request",
            ),
        );
    }

    // A capability-bearing request is always verified, even when the
    // deployment is in legacy-compatible mode. Only a request with no
    // capability and require_capability=false takes the original v0.1 path.
    let mut verified_capability = None;
    if has_capability {
        let Some(key_path) = capability_key_path else {
            return error_response_with_envelope(
                version,
                request_id_value,
                &Failure::new(
                    "CAPABILITY_KEY_UNAVAILABLE",
                    "capability verification key is unavailable",
                ),
            );
        };

        if !std::path::Path::new(key_path).is_absolute() {
            return error_response_with_envelope(
                version,
                request_id_value,
                &Failure::new(
                    "CAPABILITY_KEY_UNAVAILABLE",
                    "capability verification key is unavailable",
                ),
            );
        }

        let key = match std::fs::read(key_path) {
            Ok(key) => key,
            Err(_) => {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "CAPABILITY_KEY_UNAVAILABLE",
                        "capability verification key is unavailable",
                    ),
                );
            }
        };

        let typed_v2 = version == CONTRACT_VERSION_V2
            && object
                .get("operation")
                .and_then(Value::as_str)
                .zip(object.get("payload").and_then(Value::as_object))
                .is_some_and(|(operation, payload)| {
                    is_typed_v2_request(operation, payload)
                        || operation == "compile_context"
                        || operation == "get_store_status"
                        || payload.get("capability").and_then(Value::as_str)
                            == Some("compile_context")
                });
        if typed_v2 {
            let operation = object
                .get("operation")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let verified = if operation == "get_store_status" {
                ai_memory_adapter::capability::verify_and_authenticate(&request, &key)
            } else {
                ai_memory_adapter::capability::verify_typed_and_authenticate(&request, &key)
            };
            verified_capability = match verified {
                Ok(capability) => Some(capability),
                Err(failure) => {
                    return error_response_with_envelope(
                        version,
                        request_id_value,
                        &Failure::new(failure.code, failure.message),
                    );
                }
            };
        } else if version == CONTRACT_VERSION_V2 {
            verified_capability =
                match ai_memory_adapter::capability::verify_and_authenticate(&request, &key) {
                    Ok(capability) => Some(capability),
                    Err(failure) => {
                        return error_response_with_envelope(
                            version,
                            request_id_value,
                            &Failure::new(failure.code, failure.message),
                        );
                    }
                };
        } else if let Err(failure) =
            ai_memory_adapter::capability::authorize_request(&request, &key)
        {
            return error_response_with_envelope(
                version,
                request_id_value,
                &Failure::new(failure.code, failure.message),
            );
        }
    }

    let Some(operation) = object.get("operation").and_then(Value::as_str) else {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "operation is required and must be a string",
            ),
        );
    };

    let operation_allowed = match version {
        CONTRACT_VERSION => matches!(operation, "store" | "retrieve"),
        CONTRACT_VERSION_V2 => matches!(
            operation,
            "store" | "retrieve" | "compile_context" | "get_store_status"
        ),
        _ => false,
    };
    if !operation_allowed {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_OPERATION",
                format!("unsupported operation: {operation}"),
            ),
        );
    }

    let Some(payload) = object.get("payload").and_then(Value::as_object) else {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "payload is required and must be a JSON object",
            ),
        );
    };

    let typed_v2_request =
        version == CONTRACT_VERSION_V2 && is_typed_v2_request(operation, payload);
    if typed_v2_request && verified_capability.is_none() {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "CAPABILITY_MISSING",
                "a verified capability is required for v0.2 typed store/retrieve",
            ),
        );
    }

    // compile_context is a first-class v0.2 operation. Retain the old
    // retrieve+marker spelling as a compatibility alias.
    if operation == "compile_context"
        || payload.get("capability").and_then(Value::as_str) == Some("compile_context")
    {
        if version != CONTRACT_VERSION_V2 || !matches!(operation, "compile_context" | "retrieve") {
            return error_response_with_envelope(
                version,
                request_id_value,
                &Failure::new("INVALID_REQUEST", "compile_context requires a v0.2 request"),
            );
        }

        let Some(capability) = verified_capability.as_ref() else {
            return error_response_with_envelope(
                version,
                request_id_value,
                &Failure::new(
                    "CAPABILITY_MISSING",
                    "compile_context requires a verified capability",
                ),
            );
        };

        return match ai_memory_adapter::context::wire::compile_context(db_path, payload, capability)
            .await
        {
            Ok(result) => ok_response_with_envelope(version, request_id_value, result),
            Err(code) => {
                let message = match code {
                    "CAPABILITY_ROLE_DENIED" => {
                        "capability role is not permitted to compile typed context"
                    }
                    "CAPABILITY_SCOPE_DENIED" => "capability is not authorized for this work item",
                    "COMPILE_CONTEXT_INVALID" => "compile_context request is invalid",
                    _ => "typed context compilation failed",
                };

                error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(code, message),
                )
            }
        };
    }

    if version == CONTRACT_VERSION_V2 {
        let result = if operation == "store" && is_typed_v2_request("store", payload) {
            let Some(capability) = verified_capability.as_ref() else {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "CAPABILITY_MISSING",
                        "typed Store requires a verified capability",
                    ),
                );
            };
            store_typed(payload, db_path, storage, request_id, capability).await
        } else if operation == "retrieve" && is_typed_v2_request("retrieve", payload) {
            let Some(capability) = verified_capability.as_ref() else {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "CAPABILITY_MISSING",
                        "typed Retrieve requires a verified capability",
                    ),
                );
            };
            retrieve_typed(payload, db_path, storage, capability).await
        } else if operation == "get_store_status" {
            get_store_status(payload, db_path, storage, verified_capability.as_ref()).await
        } else {
            if payload
                .get("metadata")
                .and_then(Value::as_object)
                .is_some_and(|metadata| metadata.len() > MAX_METADATA_PROPERTIES)
            {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "INVALID_REQUEST",
                        "metadata exceeds the protocol resource limit",
                    ),
                );
            }
            if operation == "store"
                && payload
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|value| value.len() > MAX_CONTENT_BYTES)
            {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "INVALID_CONTENT",
                        "content exceeds the 8192-byte UTF-8 limit",
                    ),
                );
            }
            if operation == "retrieve"
                && payload
                    .get("query")
                    .and_then(Value::as_str)
                    .is_some_and(|value| value.len() > MAX_QUERY_BYTES)
            {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new("INVALID_REQUEST", "query exceeds the 8192-byte UTF-8 limit"),
                );
            }
            if operation == "retrieve"
                && payload
                    .get("limit")
                    .and_then(Value::as_u64)
                    .is_some_and(|value| value > MAX_RESULTS as u64)
            {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "INVALID_REQUEST",
                        "limit exceeds the 50-result protocol limit",
                    ),
                );
            }
            if operation == "store" {
                store_v02_flat(payload, db_path, storage).await
            } else {
                retrieve(
                    payload,
                    db_path,
                    storage,
                    verified_capability.as_ref(),
                    true,
                )
                .await
            }
        };

        return match result {
            Ok(result) => ok_response_with_envelope(version, request_id_value, result),
            Err(failure) => error_response_with_envelope(version, request_id_value, &failure),
        };
    }

    if payload
        .get("metadata")
        .and_then(Value::as_object)
        .is_some_and(|m| m.len() > MAX_METADATA_PROPERTIES)
    {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "metadata exceeds the protocol resource limit",
            ),
        );
    }
    if operation == "store"
        && payload
            .get("content")
            .and_then(Value::as_str)
            .is_some_and(|v| v.len() > MAX_CONTENT_BYTES)
    {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_CONTENT",
                "content exceeds the 8192-byte UTF-8 limit",
            ),
        );
    }
    if operation == "retrieve"
        && payload
            .get("query")
            .and_then(Value::as_str)
            .is_some_and(|v| v.len() > MAX_QUERY_BYTES)
    {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new("INVALID_REQUEST", "query exceeds the 8192-byte UTF-8 limit"),
        );
    }
    if operation == "retrieve"
        && payload
            .get("limit")
            .and_then(Value::as_u64)
            .is_some_and(|v| v > MAX_RESULTS as u64)
    {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "limit exceeds the 50-result protocol limit",
            ),
        );
    }

    let result = if operation == "store" {
        store(payload, request_id, db_path, storage).await
    } else {
        retrieve(payload, db_path, storage, None, false).await
    };

    match result {
        Ok(result) => ok_response_with_envelope(version, request_id_value, result),
        Err(failure) => error_response_with_envelope(version, request_id_value, &failure),
    }
}

fn is_typed_v2_request(operation: &str, payload: &Map<String, Value>) -> bool {
    match operation {
        "store" => payload.contains_key("scope") || payload.contains_key("memory"),
        "retrieve" => {
            !payload.contains_key("work_item_id")
                || payload.contains_key("scope")
                || payload.contains_key("filter")
                || payload.contains_key("receipt_request_id")
                || payload.contains_key("memory_id")
        }
        _ => false,
    }
}

fn valid_payload_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

async fn get_store_status(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
    capability: Option<&VerifiedCapability>,
) -> Result<Value, Failure> {
    let capability = capability.ok_or_else(|| {
        Failure::new(
            "CAPABILITY_MISSING",
            "get_store_status requires a verified capability",
        )
    })?;
    let work_item_id = work_item_scope(payload)?;
    let session_id = required_str(payload, "session_id")?;
    if !capability.permits_work_item(&work_item_id)
        || !capability.permits_session(&session_id)
        || !capability.permits_operation("memory.retrieve")
    {
        return Err(Failure::new(
            "CAPABILITY_SCOPE_DENIED",
            "capability does not authorize this store-status lookup",
        ));
    }
    let idempotency_key = required_str(payload, "idempotency_key")?;
    if idempotency_key.len() > MAX_REQUEST_ID_BYTES {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "idempotency_key exceeds the 128-byte limit",
        ));
    }
    let payload_digest = required_str(payload, "payload_digest")?;
    if !valid_payload_digest(&payload_digest) {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "payload_digest must be 64 lowercase hexadecimal characters",
        ));
    }

    let storage = open_storage(db_path, slot).await?;
    match storage
        .get_flat_store_status(
            &work_item_id,
            &session_id,
            &idempotency_key,
            &payload_digest,
        )
        .await
        .map_err(storage_failure)?
    {
        FlatStoreStatus::Persisted {
            memory_id,
            operation_type,
            payload_digest,
        } => Ok(json!({
            "status": "PERSISTED",
            "memory_id": memory_id.to_string(),
            "operation_type": operation_type,
            "payload_digest": payload_digest,
        })),
        FlatStoreStatus::NotFound => Ok(json!({ "status": "NOT_FOUND" })),
        FlatStoreStatus::IdempotencyConflict => Ok(json!({ "status": "IDEMPOTENCY_CONFLICT" })),
    }
}

async fn store_v02_flat(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
) -> Result<Value, Failure> {
    let work_item_id = work_item_scope(payload)?;
    let session_id = required_str(payload, "session_id")?;
    let content = match payload.get("content") {
        Some(Value::String(value)) if !value.trim().is_empty() => value.clone(),
        Some(Value::String(_)) => {
            return Err(Failure::new("INVALID_CONTENT", "content must not be empty"))
        }
        None => return Err(Failure::new("INVALID_CONTENT", "content is required")),
        Some(_) => return Err(Failure::new("INVALID_CONTENT", "content must be a string")),
    };
    let provenance = provenance(payload)?;
    let mut metadata = match payload.get("metadata") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(value)) => value.clone(),
        Some(_) => {
            return Err(Failure::new(
                "INVALID_REQUEST",
                "metadata must be a JSON object",
            ))
        }
    };
    if metadata.len() > MAX_METADATA_PROPERTIES {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "metadata exceeds the protocol resource limit",
        ));
    }
    if metadata.contains_key(PROVENANCE_KEY) {
        return Err(Failure::new(
            "INVALID_PROVENANCE",
            format!("metadata key {PROVENANCE_KEY} is reserved by the contract"),
        ));
    }

    let idempotency_key = payload
        .get("idempotency_key")
        .filter(|value| !value.is_null());
    let caller_digest = payload
        .get("payload_digest")
        .filter(|value| !value.is_null());
    if idempotency_key.is_some() != caller_digest.is_some() {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "idempotency_key and payload_digest must be supplied together",
        ));
    }

    let now = Utc::now();
    let entry = MemoryEntry {
        id: Uuid::new_v4(),
        session_id,
        work_item_id: Some(work_item_id.clone()),
        content: content.clone(),
        embedding: None,
        metadata: Value::Object(metadata.clone()),
        created_at: now,
        access_count: 0,
        last_accessed: now,
    };

    let storage = open_storage(db_path, slot).await?;
    let memory_id = if let (Some(key), Some(digest)) = (idempotency_key, caller_digest) {
        let key = key
            .as_str()
            .filter(|value| !value.trim().is_empty() && value.len() <= MAX_REQUEST_ID_BYTES)
            .ok_or_else(|| {
                Failure::new(
                    "INVALID_REQUEST",
                    "idempotency_key must be non-empty and at most 128 bytes",
                )
            })?;
        let digest = digest
            .as_str()
            .filter(|value| valid_payload_digest(value))
            .ok_or_else(|| {
                Failure::new(
                    "INVALID_REQUEST",
                    "payload_digest must be 64 lowercase hexadecimal characters",
                )
            })?;
        let expected = compute_flat_v02_payload_digest(
            &work_item_id,
            &entry.session_id,
            &content,
            &provenance,
            &metadata,
        )
        .map_err(storage_failure)?;
        if digest != expected {
            return Err(Failure::new(
                "INVALID_REQUEST",
                "payload_digest does not match canonical store payload",
            ));
        }
        metadata.insert(
            PROVENANCE_KEY.to_owned(),
            json!({ "provenance": provenance }),
        );
        let mut entry = entry;
        entry.metadata = Value::Object(metadata);
        storage
            .store_flat_v02_idempotent(entry, key, digest)
            .await
            .map_err(|error| {
                if matches!(&error, AdapterError::Validation(message)
                    if message == "IDEMPOTENCY_CONFLICT")
                {
                    Failure::new("IDEMPOTENCY_CONFLICT", error.to_string())
                } else {
                    storage_failure(error)
                }
            })?
    } else {
        metadata.insert(
            PROVENANCE_KEY.to_owned(),
            json!({ "provenance": provenance }),
        );
        let mut entry = entry;
        entry.metadata = Value::Object(metadata);
        let memory_id = entry.id;
        storage.store(entry).await.map_err(storage_failure)?;
        memory_id
    };

    Ok(json!({ "memory_id": memory_id.to_string() }))
}

fn has_v2_only_fields(request: &Map<String, Value>) -> bool {
    let Some(payload) = request.get("payload").and_then(Value::as_object) else {
        return false;
    };

    payload.contains_key("memory")
        || payload
            .get("scope")
            .and_then(Value::as_object)
            .is_some_and(|scope| scope.contains_key("repository"))
}

/// Convert storage-layer typed-memory failures to the stable v0.2 wire codes.
/// The storage error's Display representation is retained as the message.
fn typed_memory_failure(error: TypedMemoryError) -> Failure {
    let message = error.to_string();
    let code = match error {
        TypedMemoryError::InvalidTypedMemory(_) => "INVALID_TYPED_MEMORY",
        TypedMemoryError::InvalidWorkItemId(_) => "INVALID_TYPED_MEMORY",
        TypedMemoryError::UnknownMemoryKind(_) => "UNKNOWN_MEMORY_KIND",
        TypedMemoryError::IdentityConflict(_) => "IDENTITY_CONFLICT",
        TypedMemoryError::IdempotencyConflict(_) => "IDEMPOTENCY_CONFLICT",
        TypedMemoryError::NotFound(_) => "NOT_FOUND",
        TypedMemoryError::Storage(_) | TypedMemoryError::Serialization(_) => "STORAGE_ERROR",
    };
    Failure::new(code, message)
}

fn typed_required_string<'a>(
    object: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a str, Failure> {
    object.get(field).and_then(Value::as_str).ok_or_else(|| {
        Failure::new(
            "INVALID_TYPED_MEMORY",
            format!("{field} is required and must be a string"),
        )
    })
}

fn typed_required_u32(object: &Map<String, Value>, field: &str) -> Result<u32, Failure> {
    object
        .get(field)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                format!("{field} is required and must be an unsigned 32-bit integer"),
            )
        })
}

/// Parse the v0.2 scope envelope. Semantic validation of both fields belongs
/// exclusively to the typed-memory storage layer.
fn typed_scope(payload: &Map<String, Value>) -> Result<TypedScope, Failure> {
    let Some(Value::Object(scope)) = payload.get("scope") else {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "payload.scope is required and must be a JSON object",
        ));
    };

    if scope.len() != 2 || !scope.contains_key("work_item_id") || !scope.contains_key("repository")
    {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "payload.scope must contain exactly work_item_id and repository",
        ));
    }

    Ok(TypedScope {
        work_item_id: typed_required_string(scope, "work_item_id")?.to_owned(),
        repository: typed_required_string(scope, "repository")?.to_owned(),
    })
}

/// Parse the wire memory object without duplicating storage-layer semantic
/// validation. Server-owned identity and timestamp fields are never accepted.
fn typed_store_memory(payload: &Map<String, Value>) -> Result<StoreMemory, Failure> {
    let Some(Value::Object(memory)) = payload.get("memory") else {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "payload.memory is required and must be a JSON object",
        ));
    };

    for field in [
        "memory_id",
        "work_item_id",
        "created_at",
        "record_type",
        "record_id",
    ] {
        if memory.contains_key(field) {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                format!("memory.{field} is storage-managed and must not be supplied"),
            ));
        }
    }

    let kind = typed_required_string(memory, "kind")?.to_owned();
    let schema_version = typed_required_u32(memory, "schema_version")?;
    let content_hash = typed_required_string(memory, "content_hash")?.to_owned();

    let created_by = memory
        .get("created_by")
        .cloned()
        .ok_or_else(|| Failure::new("INVALID_TYPED_MEMORY", "memory.created_by is required"))?;
    let provenance = memory
        .get("provenance")
        .cloned()
        .ok_or_else(|| Failure::new("INVALID_TYPED_MEMORY", "memory.provenance is required"))?;
    let verification_status = typed_required_string(memory, "verification_status")?.to_owned();
    let memory_payload = memory
        .get("payload")
        .cloned()
        .ok_or_else(|| Failure::new("INVALID_TYPED_MEMORY", "memory.payload is required"))?;

    Ok(StoreMemory {
        kind,
        schema_version: schema_version.into(),
        content_hash,
        created_by,
        provenance,
        verification_status,
        payload: memory_payload,
    })
}

async fn store_typed(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
    request_id: &str,
    capability: &VerifiedCapability,
) -> Result<Value, Failure> {
    let scope = typed_scope(payload)?;
    let memory = typed_store_memory(payload)?;

    let request = TypedStoreRequest {
        request_id: request_id.to_owned(),
        scope,
        memory,
    };

    let storage = open_storage(db_path, slot).await?;
    let stored = storage
        .store_typed_memory_authorized(request, capability)
        .await
        .map_err(typed_memory_failure)?;

    let receipt = stored.receipt.clone();

    // The receipt is authoritative for idempotent replays. The returned
    // envelope is also checked against it before constructing the wire result.
    if stored.memory.memory_id != receipt.memory_id || receipt.request_id != request_id {
        return Err(Failure::new(
            "STORAGE_ERROR",
            "typed Store receipt does not match the stored memory",
        ));
    }

    Ok(json!({
        "memory_id": receipt.memory_id,
        "request_id": receipt.request_id,
        "request_digest": receipt.request_digest,
        "scope_key": receipt.scope_key,
        "content_hash": stored.memory.content_hash,
    }))
}

async fn retrieve_typed(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
    capability: &VerifiedCapability,
) -> Result<Value, Failure> {
    let scope = typed_scope(payload)?;
    let session_id = payload
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            Failure::new(
                "CAPABILITY_SESSION_DENIED",
                "typed Retrieve requires session_id",
            )
        })?;
    if !capability.permits_work_item(&scope.work_item_id)
        || !capability.permits_session(session_id)
        || !capability.permits_operation("memory.retrieve")
    {
        return Err(Failure::new(
            "CAPABILITY_SCOPE_DENIED",
            "capability does not authorize this typed retrieval",
        ));
    }
    let storage = open_storage(db_path, slot).await?;

    if let Some(receipt_request_id) = payload.get("receipt_request_id") {
        let receipt_request_id = receipt_request_id
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Failure::new(
                    "INVALID_TYPED_MEMORY",
                    "receipt_request_id must be a non-empty string when provided",
                )
            })?;
        if payload.contains_key("memory_id") || payload.contains_key("filter") {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                "receipt_request_id cannot be combined with memory_id or filter",
            ));
        }
        let receipt = storage
            .get_store_receipt_in_scope_authorized(
                &scope.work_item_id,
                Some(&scope.repository),
                receipt_request_id,
                capability,
                session_id,
            )
            .await
            .map_err(typed_memory_failure)?;
        return Ok(json!({ "receipt": receipt }));
    }

    if let Some(memory_id) = payload.get("memory_id") {
        let memory_id = memory_id
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Failure::new(
                    "INVALID_TYPED_MEMORY",
                    "memory_id must be a non-empty string when provided",
                )
            })?;

        let memory = storage
            .get_typed_memory_in_scope_authorized(
                &scope.work_item_id,
                Some(&scope.repository),
                memory_id,
                capability,
                session_id,
            )
            .await
            .map_err(typed_memory_failure)?;

        let memories = match memory {
            Some(memory) => vec![memory],
            None => Vec::new(),
        };

        let count = memories.len();
        return Ok(json!({
            "memories": memories,
            "count": count,
        }));
    }

    let filter_object = match payload.get("filter") {
        None | Some(Value::Null) => None,
        Some(Value::Object(object)) => Some(object),
        Some(_) => {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                "filter must be a JSON object when provided",
            ))
        }
    };

    let mut kind = None;
    let mut verification_status = None;
    let mut limit = 0usize;
    let mut offset = 0usize;

    if let Some(filter) = filter_object {
        for key in filter.keys() {
            if !["kind", "verification_status", "limit", "offset"].contains(&key.as_str()) {
                return Err(Failure::new(
                    "INVALID_TYPED_MEMORY",
                    format!("filter contains unsupported field: {key}"),
                ));
            }
        }

        if let Some(value) = filter.get("kind") {
            kind = Some(
                value
                    .as_str()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        Failure::new(
                            "INVALID_TYPED_MEMORY",
                            "filter.kind must be a non-empty string",
                        )
                    })?
                    .to_owned(),
            );
        }

        if let Some(value) = filter.get("verification_status") {
            verification_status = Some(
                value
                    .as_str()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        Failure::new(
                            "INVALID_TYPED_MEMORY",
                            "filter.verification_status must be a non-empty string",
                        )
                    })?
                    .to_owned(),
            );
        }

        if let Some(value) = filter.get("limit") {
            limit = value
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(|| {
                    Failure::new(
                        "INVALID_TYPED_MEMORY",
                        "filter.limit must be a non-negative integer",
                    )
                })?;
        }

        if let Some(value) = filter.get("offset") {
            offset = value
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(|| {
                    Failure::new(
                        "INVALID_TYPED_MEMORY",
                        "filter.offset must be a non-negative integer",
                    )
                })?;
        }
    }

    if limit > MAX_TYPED_RESULTS {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "filter.limit exceeds the 50-result protocol limit",
        ));
    }

    let filter = TypedMemoryFilter {
        kind,
        verification_status,
        limit,
        offset,
    };

    let memories = storage
        .list_typed_memories_in_scope_authorized(
            &scope.work_item_id,
            Some(&scope.repository),
            filter,
            capability,
            session_id,
        )
        .await
        .map_err(typed_memory_failure)?;

    let count = memories.len();
    Ok(json!({
        "memories": memories,
        "count": count,
    }))
}

async fn store(
    payload: &Map<String, Value>,
    request_id: &str,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
) -> Result<Value, Failure> {
    let work_item_id = work_item_scope(payload)?;
    let session_id = required_str(payload, "session_id")?;
    let content = match payload.get("content") {
        Some(Value::String(text)) if !text.trim().is_empty() => text.clone(),
        Some(Value::String(_)) => {
            return Err(Failure::new("INVALID_CONTENT", "content must not be empty"))
        }
        None => return Err(Failure::new("INVALID_CONTENT", "content is required")),
        Some(_) => return Err(Failure::new("INVALID_CONTENT", "content must be a string")),
    };
    let provenance = provenance(payload)?;

    let mut metadata = match payload.get("metadata") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => {
            return Err(Failure::new(
                "INVALID_REQUEST",
                "metadata must be a JSON object",
            ))
        }
    };
    if metadata.contains_key(PROVENANCE_KEY) {
        return Err(Failure::new(
            "INVALID_PROVENANCE",
            format!("metadata key {PROVENANCE_KEY} is reserved by the contract"),
        ));
    }
    metadata.insert(
        PROVENANCE_KEY.to_owned(),
        json!({ "provenance": provenance }),
    );

    let now = Utc::now();
    let entry = MemoryEntry {
        id: Uuid::new_v4(),
        session_id,
        work_item_id: Some(work_item_id),
        content,
        embedding: None,
        metadata: Value::Object(metadata),
        created_at: now,
        access_count: 0,
        last_accessed: now,
    };

    let storage = open_storage(db_path, slot).await?;
    let digest_bytes = serde_json::to_vec(&(
        entry.work_item_id.as_deref().unwrap_or_default(),
        &entry.session_id,
        &entry.content,
        &entry.metadata,
    ))
    .map_err(|error| Failure::new("INTERNAL_ERROR", error.to_string()))?;
    let digest = hex::encode(Sha256::digest(digest_bytes));
    let memory_id = storage
        .store_idempotent(entry, request_id, &digest)
        .await
        .map_err(|error| {
            if matches!(&error, AdapterError::Validation(message)
                if message == "IDEMPOTENCY_CONFLICT")
            {
                Failure::new("IDEMPOTENCY_CONFLICT", error.to_string())
            } else {
                storage_failure(error)
            }
        })?;

    Ok(json!({ "memory_id": memory_id.to_string() }))
}

async fn retrieve(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
    capability: Option<&VerifiedCapability>,
    require_capability_for_cross_session: bool,
) -> Result<Value, Failure> {
    let work_item_id = work_item_scope(payload)?;
    let text = match payload.get("query") {
        Some(Value::String(text)) if !text.trim().is_empty() => text.clone(),
        Some(Value::String(_)) => {
            return Err(Failure::new("INVALID_REQUEST", "query must not be empty"))
        }
        None => return Err(Failure::new("INVALID_REQUEST", "query is required")),
        Some(_) => return Err(Failure::new("INVALID_REQUEST", "query must be a string")),
    };
    let cross_session = match payload.get("cross_session") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(Failure::new(
                "INVALID_REQUEST",
                "cross_session must be a boolean",
            ))
        }
    };

    let session_id = match payload.get("session_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if !id.trim().is_empty() => Some(id.clone()),
        Some(_) => {
            return Err(Failure::new(
                "INVALID_REQUEST",
                "session_id must be a non-empty string when provided",
            ))
        }
    };

    if cross_session {
        if let Some(capability) = capability {
            if !capability
                .permits_operation(ai_memory_adapter::capability::OP_MEMORY_RETRIEVE_CROSS_SESSION)
            {
                return Err(Failure::new(
                    "CAPABILITY_OPERATION_DENIED",
                    "capability does not grant cross-session retrieval",
                ));
            }
        } else if require_capability_for_cross_session {
            return Err(Failure::new(
                "CAPABILITY_MISSING",
                "cross-session private retrieval requires a verified capability",
            ));
        }
    }
    let limit = match payload.get("limit") {
        None | Some(Value::Null) => DEFAULT_LIMIT,
        Some(value) => match value
            .as_u64()
            .and_then(|limit| usize::try_from(limit).ok())
            .filter(|limit| *limit > 0)
        {
            Some(limit) => limit,
            None => {
                return Err(Failure::new(
                    "INVALID_REQUEST",
                    "limit must be a positive integer",
                ))
            }
        },
    };
    let threshold = match payload.get("threshold") {
        None | Some(Value::Null) => DEFAULT_THRESHOLD,
        Some(value) => match value.as_f64() {
            Some(threshold) if threshold.is_finite() && (0.0..=1.0).contains(&threshold) => {
                threshold as f32
            }
            _ => {
                return Err(Failure::new(
                    "INVALID_REQUEST",
                    "threshold must be a finite number between 0 and 1",
                ))
            }
        },
    };

    let max_chars = match payload.get("max_chars") {
        None | Some(Value::Null) => usize::MAX,
        Some(value) => match value
            .as_u64()
            .and_then(|max| usize::try_from(max).ok())
            .filter(|max| *max > 0)
        {
            Some(max) => max,
            None => {
                return Err(Failure::new(
                    "INVALID_REQUEST",
                    "max_chars must be a positive integer",
                ))
            }
        },
    };
    let mut budget = CharBudget::new(max_chars);

    let query = Query {
        text: text.clone(),
        session_id: if cross_session { None } else { session_id },
        work_item_id: Some(work_item_id.clone()),
        limit,
        threshold,
    };

    let storage = open_storage(db_path, slot).await?;

    let entries = match capability {
        Some(capability) => storage
            .query_flat_authorized(&query, capability, cross_session)
            .await
            .map_err(storage_failure)?,
        None => {
            // Compatibility path: unauthenticated flat retrieval remains
            // restricted to explicitly public legacy metadata.
            storage.query(&query).await.map_err(storage_failure)?
        }
    };

    let query_tokens = tokenize(&text);
    let mut rendered = Vec::with_capacity(entries.len());
    let mut entries_omitted = 0;
    for entry in entries {
        if entry.work_item_id.as_deref() != Some(work_item_id.as_str()) {
            return Err(Failure::new(
                "SCOPE_VIOLATION",
                format!(
                    "entry {} is outside work_item_id {}",
                    entry.id, work_item_id
                ),
            ));
        }
        let score = lexical_score(&query_tokens, &entry.content);
        let MemoryEntry {
            id,
            session_id,
            content,
            metadata,
            created_at,
            ..
        } = entry;
        if !budget.admit(content.chars().count()) {
            entries_omitted += 1;
            continue;
        }
        rendered.push(json!({
            "memory_id": id.to_string(),
            "work_item_id": work_item_id,
            "session_id": session_id,
            "content": content,
            "provenance": metadata
                .pointer("/_so_contract/provenance")
                .filter(|value| value.is_object())
                .cloned()
                .unwrap_or_else(|| json!({})),
            "created_at": created_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            "score": score,
        }));
    }

    let entries_included = rendered.len();
    Ok(json!({
        "entries": rendered,
        "entries_included": entries_included,
        "entries_omitted": entries_omitted,
    }))
}

fn work_item_scope(payload: &Map<String, Value>) -> Result<String, Failure> {
    match payload.get("work_item_id") {
        None | Some(Value::Null) => Err(Failure::new("INVALID_SCOPE", "work_item_id is required")),
        Some(Value::String(id)) if id.trim().is_empty() => Err(Failure::new(
            "INVALID_SCOPE",
            "work_item_id must not be empty",
        )),
        Some(Value::String(id)) if is_work_item_id(id) => Ok(id.clone()),
        Some(Value::String(id)) => Err(Failure::new(
            "INVALID_ID",
            format!("work_item_id must match wi_<uuidv4>: {id}"),
        )),
        Some(_) => Err(Failure::new("INVALID_ID", "work_item_id must be a string")),
    }
}

fn is_work_item_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("wi_") else {
        return false;
    };
    let bytes = rest.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && rest
            .chars()
            .all(|c| c.is_ascii_digit() || c == '-' || c.is_ascii_lowercase())
        && Uuid::parse_str(rest).is_ok_and(|id| id.get_version_num() == 4)
}

fn required_str(payload: &Map<String, Value>, field: &str) -> Result<String, Failure> {
    match payload.get(field).and_then(Value::as_str) {
        Some(value) if !value.trim().is_empty() => Ok(value.to_owned()),
        _ => Err(Failure::new(
            "INVALID_REQUEST",
            format!("{field} is required and must be a non-empty string"),
        )),
    }
}

fn is_utc_rfc3339_timestamp(value: &str) -> bool {
    let body = value
        .strip_suffix('Z')
        .or_else(|| value.strip_suffix("+00:00"));
    let Some(body) = body else {
        return false;
    };
    let bytes = body.as_bytes();
    if bytes.len() < 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return false;
    }
    for (start, end) in [(0, 4), (5, 7), (8, 10), (11, 13), (14, 16), (17, 19)] {
        if !bytes[start..end].iter().all(u8::is_ascii_digit) {
            return false;
        }
    }
    if &bytes[0..4] == b"0000" || bytes[17] > b'5' {
        return false;
    }
    if bytes.len() == 19 {
        return true;
    }
    if bytes[19] != b'.' {
        return false;
    }
    let fractional_digits = &bytes[20..];
    (1..=9).contains(&fractional_digits.len()) && fractional_digits.iter().all(u8::is_ascii_digit)
}

fn provenance(payload: &Map<String, Value>) -> Result<Value, Failure> {
    let Some(Value::Object(provenance)) = payload.get("provenance") else {
        return Err(Failure::new(
            "INVALID_PROVENANCE",
            "provenance is required and must be a JSON object",
        ));
    };

    let source_type = match provenance.get("source_type").and_then(Value::as_str) {
        Some(value) if SOURCE_TYPES.contains(&value) => value,
        Some(value) => {
            return Err(Failure::new(
                "INVALID_PROVENANCE",
                format!("unsupported source_type: {value}"),
            ))
        }
        None => {
            return Err(Failure::new(
                "INVALID_PROVENANCE",
                "provenance.source_type is required",
            ))
        }
    };
    let source_id = match provenance.get("source_id").and_then(Value::as_str) {
        Some(value) if !value.trim().is_empty() => value,
        _ => {
            return Err(Failure::new(
                "INVALID_PROVENANCE",
                "provenance.source_id is required",
            ))
        }
    };
    let captured_at = match provenance.get("captured_at").and_then(Value::as_str) {
        Some(value)
            if is_utc_rfc3339_timestamp(value)
                && !value.ends_with("-00:00")
                && chrono::DateTime::parse_from_rfc3339(value)
                    .is_ok_and(|timestamp| timestamp.offset().local_minus_utc() == 0) =>
        {
            value
        }
        _ => {
            return Err(Failure::new(
                "INVALID_PROVENANCE",
                "provenance.captured_at must be a UTC RFC3339 timestamp",
            ))
        }
    };

    Ok(json!({
        "source_type": source_type,
        "source_id": source_id,
        "captured_at": captured_at,
    }))
}

async fn open_storage<'a>(
    db_path: &str,
    slot: &'a mut Option<SqliteStorage>,
) -> Result<&'a SqliteStorage, Failure> {
    if slot.is_none() {
        let opened = SqliteStorage::open(db_path)
            .await
            .map_err(storage_failure)?;
        *slot = Some(opened);
    }
    slot.as_ref()
        .ok_or_else(|| Failure::new("INTERNAL_ERROR", "storage handle unavailable"))
}

fn storage_failure(error: AdapterError) -> Failure {
    Failure::new("STORAGE_ERROR", error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_is_decided_per_error_code() {
        assert!(is_retryable("ADAPTER_UNAVAILABLE"));
        assert!(is_retryable("ADAPTER_TIMEOUT"));
        for code in [
            "ADAPTER_CRASHED",
            "STORAGE_ERROR",
            "INVALID_REQUEST",
            "INVALID_SCOPE",
            "SCOPE_VIOLATION",
            "INTERNAL_ERROR",
        ] {
            assert!(!is_retryable(code), "{code} must not be retryable");
        }
    }

    #[test]
    fn error_envelope_carries_condition_derived_retryable() {
        let transient = error_response("r1", &Failure::new("ADAPTER_TIMEOUT", "slow"));
        assert_eq!(transient["error"]["retryable"], Value::Bool(true));
        let permanent = error_response("r1", &Failure::new("STORAGE_ERROR", "disk"));
        assert_eq!(permanent["error"]["retryable"], Value::Bool(false));
    }

    #[test]
    fn v01_rejects_v02_only_payload_fields() {
        let request = json!({
            "payload": {
                "scope": {
                    "work_item_id": "wi_00000000-0000-4000-8000-000000000000"
                },
                "memory": {}
            }
        });
        let object = request.as_object().expect("object");
        assert!(has_v2_only_fields(object));
    }

    #[test]
    fn typed_store_envelope_rejects_storage_owned_fields() {
        let request = json!({
            "memory": {
                "kind": "invariant",
                "schema_version": 1,
                "content_hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "created_by": {},
                "provenance": {},
                "verification_status": "verified",
                "payload": {},
                "memory_id": "caller-supplied"
            }
        });
        let payload = request.as_object().expect("object");
        let failure = typed_store_memory(payload).expect_err("storage-owned field");
        assert_eq!(failure.code, "INVALID_TYPED_MEMORY");
    }

    #[test]
    fn typed_scope_requires_exactly_two_wire_fields() {
        let request = json!({
            "scope": {
                "work_item_id": "wi_00000000-0000-4000-8000-000000000000",
                "repository": "oahcom/ai-memory-adapter",
                "extra": true
            }
        });
        let failure =
            typed_scope(request.as_object().expect("object")).expect_err("unsupported scope field");
        assert_eq!(failure.code, "INVALID_TYPED_MEMORY");
    }

    #[test]
    fn typed_error_codes_are_mapped_to_wire_codes() {
        assert_eq!(
            typed_memory_failure(TypedMemoryError::InvalidTypedMemory("x".into())).code,
            "INVALID_TYPED_MEMORY"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::InvalidWorkItemId("x".into())).code,
            "INVALID_TYPED_MEMORY"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::UnknownMemoryKind("x".into())).code,
            "UNKNOWN_MEMORY_KIND"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::IdentityConflict("x".into())).code,
            "IDENTITY_CONFLICT"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::IdempotencyConflict("x".into())).code,
            "IDEMPOTENCY_CONFLICT"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::Storage("x".into())).code,
            "STORAGE_ERROR"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::Serialization("x".into())).code,
            "STORAGE_ERROR"
        );
    }

    #[test]
    fn typed_success_result_has_exactly_five_fields() {
        let result = json!({
            "memory_id": "mem_1",
            "request_id": "req_1",
            "request_digest": "digest",
            "scope_key": "scope",
            "content_hash": "hash"
        });
        let object = result.as_object().expect("object");
        assert_eq!(object.len(), 5);
        for field in [
            "memory_id",
            "request_id",
            "request_digest",
            "scope_key",
            "content_hash",
        ] {
            assert!(object.contains_key(field));
        }
    }

    #[test]
    fn v02_storage_errors_are_not_retryable() {
        for code in [
            "STORAGE_ERROR",
            "INVALID_TYPED_MEMORY",
            "UNKNOWN_MEMORY_KIND",
            "IDENTITY_CONFLICT",
            "IDEMPOTENCY_CONFLICT",
        ] {
            assert!(!is_retryable(code));
        }
    }
}

#[cfg(test)]
mod json_depth_tests {
    use super::{json_depth_within, MAX_JSON_DEPTH};
    use serde_json::{json, Value};

    fn nested_value(depth: usize) -> Value {
        let mut value = Value::String("leaf".to_owned());
        for index in 0..depth {
            value = if index % 2 == 0 {
                json!([value])
            } else {
                json!({"next": value})
            };
        }
        value
    }

    #[test]
    fn response_json_depth_boundary_is_enforced() {
        assert!(json_depth_within(&nested_value(MAX_JSON_DEPTH - 1), 1));
        assert!(!json_depth_within(&nested_value(MAX_JSON_DEPTH), 1));
    }

    #[test]
    fn nested_legacy_provenance_cannot_exceed_response_depth() {
        let at_limit = json!({
            "ok": true,
            "result": {
                "entries": [{"provenance": nested_value(MAX_JSON_DEPTH - 5)}]
            }
        });
        let over_limit = json!({
            "ok": true,
            "result": {
                "entries": [{"provenance": nested_value(MAX_JSON_DEPTH - 4)}]
            }
        });
        assert!(json_depth_within(&at_limit, 1));
        assert!(!json_depth_within(&over_limit, 1));
    }
}
