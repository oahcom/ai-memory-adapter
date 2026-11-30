//! `memories.content_hash`: nullable-column migration, backfill, and audit.
//!
//! B2-STAGE-1 added the column and filled `NULL` values with
//! `SHA256(UTF-8 bytes of content)`. B2-STAGE-2 makes every write path fill the
//! hash and reports duplicate groups scoped to `(work_item_id, content_hash)`.
//! Nothing here writes `content` or `work_item_id`, and nothing here treats a
//! hash as record identity: duplicate hash groups are reported, never merged,
//! and no content-hash uniqueness is enforced (v0.2 `V2-DEDUP-01`).

use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row, SqlitePool,
};

use crate::adapter::{AdapterError, AdapterResult};

/// Length of a lowercase hex-encoded SHA-256 digest.
pub const HASH_HEX_LEN: usize = 64;

/// The legacy unique index that must not exist.
///
/// Content hashes are not record identity: two records may legitimately share
/// `(work_item_id, content_hash)`. A unique index on that pair is a schema
/// violation and is dropped during initialization.
pub const FORBIDDEN_WORK_ITEM_CONTENT_HASH_UNIQUE_INDEX: &str =
    "ux_memories_work_item_content_hash";

/// Whether a forbidden content-hash unique index is still installed.
///
/// Its presence is a schema violation, not a data problem: duplicate hash groups
/// are legal, so nothing may depend on the index existing or being absent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct IndexProtection {
    pub forbidden_index_name: &'static str,
    pub forbidden_index_present: bool,
}

impl Default for IndexProtection {
    fn default() -> Self {
        Self {
            forbidden_index_name: FORBIDDEN_WORK_ITEM_CONTENT_HASH_UNIQUE_INDEX,
            forbidden_index_present: false,
        }
    }
}

/// Counters for one audit or backfill pass.
///
/// `duplicate_groups` counts `GROUP BY (work_item_id, content_hash)` groups with
/// more than one row, restricted to `content_hash IS NOT NULL`. Rows that share
/// a hash across different work items are different groups by definition.
///
/// `duplicate_groups` is the sum of two disjoint scopes:
/// `duplicate_groups_work_item_scoped` (`work_item_id IS NOT NULL`) and
/// `duplicate_groups_null_work_item` (`work_item_id IS NULL`). Both are
/// observation only: duplicate hash groups are legal records, not violations.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct HashAudit {
    pub column_exists: bool,
    pub content_hash_nullable: bool,
    pub missing_hash_rows: i64,
    pub invalid_hash_format_rows: i64,
    pub hash_mismatch_rows: i64,
    pub duplicate_groups: i64,
    pub rows_scanned: i64,
    pub rows_backfilled: i64,
    /// Rows with `work_item_id IS NULL`.
    pub null_work_item_rows: i64,
    /// Duplicate groups inside one work item.
    pub duplicate_groups_work_item_scoped: i64,
    /// Duplicate groups among rows with a `NULL` work item.
    pub duplicate_groups_null_work_item: i64,
    pub index_protection: IndexProtection,
}

impl HashAudit {
    /// Whether the column and every row pass all checks.
    ///
    /// Duplicate hash groups are an observation, not a failure: distinct records
    /// may share a hash, so `duplicate_groups > 0` never fails an audit. A
    /// forbidden content-hash unique index does fail it, as a schema violation.
    pub fn is_clean(&self) -> bool {
        self.column_exists
            && self.content_hash_nullable
            && self.missing_hash_rows == 0
            && self.invalid_hash_format_rows == 0
            && self.hash_mismatch_rows == 0
            && !self.index_protection.forbidden_index_present
    }
}

/// SHA-256 of the raw UTF-8 bytes of `content`.
///
/// Deliberately no trimming, Unicode normalization, case folding or JSON
/// serialization: the stored value must be reproducible from the column alone.
pub fn content_hash(content: &str) -> String {
    let digest = Sha256::digest(content.as_bytes());
    let mut hex = String::with_capacity(HASH_HEX_LEN);
    for byte in digest {
        hex.push(char::from_digit((byte >> 4) as u32, 16).unwrap());
        hex.push(char::from_digit((byte & 0x0f) as u32, 16).unwrap());
    }
    hex
}

