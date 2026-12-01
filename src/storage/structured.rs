//! WorkItem-scoped access to typed engineering memories.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{sqlite::SqliteRow, Row};

use crate::{
    adapter::{AdapterError, AdapterResult},
    storage::{
        sqlite::SqliteStorage,
        typed_memory::{
            AuthorRole, EngineeringMemory, MemoryType, MemoryTypeData, SourceType,
            StoredEngineeringMemory,
        },
    },
};

pub type MemoryRole = AuthorRole;

pub const MAX_STRUCTURED_RECORDS: usize = 50;
pub const REVIEWER_POLICY_VERSION: &str = "reviewer-isolation-v1";

#[derive(Clone, Debug)]
pub struct StructuredPrincipal {
    role: AuthorRole,
    verified: bool,
    capability_valid: bool,
}

impl StructuredPrincipal {
    pub fn new(role: AuthorRole, verified: bool, capability_valid: bool) -> Self {
        Self {
            role,
            verified,
            capability_valid,
        }
    }

    pub fn role(&self) -> AuthorRole {
        self.role
    }

    pub fn is_verified(&self) -> bool {
        self.verified
    }

    pub fn capability_valid(&self) -> bool {
        self.capability_valid
    }

    pub fn validate(&self, requested_role: AuthorRole) -> AdapterResult<()> {
        if !self.verified || !self.capability_valid || self.role != requested_role {
            return Err(AdapterError::Storage("ROLE_ISOLATION_VIOLATION".to_owned()));
        }
        Ok(())
    }

    #[cfg(test)]
    fn test_verified(role: AuthorRole) -> Self {
        Self::new(role, true, true)
    }

    #[cfg(test)]
    fn test_unverified(role: AuthorRole) -> Self {
        Self::new(role, false, true)
    }
}

/// The severity field is persisted inside type_data_json, not as a SQL column.
/// This wrapper matches the existing typed-memory persistence representation.
#[derive(Serialize, Deserialize)]
struct PersistedTypeData {
    severity: Option<String>,
    data: MemoryTypeData,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StructuredMemory {
    pub stored: StoredEngineeringMemory,
    /// Read from metadata_json; missing values are represented as "unverified".
    pub verification_state: String,
}

impl StructuredMemory {
    pub fn memory(&self) -> &EngineeringMemory {
        &self.stored.memory
    }
}

pub struct StructuredMemoryStore {
    storage: SqliteStorage,
}

impl StructuredMemoryStore {
    pub fn new(storage: SqliteStorage) -> Self {
        Self { storage }
    }

    pub async fn insert(
        &self,
        mut memory: EngineeringMemory,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<bool> {
        principal.validate(principal.role())?;

        // The authenticated principal, rather than caller-supplied data,
        // determines the persisted author role.
        memory.author_role = principal.role();

        memory
            .validate()
            .map_err(|error| AdapterError::Storage(error.to_string()))?;

        // Use the domain model's canonical content hash. Do not independently
        // reconstruct the hash inputs here.
        let content_hash = memory
            .content_hash()
            .map_err(|error| AdapterError::Storage(error.to_string()))?;

        // Preserve the typed-memory storage format, including severity.
        let type_data_json = serde_json::to_string(&PersistedTypeData {
            severity: memory.severity.clone(),
            data: memory.data.clone(),
        })
        .map_err(|error| AdapterError::Storage(error.to_string()))?;

        let metadata_json = canonical_json(&memory.metadata)
            .map_err(|error| AdapterError::Storage(error.to_string()))?;

        // These are the 15 columns in the existing engineering_memories DDL.
        // severity and all type-specific fields live in type_data_json.
        let result = sqlx::query(
            "INSERT INTO engineering_memories (
                memory_id,
                work_item_id,
                memory_type,
                schema_version,
                content,
                status,
                source_type,
                source_id,
                author_role,
                captured_at,
                content_hash,
                supersedes,
                type_data_json,
                metadata_json,
                created_at
             ) VALUES (
                ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                strftime('%Y-%m-%dT%H:%M:%fZ','now')
             )
             ON CONFLICT(memory_id) DO NOTHING",
        )
        .bind(&memory.memory_id)
        .bind(&memory.work_item_id)
        .bind(memory.memory_type().as_str())
        .bind(i64::from(memory.schema_version))
        .bind(&memory.content)
        .bind(&memory.status)
        .bind(memory.source_type.as_str())
        .bind(&memory.source_id)
        .bind(memory.author_role.as_str())
        .bind(&memory.captured_at)
        .bind(content_hash)
        .bind(&memory.supersedes)
        .bind(type_data_json)
        .bind(metadata_json)
        .execute(self.storage.pool())
        .await
        .map_err(db_error)?;

        Ok(result.rows_affected() == 1)
    }

