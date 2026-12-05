use crate::adapter::AdapterError;
use crate::adapter::AdapterResult;
use chrono::DateTime;
use serde::Deserialize;
use serde::Serialize;
use sqlx::Row;
use sqlx::SqlitePool;
use std::collections::HashSet;

const FSM_STATES: [&str; 8] = [
    "INTAKE",
    "SPEC_FROZEN",
    "IMPLEMENTING",
    "CI_VERIFYING",
    "INDEPENDENT_REVIEW",
    "BOUNDED_FIX",
    "MERGE_GATED",
    "MERGED",
];

pub(super) const FUSE_STATUSES: [&str; 3] = ["armed", "triggered", "released"];

pub(super) const FUSE_REASONS: [&str; 4] = [
    "max_fix_rounds",
    "error_fingerprint_repeat",
    "session_rotate",
    "owner_override",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DefectVector {
    pub ci_failures: u64,
    pub blockers: u64,
    pub majors: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FuseStateSnapshot {
    pub status: String,
    pub reason: Option<String>,
    pub triggered_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConvergenceSnapshot {
    pub event_id: String,
    pub work_item_id: String,
    pub sequence: u64,
    pub state: String,
    pub recorded_at: String,
    pub source: String,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub vector: DefectVector,
    pub fix_round: u64,
    pub error_fingerprints: Vec<String>,
    pub fuse_state: FuseStateSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FixRoundRecord {
    pub record_id: String,
    pub work_item_id: String,
    pub fix_round: u64,
    pub attempt_record_id: String,
    pub head_sha: Option<String>,
    pub recorded_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FingerprintOccurrence {
    pub occurrence_id: String,
    pub work_item_id: String,
    pub fingerprint: String,
    pub attempt_record_id: Option<String>,
    pub anchor_id: Option<String>,
    pub observed_at: String,
    pub source_event_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FingerprintSummary {
    pub fingerprint: String,
    pub occurrence_count: u64,
    pub occurrences: Vec<FingerprintOccurrence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FuseEvent {
    pub fuse_event_id: String,
    pub work_item_id: String,
    pub sequence: u64,
    pub status: String,
    pub reason: Option<String>,
    pub recorded_at: String,
    pub triggered_at: Option<String>,
    pub trigger_event_id: Option<String>,
    pub related_fingerprint: Option<String>,
    pub policy_reference: Option<String>,
    pub originating_session: Option<String>,
    /// Required on a release event; points to the immutable trigger row.
    pub trigger_fuse_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnchorReference {
    pub anchor_id: String,
    pub repo: String,
    pub base_sha: String,
    pub head_sha: String,
    pub ci_state: String,
    pub checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConvergenceHistory {
    pub work_item_id: String,
    pub latest_snapshot: Option<ConvergenceSnapshot>,
    pub snapshots: Vec<ConvergenceSnapshot>,
    pub fix_round_history: Vec<FixRoundRecord>,
    pub current_fix_round: u64,
    pub fingerprints: Vec<FingerprintSummary>,
    pub current_fuse: Option<FuseEvent>,
    pub fuse_history: Vec<FuseEvent>,
    pub associated_anchors: Vec<AnchorReference>,
}

pub(super) fn validate_snapshot(snapshot: &ConvergenceSnapshot) -> AdapterResult<()> {
    validate_identifier(&snapshot.event_id, "event_id")?;
    validate_work_item(&snapshot.work_item_id)?;
    validate_timestamp(&snapshot.recorded_at)?;

    if snapshot.sequence == 0 || snapshot.sequence > i64::MAX as u64 {
        return Err(code_error(
            "INVALID_SEQUENCE",
            "snapshot sequence must be a positive integer",
        ));
    }

    if !FSM_STATES.contains(&snapshot.state.as_str()) {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "unknown convergence FSM state",
        ));
    }

    if snapshot.source.trim().is_empty() {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "snapshot source is required",
        ));
    }

    if snapshot.fix_round > i64::MAX as u64 {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "fix_round exceeds SQLite integer range",
        ));
    }

    validate_optional_sha(snapshot.base_sha.as_deref())?;
    validate_optional_sha(snapshot.head_sha.as_deref())?;

    let mut unique_fingerprints = HashSet::new();
    for fingerprint in &snapshot.error_fingerprints {
        validate_fingerprint(fingerprint)?;
        if !unique_fingerprints.insert(fingerprint) {
            return Err(code_error(
                "INVALID_CONVERGENCE_EVENT",
                "error_fingerprints must not contain duplicate digests",
            ));
        }
    }

    let fuse = &snapshot.fuse_state;
    if !FUSE_STATUSES.contains(&fuse.status.as_str()) {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "unknown fuse status",
        ));
    }

    if let Some(reason) = fuse.reason.as_deref() {
        if !FUSE_REASONS.contains(&reason) {
            return Err(code_error(
                "INVALID_CONVERGENCE_EVENT",
                "unknown fuse reason",
            ));
        }
    }

    validate_optional_timestamp(fuse.triggered_at.as_deref())?;

    if fuse.status == "armed" && (fuse.reason.is_some() || fuse.triggered_at.is_some()) {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "armed fuse snapshot cannot contain trigger fields",
        ));
    }

    if fuse.status == "triggered" && (fuse.reason.is_none() || fuse.triggered_at.is_none()) {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "triggered fuse snapshot requires reason and triggered_at",
        ));
    }

    if fuse.status == "released" && (fuse.reason.is_none() || fuse.triggered_at.is_none()) {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "released fuse snapshot must preserve reason and triggered_at",
        ));
    }

    Ok(())
}

