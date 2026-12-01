// Typed engineering-memory storage contract and SQLite implementation.
//
// This module is additive. It does not read from or modify the legacy `memories`
// table. Compilation depends on `TypedMemoryStore`, not on `SqliteStorage`.

use async_trait::async_trait;
use serde::{de::DeserializeOwned, Serialize};
use sqlx::{Row, SqlitePool};

use crate::adapter::AdapterError;
use crate::adapter::models::{
    CheckArtifactFields, CompiledItem, DeterministicCheckResult, DiffArtifactFields,
    FindingState, MemoryStatus, MissingItem, MissingReason, QueryTypedForCompileRequest,
    QueryTypedForCompileResponse, StoreTypedRequest, StoreTypedResponse,
    TransitionFindingRequest, TransitionFindingResponse, TypedMemoryFields,
    TypedMemoryKind, TypedMemoryRecord,
};

pub type AdapterResult<T> = Result<T, AdapterError>;

const TYPED_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS typed_memories (
    memory_id       TEXT PRIMARY KEY NOT NULL,
    work_item_id    TEXT NOT NULL,
    memory_type     TEXT NOT NULL,
    schema_version  INTEGER NOT NULL,
    content_json    TEXT NOT NULL,
    status_json     TEXT NOT NULL,
    content_hash    TEXT NOT NULL,
    canonical_json  TEXT NOT NULL,
    created_at      TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CHECK (length(memory_id) > 0),
    CHECK (length(work_item_id) > 0),
    CHECK (length(content_hash) > 0),
    CHECK (schema_version > 0)
);

CREATE INDEX IF NOT EXISTS idx_typed_memories_work_item_type_hash
    ON typed_memories(work_item_id, memory_type, content_hash, memory_id);

CREATE INDEX IF NOT EXISTS idx_typed_memories_work_item_status
    ON typed_memories(work_item_id, status_json);

CREATE TABLE IF NOT EXISTS typed_memory_idempotency (
    idempotency_key TEXT PRIMARY KEY NOT NULL,
    memory_id       TEXT NOT NULL,
    content_hash    TEXT NOT NULL,
    response_json   TEXT NOT NULL,
    created_at      TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    FOREIGN KEY(memory_id) REFERENCES typed_memories(memory_id)
);

CREATE TABLE IF NOT EXISTS typed_finding_state (
    finding_id      TEXT PRIMARY KEY NOT NULL,
    work_item_id    TEXT NOT NULL,
    state_json      TEXT NOT NULL,
    revision        INTEGER NOT NULL CHECK (revision >= 0),
    updated_at      TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS typed_finding_transitions (
    transition_id  TEXT PRIMARY KEY NOT NULL,
    finding_id     TEXT NOT NULL,
    from_state     TEXT NOT NULL,
    to_state       TEXT NOT NULL,
    revision       INTEGER NOT NULL CHECK (revision >= 0),
    evidence_json  TEXT NOT NULL,
    response_json  TEXT NOT NULL,
    created_at     TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    FOREIGN KEY(finding_id) REFERENCES typed_finding_state(finding_id)
);

CREATE INDEX IF NOT EXISTS idx_typed_finding_transitions_finding_revision
    ON typed_finding_transitions(finding_id, revision);
"#;

/// Storage boundary used by the context compiler.
///
/// The compiler must accept this trait (or `dyn TypedMemoryStore`) rather than
/// depending on `SqliteStorage`, allowing deterministic tests to provide an
/// in-memory or fixture-backed implementation.
#[async_trait]
pub trait TypedMemoryStore: Send + Sync {
    async fn store_typed(
        &self,
        request: StoreTypedRequest,
    ) -> AdapterResult<StoreTypedResponse>;

    async fn query_typed_for_compile(
        &self,
        request: QueryTypedForCompileRequest,
    ) -> AdapterResult<QueryTypedForCompileResponse>;

    async fn transition_finding(
        &self,
        request: TransitionFindingRequest,
    ) -> AdapterResult<TransitionFindingResponse>;
}

/// Ensure the additive typed-memory schema exists.
///
/// Call this from the SQLite storage initialization path. The legacy schema is
/// intentionally untouched.
pub async fn initialize_typed_schema(pool: &SqlitePool) -> AdapterResult<()> {
    for statement in TYPED_SCHEMA.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query(statement)
            .execute(pool)
            .await
            .map_err(storage_error)?;
    }
    Ok(())
}

