use ai_memory_adapter::adapter::{MemoryAdapter, Query};
use ai_memory_adapter::storage::{sqlite::CURRENT_SCHEMA_VERSION, SqliteStorage};
use sqlx::{sqlite::SqliteConnectOptions, sqlite::SqlitePoolOptions, SqlitePool};
use std::path::{Path, PathBuf};
use uuid::Uuid;

fn database_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ai-memory-adapter-schema-{label}-{}.sqlite3",
        Uuid::new_v4()
    ))
}

async fn raw_pool(path: &Path) -> SqlitePool {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true);

    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap()
}

async fn seed_v01_database(path: &Path) -> String {
    let pool = raw_pool(path).await;
    let memory_id = Uuid::new_v4().to_string();

    // Historical v0.1 memories table. In particular, work_item_id and
    // content_hash are absent and must be added by initialize_schema.
    sqlx::query(
        "CREATE TABLE memories (
            id TEXT PRIMARY KEY NOT NULL,
            session_id TEXT NOT NULL,
            content TEXT NOT NULL,
            embedding_json TEXT,
            metadata_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            access_count INTEGER NOT NULL CHECK (access_count >= 0),
            last_accessed TEXT NOT NULL
        )",
    )
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO memories (
            id,
            session_id,
            content,
            embedding_json,
            metadata_json,
            created_at,
            access_count,
            last_accessed
        ) VALUES (?, ?, ?, NULL, ?, ?, 0, ?)",
    )
    .bind(&memory_id)
    .bind("legacy-session-001")
    .bind("legacy migration payload remains readable")
    .bind(r#"{"origin":"v0.1","preserved":true,"confidentiality":"public","tainted":false}"#)
    .bind("2026-11-30T10:00:00Z")
    .bind("2026-11-30T10:00:00Z")
    .execute(&pool)
    .await
    .unwrap();

    // Historical v0.1 receipt schema. Its idempotency key is named
    // idempotency_key, not request_id.
    sqlx::query(
        "CREATE TABLE memory_idempotency (
            idempotency_key TEXT PRIMARY KEY NOT NULL,
            work_item_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            payload_digest TEXT NOT NULL,
            memory_id TEXT NOT NULL UNIQUE,
            created_at TEXT NOT NULL,
            FOREIGN KEY(memory_id)
                REFERENCES memories(id)
                ON DELETE CASCADE
        )",
    )
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO memory_idempotency (
            idempotency_key,
            work_item_id,
            session_id,
            payload_digest,
            memory_id,
            created_at
        ) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind("legacy-request-001")
    .bind("wi-legacy-001")
    .bind("legacy-session-001")
    .bind("historical-noncanonical-digest")
    .bind(&memory_id)
    .bind("2026-11-30T10:00:00Z")
    .execute(&pool)
    .await
    .unwrap();

    pool.close().await;
    memory_id
}

async fn table_exists(pool: &SqlitePool, name: &str) -> bool {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM sqlite_master
         WHERE type = 'table' AND name = ?",
    )
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap();

    count == 1
}

async fn cleanup_pool(pool: SqlitePool, path: &Path) {
    pool.close().await;
    remove_db_files(path);
}

fn remove_db_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(path.with_extension("sqlite3-shm"));
    let _ = std::fs::remove_file(path.with_extension("sqlite3-wal"));
}

async fn cleanup_storage(storage: SqliteStorage, path: &Path) {
    storage.pool().close().await;
    remove_db_files(path);
}

#[tokio::test]
async fn migrates_v01_database_and_preserves_legacy_receipts() {
    let path = database_path("v01-upgrade");
    let memory_id = seed_v01_database(&path).await;

    let storage = SqliteStorage::open(&path).await.unwrap();

    assert!(table_exists(storage.pool(), "memories").await);
    assert!(table_exists(storage.pool(), "typed_memories").await);
    assert!(table_exists(storage.pool(), "store_receipts").await);
    assert!(table_exists(storage.pool(), "engineering_memory_migration_rejects").await);

    // The original receipt table is retained as a historical archive.
    assert!(table_exists(storage.pool(), "memory_idempotency_legacy").await);

    let legacy_receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM memory_idempotency_legacy
         WHERE idempotency_key = 'legacy-request-001'
           AND memory_id = ?",
    )
    .bind(&memory_id)
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert_eq!(legacy_receipts, 1);

    // The historical receipt is also copied into the active receipt table.
    // Its historical digest is preserved rather than silently normalized.
    let active_receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM memory_idempotency
         WHERE request_id = 'legacy-request-001'
           AND memory_id = ?",
    )
    .bind(&memory_id)
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert_eq!(active_receipts, 1);

    let copied_digest: String = sqlx::query_scalar(
        "SELECT payload_digest
         FROM memory_idempotency
         WHERE request_id = 'legacy-request-001'",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert_eq!(copied_digest, "historical-noncanonical-digest");

    // The original v0.1 record remains in the legacy table.
    let legacy_memory_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE id = ?")
        .bind(&memory_id)
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert_eq!(legacy_memory_count, 1);

    cleanup_storage(storage, &path).await;
}

