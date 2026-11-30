#![cfg(feature = "test-support")]

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use ai_memory_adapter::storage::{
    AuthorRole, EngineeringMemory, EngineeringMemoryError, MemoryTypeData, SourceType,
    SqliteStorage,
};
use serde_json::json;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row, SqlitePool,
};
use uuid::Uuid;

struct TestDb(PathBuf);

impl TestDb {
    fn new(label: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "typed-memory-migration-{label}-{}.sqlite3",
            Uuid::new_v4()
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut path = self.0.as_os_str().to_os_string();
            path.push(suffix);
            let _ = std::fs::remove_file(PathBuf::from(path));
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LegacyRow {
    id: String,
    session_id: String,
    content: String,
    embedding_json: Option<String>,
    metadata_json: String,
    created_at: String,
    access_count: i32,
    last_accessed: String,
}

fn legacy_rows() -> Vec<LegacyRow> {
    vec![
        LegacyRow {
            id: Uuid::from_u128(0x1001).to_string(),
            session_id: "legacy-session-a".into(),
            content: "legacy execution description alpha".into(),
            embedding_json: None,
            metadata_json: r#"{"source":"execution_result","verification_status":"unverified"}"#
                .into(),
            created_at: "2024-01-01T00:00:00.000000000Z".into(),
            access_count: 3,
            last_accessed: "2024-03-03T00:00:00.000000000Z".into(),
        },
        LegacyRow {
            id: Uuid::from_u128(0x1002).to_string(),
            session_id: "legacy-session-b".into(),
            content: "legacy execution description beta".into(),
            embedding_json: Some("[0.125,-0.5,0.75]".into()),
            metadata_json: r#"{"source":"execution_result","rev":2}"#.into(),
            created_at: "2024-02-02T00:00:00.000000000Z".into(),
            access_count: 7,
            last_accessed: "2024-04-04T00:00:00.000000000Z".into(),
        },
    ]
}

async fn connect_pool(path: &Path) -> SqlitePool {
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true),
        )
        .await
        .expect("SQLite test database must open")
}

async fn create_legacy_database(path: &Path, rows: &[LegacyRow]) {
    let pool = connect_pool(path).await;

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
    .expect("legacy memories table must be created");

    for row in rows {
        sqlx::query(
            "INSERT INTO memories
             (id, session_id, content, embedding_json, metadata_json,
              created_at, access_count, last_accessed)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&row.id)
        .bind(&row.session_id)
        .bind(&row.content)
        .bind(&row.embedding_json)
        .bind(&row.metadata_json)
        .bind(&row.created_at)
        .bind(row.access_count)
        .bind(&row.last_accessed)
        .execute(&pool)
        .await
        .expect("legacy row must be inserted");
    }

    pool.close().await;
}

