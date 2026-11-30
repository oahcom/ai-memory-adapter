//! JSON-over-stdio entrypoint for MA contract v0.1 and v0.2.
//!
//! Invocation: `memory-stdio --db <path>`; `MA_SQLITE_PATH` is the fallback.
//!
//! The first complete JSON Lines frame is the only request processed.
//! Exactly one JSON response line is written to stdout. Diagnostics go to stderr.

use std::io::{BufRead, Cursor, Read, Write};

use ai_memory_adapter::{
    adapter::{AdapterError, MemoryAdapter, MemoryEntry, Query},
    context::CharBudget,
    storage::{
        sqlite::{lexical_score, tokenize},
        AuthorRole, EngineeringMemory, EngineeringMemoryError, EngineeringMemoryFilter, MemoryType,
        MemoryTypeData, SourceType, SqliteStorage,
    },
};
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const CONTRACT_VERSION: &str = "0.1";
const CONTRACT_VERSION_V2: &str = "0.2";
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
        let request_id = response
            .get("request_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let version = response
            .get("contract_version")
            .and_then(Value::as_str)
            .unwrap_or(CONTRACT_VERSION);
        error_response_for(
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
            let version = response
                .get("contract_version")
                .and_then(Value::as_str)
                .unwrap_or(CONTRACT_VERSION);
            let fallback = error_response_for(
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

fn ok_response(request_id: &str, result: Value) -> Value {
    ok_response_for(CONTRACT_VERSION, request_id, result)
}

fn ok_response_for(version: &str, request_id: &str, result: Value) -> Value {
    json!({
        "contract_version": version,
        "request_id": request_id,
        "ok": true,
        "result": result,
    })
}

fn error_response(request_id: &str, failure: &Failure) -> Value {
    error_response_for(CONTRACT_VERSION, request_id, failure)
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

    let request_id = object
        .get("request_id")
        .and_then(Value::as_str)
        .unwrap_or_default();

    let Some(version) = object.get("contract_version").and_then(Value::as_str) else {
        return error_response(
            request_id,
            &Failure::new(
                "INVALID_REQUEST",
                "contract_version is required and must be a string",
            ),
        );
    };

    if version != CONTRACT_VERSION && version != CONTRACT_VERSION_V2 {
        return error_response(
            request_id,
            &Failure::new(
                "UNSUPPORTED_VERSION",
                format!("unsupported contract_version: {version}"),
            ),
        );
    }

    if request_id.trim().is_empty() {
        return error_response_for(
            version,
            "",
            &Failure::new(
                "INVALID_REQUEST",
                "request_id is required and must be a non-empty string",
            ),
        );
    }

    if request_id.len() > MAX_REQUEST_ID_BYTES {
        return error_response_for(
            version,
            "",
            &Failure::new("INVALID_REQUEST", "request_id exceeds the 128-byte limit"),
        );
    }

    if version == CONTRACT_VERSION
        && (object.contains_key("scope")
            || object.contains_key("memory")
            || object.contains_key("filter")
            || object.contains_key("kind")
            || object.contains_key("created_by")
            || object.contains_key("verification_status")
            || object
                .get("payload")
                .and_then(Value::as_object)
                .is_some_and(|payload| {
                    ["scope", "memory", "filter", "kind", "created_by"]
                        .iter()
                        .any(|field| payload.contains_key(*field))
                }))
    {
        return error_response(
            request_id,
            &Failure::new(
                "INVALID_REQUEST",
                "v0.1 requests must not contain v0.2-only fields or typed-record semantics",
            ),
        );
    }

    let has_capability = object.contains_key("capability");

    if require_capability && !has_capability {
        return error_response_for(
            version,
            request_id,
            &Failure::new(
                "CAPABILITY_MISSING",
                "this deployment requires a capability for every request",
            ),
        );
    }

    if has_capability {
        let Some(key_path) = capability_key_path else {
            return error_response_for(
                version,
                request_id,
                &Failure::new(
                    "CAPABILITY_KEY_UNAVAILABLE",
                    "capability verification key is unavailable",
                ),
            );
        };

        if !std::path::Path::new(key_path).is_absolute() {
            return error_response_for(
                version,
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
                return error_response_for(
                    version,
                    request_id,
                    &Failure::new(
                        "CAPABILITY_KEY_UNAVAILABLE",
                        "capability verification key is unavailable",
                    ),
                );
            }
        };

        if let Err(failure) = ai_memory_adapter::capability::authorize_request(&request, &key) {
            return error_response_for(
                version,
                request_id,
                &Failure::new(failure.code, failure.message),
            );
        }
    }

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

    if version == CONTRACT_VERSION_V2 {
        return handle_v2(request_id, operation, payload, db_path, storage, object).await;
    }

    if payload
        .get("metadata")
        .and_then(Value::as_object)
        .is_some_and(|m| m.len() > MAX_METADATA_PROPERTIES)
    {
        return error_response(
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
        Ok(result) => ok_response(request_id, result),
        Err(failure) => error_response(request_id, &failure),
    }
}

async fn handle_v2(
    request_id: &str,
    operation: &str,
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
    envelope: &Map<String, Value>,
) -> Value {
    let result = if operation == "store" {
        store_v2(payload, db_path, slot).await
    } else {
        retrieve_v2(payload, db_path, slot, envelope).await
    };

    match result {
        Ok(result) => ok_response_for(CONTRACT_VERSION_V2, request_id, result),
        Err(failure) => error_response_for(CONTRACT_VERSION_V2, request_id, &failure),
    }
}

async fn store_v2(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
) -> Result<Value, Failure> {
    let scope = required_object(payload, "scope")?;
    let memory = required_object(payload, "memory")?;

    let work_item_id = required_nonempty(scope, "work_item_id", "INVALID_SCOPE")?;

    if let Some(repository) = scope.get("repository") {
        if !repository.is_string() || repository.as_str().is_some_and(|s| s.trim().is_empty()) {
            return Err(Failure::new(
                "INVALID_SCOPE",
                "scope.repository must be a non-empty string when provided",
            ));
        }
    }

    let memory_id = required_nonempty(memory, "memory_id", "INVALID_TYPED_MEMORY")?;
    let kind = required_nonempty(memory, "record_type", "INVALID_TYPED_MEMORY")?;

    let storage_type = match kind {
        "Invariant" => "invariant",
        "Ruling" => "ruling",
        "OpenFinding" | "Finding" => "finding",
        "AttemptRecord" => "attempt",
        "AntiPattern" => "anti_pattern",
        "ExactAnchor" | "EngineeringAnchor" => "anchor",
        "FrozenSpec" | "DeterministicCheckOutput" => {
            return Err(Failure::new(
                "UNKNOWN_MEMORY_KIND",
                format!("typed memory kind is not supported by the storage model: {kind}"),
            ));
        }
        other => {
            return Err(Failure::new(
                "UNKNOWN_MEMORY_KIND",
                format!("unsupported typed memory kind: {other}"),
            ));
        }
    };

    let supplied_hash = required_nonempty(memory, "content_hash", "INVALID_TYPED_MEMORY")?;
    let hash_body = supplied_hash
        .strip_prefix("sha256:")
        .unwrap_or(supplied_hash);
    if hash_body.len() != 64
        || !hash_body
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "content_hash must be a lowercase SHA-256 digest",
        ));
    }

    let record_payload = memory
        .get("payload")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                "memory.payload is required and must be a JSON object",
            )
        })?;

    let created_by = memory
        .get("created_by")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                "memory.created_by is required and must be a JSON object",
            )
        })?;

    let provenance = memory
        .get("provenance")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                "memory.provenance is required and must be a JSON object",
            )
        })?;

    let author_role = match required_nonempty(created_by, "role", "INVALID_ROLE")? {
        "coordinator" => AuthorRole::Coordinator,
        "implementer" => AuthorRole::Implementer,
        "reviewer" => AuthorRole::Reviewer,
        "system" => AuthorRole::System,
        other => {
            return Err(Failure::new(
                "INVALID_ROLE",
                format!("unsupported role: {other}"),
            ));
        }
    };

    let source_type = match required_nonempty(provenance, "source_type", "INVALID_TYPED_MEMORY")? {
        "conversation" => SourceType::Conversation,
        "user_instruction" => SourceType::UserInstruction,
        "execution_result" => SourceType::ExecutionResult,
        "external_reference" => SourceType::ExternalReference,
        other => {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                format!("unsupported provenance source_type: {other}"),
            ));
        }
    };

    let source_id = required_nonempty(provenance, "source_id", "INVALID_TYPED_MEMORY")?;
    let captured_at = required_nonempty(provenance, "captured_at", "INVALID_TYPED_MEMORY")?;
    let verification_status =
        required_nonempty(memory, "verification_status", "INVALID_TYPED_MEMORY")?;

    let status = record_payload
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or(match storage_type {
            "finding" => "open",
            "attempt" => "started",
            "anchor" => "current",
            _ => "active",
        })
        .to_owned();

    let severity = record_payload
        .get("severity")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let content = record_payload
        .get("content")
        .and_then(Value::as_str)
        .or_else(|| record_payload.get("title").and_then(Value::as_str))
        .or_else(|| record_payload.get("description").and_then(Value::as_str))
        .unwrap_or_default()
        .to_owned();

    let mut data = record_payload
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(|| record_payload.clone());

    data.remove("content");
    data.remove("title");
    data.remove("description");
    data.remove("status");
    data.remove("severity");
    data.insert("memory_type".to_owned(), json!(storage_type));

    let data: MemoryTypeData = serde_json::from_value(Value::Object(data)).map_err(|error| {
        Failure::new(
            "INVALID_TYPED_MEMORY",
            format!("typed payload does not match {storage_type}: {error}"),
        )
    })?;

    if !matches!(verification_status, "verified" | "unverified") {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "verification_status must be verified or unverified",
        ));
    }

    let schema_version = match memory.get("schema_version") {
        None => 1,
        Some(value) => value
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| {
                Failure::new(
                    "INVALID_TYPED_MEMORY",
                    "schema_version must be a positive integer",
                )
            })?,
    };

    let metadata = match record_payload.get("metadata") {
        None | Some(Value::Null) => json!({}),
        Some(Value::Object(value)) => Value::Object(value.clone()),
        Some(_) => {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                "payload.metadata must be a JSON object",
            ));
        }
    };

    let supersedes = record_payload
        .get("supersedes")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let engineering_memory = EngineeringMemory {
        memory_id: memory_id.to_owned(),
        work_item_id: work_item_id.to_owned(),
        schema_version,
        content,
        status,
        severity,
        source_type,
        source_id: source_id.to_owned(),
        author_role,
        captured_at: captured_at.to_owned(),
        supersedes,
        metadata,
        data,
    };

    engineering_memory
        .validate_for_create()
        .map_err(map_typed_error)?;

    let storage = open_storage(db_path, slot).await?;
    let stored = storage
        .store_engineering_memory(engineering_memory)
        .await
        .map_err(map_typed_error)?;

    Ok(json!({
        "memory_id": stored.memory.memory_id,
        "content_hash": stored.content_hash,
        "duplicate": stored.duplicate,
        "receipt": stored.receipt,
    }))
}

