use ai_memory_adapter::loop_driver::{
    build_decision_request, check_timeout, deterministic_digest, parse_event, parse_receipt,
    work_idempotency_key, AllowedAction, CommonPayload, DecisionReceipt, DriverError,
    EventEnvelope, LoopDriver, ProcessingState, Role, StatePacket,
};
use ai_memory_adapter::sandbox_broker::{
    evaluate_publish, plan_with_ports, record_approved_plan, AuthoritySnapshot, BrokerErrorCode,
    GitHubPort, MemoryGitHubPort, MemoryWorkItemPort, PublishAction, PublishDecision,
    PublishRequest, WorkItemPort,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::json;

fn timestamp() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-11-30T07:00:00Z")
        .expect("valid test timestamp")
        .with_timezone(&Utc)
}

fn common(delivery_id: &str) -> CommonPayload {
    CommonPayload {
        repository_id: 123,
        delivery_id: delivery_id.into(),
        work_item_id: "WI-001".into(),
        target_revision: "revision-001".into(),
        work_category: "implementation".into(),
        approved_prompt_digest: "fnv1a64-v1:0123456789abcdef".into(),
        occurred_at: timestamp(),
    }
}

fn event(delivery_id: &str) -> EventEnvelope {
    let mut payload =
        serde_json::to_value(common(delivery_id)).expect("common payload serializes to JSON");

    let object = payload
        .as_object_mut()
        .expect("serialized common payload is a JSON object");

    object.insert("job_id".into(), json!("job-001"));
    object.insert("terminal_status".into(), json!("completed"));

    EventEnvelope {
        contract_version: "0.1".into(),
        repository_id: 123,
        delivery_id: delivery_id.into(),
        event_type: "job.terminal".into(),
        entity_number: 1795,
        payload,
    }
}

fn packet() -> StatePacket {
    StatePacket {
        work_item_id: "WI-001".into(),
        state_version: 7,
        work_item_state: ProcessingState::Eligible,
        target_revision: "revision-001".into(),
        base_sha: "base-001".into(),
        head_sha: "head-001".into(),
        fencing_token: 5,
        prompt_digest: "fnv1a64-v1:0123456789abcdef".into(),
        allowed_paths: vec!["src".into(), "tests".into()],
        owner_approved: true,
    }
}

fn snapshot() -> AuthoritySnapshot {
    AuthoritySnapshot {
        storage_available: true,
        work_item_id: "WI-001".into(),
        current_worker_id: "worker-1".into(),
        current_fencing_token: 5,
        lease_expires_at: timestamp().timestamp() + 600,
        work_item_state: ProcessingState::Eligible,
        base_sha: "base-001".into(),
        head_sha: "head-001".into(),
        prompt_digest: "fnv1a64-v1:0123456789abcdef".into(),
        owner_approved: true,
        allowed_paths: vec!["src".into(), "tests".into()],
        allowed_actions: vec![PublishAction::Push, PublishAction::UpdatePullRequest],
        last_seen_time: timestamp().timestamp(),
    }
}

fn request() -> PublishRequest {
    PublishRequest {
        idempotency_key: "publish:WI-001:revision-001".into(),
        work_item_id: "WI-001".into(),
        worker_id: "worker-1".into(),
        fencing_token: 5,
        action: PublishAction::Push,
        base_sha: "base-001".into(),
        head_sha: "head-001".into(),
        work_item_state: ProcessingState::Eligible,
        prompt_digest: "fnv1a64-v1:0123456789abcdef".into(),
        owner_approved: true,
        changed_paths: vec!["src/lib.rs".into()],
    }
}

fn assert_rejected(
    request: &PublishRequest,
    snapshot: &AuthoritySnapshot,
    now: i64,
    expected: BrokerErrorCode,
) {
    assert_eq!(
        evaluate_publish(request, snapshot, now),
        PublishDecision::Rejected(expected)
    );
}

#[test]
fn event_schema_and_closed_event_registry_are_enforced() {
    let parsed = parse_event(&event("delivery-1")).expect("valid event");

    assert_eq!(parsed.event_type.as_str(), "job.terminal");
    assert_eq!(parsed.delivery_key, "github:123:delivery-1");

    let mut unknown = event("delivery-2");
    unknown.event_type = "unknown.event".into();

    assert_eq!(parse_event(&unknown), Err(DriverError::UnknownEvent));

    let mut wrong_version = event("delivery-3");
    wrong_version.contract_version = "9.0".into();

    assert_eq!(
        parse_event(&wrong_version),
        Err(DriverError::UnsupportedContract)
    );

    let mut mismatch = event("delivery-4");
    mismatch.payload["repository_id"] = json!(999);

    assert_eq!(parse_event(&mismatch), Err(DriverError::EnvelopeMismatch));

    let mut invalid_enum = event("delivery-5");
    invalid_enum.payload["terminal_status"] = json!("unknown");

    assert_eq!(parse_event(&invalid_enum), Err(DriverError::InvalidPayload));
}

