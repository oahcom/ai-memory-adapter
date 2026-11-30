//! Work-item-scoped structured engineering memory storage.

use std::collections::BTreeMap;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};

use crate::adapter::{AdapterError, AdapterResult};

pub const MAX_STRUCTURED_RECORDS: usize = 50;
pub const MAX_MEMORY_ID_BYTES: usize = 128;
pub const MAX_WORK_ITEM_ID_BYTES: usize = 128;
pub const MAX_CONTENT_BYTES: usize = 8192;
pub const ROLE_ISOLATION_POLICY_VERSION: &str = "reviewer-isolation-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRole {
    Implementer,
    Reviewer,
    Coordinator,
}

impl MemoryRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Implementer => "implementer",
            Self::Reviewer => "reviewer",
            Self::Coordinator => "coordinator",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryType {
    Invariant,
    Ruling,
    Blocker,
    Finding,
    Anchor,
    Attempt,
    AntiPattern,
}

impl MemoryType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invariant => "invariant",
            Self::Ruling => "ruling",
            Self::Blocker => "blocker",
            Self::Finding => "finding",
            Self::Anchor => "anchor",
            Self::Attempt => "attempt",
            Self::AntiPattern => "anti_pattern",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructuredMemory {
    pub memory_id: String,
    pub work_item_id: String,
    pub memory_type: MemoryType,
    pub schema_version: i64,
    pub content: String,
    pub status: Option<String>,
    pub severity: Option<String>,
    pub source_type: String,
    pub source_id: String,
    pub captured_at: DateTime<Utc>,
    pub author_role: String,
    pub supersedes: Option<String>,
    pub metadata: Value,
    pub priority: i64,
    pub effective_at: Option<DateTime<Utc>>,
    pub checked_at: Option<DateTime<Utc>>,
    pub occurrence_count: i64,
    pub verification_state: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct NewStructuredMemory {
    pub memory_id: String,
    pub work_item_id: String,
    pub memory_type: MemoryType,
    pub schema_version: i64,
    pub content: String,
    pub status: Option<String>,
    pub severity: Option<String>,
    pub source_type: String,
    pub source_id: String,
    pub captured_at: DateTime<Utc>,
    pub supersedes: Option<String>,
    pub metadata: Value,
    pub priority: i64,
    pub effective_at: Option<DateTime<Utc>>,
    pub checked_at: Option<DateTime<Utc>>,
    pub occurrence_count: i64,
    pub verification_state: String,
}

/// An opaque process-issued identity. Its fields cannot be constructed from
/// MemoryEntry or request JSON.
#[derive(Debug, Clone)]
pub struct StructuredPrincipal {
    role: MemoryRole,
    verified: bool,
    capability_valid: bool,
}

impl StructuredPrincipal {
    pub(crate) fn role(&self) -> MemoryRole {
        self.role
    }

    pub(crate) fn validate(&self, target: MemoryRole) -> AdapterResult<()> {
        if !self.verified || !self.capability_valid || self.role != target {
            return Err(isolation_error(
                "caller identity or capability cannot be verified",
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn test_verified(role: MemoryRole) -> Self {
        Self {
            role,
            verified: true,
            capability_valid: true,
        }
    }

    #[cfg(test)]
    pub(crate) fn test_unverified(role: MemoryRole) -> Self {
        Self {
            role,
            verified: false,
            capability_valid: false,
        }
    }
}

fn isolation_error(message: &str) -> AdapterError {
    AdapterError::Storage(format!("ROLE_ISOLATION_VIOLATION: {message}"))
}

fn canonical_value(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let sorted: BTreeMap<&String, Value> = object
                .iter()
                .map(|(key, value)| (key, canonical_value(value)))
                .collect();
            let mut result = Map::new();
            for (key, value) in sorted {
                result.insert(key.clone(), value);
            }
            Value::Object(result)
        }
        Value::Array(array) => Value::Array(array.iter().map(canonical_value).collect()),
        other => other.clone(),
    }
}

fn digest(value: &Value) -> AdapterResult<String> {
    let bytes = serde_json::to_vec(&canonical_value(value))
        .map_err(|error| AdapterError::Storage(format!("canonical JSON failed: {error}")))?;
    let hash = Sha256::digest(bytes);
    Ok(format!("sha256:{}", hex::encode(hash)))
}

fn record_content_hash(record: &NewStructuredMemory, author_role: &str) -> AdapterResult<String> {
    let mut value = serde_json::to_value(record)
        .map_err(|error| AdapterError::Storage(format!("record serialization failed: {error}")))?;
    let object = value.as_object_mut().ok_or_else(|| {
        AdapterError::Storage("record canonical representation is not an object".into())
    })?;
    object.remove("memory_id");
    object.remove("captured_at");
    object.insert("author_role".into(), Value::String(author_role.to_owned()));
    digest(&value)
}

fn validate_record(record: &NewStructuredMemory) -> AdapterResult<()> {
    if record.memory_id.is_empty() || record.memory_id.len() > MAX_MEMORY_ID_BYTES {
        return Err(AdapterError::Validation(
            "memory_id must contain 1..=128 UTF-8 bytes".into(),
        ));
    }
    if record.work_item_id.is_empty() || record.work_item_id.len() > MAX_WORK_ITEM_ID_BYTES {
        return Err(AdapterError::Validation(
            "work_item_id must contain 1..=128 UTF-8 bytes".into(),
        ));
    }
    if record.content.trim().is_empty() || record.content.len() > MAX_CONTENT_BYTES {
        return Err(AdapterError::Validation(
            "content must contain 1..=8192 UTF-8 bytes".into(),
        ));
    }
    if record.schema_version != 1 {
        return Err(AdapterError::Validation(
            "schema_version must equal 1".into(),
        ));
    }
    if record.source_id.is_empty() || record.source_id.len() > 128 {
        return Err(AdapterError::Validation(
            "source_id must contain 1..=128 bytes".into(),
        ));
    }
    if !matches!(
        record.source_type.as_str(),
        "conversation" | "user_instruction" | "execution_result" | "external_reference"
    ) {
        return Err(AdapterError::Validation("unsupported source_type".into()));
    }
    if !record.metadata.is_object() || record.metadata.as_object().is_some_and(|v| v.len() > 128) {
        return Err(AdapterError::Validation(
            "metadata must be an object with at most 128 properties".into(),
        ));
    }
    if record.occurrence_count < 0 {
        return Err(AdapterError::Validation(
            "occurrence_count must not be negative".into(),
        ));
    }
    if !matches!(
        record.verification_state.as_str(),
        "verified" | "unverified" | "unknown"
    ) {
        return Err(AdapterError::Validation(
            "invalid verification_state".into(),
        ));
    }
    Ok(())
}

pub struct StructuredMemoryStore {
    pool: SqlitePool,
}

impl StructuredMemoryStore {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Idempotently creates the independent structured-memory schema.
    pub async fn initialize(&self) -> AdapterResult<()> {
        let mut connection = self
            .pool
            .acquire()
            .await
            .map_err(|error| AdapterError::Storage(error.to_string()))?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await
            .map_err(|error| AdapterError::Storage(error.to_string()))?;

        let migration = async {
            sqlx::query(
                "CREATE TABLE IF NOT EXISTS structured_memories (
                    memory_id TEXT NOT NULL,
                    work_item_id TEXT NOT NULL CHECK(length(work_item_id) BETWEEN 1 AND 128),
                    memory_type TEXT NOT NULL,
                    schema_version INTEGER NOT NULL,
                    content TEXT NOT NULL,
                    status TEXT,
                    severity TEXT,
                    source_type TEXT NOT NULL,
                    source_id TEXT NOT NULL,
                    captured_at TEXT NOT NULL,
                    author_role TEXT NOT NULL,
                    supersedes TEXT,
                    metadata_json TEXT NOT NULL,
                    priority INTEGER NOT NULL DEFAULT 0,
                    effective_at TEXT,
                    checked_at TEXT,
                    occurrence_count INTEGER NOT NULL DEFAULT 0,
                    verification_state TEXT NOT NULL DEFAULT 'unknown',
                    content_hash TEXT NOT NULL,
                    PRIMARY KEY(work_item_id, memory_id),
                    UNIQUE(work_item_id, content_hash)
                )"
            ).execute(&mut *connection).await.map_err(|error| AdapterError::Storage(error.to_string()))?;
            sqlx::query("CREATE INDEX IF NOT EXISTS idx_structured_work_item_type ON structured_memories(work_item_id, memory_type, memory_id)")
                .execute(&mut *connection).await.map_err(|error| AdapterError::Storage(error.to_string()))?;
            Ok::<(), AdapterError>(())
        }.await;

        match migration {
            Ok(()) => {
                sqlx::query("COMMIT")
                    .execute(&mut *connection)
                    .await
                    .map_err(|error| AdapterError::Storage(error.to_string()))?;
                Ok(())
            }
            Err(error) => {
                let rollback = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                if let Err(rollback_error) = rollback {
                    return Err(AdapterError::Storage(format!(
                        "{error}; rollback failed: {rollback_error}"
                    )));
                }
                Err(error)
            }
        }
    }

    /// The author role is taken from the process-issued principal, never payload metadata.
    pub async fn insert(
        &self,
        record: NewStructuredMemory,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<bool> {
        validate_record(&record)?;
        principal.validate(principal.role())?;
        let author_role = principal.role().as_str();
        let content_hash = record_content_hash(&record, author_role)?;
        let metadata = serde_json::to_string(&canonical_value(&record.metadata))
            .map_err(|error| AdapterError::Storage(error.to_string()))?;
        let result = sqlx::query(
            "INSERT INTO structured_memories (
                memory_id, work_item_id, memory_type, schema_version, content, status, severity,
                source_type, source_id, captured_at, author_role, supersedes, metadata_json,
                priority, effective_at, checked_at, occurrence_count, verification_state, content_hash
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(work_item_id, content_hash) DO NOTHING"
        )
        .bind(&record.memory_id)
        .bind(&record.work_item_id)
        .bind(record.memory_type.as_str())
        .bind(record.schema_version)
        .bind(&record.content)
        .bind(&record.status)
        .bind(&record.severity)
        .bind(&record.source_type)
        .bind(&record.source_id)
        .bind(record.captured_at.to_rfc3339_opts(SecondsFormat::Nanos, true))
        .bind(author_role)
        .bind(&record.supersedes)
        .bind(metadata)
        .bind(record.priority)
        .bind(record.effective_at.map(|v| v.to_rfc3339_opts(SecondsFormat::Nanos, true)))
        .bind(record.checked_at.map(|v| v.to_rfc3339_opts(SecondsFormat::Nanos, true)))
        .bind(record.occurrence_count)
        .bind(&record.verification_state)
        .bind(content_hash)
        .execute(&self.pool).await
        .map_err(|error| AdapterError::Storage(error.to_string()))?;
        Ok(result.rows_affected() == 1)
    }

    /// Reviewer isolation is enforced in this SQL predicate, before rows are
    /// materialized. A second assertion below treats violations as fatal.
    pub async fn load_for_role(
        &self,
        work_item_id: &str,
        role: MemoryRole,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<Vec<StructuredMemory>> {
        if work_item_id.trim().is_empty() || work_item_id.len() > MAX_WORK_ITEM_ID_BYTES {
            return Err(AdapterError::Validation("invalid work_item_id".into()));
        }
        principal.validate(role)?;

        let sql = if role == MemoryRole::Reviewer {
            "SELECT * FROM structured_memories
             WHERE work_item_id = ?
               AND source_type != 'conversation'
               AND author_role != 'implementer'
               AND memory_type NOT IN ('attempt', 'anti_pattern')
               AND NOT (author_role = 'implementer' AND source_type = 'execution_result' AND verification_state != 'verified')
               AND json_valid(metadata_json)
               AND COALESCE(json_extract(metadata_json, '$.composite_summary'), 0) != 1
             ORDER BY memory_id COLLATE BINARY"
        } else {
            "SELECT * FROM structured_memories WHERE work_item_id = ? ORDER BY memory_id COLLATE BINARY"
        };

        let rows = sqlx::query(sql)
            .bind(work_item_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|error| {
                if role == MemoryRole::Reviewer {
                    isolation_error(&format!("reviewer storage query failed: {error}"))
                } else {
                    AdapterError::Storage(error.to_string())
                }
            })?;

        let mut result = Vec::with_capacity(rows.len());
        for row in rows {
            let memory = decode_row(&row)?;
            if role == MemoryRole::Reviewer && !reviewer_visible(&memory) {
                return Err(isolation_error(
                    "storage returned a reviewer-forbidden record",
                ));
            }
            result.push(memory);
        }
        if result.len() > MAX_STRUCTURED_RECORDS {
            return Err(AdapterError::Storage(
                "structured read exceeds 50 records".into(),
            ));
        }
        Ok(result)
    }
}

fn reviewer_visible(record: &StructuredMemory) -> bool {
    if record.source_type == "conversation"
        || record.author_role == "implementer"
        || matches!(
            record.memory_type,
            MemoryType::Attempt | MemoryType::AntiPattern
        )
        || record
            .metadata
            .get("composite_summary")
            .and_then(Value::as_bool)
            == Some(true)
    {
        return false;
    }
    if record.source_type == "execution_result" && record.verification_state != "verified" {
        return false;
    }
    if record.memory_type == MemoryType::Anchor && record.verification_state != "verified" {
        return false;
    }
    true
}

fn decode_row(row: &sqlx::sqlite::SqliteRow) -> AdapterResult<StructuredMemory> {
    let parse_time = |value: Option<String>| -> AdapterResult<Option<DateTime<Utc>>> {
        value
            .map(|value| {
                DateTime::parse_from_rfc3339(&value)
                    .map(|time| Some(time.with_timezone(&Utc)))
                    .map_err(|error| {
                        AdapterError::Storage(format!("invalid stored timestamp: {error}"))
                    })
            })
            .unwrap_or(Ok(None))
    };
    let memory_type = match row
        .try_get::<String, _>("memory_type")
        .map_err(db_error)?
        .as_str()
    {
        "invariant" => MemoryType::Invariant,
        "ruling" => MemoryType::Ruling,
        "blocker" => MemoryType::Blocker,
        "finding" => MemoryType::Finding,
        "anchor" => MemoryType::Anchor,
        "attempt" => MemoryType::Attempt,
        "anti_pattern" => MemoryType::AntiPattern,
        _ => return Err(isolation_error("unknown stored memory type")),
    };
    let captured_at =
        DateTime::parse_from_rfc3339(&row.try_get::<String, _>("captured_at").map_err(db_error)?)
            .map_err(|error| AdapterError::Storage(format!("invalid captured_at: {error}")))?
            .with_timezone(&Utc);
    let metadata_text: String = row.try_get("metadata_json").map_err(db_error)?;
    let metadata: Value = serde_json::from_str(&metadata_text)
        .map_err(|error| isolation_error(&format!("invalid stored metadata: {error}")))?;
    if !metadata.is_object() {
        return Err(isolation_error("stored metadata is not an object"));
    }
    Ok(StructuredMemory {
        memory_id: row.try_get("memory_id").map_err(db_error)?,
        work_item_id: row.try_get("work_item_id").map_err(db_error)?,
        memory_type,
        schema_version: row.try_get("schema_version").map_err(db_error)?,
        content: row.try_get("content").map_err(db_error)?,
        status: row.try_get("status").map_err(db_error)?,
        severity: row.try_get("severity").map_err(db_error)?,
        source_type: row.try_get("source_type").map_err(db_error)?,
        source_id: row.try_get("source_id").map_err(db_error)?,
        captured_at,
        author_role: row.try_get("author_role").map_err(db_error)?,
        supersedes: row.try_get("supersedes").map_err(db_error)?,
        metadata,
        priority: row.try_get("priority").map_err(db_error)?,
        effective_at: parse_time(row.try_get("effective_at").map_err(db_error)?)?,
        checked_at: parse_time(row.try_get("checked_at").map_err(db_error)?)?,
        occurrence_count: row.try_get("occurrence_count").map_err(db_error)?,
        verification_state: row.try_get("verification_state").map_err(db_error)?,
        content_hash: row.try_get("content_hash").map_err(db_error)?,
    })
}

fn db_error(error: sqlx::Error) -> AdapterError {
    AdapterError::Storage(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn store() -> StructuredMemoryStore {
        let pool = SqlitePool::connect("sqlite::memory:").await.expect("pool");
        let store = StructuredMemoryStore::new(pool);
        store.initialize().await.expect("schema");
        store
    }

    fn record(id: &str, kind: MemoryType, source: &str) -> NewStructuredMemory {
        NewStructuredMemory {
            memory_id: id.into(),
            work_item_id: "WI-1".into(),
            memory_type: kind,
            schema_version: 1,
            content: format!("content-{id}"),
            status: Some("open".into()),
            severity: Some("major".into()),
            source_type: source.into(),
            source_id: format!("source-{id}"),
            captured_at: Utc::now(),
            supersedes: None,
            metadata: json!({}),
            priority: 0,
            effective_at: None,
            checked_at: None,
            occurrence_count: 1,
            verification_state: "verified".into(),
        }
    }

    #[tokio::test]
    async fn reviewer_storage_query_excludes_private_records() {
        let store = store().await;
        let implementer = StructuredPrincipal::test_verified(MemoryRole::Implementer);
        let reviewer = StructuredPrincipal::test_verified(MemoryRole::Reviewer);
        let coordinator = StructuredPrincipal::test_verified(MemoryRole::Coordinator);

        let mut attempt = record("attempt", MemoryType::Attempt, "execution_result");
        attempt.verification_state = "verified".into();
        store
            .insert(attempt, &implementer)
            .await
            .expect("insert attempt");

        let anti = record("anti", MemoryType::AntiPattern, "user_instruction");
        store.insert(anti, &implementer).await.expect("insert anti");

        let conversation = record("conversation", MemoryType::Finding, "conversation");
        store
            .insert(conversation, &coordinator)
            .await
            .expect("insert conversation");

        let unverified = record("unverified", MemoryType::Finding, "execution_result");
        store
            .insert(unverified, &implementer)
            .await
            .expect("insert unverified");

        let trusted = record("trusted", MemoryType::Finding, "external_reference");
        store
            .insert(trusted, &reviewer)
            .await
            .expect("insert trusted");

        let implementer_view = store
            .load_for_role("WI-1", MemoryRole::Implementer, &implementer)
            .await
            .expect("implementer view");
        assert_eq!(implementer_view.len(), 5);
        let coordinator_view = store
            .load_for_role("WI-1", MemoryRole::Coordinator, &coordinator)
            .await
            .expect("coordinator view");
        assert_eq!(coordinator_view.len(), 5);

        let reviewer_view = store
            .load_for_role("WI-1", MemoryRole::Reviewer, &reviewer)
            .await
            .expect("reviewer view");
        assert_eq!(reviewer_view.len(), 1);
        assert!(
            reviewer_view
                .iter()
                .all(|record| record.memory_id == "trusted"),
            "reviewer must see only the trusted external reference"
        );
        assert!(!reviewer_view.iter().any(|item| matches!(
            item.memory_type,
            MemoryType::Attempt | MemoryType::AntiPattern
        )));
        assert!(!reviewer_view
            .iter()
            .any(|item| item.source_type == "conversation"));
    }

    #[tokio::test]
    async fn duplicate_content_is_scoped_to_work_item() {
        let store = store().await;
        let principal = StructuredPrincipal::test_verified(MemoryRole::Coordinator);
        let first = record("first", MemoryType::Finding, "external_reference");
        let mut second = first.clone();
        second.memory_id = "second".into();
        assert!(store.insert(first, &principal).await.expect("first insert"));
        assert!(!store
            .insert(second, &principal)
            .await
            .expect("duplicate insert"));
    }

    #[tokio::test]
    async fn unverified_reviewer_identity_fails_closed() {
        let store = store().await;
        let principal = StructuredPrincipal::test_unverified(MemoryRole::Reviewer);
        assert!(store
            .load_for_role("WI-1", MemoryRole::Reviewer, &principal)
            .await
            .is_err());
    }
}