#[tokio::test]
async fn legacy_engineering_memories_are_rejected_without_typed_promotion() {
    let path = database_path("migration-rejects");
    let pool = raw_pool(&path).await;

    // Reproduce the v0.1 engineering-memory structure inspected by
    // initialize_schema. All columns used by its legacy-row SELECT are
    // supplied explicitly.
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
    .execute(&pool)
    .await
    .unwrap();

    let legacy_memory_id = Uuid::new_v4().to_string();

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
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?)",
    )
    .bind(&legacy_memory_id)
    .bind("wi-legacy-reject-001")
    .bind("finding")
    .bind(1_i64)
    .bind("Legacy finding content")
    .bind("open")
    .bind("execution_result")
    .bind("legacy-execution-001")
    .bind("implementer")
    .bind("2026-11-30T10:00:00Z")
    .bind("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    .bind(r#"{"finding_code":"F-001"}"#)
    .bind(r#"{"legacy":true}"#)
    .bind("2026-11-30T10:00:00Z")
    .execute(&pool)
    .await
    .unwrap();

    pool.close().await;

    let storage = SqliteStorage::open(&path).await.unwrap();

    let rejection = sqlx::query(
        "SELECT
            legacy_memory_id,
            legacy_work_item_id,
            legacy_memory_type,
            legacy_status,
            reason,
            detail,
            legacy_row_json
         FROM engineering_memory_migration_rejects
         WHERE legacy_memory_id = ?",
    )
    .bind(&legacy_memory_id)
    .fetch_one(storage.pool())
    .await
    .unwrap();

    use sqlx::Row;

    let rejected_id: String = rejection.try_get("legacy_memory_id").unwrap();
    let rejected_work_item: Option<String> = rejection.try_get("legacy_work_item_id").unwrap();
    let rejected_kind: Option<String> = rejection.try_get("legacy_memory_type").unwrap();
    let rejected_status: Option<String> = rejection.try_get("legacy_status").unwrap();
    let reason: String = rejection.try_get("reason").unwrap();
    let detail: String = rejection.try_get("detail").unwrap();
    let legacy_json: String = rejection.try_get("legacy_row_json").unwrap();

    assert_eq!(rejected_id, legacy_memory_id);
    assert_eq!(rejected_work_item.as_deref(), Some("wi-legacy-reject-001"));
    assert_eq!(rejected_kind.as_deref(), Some("finding"));
    assert_eq!(rejected_status.as_deref(), Some("open"));

    assert_eq!(reason, "UNMAPPABLE_KIND");
    assert!(!detail.trim().is_empty());

    let preserved: serde_json::Value = serde_json::from_str(&legacy_json).unwrap();

    assert_eq!(preserved["memory_id"], serde_json::json!(legacy_memory_id));
    assert_eq!(preserved["memory_type"], "finding");
    assert_eq!(preserved["source_type"], "execution_result");
    assert_eq!(preserved["source_id"], "legacy-execution-001");
    assert_eq!(preserved["captured_at"], "2026-11-30T10:00:00Z");

    // Rejection is an audit record, not a typed-memory promotion.
    let typed_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert_eq!(typed_count, 0);

    // Re-running initialization must not duplicate the rejection.
    let rejection_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM engineering_memory_migration_rejects
         WHERE legacy_memory_id = ? AND reason = 'UNMAPPABLE_KIND'",
    )
    .bind(&legacy_memory_id)
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert_eq!(rejection_count, 1);

    cleanup_storage(storage, &path).await;
}