#[test]
fn event_delivery_and_work_idempotency_are_distinct() {
    let first = parse_event(&event("delivery-1")).expect("first event");
    let same_delivery = parse_event(&event("delivery-1")).expect("replayed event");
    let mut second_envelope = event("delivery-2");
    second_envelope.payload["target_revision"] = json!("revision-002");
    let second = parse_event(&second_envelope).expect("new revision");

    assert_eq!(first.delivery_key, same_delivery.delivery_key);
    assert_ne!(first.delivery_key, second.delivery_key);
    assert_ne!(first.work_key, second.work_key);

    assert_eq!(
        work_idempotency_key(123, 1795, "revision-001", "implementation", "prompt-001"),
        "github:123:1795:revision-001:implementation:prompt-001"
    );

    let mut driver = LoopDriver::default();

    assert!(driver.accept(&first).is_ok());
    assert_eq!(
        driver.accept(&same_delivery),
        Err(DriverError::DuplicateDelivery)
    );

    assert_eq!(driver.delivery_count(), 1);
    assert_eq!(driver.work_count(), 1);

    let mut same_work_new_delivery = event("delivery-3");
    same_work_new_delivery.payload["delivery_id"] = json!("delivery-3");

    let same_work = parse_event(&same_work_new_delivery).expect("same work, new delivery");

    assert_eq!(driver.accept(&same_work), Err(DriverError::DuplicateWork));

    assert_eq!(driver.delivery_count(), 1);
}

#[test]
fn state_packet_digest_is_deterministic_and_size_limited() {
    let first = packet();
    let second = packet();

    assert_eq!(first.digest(), second.digest());

    let digest = first.digest().expect("packet digest");
    assert!(digest.starts_with("fnv1a64-v1:"));

    let mut oversized = packet();
    oversized.allowed_paths = vec!["x".repeat(33 * 1024)];

    assert!(oversized.validate_size().is_err());
    assert!(oversized.digest().is_err());

    assert_ne!(
        deterministic_digest(b"first"),
        deterministic_digest(b"second")
    );
}

#[test]
fn decision_request_enforces_deadline_and_receipt_binding() {
    let parsed = parse_event(&event("delivery-1")).expect("event");
    let created_at = timestamp();
    let deadline = created_at + Duration::seconds(30);

    let request = build_decision_request(
        Role::AOwnerArbiter,
        &parsed,
        packet(),
        vec![AllowedAction::Continue, AllowedAction::NoOp],
        created_at,
        deadline,
    )
    .expect("decision request");

    assert!(check_timeout(&request, created_at).is_ok());

    assert_eq!(
        check_timeout(&request, deadline),
        Err(DriverError::DecisionTimeout)
    );

    let receipt = DecisionReceipt {
        request_id: request.request_id.clone(),
        work_item_id: request.work_item_id.clone(),
        action: AllowedAction::Continue,
        basis: "verified current state".into(),
        base_sha: "base-001".into(),
        head_sha: "head-001".into(),
        work_item_state: ProcessingState::Eligible,
        state_version: 7,
        issued_at: created_at,
    };

    assert!(parse_receipt(&request, receipt.clone(), created_at).is_ok());

    let mut stale_receipt = receipt;
    stale_receipt.head_sha = "stale-head".into();

    assert_eq!(
        parse_receipt(&request, stale_receipt, created_at),
        Err(DriverError::ReceiptMismatch)
    );
}

#[test]
fn broker_approves_only_a_fully_fenced_request() {
    let request = request();
    let snapshot = snapshot();

    assert!(matches!(
        evaluate_publish(&request, &snapshot, timestamp().timestamp()),
        PublishDecision::Approved(_)
    ));
}