/// Whether `hash` is a lowercase hex SHA-256 digest.
pub fn is_canonical_hash(hash: &str) -> bool {
    hash.len() == HASH_HEX_LEN
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Opens `path` read-only, without creating, migrating or writing anything.
///
/// No `create_if_missing`, no `initialize_schema`: an audit of a missing or
/// legacy database must fail or report, never mutate. `read_only(true)` makes
/// SQLite itself reject every write on the connection.
pub async fn open_read_only(path: impl AsRef<Path>) -> AdapterResult<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(path.as_ref())
        .read_only(true)
        .busy_timeout(Duration::from_secs(5));

    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .map_err(storage_error)
}

/// Inspects the column and every row without changing anything.
pub async fn audit(pool: &SqlitePool) -> AdapterResult<HashAudit> {
    let mut report = HashAudit::default();

    let columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(pool)
        .await
        .map_err(storage_error)?;
    let Some(column) = columns
        .iter()
        .find(|row| row.get::<String, _>("name") == "content_hash")
    else {
        return Ok(report);
    };
    report.column_exists = true;
    report.content_hash_nullable = column.get::<i64, _>("notnull") == 0;

    let index_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?")
            .bind(FORBIDDEN_WORK_ITEM_CONTENT_HASH_UNIQUE_INDEX)
            .fetch_one(pool)
            .await
            .map_err(storage_error)?;
    report.index_protection.forbidden_index_present = index_rows > 0;

    let rows = sqlx::query("SELECT content, content_hash, work_item_id FROM memories")
        .fetch_all(pool)
        .await
        .map_err(storage_error)?;

    for row in rows {
        report.rows_scanned += 1;
        if row
            .try_get::<Option<String>, _>("work_item_id")
            .map_err(storage_error)?
            .is_none()
        {
            report.null_work_item_rows += 1;
        }
        let content: String = row.try_get("content").map_err(storage_error)?;
        let stored: Option<String> = row.try_get("content_hash").map_err(storage_error)?;
        let expected = content_hash(&content);
        match stored {
            None => report.missing_hash_rows += 1,
            Some(hash) if !is_canonical_hash(&hash) => report.invalid_hash_format_rows += 1,
            Some(hash) if hash != expected => report.hash_mismatch_rows += 1,
            Some(_) => {}
        }
    }

    // Duplicate groups are scoped per work item, exactly as specified:
    // GROUP BY (work_item_id, content_hash) HAVING COUNT(*) > 1, NULL hashes
    // excluded. A hash repeated across two work items is not a group. These are
    // counts of legal records, not violations: nothing here rejects or merges a
    // write because another row shares the same hash.
    report.duplicate_groups_work_item_scoped = sqlx::query_scalar(
        "SELECT COUNT(*) FROM (
             SELECT 1 FROM memories
             WHERE content_hash IS NOT NULL AND work_item_id IS NOT NULL
             GROUP BY work_item_id, content_hash
             HAVING COUNT(*) > 1
         )",
    )
    .fetch_one(pool)
    .await
    .map_err(storage_error)?;

    report.duplicate_groups_null_work_item = sqlx::query_scalar(
        "SELECT COUNT(*) FROM (
             SELECT 1 FROM memories
             WHERE content_hash IS NOT NULL AND work_item_id IS NULL
             GROUP BY content_hash
             HAVING COUNT(*) > 1
         )",
    )
    .fetch_one(pool)
    .await
    .map_err(storage_error)?;

    report.duplicate_groups =
        report.duplicate_groups_work_item_scoped + report.duplicate_groups_null_work_item;

    Ok(report)
}

/// Fills `content_hash` where it is `NULL`, then audits the result.
///
/// Non-`NULL` values are never overwritten; inconsistencies are reported by the
/// audit instead. Idempotent: a second run backfills nothing.
pub async fn backfill(pool: &SqlitePool) -> AdapterResult<HashAudit> {
    let mut tx = pool.begin().await.map_err(storage_error)?;

    let columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(&mut *tx)
        .await
        .map_err(storage_error)?;
    if !columns
        .iter()
        .any(|row| row.get::<String, _>("name") == "content_hash")
    {
        return Err(AdapterError::Storage(
            "memories.content_hash column is missing".into(),
        ));
    }

    let pending = sqlx::query("SELECT id, content FROM memories WHERE content_hash IS NULL")
        .fetch_all(&mut *tx)
        .await
        .map_err(storage_error)?;

    let mut rows_backfilled = 0_i64;
    for row in pending {
        let id: String = row.try_get("id").map_err(storage_error)?;
        let content: String = row.try_get("content").map_err(storage_error)?;
        rows_backfilled += sqlx::query(
            "UPDATE memories SET content_hash = ? WHERE id = ? AND content_hash IS NULL",
        )
        .bind(content_hash(&content))
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?
        .rows_affected() as i64;
    }

    tx.commit().await.map_err(storage_error)?;

    let mut report = audit(pool).await?;
    report.rows_backfilled = rows_backfilled;
    Ok(report)
}