    pub async fn load_for_role(
        &self,
        work_item_id: &str,
        role: MemoryRole,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<Vec<StructuredMemory>> {
        if work_item_id.trim().is_empty() {
            return Err(AdapterError::Storage("work_item_id is required".to_owned()));
        }
        principal.validate(role)?;

        // Implementer and Coordinator are scoped only by WorkItem.
        // Reviewer receives the additional contractual visibility predicate.
        let sql = match role {
            AuthorRole::Implementer | AuthorRole::Coordinator => {
                "SELECT * FROM engineering_memories WHERE work_item_id = ?"
            }
            AuthorRole::Reviewer => {
                "SELECT * FROM engineering_memories
                 WHERE work_item_id = ?
                   AND source_type != 'conversation'
                   AND author_role != 'implementer'
                   AND memory_type NOT IN ('attempt', 'anti_pattern')
                   AND NOT (
                     author_role = 'implementer'
                     AND source_type = 'execution_result'
                     AND COALESCE(
                       json_extract(metadata_json, '$.verification_state'),
                       'unverified'
                     ) != 'verified'
                   )
                   AND json_valid(metadata_json)
                   AND COALESCE(
                     json_extract(metadata_json, '$.composite_summary'),
                     0
                   ) != 1"
            }
            _ => {
                return Err(AdapterError::Storage("unsupported role".to_owned()));
            }
        };

        let rows = sqlx::query(sql)
            .bind(work_item_id)
            .fetch_all(self.storage.pool())
            .await
            .map_err(db_error)?;

        let mut result = Vec::with_capacity(rows.len().min(MAX_STRUCTURED_RECORDS));

        for row in rows {
            let entry = decode_structured_row(&row)?;

            // Defense in depth for the Reviewer predicate. The SQL predicate
            // remains authoritative for row selection; this check prevents a
            // malformed or unexpected decoded record from entering context.
            if role == AuthorRole::Reviewer {
                let memory = entry.memory();

                if memory.source_type == SourceType::Conversation
                    || memory.author_role == AuthorRole::Implementer
                    || matches!(
                        memory.memory_type(),
                        MemoryType::Attempt | MemoryType::AntiPattern
                    )
                    || (memory.author_role == AuthorRole::Implementer
                        && memory.source_type == SourceType::ExecutionResult
                        && entry.verification_state != "verified")
                    || memory.metadata.get("composite_summary") == Some(&Value::Bool(true))
                {
                    continue;
                }
            }

            result.push(entry);
        }

        result.sort_by(|a, b| {
            a.memory()
                .memory_id
                .as_bytes()
                .cmp(b.memory().memory_id.as_bytes())
        });
        result.truncate(MAX_STRUCTURED_RECORDS);

        Ok(result)
    }
}

fn decode_structured_row(row: &SqliteRow) -> AdapterResult<StructuredMemory> {
    let memory_type: String = row.try_get("memory_type").map_err(db_error)?;
    let type_data_json: String = row.try_get("type_data_json").map_err(db_error)?;

    let persisted: PersistedTypeData = serde_json::from_str(&type_data_json).map_err(db_error)?;

    let data = persisted.data;
    if data.memory_type().as_str() != memory_type {
        return Err(AdapterError::Storage(
            "memory_type does not match type_data_json".to_owned(),
        ));
    }

    let source_type_text: String = row.try_get("source_type").map_err(db_error)?;
    let author_role_text: String = row.try_get("author_role").map_err(db_error)?;

    let source_type: SourceType =
        serde_json::from_str(&format!("\"{source_type_text}\"")).map_err(db_error)?;
    let author_role: AuthorRole =
        serde_json::from_str(&format!("\"{author_role_text}\"")).map_err(db_error)?;

    let metadata_json: String = row.try_get("metadata_json").map_err(db_error)?;
    let metadata: Value = serde_json::from_str(&metadata_json).map_err(db_error)?;

    let verification_state = metadata
        .get("verification_state")
        .and_then(Value::as_str)
        .unwrap_or("unverified")
        .to_owned();

    let memory = EngineeringMemory {
        memory_id: row.try_get("memory_id").map_err(db_error)?,
        work_item_id: row.try_get("work_item_id").map_err(db_error)?,
        schema_version: row.try_get::<i64, _>("schema_version").map_err(db_error)? as u32,
        content: row.try_get("content").map_err(db_error)?,
        status: row.try_get("status").map_err(db_error)?,
        severity: persisted.severity,
        source_type,
        source_id: row.try_get("source_id").map_err(db_error)?,
        author_role,
        captured_at: row.try_get("captured_at").map_err(db_error)?,
        supersedes: row.try_get("supersedes").map_err(db_error)?,
        metadata,
        data,
    };

    let content_hash: String = row.try_get("content_hash").map_err(db_error)?;

    Ok(StructuredMemory {
        stored: StoredEngineeringMemory {
            memory,
            content_hash,
            superseded_by: None,
            receipt: None,
            duplicate: false,
        },
        verification_state,
    })
}

fn canonical_json(value: &Value) -> Result<String, serde_json::Error> {
    fn normalize(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<_> = map.keys().collect();
                keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));

