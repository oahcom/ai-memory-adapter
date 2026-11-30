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
    context::CharBudget,
    storage::{
        content_hash,
        sqlite::{lexical_score, tokenize},
        SqliteStorage,
    },
};
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Map, Value};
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
const TYPED_MEMORY_KINDS: [&str; 8] = [
    "invariant",
    "ruling",
    "open_finding",
    "attempt_record",
    "anti_pattern",
    "exact_anchor",
    "frozen_spec",
    "deterministic_check_output",
];
const TYPED_ACTOR_ROLES: [&str; 3] = ["coordinator", "implementer", "reviewer"];
const TYPED_PROVENANCE_SOURCE_TYPES: [&str; 4] =
    ["work_item", "conversation", "execution", "external"];
const TYPED_VERIFICATION_STATUSES: [&str; 3] = ["unverified", "verified", "rejected"];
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

/// A protocol-level failure, rendered as the contract error envelope.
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

    // `memory-stdio audit --db <path>` is a read-only integrity report; anything
    // else keeps the contract v0.1 request/response framing untouched.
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

    // Only the first request frame is read; a second request is never executed.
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

/// Enforce the shared SO/MA JSON structural depth ceiling before handling or
/// serializing a Value. The root container is depth one, matching the SO client.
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

/// Reads exactly one request frame.
///
/// A newline terminates the request. EOF also terminates a
/// final non-empty line. This function deliberately does not
/// wait for EOF after a complete newline-terminated request.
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

    // Deliberately do not validate or open the key path here.
    // Legacy v0.1 requests without capability must not depend on key setup.
    Ok(path)
}

/// Resolves the SQLite path: `--db <path>` wins, `MA_SQLITE_PATH` is the fallback.
///
/// The contract requires an absolute path so the working directory can never
/// silently decide where memory lands.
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

/// Read-only integrity audit: one JSON line on stdout, no migration, no write.
///
/// Exit codes: 0 clean, 1 integrity problems found, 2 the audit could not run.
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

