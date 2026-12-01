//! JSON-over-stdio entrypoint for the MA contract v0.2.
//!
//! Invocation: `memory-stdio --db <path>`; `MA_SQLITE_PATH` is the fallback.
//!
//! Framing: exactly one JSON request line is processed per invocation. A newline
//! terminates the request; EOF also terminates a final non-empty request line.
//! The process responds without waiting for EOF. Exactly one JSON response line
//! is written to stdout; diagnostics go to stderr.
//!
//! Compile anchor rule (v0.2): CompileRequest has no anchor_sha field. When
//! head_sha is Some, it is passed to compile_at_anchor as the requested anchor;
//! base_sha is informational and is not used for anchor selection. When
//! head_sha is None, compile() is called and selects the latest valid anchor.

use std::io::{BufRead, Cursor, Read, Write};

use ai_memory_adapter::{
    adapter::{
        AdapterError, CompileRequest, MemoryAdapter, MemoryEntry, Query, StoreTypedRequest,
        TransitionFindingRequest,
    },
    context::{compile, compile_at_anchor, CharBudget, TypedMemoryStore},
    storage::{
        sqlite::{lexical_score, tokenize},
        SqliteStorage,
    },
};
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const CONTRACT_VERSION: &str = "0.2";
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
        let id = response
            .get("request_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        error_response(
            id,
            &Failure::new(
                "SERIALIZATION_ERROR",
                format!("response JSON nesting exceeds {MAX_JSON_DEPTH} levels"),
            ),
        )
    };

    let mut buffer = [0u8; MAX_RESPONSE_BYTES - 1];
    let length = {
        let mut cursor = Cursor::new(&mut buffer[..]);
        serde_json::to_writer(&mut cursor, &response)
            .ok()
            .map(|()| cursor.position() as usize)
    };
    let rendered = match length {
        Some(length) => buffer[..length].to_vec(),
        None => {
            let id = response
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let fallback = error_response(
                id,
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
        return Ok("{\"__frame_too_large\":true}".into());
    }
    Ok(String::from_utf8(bytes).unwrap_or_else(|_| "{\"__invalid_utf8\":true}".into()))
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
                )
            }
            other if other.starts_with("--db=") => {
                from_flag = Some(other["--db=".len()..].to_owned())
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
    json!({
        "contract_version": CONTRACT_VERSION,
        "request_id": request_id,
        "ok": true,
        "result": result,
    })
}

