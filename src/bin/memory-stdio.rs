//! JSON-over-stdio entrypoint for MA contract v0.1 and v0.2.
//!
//! Invocation: `memory-stdio --db <path>`; `MA_SQLITE_PATH` is the fallback.
//!
//! Framing: exactly the first complete request line is processed. EOF also
//! terminates a final non-empty request line. The process never waits for EOF
//! after a newline-terminated request and never processes subsequent input.
//! Exactly one JSON response line is written to stdout; diagnostics go to stderr.

use std::io::{BufRead, Cursor, Read, Write};

use ai_memory_adapter::{
    adapter::{AdapterError, MemoryAdapter, MemoryEntry, Query},
    context::CharBudget,
    storage::{
        sqlite::{lexical_score, tokenize},
        SqliteStorage,
    },
};
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const CONTRACT_VERSION_V01: &str = "0.1";
const CONTRACT_VERSION_V02: &str = "0.2";
/// Reserved metadata key that carries SO provenance (contract §7).
const PROVENANCE_KEY: &str = "_so_contract";
const SOURCE_TYPES: [&str; 4] = [
    "conversation",
    "user_instruction",
    "execution_result",
    "external_reference",
];
const V02_RECORD_TYPES: [&str; 6] = [
    "Invariant",
    "Ruling",
    "Finding",
    "AttemptRecord",
    "AntiPattern",
    "EngineeringAnchor",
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

    let db_path = match database_path() {
        Ok(path) => path,
        Err(message) => {
            eprintln!("memory-stdio: {message}");
            std::process::exit(2);
        }
    };

    let mut stdout = std::io::stdout().lock();
    let mut storage = None;

    // Both protocol versions preserve the one-request-per-invocation framing.
    let line = match read_request() {
        Ok(line) => line,
        Err(error) => {
            eprintln!("memory-stdio: stdin read failed: {error}");
            std::process::exit(1);
        }
    };

    let response = if line == "{\"__frame_too_large\":true}" {
        error_response(
            CONTRACT_VERSION_V01,
            "",
            &Failure::new(
                "INVALID_REQUEST",
                "request exceeds the 65536-byte frame limit",
            ),
        )
    } else if line == "{\"__invalid_utf8\":true}" {
        error_response(
            CONTRACT_VERSION_V01,
            "",
            &Failure::new("INVALID_REQUEST", "request frame must be valid UTF-8"),
        )
    } else if line.trim().is_empty() {
        error_response(
            CONTRACT_VERSION_V01,
            "",
            &Failure::new("INVALID_REQUEST", "one request line is required"),
        )
    } else {
        match serde_json::from_str::<Value>(&line) {
            Ok(request) if !json_depth_within(&request, 1) => {
                let version = response_version(&request);
                error_response(
                    version,
                    "",
                    &Failure::new(
                        "INVALID_REQUEST",
                        format!("JSON nesting exceeds {MAX_JSON_DEPTH} levels"),
                    ),
                )
            }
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
                CONTRACT_VERSION_V01,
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
        let request_id = response
            .get("request_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let version = response_version(&response);
        error_response(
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
            let request_id = response
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let version = response_version(&response);
            let fallback = error_response(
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

/// Return the exact version for supported requests. Unknown/missing versions
/// retain the legacy v0.1 error-envelope version for backward compatibility.
fn response_version(request: &Value) -> &'static str {
    match request.get("contract_version").and_then(Value::as_str) {
        Some(CONTRACT_VERSION_V02) => CONTRACT_VERSION_V02,
        Some(CONTRACT_VERSION_V01) => CONTRACT_VERSION_V01,
        _ => CONTRACT_VERSION_V01,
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
/// A newline terminates the request. EOF also terminates a final non-empty
/// line. This function deliberately does not wait for EOF after a complete
/// newline-terminated request.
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
fn database_path() -> Result<String, String> {
    let mut args = std::env::args().skip(1);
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

fn ok_response(contract_version: &str, request_id: &str, result: Value) -> Value {
    json!({
        "contract_version": contract_version,
        "request_id": request_id,
        "ok": true,
        "result": result,
    })
}

fn error_response(contract_version: &str, request_id: &str, failure: &Failure) -> Value {
    json!({
        "contract_version": contract_version,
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
            CONTRACT_VERSION_V01,
            "",
            &Failure::new("INVALID_REQUEST", "request must be a JSON object"),
        );
    };
    let request_id = object
        .get("request_id")
        .and_then(Value::as_str)
        .unwrap_or_default();

    let Some(version) = object.get("contract_version").and_then(Value::as_str) else {
        return error_response(
            CONTRACT_VERSION_V01,
            request_id,
            &Failure::new(
                "INVALID_REQUEST",
                "contract_version is required and must be a string",
            ),
        );
    };

    // Preserve the v0.1 unsupported-version response envelope while allowing
    // exact-version response echo for both supported protocol versions.
    if version != CONTRACT_VERSION_V01 && version != CONTRACT_VERSION_V02 {
        return error_response(
            CONTRACT_VERSION_V01,
            request_id,
            &Failure::new(
                "UNSUPPORTED_VERSION",
                format!("unsupported contract_version: {version}"),
            ),
        );
    }
    let response_version = version;

    // Keep the original v0.1 validation order from this point onward.
    if request_id.trim().is_empty() {
        return error_response(
            response_version,
            "",
            &Failure::new(
                "INVALID_REQUEST",
                "request_id is required and must be a non-empty string",
            ),
        );
    }
    if request_id.len() > MAX_REQUEST_ID_BYTES {
        return error_response(
            response_version,
            "",
            &Failure::new("INVALID_REQUEST", "request_id exceeds the 128-byte limit"),
        );
    }

    let has_capability = object.contains_key("capability");

    if require_capability && !has_capability {
        return error_response(
            response_version,
            request_id,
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
            return error_response(
                response_version,
                request_id,
                &Failure::new(
                    "CAPABILITY_KEY_UNAVAILABLE",
                    "capability verification key is unavailable",
                ),
            );
        };

        if !std::path::Path::new(key_path).is_absolute() {
            return error_response(
                response_version,
                request_id,
                &Failure::new(
                    "CAPABILITY_KEY_UNAVAILABLE",
                    "capability verification key is unavailable",
                ),
            );
        }

        let key = match std::fs::read(key_path) {
            Ok(key) => key,
            Err(_) => {
                return error_response(
                    response_version,
                    request_id,
                    &Failure::new(
                        "CAPABILITY_KEY_UNAVAILABLE",
                        "capability verification key is unavailable",
                    ),
                );
            }
        };

        if let Err(failure) = ai_memory_adapter::capability::authorize_request(&request, &key) {
            return error_response(
                response_version,
                request_id,
                &Failure::new(failure.code, failure.message),
            );
        }
    }

    let Some(operation) = object.get("operation").and_then(Value::as_str) else {
        return error_response(
            response_version,
            request_id,
            &Failure::new(
                "INVALID_REQUEST",
                "operation is required and must be a string",
            ),
        );
    };
    if operation != "store" && operation != "retrieve" {
        return error_response(
            response_version,
            request_id,
            &Failure::new(
                "INVALID_OPERATION",
                format!("unsupported operation: {operation}"),
            ),
        );
    }

    let Some(payload) = object.get("payload").and_then(Value::as_object) else {
        return error_response(
            response_version,
            request_id,
            &Failure::new(
                "INVALID_REQUEST",
                "payload is required and must be a JSON object",
            ),
        );
    };

    if version == CONTRACT_VERSION_V02 {
        if object.contains_key("scope") || object.contains_key("memory") {
            return error_response(
                response_version,
                request_id,
                &Failure::new(
                    "INVALID_REQUEST",
                    "v0.2 scope and memory fields must be nested inside payload",
                ),
            );
        }

        if let Err(failure) = validate_v02_request(operation, payload) {
            return error_response(response_version, request_id, &failure);
        }

        // WI-01 deliberately stops at protocol validation. Reporting success
        // here would falsely claim a typed record was committed or retrieved.
        // WI-02 supplies typed persistence and retrieval.
        return error_response(
            response_version,
            request_id,
            &Failure::new(
                "STORAGE_ERROR",
                "v0.2 typed storage is not available in the WI-01 protocol slice",
            ),
        );
    }

    // v0.1 must never reinterpret a v0.2 typed request as a legacy text memory.
    if object.contains_key("scope")
        || object.contains_key("memory")
        || payload.contains_key("scope")
        || payload.contains_key("memory")
        || payload.contains_key("filter")
    {
        return error_response(
            response_version,
            request_id,
            &Failure::new(
                "INVALID_REQUEST",
                "v0.2-only fields and typed-record semantics are not valid in contract 0.1",
            ),
        );
    }

    if payload
        .get("metadata")
        .and_then(Value::as_object)
        .is_some_and(|m| m.len() > MAX_METADATA_PROPERTIES)
    {
        return error_response(
            response_version,
            request_id,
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
        return error_response(
            response_version,
            request_id,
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
        return error_response(
            response_version,
            request_id,
            &Failure::new("INVALID_REQUEST", "query exceeds the 8192-byte UTF-8 limit"),
        );
    }
    if operation == "retrieve"
        && payload
            .get("limit")
            .and_then(Value::as_u64)
            .is_some_and(|v| v > MAX_RESULTS as u64)
    {
        return error_response(
            response_version,
            request_id,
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
        Ok(result) => ok_response(response_version, request_id, result),
        Err(failure) => error_response(response_version, request_id, &failure),
    }
}

/// Validate only the v0.2 structure frozen by §2.2, §3 and §9.2.
///
/// This is intentionally not a substitute for the complete type-specific
/// schemas, authority rules, canonical hashing or persistence transaction
/// required by WI-02 and later work items.
fn validate_v02_request(operation: &str, payload: &Map<String, Value>) -> Result<(), Failure> {
    let scope = payload
        .get("scope")
        .and_then(Value::as_object)
        .ok_or_else(|| Failure::new("INVALID_SCOPE", "payload.scope must be a JSON object"))?;

    let work_item_id = match scope.get("work_item_id").and_then(Value::as_str) {
        Some(value) if is_work_item_id(value) => value,
        Some(value) => {
            return Err(Failure::new(
                "INVALID_ID",
                format!("scope.work_item_id must match wi_<uuidv4>: {value}"),
            ))
        }
        None => {
            return Err(Failure::new(
                "INVALID_SCOPE",
                "scope.work_item_id is required and must be a string",
            ))
        }
    };
    match scope.get("repository").and_then(Value::as_str) {
        Some(value) if !value.trim().is_empty() && value.len() <= 256 => {}
        _ => {
            return Err(Failure::new(
                "INVALID_SCOPE",
                "scope.repository is required and must be a non-empty string of at most 256 bytes",
            ))
        }
    }

    match operation {
        "store" => validate_v02_store(payload, work_item_id),
        "retrieve" => validate_v02_retrieve(payload),
        _ => Err(Failure::new(
            "INVALID_OPERATION",
            format!("unsupported operation: {operation}"),
        )),
    }
}

fn validate_v02_store(payload: &Map<String, Value>, work_item_id: &str) -> Result<(), Failure> {
    let memory = payload
        .get("memory")
        .and_then(Value::as_object)
        .ok_or_else(|| Failure::new("INVALID_TYPED_MEMORY", "payload.memory must be an object"))?;

    for field in ["memory_id", "record_id"] {
        match memory.get(field).and_then(Value::as_str) {
            Some(value) if !value.trim().is_empty() && value.len() <= 128 => {}
            _ => {
                return Err(Failure::new(
                    "INVALID_TYPED_MEMORY",
                    format!("memory.{field} is required and must be a non-empty string of at most 128 bytes"),
                ))
            }
        }
    }

    match memory.get("record_type").and_then(Value::as_str) {
        Some(record_type) if V02_RECORD_TYPES.contains(&record_type) => {}
        Some(record_type) => {
            return Err(Failure::new(
                "UNKNOWN_MEMORY_KIND",
                format!("unsupported typed record kind: {record_type}"),
            ))
        }
        None => {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                "memory.record_type is required and must be a string",
            ))
        }
    }

    match memory.get("content_hash").and_then(Value::as_str) {
        Some(value) if is_v02_content_hash(value) => {}
        _ => return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "memory.content_hash must be sha256: followed by 64 lowercase hexadecimal characters",
        )),
    }

    if !memory.get("payload").is_some_and(Value::is_object) {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "memory.payload is required and must be a JSON object",
        ));
    }

    let provenance = memory
        .get("provenance")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                "memory.provenance is required and must be a JSON object",
            )
        })?;

    match provenance.get("source").and_then(Value::as_str) {
        Some(source) if !source.trim().is_empty() && source.len() <= 128 => {}
        _ => {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                "memory.provenance.source is required and must be a non-empty string",
            ))
        }
    }
    match provenance.get("work_item_id").and_then(Value::as_str) {
        Some(value) if value == work_item_id => {}
        Some(_) => {
            return Err(Failure::new(
                "AUTHORITY_VIOLATION",
                "memory.provenance.work_item_id must match payload.scope.work_item_id",
            ))
        }
        None => {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                "memory.provenance.work_item_id is required and must be a string",
            ))
        }
    }

    Ok(())
}

