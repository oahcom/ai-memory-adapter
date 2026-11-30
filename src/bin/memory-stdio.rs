//! JSON-over-stdio entrypoint for the MA contract v0.1 (T154-18).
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
    adapter::{
        AdapterError, ExactAnchor, MemoryAdapter, MemoryEntry, Query, RecordContent, RecordType,
        Role, TypedRecord, TypedRecordInput, Visibility,
    },
    context::{CharBudget, RoleCompiler},
    storage::{
        sqlite::{lexical_score, tokenize},
        SqliteStorage,
    },
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const CONTRACT_VERSION: &str = "0.2";
const LEGACY_CONTRACT_VERSION: &str = "0.1";
const MAX_TYPED_RECORD_BYTES: usize = 60_000;
const MAX_TYPED_EVIDENCE_REFS: usize = 100;
const MAX_TYPED_EVIDENCE_REF_BYTES: usize = 2_048;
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
    let db_path = match database_path() {
        Ok(path) => path,
        Err(message) => {
            eprintln!("memory-stdio: {message}");
            std::process::exit(2);
        }
    };

    let mut stdout = std::io::stdout().lock();
    let mut storage = None;

    // Contract v0.1 is deliberately one request per process invocation: only the
    // first request frame is read, and a second request is never executed.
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
            Ok(request) => handle(request, &db_path, &mut storage).await,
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
        error_response_for(
            response
                .get("contract_version")
                .and_then(Value::as_str)
                .unwrap_or(LEGACY_CONTRACT_VERSION),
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
            let fallback = error_response(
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
    ok_response_for(LEGACY_CONTRACT_VERSION, request_id, result)
}

fn ok_response_for(version: &str, request_id: &str, result: Value) -> Value {
    json!({ "contract_version": version, "request_id": request_id, "ok": true, "result": result })
}

fn error_response(request_id: &str, failure: &Failure) -> Value {
    error_response_for(LEGACY_CONTRACT_VERSION, request_id, failure)
}

fn error_response_for(version: &str, request_id: &str, failure: &Failure) -> Value {
    json!({
        "contract_version": version,
        "request_id": request_id,
        "ok": false,
        "error": { "code": failure.code, "message": failure.message, "retryable": is_retryable(failure.code) }
    })
}

/// Contract §11: retryability follows the actual error condition, not a blanket
/// rule. Only transient transport failures are retryable; a storage error is not
/// automatically retryable.
fn is_retryable(code: &str) -> bool {
    matches!(code, "ADAPTER_UNAVAILABLE" | "ADAPTER_TIMEOUT")
}

async fn handle_v01(request: Value, db_path: &str, storage: &mut Option<SqliteStorage>) -> Value {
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
    if version != LEGACY_CONTRACT_VERSION {
        return error_response(
            request_id,
            &Failure::new(
                "UNSUPPORTED_VERSION",
                format!("unsupported contract_version: {version}"),
            ),
        );
    }
    if request_id.trim().is_empty() {
        return error_response(
            "",
            &Failure::new(
                "INVALID_REQUEST",
                "request_id is required and must be a non-empty string",
            ),
        );
    }
    if request_id.len() > MAX_REQUEST_ID_BYTES {
        return error_response(
            "",
            &Failure::new("INVALID_REQUEST", "request_id exceeds the 128-byte limit"),
        );
    }

    let Some(operation) = object.get("operation").and_then(Value::as_str) else {
        return error_response(
            request_id,
            &Failure::new(
                "INVALID_REQUEST",
                "operation is required and must be a string",
            ),
        );
    };
    if operation != "store" && operation != "retrieve" {
        return error_response(
            request_id,
            &Failure::new(
                "INVALID_OPERATION",
                format!("unsupported operation: {operation}"),
            ),
        );
    }

    let Some(payload) = object.get("payload").and_then(Value::as_object) else {
        return error_response(
            request_id,
            &Failure::new(
                "INVALID_REQUEST",
                "payload is required and must be a JSON object",
            ),
        );
    };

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

async fn handle(request: Value, db_path: &str, storage: &mut Option<SqliteStorage>) -> Value {
    let incoming_version = request.get("contract_version").and_then(Value::as_str);
    if incoming_version.is_none() || incoming_version == Some(LEGACY_CONTRACT_VERSION) {
        return handle_v01(request, db_path, storage).await;
    }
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
    if version != LEGACY_CONTRACT_VERSION && version != CONTRACT_VERSION {
        return error_response_for(
            CONTRACT_VERSION,
            request_id,
            &Failure::new(
                "UNSUPPORTED_VERSION",
                format!("unsupported contract_version: {version}"),
            ),
        );
    }
    let Some(versioned_id) = (!request_id.trim().is_empty()
        && request_id.len() <= MAX_REQUEST_ID_BYTES)
        .then_some(request_id)
    else {
        return error_response_for(
            version,
            "",
            &Failure::new(
                "INVALID_REQUEST",
                "request_id must be a non-empty string of at most 128 bytes",
            ),
        );
    };
    if version == CONTRACT_VERSION && Uuid::parse_str(request_id).is_err() {
        return error_response_for(
            version,
            versioned_id,
            &Failure::new("INVALID_REQUEST", "v0.2 request_id must be a UUID string"),
        );
    }
    let Some(operation) = object.get("operation").and_then(Value::as_str) else {
        return error_response_for(
            version,
            versioned_id,
            &Failure::new(
                "INVALID_REQUEST",
                "operation is required and must be a string",
            ),
        );
    };
    let legacy_operation = operation == "store" || operation == "retrieve";
    let typed_operation =
        operation == "store_typed" || operation == "retrieve_typed" || operation == "compile_view";
    if typed_operation && (object.contains_key("role") || object.contains_key("created_by_role")) {
        return error_response_for(
            version,
            versioned_id,
            &Failure::new(
                "AUTHORIZATION_DENIED",
                "role and created_by_role must not be supplied in JSON",
            ),
        );
    }
    if !legacy_operation && !(version == CONTRACT_VERSION && typed_operation) {
        return error_response_for(
            version,
            versioned_id,
            &Failure::new(
                "INVALID_OPERATION",
                format!("unsupported operation for contract version {version}: {operation}"),
            ),
        );
    }
    let Some(payload) = object.get("payload").and_then(Value::as_object) else {
        return error_response_for(
            version,
            versioned_id,
            &Failure::new(
                "INVALID_REQUEST",
                "payload is required and must be a JSON object",
            ),
        );
    };
    if legacy_operation {
        if payload
            .get("metadata")
            .and_then(Value::as_object)
            .is_some_and(|m| m.len() > MAX_METADATA_PROPERTIES)
        {
            return error_response_for(
                version,
                versioned_id,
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
            return error_response_for(
                version,
                versioned_id,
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
            return error_response_for(
                version,
                versioned_id,
                &Failure::new("INVALID_REQUEST", "query exceeds the 8192-byte UTF-8 limit"),
            );
        }
        if operation == "retrieve"
            && payload
                .get("limit")
                .and_then(Value::as_u64)
                .is_some_and(|v| v > MAX_RESULTS as u64)
        {
            return error_response_for(
                version,
                versioned_id,
                &Failure::new(
                    "INVALID_REQUEST",
                    "limit exceeds the 50-result protocol limit",
                ),
            );
        }
    } else if serde_json::to_vec(payload).map_or(true, |bytes| bytes.len() > MAX_TYPED_RECORD_BYTES)
    {
        return error_response_for(
            version,
            versioned_id,
            &Failure::new(
                "INVALID_TYPED_RECORD",
                "typed payload exceeds the 60000-byte limit",
            ),
        );
    }

    let result = match operation {
        "store" => store(payload, db_path, storage).await,
        "retrieve" => retrieve(payload, db_path, storage).await,
        "store_typed" => store_typed(payload, db_path, storage).await,
        "retrieve_typed" => retrieve_typed(payload, db_path, storage).await,
        "compile_view" => compile_view(payload, db_path, storage).await,
        _ => Err(Failure::new("INVALID_OPERATION", "unsupported operation")),
    };
    match result {
        Ok(value) => ok_response_for(version, versioned_id, value),
        Err(failure) => error_response_for(version, versioned_id, &failure),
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

fn session_role() -> Result<Role, Failure> {
    match std::env::var("MA_SESSION_ROLE").as_deref() {
        Ok("owner") => Ok(Role::Owner),
        Ok("implementer") => Ok(Role::Implementer),
        Ok("independent_reviewer") => Ok(Role::IndependentReviewer),
        _ => Err(Failure::new(
            "AUTHORIZATION_DENIED",
            "MA_SESSION_ROLE must be owner, implementer, or independent_reviewer",
        )),
    }
}

fn adapter_failure(error: AdapterError) -> Failure {
    let message = error.to_string();
    let code = if message.contains("IDEMPOTENCY_CONFLICT") {
        "IDEMPOTENCY_CONFLICT"
    } else if message.contains("BUDGET_INSUFFICIENT") {
        "BUDGET_INSUFFICIENT"
    } else if message.contains("FINDING_CLOSE_DENIED") {
        "FINDING_CLOSE_DENIED"
    } else if message.contains("FINDING_CLOSE_INVALID") {
        "FINDING_CLOSE_INVALID"
    } else if message.contains("AUTHORIZATION_DENIED") {
        "AUTHORIZATION_DENIED"
    } else if message.contains("anchor") {
        "INVALID_ANCHOR"
    } else if matches!(error, AdapterError::Storage(_)) {
        "STORAGE_ERROR"
    } else {
        "INVALID_TYPED_RECORD"
    };
    Failure::new(code, message)
}

async fn store_typed(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
) -> Result<Value, Failure> {
    if payload.contains_key("role") || payload.contains_key("created_by_role") {
        return Err(Failure::new(
            "AUTHORIZATION_DENIED",
            "role and created_by_role are assigned by the trusted process",
        ));
    }
    let role = session_role()?;
    let work_item_id = required_str(payload, "work_item_id")?;
    if !is_work_item_id(&work_item_id) {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "work_item_id must match wi_<uuidv4>",
        ));
    }
    let idempotency_key = required_str(payload, "idempotency_key")?;
    if idempotency_key.len() > 256 {
        return Err(Failure::new(
            "INVALID_TYPED_RECORD",
            "idempotency_key exceeds 256 bytes",
        ));
    }
    let content_value = payload
        .get("content")
        .ok_or_else(|| Failure::new("INVALID_TYPED_RECORD", "content is required"))?;
    if serde_json::to_vec(content_value).map_or(true, |bytes| bytes.len() > MAX_CONTENT_BYTES) {
        return Err(Failure::new(
            "INVALID_TYPED_RECORD",
            "content exceeds 8192 bytes",
        ));
    }
    let content: RecordContent = serde_json::from_value(content_value.clone())
        .map_err(|e| Failure::new("INVALID_TYPED_RECORD", e.to_string()))?;
    let created_at_text = required_str(payload, "created_at")?;
    let created_at = DateTime::parse_from_rfc3339(&created_at_text)
        .map_err(|e| {
            Failure::new(
                "INVALID_TYPED_RECORD",
                format!("created_at must be RFC3339: {e}"),
            )
        })?
        .with_timezone(&Utc);
    let visibility: Visibility = serde_json::from_value(
        payload
            .get("visibility")
            .cloned()
            .ok_or_else(|| Failure::new("INVALID_TYPED_RECORD", "visibility is required"))?,
    )
    .map_err(|e| Failure::new("INVALID_TYPED_RECORD", e.to_string()))?;
    let exact_anchor: ExactAnchor = serde_json::from_value(
        payload
            .get("exact_anchor")
            .cloned()
            .ok_or_else(|| Failure::new("INVALID_ANCHOR", "exact_anchor is required"))?,
    )
    .map_err(|e| Failure::new("INVALID_ANCHOR", e.to_string()))?;
    exact_anchor
        .validate()
        .map_err(|e| Failure::new("INVALID_ANCHOR", e.to_string()))?;
    let evidence_refs: Vec<String> = serde_json::from_value(
        payload
            .get("evidence_refs")
            .cloned()
            .ok_or_else(|| Failure::new("INVALID_TYPED_RECORD", "evidence_refs is required"))?,
    )
    .map_err(|e| Failure::new("INVALID_TYPED_RECORD", e.to_string()))?;
    if evidence_refs.len() > MAX_TYPED_EVIDENCE_REFS
        || evidence_refs
            .iter()
            .any(|v| v.trim().is_empty() || v.len() > MAX_TYPED_EVIDENCE_REF_BYTES)
    {
        return Err(Failure::new(
            "INVALID_TYPED_RECORD",
            "evidence_refs exceeds its count or item-size limit",
        ));
    }
    let record = TypedRecord::new(TypedRecordInput {
        work_item_id,
        idempotency_key,
        content,
        created_at,
        created_by_role: role,
        visibility,
        exact_anchor,
        evidence_refs,
    });
    record.validate().map_err(adapter_failure)?;
    let storage = open_storage(db_path, slot).await?;
    let outcome = storage
        .engineering()
        .store_typed(&record)
        .await
        .map_err(adapter_failure)?;
    Ok(json!({"record": outcome.record, "deduplicated": outcome.deduplicated}))
}

async fn retrieve_typed(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
) -> Result<Value, Failure> {
    if payload.contains_key("role") || payload.contains_key("created_by_role") {
        return Err(Failure::new(
            "AUTHORIZATION_DENIED",
            "role and created_by_role must not be supplied in JSON",
        ));
    }
    let role = session_role()?;
    let work_item_id = required_str(payload, "work_item_id")?;
    if !is_work_item_id(&work_item_id) {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "work_item_id must match wi_<uuidv4>",
        ));
    }
    let limit = match payload.get("limit") {
        None | Some(Value::Null) => 50,
        Some(value) => value
            .as_u64()
            .ok_or_else(|| Failure::new("INVALID_REQUEST", "limit must be an integer"))?,
    };
    if limit == 0 || limit > 500 {
        return Err(Failure::new("INVALID_REQUEST", "limit must be in 1..=500"));
    }
    let include_superseded = match payload.get("include_superseded") {
        None => false,
        Some(Value::Bool(v)) => *v,
        _ => {
            return Err(Failure::new(
                "INVALID_REQUEST",
                "include_superseded must be boolean",
            ))
        }
    };
    let record_type = payload
        .get("record_type")
        .filter(|value| !value.is_null())
        .map(|value| {
            serde_json::from_value::<RecordType>(value.clone())
                .map_err(|e| Failure::new("UNSUPPORTED_RECORD_TYPE", e.to_string()))
        })
        .transpose()?;
    let record_id = match payload.get("record_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if !value.trim().is_empty() && value.len() <= 128 => {
            Some(value.as_str())
        }
        _ => {
            return Err(Failure::new(
                "INVALID_REQUEST",
                "record_id must be a non-empty string of at most 128 bytes when supplied",
            ))
        }
    };
    let storage = open_storage(db_path, slot).await?;
    let store = storage.engineering();
    let mut records = if let Some(record_id) = record_id {
        store
            .get_typed(&work_item_id, record_id, role)
            .await
            .map_err(adapter_failure)?
            .into_iter()
            .collect()
    } else {
        store
            .list_typed(&work_item_id, role, limit as u32)
            .await
            .map_err(adapter_failure)?
    };
    records.retain(|record| {
        (include_superseded || record.state == ai_memory_adapter::adapter::RecordState::Active)
            && record_type.is_none_or(|kind| record.record_type == kind)
    });
    let records_included = records.len();
    Ok(json!({"records": records, "records_included": records_included}))
}

async fn compile_view(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
) -> Result<Value, Failure> {
    if payload.contains_key("role") || payload.contains_key("created_by_role") {
        return Err(Failure::new(
            "AUTHORIZATION_DENIED",
            "role and created_by_role must not be supplied in JSON",
        ));
    }
    let role = session_role()?;
    let work_item_id = required_str(payload, "work_item_id")?;
    if !is_work_item_id(&work_item_id) {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "work_item_id must match wi_<uuidv4>",
        ));
    }
    let limit = match payload.get("limit") {
        None | Some(Value::Null) => 100,
        Some(value) => value
            .as_u64()
            .ok_or_else(|| Failure::new("INVALID_REQUEST", "limit must be an integer"))?,
    };
    let max_chars = match payload.get("max_chars") {
        None | Some(Value::Null) => 8_000,
        Some(value) => value
            .as_u64()
            .ok_or_else(|| Failure::new("INVALID_REQUEST", "max_chars must be an integer"))?,
    };
    if limit == 0 || limit > 500 || max_chars == 0 || max_chars > 100_000 {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "limit or max_chars is outside its resource bounds",
        ));
    }
    let include_superseded = match payload.get("include_superseded") {
        None => false,
        Some(Value::Bool(v)) => *v,
        _ => {
            return Err(Failure::new(
                "INVALID_REQUEST",
                "include_superseded must be boolean",
            ))
        }
    };
    let current_anchor = payload
        .get("current_anchor")
        .cloned()
        .map(serde_json::from_value::<ExactAnchor>)
        .transpose()
        .map_err(|e| Failure::new("INVALID_ANCHOR", e.to_string()))?;
    if let Some(anchor) = current_anchor.as_ref() {
        anchor
            .validate()
            .map_err(|e| Failure::new("INVALID_ANCHOR", e.to_string()))?;
    }
    let storage = open_storage(db_path, slot).await?;
    let result = RoleCompiler::new(&storage.engineering())
        .compile_view(
            &work_item_id,
            role,
            current_anchor.as_ref(),
            limit as u32,
            max_chars as usize,
            include_superseded,
        )
        .await
        .map_err(adapter_failure)?;
    Ok(
        json!({"role_view": role, "text": result.text, "records_included": result.records_included,
        "entries_omitted": result.entries_omitted, "chars_used": result.chars_used}),
    )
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