#[test]
fn broker_fail_closed_matrix_covers_all_rejection_conditions() {
    let now = timestamp().timestamp();

    // Storage unavailable.
    let mut state = snapshot();
    state.storage_available = false;
    assert_rejected(&request(), &state, now, BrokerErrorCode::StorageUnavailable);

    // Clock rollback.
    let mut state = snapshot();
    state.last_seen_time = now + 10;
    assert_rejected(&request(), &state, now, BrokerErrorCode::ClockRollback);

    // Duplicate key is checked by the port-aware facade.
    let mut github = MemoryGitHubPort::default();
    let plan = match evaluate_publish(&request(), &snapshot(), now) {
        PublishDecision::Approved(plan) => plan,
        PublishDecision::Rejected(code) => panic!("unexpected rejection: {code:?}"),
    };
    assert!(github.record_plan(plan).is_ok());

    let mut work_items = MemoryWorkItemPort::default();
    work_items.insert(snapshot());

    assert_eq!(
        plan_with_ports(&request(), &work_items, &github, now).expect("port lookup"),
        PublishDecision::Rejected(BrokerErrorCode::IdempotencyDuplicate)
    );

    // Work item mismatch.
    let mut req = request();
    req.work_item_id = "WI-OTHER".into();
    assert_rejected(&req, &snapshot(), now, BrokerErrorCode::WorkItemMismatch);

    // Missing lease.
    let mut state = snapshot();
    state.current_worker_id.clear();
    state.current_fencing_token = 0;
    assert_rejected(&request(), &state, now, BrokerErrorCode::LeaseMissing);

    // Superseded fencing token.
    let mut state = snapshot();
    state.current_fencing_token = 6;
    assert_rejected(&request(), &state, now, BrokerErrorCode::FencingSuperseded);

    // Superseded worker identity.
    let mut req = request();
    req.worker_id = "worker-old".into();
    assert_rejected(&req, &snapshot(), now, BrokerErrorCode::FencingSuperseded);

    // Expired lease.
    let mut state = snapshot();
    state.lease_expires_at = now;
    assert_rejected(&request(), &state, now, BrokerErrorCode::LeaseExpired);

    // Non-eligible request state.
    let mut req = request();
    req.work_item_state = ProcessingState::Running;
    assert_rejected(&req, &snapshot(), now, BrokerErrorCode::WorkItemNotEligible);

    // Non-eligible authoritative state.
    let mut state = snapshot();
    state.work_item_state = ProcessingState::Blocked;
    assert_rejected(
        &request(),
        &state,
        now,
        BrokerErrorCode::WorkItemNotEligible,
    );

    // Missing Owner approval.
    let mut req = request();
    req.owner_approved = false;
    assert_rejected(
        &req,
        &snapshot(),
        now,
        BrokerErrorCode::OwnerApprovalMissing,
    );

    // Prompt digest drift.
    let mut req = request();
    req.prompt_digest = "different-digest".into();
    assert_rejected(
        &req,
        &snapshot(),
        now,
        BrokerErrorCode::PromptDigestMismatch,
    );

    // Base SHA drift.
    let mut req = request();
    req.base_sha = "different-base".into();
    assert_rejected(&req, &snapshot(), now, BrokerErrorCode::BaseShaMismatch);

    // Head SHA drift.
    let mut req = request();
    req.head_sha = "different-head".into();
    assert_rejected(&req, &snapshot(), now, BrokerErrorCode::HeadShaMismatch);

    // File outside whitelist.
    let mut req = request();
    req.changed_paths = vec!["secrets/token.txt".into()];
    assert_rejected(&req, &snapshot(), now, BrokerErrorCode::PathNotAllowed);

    // Path traversal.
    let mut req = request();
    req.changed_paths = vec!["src/../../secrets.txt".into()];
    assert_rejected(&req, &snapshot(), now, BrokerErrorCode::PathInvalid);

    // Empty path list.
    let mut req = request();
    req.changed_paths.clear();
    assert_rejected(&req, &snapshot(), now, BrokerErrorCode::PathNotAllowed);

    // Action outside whitelist.
    let mut req = request();
    req.action = PublishAction::Merge;
    assert_rejected(&req, &snapshot(), now, BrokerErrorCode::ActionNotAllowed);

    // Missing idempotency key.
    let mut req = request();
    req.idempotency_key.clear();
    assert_rejected(&req, &snapshot(), now, BrokerErrorCode::PathInvalid);
}

#[test]
fn broker_ports_issue_monotonic_tokens_and_preserve_old_token_fencing() {
    let mut work_items = MemoryWorkItemPort::default();
    work_items.insert(snapshot());

    let first = work_items
        .issue_token("WI-001", "worker-1", timestamp().timestamp() + 600)
        .expect("first token");

    let second = work_items
        .issue_token("WI-001", "worker-2", timestamp().timestamp() + 900)
        .expect("second token");

    assert_eq!(first.value, 6);
    assert_eq!(second.value, 7);

    let current = work_items.snapshot("WI-001").expect("current snapshot");
    let mut old_request = request();
    old_request.fencing_token = first.value;

    assert_rejected(
        &old_request,
        &current,
        timestamp().timestamp(),
        BrokerErrorCode::FencingSuperseded,
    );
}

#[test]
fn approved_plan_recording_is_inert_and_idempotent() {
    let now = timestamp().timestamp();
    let decision = evaluate_publish(&request(), &snapshot(), now);
    let mut github = MemoryGitHubPort::default();

    assert_eq!(github.plan_count(), 0);
    assert!(record_approved_plan(&decision, &mut github).is_ok());
    assert_eq!(github.plan_count(), 1);

    let duplicate = record_approved_plan(&decision, &mut github);
    assert!(duplicate.is_err());
    assert_eq!(github.plan_count(), 1);

    let rejected = PublishDecision::Rejected(BrokerErrorCode::LeaseExpired);
    assert!(record_approved_plan(&rejected, &mut github).is_ok());
    assert_eq!(github.plan_count(), 1);
}
