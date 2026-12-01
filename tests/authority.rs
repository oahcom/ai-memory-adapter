use serde_json::{json, Value};

use ai_memory_adapter::authority::{
    derive_finding_lifecycle, finding_lifecycle_subject, parse_finding_lifecycle_event,
    AuthorityError, FindingLifecycleState, FINDING_LIFECYCLE_SCHEMA,
};
use ai_memory_adapter::storage::TypedMemoryEnvelope;

const FINDING_ID: &str = "finding-001";
const WORK_ITEM_ID: &str = "AID-2026-545";
const REPOSITORY: &str = "oahcom/ai-memory-adapter";

fn close_evidence() -> Value {
    json!({
        "closed_at": "2026-12-01T10:00:00Z",
        "closed_validation_head_sha": "0123456789abcdef0123456789abcdef01234567",
        "closure_anchor_id": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    })
}

fn reopen_evidence() -> Value {
    json!({
        "reopened_at": "2026-12-01T11:00:00Z",
        "reason": "A required regression was found"
    })
}

fn lifecycle_envelope(
    memory_id: &str,
    created_at: &str,
    ruling_id: &str,
    event: &str,
    supersedes_memory_id: Option<&str>,
    supersedes_ruling_id: Option<&str>,
    evidence: Value,
) -> TypedMemoryEnvelope {
    let decision = match event {
        "closed" => "finding.close",
        "reopened" => "finding.reopen",
        other => panic!("unsupported test event: {other}"),
    };

    let rationale = json!({
        "schema": FINDING_LIFECYCLE_SCHEMA,
        "finding_id": FINDING_ID,
        "event": event,
        "evidence": evidence,
        "supersedes_memory_id": supersedes_memory_id
    });

    TypedMemoryEnvelope {
        memory_id: memory_id.to_owned(),
        work_item_id: WORK_ITEM_ID.to_owned(),
        repository: REPOSITORY.to_owned(),
        kind: "ruling".to_owned(),
        schema_version: 1,
        content_hash: "test-content-hash".to_owned(),
        created_at: created_at.to_owned(),
        created_by: json!({
            "actor_id": "test-actor",
            "role": "reviewer"
        }),
        provenance: json!({
            "source": "authority-lifecycle-integration-test"
        }),
        verification_status: "unverified".to_owned(),
        payload: json!({
            "ruling_id": ruling_id,
            "subject": finding_lifecycle_subject(FINDING_ID),
            "decision": decision,
            "rationale": serde_json::to_string(&rationale).unwrap(),
            "supersedes": supersedes_ruling_id
        }),
    }
}

fn close_event(
    memory_id: &str,
    created_at: &str,
    ruling_id: &str,
    supersedes_memory_id: Option<&str>,
    supersedes_ruling_id: Option<&str>,
) -> TypedMemoryEnvelope {
    lifecycle_envelope(
        memory_id,
        created_at,
        ruling_id,
        "closed",
        supersedes_memory_id,
        supersedes_ruling_id,
        close_evidence(),
    )
}

fn reopen_event(
    memory_id: &str,
    created_at: &str,
    ruling_id: &str,
    supersedes_memory_id: Option<&str>,
    supersedes_ruling_id: Option<&str>,
) -> TypedMemoryEnvelope {
    lifecycle_envelope(
        memory_id,
        created_at,
        ruling_id,
        "reopened",
        supersedes_memory_id,
        supersedes_ruling_id,
        reopen_evidence(),
    )
}

fn invalid_lifecycle_error<T>(result: Result<T, AuthorityError>) {
    assert!(
        matches!(result, Err(AuthorityError::InvalidLifecycle(_))),
        "expected InvalidLifecycle"
    );
}

#[test]
fn lifecycle_subject_uses_the_canonical_finding_prefix_and_suffix() {
    assert_eq!(
        finding_lifecycle_subject(FINDING_ID),
        "open_finding:finding-001:lifecycle"
    );
}

#[test]
fn parser_extracts_a_valid_close_event_and_its_chain_reference() {
    let envelope = close_event(
        "memory-close-001",
        "2026-12-01T10:01:00Z",
        "ruling-close-001",
        None,
        None,
    );

    let event = parse_finding_lifecycle_event(&envelope, FINDING_ID).unwrap();

    assert_eq!(event.memory_id, "memory-close-001");
    assert_eq!(event.created_at, "2026-12-01T10:01:00Z");
    assert_eq!(event.ruling_id, "ruling-close-001");
    assert_eq!(event.finding_id, FINDING_ID);
    assert_eq!(event.state, FindingLifecycleState::Closed);
    assert_eq!(event.evidence, close_evidence());
    assert_eq!(event.supersedes_memory_id, None);
}