fn error_response_for(version: &str, request_id: &str, failure: &Failure) -> Value {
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

/// Contract §11: retryability follows the actual error condition, not a blanket
/// rule. Only transient transport failures are retryable; a storage error is not
/// automatically retryable.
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

    let version_value = object.get("contract_version");
    let request_id_value = object
        .get("request_id")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::Null);
    let request_id = request_id_value.as_str().unwrap_or_default();

    let Some(version) = version_value.and_then(Value::as_str) else {
        return error_response_with_envelope(
            CONTRACT_VERSION,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "contract_version is required and must be a string",
            ),
        );
    };

    // Contract support is independent of capability-key configuration.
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

    // V2-OPS-03: reject v0.2-only typed fields before capability checks and
    // operation dispatch. The legacy path must never silently downgrade them.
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

    if require_capability && !has_capability {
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

        let authorization_request = if version == CONTRACT_VERSION_V2 {
            match v2_capability_request(&request) {
                Ok(request) => request,
                Err(failure) => {
                    return error_response_with_envelope(version, request_id_value, &failure);
                }
            }
        } else {
            request.clone()
        };

        if let Err(failure) =
            ai_memory_adapter::capability::authorize_request(&authorization_request, &key)
        {
            return error_response_with_envelope(
                version,
                request_id_value,
                &Failure::new(failure.code, failure.message),
            );
        }
    }

    if version == CONTRACT_VERSION_V2 {
        return handle_v2(request_id, object);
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
    if operation != "store" && operation != "retrieve" {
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

    if version == CONTRACT_VERSION_V2 {
        let result = if operation == "store" {
            validate_typed_store_payload(payload).map(|()| {
                Failure::new(
                    "STORAGE_ERROR",
                    "v0.2 typed Store persistence is unavailable in WI-01",
                )
            })
        } else {
            validate_typed_retrieve_payload(payload).map(|()| {
                Failure::new(
                    "STORAGE_ERROR",
                    "v0.2 typed Retrieve is unavailable in WI-01",
                )
            })
        };

        return match result {
            Ok(failure) => error_response_with_envelope(version, request_id_value, &failure),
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
        store(payload, db_path, storage).await
    } else {
        retrieve(payload, db_path, storage).await
    };

    match result {
        Ok(result) => ok_response_with_envelope(version, request_id_value, result),
        Err(failure) => error_response_with_envelope(version, request_id_value, &failure),
    }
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

fn validate_typed_store_payload(payload: &Map<String, Value>) -> Result<(), Failure> {
    validate_typed_scope(
        payload,
        "payload.scope is required and must be a JSON object",
    )?;

    let Some(Value::Object(memory)) = payload.get("memory") else {
        return Err(invalid_typed_memory(
            "typed memory is required and must be a JSON object",
        ));
    };

    require_exact_fields(
        memory,
        &[
            "kind",
            "schema_version",
            "content_hash",
            "created_by",
            "provenance",
            "verification_status",
            "payload",
        ],
        "typed memory",
    )?;

    let kind = memory.get("kind").and_then(Value::as_str).ok_or_else(|| {
        invalid_typed_memory("typed memory kind is required and must be a string")
    })?;
    if !TYPED_MEMORY_KINDS.contains(&kind) {
        return Err(Failure::new(
            "UNKNOWN_MEMORY_KIND",
            format!("unsupported typed memory kind: {kind}"),
        ));
    }

    if memory.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err(invalid_typed_memory(
            "typed memory schema_version must be 1",
        ));
    }

    match memory.get("content_hash").and_then(Value::as_str) {
        Some(hash)
            if hash.len() == 64
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) => {}
        _ => {
            return Err(invalid_typed_memory(
                "typed memory content_hash must be 64 lowercase hexadecimal characters",
            ))
        }
    }

    validate_typed_created_by(memory.get("created_by"))?;
    validate_typed_provenance(memory.get("provenance"))?;

    let verification_status = memory
        .get("verification_status")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            invalid_typed_memory(
                "typed memory verification_status is required and must be a string",
            )
        })?;
    if !TYPED_VERIFICATION_STATUSES.contains(&verification_status) {
        return Err(invalid_typed_memory(
            "typed memory verification_status is invalid",
        ));
    }

    if !memory.get("payload").is_some_and(Value::is_object) {
        return Err(invalid_typed_memory(
            "typed memory payload is required and must be a JSON object",
        ));
    }

    Ok(())
}

fn validate_typed_retrieve_payload(payload: &Map<String, Value>) -> Result<(), Failure> {
    validate_typed_scope(payload, "typed retrieve payload.scope is required")
}

fn validate_typed_scope(
    payload: &Map<String, Value>,
    missing_scope_message: &str,
) -> Result<(), Failure> {
    let Some(Value::Object(scope)) = payload.get("scope") else {
        return Err(invalid_typed_memory(missing_scope_message));
    };

    if scope
        .keys()
        .any(|key| key != "work_item_id" && key != "repository")
    {
        return Err(invalid_typed_memory(
            "payload.scope contains an unsupported field",
        ));
    }

    match scope.get("work_item_id") {
        Some(Value::String(id)) if is_work_item_id(id) => {}
        Some(Value::String(id)) if id.trim().is_empty() => {
            return Err(Failure::new(
                "INVALID_SCOPE",
                "work_item_id must not be empty",
            ))
        }
        Some(Value::String(id)) => {
            return Err(Failure::new(
                "INVALID_ID",
                format!("work_item_id must match wi_<uuidv4>: {id}"),
            ))
        }
        Some(_) => return Err(Failure::new("INVALID_ID", "work_item_id must be a string")),
        None => return Err(Failure::new("INVALID_SCOPE", "work_item_id is required")),
    }

    if let Some(repository) = scope.get("repository") {
        match repository.as_str() {
            Some(value)
                if !value.trim().is_empty()
                    && value.len() <= MAX_REQUEST_ID_BYTES
                    && value.is_ascii()
                    && !value.chars().any(char::is_whitespace) => {}
            _ => {
                return Err(invalid_typed_memory(
                    "payload.scope.repository must be a non-empty ASCII identifier",
                ))
            }
        }
    }

    Ok(())
}

