//! The first v0.2 engineering-memory persistence slice.
//!
//! This module deliberately implements only the `attempt` memory type.
//! It uses a dedicated SQLite table and does not change the legacy `memories`
//! table or the v0.1 `MemoryAdapter` protocol.
//!
//! `author_role` is persisted as an assertion supplied by the caller. It is
//! not an authenticated identity, capability, or authorization credential.

use std::{collections::HashSet, path::Path};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row, SqlitePool,
};

use super::{AdapterError, AdapterResult};

const MEMORY_TYPE_ATTEMPT: &str = "attempt";
const SCHEMA_VERSION: i64 = 1;
const MAX_CONTENT_BYTES: usize = 8192;
const MAX_METADATA_PROPERTIES: usize = 128;
const MAX_RELATED_FINDINGS: usize = 32;

/// Provenance source categories retained from the v0.1 contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineeringSourceType {
    Conversation,
    UserInstruction,
    ExecutionResult,
    ExternalReference,
}

/// Declared author role. This value is not proof of the caller's identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineeringAuthorRole {
    Coordinator,
    Implementer,
    Reviewer,
    System,
}

/// The kind of implementation activity represented by an Attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptKind {
    Implementation,
    Fix,
    Test,
    Review,
    Investigation,
}

/// The reported outcome of an Attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptResult {
    Succeeded,
    Failed,
    Inconclusive,
}

/// Lifecycle status for an Attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptStatus {
    Started,
    Completed,
    Aborted,
}

/// A v0.2 Attempt record.
///
/// The `memory_type` and `schema_version` fields are explicit so the serialized
/// representation carries the common-record discriminator and version.
/// This first slice accepts only `memory_type = "attempt"` and
/// `schema_version = 1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttemptMemoryRecord {
    pub memory_id: String,
    pub work_item_id: String,
    pub memory_type: String,
    pub schema_version: u32,
    pub content: String,
    pub status: AttemptStatus,
    pub source_type: EngineeringSourceType,
    pub source_id: String,
    pub captured_at: DateTime<Utc>,
    pub author_role: EngineeringAuthorRole,
    #[serde(default)]
    pub supersedes: Option<String>,
    #[serde(default = "empty_metadata")]
    pub metadata: Value,

    pub attempt_kind: AttemptKind,
    #[serde(default)]
    pub base_sha: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
    pub result: AttemptResult,
    #[serde(default)]
    pub error_fingerprint: Option<String>,
    #[serde(default)]
    pub related_findings: Vec<String>,
}

fn empty_metadata() -> Value {
    Value::Object(Default::default())
}

impl AttemptMemoryRecord {
    /// Validate the common v0.2 fields and the Attempt-specific fields.
    pub fn validate(&self) -> AdapterResult<()> {
        validate_identifier("memory_id", &self.memory_id)?;
        validate_identifier("work_item_id", &self.work_item_id)?;
        validate_identifier("source_id", &self.source_id)?;

        if self.memory_type != MEMORY_TYPE_ATTEMPT {
            return Err(validation_error(
                "this persistence slice accepts only memory_type=attempt",
            ));
        }

        if self.schema_version != SCHEMA_VERSION as u32 {
            return Err(validation_error("schema_version must be 1"));
        }

        if self.content.trim().is_empty() {
            return Err(validation_error("content must not be empty"));
        }
        if self.content.len() > MAX_CONTENT_BYTES {
            return Err(validation_error("content exceeds 8192 UTF-8 bytes"));
        }

        if let Some(supersedes) = &self.supersedes {
            validate_identifier("supersedes", supersedes)?;
            if supersedes == &self.memory_id {
                return Err(validation_error("a record cannot supersede itself"));
            }
        }

        let metadata = self
            .metadata
            .as_object()
            .ok_or_else(|| validation_error("metadata must be a JSON object"))?;
        if metadata.len() > MAX_METADATA_PROPERTIES {
            return Err(validation_error(
                "metadata must not contain more than 128 top-level properties",
            ));
        }

        if let Some(base_sha) = &self.base_sha {
            validate_git_sha("base_sha", base_sha)?;
        }
        if let Some(head_sha) = &self.head_sha {
            validate_git_sha("head_sha", head_sha)?;
        }

        if let Some(fingerprint) = &self.error_fingerprint {
            validate_error_fingerprint(fingerprint)?;
        }

        if self.related_findings.len() > MAX_RELATED_FINDINGS {
            return Err(validation_error(
                "related_findings must not contain more than 32 entries",
            ));
        }

        let mut seen_findings = HashSet::with_capacity(self.related_findings.len());
        for finding_id in &self.related_findings {
            validate_identifier("related_findings entry", finding_id)?;
            if !seen_findings.insert(finding_id) {
                return Err(validation_error(
                    "related_findings must not contain duplicate identifiers",
                ));
            }
        }

        Ok(())
    }
}