/// SQLite-backed typed-memory operations.
///
/// This implementation is deliberately separate from the compiler. The
/// compiler sees only `TypedMemoryStore`.
#[async_trait]
impl TypedMemoryStore for super::SqliteStorage {
    async fn store_typed(
        &self,
        request: StoreTypedRequest,
    ) -> AdapterResult<StoreTypedResponse> {
        let request_json = serde_json::to_value(&request)?;
        let record_value = request_json
            .get("record")
            .cloned()
            .ok_or_else(|| AdapterError::Validation(
                "StoreTypedRequest.record is required".into(),
            ))?;

        let record: TypedMemoryRecord = serde_json::from_value(record_value)?;
        validate_record(&record)?;

        let canonical_json = canonical_json(&record)?;
        let idempotency_key = optional_string(&request_json, "idempotency_key");
        let content_hash = record.content_hash.clone();

        let mut tx = self.pool().begin().await.map_err(storage_error)?;

        if let Some(key) = idempotency_key.as_deref() {
            if key.trim().is_empty() {
                return Err(AdapterError::Validation(
                    "idempotency_key must not be empty".into(),
                ));
            }

            if let Some(row) = sqlx::query(
                "SELECT content_hash, response_json
                 FROM typed_memory_idempotency
                 WHERE idempotency_key = ?",
            )
            .bind(key)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?
            {
                let previous_hash: String = row.try_get("content_hash").map_err(storage_error)?;
                if previous_hash != content_hash {
                    return Err(AdapterError::Conflict(
                        "idempotency key was already used with different typed content".into(),
                    ));
                }

                let response_json: String =
                    row.try_get("response_json").map_err(storage_error)?;
                let response = serde_json::from_str(&response_json)?;
                tx.commit().await.map_err(storage_error)?;
                return Ok(response);
            }
        }

        if let Some(row) = sqlx::query(
            "SELECT canonical_json
             FROM typed_memories
             WHERE memory_id = ? OR content_hash = ?
             LIMIT 1",
        )
        .bind(&record.memory_id)
        .bind(&content_hash)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage_error)?
        {
            let existing: String = row.try_get("canonical_json").map_err(storage_error)?;
            if existing != canonical_json {
                return Err(AdapterError::Conflict(
                    "typed memory identity or content hash conflicts with different canonical content"
                        .into(),
                ));
            }
        } else {
            sqlx::query(
                "INSERT INTO typed_memories
                 (memory_id, work_item_id, memory_type, schema_version,
                  content_json, status_json, content_hash, canonical_json)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&record.memory_id)
            .bind(&record.work_item_id)
            .bind(serde_json::to_string(&record.memory_type)?)
            .bind(i64::from(record.schema_version))
            .bind(serde_json::to_string(&record.content)?)
            .bind(serde_json::to_string(&record.status)?)
            .bind(&record.content_hash)
            .bind(&canonical_json)
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;
        }

        let response_value = serde_json::json!({
            "record": record,
            "inserted": true,
            "replayed": false
        });
        let response: StoreTypedResponse = serde_json::from_value(response_value.clone())
            .map_err(|error| AdapterError::Internal(format!(
                "StoreTypedResponse contract mismatch: {error}"
            )))?;

        if let Some(key) = idempotency_key.as_deref() {
            sqlx::query(
                "INSERT INTO typed_memory_idempotency
                 (idempotency_key, memory_id, content_hash, response_json)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(key)
            .bind(&record.memory_id)
            .bind(&content_hash)
            .bind(serde_json::to_string(&response_value)?)
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;
        }

        tx.commit().await.map_err(storage_error)?;
        Ok(response)
    }