fn validate_typed_created_by(value: Option<&Value>) -> Result<(), Failure> {
    let Some(Value::Object(created_by)) = value else {
        return Err(invalid_typed_memory(
            "typed memory created_by is required and must be a JSON object",
        ));
    };
    require_exact_fields(
        created_by,
        &["actor_id", "role", "session_id"],
        "typed memory created_by",
    )?;

    for field in ["actor_id", "session_id"] {
        if !created_by
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
        {
            return Err(invalid_typed_memory(format!(
                "typed memory created_by.{field} must be a non-empty string"
            )));
        }
    }

    let role = created_by
        .get("role")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_typed_memory("typed memory created_by.role is required"))?;
    if !TYPED_ACTOR_ROLES.contains(&role) {
        return Err(invalid_typed_memory(
            "typed memory created_by.role is invalid",
        ));
    }

    Ok(())
}

fn validate_typed_provenance(value: Option<&Value>) -> Result<(), Failure> {
    let Some(Value::Object(provenance)) = value else {
        return Err(invalid_typed_memory(
            "typed memory provenance is required and must be a JSON object",
        ));
    };
    require_exact_fields(
        provenance,
        &["source_type", "source_id", "captured_at"],
        "typed memory provenance",
    )?;

    let source_type = provenance
        .get("source_type")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_typed_memory("typed memory provenance.source_type is required"))?;
    if !TYPED_PROVENANCE_SOURCE_TYPES.contains(&source_type) {
        return Err(invalid_typed_memory(
            "typed memory provenance.source_type is invalid",
        ));
    }

    if !provenance
        .get("source_id")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
    {
        return Err(invalid_typed_memory(
            "typed memory provenance.source_id must be a non-empty string",
        ));
    }

    let captured_at = provenance
        .get("captured_at")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_typed_memory("typed memory provenance.captured_at is required"))?;
    if !is_utc_rfc3339_timestamp(captured_at)
        || captured_at.ends_with("-00:00")
        || !chrono::DateTime::parse_from_rfc3339(captured_at)
            .is_ok_and(|timestamp| timestamp.offset().local_minus_utc() == 0)
    {
        return Err(invalid_typed_memory(
            "typed memory provenance.captured_at must be a UTC RFC3339 timestamp",
        ));
    }

    Ok(())
}

fn require_exact_fields(
    object: &Map<String, Value>,
    expected: &[&str],
    label: &str,
) -> Result<(), Failure> {
    if object.len() != expected.len() || object.keys().any(|key| !expected.contains(&key.as_str()))
    {
        return Err(invalid_typed_memory(format!(
            "{label} must contain exactly the required fields"
        )));
    }
    Ok(())
}

fn invalid_typed_memory(message: impl Into<String>) -> Failure {
    Failure::new("INVALID_TYPED_MEMORY", message)
}

async fn store(
    payload: &Map<String, Value>,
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

    // request_id and payload_digest are an optional pair.
    // A partial pair is rejected before opening or writing to storage.
    let idempotency = match (payload.get("request_id"), payload.get("payload_digest")) {
        (None, None) => None,
        (Some(Value::String(request_id)), Some(Value::String(payload_digest))) => {
            Some((request_id.as_str(), payload_digest.as_str()))
        }
        _ => {
            return Err(Failure::new(
                "INVALID_REQUEST",
                "request_id and payload_digest must be supplied together as strings",
            ))
        }
    };

    let storage = open_storage(db_path, slot).await?;

    let memory_id = match idempotency {
        None => storage.store(entry).await.map_err(storage_failure)?,
        Some((request_id, payload_digest)) => storage
            .store_idempotent(entry, request_id, payload_digest)
            .await
            .map_err(|error| match error {
                AdapterError::Validation(message) if message == "IDEMPOTENCY_CONFLICT" => {
                    Failure::new(
                        "IDEMPOTENCY_CONFLICT",
                        "request_id is already bound to a different scope or payload_digest",
                    )
                }
                other => storage_failure(other),
            })?,
    };

    Ok(json!({
        "memory_id": memory_id.to_string()
    }))
}