#[tokio::test]
async fn legacy_memories_without_explicit_public_label_are_hidden_after_migration() {
    let path = database_path("legacy-unlabelled-hidden");
    let _memory_id = seed_v01_database(&path).await;
    let storage = SqliteStorage::open(&path).await.unwrap();
    sqlx::query("UPDATE memories SET metadata_json = ? WHERE session_id = ?")
        .bind(r#"{"origin":"v0.1","preserved":true}"#)
        .bind("legacy-session-001")
        .execute(storage.pool())
        .await
        .unwrap();
    let query = Query {
        text: "legacy migration".into(),
        session_id: Some("legacy-session-001".into()),
        work_item_id: None,
        limit: 10,
        threshold: 0.0,
    };
    assert!(storage.query(&query).await.unwrap().is_empty());
    cleanup_storage(storage, &path).await;
}

#[tokio::test]
async fn legacy_memories_remain_queryable_after_migration() {
    let path = database_path("legacy-readable");
    let memory_id = seed_v01_database(&path).await;

    let storage = SqliteStorage::open(&path).await.unwrap();

    // The historical v0.1 row has no work_item_id column.
    // Migration adds the nullable column but deliberately does not infer
    // or backfill its value from memory_idempotency.
    //
    // Query by the original session_id, not by work_item_id, so the test
    // verifies actual legacy readability without inventing migration semantics.
    let query = Query {
        text: "legacy migration".into(),
        session_id: Some("legacy-session-001".into()),
        work_item_id: None,
        limit: 10,
        threshold: 0.0,
    };

    let results = storage.query(&query).await.unwrap();

    let result = results
        .iter()
        .find(|entry| entry.id.to_string() == memory_id)
        .expect("the original v0.1 memory must remain queryable by session");

    assert_eq!(result.content, "legacy migration payload remains readable");
    assert_eq!(result.session_id, "legacy-session-001");

    // V2-DB-13: migration must not rewrite historical records or infer
    // a WorkItem association from the separate historical receipt.
    assert_eq!(result.work_item_id, None);

    assert_eq!(result.metadata["origin"], serde_json::json!("v0.1"));
    assert_eq!(result.metadata["preserved"], serde_json::json!(true));

    cleanup_storage(storage, &path).await;
}

#[tokio::test]
async fn schema_version_is_stable_across_repeated_open() {
    let path = database_path("version-idempotent");
    seed_v01_database(&path).await;

    let first = SqliteStorage::open(&path).await.unwrap();

    let first_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(first.pool())
        .await
        .unwrap();

    assert_eq!(first_version, CURRENT_SCHEMA_VERSION);

    first.pool().close().await;

    let second = SqliteStorage::open(&path).await.unwrap();

    let second_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(second.pool())
        .await
        .unwrap();

    assert_eq!(second_version, first_version);
    assert_eq!(second_version, CURRENT_SCHEMA_VERSION);

    // Both schema creation and version publication are idempotent.
    assert!(table_exists(second.pool(), "engineering_memory_migration_rejects").await);

    let receipt_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memory_idempotency_legacy")
        .fetch_one(second.pool())
        .await
        .unwrap();

    assert_eq!(receipt_count, 1);

    cleanup_storage(second, &path).await;
}

#[tokio::test]
async fn newer_unsupported_schema_version_fails_without_schema_changes() {
    let path = database_path("future-version");
    let pool = raw_pool(&path).await;

    sqlx::query(
        "CREATE TABLE memories (
            id TEXT PRIMARY KEY NOT NULL,
            session_id TEXT NOT NULL,
            content TEXT NOT NULL,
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

    let future_version = CURRENT_SCHEMA_VERSION + 1;

    let pragma = format!("PRAGMA user_version = {future_version}");
    sqlx::query(&pragma).execute(&pool).await.unwrap();

    pool.close().await;

    // The newer database must not be opened by this binary.
    let error = SqliteStorage::open(&path)
        .await
        .err()
        .expect("opening a newer unsupported schema must fail");

    assert!(
        error
            .to_string()
            .contains("unsupported database schema version"),
        "unexpected error: {error}"
    );

    // The database remains accessible after the failed initialization.
    let verification_pool = raw_pool(&path).await;

    let stored_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&verification_pool)
        .await
        .unwrap();

    assert_eq!(stored_version, future_version);

    assert!(table_exists(&verification_pool, "memories").await);

    // Version validation happened before DDL, so the unsupported database
    // did not acquire any of the current binary's new schema structures.
    assert!(!table_exists(&verification_pool, "typed_memories").await);
    assert!(!table_exists(&verification_pool, "store_receipts").await);
    assert!(!table_exists(&verification_pool, "engineering_memory_migration_rejects").await);

    cleanup_pool(verification_pool, &path).await;
}
