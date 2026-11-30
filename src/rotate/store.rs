//! Transactional SQLite persistence for session rotation state packs.

use std::path::Path;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{sqlite::SqlitePoolOptions, Row, SqlitePool};
use thiserror::Error;

use super::{
    shard::{reassemble, shard_pack, StatePackShard},
    state_pack::StatePack,
};

#[derive(Debug, Error)]
pub enum RotationStoreError {
    #[error("database error: {0}")]
    Database(String),
    #[error("invalid state pack: {0}")]
    Invalid(String),
    #[error("idempotency conflict: existing state pack has different content")]
    IdempotencyConflict,
    #[error("incomplete state pack: {0}")]
    Incomplete(String),
    #[error("state pack hash mismatch")]
    HashMismatch,
}

pub type RotationStoreResult<T> = Result<T, RotationStoreError>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistResult {
    pub state_pack_id: String,
    pub created: bool,
    pub complete: bool,
    pub total_parts: usize,
}

#[derive(Clone)]
pub struct RotationStore {
    pool: SqlitePool,
}

impl RotationStore {
    pub async fn open(path: impl AsRef<Path>) -> RotationStoreResult<Self> {
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(
                sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(path.as_ref())
                    .create_if_missing(true)
                    .foreign_keys(true)
                    .busy_timeout(std::time::Duration::from_secs(5))
                    .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal),
            )
            .await
            .map_err(db_error)?;