async fn retrieve(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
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
    // Contract §9: session_id is optional, and an absent session_id means
    // cross-Session retrieval inside the WorkItem. A present session_id therefore
    // narrows retrieval to that Session. (The §10 example is internally
    // inconsistent on this point; §9 prose, the SO client template and the
    // required "Session filter" test all agree on narrowing.)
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

    // Optional output budget. Absent means "no truncation", which is exactly the
    // pre-budget behaviour, so existing callers keep their results. Charging goes
    // through the same `CharBudget` as context assembly so both agree on what fits.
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
        session_id,
        work_item_id: Some(work_item_id.clone()),
        limit,
        threshold,
    };

    let storage = open_storage(db_path, slot).await?;
    let entries = storage.query(&query).await.map_err(storage_failure)?;

    let query_tokens = tokenize(&text);
    let mut rendered = Vec::with_capacity(entries.len());
    let mut entries_omitted = 0;
    for entry in entries {
        // Fail closed: never return an entry that escaped the requested scope.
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
        // Budget is measured on returned content characters, not on JSON bytes.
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
                // Contract §10: `provenance` is an object. A record written
                // outside this binary carries no SO provenance; `{}` keeps the
                // field's shape instead of leaking a `null`.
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

/// Contract §3 fixes one canonical form: `wi_<UUIDv4>` in lowercase hyphenated
/// 8-4-4-4-12 notation. `Uuid::parse_str` alone is too permissive — it also
/// accepts braced, `urn:uuid:`-prefixed, uppercase and unhyphenated input.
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
    // Python datetime (the SO client representation) supports years 1..9999
    // and seconds 00..59, but not year zero or leap-second 60.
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
                "scope": {"work_item_id": "wi_00000000-0000-4000-8000-000000000000"},
                "memory": {}
            }
        });
        let object = request.as_object().expect("object");
        assert!(has_v2_only_fields(object));
    }

    #[test]
    fn typed_memory_hash_requires_lowercase_sha256_hex_shape() {
        let valid = json!({
            "scope": {
                "work_item_id": "wi_00000000-0000-4000-8000-000000000000"
            },
            "memory": {
                "kind": "invariant",
                "schema_version": 1,
                "content_hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "created_by": {
                    "actor_id": "actor",
                    "role": "reviewer",
                    "session_id": "session"
                },
                "provenance": {
                    "source_type": "work_item",
                    "source_id": "wi_00000000-0000-4000-8000-000000000000",
                    "captured_at": "2026-11-30T10:00:00Z"
                },
                "verification_status": "verified",
                "payload": {}
            }
        });
        let payload = valid.as_object().expect("object");
        assert!(validate_typed_store_payload(payload).is_ok());

        let mut invalid = valid.clone();
        invalid["memory"]["content_hash"] = json!("A");
        let payload = invalid.as_object().expect("object");
        let failure = validate_typed_store_payload(payload).expect_err("invalid hash");
        assert_eq!(failure.code, "INVALID_TYPED_MEMORY");
        assert_eq!(
            failure.message,
            "typed memory content_hash must be 64 lowercase hexadecimal characters"
        );
    }

    #[test]
    fn typed_memory_rejects_unknown_kind_separately() {
        let request = json!({
            "scope": {
                "work_item_id": "wi_00000000-0000-4000-8000-000000000000"
            },
            "memory": {
                "kind": "unknown",
                "schema_version": 1,
                "content_hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "created_by": {
                    "actor_id": "actor",
                    "role": "reviewer",
                    "session_id": "session"
                },
                "provenance": {
                    "source_type": "work_item",
                    "source_id": "source",
                    "captured_at": "2026-11-30T10:00:00Z"
                },
                "verification_status": "verified",
                "payload": {}
            }
        });
        let failure = validate_typed_store_payload(request.as_object().expect("object"))
            .expect_err("unknown kind");
        assert_eq!(failure.code, "UNKNOWN_MEMORY_KIND");
    }

    #[test]
    fn v02_storage_unavailable_errors_are_not_retryable() {
        let store = error_response_with_envelope(
            CONTRACT_VERSION_V2,
            json!("store-1"),
            &Failure::new(
                "STORAGE_ERROR",
                "v0.2 typed Store persistence is unavailable in WI-01",
            ),
        );
        let retrieve = error_response_with_envelope(
            CONTRACT_VERSION_V2,
            json!("retrieve-1"),
            &Failure::new(
                "STORAGE_ERROR",
                "v0.2 typed Retrieve is unavailable in WI-01",
            ),
        );

        assert_eq!(store["contract_version"], CONTRACT_VERSION_V2);
        assert_eq!(store["error"]["retryable"], Value::Bool(false));
        assert_eq!(retrieve["contract_version"], CONTRACT_VERSION_V2);
        assert_eq!(retrieve["error"]["retryable"], Value::Bool(false));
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

fn v2_capability_request(request: &Value) -> Result<Value, Failure> {
    let mut authorized = request.clone();

    let payload = authorized
        .get_mut("payload")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            Failure::new(
                "INVALID_REQUEST",
                "payload is required and must be a JSON object",
            )
        })?;

    let scope = payload
        .get("scope")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Failure::new(
                "CAPABILITY_SCOPE_DENIED",
                "payload.scope.work_item_id is required",
            )
        })?;

    let work_item_id = scope
        .get("work_item_id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            Failure::new(
                "CAPABILITY_SCOPE_DENIED",
                "payload.scope.work_item_id is required",
            )
        })?
        .to_owned();

    let memory = payload
        .get("memory")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Failure::new(
                "CAPABILITY_SESSION_DENIED",
                "payload.memory.created_by.session_id is required",
            )
        })?;

    let session_id = memory
        .get("created_by")
        .and_then(Value::as_object)
        .and_then(|created_by| created_by.get("session_id"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            Failure::new(
                "CAPABILITY_SESSION_DENIED",
                "payload.memory.created_by.session_id is required",
            )
        })?
        .to_owned();

    payload.insert("work_item_id".to_owned(), Value::String(work_item_id));
    payload.insert("session_id".to_owned(), Value::String(session_id));

    Ok(authorized)
}