fn validate_v02_retrieve(payload: &Map<String, Value>) -> Result<(), Failure> {
    if let Some(filter) = payload.get("filter") {
        let filter = filter.as_object().ok_or_else(|| {
            Failure::new("INVALID_REQUEST", "payload.filter must be a JSON object")
        })?;

        if let Some(record_types) = filter.get("record_types") {
            let record_types = record_types.as_array().ok_or_else(|| {
                Failure::new("INVALID_REQUEST", "filter.record_types must be an array")
            })?;
            for record_type in record_types {
                let Some(record_type) = record_type.as_str() else {
                    return Err(Failure::new(
                        "INVALID_REQUEST",
                        "every filter.record_types item must be a string",
                    ));
                };
                if !V02_RECORD_TYPES.contains(&record_type) {
                    return Err(Failure::new(
                        "UNKNOWN_MEMORY_KIND",
                        format!("unsupported typed record kind: {record_type}"),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn is_v02_content_hash(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Contract §3 fixes the canonical v0.1/v0.2 WorkItem form:
/// `wi_<UUIDv4>` in lowercase hyphenated 8-4-4-4-12 notation.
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

    let storage = open_storage(db_path, slot).await?;
    let memory_id = storage.store(entry).await.map_err(storage_failure)?;

    Ok(json!({ "memory_id": memory_id.to_string() }))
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
    // cross-Session retrieval inside the WorkItem. A present session_id narrows
    // retrieval to that Session.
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

    // Absent max_chars retains the original unbounded v0.1 behavior.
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
        let transient = error_response(
            CONTRACT_VERSION_V01,
            "r1",
            &Failure::new("ADAPTER_TIMEOUT", "slow"),
        );
        assert_eq!(transient["error"]["retryable"], Value::Bool(true));
        let permanent = error_response(
            CONTRACT_VERSION_V01,
            "r1",
            &Failure::new("STORAGE_ERROR", "disk"),
        );
        assert_eq!(permanent["error"]["retryable"], Value::Bool(false));
    }

    #[test]
    fn v02_hash_requires_sha256_prefix_and_lowercase_hex() {
        assert!(is_v02_content_hash(&format!("sha256:{}", "a".repeat(64))));
        assert!(!is_v02_content_hash(&"a".repeat(64)));
        assert!(!is_v02_content_hash(&format!("sha256:{}", "A".repeat(64))));
        assert!(!is_v02_content_hash(&format!("sha256:{}", "a".repeat(63))));
    }

    #[test]
    fn supported_response_versions_are_echoed() {
        let v01 = ok_response(CONTRACT_VERSION_V01, "r1", json!({}));
        let v02 = error_response(
            CONTRACT_VERSION_V02,
            "r2",
            &Failure::new("STORAGE_ERROR", "staged"),
        );
        assert_eq!(v01["contract_version"], "0.1");
        assert_eq!(v02["contract_version"], "0.2");
        assert_eq!(v02["request_id"], "r2");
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