        Self::initialize(&pool).await?;
        Ok(Self { pool })
    }

    pub fn from_pool(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    async fn initialize(pool: &SqlitePool) -> RotationStoreResult<()> {
        let mut conn = pool.acquire().await.map_err(db_error)?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(db_error)?;

        let result = async {
            sqlx::query(
                "CREATE TABLE IF NOT EXISTS rotation_state_packs (
                    state_pack_id TEXT PRIMARY KEY NOT NULL,
                    work_item_id TEXT NOT NULL,
                    idempotency_key TEXT NOT NULL,
                    head_sha TEXT NOT NULL,
                    open_findings_hash TEXT NOT NULL,
                    attempt_round INTEGER NOT NULL CHECK(attempt_round >= 0),
                    content_hash TEXT NOT NULL,
                    total_parts INTEGER NOT NULL CHECK(total_parts > 0),
                    completed_parts INTEGER NOT NULL DEFAULT 0
                        CHECK(completed_parts >= 0),
                    status TEXT NOT NULL CHECK(status IN ('pending', 'complete')),
                    created_at TEXT NOT NULL,
                    UNIQUE(work_item_id, idempotency_key)
                )",
            )
            .execute(&mut *conn)
            .await
            .map_err(db_error)?;

            sqlx::query(
                "CREATE TABLE IF NOT EXISTS rotation_state_pack_parts (
                    state_pack_id TEXT NOT NULL,
                    part INTEGER NOT NULL CHECK(part > 0),
                    total INTEGER NOT NULL CHECK(total > 0),
                    content_hash TEXT NOT NULL,
                    content TEXT NOT NULL,
                    PRIMARY KEY(state_pack_id, part),
                    FOREIGN KEY(state_pack_id)
                        REFERENCES rotation_state_packs(state_pack_id)
                        ON DELETE CASCADE
                )",
            )
            .execute(&mut *conn)
            .await
            .map_err(db_error)?;

            sqlx::query(
                "CREATE INDEX IF NOT EXISTS idx_rotation_packs_work_item_status
                 ON rotation_state_packs(work_item_id, status, created_at)",
            )
            .execute(&mut *conn)
            .await
            .map_err(db_error)?;

            Ok::<(), RotationStoreError>(())
        }
        .await;

        match result {
            Ok(()) => {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(db_error)?;
                Ok(())
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(error)
            }
        }
    }

    /// Insert or resume a state pack. Every invocation is safe to retry.
    ///
    /// A complete record is immutable. A pending record accepts missing
    /// shards, but never accepts different bytes for an existing shard.
    pub async fn insert_if_absent(&self, pack: &StatePack) -> RotationStoreResult<PersistResult> {
        pack.validate().map_err(RotationStoreError::Invalid)?;

        let calculated = pack
            .calculate_content_hash()
            .map_err(RotationStoreError::Invalid)?;
        if calculated != pack.content_hash {
            return Err(RotationStoreError::HashMismatch);
        }

        let shards = shard_pack(pack, 8192).map_err(RotationStoreError::Invalid)?;
        if shards.is_empty() {
            return Err(RotationStoreError::Invalid(
                "state pack produced no shards".into(),
            ));
        }

        let mut conn = self.pool.acquire().await.map_err(db_error)?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(db_error)?;

        let result = self.insert_transaction(&mut conn, pack, &shards).await;

        match result {
            Ok(value) => {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(db_error)?;
                Ok(value)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(error)
            }
        }
    }

    async fn insert_transaction(
        &self,
        conn: &mut sqlx::pool::PoolConnection<sqlx::Sqlite>,
        pack: &StatePack,
        shards: &[StatePackShard],
    ) -> RotationStoreResult<PersistResult> {
        let id = pack.state_pack_id().map_err(RotationStoreError::Invalid)?;
        let idempotency_key = pack
            .idempotency_key()
            .map_err(RotationStoreError::Invalid)?;
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true);

        sqlx::query(
            "INSERT OR IGNORE INTO rotation_state_packs (
                state_pack_id, work_item_id, idempotency_key,
                head_sha, open_findings_hash, attempt_round,
                content_hash, total_parts, completed_parts, status, created_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, 'pending', ?)",
        )
        .bind(&id)
        .bind(&pack.work_item_id)
        .bind(&idempotency_key)
        .bind(&pack.head_sha)
        .bind(&pack.open_findings_hash)
        .bind(pack.attempt_round as i64)
        .bind(&pack.content_hash)
        .bind(shards.len() as i64)
        .bind(&now)
        .execute(&mut **conn)
        .await
        .map_err(db_error)?;

        let row = sqlx::query(
            "SELECT state_pack_id, content_hash, total_parts, status
             FROM rotation_state_packs
             WHERE work_item_id = ? AND idempotency_key = ?",
        )
        .bind(&pack.work_item_id)
        .bind(&idempotency_key)
        .fetch_one(&mut **conn)
        .await
        .map_err(db_error)?;

        let existing_id: String = row.try_get("state_pack_id").map_err(db_error)?;
        let existing_hash: String = row.try_get("content_hash").map_err(db_error)?;
        let existing_total: i64 = row.try_get("total_parts").map_err(db_error)?;
        let status: String = row.try_get("status").map_err(db_error)?;

        if existing_hash != pack.content_hash
            || existing_total != shards.len() as i64
            || existing_id != id
        {
            return Err(RotationStoreError::IdempotencyConflict);
        }

        if status == "complete" {
            return Ok(PersistResult {
                state_pack_id: existing_id,
                created: false,
                complete: true,
                total_parts: shards.len(),
            });
        }

        for shard in shards {
            let content = serde_json::to_string(shard)
                .map_err(|e| RotationStoreError::Invalid(e.to_string()))?;

            if content.len() > 8192 {
                return Err(RotationStoreError::Invalid(format!(
                    "serialized shard {} exceeds 8192 bytes",
                    shard.part
                )));
            }

            let existing = sqlx::query(
                "SELECT content, content_hash, total
                 FROM rotation_state_pack_parts
                 WHERE state_pack_id = ? AND part = ?",
            )
            .bind(&id)
            .bind(shard.part as i64)
            .fetch_optional(&mut **conn)
            .await
            .map_err(db_error)?;

            if let Some(row) = existing {
                let old_content: String = row.try_get("content").map_err(db_error)?;
                let old_hash: String = row.try_get("content_hash").map_err(db_error)?;
                let old_total: i64 = row.try_get("total").map_err(db_error)?;

                if old_content != content
                    || old_hash != pack.content_hash
                    || old_total != shards.len() as i64
                {
                    return Err(RotationStoreError::IdempotencyConflict);
                }
            } else {
                sqlx::query(
                    "INSERT INTO rotation_state_pack_parts
                     (state_pack_id, part, total, content_hash, content)
                     VALUES (?, ?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(shard.part as i64)
                .bind(shards.len() as i64)
                .bind(&pack.content_hash)
                .bind(&content)
                .execute(&mut **conn)
                .await
                .map_err(db_error)?;
            }
        }

        self.mark_complete_transaction(conn, &id, pack).await?;

        let completed: i64 = sqlx::query_scalar(
            "SELECT completed_parts FROM rotation_state_packs WHERE state_pack_id = ?",
        )
        .bind(&id)
        .fetch_one(&mut **conn)
        .await
        .map_err(db_error)?;

        Ok(PersistResult {
            state_pack_id: id,
            created: true,
            complete: completed == shards.len() as i64,
            total_parts: shards.len(),
        })
    }

    async fn mark_complete_transaction(
        &self,
        conn: &mut sqlx::pool::PoolConnection<sqlx::Sqlite>,
        id: &str,
        pack: &StatePack,
    ) -> RotationStoreResult<()> {
        let rows = sqlx::query(
            "SELECT part, total, content_hash, content
             FROM rotation_state_pack_parts
             WHERE state_pack_id = ?
             ORDER BY part",
        )
        .bind(id)
        .fetch_all(&mut **conn)
        .await
        .map_err(db_error)?;

        let expected_total = rows
            .first()
            .map(|row| row.try_get::<i64, _>("total"))
            .transpose()
            .map_err(db_error)?
            .ok_or_else(|| RotationStoreError::Incomplete("no parts".into()))?;

        if rows.len() != expected_total as usize {
            return Err(RotationStoreError::Incomplete(format!(
                "expected {expected_total} parts, found {}",
                rows.len()
            )));
        }

        let mut shards = Vec::with_capacity(rows.len());
        for (index, row) in rows.iter().enumerate() {
            let part: i64 = row.try_get("part").map_err(db_error)?;
            let total: i64 = row.try_get("total").map_err(db_error)?;
            let hash: String = row.try_get("content_hash").map_err(db_error)?;
            let content: String = row.try_get("content").map_err(db_error)?;

            if part != index as i64 + 1 || total != expected_total || hash != pack.content_hash {
                return Err(RotationStoreError::Incomplete(
                    "part sequence or metadata mismatch".into(),
                ));
            }

            let shard: StatePackShard = serde_json::from_str(&content)
                .map_err(|e| RotationStoreError::Invalid(e.to_string()))?;
            shards.push(shard);
        }

        let rebuilt = reassemble(&shards).map_err(RotationStoreError::Invalid)?;
        let rebuilt_hash = rebuilt
            .calculate_content_hash()
            .map_err(RotationStoreError::Invalid)?;

        if rebuilt_hash != pack.content_hash {
            return Err(RotationStoreError::HashMismatch);
        }

        sqlx::query(
            "UPDATE rotation_state_packs
             SET completed_parts = ?, status = 'complete'
             WHERE state_pack_id = ? AND status = 'pending'",
        )
        .bind(expected_total)
        .bind(id)
        .execute(&mut **conn)
        .await
        .map_err(db_error)?;

        Ok(())
    }

    pub async fn load_parts(&self, state_pack_id: &str) -> RotationStoreResult<StatePack> {
        let parent = sqlx::query(
            "SELECT content_hash, total_parts, completed_parts, status
             FROM rotation_state_packs WHERE state_pack_id = ?",
        )
        .bind(state_pack_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        .ok_or_else(|| RotationStoreError::Incomplete("state pack not found".into()))?;

        let expected_hash: String = parent.try_get("content_hash").map_err(db_error)?;
        let expected_total: i64 = parent.try_get("total_parts").map_err(db_error)?;
        let completed: i64 = parent.try_get("completed_parts").map_err(db_error)?;
        let status: String = parent.try_get("status").map_err(db_error)?;

        if status != "complete" || completed != expected_total {
            return Err(RotationStoreError::Incomplete(
                "state pack is not complete".into(),
            ));
        }

        let rows = sqlx::query(
            "SELECT part, total, content_hash, content
             FROM rotation_state_pack_parts
             WHERE state_pack_id = ? ORDER BY part",
        )
        .bind(state_pack_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;

        if rows.len() != expected_total as usize {
            return Err(RotationStoreError::Incomplete("missing part".into()));
        }

        let mut shards = Vec::with_capacity(rows.len());
        for (index, row) in rows.iter().enumerate() {
            let part: i64 = row.try_get("part").map_err(db_error)?;
            let total: i64 = row.try_get("total").map_err(db_error)?;
            let hash: String = row.try_get("content_hash").map_err(db_error)?;
            let content: String = row.try_get("content").map_err(db_error)?;

            if part != index as i64 + 1 || total != expected_total || hash != expected_hash {
                return Err(RotationStoreError::Incomplete(
                    "part continuity or hash metadata invalid".into(),
                ));
            }
            shards.push(
                serde_json::from_str(&content)
                    .map_err(|e| RotationStoreError::Invalid(e.to_string()))?,
            );
        }

        let pack = reassemble(&shards).map_err(RotationStoreError::Invalid)?;
        if pack.content_hash != expected_hash
            || pack
                .calculate_content_hash()
                .map_err(RotationStoreError::Invalid)?
                != expected_hash
        {
            return Err(RotationStoreError::HashMismatch);
        }
        pack.validate().map_err(RotationStoreError::Invalid)?;
        Ok(pack)
    }

    /// Explicit completion check, useful after recovery or operator inspection.
    pub async fn mark_complete(&self, state_pack_id: &str) -> RotationStoreResult<()> {
        let pack = self.load_pending_or_complete(state_pack_id).await?;
        let mut conn = self.pool.acquire().await.map_err(db_error)?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(db_error)?;

        let result = self
            .mark_complete_transaction(&mut conn, state_pack_id, &pack)
            .await;

        match result {
            Ok(()) => {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(db_error)?;
                Ok(())
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(error)
            }
        }
    }

    async fn load_pending_or_complete(&self, id: &str) -> RotationStoreResult<StatePack> {
        let rows = sqlx::query(
            "SELECT content FROM rotation_state_pack_parts
             WHERE state_pack_id = ? ORDER BY part",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;

        let mut shards = Vec::with_capacity(rows.len());
        for row in rows {
            let content: String = row.try_get("content").map_err(db_error)?;
            shards.push(
                serde_json::from_str(&content)
                    .map_err(|e| RotationStoreError::Invalid(e.to_string()))?,
            );
        }
        reassemble(&shards).map_err(RotationStoreError::Invalid)
    }

    pub async fn logical_count(&self, work_item_id: &str) -> RotationStoreResult<i64> {
        sqlx::query_scalar("SELECT COUNT(*) FROM rotation_state_packs WHERE work_item_id = ?")
            .bind(work_item_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_error)
    }

    /// Test/recovery hook: create a durable pending prefix.
    #[cfg(test)]
    pub async fn insert_prefix_for_test(
        &self,
        pack: &StatePack,
        count: usize,
    ) -> RotationStoreResult<String> {
        let shards = shard_pack(pack, 8192).map_err(RotationStoreError::Invalid)?;
        let id = pack.state_pack_id().map_err(RotationStoreError::Invalid)?;
        let mut conn = self.pool.acquire().await.map_err(db_error)?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(db_error)?;

        let key = pack
            .idempotency_key()
            .map_err(RotationStoreError::Invalid)?;
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true);

        let result = async {
            sqlx::query(
                "INSERT OR IGNORE INTO rotation_state_packs
                 (state_pack_id, work_item_id, idempotency_key, head_sha,
                  open_findings_hash, attempt_round, content_hash, total_parts,
                  completed_parts, status, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, 'pending', ?)",
            )
            .bind(&id)
            .bind(&pack.work_item_id)
            .bind(key)
            .bind(&pack.head_sha)
            .bind(&pack.open_findings_hash)
            .bind(pack.attempt_round as i64)
            .bind(&pack.content_hash)
            .bind(shards.len() as i64)
            .bind(now)
            .execute(&mut *conn)
            .await
            .map_err(db_error)?;

            for shard in shards.iter().take(count) {
                let content = serde_json::to_string(shard)
                    .map_err(|e| RotationStoreError::Invalid(e.to_string()))?;
                sqlx::query(
                    "INSERT OR IGNORE INTO rotation_state_pack_parts
                     (state_pack_id, part, total, content_hash, content)
                     VALUES (?, ?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(shard.part as i64)
                .bind(shards.len() as i64)
                .bind(&pack.content_hash)
                .bind(content)
                .execute(&mut *conn)
                .await
                .map_err(db_error)?;
            }
            Ok::<(), RotationStoreError>(())
        }
        .await;

        match result {
            Ok(()) => {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(db_error)?;
                Ok(id)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(error)
            }
        }
    }
}

fn db_error(error: impl std::fmt::Display) -> RotationStoreError {
    RotationStoreError::Database(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::{json, Value};
    use uuid::Uuid;

    use super::*;
    use crate::rotate::shard::shard_pack;
    use crate::rotate::state_pack::{
        hash_json, utc_now, BudgetState, ErrorFingerprint, FrozenSpec, PolicyReference,
    };

    fn temp_db() -> PathBuf {
        std::env::temp_dir().join(format!("ma-rotate-{}.sqlite3", Uuid::new_v4()))
    }

    fn cleanup(path: &Path) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut value = path.as_os_str().to_os_string();
            value.push(suffix);
            let _ = std::fs::remove_file(PathBuf::from(value));
        }
    }

    fn make_pack(finding_count: usize) -> StatePack {
        let findings: Vec<Value> = (0..finding_count)
            .map(|index| {
                json!({
                    "finding_id": format!("finding-{index}"),
                    "severity": "MAJOR",
                    "description": format!("Finding number {index}"),
                    "status": "open",
                    "first_discovered_head_sha":
                        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "first_discovered_at": "2026-11-30T10:00:00Z",
                    "closed_at": null,
                    "closed_validation_head_sha": null,
                    "closure_anchor_id": null,
                    "related_attempt_ids": [],
                    "related_anchor_ids": []
                })
            })
            .collect();

        let findings_value = Value::Array(findings.clone());
        let findings_hash = hash_json(&findings_value).expect("findings hash");

        let mut pack = StatePack {
            schema_version: "0.1".into(),
            state_pack_id: String::new(),
            work_item_id: "wi_12345678-1234-4234-8234-123456789abc".into(),
            repo: "oahcom/ai-memory-adapter".into(),
            pr: 279,
            base_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            head_sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            fsm_state_version: 12,
            frozen_spec: Some(FrozenSpec {
                spec_id: "spec-001".into(),
                version: 1,
                content_hash: "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
                    .into(),
            }),
            open_findings: Some(findings),
            open_findings_hash: findings_hash,
            attempt_round: 3,
            error_fingerprints: Some(vec![ErrorFingerprint {
                digest: "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd".into(),
                occurrences: 1,
            }]),
            completed_actions: vec![json!({
                "idempotency_key": "completed-test-key",
                "action_type": "cargo_test",
                "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "result_digest":
                    "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
            })],
            pending_actions: vec![json!({
                "idempotency_key": "pending-test-key",
                "action_type": "review",
                "owner_role": "reviewer",
                "preconditions": ["head_sha_matches"]
            })],
            anchor_refs: vec![],
            budgets: BudgetState {
                tool_calls_used: 8,
                tool_calls_remaining: 16,
                exec_actions_used: 3,
                exec_actions_remaining: 7,
            },
            capability_scope: json!({"read": true, "write": false}),
            publication_fence: json!({"enabled": true}),
            policy_ref: PolicyReference {
                policy_id: "test-policy".into(),
                version: "1".into(),
                content_hash: "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
                    .into(),
            },
            content_hash: String::new(),
            created_at: utc_now(),
            supersedes: None,
        };

        pack.finalize_hash().expect("finalize pack");
        pack
    }

    #[tokio::test]
    async fn interrupted_pending_pack_can_be_resumed() {
        let path = temp_db();
        let store = RotationStore::open(&path).await.expect("open store");

        let pack = make_pack(150);
        let shards = shard_pack(&pack, 8192).expect("shards");

        assert!(shards.len() > 1);

        let id = store
            .insert_prefix_for_test(&pack, 1)
            .await
            .expect("write prefix");

        assert!(store.load_parts(&id).await.is_err());

        // Simulated process restart: a new independent pool opens the same database.
        drop(store);

        let recovered = RotationStore::open(&path).await.expect("reopen store");
        let result = recovered
            .insert_if_absent(&pack)
            .await
            .expect("resume pending pack");

        assert_eq!(result.state_pack_id, id);
        assert!(result.complete);

        let restored = recovered.load_parts(&id).await.expect("restore");
        assert_eq!(restored.content_hash, pack.content_hash);
        cleanup(&path);
    }
}
