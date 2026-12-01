use ai_memory_adapter::broker_store::{BrokerStore, BrokerStoreError};
use ai_memory_adapter::loop_driver::ProcessingState;
use ai_memory_adapter::sandbox_broker::{AuthoritySnapshot, PublishAction};
use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

fn snapshot(version: u64) -> AuthoritySnapshot {
    AuthoritySnapshot {
        storage_available: true,
        work_item_id: "WI-CAS-1".into(),
        state_version: version,
        current_worker_id: "worker-A".into(),
        current_fencing_token: 23,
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

async fn setup() -> (SqlitePool, BrokerStore) {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let mut connection = pool.acquire().await.unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *connection)
        .await
        .unwrap();
    BrokerStore::initialize_schema_in_transaction(&mut connection)
        .await
        .unwrap();
    sqlx::query("COMMIT")
        .execute(&mut *connection)
        .await
        .unwrap();
    drop(connection);
    (pool.clone(), BrokerStore::new(pool))
}

#[tokio::test]
async fn same_version_snapshot_replacement_fails_with_concurrent_modification() {
    let (_pool, store) = setup().await;
    store
        .put_authority_cache_snapshot(&snapshot(4))
        .await
        .unwrap();
    assert!(matches!(
        store.put_authority_cache_snapshot(&snapshot(4)).await,
        Err(BrokerStoreError::ConcurrentModification)
    ));
}

#[tokio::test]
async fn stale_snapshot_replacement_fails_with_concurrent_modification() {
    let (_pool, store) = setup().await;
    store
        .put_authority_cache_snapshot(&snapshot(4))
        .await
        .unwrap();
    assert!(matches!(
        store.put_authority_cache_snapshot(&snapshot(3)).await,
        Err(BrokerStoreError::ConcurrentModification)
    ));
}

#[tokio::test]
async fn strictly_newer_snapshot_can_be_installed() {
    let (_pool, store) = setup().await;
    store
        .put_authority_cache_snapshot(&snapshot(4))
        .await
        .unwrap();
    store
        .put_authority_cache_snapshot(&snapshot(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn unsigned_integer_overflow_fails_cleanly() {
    let (_pool, store) = setup().await;
    assert!(matches!(
        store
            .put_authority_cache_snapshot(&snapshot(u64::MAX))
            .await,
        Err(BrokerStoreError::FencingTokenExhausted)
    ));
}

#[tokio::test]
async fn legacy_outbox_migration_quarantines_unverified_confirmations() {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE publish_outbox (
            idempotency_key TEXT PRIMARY KEY NOT NULL,
            work_item_id TEXT NOT NULL,
            state TEXT NOT NULL CHECK (state IN (
                'AUTHORIZED', 'SUBMISSION_ATTEMPTED', 'OUTCOME_UNKNOWN',
                'RECONCILING', 'CONFIRMED', 'REJECTED'
            )),
            plan_json TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        )",
    )
    .execute(&pool)
    .await
    .unwrap();
    for (key, state) in [
        ("legacy-auth", "AUTHORIZED"),
        ("legacy-confirmed", "CONFIRMED"),
    ] {
        sqlx::query(
            "INSERT INTO publish_outbox
             (idempotency_key, work_item_id, state, plan_json, created_at, updated_at)
             VALUES (?, 'WI-LEGACY', ?, '{}', 1, 1)",
        )
        .bind(key)
        .bind(state)
        .execute(&pool)
        .await
        .unwrap();
    }
    let mut connection = pool.acquire().await.unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *connection)
        .await
        .unwrap();
    BrokerStore::initialize_schema_in_transaction(&mut connection)
        .await
        .unwrap();
    sqlx::query("COMMIT")
        .execute(&mut *connection)
        .await
        .unwrap();
    drop(connection);
    let migrated: Vec<(String, String)> = sqlx::query_as(
        "SELECT idempotency_key, state FROM publish_outbox ORDER BY idempotency_key",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        migrated[0],
        ("legacy-auth".into(), "INTENT_RECORDED".into())
    );
    assert_eq!(
        migrated[1],
        ("legacy-confirmed".into(), "RECONCILIATION_BLOCKED".into())
    );
}