    async fn query_typed_for_compile(
        &self,
        request: QueryTypedForCompileRequest,
    ) -> AdapterResult<QueryTypedForCompileResponse> {
        let request_value = serde_json::to_value(&request)?;
        let work_item_id = required_string(&request_value, "work_item_id")?;
        let role = required_string(&request_value, "role")?;
        let anchor_sha = optional_string(&request_value, "anchor_sha");
        let include_types = request_value
            .get("include_types")
            .cloned()
            .unwrap_or(serde_json::Value::Null);

        if work_item_id.trim().is_empty() {
            return Err(AdapterError::Validation(
                "work_item_id must not be empty".into(),
            ));
        }

        let rows = sqlx::query(
            "SELECT memory_id, work_item_id, memory_type, schema_version,
                    content_json, status_json, content_hash, canonical_json
             FROM typed_memories
             WHERE work_item_id = ?
             ORDER BY memory_type ASC, content_hash ASC, memory_id ASC",
        )
        .bind(&work_item_id)
        .fetch_all(self.pool())
        .await
        .map_err(storage_error)?;

        let mut records = Vec::with_capacity(rows.len());

        for row in rows {
            let memory_id: String = row.try_get("memory_id").map_err(storage_error)?;
            let row_work_item_id: String =
                row.try_get("work_item_id").map_err(storage_error)?;
            let memory_type_json: String =
                row.try_get("memory_type").map_err(storage_error)?;
            let schema_version: i64 =
                row.try_get("schema_version").map_err(storage_error)?;
            let content_json: String =
                row.try_get("content_json").map_err(storage_error)?;
            let status_json: String =
                row.try_get("status_json").map_err(storage_error)?;
            let content_hash: String =
                row.try_get("content_hash").map_err(storage_error)?;

            let memory_type: TypedMemoryKind = serde_json::from_str(&memory_type_json)?;
            if !type_is_requested(&include_types, &memory_type)? {
                continue;
            }

            let content: TypedMemoryFields = serde_json::from_str(&content_json)?;
            let status: MemoryStatus = serde_json::from_str(&status_json)?;

            let record_value = serde_json::json!({
                "memory_id": memory_id,
                "work_item_id": row_work_item_id,
                "memory_type": memory_type,
                "schema_version": u32::try_from(schema_version).map_err(|_| {
                    AdapterError::Storage("invalid stored schema_version".into())
                })?,
                "content": content,
                "status": status,
                "content_hash": content_hash
            });

            let record: TypedMemoryRecord = serde_json::from_value(record_value)?;
            validate_record(&record)?;

            if !role_allows_record(&role, &record) {
                continue;
            }

            if let Some(expected_anchor) = anchor_sha.as_deref() {
                if !record_matches_anchor(&record, expected_anchor)? {
                    continue;
                }
            }

            records.push(record);
        }

        records.sort_by(|left, right| {
            kind_order(&left.memory_type)
                .cmp(&kind_order(&right.memory_type))
                .then_with(|| left.content_hash.as_bytes().cmp(right.content_hash.as_bytes()))
                .then_with(|| left.memory_id.as_bytes().cmp(right.memory_id.as_bytes()))
        });

        let compiled_items: Vec<CompiledItem> = records
            .iter()
            .map(|record| {
                let value = serde_json::json!({
                    "memory_id": record.memory_id,
                    "memory_type": record.memory_type,
                    "schema_version": record.schema_version,
                    "content": record.content,
                    "content_hash": record.content_hash
                });
                serde_json::from_value(value).map_err(|error| {
                    AdapterError::Internal(format!("CompiledItem contract mismatch: {error}"))
                })
            })
            .collect::<AdapterResult<Vec<_>>>()?;

        let missing_items = calculate_missing_items(&records, &request_value)?;
        let complete = missing_items.is_empty();

        let context_value = serde_json::json!({
            "work_item_id": work_item_id,
            "role": role,
            "items": compiled_items,
            "complete": complete,
            "missing_items": missing_items
        });

        let response_value = serde_json::json!({
            "context": context_value,
            "items": compiled_items,
            "missing_items": missing_items,
            "complete": complete
        });

        serde_json::from_value(response_value).map_err(|error| {
            AdapterError::Internal(format!(
                "QueryTypedForCompileResponse contract mismatch: {error}"
            ))
        })
    }

    async fn transition_finding(
        &self,
        request: TransitionFindingRequest,
    ) -> AdapterResult<TransitionFindingResponse> {
        let value = serde_json::to_value(&request)?;
        let finding_id = required_string(&value, "finding_id")?;
        let transition_id = required_string(&value, "transition_id")?;
        let work_item_id = required_string(&value, "work_item_id")?;
        let expected_revision = required_i64(&value, "expected_revision")?;
        let expected_state: FindingState = deserialize_field(&value, "expected_state")?;
        let new_state: FindingState = deserialize_field(&value, "new_state")?;
        let evidence_refs = value
            .get("evidence_refs")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([]));

        if finding_id.trim().is_empty()
            || transition_id.trim().is_empty()
            || work_item_id.trim().is_empty()
            || expected_revision < 0
        {
            return Err(AdapterError::Validation(
                "finding transition identifiers and revision are invalid".into(),
            ));
        }

        validate_finding_transition(
            &expected_state,
            &new_state,
            &evidence_refs,
        )?;