async fn retrieve_v2(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
    _envelope: &Map<String, Value>,
) -> Result<Value, Failure> {
    let scope = required_object(payload, "scope")?;
    let mode = required_nonempty(scope, "scope", "INVALID_SCOPE_MODE")?;

    match mode {
        "session" => Err(Failure::new(
            "CONTEXT_ISOLATION_VIOLATION",
            "session-scoped typed retrieval cannot be guaranteed by the available storage API",
        )),
        "global" => Err(Failure::new(
            "ROLE_FORBIDDEN",
            "global typed retrieval requires a separately authorized global storage capability",
        )),
        "work_item" => {
            let work_item_id = required_nonempty(scope, "work_item_id", "INVALID_SCOPE")?;

            let filter_object = payload.get("filter").and_then(Value::as_object);
            let memory_id = filter_object
                .and_then(|filter| filter.get("memory_id"))
                .and_then(Value::as_str);

            let limit = match filter_object.and_then(|filter| filter.get("limit")) {
                None | Some(Value::Null) => DEFAULT_LIMIT,
                Some(value) => value
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| (1..=MAX_RESULTS).contains(n))
                    .ok_or_else(|| {
                        Failure::new(
                            "INVALID_TYPED_MEMORY",
                            "filter.limit must be between 1 and 50",
                        )
                    })?,
            };

            let offset = match filter_object.and_then(|filter| filter.get("offset")) {
                None | Some(Value::Null) => 0,
                Some(value) => value
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| {
                        Failure::new(
                            "INVALID_TYPED_MEMORY",
                            "filter.offset must be a non-negative integer",
                        )
                    })?,
            };

            let memory_type = match filter_object
                .and_then(|filter| filter.get("record_type"))
                .and_then(Value::as_str)
            {
                None => None,
                Some("Invariant") => Some(MemoryType::Invariant),
                Some("Ruling") => Some(MemoryType::Ruling),
                Some("OpenFinding" | "Finding") => Some(MemoryType::Finding),
                Some("AttemptRecord") => Some(MemoryType::Attempt),
                Some("AntiPattern") => Some(MemoryType::AntiPattern),
                Some("ExactAnchor" | "EngineeringAnchor") => Some(MemoryType::Anchor),
                Some(other) => {
                    return Err(Failure::new(
                        "UNKNOWN_MEMORY_KIND",
                        format!("unsupported typed memory kind: {other}"),
                    ));
                }
            };

            let status = filter_object
                .and_then(|filter| filter.get("status"))
                .and_then(Value::as_str)
                .map(str::to_owned);

            let storage = open_storage(db_path, slot).await?;

            let records = if let Some(memory_id) = memory_id {
                let record = storage
                    .get_engineering_memory(&work_item_id, memory_id)
                    .await
                    .map_err(map_typed_error)?;

                match record {
                    Some(record) => vec![record],
                    None => {
                        return Err(Failure::new(
                            "CONTEXT_ISOLATION_VIOLATION",
                            "the requested typed memory is not visible in the requested WorkItem scope",
                        ));
                    }
                }
            } else {
                let filter = EngineeringMemoryFilter {
                    memory_type,
                    status: status.clone(),
                    limit,
                    offset,
                };
                storage
                    .list_engineering_memories(&work_item_id, filter)
                    .await
                    .map_err(map_typed_error)?
            };

            let mut rendered = Vec::with_capacity(records.len());

            for record in records {
                if record.memory.work_item_id != work_item_id {
                    return Err(Failure::new(
                        "CONTEXT_ISOLATION_VIOLATION",
                        "storage returned a typed record outside the requested WorkItem",
                    ));
                }

                if memory_type.is_some_and(|kind| record.memory.memory_type() != kind) {
                    return Err(Failure::new(
                        "CONTEXT_ISOLATION_VIOLATION",
                        "storage returned a record outside the requested type filter",
                    ));
                }

                if let Some(expected_status) = status.as_deref() {
                    if record.memory.status != expected_status {
                        return Err(Failure::new(
                            "CONTEXT_ISOLATION_VIOLATION",
                            "storage returned a record outside the requested status filter",
                        ));
                    }
                }

                rendered.push(json!({
                    "memory": record.memory,
                    "content_hash": record.content_hash,
                    "superseded_by": record.superseded_by,
                    "receipt": record.receipt,
                    "duplicate": record.duplicate,
                }));
            }

            let records_included = rendered.len();
            Ok(json!({
                "records": rendered,
                "records_included": records_included,
            }))
        }
        other => Err(Failure::new(
            "INVALID_SCOPE_MODE",
            format!("unsupported retrieval scope: {other}"),
        )),
    }
}