fn error_response(request_id: &str, failure: &Failure) -> Value {
    json!({
        "contract_version": CONTRACT_VERSION,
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

fn adapter_failure(error: AdapterError) -> Failure {
    match error {
        AdapterError::Validation(message) => Failure::new("INVALID_REQUEST", message),
        AdapterError::Conflict(message) => Failure::new("CONFLICT", message),
        AdapterError::NotFound(message) => Failure::new("NOT_FOUND", message),
        AdapterError::Storage(message) => Failure::new("STORAGE_ERROR", message),
        other => Failure::new("INTERNAL_ERROR", other.to_string()),
    }
}

async fn handle_inner(request: Value, db_path: &str, slot: &mut Option<SqliteStorage>) -> Value {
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
    if !matches!(version, "0.1" | "0.2") {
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
    if !matches!(
        operation,
        "store" | "retrieve" | "capabilities" | "typed_store" | "finding_transition" | "compile"
    ) {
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
            &Failure::new("INVALID_REQUEST", "query exceeds the 8192-byte limit"),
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

    let result = match operation {
        "capabilities" => capabilities(),
        "store" => store(payload, db_path, slot).await,
        "retrieve" => retrieve(payload, db_path, slot).await,
        "typed_store" => typed_store(payload, db_path, slot).await,
        "finding_transition" => finding_transition(payload, db_path, slot).await,
        "compile" => compile_context(payload, db_path, slot).await,
        _ => unreachable!("operation validated above"),
    };
    match result {
        Ok(value) => ok_response(request_id, value),
        Err(failure) => error_response(request_id, &failure),
    }
}

fn capabilities() -> Result<Value, Failure> {
    Ok(json!({
        "contract_version": CONTRACT_VERSION,
        "operations": [
            "capabilities", "store", "retrieve",
            "typed_store", "finding_transition", "compile"
        ],
        "limits": {
            "max_request_bytes": MAX_REQUEST_BYTES,
            "max_response_bytes": MAX_RESPONSE_BYTES,
            "max_content_bytes": MAX_CONTENT_BYTES,
            "max_query_bytes": MAX_QUERY_BYTES,
            "max_results": MAX_RESULTS,
            "max_json_depth": MAX_JSON_DEPTH
        }
    }))
}

async fn open_storage<'a>(
    db_path: &str,
    slot: &'a mut Option<SqliteStorage>,
) -> Result<&'a SqliteStorage, Failure> {
    if slot.is_none() {
        *slot = Some(
            SqliteStorage::open(db_path)
                .await
                .map_err(adapter_failure)?,
        );
    }
    slot.as_ref()
        .ok_or_else(|| Failure::new("INTERNAL_ERROR", "storage handle unavailable"))
}

async fn typed_store(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
) -> Result<Value, Failure> {
    let request: StoreTypedRequest = serde_json::from_value(Value::Object(payload.clone()))
        .map_err(|error| Failure::new("INVALID_REQUEST", error.to_string()))?;
    let storage = open_storage(db_path, slot).await?;
    let response = storage
        .store_typed(request)
        .await
        .map_err(adapter_failure)?;
    serde_json::to_value(response)
        .map_err(|error| Failure::new("SERIALIZATION_ERROR", error.to_string()))
}

async fn finding_transition(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
) -> Result<Value, Failure> {
    let request: TransitionFindingRequest = serde_json::from_value(Value::Object(payload.clone()))
        .map_err(|error| Failure::new("INVALID_REQUEST", error.to_string()))?;
    let storage = open_storage(db_path, slot).await?;
    let response = storage
        .transition_finding(request)
        .await
        .map_err(adapter_failure)?;
    serde_json::to_value(response)
        .map_err(|error| Failure::new("SERIALIZATION_ERROR", error.to_string()))
}

async fn compile_context(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
) -> Result<Value, Failure> {
    let request: CompileRequest = serde_json::from_value(Value::Object(payload.clone()))
        .map_err(|error| Failure::new("INVALID_REQUEST", error.to_string()))?;
    if request.work_item_id.trim().is_empty() {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "work_item_id must not be empty",
        ));
    }
    if request.max_chars == 0 {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "max_chars must be greater than zero",
        ));
    }

    let storage = open_storage(db_path, slot).await?;
    let compiled = match request.head_sha.as_deref() {
        Some(anchor) => {
            compile_at_anchor(
                storage,
                &request.work_item_id,
                request.role,
                Some(anchor),
                request.max_chars,
            )
            .await
        }
        None => {
            compile(
                storage,
                &request.work_item_id,
                request.role,
                request.max_chars,
            )
            .await
        }
    }
    .map_err(adapter_failure)?;
    serde_json::to_value(compiled)
        .map_err(|error| Failure::new("SERIALIZATION_ERROR", error.to_string()))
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
    let memory_id = storage.store(entry).await.map_err(adapter_failure)?;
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
        Some(value) => value
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .filter(|v| *v > 0)
            .ok_or_else(|| Failure::new("INVALID_REQUEST", "limit must be a positive integer"))?,
    };
    let threshold = match payload.get("threshold") {
        None | Some(Value::Null) => DEFAULT_THRESHOLD,
        Some(value) => match value.as_f64() {
            Some(v) if v.is_finite() && (0.0..=1.0).contains(&v) => v as f32,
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
        Some(value) => value
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .filter(|v| *v > 0)
            .ok_or_else(|| {
                Failure::new("INVALID_REQUEST", "max_chars must be a positive integer")
            })?,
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
    let entries = storage.query(&query).await.map_err(adapter_failure)?;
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
            "provenance": metadata.pointer("/_so_contract/provenance")
                .filter(|value| value.is_object()).cloned().unwrap_or_else(|| json!({})),
            "created_at": created_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            "score": score,
        }));
    }
    Ok(json!({
        "entries": rendered,
        "entries_included": rendered.len(),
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
    let fraction = &bytes[20..];
    (1..=9).contains(&fraction.len()) && fraction.iter().all(u8::is_ascii_digit)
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
            "CONFLICT",
            "NOT_FOUND",
        ] {
            assert!(!is_retryable(code), "{code} must not be retryable");
        }
    }

    #[test]
    fn adapter_error_categories_map_to_protocol_codes() {
        assert_eq!(
            adapter_failure(AdapterError::Validation("x".into())).code,
            "INVALID_REQUEST"
        );
        assert_eq!(
            adapter_failure(AdapterError::Conflict("x".into())).code,
            "CONFLICT"
        );
        assert_eq!(
            adapter_failure(AdapterError::NotFound("x".into())).code,
            "NOT_FOUND"
        );
        assert_eq!(
            adapter_failure(AdapterError::Storage("x".into())).code,
            "STORAGE_ERROR"
        );
    }

    #[test]
    fn v02_capabilities_echo_contract_version_and_operations() {
        let value = capabilities().unwrap();
        assert_eq!(value["contract_version"], CONTRACT_VERSION);
        assert!(value["operations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "retrieve"));
        assert!(value["operations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "typed_store"));
    }

    #[test]
    fn work_item_id_requires_canonical_uuid_v4() {
        assert!(is_work_item_id("wi_550e8400-e29b-41d4-a716-446655440000"));
        assert!(!is_work_item_id("wi_550E8400-E29B-41D4-A716-446655440000"));
        assert!(!is_work_item_id("550e8400-e29b-41d4-a716-446655440000"));
    }

    #[test]
    fn response_depth_boundary_is_enforced() {
        fn nested(depth: usize) -> Value {
            let mut value = Value::String("leaf".into());
            for index in 0..depth {
                value = if index % 2 == 0 {
                    json!([value])
                } else {
                    json!({"next": value})
                };
            }
            value
        }
        assert!(json_depth_within(&nested(MAX_JSON_DEPTH - 1), 1));
        assert!(!json_depth_within(&nested(MAX_JSON_DEPTH), 1));
    }
}

#[derive(Debug)]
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

async fn handle(request: Value, db_path: &str, slot: &mut Option<SqliteStorage>) -> Value {
    let version = request
        .get("contract_version")
        .and_then(Value::as_str)
        .filter(|version| matches!(*version, "0.1" | "0.2"))
        .map(str::to_owned);

    let is_capabilities = request.get("operation").and_then(Value::as_str) == Some("capabilities");

    let mut response = handle_inner(request, db_path, slot).await;

    if let Some(version) = version {
        response["contract_version"] = json!(if is_capabilities {
            CONTRACT_VERSION
        } else {
            version.as_str()
        });
    }

    response
}