        let mut tx = self.pool().begin().await.map_err(storage_error)?;

        if let Some(row) = sqlx::query(
            "SELECT response_json FROM typed_finding_transitions
             WHERE transition_id = ?",
        )
        .bind(&transition_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage_error)?
        {
            let response_json: String =
                row.try_get("response_json").map_err(storage_error)?;
            let response = serde_json::from_str(&response_json)?;
            tx.commit().await.map_err(storage_error)?;
            return Ok(response);
        }

        let state_row = sqlx::query(
            "SELECT work_item_id, state_json, revision
             FROM typed_finding_state
             WHERE finding_id = ?",
        )
        .bind(&finding_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage_error)?
        .ok_or_else(|| AdapterError::NotFound(format!(
            "finding state not found: {finding_id}"
        )))?;

        let stored_work_item: String =
            state_row.try_get("work_item_id").map_err(storage_error)?;
        let stored_state_json: String =
            state_row.try_get("state_json").map_err(storage_error)?;
        let stored_revision: i64 =
            state_row.try_get("revision").map_err(storage_error)?;
        let stored_state: FindingState = serde_json::from_str(&stored_state_json)?;

        if stored_work_item != work_item_id
            || stored_state != expected_state
            || stored_revision != expected_revision
        {
            return Err(AdapterError::Conflict(
                "finding state or revision changed before transition".into(),
            ));
        }

        verify_transition_evidence(
            &mut tx,
            &finding_id,
            &work_item_id,
            &new_state,
            &evidence_refs,
        )
        .await?;

        let next_revision = expected_revision.checked_add(1).ok_or_else(|| {
            AdapterError::Storage("finding revision overflow".into())
        })?;

        let changed = sqlx::query(
            "UPDATE typed_finding_state
             SET state_json = ?, revision = ?, updated_at = CURRENT_TIMESTAMP
             WHERE finding_id = ? AND work_item_id = ?
               AND state_json = ? AND revision = ?",
        )
        .bind(serde_json::to_string(&new_state)?)
        .bind(next_revision)
        .bind(&finding_id)
        .bind(&work_item_id)
        .bind(&stored_state_json)
        .bind(expected_revision)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?
        .rows_affected();

        if changed != 1 {
            return Err(AdapterError::Conflict(
                "finding compare-and-swap transition lost".into(),
            ));
        }

        let response_value = serde_json::json!({
            "finding_id": finding_id,
            "state": new_state,
            "revision": next_revision,
            "transition_id": transition_id,
            "replayed": false
        });

        let response: TransitionFindingResponse =
            serde_json::from_value(response_value.clone()).map_err(|error| {
                AdapterError::Internal(format!(
                    "TransitionFindingResponse contract mismatch: {error}"
                ))
            })?;

        sqlx::query(
            "INSERT INTO typed_finding_transitions
             (transition_id, finding_id, from_state, to_state,
              revision, evidence_json, response_json)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&transition_id)
        .bind(&finding_id)
        .bind(stored_state_json)
        .bind(serde_json::to_string(&new_state)?)
        .bind(next_revision)
        .bind(serde_json::to_string(&evidence_refs)?)
        .bind(serde_json::to_string(&response_value)?)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;

        tx.commit().await.map_err(storage_error)?;
        Ok(response)
    }
}

fn validate_record(record: &TypedMemoryRecord) -> AdapterResult<()> {
    if record.memory_id.trim().is_empty()
        || record.work_item_id.trim().is_empty()
        || record.content_hash.trim().is_empty()
    {
        return Err(AdapterError::Validation(
            "memory_id, work_item_id and content_hash must not be empty".into(),
        ));
    }

    if record.schema_version == 0 {
        return Err(AdapterError::Validation(
            "schema_version must be greater than zero".into(),
        ));
    }

    if record.memory_type != record.content.kind() {
        return Err(AdapterError::Validation(
            "memory_type does not match content variant".into(),
        ));
    }

    if !is_sha256_hash(&record.content_hash) {
        return Err(AdapterError::Validation(
            "content_hash must be a sha256:<64-hex> digest".into(),
        ));
    }

    Ok(())
}

fn canonical_json<T: Serialize>(value: &T) -> AdapterResult<String> {
    let json = serde_json::to_value(value)?;
    let canonical = canonicalize(json);
    Ok(serde_json::to_string(&canonical)?)
}

