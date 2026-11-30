use ai_memory_adapter::adapter::{
    error_fingerprint_v1, next_failure_streak, normalize_error_v1, AttemptOutcome, CiState,
    ExactAnchor, FailureGroup, Invariant, InvariantSeverity, InvariantStatus, RecordContent,
    RecordType, Role, Ruling, TypedRecord, TypedRecordInput, Visibility,
};
use chrono::{TimeZone, Utc};
use serde_json::json;

fn anchor() -> ExactAnchor {
    ExactAnchor {
        repo: "oahcom/ai-memory-adapter".into(),
        pr: Some(23),
        base_sha: "a".repeat(40),
        head_sha: "b".repeat(40),
        ci_state: CiState::Success,
    }
}

fn invariant() -> TypedRecord {
    TypedRecord::new(TypedRecordInput {
        work_item_id: "wi_00000000-0000-4000-8000-000000000001".into(),
        idempotency_key: "inv-1".into(),
        content: RecordContent::Invariant(Invariant {
            invariant_id: "INV-1".into(),
            statement: "Never change the legacy memories schema".into(),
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

#[test]
fn invariant_and_ruling_are_distinct_types() {
    let record = invariant();
    assert_eq!(record.record_type, RecordType::Invariant);
    assert!(matches!(record.content, RecordContent::Invariant(_)));

    let ruling = RecordContent::Ruling(Ruling {
        ruling_id: "R-1".into(),
        decision: "retain".into(),
        rationale: "compatibility".into(),
        decision_scope: json!({"work_item":"wi-1"}),
        ruling_role: Role::Owner,
        ruled_at: Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
        evidence_refs: vec!["commit:aaaaaaaa".into()],
        exact_anchor: anchor(),
        supersedes: None,
    });
    assert_eq!(ruling.record_type(), RecordType::Ruling);
}

#[test]
fn active_blocking_invariant_fails_closed() {
    let record = invariant();
    assert!(record.validate().is_ok());
    assert!(record.is_non_discardable());

    let mut advisory = record.clone();
    if let RecordContent::Invariant(ref mut value) = advisory.content {
        value.severity = InvariantSeverity::Advisory;
    }
    assert!(!advisory.is_non_discardable());
}

#[test]
fn ruling_requires_role_timestamp_scope_and_evidence() {
    let mut record = invariant();
    record.content = RecordContent::Ruling(Ruling {
        ruling_id: "R-1".into(),
        decision: "retain".into(),
        rationale: "reason".into(),
        decision_scope: json!({"work_item":"wi-1"}),
        ruling_role: Role::IndependentReviewer,
        ruled_at: Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
        evidence_refs: vec!["commit:aaaaaaaa".into()],
        exact_anchor: anchor(),
        supersedes: None,
    });
    record.record_type = RecordType::Ruling;
    assert!(record.validate().is_ok());

    if let RecordContent::Ruling(ref mut ruling) = record.content {
        ruling.evidence_refs.clear();
    }
    assert!(record.validate().is_err());
}

#[test]
fn exact_anchor_requires_full_commit_shas() {
    let mut value = anchor();
    assert!(value.validate().is_ok());
    value.head_sha = "abc123".into();
    assert!(value.validate().is_err());
}

#[test]
fn error_fingerprint_normalizes_timestamp_and_runner_noise() {
    let first = "2026-11-30T10:00:00Z runner-123 pid=77\nerror[E0308]: mismatch";
    let second = "2026-11-30T11:30:00Z runner-999 pid=88\nerror[E0308]: mismatch";
    assert_eq!(error_fingerprint_v1(first), error_fingerprint_v1(second));
}

#[test]
fn different_error_causes_have_different_fingerprints() {
    assert_ne!(
        error_fingerprint_v1("error[E0308]: type mismatch"),
        error_fingerprint_v1("error[E0425]: unresolved name")
    );
}

#[test]
fn failure_streak_thresholds_and_success_reset() {
    let group = FailureGroup {
        work_item_id: "wi-1".into(),
        repository: "oahcom/ai-memory-adapter".into(),
        action_class: "cargo-test".into(),
        error_fingerprint: "v1:abc".into(),
    };
    let one = next_failure_streak(None, 0, &group, AttemptOutcome::Failed);
    assert_eq!(one.count, 1);
    let two = next_failure_streak(Some(&group), one.count, &group, AttemptOutcome::Failed);
    assert!(two.review_required);
    let three = next_failure_streak(Some(&group), two.count, &group, AttemptOutcome::TimedOut);
    assert!(three.breaker_recommended);
    let five = next_failure_streak(Some(&group), 4, &group, AttemptOutcome::Failed);
    assert!(five.stop_auto_retries);
    let reset = next_failure_streak(Some(&group), five.count, &group, AttemptOutcome::Succeeded);
    assert_eq!(reset.count, 0);
}

#[test]
fn normalization_preserves_error_codes_and_collapses_blank_lines() {
    let normalized = normalize_error_v1(
        "\u{1b}[31merror[E0308]\u{1b}[0m\r\n\r\n\r\nat /workspace/src/lib.rs:12:4\r\n",
    );
    assert!(normalized.contains("error[E0308]"));
    assert!(normalized.contains("$WORKSPACE/src/lib.rs:<LINE>"));
    assert!(!normalized.contains("\n\n\n"));
}