fn validation_error(message: impl Into<String>) -> AdapterError {
    AdapterError::Validation(message.into())
}

fn validate_identifier(field: &str, value: &str) -> AdapterResult<()> {
    if value.is_empty() || value.len() > 128 {
        return Err(validation_error(format!(
            "{field} must contain 1 to 128 UTF-8 bytes"
        )));
    }
    Ok(())
}

fn validate_git_sha(field: &str, value: &str) -> AdapterResult<()> {
    let valid_length = value.len() == 40 || value.len() == 64;
    if !valid_length || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(validation_error(format!(
            "{field} must be a 40- or 64-character hexadecimal SHA"
        )));
    }
    Ok(())
}

fn validate_error_fingerprint(value: &str) -> AdapterResult<()> {
    let Some(digest) = value.strip_prefix("sha256:") else {
        return Err(validation_error(
            "error_fingerprint must use the sha256:<64-hex-digits> format",
        ));
    };

    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(validation_error(
            "error_fingerprint must use the sha256:<64-hex-digits> format",
        ));
    }

    Ok(())
}

/// SQLite persistence for the v0.2 Attempt slice.
///
/// This store is independent of `SqliteStorage`: opening it creates or
/// upgrades only the dedicated `engineering_attempts` table.
pub struct AttemptMemoryStore {
    pool: SqlitePool,
}

impl AttemptMemoryStore {
    /// Open a file-backed SQLite database and initialize the Attempt table.
    pub async fn open(path: impl AsRef<Path>) -> AdapterResult<Self> {
        let options = SqliteConnectOptions::new()
            .filename(path.as_ref())
            .create_if_missing(true);

        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await
            .map_err(storage_error)?;

        let store = Self { pool };
        store.initialize_schema().await?;
        Ok(store)
    }

    async fn initialize_schema(&self) -> AdapterResult<()> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS engineering_attempts (
                memory_id TEXT PRIMARY KEY NOT NULL
                    CHECK (length(CAST(memory_id AS BLOB)) BETWEEN 1 AND 128),
                work_item_id TEXT NOT NULL
                    CHECK (length(CAST(work_item_id AS BLOB)) BETWEEN 1 AND 128),
                memory_type TEXT NOT NULL CHECK (memory_type = 'attempt'),
                schema_version INTEGER NOT NULL CHECK (schema_version = 1),
                content TEXT NOT NULL
                    CHECK (length(CAST(content AS BLOB)) BETWEEN 1 AND 8192),
                status TEXT NOT NULL
                    CHECK (status IN ('started', 'completed', 'aborted')),
                source_type TEXT NOT NULL
                    CHECK (source_type IN (
                        'conversation',
                        'user_instruction',
                        'execution_result',
                        'external_reference'
                    )),
                source_id TEXT NOT NULL
                    CHECK (length(CAST(source_id AS BLOB)) BETWEEN 1 AND 128),
                captured_at TEXT NOT NULL,
                author_role TEXT NOT NULL
                    CHECK (author_role IN (
                        'coordinator',
                        'implementer',
                        'reviewer',
                        'system'
                    )),
                supersedes TEXT,
                metadata_json TEXT NOT NULL,
                attempt_kind TEXT NOT NULL
                    CHECK (attempt_kind IN (
                        'implementation',
                        'fix',
                        'test',
                        'review',
                        'investigation'
                    )),
                base_sha TEXT,
                head_sha TEXT,
                result TEXT NOT NULL
                    CHECK (result IN ('succeeded', 'failed', 'inconclusive')),
                error_fingerprint TEXT,
                related_findings_json TEXT NOT NULL
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS
             idx_engineering_attempts_work_item_captured
             ON engineering_attempts(work_item_id, captured_at, memory_id)",
        )
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;

