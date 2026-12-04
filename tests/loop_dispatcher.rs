use ai_memory_adapter::broker_store::BrokerStore;
use ai_memory_adapter::loop_dispatch::{
    connect_memory_database, decision_request_count, dispatch_pending, enqueue_event, event_state,
    DispatchConfig, DispatchRole,
};
use ai_memory_adapter::loop_driver::{
    parse_event, research_scope_digest_with_paths, EventEnvelope, ProcessingState, Role,
};
use ai_memory_adapter::sandbox_broker::{AuthoritySnapshot, PublishAction};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};
#[path = "common/research.rs"]
mod research;

const PROMPT_DIGEST: &str =
    "sha256-v2:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn timestamp() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-11-30T12:00:00Z")
        .expect("valid timestamp")
        .with_timezone(&Utc)
}

fn common_payload(delivery_id: &str) -> Value {
    json!({
        "repository_id": 123,
        "repository_full_name": "oahcom/ai-memory-adapter",
        "changed_paths": ["src/loop_dispatch.rs"],
        "delivery_id": delivery_id,
        "work_item_id": "WI-001",
        "target_revision": "revision-001",
        "work_category": "implementation",
        "approved_prompt_digest": PROMPT_DIGEST,
        "occurred_at": timestamp().to_rfc3339(),
        "job_id": "job-001",
        "terminal_status": "completed"
    })
}

fn envelope(delivery_id: &str) -> EventEnvelope {
    let mut envelope = EventEnvelope {
        contract_version: "0.1".into(),
        repository_id: 123,
        delivery_id: delivery_id.into(),
        event_type: "job.terminal".into(),
        entity_number: 1795,
        payload: common_payload(delivery_id),
    };
    let validated = parse_event(&envelope).expect("test event validates");
    let scope_digest = research_scope_digest_with_paths(
        &validated,
        &["src".into(), "tests".into()],
        &["src/loop_dispatch.rs".into()],
    );
    envelope.payload["research_gate"] = serde_json::to_value(research::skip_research_gate(
        "WI-001",
        "oahcom/ai-memory-adapter",
        "base-001",
        &scope_digest,
    ))
    .expect("research gate serializes");
    envelope
}

async fn database() -> SqlitePool {
    connect_memory_database()
        .await
        .expect("memory database initializes")
}

/// Writes an actual AuthoritySnapshot through the production BrokerStore API.
///
/// This intentionally does not add target_revision: the production
/// AuthoritySnapshot type does not contain that field.
async fn insert_authority_snapshot(pool: &SqlitePool) {
    let snapshot = AuthoritySnapshot {
        storage_available: true,
        work_item_id: "WI-001".into(),
        state_version: 7,
        current_worker_id: "worker-1".into(),
        current_fencing_token: 5,
        lease_expires_at: timestamp().timestamp() + 3600,
        work_item_state: ProcessingState::Eligible,
        base_sha: "base-001".into(),
        head_sha: "head-001".into(),
        prompt_digest: PROMPT_DIGEST.into(),
        owner_approved: true,
        allowed_paths: vec!["src".into(), "tests".into()],
        allowed_actions: vec![PublishAction::Push],
        last_seen_time: timestamp().timestamp(),
    };

    let store = BrokerStore::new(pool.clone());

    store
        .put_authority_cache_snapshot(&snapshot)
        .await
        .expect("production authority snapshot inserted");
}

fn config() -> DispatchConfig {
    DispatchConfig {
        limit: 100,
        now: timestamp(),
        role: DispatchRole::Explicit(Role::CImplementationWorker),
        deadline_secs: 900,
        dry_run: false,
    }
}

async fn enqueue(pool: &SqlitePool, event: &EventEnvelope) -> i64 {
    enqueue_event(pool, event, timestamp().timestamp())
        .await
        .expect("event enqueued")
}