#[test]
fn parser_extracts_a_valid_reopen_event_and_its_predecessor() {
    let envelope = reopen_event(
        "memory-reopen-002",
        "2026-12-01T11:01:00Z",
        "ruling-reopen-002",
        Some("memory-close-001"),
        Some("ruling-close-001"),
    );

    let event = parse_finding_lifecycle_event(&envelope, FINDING_ID).unwrap();

    assert_eq!(event.state, FindingLifecycleState::Open);
    assert_eq!(
        event.supersedes_memory_id.as_deref(),
        Some("memory-close-001")
    );
    assert_eq!(event.evidence, reopen_evidence());
}

#[test]
fn parser_rejects_a_non_ruling_envelope() {
    let mut envelope = close_event(
        "memory-close-001",
        "2026-12-01T10:01:00Z",
        "ruling-close-001",
        None,
        None,
    );
    envelope.kind = "open_finding".to_owned();

    invalid_lifecycle_error(parse_finding_lifecycle_event(&envelope, FINDING_ID));
}

#[test]
fn parser_rejects_a_ruling_for_another_finding() {
    let mut envelope = close_event(
        "memory-close-001",
        "2026-12-01T10:01:00Z",
        "ruling-close-001",
        None,
        None,
    );
    envelope.payload["subject"] = json!("open_finding:another-finding:lifecycle");

    invalid_lifecycle_error(parse_finding_lifecycle_event(&envelope, FINDING_ID));
}

#[test]
fn parser_rejects_malformed_rationale_json() {
    let mut envelope = close_event(
        "memory-close-001",
        "2026-12-01T10:01:00Z",
        "ruling-close-001",
        None,
        None,
    );
    envelope.payload["rationale"] = json!("{not-json");

    invalid_lifecycle_error(parse_finding_lifecycle_event(&envelope, FINDING_ID));
}

#[test]
fn parser_rejects_rationale_with_missing_or_unknown_fields() {
    let mut envelope = close_event(
        "memory-close-001",
        "2026-12-01T10:01:00Z",
        "ruling-close-001",
        None,
        None,
    );

    let rationale = json!({
        "schema": FINDING_LIFECYCLE_SCHEMA,
        "finding_id": FINDING_ID,
        "event": "closed",
        "evidence": close_evidence(),
        "supersedes_memory_id": null,
        "unexpected": true
    });

    envelope.payload["rationale"] = json!(serde_json::to_string(&rationale).unwrap());

    invalid_lifecycle_error(parse_finding_lifecycle_event(&envelope, FINDING_ID));
}

#[test]
fn parser_rejects_a_decision_that_does_not_match_the_event() {
    let mut envelope = close_event(
        "memory-close-001",
        "2026-12-01T10:01:00Z",
        "ruling-close-001",
        None,
        None,
    );
    envelope.payload["decision"] = json!("finding.reopen");

    invalid_lifecycle_error(parse_finding_lifecycle_event(&envelope, FINDING_ID));
}

#[test]
fn close_evidence_requires_a_utc_rfc3339_timestamp() {
    let mut evidence = close_evidence();
    evidence["closed_at"] = json!("2026-12-01T10:00:00+08:00");

    let envelope = lifecycle_envelope(
        "memory-close-001",
        "2026-12-01T10:01:00Z",
        "ruling-close-001",
        "closed",
        None,
        None,
        evidence,
    );

    invalid_lifecycle_error(parse_finding_lifecycle_event(&envelope, FINDING_ID));
}

#[test]
fn close_evidence_requires_a_full_git_sha() {
    let mut evidence = close_evidence();
    evidence["closed_validation_head_sha"] = json!("0123456789abcdef");

    let envelope = lifecycle_envelope(
        "memory-close-001",
        "2026-12-01T10:01:00Z",
        "ruling-close-001",
        "closed",
        None,
        None,
        evidence,
    );

    invalid_lifecycle_error(parse_finding_lifecycle_event(&envelope, FINDING_ID));
}

#[test]
fn close_evidence_requires_a_lowercase_sha256_anchor_id() {
    let mut evidence = close_evidence();
    evidence["closure_anchor_id"] =
        json!("0123456789ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef");

    let envelope = lifecycle_envelope(
        "memory-close-001",
        "2026-12-01T10:01:00Z",
        "ruling-close-001",
        "closed",
        None,
        None,
        evidence,
    );

    invalid_lifecycle_error(parse_finding_lifecycle_event(&envelope, FINDING_ID));
}

#[test]
fn reopen_evidence_requires_a_non_empty_reason() {
    let mut evidence = reopen_evidence();
    evidence["reason"] = json!("   ");

    let envelope = lifecycle_envelope(
        "memory-reopen-001",
        "2026-12-01T11:01:00Z",
        "ruling-reopen-001",
        "reopened",
        None,
        None,
        evidence,
    );

    invalid_lifecycle_error(parse_finding_lifecycle_event(&envelope, FINDING_ID));
}

#[test]
fn derivation_starts_open_when_no_lifecycle_events_exist() {
    let derived = derive_finding_lifecycle(FINDING_ID, &[]).unwrap();

    assert_eq!(derived.finding_id, FINDING_ID);
    assert_eq!(derived.state, FindingLifecycleState::Open);
    assert_eq!(derived.latest_memory_id, None);
    assert_eq!(derived.event_count, 0);
}