fn valid_v2_timestamp(value: &str) -> bool {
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

    if bytes.len() > 19 {
        if bytes[19] != b'.' {
            return false;
        }

        let fraction = &bytes[20..];
        if !(1..=9).contains(&fraction.len()) || !fraction.iter().all(u8::is_ascii_digit) {
            return false;
        }
    }

    chrono::DateTime::parse_from_rfc3339(value)
        .is_ok_and(|timestamp| timestamp.offset().local_minus_utc() == 0)
}

fn is_lower_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_v2_typed_store(payload: &Map<String, Value>) -> Result<(), Failure> {
    let scope = payload
        .get("scope")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                "payload.scope must be a JSON object",
            )
        })?;

    let scope_work_item_id = scope
        .get("work_item_id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                "payload.scope.work_item_id is required",
            )
        })?;

    if scope
        .get("repository")
        .and_then(Value::as_str)
        .is_none_or(|value| value.trim().is_empty())
    {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "payload.scope.repository is required",
        ));
    }

    let memory = payload
        .get("memory")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                "payload.memory must be a JSON object",
            )
        })?;

    let required_string = |field: &str| -> Result<&str, Failure> {
        memory
            .get(field)
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Failure::new(
                    "INVALID_TYPED_MEMORY",
                    format!("memory.{field} is required and must be a non-empty string"),
                )
            })
    };

    let memory_id = required_string("memory_id")?;
    if Uuid::parse_str(memory_id).is_err() {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "memory.memory_id must be a UUID",
        ));
    }

    let work_item_id = required_string("work_item_id")?;
    if work_item_id != scope_work_item_id {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "memory.work_item_id must equal payload.scope.work_item_id",
        ));
    }

    let kind = required_string("kind")?;
    if !matches!(
        kind,
        "invariant"
            | "ruling"
            | "open_finding"
            | "attempt_record"
            | "anti_pattern"
            | "frozen_spec"
            | "deterministic_check_output"
    ) {
        return Err(Failure::new(
            "UNKNOWN_MEMORY_KIND",
            format!("unsupported typed-memory kind: {kind}"),
        ));
    }

    match memory.get("schema_version").and_then(Value::as_u64) {
        Some(1) => {}
        _ => {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                "memory.schema_version must be the integer 1",
            ))
        }
    }

    let content_hash = required_string("content_hash")?;
    if !is_lower_hex_64(content_hash) {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "memory.content_hash must be 64 lowercase hexadecimal characters",
        ));
    }

    let created_at = required_string("created_at")?;
    if !valid_v2_timestamp(created_at) {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "memory.created_at must be a UTC RFC3339 timestamp",
        ));
    }

    let created_by = memory
        .get("created_by")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                "memory.created_by must be a JSON object",
            )
        })?;

    for field in ["actor_id", "role", "session_id"] {
        if created_by
            .get(field)
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                format!("memory.created_by.{field} is required"),
            ));
        }
    }

    let provenance = memory
        .get("provenance")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                "memory.provenance must be a JSON object",
            )
        })?;

    for field in ["source_type", "source_id"] {
        if provenance
            .get(field)
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                format!("memory.provenance.{field} is required"),
            ));
        }
    }

    let captured_at = provenance
        .get("captured_at")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                "memory.provenance.captured_at is required",
            )
        })?;

    if !valid_v2_timestamp(captured_at) {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "memory.provenance.captured_at must be a UTC RFC3339 timestamp",
        ));
    }

    if memory
        .get("verification_status")
        .and_then(Value::as_str)
        .is_none_or(|value| value.trim().is_empty())
    {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "memory.verification_status is required",
        ));
    }

    if !memory.get("payload").is_some_and(Value::is_object) {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "memory.payload must be a JSON object",
        ));
    }

    Ok(())
}