                let mut normalized = Map::new();
                for key in keys {
                    normalized.insert(key.clone(), normalize(&map[key]));
                }
                Value::Object(normalized)
            }
            Value::Array(values) => Value::Array(values.iter().map(normalize).collect()),
            other => other.clone(),
        }
    }

    serde_json::to_string(&normalize(value))
}

fn db_error(error: impl std::fmt::Display) -> AdapterError {
    AdapterError::Storage(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sqlx::{
        sqlite::{SqliteConnectOptions, SqlitePoolOptions},
        Row,
    };
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_DB: AtomicU64 = AtomicU64::new(0);

    async fn store() -> (StructuredMemoryStore, std::path::PathBuf) {
        let id = NEXT_DB.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ai-memory-structured-{}-{id}.sqlite",
            std::process::id()
        ));
        let storage = SqliteStorage::open(&path).await.unwrap();
        (StructuredMemoryStore::new(storage), path)
    }

    fn execution(id: &str, metadata: Value, kind: MemoryTypeData) -> EngineeringMemory {
        let severity = match kind.memory_type() {
            MemoryType::Blocker | MemoryType::Finding => Some("major".to_owned()),
            _ => None,
        };

        EngineeringMemory {
            memory_id: id.into(),
            work_item_id: "WI-TEST".into(),
            schema_version: 1,
            content: format!("record {id}"),
            status: match kind.memory_type() {
                MemoryType::Attempt => "started",
                MemoryType::AntiPattern | MemoryType::Invariant | MemoryType::Ruling => "active",
                MemoryType::Anchor => "current",
                MemoryType::Blocker | MemoryType::Finding => "open",
            }
            .into(),
            severity,
            source_type: SourceType::ExecutionResult,
            source_id: format!("run-{id}"),
            author_role: AuthorRole::Implementer,
            captured_at: "2026-11-30T00:00:00Z".into(),
            supersedes: None,
            metadata,
            data: kind,
        }
    }

    fn finding() -> MemoryTypeData {
        MemoryTypeData::Finding {
            finding_code: "F-TEST".into(),
            related_anchors: vec![],
            resolution: None,
            resolved_by: None,
            resolved_at: None,
            rejection_evidence: None,
        }
    }

    async fn assert_no_content_hash_unique_index(pool: &sqlx::SqlitePool, table: &str) {
        assert!(
            matches!(
                table,
                "engineering_memories" | "engineering_memory_receipts"
            ),
            "unexpected table name: {table}"
        );

        let indexes = sqlx::query(&format!("PRAGMA index_list('{table}')"))
            .fetch_all(pool)
            .await
            .unwrap();

        for index in indexes {
            let unique: i64 = index.try_get("unique").unwrap();
            if unique != 1 {
                continue;
            }

            let index_name: String = index.try_get("name").unwrap();
            let quoted = index_name.replace('"', "\"\"");
            let members = sqlx::query(&format!("PRAGMA index_info(\"{quoted}\")"))
                .fetch_all(pool)
                .await
                .unwrap();

            let columns: Vec<Option<String>> = members
                .iter()
                .map(|row| row.try_get::<Option<String>, _>("name").unwrap())
                .collect();

            assert_ne!(
                columns,
                vec![
                    Some("work_item_id".to_owned()),
                    Some("content_hash".to_owned()),
                ],
                "{table} still has UNIQUE(work_item_id, content_hash)"
            );
        }
    }

    #[tokio::test]
    async fn v2_dedup_05_same_work_item_same_content_hash_distinct_memory_ids_are_retained() {
        let (store, path) = store().await;
        let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);

        let first = execution("same-business-record", json!({}), finding());
        let mut second = first.clone();

        // memory_id and captured_at are excluded from content_hash.
        // Change only memory_id so both records have the same canonical hash.
        second.memory_id = "different-memory-id".into();

        let first_hash = first.content_hash().unwrap();
        let second_hash = second.content_hash().unwrap();

        assert_eq!(first.work_item_id, second.work_item_id);
        assert_ne!(first.memory_id, second.memory_id);
        assert_eq!(first_hash, second_hash);

        assert!(
            store.insert(first, &principal).await.unwrap(),
            "the first memory must be inserted"
        );
        assert!(
            store.insert(second, &principal).await.unwrap(),
            "a different memory_id must be inserted even when the content hash matches"
        );

        let rows = store
            .load_for_role("WI-TEST", AuthorRole::Implementer, &principal)
            .await
            .unwrap();

        assert_eq!(rows.len(), 2);

        let first_row = rows
            .iter()
            .find(|row| row.stored.memory.memory_id == "same-business-record")
            .expect("first memory must be retrievable");

        let second_row = rows
            .iter()
            .find(|row| row.stored.memory.memory_id == "different-memory-id")
            .expect("second memory must be retrievable");

        assert_eq!(
            first_row.stored.content_hash,
            second_row.stored.content_hash
        );
        assert_eq!(first_row.stored.content_hash, first_hash);

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn v2_dedup_01_legacy_tables_have_no_content_hash_unique_index() {
        let (store, path) = store().await;

        assert_no_content_hash_unique_index(store.storage.pool(), "engineering_memories").await;

        assert_no_content_hash_unique_index(store.storage.pool(), "engineering_memory_receipts")
            .await;

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn v2_dedup_01_migration_preserves_legacy_rows() {
        let id = NEXT_DB.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ai-memory-structured-legacy-dedup-{}-{id}.sqlite",
            std::process::id()
        ));

        let options = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true);

        let legacy_pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();

        // Construct the historical schema, including both forbidden UNIQUE
        // constraints and the original receipt-to-memory foreign key.
        sqlx::query(
            "CREATE TABLE engineering_memories (
                memory_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                memory_type TEXT NOT NULL,
                schema_version INTEGER NOT NULL,
                content TEXT NOT NULL,
                status TEXT NOT NULL,
                source_type TEXT NOT NULL,
                source_id TEXT NOT NULL,
                author_role TEXT NOT NULL,
                captured_at TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                supersedes TEXT,
                type_data_json TEXT NOT NULL,
                metadata_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                CHECK (
                    memory_type IN (
                        'blocker',
                        'finding',
                        'invariant',
                        'ruling',
                        'attempt',
                        'anti_pattern',
                        'anchor'
                    )
                ),
                UNIQUE(work_item_id, content_hash)
            )",
        )
        .execute(&legacy_pool)
        .await
        .unwrap();

        sqlx::query(
            "CREATE TABLE engineering_memory_receipts (
                receipt_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                memory_id TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                write_status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(work_item_id, content_hash),
                FOREIGN KEY(memory_id)
                    REFERENCES engineering_memories(memory_id)
            )",
        )
        .execute(&legacy_pool)
        .await
        .unwrap();

        for n in 1..=2 {
            let memory_id = format!("legacy-memory-{n}");
            let work_item_id = "WI-LEGACY";
            let content_hash = format!("legacy-hash-{n}");

            sqlx::query(
                "INSERT INTO engineering_memories (
                    memory_id,
                    work_item_id,
                    memory_type,
                    schema_version,
                    content,
                    status,
                    source_type,
                    source_id,
                    author_role,
                    captured_at,
                    content_hash,
                    supersedes,
                    type_data_json,
                    metadata_json,
                    created_at
                 ) VALUES (?, ?, 'finding', 1, ?, 'open',
                           'execution_result', ?, 'implementer',
                           '2026-11-30T00:00:00Z', ?, NULL, '{}', '{}',
                           '2026-11-30T00:00:00Z')",
            )
            .bind(&memory_id)
            .bind(work_item_id)
            .bind(format!("legacy content {n}"))
            .bind(format!("legacy-source-{n}"))
            .bind(&content_hash)
            .execute(&legacy_pool)
            .await
            .unwrap();

            sqlx::query(
                "INSERT INTO engineering_memory_receipts (
                    receipt_id,
                    work_item_id,
                    memory_id,
                    content_hash,
                    write_status,
                    created_at
                 ) VALUES (?, ?, ?, ?, 'stored', '2026-11-30T00:00:00Z')",
            )
            .bind(format!("legacy-receipt-{n}"))
            .bind(work_item_id)
            .bind(&memory_id)
            .bind(&content_hash)
            .execute(&legacy_pool)
            .await
            .unwrap();
        }

        let memories_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
            .fetch_one(&legacy_pool)
            .await
            .unwrap();

        let receipts_before: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
                .fetch_one(&legacy_pool)
                .await
                .unwrap();

        assert_eq!(memories_before, 2);
        assert_eq!(receipts_before, 2);

        legacy_pool.close().await;

        // Opening the old database invokes initialize_schema and runs the
        // in-transaction rebuild.
        let storage = SqliteStorage::open(&path).await.unwrap();

        let memories_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
            .fetch_one(storage.pool())
            .await
            .unwrap();

        let receipts_after: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
                .fetch_one(storage.pool())
                .await
                .unwrap();

        assert_eq!(memories_after, memories_before);
        assert_eq!(receipts_after, receipts_before);

        assert_no_content_hash_unique_index(storage.pool(), "engineering_memories").await;

        assert_no_content_hash_unique_index(storage.pool(), "engineering_memory_receipts").await;

        let foreign_key_violations = sqlx::query("PRAGMA foreign_key_check")
            .fetch_all(storage.pool())
            .await
            .unwrap();

        assert!(
            foreign_key_violations.is_empty(),
            "migration must preserve receipt foreign keys"
        );

        // Check the migrated rows are still addressable by their original IDs.
        let retained_parent_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM engineering_memories
             WHERE memory_id IN ('legacy-memory-1', 'legacy-memory-2')",
        )
        .fetch_one(storage.pool())
        .await
        .unwrap();

        let retained_receipt_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM engineering_memory_receipts
             WHERE receipt_id IN ('legacy-receipt-1', 'legacy-receipt-2')",
        )
        .fetch_one(storage.pool())
        .await
        .unwrap();

        assert_eq!(retained_parent_rows, 2);
        assert_eq!(retained_receipt_rows, 2);

        drop(storage);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn reviewer_excludes_unverified_execution_but_other_roles_see_it() {
        let (store, path) = store().await;
        let memory = execution("unverified", json!({}), finding());

        assert!(store
            .insert(
                memory,
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap());

        for role in [AuthorRole::Implementer, AuthorRole::Coordinator] {
            let rows = store
                .load_for_role("WI-TEST", role, &StructuredPrincipal::test_verified(role))
                .await
                .unwrap();

            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].verification_state, "unverified");
        }

        let reviewer = store
            .load_for_role(
                "WI-TEST",
                AuthorRole::Reviewer,
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .unwrap();

        assert!(reviewer.is_empty());
        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn reviewer_excludes_composite_summary_only() {
        let (store, path) = store().await;

        assert!(store
            .insert(
                execution(
                    "composite",
                    json!({
                        "composite_summary": true,
                        "verification_state": "verified"
                    }),
                    finding(),
                ),
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap());

        for role in [AuthorRole::Implementer, AuthorRole::Coordinator] {
            assert_eq!(
                store
                    .load_for_role("WI-TEST", role, &StructuredPrincipal::test_verified(role),)
                    .await
                    .unwrap()
                    .len(),
                1
            );
        }

        assert!(store
            .load_for_role(
                "WI-TEST",
                AuthorRole::Reviewer,
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .unwrap()
            .is_empty());

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn reviewer_excludes_attempt_and_antipattern_types() {
        let (store, path) = store().await;

        let attempt = MemoryTypeData::Attempt {
            attempt_kind: "test".into(),
            base_sha: None,
            head_sha: None,
            result: Some("failed".into()),
            error_fingerprint: None,
            related_findings: vec![],
        };
        let anti_pattern = MemoryTypeData::AntiPattern {
            pattern_code: "AP-TEST".into(),
            error_fingerprint: None,
            occurrence_count: 1,
            recommended_response: "avoid recurrence".into(),
            related_attempts: vec!["attempt-1".into()],
        };

        for (id, data) in [("attempt", attempt), ("anti-pattern", anti_pattern)] {
            assert!(store
                .insert(
                    execution(id, json!({"verification_state": "verified"}), data,),
                    &StructuredPrincipal::test_verified(AuthorRole::Implementer),
                )
                .await
                .unwrap());
        }

        for role in [AuthorRole::Implementer, AuthorRole::Coordinator] {
            assert_eq!(
                store
                    .load_for_role("WI-TEST", role, &StructuredPrincipal::test_verified(role),)
                    .await
                    .unwrap()
                    .len(),
                2
            );
        }

        let reviewer = store
            .load_for_role(
                "WI-TEST",
                AuthorRole::Reviewer,
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .unwrap();

        assert!(reviewer.is_empty());
        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn duplicate_hash_is_scoped_to_work_item() {
        let (store, path) = store().await;

        let mut first = execution("one", json!({}), finding());
        first.work_item_id = "WI-A".into();

        let mut second = first.clone();
        second.memory_id = "two".into();
        second.work_item_id = "WI-B".into();

        assert!(store
            .insert(
                first,
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap());
        assert!(store
            .insert(
                second,
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap());

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn missing_or_unverified_principal_fails_closed_and_scope_is_required() {
        let (store, path) = store().await;

        let principal = StructuredPrincipal::test_unverified(AuthorRole::Reviewer);
        assert!(store
            .load_for_role("WI-TEST", AuthorRole::Reviewer, &principal)
            .await
            .is_err());

        assert!(store
            .load_for_role(
                "",
                AuthorRole::Reviewer,
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .is_err());

        drop(store);
        let _ = fs::remove_file(path);
    }
}
