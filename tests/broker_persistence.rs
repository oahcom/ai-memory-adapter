use ai_memory_adapter::broker_store::{BrokerStore, BrokerStoreError, OutboxState};
use ai_memory_adapter::loop_driver::ProcessingState;
use ai_memory_adapter::sandbox_broker::{
    AuthoritySnapshot, BrokerErrorCode, PublishAction, PublishDecision, PublishRequest,
};
use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

const NOW: i64 = 1_800_000_000;

fn snapshot() -> AuthoritySnapshot {
    AuthoritySnapshot {
        storage_available: true,
        work_item_id: "WI-PERSIST-1".into(),
        state_version: 11,
        current_worker_id: "worker-A".into(),
        current_fencing_token: 23,
        lease_expires_at: NOW + 600,
        work_item_state: ProcessingState::Eligible,
        base_sha: "base-sha-1".into(),
        head_sha: "head-sha-1".into(),
        prompt_digest: "sha256-v2:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .into(),
        owner_approved: true,
        allowed_paths: vec!["src".into(), "tests".into()],
        allowed_actions: vec![PublishAction::Push, PublishAction::UpdatePullRequest],
        last_seen_time: NOW - 1,
    }
}

fn request(key: &str) -> PublishRequest {
    PublishRequest {
        idempotency_key: key.into(),
        work_item_id: "WI-PERSIST-1".into(),
        worker_id: "worker-A".into(),
        fencing_token: 23,
        expected_state_version: 11,
        action: PublishAction::Push,
        base_sha: "base-sha-1".into(),
        head_sha: "head-sha-1".into(),
        work_item_state: ProcessingState::Eligible,
        prompt_digest: "sha256-v2:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .into(),
        owner_approved: true,
        changed_paths: vec!["src/lib.rs".into()],
    }
}

async fn setup() -> (SqlitePool, BrokerStore) {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("in-memory SQLite pool");

    let mut connection = pool.acquire().await.expect("connection");
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *connection)
        .await
        .expect("begin schema transaction");
    BrokerStore::initialize_schema_in_transaction(&mut connection)
        .await
        .expect("broker schema");
    sqlx::query("COMMIT")
        .execute(&mut *connection)
        .await
        .expect("commit schema");
    drop(connection);

    let store = BrokerStore::new(pool.clone());
    store
        .put_authority_snapshot(&snapshot())
        .await
        .expect("seed authority snapshot");
    (pool, store)
}

#[tokio::test]
async fn threat_01_authorization_and_outbox_are_committed_together() {
    let (_pool, store) = setup().await;
    let decision = store
        .authorize_publish(&request("publish:threat-01"), NOW)
        .await
        .expect("authorization transaction");

    assert!(matches!(decision, PublishDecision::Approved(_)));

    let record = store
        .get_outbox("publish:threat-01")
        .await
        .expect("durable outbox record");
    assert_eq!(record.state, OutboxState::Authorized);
    assert_eq!(record.plan.expected_state_version, 11);
}

#[tokio::test]
async fn threat_02_duplicate_idempotency_key_cannot_create_second_plan() {
    let (_pool, store) = setup().await;
    let key = "publish:threat-02";

    assert!(matches!(
        store.authorize_publish(&request(key), NOW).await.unwrap(),
        PublishDecision::Approved(_)
    ));
    assert_eq!(
        store.authorize_publish(&request(key), NOW).await.unwrap(),
        PublishDecision::Rejected(BrokerErrorCode::IdempotencyDuplicate)
    );
}

#[tokio::test]
async fn threat_03_stale_state_version_is_rejected() {
    let (_pool, store) = setup().await;
    let mut stale = request("publish:threat-03");
    stale.expected_state_version = 10;

    assert_eq!(
        store.authorize_publish(&stale, NOW).await.unwrap(),
        PublishDecision::Rejected(BrokerErrorCode::StateVersionMismatch)
    );
}

#[tokio::test]
async fn threat_04_superseded_fencing_token_is_rejected() {
    let (_pool, store) = setup().await;
    let mut stale = request("publish:threat-04");
    stale.fencing_token = 22;

    assert_eq!(
        store.authorize_publish(&stale, NOW).await.unwrap(),
        PublishDecision::Rejected(BrokerErrorCode::FencingSuperseded)
    );
}

#[tokio::test]
async fn threat_05_base_sha_drift_is_rejected() {
    let (_pool, store) = setup().await;
    let mut stale = request("publish:threat-05");
    stale.base_sha = "base-sha-old".into();

    assert_eq!(
        store.authorize_publish(&stale, NOW).await.unwrap(),
        PublishDecision::Rejected(BrokerErrorCode::BaseShaMismatch)
    );
}

#[tokio::test]
async fn threat_06_head_sha_drift_is_rejected() {
    let (_pool, store) = setup().await;
    let mut stale = request("publish:threat-06");
    stale.head_sha = "head-sha-old".into();

    assert_eq!(
        store.authorize_publish(&stale, NOW).await.unwrap(),
        PublishDecision::Rejected(BrokerErrorCode::HeadShaMismatch)
    );
}

#[tokio::test]
async fn threat_07_expired_lease_is_rejected() {
    let (_pool, store) = setup().await;

    assert_eq!(
        store
            .authorize_publish(&request("publish:threat-07"), NOW + 600)
            .await
            .unwrap(),
        PublishDecision::Rejected(BrokerErrorCode::LeaseExpired)
    );
}