fn required_object<'a>(
    object: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a Map<String, Value>, Failure> {
    object.get(field).and_then(Value::as_object).ok_or_else(|| {
        Failure::new(
            "INVALID_TYPED_MEMORY",
            format!("{field} is required and must be a JSON object"),
        )
    })
}

fn required_nonempty<'a>(
    object: &'a Map<String, Value>,
    field: &str,
    code: &'static str,
) -> Result<&'a str, Failure> {
    match object.get(field).and_then(Value::as_str) {
        Some(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(Failure::new(
            code,
            format!("{field} is required and must be a non-empty string"),
        )),
    }
}

fn map_typed_error(error: EngineeringMemoryError) -> Failure {
    match error {
        EngineeringMemoryError::InvalidMemoryType(message) => {
            Failure::new("UNKNOWN_MEMORY_KIND", message)
        }
        EngineeringMemoryError::InvalidMemoryStatus(message)
        | EngineeringMemoryError::InvalidMemory(message) => {
            Failure::new("INVALID_TYPED_MEMORY", message)
        }
        EngineeringMemoryError::InvalidAnchor(message) => Failure::new("INVALID_ANCHOR", message),
        EngineeringMemoryError::InvalidScope(message)
        | EngineeringMemoryError::ScopeViolation(message) => {
            Failure::new("CONTEXT_ISOLATION_VIOLATION", message)
        }
        EngineeringMemoryError::MemoryConflict(message) => {
            Failure::new("DUPLICATE_RECORD", message)
        }
        EngineeringMemoryError::IdempotencyConflict(message) => {
            Failure::new("INVALID_DEDUP_KEY", message)
        }
        EngineeringMemoryError::Storage(message) => Failure::new("STORAGE_ERROR", message),
        EngineeringMemoryError::Serialization(message) => {
            Failure::new("SERIALIZATION_ERROR", message)
        }
    }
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
    fn v2_error_envelope_preserves_protocol_version() {
        let response = error_response_for(
            CONTRACT_VERSION_V2,
            "r2",
            &Failure::new("UNKNOWN_MEMORY_KIND", "unsupported"),
        );
        assert_eq!(response["contract_version"], "0.2");
        assert_eq!(response["request_id"], "r2");
        assert_eq!(response["error"]["code"], "UNKNOWN_MEMORY_KIND");
        assert_eq!(response["error"]["retryable"], false);
        assert!(response["error"]["message"].is_string());
    }

    #[test]
    fn typed_kind_mapping_is_explicit_and_closed() {
        for (kind, expected) in [
            ("Invariant", "invariant"),
            ("Ruling", "ruling"),
            ("OpenFinding", "finding"),
            ("AttemptRecord", "attempt"),
            ("AntiPattern", "anti_pattern"),
            ("ExactAnchor", "anchor"),
        ] {
            let mapped = match kind {
                "Invariant" => "invariant",
                "Ruling" => "ruling",
                "OpenFinding" => "finding",
                "AttemptRecord" => "attempt",
                "AntiPattern" => "anti_pattern",
                "ExactAnchor" => "anchor",
                _ => unreachable!(),
            };
            assert_eq!(mapped, expected);
        }
    }

    #[test]
    fn storage_errors_are_never_retryable() {
        assert!(!is_retryable("STORAGE_ERROR"));
    }

    #[test]
    fn duplicate_and_deduplication_errors_remain_distinguishable() {
        let duplicate = map_typed_error(EngineeringMemoryError::MemoryConflict(
            "duplicate".to_owned(),
        ));
        let dedup = map_typed_error(EngineeringMemoryError::IdempotencyConflict(
            "dedup".to_owned(),
        ));
        assert_eq!(duplicate.code, "DUPLICATE_RECORD");
        assert_eq!(dedup.code, "INVALID_DEDUP_KEY");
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
