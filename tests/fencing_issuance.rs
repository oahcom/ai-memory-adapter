use ai_memory_adapter::broker_store::{BrokerStore, BrokerStoreError};
use ai_memory_adapter::loop_driver::ProcessingState;
use ai_memory_adapter::sandbox_broker::{AuthoritySnapshot, PublishAction};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row, SqlitePool,
};
use std::time::Duration;

fn snapshot(version: u64, fencing_token: u64) -> AuthoritySnapshot {
    AuthoritySnapshot {
        storage_available: true,
        work_item_id: "WI-FENCING-1".into(),
        state_version: version,
        current_worker_id: "worker-A".into(),
        current_fencing_token: fencing_token,
        lease_expires_at: 1_900_000_000,
        work_item_state: ProcessingState::Eligible,
        base_sha: "base-sha-1".into(),
        head_sha: "head-sha-1".into(),
        prompt_digest: "prompt-digest".into(),
        owner_approved: true,
        allowed_paths: vec!["src".into()],
        allowed_actions: vec![PublishAction::Push],
        last_seen_time: 1_800_000_000,
    }
}

async fn setup() -> (SqlitePool, BrokerStore, std::path::PathBuf) {
    let path = std::env::temp_dir().join(format!(
        "ai-memory-adapter-fencing-{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .busy_timeout(Duration::from_secs(10));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .expect("temporary SQLite database should open");

    let mut connection = pool
        .acquire()
        .await
        .expect("connection should be available");
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *connection)
        .await
        .expect("schema transaction should begin");
    BrokerStore::initialize_schema_in_transaction(&mut connection)
        .await
        .expect("broker schema should initialize");
    sqlx::query("COMMIT")
        .execute(&mut *connection)
        .await
        .expect("schema transaction should commit");
    drop(connection);

    (pool.clone(), BrokerStore::new(pool), path)
}

async fn cleanup(pool: SqlitePool, path: std::path::PathBuf) {
    pool.close().await;
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn fencing_token_regression_is_rejected() {
    let (pool, store, path) = setup().await;
    store
        .put_authority_cache_snapshot(&snapshot(4, 23))
        .await
        .expect("initial cache snapshot should persist");

    assert!(matches!(
        store.put_authority_cache_snapshot(&snapshot(5, 22)).await,
        Err(BrokerStoreError::FencingTokenNotMonotonic)
    ));

    cleanup(pool, path).await;
}

#[tokio::test]
async fn fencing_token_equality_is_rejected_for_issuance() {
    let (pool, store, path) = setup().await;
    store
        .put_authority_cache_snapshot(&snapshot(4, 23))
        .await
        .expect("initial cache snapshot should persist");

    assert!(matches!(
        store
            .issue_fencing_token_and_snapshot(&snapshot(5, 23))
            .await,
        Err(BrokerStoreError::FencingTokenNotMonotonic)
    ));

    cleanup(pool, path).await;
}

#[tokio::test]
async fn zero_fencing_token_is_rejected() {
    let (pool, store, path) = setup().await;

    assert!(matches!(
        store
            .issue_fencing_token_and_snapshot(&snapshot(1, 0))
            .await,
        Err(BrokerStoreError::FencingTokenNotMonotonic)
    ));

    cleanup(pool, path).await;
}

#[tokio::test]
async fn newer_state_version_with_regressed_fencing_token_is_rejected() {
    let (pool, store, path) = setup().await;
    store
        .put_authority_cache_snapshot(&snapshot(4, 23))
        .await
        .expect("initial cache snapshot should persist");

    assert!(matches!(
        store
            .issue_fencing_token_and_snapshot(&snapshot(5, 22))
            .await,
        Err(BrokerStoreError::FencingTokenNotMonotonic)
    ));

    cleanup(pool, path).await;
}

#[tokio::test]
async fn concurrent_same_token_issuance_has_only_one_success() {
    let (pool, store, path) = setup().await;
    store
        .put_authority_cache_snapshot(&snapshot(4, 23))
        .await
        .expect("initial cache snapshot should persist");

    let candidate = snapshot(5, 24);
    let (first, second) = tokio::join!(
        store.issue_fencing_token_and_snapshot(&candidate),
        store.issue_fencing_token_and_snapshot(&candidate),
    );

    assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
    assert_eq!(
        usize::from(first.is_err()) + usize::from(second.is_err()),
        1
    );

    let issued_token = first
        .ok()
        .or_else(|| second.ok())
        .expect("exactly one concurrent issuance should succeed");
    assert!(issued_token > 23);

    cleanup(pool, path).await;
}

#[tokio::test]
async fn issued_snapshot_can_be_read_back() {
    let (pool, store, path) = setup().await;
    let candidate = snapshot(5, 24);

    let issued_token = store
        .issue_fencing_token_and_snapshot(&candidate)
        .await
        .expect("initial fencing generation should issue");

    assert_eq!(issued_token, 24);

    let row = sqlx::query(
        "SELECT state_version, fencing_token, snapshot_json
         FROM work_item_authority WHERE work_item_id = ?",
    )
    .bind(&candidate.work_item_id)
    .fetch_one(&pool)
    .await
    .expect("issued snapshot should be readable");

    let stored_version: i64 = row
        .try_get("state_version")
        .expect("state version should be present");
    let stored_token: i64 = row
        .try_get("fencing_token")
        .expect("fencing token should be present");
    let stored_json: String = row
        .try_get("snapshot_json")
        .expect("snapshot JSON should be present");
    let stored_snapshot: AuthoritySnapshot =
        serde_json::from_str(&stored_json).expect("snapshot JSON should deserialize");

    assert_eq!(stored_version, 5);
    assert_eq!(stored_token, 24);
    assert_eq!(stored_snapshot, candidate);

    cleanup(pool, path).await;
}

#[tokio::test]
async fn fencing_token_above_i64_fails_cleanly() {
    let (pool, store, path) = setup().await;
    let too_large = 9_223_372_036_854_775_808_u64;

    assert!(matches!(
        store
            .issue_fencing_token_and_snapshot(&snapshot(1, too_large))
            .await,
        Err(BrokerStoreError::FencingTokenExhausted)
    ));

    cleanup(pool, path).await;
}
