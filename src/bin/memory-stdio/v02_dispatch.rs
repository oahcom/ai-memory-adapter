//! v0.2 JSONL operation dispatch for the memory-stdio binary.
//!
//! Additive: v0.1 `store`/`retrieve` are untouched in the parent module.
//! This module owns parsing of the six v0.2 operations and their envelopes.

use ai_memory_adapter::adapter::AdapterError;
use ai_memory_adapter::engineering::{
    actor_parse, validate_work_item_id, ActorRole, Anchor, CiState, CompileRequest, CompileRole,
    RecordInput, RecordKind, RecordProvenance, RecordStatus, Severity, TransitionInput,
};
use ai_memory_adapter::storage::SqliteStorage;
use chrono::DateTime;
use serde_json::{json, Map, Value};

use super::{open_storage, required_str, Failure};

pub const V02_VERSION: &str = "0.2";

pub fn ok_response(request_id: &str, result: Value) -> Value {
    json!({
        "contract_version": V02_VERSION,
        "request_id": request_id,
        "ok": true,
        "result": result,
    })
}

pub fn error_response(request_id: &str, failure: &Failure) -> Value {
    json!({
        "contract_version": V02_VERSION,
        "request_id": request_id,
        "ok": false,
        "error": {
            "code": failure.code,
            "message": failure.message,
            "retryable": super::is_retryable(failure.code),
        },
    })
}

/// Maps a domain error to the contract §14 protocol code.
fn map_domain(error: AdapterError) -> Failure {
    let code = match error {
        AdapterError::InvalidRecord(_) => "INVALID_RECORD",
        AdapterError::InvalidRole(_) => "INVALID_ROLE",
        AdapterError::PolicyDenied(_) => "POLICY_DENIED",
        AdapterError::InvalidTransition(_) => "INVALID_TRANSITION",
        AdapterError::AnchorMissing => "ANCHOR_MISSING",
        AdapterError::StaleFencingToken(_) => "STALE_FENCING_TOKEN",
        AdapterError::InvalidAnchor(_) => "INVALID_ANCHOR",
        AdapterError::Digest(_) => "DIGEST_ERROR",
        AdapterError::InvalidBudget(_) => "INVALID_BUDGET",
        AdapterError::Validation(_) => "INVALID_REQUEST",
        AdapterError::Storage(_) => "STORAGE_ERROR",
        AdapterError::Serialization(_) => "SERIALIZATION_ERROR",
        AdapterError::Internal(_) => "INTERNAL_ERROR",
        AdapterError::Vector(_) => "INTERNAL_ERROR",
    };
    Failure::new(code, error.to_string())
}

fn role(payload: &Map<String, Value>) -> Result<ActorRole, Failure> {
    let raw = required_str(payload, "actor_role")?;
    actor_parse(&raw).map_err(|e| Failure::new("INVALID_ROLE", e.to_string()))
}

fn provenance(payload: &Map<String, Value>) -> Result<RecordProvenance, Failure> {
    let obj = payload
        .get("provenance")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Failure::new(
                "INVALID_RECORD",
                "provenance is required and must be an object",
            )
        })?;
    let source_type = required_str(obj, "source_type")?;
    let source_id = required_str(obj, "source_id")?;
    let captured_at = required_str(obj, "captured_at")?;
    let captured_at = DateTime::parse_from_rfc3339(&captured_at)
        .map(|t| t.with_timezone(&chrono::Utc))
        .map_err(|e| Failure::new("INVALID_RECORD", format!("invalid captured_at: {e}")))?;
    Ok(RecordProvenance {
        source_type,
        source_id,
        captured_at,
    })
}

fn kind(payload: &Map<String, Value>) -> Result<RecordKind, Failure> {
    let raw = required_str(payload, "kind")?;
    match raw.as_str() {
        "INVARIANT" => Ok(RecordKind::Invariant),
        "RULING" => Ok(RecordKind::Ruling),
        "FINDING" => Ok(RecordKind::Finding),
        "ATTEMPT" => Ok(RecordKind::Attempt),
        "ANTIPATTERN" => Ok(RecordKind::Antipattern),
        "ANCHOR" => Ok(RecordKind::Anchor),
        "CHECK_OUTPUT" => Ok(RecordKind::CheckOutput),
        "NOTE" => Ok(RecordKind::Note),
        _ => Err(Failure::new(
            "INVALID_RECORD",
            format!("unknown kind: {raw}"),
        )),
    }
}