fn canonicalize(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

            let mut result = serde_json::Map::new();
            for (key, value) in entries {
                result.insert(key, canonicalize(value));
            }
            serde_json::Value::Object(result)
        }
        serde_json::Value::Array(values) => {
            serde_json::Value::Array(values.into_iter().map(canonicalize).collect())
        }
        other => other,
    }
}

fn is_sha256_hash(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .map(|digest| {
            digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .unwrap_or(false)
}

fn optional_string(value: &serde_json::Value, key: &str) -> Option<String> {
    value.get(key).and_then(serde_json::Value::as_str).map(str::to_owned)
}

fn required_string(value: &serde_json::Value, key: &str) -> AdapterResult<String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| AdapterError::Validation(format!("{key} is required")))
}

fn required_i64(value: &serde_json::Value, key: &str) -> AdapterResult<i64> {
    value
        .get(key)
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| AdapterError::Validation(format!("{key} must be an integer")))
}

fn deserialize_field<T: DeserializeOwned>(
    value: &serde_json::Value,
    key: &str,
) -> AdapterResult<T> {
    let field = value
        .get(key)
        .cloned()
        .ok_or_else(|| AdapterError::Validation(format!("{key} is required")))?;
    serde_json::from_value(field).map_err(AdapterError::from)
}

fn type_is_requested(
    requested: &serde_json::Value,
    kind: &TypedMemoryKind,
) -> AdapterResult<bool> {
    if requested.is_null() {
        return Ok(true);
    }

    let values = requested.as_array().ok_or_else(|| {
        AdapterError::Validation("include_types must be an array".into())
    })?;

    for value in values {
        let parsed: TypedMemoryKind = serde_json::from_value(value.clone())?;
        if &parsed == kind {
            return Ok(true);
        }
    }
    Ok(false)
}

fn role_allows_record(role: &str, record: &TypedMemoryRecord) -> bool {
    match role {
        "reviewer" => matches!(
            record.memory_type,
            TypedMemoryKind::Invariant
                | TypedMemoryKind::Ruling
                | TypedMemoryKind::ExactAnchor
                | TypedMemoryKind::DiffArtifact
                | TypedMemoryKind::CheckArtifact
        ),
        "implementer" => !matches!(
            record.memory_type,
            TypedMemoryKind::AntiPattern
        ),
        "coordinator" => true,
        _ => false,
    }
}


fn kind_order(kind: &TypedMemoryKind) -> u8 {
    match kind {
        TypedMemoryKind::Invariant => 0,
        TypedMemoryKind::Ruling => 1,
        TypedMemoryKind::OpenFinding => 2,
        TypedMemoryKind::ExactAnchor => 3,
        TypedMemoryKind::DiffArtifact => 4,
        TypedMemoryKind::CheckArtifact => 5,
        TypedMemoryKind::Attempt => 6,
        TypedMemoryKind::AntiPattern => 7,
    }
}


fn validate_finding_transition(
    from: &FindingState,
    to: &FindingState,
    evidence_refs: &serde_json::Value,
) -> AdapterResult<()> {
    let edge_allowed = match (state_name(from).as_str(), state_name(to).as_str()) {
        ("open", "acknowledged")
        | ("open", "fixed")
        | ("open", "rejected")
        | ("open", "superseded")
        | ("acknowledged", "fixed")
        | ("acknowledged", "rejected")
        | ("acknowledged", "superseded")
        | ("fixed", "verified")
        | ("verified", "reopened") => true,
        _ => false,
    };

    if !edge_allowed {
        return Err(AdapterError::Validation(
            "finding transition edge is not permitted".into(),
        ));
    }

    if matches!(state_name(to).as_str(), "fixed" | "verified" | "reopened") {
        let refs = evidence_refs.as_array().map(Vec::as_slice).unwrap_or(&[]);
        if refs.is_empty() {
            return Err(AdapterError::Validation(
                "finding transition requires evidence_refs".into(),
            ));
        }
    }

    Ok(())
}

fn state_name(state: &FindingState) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