pub(super) fn validate_identifier(value: &str, field: &str) -> AdapterResult<()> {
    if value.trim().is_empty() || value.len() > 128 {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            format!("{field} must be non-empty and at most 128 bytes"),
        ));
    }
    Ok(())
}

pub(super) fn validate_work_item(value: &str) -> AdapterResult<()> {
    validate_identifier(value, "work_item_id")
}

pub(super) fn validate_timestamp(value: &str) -> AdapterResult<()> {
    if DateTime::parse_from_rfc3339(value).is_err() {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "timestamp must be RFC3339",
        ));
    }
    Ok(())
}

pub(super) fn validate_optional_timestamp(value: Option<&str>) -> AdapterResult<()> {
    if let Some(value) = value {
        validate_timestamp(value)?;
    }
    Ok(())
}

pub(super) fn validate_sha(value: &str) -> AdapterResult<()> {
    let valid_length = value.len() == 40 || value.len() == 64;
    if !valid_length
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(code_error(
            "INVALID_ANCHOR",
            "SHA must be a full lowercase 40- or 64-character hexadecimal value",
        ));
    }
    Ok(())
}

pub(super) fn validate_optional_sha(value: Option<&str>) -> AdapterResult<()> {
    if let Some(value) = value {
        validate_sha(value)?;
    }
    Ok(())
}

pub(super) fn validate_fingerprint(value: &str) -> AdapterResult<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "fingerprint must be exactly 64 lowercase hexadecimal characters",
        ));
    }
    Ok(())
}

pub(super) async fn ensure_memory_reference(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    work_item_id: &str,
    memory_id: &str,
    expected_type: &str,
) -> AdapterResult<()> {
    let memory_type: Option<String> = sqlx::query_scalar(
        "SELECT memory_type FROM engineering_memories
         WHERE work_item_id = ? AND memory_id = ?",
    )
    .bind(work_item_id)
    .bind(memory_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage_error)?;

    if memory_type.as_deref() != Some(expected_type) {
        return Err(code_error(
            "POLICY_REFERENCE_INVALID",
            format!("referenced {expected_type} record does not exist in this WorkItem"),
        ));
    }

    Ok(())
}