async fn read_legacy_rows(pool: &SqlitePool) -> Vec<LegacyRow> {
    let rows = sqlx::query(
        "SELECT id, session_id, content, embedding_json, metadata_json,
                created_at, access_count, last_accessed
         FROM memories ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .expect("legacy rows must remain readable");

    rows.iter()
        .map(|row| LegacyRow {
            id: row.try_get("id").expect("legacy id must be readable"),
            session_id: row
                .try_get("session_id")
                .expect("legacy session_id must be readable"),
            content: row
                .try_get("content")
                .expect("legacy content must be readable"),
            embedding_json: row
                .try_get("embedding_json")
                .expect("legacy embedding_json must be readable"),
            metadata_json: row
                .try_get("metadata_json")
                .expect("legacy metadata_json must be readable"),
            created_at: row
                .try_get("created_at")
                .expect("legacy created_at must be readable"),
            access_count: row
                .try_get("access_count")
                .expect("legacy access_count must be readable"),
            last_accessed: row
                .try_get("last_accessed")
                .expect("legacy last_accessed must be readable"),
        })
        .collect()
}

fn attempt_memory(work_item_id: &str, memory_id: &str, content: &str) -> EngineeringMemory {
    EngineeringMemory {
        memory_id: memory_id.into(),
        work_item_id: work_item_id.into(),
        schema_version: 1,
        content: content.into(),
        status: "started".into(),
        severity: None,
        source_type: SourceType::ExecutionResult,
        source_id: "typed-memory-migration-test".into(),
        author_role: AuthorRole::Implementer,
        captured_at: "2026-11-21T10:00:00Z".into(),
        supersedes: None,
        metadata: json!({"fixture": "typed-memory-migration"}),
        data: MemoryTypeData::Attempt {
            attempt_kind: "test".into(),
            base_sha: None,
            head_sha: None,
            result: None,
            error_fingerprint: None,
            related_findings: Vec::new(),
        },
    }
}

async fn schema_objects(pool: &SqlitePool) -> Vec<(String, String, Option<String>)> {
    let rows = sqlx::query(
        "SELECT type, name, sql
         FROM sqlite_master
         WHERE name NOT LIKE 'sqlite_%'
           AND type IN ('table', 'index', 'trigger', 'view')
         ORDER BY type, name",
    )
    .fetch_all(pool)
    .await
    .expect("SQLite schema objects must be queryable");

    rows.iter()
        .map(|row| {
            (
                row.try_get("type")
                    .expect("schema object type must be readable"),
                row.try_get("name")
                    .expect("schema object name must be readable"),
                row.try_get("sql")
                    .expect("schema object SQL must be readable"),
            )
        })
        .collect()
}

#[tokio::test]
async fn equal_content_in_different_work_items_is_not_a_duplicate() {
    let db = TestDb::new("cross-work-item-duplicate");
    let storage = SqliteStorage::open(db.path())
        .await
        .expect("storage must open");

    let first_memory = attempt_memory(
        "wi_test_work_item_alpha",
        "memory-cross-item-alpha",
        "same canonical engineering content",
    );
    let second_memory = attempt_memory(
        "wi_test_work_item_beta",
        "memory-cross-item-beta",
        "same canonical engineering content",
    );

    let first = storage
        .store_engineering_memory(first_memory)
        .await
        .expect("first WorkItem record must store");
    let second = storage
        .store_engineering_memory(second_memory)
        .await
        .expect("second WorkItem record must store");

    assert!(!first.duplicate);
    assert!(!second.duplicate);
    assert_ne!(
        first.content_hash, second.content_hash,
        "the canonical hash is scoped to its WorkItem"
    );

    let first_receipt = first
        .receipt
        .as_ref()
        .expect("first typed write must produce a receipt");
    let second_receipt = second
        .receipt
        .as_ref()
        .expect("second typed write must produce a receipt");

    assert_ne!(first_receipt.receipt_id, second_receipt.receipt_id);
    assert_eq!(first_receipt.work_item_id, "wi_test_work_item_alpha");
    assert_eq!(second_receipt.work_item_id, "wi_test_work_item_beta");

    let memory_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(storage.pool())
        .await
        .expect("typed memory count must be queryable");
    let receipt_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
        .fetch_one(storage.pool())
        .await
        .expect("typed receipt count must be queryable");

    assert_eq!(memory_count, 2);
    assert_eq!(receipt_count, 2);
}

#[tokio::test]
async fn legacy_execution_description_remains_unverified() {
    let db = TestDb::new("legacy-execution-unverified");
    let rows = vec![legacy_rows().remove(0)];
    create_legacy_database(db.path(), &rows).await;

    let storage = SqliteStorage::open(db.path())
        .await
        .expect("legacy database must migrate");

    assert_eq!(read_legacy_rows(storage.pool()).await, rows);

    let typed_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(storage.pool())
        .await
        .expect("typed memory count must be queryable");
    let receipt_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
        .fetch_one(storage.pool())
        .await
        .expect("typed receipt count must be queryable");

    assert_eq!(
        typed_count, 0,
        "legacy execution text must not become typed"
    );
    assert_eq!(
        receipt_count, 0,
        "legacy execution text must not gain a receipt"
    );

    let typed_lookup = storage
        .get_engineering_memory("wi_legacy_execution", &rows[0].id)
        .await
        .expect("typed lookup must succeed");
    assert!(
        typed_lookup.is_none(),
        "a legacy row must not be exposed as a typed engineering memory"
    );
}

#[tokio::test]
async fn migration_preserves_v01_memory_rows_and_values() {
    let db = TestDb::new("preserve-v01-rows");
    let expected = legacy_rows();
    create_legacy_database(db.path(), &expected).await;

    let storage = SqliteStorage::open(db.path())
        .await
        .expect("legacy database must migrate");

    assert_eq!(
        read_legacy_rows(storage.pool()).await,
        expected,
        "every legacy column value must survive schema migration"
    );

    let null_work_item_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE work_item_id IS NULL")
            .fetch_one(storage.pool())
            .await
            .expect("migrated work_item_id values must be queryable");
    assert_eq!(
        null_work_item_count,
        expected.len() as i64,
        "adding work_item_id must not fabricate a WorkItem association"
    );

    let columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(storage.pool())
        .await
        .expect("migrated legacy columns must be queryable");
    let work_item_columns = columns
        .iter()
        .filter(|row| {
            row.try_get::<String, _>("name")
                .is_ok_and(|name| name == "work_item_id")
        })
        .count();

    assert_eq!(work_item_columns, 1);
}

#[tokio::test]
async fn typed_schema_migration_is_idempotent() {
    let db = TestDb::new("idempotent-schema");
    let storage = SqliteStorage::open(db.path())
        .await
        .expect("first storage open must migrate schema");

    let memory = attempt_memory(
        "wi_idempotent_schema",
        "memory-idempotent-schema",
        "idempotent migration data",
    );
    let stored = storage
        .store_engineering_memory(memory.clone())
        .await
        .expect("typed memory must store");
    let first_objects = schema_objects(storage.pool()).await;

    storage.pool().close().await;
    drop(storage);

    let reopened = SqliteStorage::open(db.path())
        .await
        .expect("second storage open must be idempotent");

    let second_objects = schema_objects(reopened.pool()).await;
    assert_eq!(
        second_objects, first_objects,
        "reopening must not duplicate or alter schema objects"
    );

    let loaded = reopened
        .get_engineering_memory(&memory.work_item_id, &memory.memory_id)
        .await
        .expect("typed memory lookup must succeed")
        .expect("stored typed memory must survive reopening");

    assert_eq!(loaded.memory, memory);
    assert_eq!(loaded.content_hash, stored.content_hash);

    let receipt = reopened
        .get_engineering_memory_receipt(&memory.work_item_id, &stored.content_hash)
        .await
        .expect("receipt lookup must succeed")
        .expect("receipt must survive reopening");

    assert_eq!(
        receipt,
        stored
            .receipt
            .expect("initial typed write must have a receipt")
    );
}

#[tokio::test]
#[ignore = "process-global schema migration hook; run with --ignored --test-threads=1"]
async fn typed_schema_migration_failure_is_non_destructive() {
    let db = TestDb::new("migration-failure-rollback");
    let expected = legacy_rows();
    create_legacy_database(db.path(), &expected).await;

    const FAILURE: &str = "V2_AT_074_INJECTED_SCHEMA_FAILURE";
    let guard = ai_memory_adapter::test_support::set_schema_migration_hook(Arc::new(|stage| {
        if stage == "after_alter_work_item_id" {
            Err(FAILURE.to_owned())
        } else {
            Ok(())
        }
    }));

    let open_result = SqliteStorage::open(db.path()).await;
    assert!(
        open_result.is_err(),
        "schema migration must fail at the injected stage"
    );
    let open_error = open_result
        .err()
        .expect("failed migration must return its error");
    assert!(
        open_error.to_string().contains(FAILURE),
        "migration error must preserve the injected failure marker: {open_error}"
    );

    drop(guard);

    let inspect_pool = connect_pool(db.path()).await;
    let columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(&inspect_pool)
        .await
        .expect("legacy table columns must remain inspectable");
    let column_names = columns
        .iter()
        .map(|row| {
            row.try_get::<String, _>("name")
                .expect("legacy column name must be readable")
        })
        .collect::<Vec<_>>();

    assert!(
        !column_names.iter().any(|name| name == "work_item_id"),
        "ALTER TABLE must roll back with the failed migration"
    );

    let typed_table_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master
         WHERE type = 'table' AND name = 'engineering_memories'",
    )
    .fetch_one(&inspect_pool)
    .await
    .expect("typed schema presence must be queryable");
    assert_eq!(
        typed_table_count, 0,
        "typed DDL must roll back with the failed migration"
    );

    assert_eq!(
        read_legacy_rows(&inspect_pool).await,
        expected,
        "all legacy values must remain usable after the failed migration"
    );

    inspect_pool.close().await;

    let reopened = SqliteStorage::open(db.path())
        .await
        .expect("migration must succeed after removing the injected hook");
    assert_eq!(
        read_legacy_rows(reopened.pool()).await,
        expected,
        "legacy rows must remain readable after a successful retry"
    );
}