#[tokio::test]
async fn duplicate_delivery_does_not_create_second_request() {
    let pool = database().await;
    insert_authority_snapshot(&pool).await;

    let first_id = enqueue(&pool, &envelope("delivery-1")).await;
    let second_id = enqueue(&pool, &envelope("delivery-1")).await;

    let report = dispatch_pending(&pool, &config())
        .await
        .expect("dispatch succeeds");

    assert_eq!(report.examined, 2);
    assert_eq!(report.dispatched, 1);
    assert_eq!(report.duplicate, 1);
    assert_eq!(report.rejected, 0);

    assert_eq!(
        decision_request_count(&pool).await.expect("request count"),
        1
    );

    assert_eq!(
        event_state(&pool, first_id)
            .await
            .expect("first state")
            .expect("first event")
            .0,
        "DISPATCHED"
    );

    assert_eq!(
        event_state(&pool, second_id)
            .await
            .expect("second state")
            .expect("second event")
            .0,
        "DUPLICATE"
    );

    let second_report = dispatch_pending(&pool, &config())
        .await
        .expect("second dispatch succeeds");

    assert_eq!(second_report.examined, 0);
    assert_eq!(second_report.dispatched, 0);

    assert_eq!(
        decision_request_count(&pool)
            .await
            .expect("request count remains one"),
        1
    );
}

#[tokio::test]
async fn unknown_event_type_is_rejected_without_panic() {
    let pool = database().await;

    let mut unknown = envelope("delivery-unknown");
    unknown.event_type = "unknown.event".into();

    let event_id = enqueue(&pool, &unknown).await;

    let report = dispatch_pending(&pool, &config())
        .await
        .expect("unknown event must not crash dispatcher");

    assert_eq!(report.examined, 1);
    assert_eq!(report.rejected, 1);
    assert_eq!(report.dispatched, 0);

    assert_eq!(
        event_state(&pool, event_id)
            .await
            .expect("event state")
            .expect("event exists")
            .0,
        "REJECTED"
    );

    assert_eq!(
        decision_request_count(&pool).await.expect("request count"),
        0
    );
}

#[tokio::test]
async fn missing_research_gate_rejects_explicit_and_auto_roles() {
    for role in [
        DispatchRole::Explicit(Role::CImplementationWorker),
        DispatchRole::ByWorkCategory,
    ] {
        let pool = database().await;
        insert_authority_snapshot(&pool).await;
        let mut event = envelope("delivery-without-research");
        event
            .payload
            .as_object_mut()
            .unwrap()
            .remove("research_gate");
        enqueue(&pool, &event).await;
        let mut dispatch_config = config();
        dispatch_config.role = role;
        let report = dispatch_pending(&pool, &dispatch_config)
            .await
            .expect("rejected dispatch remains observable");
        assert_eq!(report.rejected, 1);
        assert_eq!(report.dispatched, 0);
        assert_eq!(decision_request_count(&pool).await.unwrap(), 0);
    }
}

#[tokio::test]
async fn empty_outbox_exits_successfully() {
    let pool = database().await;

    let report = dispatch_pending(&pool, &config())
        .await
        .expect("empty outbox is successful");

    assert_eq!(report.examined, 0);
    assert_eq!(report.dispatched, 0);
    assert_eq!(report.duplicate, 0);
    assert_eq!(report.rejected, 0);
}

#[tokio::test]
async fn same_work_with_different_delivery_is_duplicate_work() {
    let pool = database().await;
    insert_authority_snapshot(&pool).await;

    let first_id = enqueue(&pool, &envelope("delivery-work-1")).await;
    let second_id = enqueue(&pool, &envelope("delivery-work-2")).await;

    let report = dispatch_pending(&pool, &config())
        .await
        .expect("dispatch succeeds");

    assert_eq!(report.examined, 2);
    assert_eq!(report.dispatched, 1);
    assert_eq!(report.duplicate, 1);
    assert_eq!(report.rejected, 0);

    assert_eq!(
        decision_request_count(&pool).await.expect("request count"),
        1
    );

    assert_eq!(
        event_state(&pool, first_id)
            .await
            .expect("first state")
            .expect("first event")
            .0,
        "DISPATCHED"
    );

    let second_state = event_state(&pool, second_id)
        .await
        .expect("second state")
        .expect("second event");

    assert_eq!(second_state.0, "DUPLICATE");
    assert_eq!(second_state.1.as_deref(), Some("DuplicateWork"));
}