        Ok(())
    }

    /// Persist an Attempt record.
    ///
    /// Duplicate `memory_id` values are rejected by SQLite's primary-key
    /// constraint. Content-hash idempotency and supersession-chain validation
    /// are intentionally outside this first slice.
    pub async fn store_attempt(&self, record: &AttemptMemoryRecord) -> AdapterResult<String> {
        record.validate()?;

        let metadata_json = serde_json::to_string(&record.metadata)?;
        let related_findings_json = serde_json::to_string(&record.related_findings)?;

        sqlx::query(
            "INSERT INTO engineering_attempts (
                memory_id,
                work_item_id,
                memory_type,
                schema_version,
                content,
                status,
                source_type,
                source_id,
                captured_at,
                author_role,
                supersedes,
                metadata_json,
                attempt_kind,
                base_sha,
                head_sha,
                result,
                error_fingerprint,
                related_findings_json
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&record.memory_id)
        .bind(&record.work_item_id)
        .bind(&record.memory_type)
        .bind(i64::from(record.schema_version))
        .bind(&record.content)
        .bind(enum_to_string(record.status)?)
        .bind(enum_to_string(record.source_type)?)
        .bind(&record.source_id)
        .bind(
            record
                .captured_at
                .to_rfc3339_opts(SecondsFormat::Nanos, true),
        )
        .bind(enum_to_string(record.author_role)?)
        .bind(&record.supersedes)
        .bind(metadata_json)
        .bind(enum_to_string(record.attempt_kind)?)
        .bind(&record.base_sha)
        .bind(&record.head_sha)
        .bind(enum_to_string(record.result)?)
        .bind(&record.error_fingerprint)
        .bind(related_findings_json)
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;

        Ok(record.memory_id.clone())
    }

    /// Retrieve one Attempt by its memory identifier.
    pub async fn get_attempt(&self, memory_id: &str) -> AdapterResult<Option<AttemptMemoryRecord>> {
        validate_identifier("memory_id", memory_id)?;

        let row = sqlx::query(
            "SELECT
                memory_id,
                work_item_id,
                memory_type,
                schema_version,
                content,
                status,
                source_type,
                source_id,
                captured_at,
                author_role,
                supersedes,
                metadata_json,
                attempt_kind,
                base_sha,
                head_sha,
                result,
                error_fingerprint,
                related_findings_json
             FROM engineering_attempts
             WHERE memory_id = ?",
        )
        .bind(memory_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error)?;

        row.map(row_to_attempt).transpose()
    }

    /// Close the underlying connection pool.
    pub async fn close(self) {
        self.pool.close().await;
    }
}

fn row_to_attempt(row: sqlx::sqlite::SqliteRow) -> AdapterResult<AttemptMemoryRecord> {
    let captured_at_text: String = row.try_get("captured_at").map_err(storage_error)?;
    let captured_at = DateTime::parse_from_rfc3339(&captured_at_text)
        .map_err(|error| AdapterError::Storage(format!("invalid persisted captured_at: {error}")))?
        .with_timezone(&Utc);

    let metadata_json: String = row.try_get("metadata_json").map_err(storage_error)?;
    let related_findings_json: String = row
        .try_get("related_findings_json")
        .map_err(storage_error)?;

    let schema_version: i64 = row.try_get("schema_version").map_err(storage_error)?;
    let schema_version = u32::try_from(schema_version)
        .map_err(|error| AdapterError::Storage(format!("invalid schema_version: {error}")))?;

    let record = AttemptMemoryRecord {
        memory_id: row.try_get("memory_id").map_err(storage_error)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        memory_type: row.try_get("memory_type").map_err(storage_error)?,
        schema_version,
        content: row.try_get("content").map_err(storage_error)?,
        status: parse_enum(row.try_get("status").map_err(storage_error)?)?,
        source_type: parse_enum(row.try_get("source_type").map_err(storage_error)?)?,
        source_id: row.try_get("source_id").map_err(storage_error)?,
        captured_at,
        author_role: parse_enum(row.try_get("author_role").map_err(storage_error)?)?,
        supersedes: row.try_get("supersedes").map_err(storage_error)?,
        metadata: serde_json::from_str(&metadata_json)?,
        attempt_kind: parse_enum(row.try_get("attempt_kind").map_err(storage_error)?)?,
        base_sha: row.try_get("base_sha").map_err(storage_error)?,
        head_sha: row.try_get("head_sha").map_err(storage_error)?,
        result: parse_enum(row.try_get("result").map_err(storage_error)?)?,
        error_fingerprint: row.try_get("error_fingerprint").map_err(storage_error)?,
        related_findings: serde_json::from_str(&related_findings_json)?,
    };

    record.validate().map_err(|error| {
        AdapterError::Storage(format!(
            "persisted Attempt record failed validation: {error}"
        ))
    })?;

    Ok(record)
}

fn enum_to_string<T: Serialize>(value: T) -> AdapterResult<String> {
    let value = serde_json::to_value(value)?;
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| AdapterError::Internal("enum did not serialize as a string".into()))
}

fn parse_enum<T: for<'de> Deserialize<'de>>(value: String) -> AdapterResult<T> {
    serde_json::from_value(Value::String(value))
        .map_err(|error| AdapterError::Storage(format!("invalid persisted enum value: {error}")))
}