#[tokio::test]
async fn migration_does_not_mark_legacy_memories_verified() {
    let db = TestDb::new("legacy-not-verified");
    let expected = legacy_rows();
    create_legacy_database(db.path(), &expected).await;

    let storage = SqliteStorage::open(db.path())
        .await
        .expect("legacy database must migrate");

    assert_eq!(read_legacy_rows(storage.pool()).await, expected);

    let columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(storage.pool())
        .await
        .expect("legacy table columns must be queryable");
    let column_names = columns
        .iter()
        .map(|row| {
            row.try_get::<String, _>("name")
                .expect("legacy column name must be readable")
        })
        .collect::<Vec<_>>();

    for forbidden in ["verification_status", "verified_at", "memory_type"] {
        assert!(
            !column_names.iter().any(|name| name == forbidden),
            "legacy memories must not acquire a {forbidden} column"
        );
    }

    let typed_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(storage.pool())
        .await
        .expect("typed memory count must be queryable");
    let receipt_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
        .fetch_one(storage.pool())
        .await
        .expect("typed receipt count must be queryable");

    assert_eq!(typed_count, 0, "legacy rows must not become typed records");
    assert_eq!(receipt_count, 0, "legacy rows must not gain typed receipts");
}

#[tokio::test]
async fn database_rejects_conflicting_typed_memory_identities() {
    let db = TestDb::new("conflicting-identities");
    let storage = SqliteStorage::open(db.path())
        .await
        .expect("storage must open");

    let original = attempt_memory(
        "wi_identity_conflict",
        "memory-global-identity",
        "original identity content",
    );
    let stored = storage
        .store_engineering_memory(original.clone())
        .await
        .expect("original typed memory must store");

    let conflicting_global_id = attempt_memory(
        &original.work_item_id,
        &original.memory_id,
        "different content under the same global memory_id",
    );
    let api_conflict = storage
        .store_engineering_memory(conflicting_global_id)
        .await;

    assert!(
        matches!(
            api_conflict,
            Err(EngineeringMemoryError::IdempotencyConflict(_))
        ),
        "reusing a global memory_id with different content must conflict"
    );

    let alternate_hash = format!("sha256:{}", "0".repeat(64));
    assert_ne!(
        alternate_hash, stored.content_hash,
        "the primary-key probe must not also collide on the content-hash key"
    );

    let primary_key_conflict = sqlx::query(
        "INSERT INTO engineering_memories
         (memory_id, work_item_id, memory_type, schema_version, content, status,
          source_type, source_id, author_role, captured_at, content_hash,
          supersedes, type_data_json, metadata_json, created_at)
         SELECT memory_id, work_item_id, memory_type, schema_version, content, status,
                source_type, source_id, author_role, captured_at, ?,
                supersedes, type_data_json, metadata_json, created_at
         FROM engineering_memories WHERE memory_id = ?",
    )
    .bind(&alternate_hash)
    .bind(&original.memory_id)
    .execute(storage.pool())
    .await;

    assert!(
        primary_key_conflict.is_err(),
        "the database primary key must reject a duplicate global memory_id"
    );

    let work_item_hash_conflict = sqlx::query(
        "INSERT INTO engineering_memories
         (memory_id, work_item_id, memory_type, schema_version, content, status,
          source_type, source_id, author_role, captured_at, content_hash,
          supersedes, type_data_json, metadata_json, created_at)
         SELECT ?, work_item_id, memory_type, schema_version, content, status,
                source_type, source_id, author_role, captured_at, content_hash,
                supersedes, type_data_json, metadata_json, created_at
         FROM engineering_memories WHERE memory_id = ?",
    )
    .bind("memory-work-item-hash-conflict")
    .bind(&original.memory_id)
    .execute(storage.pool())
    .await;

    assert!(
        work_item_hash_conflict.is_err(),
        "the database must reject a second identity for the same WorkItem/content_hash"
    );
}
