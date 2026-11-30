#![cfg(feature = "test-support")]

use ai_memory_adapter::{
    adapter::{
        CiState, ExactAnchor, Invariant, InvariantSeverity, InvariantStatus, RecordContent, Role,
        TypedRecord, TypedRecordInput, Visibility,
    },
    storage::SqliteStorage,
};
use chrono::{TimeZone, Utc};
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;

fn anchor() -> ExactAnchor {
    ExactAnchor {
        repo: "oahcom/ai-memory-adapter".into(),
        pr: None,
        base_sha: "a".repeat(40),
        head_sha: "b".repeat(40),
        ci_state: CiState::Success,
    }
}

fn record(key: &str, statement: &str) -> TypedRecord {
    TypedRecord::new(TypedRecordInput {
        work_item_id: "wi_00000000-0000-4000-8000-000000000001".into(),
        idempotency_key: key.into(),
        content: RecordContent::Invariant(Invariant {
            invariant_id: format!("INV-{key}"),
            statement: statement.into(),
            scope: json!({"repo":"oahcom/ai-memory-adapter"}),
            severity: InvariantSeverity::Blocking,
            status: InvariantStatus::Active,
        }),
        created_at: Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
        created_by_role: Role::Owner,
        visibility: Visibility::Public,
        exact_anchor: anchor(),
        evidence_refs: vec!["commit:aaaaaaaa".into()],
    })
}

async fn storage() -> (SqliteStorage, String) {
    let path = std::env::temp_dir().join(format!("engineering-{}.db", Uuid::new_v4()));
    let storage = SqliteStorage::open(&path).await.unwrap();
    (storage, path.to_string_lossy().into_owned())
}

#[tokio::test]
async fn typed_store_and_retrieve_round_trip() {
    let (db, path) = storage().await;
    let store = db.engineering();
    let input = record("round-trip", "preserve typed record");
    let outcome = store.store_typed(&input).await.unwrap();
    assert!(!outcome.deduplicated);
    assert_eq!(outcome.record.record_id, input.record_id);

    let loaded = store
        .get_typed(&input.work_item_id, &input.record_id, Role::Implementer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(loaded, input);

    drop(db);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn typed_store_deduplicates_same_business_key() {
    let (db, path) = storage().await;
    let store = db.engineering();
    let first = record("same-key", "same payload");
    let mut retry = first.clone();
    retry.record_id = Uuid::new_v4().to_string();

    let a = store.store_typed(&first).await.unwrap();
    let b = store.store_typed(&retry).await.unwrap();
    assert!(!a.deduplicated);
    assert!(b.deduplicated);
    assert_eq!(a.record.record_id, b.record.record_id);

    drop(db);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn typed_store_rejects_idempotency_content_conflict() {
    let (db, path) = storage().await;
    let store = db.engineering();
    store
        .store_typed(&record("conflict", "original"))
        .await
        .unwrap();

    let error = store
        .store_typed(&record("conflict", "different payload"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("IDEMPOTENCY_CONFLICT"));

    drop(db);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn legacy_retrieve_never_returns_typed_records() {
    use ai_memory_adapter::adapter::{MemoryAdapter, Query};

    let (db, path) = storage().await;
    let store = db.engineering();
    let typed = record("legacy-isolation", "typed-only sentinel");
    store.store_typed(&typed).await.unwrap();

    let legacy = db
        .query(&Query {
            text: "typed-only sentinel".into(),
            session_id: Some("session-never-written".into()),
            work_item_id: Some(typed.work_item_id.clone()),
            limit: 10,
            threshold: 0.0,
        })
        .await
        .unwrap();
    assert!(legacy.is_empty());

    drop(db);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn typed_schema_migration_is_idempotent() {
    let (db, path) = storage().await;
    let first = sqlx::query("PRAGMA table_info(engineering_memories)")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert!(!first.is_empty());
    drop(db);

    let db = SqliteStorage::open(&path).await.unwrap();
    let second = sqlx::query("PRAGMA table_info(engineering_memories)")
        .fetch_all(db.pool())
        .await
        .unwrap();
    let names: Vec<String> = second.iter().map(|r| r.get("name")).collect();
    assert_eq!(
        names,
        vec![
            "record_id",
            "work_item_id",
            "record_type",
            "schema_version",
            "idempotency_key",
            "canonical_payload",
            "payload_json",
            "visibility",
            "state",
            "created_at"
        ]
    );

    drop(db);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn typed_schema_migration_rolls_back_on_failure() {
    let path = std::env::temp_dir().join(format!("engineering-rollback-{}.db", Uuid::new_v4()));
    let path_text = path.to_string_lossy().into_owned();

    // Create a legacy-only database before installing the typed migration hook.
    {
        let db = SqliteStorage::open(&path).await.unwrap();
        sqlx::query("DROP TABLE engineering_memories")
            .execute(db.pool())
            .await
            .unwrap();
    }

    // The hook is process-global; constrain the injected failure to this
    // current-thread test runtime so parallel tests cannot consume it.
    let owner_thread = std::thread::current().id();
    let _guard =
        ai_memory_adapter::test_support_api::set_typed_schema_migration_hook(move |stage| {
            if std::thread::current().id() != owner_thread {
                return Ok(());
            }
            assert_eq!(stage, "after_typed_schema_created");
            Err("INJECT_TYPED_SCHEMA_FAILURE".into())
        });

    let error = match SqliteStorage::open(&path).await {
        Ok(_) => panic!("typed migration should fail after injected hook"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("INJECT_TYPED_SCHEMA_FAILURE"));
    drop(_guard);

    let inspect = sqlx::SqlitePool::connect(&format!("sqlite://{path_text}"))
        .await
        .unwrap();
    let rolled_back = sqlx::query(
        "SELECT name FROM sqlite_master
         WHERE type = 'table' AND name = 'engineering_memories'",
    )
    .fetch_all(&inspect)
    .await
    .unwrap();
    assert!(
        rolled_back.is_empty(),
        "typed table creation must roll back with the injected migration failure"
    );
    inspect.close().await;

    let db = SqliteStorage::open(&path).await.unwrap();
    let tables = sqlx::query(
        "SELECT name FROM sqlite_master WHERE type='table' AND name='engineering_memories'",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(tables.len(), 1);

    drop(db);
    let _ = std::fs::remove_file(path_text);
}