fn handle_v2(request_id: &str, object: &Map<String, Value>) -> Value {
    let version = CONTRACT_VERSION_V2;

    let Some(operation) = object.get("operation").and_then(Value::as_str) else {
        return error_response_for(
            version,
            request_id,
            &Failure::new(
                "INVALID_REQUEST",
                "operation is required and must be a string",
            ),
        );
    };

    if operation != "store" && operation != "retrieve" {
        return error_response_for(
            version,
            request_id,
            &Failure::new(
                "INVALID_OPERATION",
                format!("unsupported operation: {operation}"),
            ),
        );
    }

    let Some(payload) = object.get("payload").and_then(Value::as_object) else {
        return error_response_for(
            version,
            request_id,
            &Failure::new(
                "INVALID_REQUEST",
                "payload is required and must be a JSON object",
            ),
        );
    };

    if operation == "store" {
        if let Err(failure) = validate_v2_typed_store(payload) {
            return error_response_for(version, request_id, &failure);
        }

        return error_response_for(
            version,
            request_id,
            &Failure::new(
                "V2_STORAGE_NOT_READY",
                "v0.2 typed-memory storage is not implemented; no record was persisted",
            ),
        );
    }

    error_response_for(
        version,
        request_id,
        &Failure::new(
            "V2_STORAGE_NOT_READY",
            "v0.2 typed-memory retrieval is not implemented",
        ),
    )
}