fn storage_error(error: sqlx::Error) -> AdapterError {
    AdapterError::Storage(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    fn sample_attempt() -> AttemptMemoryRecord {
        AttemptMemoryRecord {
            memory_id: format!("attempt-{}", Uuid::new_v4()),
            work_item_id: "work-item-001".into(),
            memory_type: MEMORY_TYPE_ATTEMPT.into(),
            schema_version: SCHEMA_VERSION as u32,
            content: "Ran the adapter integration test suite".into(),
            status: AttemptStatus::Completed,
            source_type: EngineeringSourceType::ExecutionResult,
            source_id: "executor-run-001".into(),
            captured_at: Utc::now(),
            author_role: EngineeringAuthorRole::Implementer,
            supersedes: None,
            metadata: json!({"suite": "integration"}),
            attempt_kind: AttemptKind::Test,
            base_sha: Some("0123456789abcdef0123456789abcdef01234567".into()),
            head_sha: Some("89abcdef0123456789abcdef0123456789abcdef".into()),
            result: AttemptResult::Succeeded,
            error_fingerprint: None,
            related_findings: vec!["finding-001".into()],
        }
    }

    fn temporary_database_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("attempt-memory-{}.sqlite", Uuid::new_v4()))
    }

    #[test]
    fn attempt_validation_accepts_a_valid_record() {
        assert!(sample_attempt().validate().is_ok());
    }

    #[test]
    fn attempt_validation_accepts_arbitrary_nonempty_work_item_ids() {
        let mut record = sample_attempt();
        record.work_item_id = "wi-any-nonempty-value".into();
        assert!(record.validate().is_ok());
    }

    #[test]
    fn attempt_validation_rejects_invalid_common_fields() {
        let mut record = sample_attempt();
        record.memory_id = String::new();
        assert!(record.validate().is_err());

        let mut record = sample_attempt();
        record.work_item_id = "x".repeat(129);
        assert!(record.validate().is_err());

        let mut record = sample_attempt();
        record.memory_type = "finding".into();
        assert!(record.validate().is_err());

        let mut record = sample_attempt();
        record.schema_version = 2;
        assert!(record.validate().is_err());

        let mut record = sample_attempt();
        record.content = "x".repeat(MAX_CONTENT_BYTES + 1);
        assert!(record.validate().is_err());
    }

    #[test]
    fn attempt_validation_rejects_invalid_attempt_fields() {
        let mut record = sample_attempt();
        record.base_sha = Some("not-a-sha".into());
        assert!(record.validate().is_err());

        let mut record = sample_attempt();
        record.error_fingerprint = Some("sha256:abc".into());
        assert!(record.validate().is_err());

        let mut record = sample_attempt();
        record.related_findings = (0..=MAX_RELATED_FINDINGS)
            .map(|index| format!("finding-{index}"))
            .collect();
        assert!(record.validate().is_err());

        let mut record = sample_attempt();
        record.related_findings = vec!["finding-001".into(), "finding-001".into()];
        assert!(record.validate().is_err());
    }

    #[test]
    fn attempt_validation_rejects_invalid_metadata_and_self_supersession() {
        let mut record = sample_attempt();
        record.metadata = json!([]);
        assert!(record.validate().is_err());

        let mut record = sample_attempt();
        record.metadata = Value::Object(
            (0..=MAX_METADATA_PROPERTIES)
                .map(|index| (format!("key-{index}"), json!(index)))
                .collect(),
        );
        assert!(record.validate().is_err());

        let mut record = sample_attempt();
        record.supersedes = Some(record.memory_id.clone());
        assert!(record.validate().is_err());
    }

    #[tokio::test]
    async fn attempt_is_persisted_and_read_back_after_reopening_sqlite() {
        let path = temporary_database_path();
        let expected = sample_attempt();

        let store = AttemptMemoryStore::open(&path).await.unwrap();
        let stored_id = store.store_attempt(&expected).await.unwrap();
        assert_eq!(stored_id, expected.memory_id);
        store.close().await;

        let reopened = AttemptMemoryStore::open(&path).await.unwrap();
        let actual = reopened
            .get_attempt(&expected.memory_id)
            .await
            .unwrap()
            .expect("persisted Attempt should be present");

        assert_eq!(actual, expected);
        assert!(reopened
            .get_attempt("attempt-that-does-not-exist")
            .await
            .unwrap()
            .is_none());

        reopened.close().await;
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn duplicate_memory_id_is_rejected_by_sqlite() {
        let path = temporary_database_path();
        let store = AttemptMemoryStore::open(&path).await.unwrap();
        let record = sample_attempt();

        store.store_attempt(&record).await.unwrap();
        let duplicate = store.store_attempt(&record).await;

        assert!(matches!(duplicate, Err(AdapterError::Storage(_))));

        store.close().await;
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn invalid_attempt_is_not_persisted() {
        let path = temporary_database_path();
        let store = AttemptMemoryStore::open(&path).await.unwrap();

        let mut record = sample_attempt();
        record.content.clear();

        assert!(matches!(
            store.store_attempt(&record).await,
            Err(AdapterError::Validation(_))
        ));
        assert!(store
            .get_attempt(&record.memory_id)
            .await
            .unwrap()
            .is_none());

        store.close().await;
        let _ = std::fs::remove_file(&path);
    }
}