#[tokio::test]
async fn missing_authority_snapshot_is_rejected_without_panic() {
    let pool = database().await;

    let event_id = enqueue(&pool, &envelope("delivery-no-snapshot")).await;

    let report = dispatch_pending(&pool, &config())
        .await
        .expect("missing snapshot must not crash dispatcher");

    assert_eq!(report.examined, 1);
    assert_eq!(report.rejected, 1);
    assert_eq!(report.dispatched, 0);

    let state = event_state(&pool, event_id)
        .await
        .expect("event state")
        .expect("event exists");

    assert_eq!(state.0, "REJECTED");
    assert!(state
        .1
        .as_deref()
        .unwrap_or_default()
        .contains("authority snapshot not found"));

    assert_eq!(
        decision_request_count(&pool).await.expect("request count"),
        0
    );
}

#[tokio::test]
async fn decision_request_contains_authoritative_snapshot_fields() {
    let pool = database().await;
    insert_authority_snapshot(&pool).await;

    enqueue(&pool, &envelope("delivery-packet")).await;

    let report = dispatch_pending(&pool, &config())
        .await
        .expect("dispatch succeeds");

    assert_eq!(report.dispatched, 1);

    let row = sqlx::query(
        "SELECT request_json
         FROM loop_decision_request
         WHERE delivery_key = ?",
    )
    .bind("github:123:delivery-packet")
    .fetch_one(&pool)
    .await
    .expect("persisted request");

    let request_json: String = row.try_get("request_json").expect("request JSON");

    let request: Value = serde_json::from_str(&request_json).expect("request parses");

    assert_eq!(request["role"], json!("c_implementation_worker"));
    assert_eq!(request["state_packet"]["state_version"], json!(7));
    assert_eq!(request["state_packet"]["fencing_token"], json!(5));
    assert_eq!(request["state_packet"]["base_sha"], json!("base-001"));
    assert_eq!(request["state_packet"]["head_sha"], json!("head-001"));
    assert_eq!(request["state_packet"]["owner_approved"], json!(true));
    assert_eq!(
        request["state_packet"]["target_revision"],
        json!("revision-001")
    );

    let created_at =
        DateTime::parse_from_rfc3339(request["created_at"].as_str().expect("created_at"))
            .expect("created_at timestamp")
            .with_timezone(&Utc);

    let deadline = DateTime::parse_from_rfc3339(request["deadline"].as_str().expect("deadline"))
        .expect("deadline timestamp")
        .with_timezone(&Utc);

    assert_eq!(created_at, timestamp());
    assert_eq!(deadline, created_at + Duration::seconds(900));
}

/// Critical Q1 regression test:
/// the real production writer serializes AuthoritySnapshot without
/// target_revision, yet the event can still produce a DecisionRequest.
#[tokio::test]
async fn production_snapshot_without_target_revision_dispatches_successfully() {
    let pool = database().await;
    insert_authority_snapshot(&pool).await;

    let row = sqlx::query(
        "SELECT snapshot_json
         FROM work_item_authority
         WHERE work_item_id = ?",
    )
    .bind("WI-001")
    .fetch_one(&pool)
    .await
    .expect("production snapshot exists");

    let snapshot_json: String = row.try_get("snapshot_json").expect("snapshot JSON");

    let snapshot_value: Value = serde_json::from_str(&snapshot_json).expect("snapshot JSON parses");

    assert!(
        snapshot_value.get("target_revision").is_none(),
        "production AuthoritySnapshot must not acquire an invented field"
    );

    let event_id = enqueue(&pool, &envelope("delivery-production-snapshot")).await;

    let report = dispatch_pending(&pool, &config())
        .await
        .expect("production snapshot must dispatch successfully");

    assert_eq!(report.examined, 1);
    assert_eq!(report.dispatched, 1);
    assert_eq!(report.rejected, 0);

    assert_eq!(
        event_state(&pool, event_id)
            .await
            .expect("event state")
            .expect("event exists")
            .0,
        "DISPATCHED"
    );

    assert_eq!(
        decision_request_count(&pool).await.expect("request count"),
        1
    );

    let row = sqlx::query(
        "SELECT request_json
         FROM loop_decision_request
         WHERE delivery_key = ?",
    )
    .bind("github:123:delivery-production-snapshot")
    .fetch_one(&pool)
    .await
    .expect("decision request exists");

    let request_json: String = row.try_get("request_json").expect("request JSON");

    let request: Value = serde_json::from_str(&request_json).expect("request parses");

    assert_eq!(
        request["state_packet"]["target_revision"],
        json!("revision-001")
    );
    assert_eq!(
        request["state_packet"]["prompt_digest"],
        json!(PROMPT_DIGEST)
    );
}