async fn verify_transition_evidence(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    finding_id: &str,
    work_item_id: &str,
    new_state: &FindingState,
    evidence_refs: &serde_json::Value,
) -> AdapterResult<()> {
    let target = state_name(new_state);
    if !matches!(target.as_str(), "fixed" | "verified" | "reopened") {
        return Ok(());
    }

    let refs = evidence_refs
        .as_array()
        .ok_or_else(|| AdapterError::Validation(
            "evidence_refs must be an array".into(),
        ))?;

    if refs.is_empty() {
        return Err(AdapterError::Validation(
            "evidence_refs must not be empty".into(),
        ));
    }

    for reference in refs {
        let reference_id = reference
            .as_str()
            .or_else(|| reference.get("memory_id").and_then(serde_json::Value::as_str))
            .ok_or_else(|| AdapterError::Validation(
                "each evidence reference must identify a memory_id".into(),
            ))?;

        let row = sqlx::query(
            "SELECT memory_type, content_json
             FROM typed_memories
             WHERE memory_id = ? AND work_item_id = ?",
        )
        .bind(reference_id)
        .bind(work_item_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage_error)?
        .ok_or_else(|| AdapterError::Validation(format!(
            "transition evidence is missing or outside work item: {reference_id}"
        )))?;

        let kind_json: String = row.try_get("memory_type").map_err(storage_error)?;
        let content_json: String = row.try_get("content_json").map_err(storage_error)?;
        let kind: TypedMemoryKind = serde_json::from_str(&kind_json)?;

        match target.as_str() {
            "fixed" if kind != TypedMemoryKind::DiffArtifact => {
                return Err(AdapterError::Validation(
                    "Fixed requires a matching DiffArtifact".into(),
                ));
            }
            "verified" if kind != TypedMemoryKind::CheckArtifact => {
                return Err(AdapterError::Validation(
                    "Verified requires a matching CheckArtifact".into(),
                ));
            }
            "reopened" if kind != TypedMemoryKind::OpenFinding => {
                return Err(AdapterError::Validation(
                    "Reopened requires an OpenFinding evidence record".into(),
                ));
            }
            _ => {}
        }

        let content: TypedMemoryFields = serde_json::from_str(&content_json)?;
        let content_value = serde_json::to_value(content)?;

        if target == "fixed" {
            let fields: DiffArtifactFields = serde_json::from_value(content_value)?;
            if fields.work_item_id != work_item_id || fields.finding_id != finding_id {
                return Err(AdapterError::Validation(
                    "DiffArtifact evidence does not match finding and work item".into(),
                ));
            }
        } else if target == "verified" {
            let fields: CheckArtifactFields = serde_json::from_value(content_value)?;
            if fields.work_item_id != work_item_id || fields.finding_id != finding_id {
                return Err(AdapterError::Validation(
                    "CheckArtifact evidence does not match finding and work item".into(),
                ));
            }
            if fields.result != DeterministicCheckResult::Passed {
                return Err(AdapterError::Validation(
                    "Verified requires a passing deterministic check".into(),
                ));
            }
        }
    }

    Ok(())
}

fn storage_error(error: impl std::fmt::Display) -> AdapterError {
    AdapterError::Storage(error.to_string())
}

fn record_matches_anchor(
    record: &TypedMemoryRecord,
    anchor_sha: &str,
) -> AdapterResult<bool> {
    let content = serde_json::to_value(&record.content)?;

    let matches = [
        content.get("base_sha").and_then(serde_json::Value::as_str),
        content.get("head_sha").and_then(serde_json::Value::as_str),
        content
            .get("fields")
            .and_then(|fields| fields.get("base_sha"))
            .and_then(serde_json::Value::as_str),
        content
            .get("fields")
            .and_then(|fields| fields.get("head_sha"))
            .and_then(serde_json::Value::as_str),
    ]
    .into_iter()
    .flatten()
    .any(|sha| sha == anchor_sha);

    Ok(matches)
}

fn calculate_missing_items(
    records: &[TypedMemoryRecord],
    request: &serde_json::Value,
) -> AdapterResult<Vec<MissingItem>> {
    let mut missing = Vec::new();
    let required = request
        .get("required_types")
        .and_then(serde_json::Value::as_array);

    if let Some(required) = required {
        for kind_value in required {
            let memory_type: TypedMemoryKind =
                serde_json::from_value(kind_value.clone())?;

            if !records
                .iter()
                .any(|record| record.memory_type == memory_type)
            {
                missing.push(MissingItem {
                    memory_type,
                    item_id: None,
                    requirement: "A record of this required memory type must be present"
                        .into(),
                    reason: MissingReason::RequiredTypeAbsent,
                });
            }
        }
    }

    missing.sort_by(|left, right| left.sort_key().cmp(&right.sort_key()));
    missing.dedup_by(|left, right| {
        left.memory_type == right.memory_type
            && left.item_id == right.item_id
            && left.reason == right.reason
            && left.requirement == right.requirement
    });

    Ok(missing)
}