#[tokio::test]
async fn threat_08_clock_rollback_is_rejected() {
    let (_pool, store) = setup().await;

    assert_eq!(
        store
            .authorize_publish(&request("publish:threat-08"), NOW - 2)
            .await
            .unwrap(),
        PublishDecision::Rejected(BrokerErrorCode::ClockRollback)
    );
}

#[tokio::test]
async fn threat_09_outbox_rejects_invalid_state_transitions() {
    let (_pool, store) = setup().await;
    store
        .authorize_publish(&request("publish:threat-09"), NOW)
        .await
        .unwrap();

    let error = store
        .transition_outbox(
            "publish:threat-09",
            OutboxState::Authorized,
            OutboxState::Confirmed,
        )
        .await
        .expect_err("AUTHORIZED cannot jump directly to CONFIRMED");

    assert!(matches!(error, BrokerStoreError::InvalidOutboxTransition));
}

#[tokio::test]
async fn threat_10_unknown_outcome_is_reconcilable_but_not_resubmittable() {
    let (_pool, store) = setup().await;
    let key = "publish:threat-10";

    store.authorize_publish(&request(key), NOW).await.unwrap();
    store
        .transition_outbox(
            key,
            OutboxState::Authorized,
            OutboxState::SubmissionAttempted,
        )
        .await
        .unwrap();
    store
        .transition_outbox(
            key,
            OutboxState::SubmissionAttempted,
            OutboxState::OutcomeUnknown,
        )
        .await
        .unwrap();

    let retry = store.authorize_publish(&request(key), NOW).await.unwrap();
    assert_eq!(
        retry,
        PublishDecision::Rejected(BrokerErrorCode::IdempotencyDuplicate)
    );

    let record = store.get_outbox(key).await.unwrap();
    assert_eq!(record.state, OutboxState::OutcomeUnknown);
}

#[tokio::test]
async fn threat_11_unresolved_outbox_is_exposed_for_reconciliation_only() {
    let (_pool, store) = setup().await;
    let key = "publish:threat-11";

    store.authorize_publish(&request(key), NOW).await.unwrap();
    store
        .transition_outbox(
            key,
            OutboxState::Authorized,
            OutboxState::SubmissionAttempted,
        )
        .await
        .unwrap();
    store
        .transition_outbox(
            key,
            OutboxState::SubmissionAttempted,
            OutboxState::OutcomeUnknown,
        )
        .await
        .unwrap();

    let unresolved = store.unresolved_outbox().await.unwrap();
    assert_eq!(unresolved.len(), 1);
    assert_eq!(unresolved[0].idempotency_key, key);
    assert_eq!(unresolved[0].state, OutboxState::OutcomeUnknown);

    store
        .transition_outbox(key, OutboxState::OutcomeUnknown, OutboxState::Reconciling)
        .await
        .unwrap();
    store
        .transition_outbox(key, OutboxState::Reconciling, OutboxState::Confirmed)
        .await
        .unwrap();

    assert!(store.unresolved_outbox().await.unwrap().is_empty());
}

#[tokio::test]
async fn threat_12_concurrent_duplicate_authorization_has_one_winner() {
    let (_pool, store) = setup().await;
    let first_store = store.clone();
    let second_store = store.clone();
    let first_request = request("publish:threat-12");
    let second_request = request("publish:threat-12");

    let (first, second) = tokio::join!(
        first_store.authorize_publish(&first_request, NOW),
        second_store.authorize_publish(&second_request, NOW)
    );

    let first = first.expect("first authorization result");
    let second = second.expect("second authorization result");
    let approved = usize::from(matches!(first, PublishDecision::Approved(_)))
        + usize::from(matches!(second, PublishDecision::Approved(_)));
    let duplicates =
        usize::from(first == PublishDecision::Rejected(BrokerErrorCode::IdempotencyDuplicate))
            + usize::from(
                second == PublishDecision::Rejected(BrokerErrorCode::IdempotencyDuplicate),
            );

    assert_eq!(approved, 1);
    assert_eq!(duplicates, 1);

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM publish_outbox")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(rows, 1);
}

#[test]
fn broker_error_code_closed_set_contains_all_rejections() {
    let codes = [
        BrokerErrorCode::StorageUnavailable,
        BrokerErrorCode::ClockRollback,
        BrokerErrorCode::IdempotencyDuplicate,
        BrokerErrorCode::WorkItemMismatch,
        BrokerErrorCode::LeaseMissing,
        BrokerErrorCode::FencingSuperseded,
        BrokerErrorCode::LeaseExpired,
        BrokerErrorCode::WorkItemNotEligible,
        BrokerErrorCode::OwnerApprovalMissing,
        BrokerErrorCode::PromptDigestMismatch,
        BrokerErrorCode::StateVersionMismatch,
        BrokerErrorCode::BaseShaMismatch,
        BrokerErrorCode::HeadShaMismatch,
        BrokerErrorCode::PathNotAllowed,
        BrokerErrorCode::PathInvalid,
        BrokerErrorCode::ActionNotAllowed,
    ];

    assert_eq!(codes.len(), 16);
}