pub(super) fn decode_snapshot(row: &sqlx::sqlite::SqliteRow) -> AdapterResult<ConvergenceSnapshot> {
    let vector_json: String = row.try_get("vector_json").map_err(storage_error)?;
    let fingerprints_json: String = row
        .try_get("error_fingerprints_json")
        .map_err(storage_error)?;
    let fuse_state_json: String = row.try_get("fuse_state_json").map_err(storage_error)?;

    Ok(ConvergenceSnapshot {
        event_id: row.try_get("event_id").map_err(storage_error)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        sequence: row.try_get::<i64, _>("sequence").map_err(storage_error)? as u64,
        state: row.try_get("state").map_err(storage_error)?,
        recorded_at: row.try_get("recorded_at").map_err(storage_error)?,
        source: row.try_get("source").map_err(storage_error)?,
        base_sha: row.try_get("base_sha").map_err(storage_error)?,
        head_sha: row.try_get("head_sha").map_err(storage_error)?,
        vector: serde_json::from_str(&vector_json)?,
        fix_round: row.try_get::<i64, _>("fix_round").map_err(storage_error)? as u64,
        error_fingerprints: serde_json::from_str(&fingerprints_json)?,
        fuse_state: serde_json::from_str(&fuse_state_json)?,
    })
}

pub(super) fn decode_fuse(row: &sqlx::sqlite::SqliteRow) -> AdapterResult<FuseEvent> {
    Ok(FuseEvent {
        fuse_event_id: row.try_get("fuse_event_id").map_err(storage_error)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        sequence: row.try_get::<i64, _>("sequence").map_err(storage_error)? as u64,
        status: row.try_get("status").map_err(storage_error)?,
        reason: row.try_get("reason").map_err(storage_error)?,
        recorded_at: row.try_get("recorded_at").map_err(storage_error)?,
        triggered_at: row.try_get("triggered_at").map_err(storage_error)?,
        trigger_event_id: row.try_get("trigger_event_id").map_err(storage_error)?,
        related_fingerprint: row.try_get("related_fingerprint").map_err(storage_error)?,
        policy_reference: row.try_get("policy_reference").map_err(storage_error)?,
        originating_session: row.try_get("originating_session").map_err(storage_error)?,
        trigger_fuse_id: row.try_get("trigger_fuse_id").map_err(storage_error)?,
    })
}

pub(super) async fn load_anchor(
    pool: &SqlitePool,
    work_item_id: &str,
    anchor_id: &str,
) -> AdapterResult<Option<AnchorReference>> {
    let row = sqlx::query(
        "SELECT memory_id,
                json_extract(type_data_json, '$.data.repo') AS repo,
                json_extract(type_data_json, '$.data.base_sha') AS base_sha,
                json_extract(type_data_json, '$.data.head_sha') AS head_sha,
                json_extract(type_data_json, '$.data.ci_state') AS ci_state,
                json_extract(type_data_json, '$.data.checked_at') AS checked_at
         FROM engineering_memories
         WHERE work_item_id = ? AND memory_id = ? AND memory_type = 'anchor'",
    )
    .bind(work_item_id)
    .bind(anchor_id)
    .fetch_optional(pool)
    .await
    .map_err(storage_error)?;

    row.map(|row| {
        Ok(AnchorReference {
            anchor_id: row.try_get("memory_id").map_err(storage_error)?,
            repo: row.try_get("repo").map_err(storage_error)?,
            base_sha: row.try_get("base_sha").map_err(storage_error)?,
            head_sha: row.try_get("head_sha").map_err(storage_error)?,
            ci_state: row.try_get("ci_state").map_err(storage_error)?,
            checked_at: row.try_get("checked_at").map_err(storage_error)?,
        })
    })
    .transpose()
}

pub(super) fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(
        error,
        sqlx::Error::Database(database_error)
            if database_error.is_unique_violation()
    )
}

pub(super) fn code_error(code: &str, message: impl std::fmt::Display) -> AdapterError {
    AdapterError::Validation(format!("{code}: {message}"))
}

pub(super) fn storage_error(error: impl std::fmt::Display) -> AdapterError {
    AdapterError::Storage(error.to_string())
}