fn storage_error(error: impl std::fmt::Display) -> AdapterError {
    AdapterError::Storage(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn temp_db_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("content-hash-{}-{}.sqlite3", tag, Uuid::new_v4()))
    }

    fn remove_db_files(path: &std::path::Path) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut p = path.as_os_str().to_os_string();
            p.push(suffix);
            let _ = std::fs::remove_file(std::path::PathBuf::from(p));
        }
    }

    /// Inserts a legacy-shaped row: `content_hash` is left NULL.
    async fn insert_legacy(pool: &SqlitePool, content: &str) {
        sqlx::query(
            "INSERT INTO memories (id, session_id, work_item_id, content, embedding_json,
                 metadata_json, created_at, access_count, last_accessed)
             VALUES (?, 's', NULL, ?, NULL, '{}', '2026-01-01T00:00:00Z', 0, '2026-01-01T00:00:00Z')",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(content)
        .execute(pool)
        .await
        .unwrap();
    }

    #[test]
    fn hash_is_sha256_of_raw_utf8_bytes() {
        assert_eq!(
            content_hash(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            content_hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            content_hash("天气"),
            "4d947325473f5b57635bad7117028218cf910a8cd03bdf01466cab2cfb5e8297"
        );
        // No trim, no case folding, no normalization.
        assert_ne!(content_hash("  a  "), content_hash("a"));
        assert_ne!(content_hash("ABC"), content_hash("abc"));
    }

    #[test]
    fn canonical_format_accepts_only_lowercase_hex64() {
        let good = content_hash("x");
        let upper = good.to_uppercase();
        let too_long = format!("{good}0");
        let not_hex = "g".repeat(HASH_HEX_LEN);
        assert!(is_canonical_hash(&good));
        for bad in [
            "",
            "abc",
            upper.as_str(),
            not_hex.as_str(),
            too_long.as_str(),
        ] {
            assert!(!is_canonical_hash(bad), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn audit_json_keeps_existing_fields_and_adds_the_split() {
        let json = serde_json::to_value(HashAudit::default()).unwrap();
        let object = json.as_object().unwrap();
        for key in [
            "column_exists",
            "content_hash_nullable",
            "missing_hash_rows",
            "invalid_hash_format_rows",
            "hash_mismatch_rows",
            "duplicate_groups",
            "rows_scanned",
            "rows_backfilled",
            "null_work_item_rows",
            "duplicate_groups_work_item_scoped",
            "duplicate_groups_null_work_item",
            "index_protection",
        ] {
            assert!(object.contains_key(key), "missing field {key}");
        }
        assert_eq!(
            object.len(),
            12,
            "no existing field may be renamed or dropped"
        );

        let index = object["index_protection"].as_object().unwrap();
        assert_eq!(
            index["forbidden_index_name"],
            FORBIDDEN_WORK_ITEM_CONTENT_HASH_UNIQUE_INDEX
        );
        assert_eq!(index["forbidden_index_present"], false);
        assert_eq!(index.len(), 2);
    }

    #[tokio::test]
    async fn backfill_is_idempotent_and_preserves_content() {
        let path = temp_db_path("idempotent");
        let storage = crate::storage::SqliteStorage::open(&path).await.unwrap();
        let pool = storage.pool();

        for content in ["alpha", "  padded  ", "line1\nline2", "中文内容"] {
            insert_legacy(pool, content).await;
        }

        let first = backfill(pool).await.unwrap();
        assert!(first.column_exists);
        assert!(first.content_hash_nullable);
        assert_eq!(first.rows_scanned, 4);
        assert_eq!(first.missing_hash_rows, 0);
        assert_eq!(first.rows_backfilled, 4);
        assert_eq!(first.invalid_hash_format_rows, 0);
        assert_eq!(first.hash_mismatch_rows, 0);
        assert_eq!(first.duplicate_groups, 0);

        let stored: Vec<(String, String)> =
            sqlx::query_as("SELECT content, content_hash FROM memories ORDER BY content")
                .fetch_all(pool)
                .await
                .unwrap();
        for (content, hash) in &stored {
            assert_eq!(*hash, content_hash(content), "content must be untouched");
        }

        let second = backfill(pool).await.unwrap();
        assert_eq!(second.rows_backfilled, 0);
        assert_eq!(
            HashAudit {
                rows_backfilled: 0,
                ..first.clone()
            },
            second
        );

        drop(storage);
        remove_db_files(&path);
    }

    #[tokio::test]
    async fn audit_detects_mismatch_and_bad_format_without_overwriting() {
        let path = temp_db_path("mismatch");
        let storage = crate::storage::SqliteStorage::open(&path).await.unwrap();
        let pool = storage.pool();

        insert_legacy(pool, "good").await;
        insert_legacy(pool, "wrong").await;
        insert_legacy(pool, "upper").await;
        backfill(pool).await.unwrap();

        sqlx::query("UPDATE memories SET content_hash = ? WHERE content = 'wrong'")
            .bind(content_hash("something else"))
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("UPDATE memories SET content_hash = 'NOT-A-HASH' WHERE content = 'upper'")
            .execute(pool)
            .await
            .unwrap();

        let report = backfill(pool).await.unwrap();
        assert_eq!(report.rows_backfilled, 0);
        assert_eq!(report.hash_mismatch_rows, 1);
        assert_eq!(report.invalid_hash_format_rows, 1);

        let kept: String =
            sqlx::query_scalar("SELECT content_hash FROM memories WHERE content = 'wrong'")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(
            kept,
            content_hash("something else"),
            "non-NULL must not be overwritten"
        );

        drop(storage);
        remove_db_files(&path);
    }

    #[tokio::test]
    async fn audit_reports_duplicate_groups() {
        let path = temp_db_path("duplicates");
        let storage = crate::storage::SqliteStorage::open(&path).await.unwrap();
        let pool = storage.pool();

        insert_legacy(pool, "same").await;
        insert_legacy(pool, "same").await;
        insert_legacy(pool, "unique").await;

        let report = backfill(pool).await.unwrap();
        assert_eq!(report.duplicate_groups, 1);
        assert_eq!(report.rows_backfilled, 3);

        drop(storage);
        remove_db_files(&path);
    }

    /// Inserts a row with an explicit `work_item_id` and `content_hash`.
    async fn insert_scoped(
        pool: &SqlitePool,
        work_item_id: Option<&str>,
        content: &str,
        hash: Option<&str>,
    ) {
        sqlx::query(
            "INSERT INTO memories (id, session_id, work_item_id, content, content_hash,
                 embedding_json, metadata_json, created_at, access_count, last_accessed)
             VALUES (?, 's', ?, ?, ?, NULL, '{}', '2026-01-01T00:00:00Z', 0, '2026-01-01T00:00:00Z')",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(work_item_id)
        .bind(content)
        .bind(hash)
        .execute(pool)
        .await
        .unwrap();
    }

    /// A pre-B2-STAGE-3 database: no partial unique index, so duplicates are
    /// still storable and the audit's grouping can be exercised directly.
    async fn open_legacy_schema(tag: &str) -> (SqlitePool, std::path::PathBuf) {
        let path = temp_db_path(tag);
        let pool = SqlitePool::connect(&format!("sqlite://{}?mode=rwc", path.display()))
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE memories (
                id TEXT PRIMARY KEY NOT NULL,
                session_id TEXT NOT NULL,
                work_item_id TEXT,
                content TEXT NOT NULL,
                content_hash TEXT,
                embedding_json TEXT,
                metadata_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                access_count INTEGER NOT NULL,
                last_accessed TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        (pool, path)
    }

    #[tokio::test]
    async fn duplicate_groups_are_scoped_to_work_item_and_skip_null_hashes() {
        let (pool, path) = open_legacy_schema("scoped-duplicates").await;

        // 1. same work item + same hash -> one group
        insert_scoped(&pool, Some("wi-1"), "alpha", Some(&content_hash("alpha"))).await;
        insert_scoped(&pool, Some("wi-1"), "alpha", Some(&content_hash("alpha"))).await;
        // 2. same hash, different work items -> not a group
        insert_scoped(&pool, Some("wi-2"), "beta", Some(&content_hash("beta"))).await;
        insert_scoped(&pool, Some("wi-3"), "beta", Some(&content_hash("beta"))).await;
        // 3. same work item, different hashes -> not a group
        insert_scoped(&pool, Some("wi-4"), "gamma", Some(&content_hash("gamma"))).await;
        insert_scoped(&pool, Some("wi-4"), "delta", Some(&content_hash("delta"))).await;
        // 4. NULL hash never participates, even with a twin content
        insert_scoped(&pool, Some("wi-5"), "epsilon", None).await;
        insert_scoped(&pool, Some("wi-5"), "epsilon", None).await;

        let report = audit(&pool).await.unwrap();
        assert!(report.column_exists);
        assert!(report.content_hash_nullable);
        assert_eq!(report.rows_scanned, 8);
        assert_eq!(report.duplicate_groups, 1, "only case 1 is a group");
        assert_eq!(
            report.duplicate_groups_work_item_scoped, 1,
            "case 1 is inside the index-enforced range"
        );
        assert_eq!(
            report.duplicate_groups_null_work_item, 0,
            "no NULL work item rows here"
        );
        assert_eq!(report.null_work_item_rows, 0);
        assert_eq!(report.missing_hash_rows, 2, "only case 4 is NULL");
        assert_eq!(report.invalid_hash_format_rows, 0);
        assert_eq!(report.hash_mismatch_rows, 0);
        assert!(!report.is_clean());

        pool.close().await;
        remove_db_files(&path);
    }

    #[tokio::test]
    async fn all_null_work_item_rows_are_reported_as_unprotected() {
        let (pool, path) = open_legacy_schema("null-work-item-only").await;

        // Duplicate content under a NULL work item: storable even after
        // B2-STAGE-3, because a unique index treats NULL work items as distinct.
        insert_scoped(&pool, None, "same", Some(&content_hash("same"))).await;
        insert_scoped(&pool, None, "same", Some(&content_hash("same"))).await;
        insert_scoped(&pool, None, "other", Some(&content_hash("other"))).await;

        let report = audit(&pool).await.unwrap();
        assert_eq!(report.rows_scanned, 3);
        assert_eq!(report.null_work_item_rows, 3, "every row lacks a work item");
        assert_eq!(
            report.duplicate_groups_null_work_item, 1,
            "the NULL work item duplicate is reported"
        );
        assert_eq!(
            report.duplicate_groups_work_item_scoped, 0,
            "no row is scoped to a work item"
        );
        assert_eq!(report.duplicate_groups, 1, "total semantics unchanged");
        assert!(
            !report.index_protection.forbidden_index_present,
            "a fresh schema must not carry the forbidden unique index"
        );
        assert_eq!(
            report.index_protection.forbidden_index_name,
            FORBIDDEN_WORK_ITEM_CONTENT_HASH_UNIQUE_INDEX
        );
        assert!(
            report.is_clean(),
            "duplicate hash groups are reported, not treated as failures"
        );

        // A legacy build may still carry the forbidden unique index. The audit
        // must report that as a schema violation rather than rely on it.
        sqlx::query(&format!(
            "CREATE UNIQUE INDEX {FORBIDDEN_WORK_ITEM_CONTENT_HASH_UNIQUE_INDEX}
             ON memories(work_item_id, content_hash)
             WHERE content_hash IS NOT NULL"
        ))
        .execute(&pool)
        .await
        .expect("the legacy index can be recreated on this data set");

        let indexed = audit(&pool).await.unwrap();
        assert!(indexed.index_protection.forbidden_index_present);
        assert!(
            !indexed.is_clean(),
            "a forbidden content-hash unique index must fail the audit"
        );
        assert_eq!(indexed.null_work_item_rows, 3);
        assert_eq!(indexed.duplicate_groups_null_work_item, 1);
        assert_eq!(indexed.duplicate_groups_work_item_scoped, 0);
        assert_eq!(indexed.duplicate_groups, 1);

        pool.close().await;
        remove_db_files(&path);
    }

    #[tokio::test]
    async fn duplicate_groups_split_protected_and_unprotected_scopes() {
        let (pool, path) = open_legacy_schema("null-work-item-mixed").await;

        // Protected range: same work item, same hash.
        insert_scoped(&pool, Some("wi-1"), "alpha", Some(&content_hash("alpha"))).await;
        insert_scoped(&pool, Some("wi-1"), "alpha", Some(&content_hash("alpha"))).await;
        // Unprotected range: NULL work item, same hash.
        insert_scoped(&pool, None, "beta", Some(&content_hash("beta"))).await;
        insert_scoped(&pool, None, "beta", Some(&content_hash("beta"))).await;
        insert_scoped(&pool, None, "gamma", Some(&content_hash("gamma"))).await;
        // Same hash across a NULL and a real work item: different groups.
        insert_scoped(&pool, Some("wi-2"), "beta", Some(&content_hash("beta"))).await;

        let report = audit(&pool).await.unwrap();
        assert_eq!(report.rows_scanned, 6);
        assert_eq!(report.null_work_item_rows, 3);
        assert_eq!(
            report.duplicate_groups_work_item_scoped, 1,
            "alpha under wi-1"
        );
        assert_eq!(report.duplicate_groups_null_work_item, 1, "beta under NULL");
        assert_eq!(
            report.duplicate_groups,
            report.duplicate_groups_work_item_scoped + report.duplicate_groups_null_work_item,
            "total must stay the sum of both scopes"
        );
        assert_eq!(report.duplicate_groups, 2);

        pool.close().await;
        remove_db_files(&path);
    }

    /// Schema + data digest. File bytes are not the unit of proof: SQLite updates
    /// the database header when it opens a WAL file, so only a logical digest can
    /// show that an audit changed no schema and no row.
    async fn db_digest(pool: &SqlitePool) -> String {
        let schema: Vec<String> =
            sqlx::query_scalar("SELECT COALESCE(sql, name) FROM sqlite_master ORDER BY type, name")
                .fetch_all(pool)
                .await
                .unwrap();
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT id || '|' || COALESCE(work_item_id, '') || '|' || COALESCE(content_hash, '')
                    || '|' || content || '|' || metadata_json
             FROM memories ORDER BY id",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        content_hash(&format!("{schema:?}|{rows:?}"))
    }

    #[tokio::test]
    async fn read_only_pool_rejects_writes_and_leaves_schema_and_data_unchanged() {
        let path = temp_db_path("read-only");
        let storage = crate::storage::SqliteStorage::open(&path).await.unwrap();
        insert_legacy(storage.pool(), "content").await;
        insert_legacy(storage.pool(), "other content").await;
        storage.pool().close().await;

        let pool = open_read_only(&path).await.unwrap();
        let before = db_digest(&pool).await;

        let first = audit(&pool).await.unwrap();
        let second = audit(&pool).await.unwrap();
        assert_eq!(first, second, "audit must be deterministic");

        let write = sqlx::query("INSERT INTO memories (id, session_id, content, metadata_json, created_at, access_count, last_accessed)
             VALUES ('x', 's', 'c', '{}', '2026-01-01T00:00:00Z', 0, '2026-01-01T00:00:00Z')")
        .execute(&pool)
        .await;
        assert!(write.is_err(), "read-only audit pool must reject writes");
        assert_eq!(
            before,
            db_digest(&pool).await,
            "audit must not change schema or data"
        );
        pool.close().await;

        // A fresh read-only connection sees the same digest: nothing was persisted.
        let pool = open_read_only(&path).await.unwrap();
        assert_eq!(before, db_digest(&pool).await);
        pool.close().await;

        remove_db_files(&path);
    }

    #[tokio::test]
    async fn audit_reports_missing_column_without_writing() {
        let path = temp_db_path("legacy-no-column");
        let pool = SqlitePool::connect(&format!("sqlite://{}?mode=rwc", path.display()))
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE memories (
                id TEXT PRIMARY KEY NOT NULL,
                session_id TEXT NOT NULL,
                content TEXT NOT NULL,
                metadata_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                access_count INTEGER NOT NULL,
                last_accessed TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;

        let pool = open_read_only(&path).await.unwrap();
        let report = audit(&pool).await.unwrap();
        pool.close().await;

        assert!(!report.column_exists);
        assert!(!report.is_clean());
        assert_eq!(report.rows_scanned, 0);

        remove_db_files(&path);
    }

    #[tokio::test]
    async fn empty_table_reports_zeros_with_column_present() {
        let path = temp_db_path("empty");
        let storage = crate::storage::SqliteStorage::open(&path).await.unwrap();

        let report = backfill(storage.pool()).await.unwrap();
        assert_eq!(
            report,
            HashAudit {
                column_exists: true,
                content_hash_nullable: true,
                index_protection: IndexProtection {
                    forbidden_index_present: true,
                    ..IndexProtection::default()
                },
                ..HashAudit::default()
            }
        );

        drop(storage);
        remove_db_files(&path);
    }
}