fn opt_str(payload: &Map<String, Value>, field: &str) -> Option<String> {
    payload
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn opt_status(payload: &Map<String, Value>, field: &str) -> Result<Option<RecordStatus>, Failure> {
    match opt_str(payload, field).as_deref() {
        None => Ok(None),
        Some("OPEN") => Ok(Some(RecordStatus::Open)),
        Some("CLOSED") => Ok(Some(RecordStatus::Closed)),
        Some("SUPERSEDED") => Ok(Some(RecordStatus::Superseded)),
        Some(other) => Err(Failure::new(
            "INVALID_RECORD",
            format!("unknown status: {other}"),
        )),
    }
}

fn opt_severity(payload: &Map<String, Value>) -> Result<Option<Severity>, Failure> {
    match opt_str(payload, "severity").as_deref() {
        None => Ok(None),
        Some("BLOCKER") => Ok(Some(Severity::Blocker)),
        Some("MAJOR") => Ok(Some(Severity::Major)),
        Some("MINOR") => Ok(Some(Severity::Minor)),
        Some(other) => Err(Failure::new(
            "INVALID_RECORD",
            format!("unknown severity: {other}"),
        )),
    }
}

fn compile_role(payload: &Map<String, Value>) -> Result<CompileRole, Failure> {
    let raw = required_str(payload, "role")?;
    match raw.as_str() {
        "implementer" => Ok(CompileRole::Implementer),
        "reviewer" => Ok(CompileRole::Reviewer),
        "coordinator" => Ok(CompileRole::Coordinator),
        _ => Err(Failure::new("INVALID_ROLE", format!("unknown role: {raw}"))),
    }
}

fn positive_usize(payload: &Map<String, Value>, field: &str) -> Result<usize, Failure> {
    match payload
        .get(field)
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
    {
        Some(v) if v > 0 => Ok(v),
        _ => Err(Failure::new(
            "INVALID_BUDGET",
            format!("{field} must be a positive integer"),
        )),
    }
}

fn scope(payload: &Map<String, Value>) -> Result<String, Failure> {
    let raw = required_str(payload, "work_item_id")?;
    validate_work_item_id(&raw).map_err(|e| Failure::new("INVALID_ID", e.to_string()))?;
    Ok(raw)
}

/// Dispatches a v0.2 operation. `payload` is the request payload object.
pub async fn handle(
    request_id: &str,
    operation: &str,
    payload: &Map<String, Value>,
    db_path: &str,
    storage: &mut Option<SqliteStorage>,
) -> Value {
    let outcome = dispatch(request_id, operation, payload, db_path, storage).await;
    match outcome {
        Ok(result) => ok_response(request_id, result),
        Err(failure) => error_response(request_id, &failure),
    }
}

async fn dispatch(
    _request_id: &str,
    operation: &str,
    payload: &Map<String, Value>,
    db_path: &str,
    storage: &mut Option<SqliteStorage>,
) -> Result<Value, Failure> {
    match operation {
        "record.put" => {
            let r = role(payload)?;
            let w = scope(payload)?;
            let input = RecordInput {
                work_item_id: w,
                kind: kind(payload)?,
                content: required_str(payload, "content")?,
                status: opt_status(payload, "status")?,
                severity: opt_severity(payload)?,
                first_seen_sha: opt_str(payload, "first_seen_sha"),
                error_fingerprint: opt_str(payload, "error_fingerprint"),
                session_id: opt_str(payload, "session_id"),
                provenance: provenance(payload)?,
            };
            let store = open_storage(db_path, storage).await?;
            let (id, hash, inserted) = store.put_record(r, input).await.map_err(map_domain)?;
            Ok(json!({"record_id": id.to_string(), "content_hash": hash, "inserted": inserted}))
        }
        "record.transition" => {
            let r = role(payload)?;
            let w = scope(payload)?;
            let record_id = required_str(payload, "record_id")?
                .parse::<uuid::Uuid>()
                .map_err(|e| Failure::new("INVALID_RECORD", format!("invalid record_id: {e}")))?;
            let input = TransitionInput {
                work_item_id: w,
                record_id,
                from: opt_status(payload, "from")?
                    .ok_or_else(|| Failure::new("INVALID_TRANSITION", "from is required"))?,
                to: opt_status(payload, "to")?
                    .ok_or_else(|| Failure::new("INVALID_TRANSITION", "to is required"))?,
                artifact_sha: required_str(payload, "artifact_sha")?,
                provenance: provenance(payload)?,
            };
            let store = open_storage(db_path, storage).await?;
            let res = store
                .transition_record(r, input)
                .await
                .map_err(map_domain)?;
            Ok(json!({
                "record_id": res.record_id.to_string(),
                "from": res.from.as_str(),
                "to": res.to.as_str(),
                "artifact_sha": res.artifact_sha,
                "transition_id": res.transition_id.to_string(),
            }))
        }
        "anchor.set" => {
            let r = role(payload)?;
            let w = scope(payload)?;
            let ci_raw = required_str(payload, "ci_state")?;
            let ci_state = match ci_raw.as_str() {
                "UNKNOWN" => CiState::Unknown,
                "PASS" => CiState::Pass,
                "FAIL" => CiState::Fail,
                "RUNNING" => CiState::Running,
                _ => {
                    return Err(Failure::new(
                        "INVALID_ANCHOR",
                        format!("unknown ci_state: {ci_raw}"),
                    ))
                }
            };
            let token = payload
                .get("fencing_token")
                .and_then(Value::as_i64)
                .ok_or_else(|| Failure::new("INVALID_ANCHOR", "fencing_token is required"))?;
            let anchor = Anchor {
                work_item_id: w.clone(),
                repo: required_str(payload, "repo")?,
                branch: required_str(payload, "branch")?,
                base_sha: required_str(payload, "base_sha")?,
                head_sha: required_str(payload, "head_sha")?,
                ci_state,
                fencing_token: token,
                provenance: provenance(payload)?,
                updated_at: chrono::Utc::now(),
            };
            let store = open_storage(db_path, storage).await?;
            store.set_anchor(r, anchor).await.map_err(map_domain)?;
            Ok(json!({"work_item_id": w, "fencing_token": token, "updated": true}))
        }
        "anchor.get" => {
            let w = scope(payload)?;
            let store = open_storage(db_path, storage).await?;
            let anchor = store.get_anchor(&w).await.map_err(map_domain)?;
            Ok(json!({"anchor": anchor}))
        }
        "compile_context" => {
            let w = scope(payload)?;
            let req = CompileRequest {
                work_item_id: w,
                role: compile_role(payload)?,
                budget_chars: positive_usize(payload, "budget_chars")?,
                anchor_required: payload
                    .get("anchor_required")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| {
                        Failure::new("INVALID_REQUEST", "anchor_required is required")
                    })?,
                query: opt_str(payload, "query").unwrap_or_default(),
            };
            let store = open_storage(db_path, storage).await?;
            let out = store.compile_context(req).await.map_err(map_domain)?;
            Ok(serde_json::to_value(out)
                .map_err(|e| Failure::new("SERIALIZATION_ERROR", e.to_string()))?)
        }
        "breaker_state" => {
            let w = scope(payload)?;
            let store = open_storage(db_path, storage).await?;
            let out = store.breaker_state(&w).await.map_err(map_domain)?;
            Ok(json!({
                "work_item_id": out.work_item_id,
                "fix_rounds": out.fix_rounds,
                "open_bloker": out.open_blocker,
                "open_major": out.open_major,
                "fingerprint_repeats": out.fingerprint_repeats,
            }))
        }
        other => Err(Failure::new(
            "INVALID_OPERATION",
            format!("unsupported operation: {other}"),
        )),
    }
}
