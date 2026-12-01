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

        // A logical memory is identified by memory_id, never by content_hash.
        // V2-DEDUP-05 requires distinct logical record IDs to remain distinct,
        // even when their content hashes are identical.
        // V2-DEDUP-09 prohibits content-based merging across WorkItems.
        //
        // The only conflict ignored here is a repeated memory_id.
        // Request-level idempotency is handled by store_receipts in the
        // typed Store transaction, not by content-hash uniqueness.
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
    async fn v2_dedup_05_09_same_content_hash_different_work_items_remain_distinct() {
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

        let rows_a = store
            .load_for_role(
                "WI-A",
                AuthorRole::Implementer,
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap();

        let rows_b = store
            .load_for_role(
                "WI-B",
                AuthorRole::Implementer,
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap();

        assert_eq!(rows_a.len(), 1);
        assert_eq!(rows_b.len(), 1);

        assert_eq!(rows_a[0].memory().memory_id, "one");
        assert_eq!(rows_b[0].memory().memory_id, "two");

        // content_hash covers work_item_id (V2-TM-03), so records in different
        // WorkItems never share a digest. V2-DEDUP-09 therefore holds even
        // before any dedup check; this test pins the row-level outcome.

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn v2_dedup_05_same_work_item_same_content_hash_different_memory_ids_are_retained() {
        let (store, path) = store().await;

        let first = execution("first", json!({}), finding());

        let mut second = first.clone();
        second.memory_id = "second".into();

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

        let rows = store
            .load_for_role(
                "WI-TEST",
                AuthorRole::Implementer,
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap();

        assert_eq!(
            rows.len(),
            2,
            "different logical memory IDs must both survive identical content hashes"
        );

        let mut ids = rows
            .iter()
            .map(|row| row.memory().memory_id.as_str())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, vec!["first", "second"]);

        assert_eq!(
            rows[0].stored.content_hash, rows[1].stored.content_hash,
            "both records must have identical content hashes"
        );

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