#[test]
fn derivation_orders_events_by_created_at_then_memory_id() {
    let first = close_event("memory-a", "2026-12-01T10:00:00Z", "ruling-a", None, None);
    let second = reopen_event(
        "memory-b",
        "2026-12-01T10:00:00Z",
        "ruling-b",
        Some("memory-a"),
        Some("ruling-a"),
    );

    // Deliberately reverse the input order. Equal timestamps require the
    // memory_id tie-breaker to restore the valid append-only event order.
    let derived = derive_finding_lifecycle(FINDING_ID, &[second, first]).unwrap();

    assert_eq!(derived.state, FindingLifecycleState::Open);
    assert_eq!(derived.latest_memory_id.as_deref(), Some("memory-b"));
    assert_eq!(derived.event_count, 2);
}

#[test]
fn derivation_accepts_the_open_closed_reopened_state_machine() {
    let close = close_event(
        "memory-close",
        "2026-12-01T10:00:00Z",
        "ruling-close",
        None,
        None,
    );
    let reopen = reopen_event(
        "memory-reopen",
        "2026-12-01T11:00:00Z",
        "ruling-reopen",
        Some("memory-close"),
        Some("ruling-close"),
    );

    let derived = derive_finding_lifecycle(FINDING_ID, &[close, reopen]).unwrap();

    assert_eq!(derived.state, FindingLifecycleState::Open);
    assert_eq!(derived.latest_memory_id.as_deref(), Some("memory-reopen"));
    assert_eq!(derived.event_count, 2);
}

#[test]
fn derivation_rejects_reopening_an_initially_open_finding() {
    let reopen = reopen_event(
        "memory-reopen",
        "2026-12-01T10:00:00Z",
        "ruling-reopen",
        None,
        None,
    );

    invalid_lifecycle_error(derive_finding_lifecycle(FINDING_ID, &[reopen]));
}

#[test]
fn derivation_rejects_closing_an_already_closed_finding() {
    let first = close_event(
        "memory-close-a",
        "2026-12-01T10:00:00Z",
        "ruling-close-a",
        None,
        None,
    );
    let second = close_event(
        "memory-close-b",
        "2026-12-01T11:00:00Z",
        "ruling-close-b",
        Some("memory-close-a"),
        Some("ruling-close-a"),
    );

    invalid_lifecycle_error(derive_finding_lifecycle(FINDING_ID, &[first, second]));
}

#[test]
fn derivation_rejects_a_broken_memory_id_predecessor_chain() {
    let first = close_event(
        "memory-close",
        "2026-12-01T10:00:00Z",
        "ruling-close",
        None,
        None,
    );
    let second = reopen_event(
        "memory-reopen",
        "2026-12-01T11:00:00Z",
        "ruling-reopen",
        Some("wrong-memory-id"),
        Some("ruling-close"),
    );

    invalid_lifecycle_error(derive_finding_lifecycle(FINDING_ID, &[first, second]));
}

#[test]
fn derivation_rejects_a_broken_ruling_id_supersedes_chain() {
    let first = close_event(
        "memory-close",
        "2026-12-01T10:00:00Z",
        "ruling-close",
        None,
        None,
    );
    let second = reopen_event(
        "memory-reopen",
        "2026-12-01T11:00:00Z",
        "ruling-reopen",
        Some("memory-close"),
        Some("wrong-ruling-id"),
    );

    invalid_lifecycle_error(derive_finding_lifecycle(FINDING_ID, &[first, second]));
}

#[test]
fn derivation_surfaces_a_malformed_candidate_instead_of_skipping_it() {
    let valid = close_event(
        "memory-close",
        "2026-12-01T10:00:00Z",
        "ruling-close",
        None,
        None,
    );
    let mut malformed = reopen_event(
        "memory-reopen",
        "2026-12-01T11:00:00Z",
        "ruling-reopen",
        Some("memory-close"),
        Some("ruling-close"),
    );
    malformed.payload["rationale"] = json!("not-json");

    invalid_lifecycle_error(derive_finding_lifecycle(FINDING_ID, &[valid, malformed]));
}

#[test]
fn derivation_ignores_rulings_for_other_subjects() {
    let relevant = close_event(
        "memory-close",
        "2026-12-01T10:00:00Z",
        "ruling-close",
        None,
        None,
    );
    let mut unrelated = close_event(
        "memory-other",
        "2026-12-01T11:00:00Z",
        "ruling-other",
        None,
        None,
    );
    unrelated.payload["subject"] = json!("open_finding:another-finding:lifecycle");

    let derived = derive_finding_lifecycle(FINDING_ID, &[relevant, unrelated]).unwrap();

    assert_eq!(derived.state, FindingLifecycleState::Closed);
    assert_eq!(derived.latest_memory_id.as_deref(), Some("memory-close"));
    assert_eq!(derived.event_count, 1);
}
