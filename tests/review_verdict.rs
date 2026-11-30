use ai_memory_adapter::loop_driver::AllowedAction;
use ai_memory_adapter::review_context::{
    compile_context, CompileOptions, EvidenceDocument, EvidenceSource, IsolationAttestation,
    ReviewContextInput, ReviewIdentity, REVIEWER_POLICY_VERSION,
};
use ai_memory_adapter::review_verdict::{
    EvidenceRef, FindingSeverity, HopVerdict, ReviewFinding, ReviewVerdict, ReviewVerdictError,
    VerdictStatus, REVIEW_VERDICT_SCHEMA_VERSION,
};

const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn context() -> ai_memory_adapter::review_context::ReviewerContext {
    compile_context(
        ReviewContextInput {
            identity: ReviewIdentity {
                reviewer_account_id: "reviewer".into(),
                implementer_account_id: "implementer".into(),
                reviewer_session_id: "review-session".into(),
                implementer_session_id: "implement-session".into(),
                independent_account_binding: true,
                independent_session_created: true,
            },
            repository_id: "oahcom/ai-memory-adapter".into(),
            handoff_target_repository_id: None,
            cross_repository_handoff_verified: false,
            base_sha: BASE.into(),
            head_sha: HEAD.into(),
            frozen_spec: EvidenceDocument {
                content: "Frozen spec".into(),
                source: EvidenceSource::FrozenSpecification,
                source_ref: "spec-v1".into(),
                base_sha: None,
                head_sha: None,
            },
            diff: EvidenceDocument {
                content: "Diff".into(),
                source: EvidenceSource::GitDiff,
                source_ref: "diff-v1".into(),
                base_sha: Some(BASE.into()),
                head_sha: Some(HEAD.into()),
            },
            checks: Vec::new(),
            records: Vec::new(),
            anchors: Vec::new(),
            isolation: IsolationAttestation {
                policy_version: Some(REVIEWER_POLICY_VERSION.into()),
                isolation_proof_present: true,
                precompiled: false,
                precompiled_mixed_context: false,
                source_provenance_complete: true,
                filter_completed: true,
                result_complete: true,
            },
        },
        CompileOptions::default(),
    )
    .unwrap()
}

fn verdict(kind: HopVerdict) -> ReviewVerdict {
    let context = context();

    ReviewVerdict {
        schema_version: REVIEW_VERDICT_SCHEMA_VERSION,
        status: VerdictStatus::Complete,
        verdict: Some(kind),
        reviewed_base_sha: BASE.into(),
        reviewed_head_sha: HEAD.into(),
        context_hash: context.context_hash.clone(),
        reviewer_account_id: "reviewer".into(),
        reviewer_session_id: "review-session".into(),
        evidence_refs: vec![EvidenceRef {
            evidence_id: "diff-1".into(),
            source_ref: "git/diff".into(),
            head_sha: HEAD.into(),
            context_hash: context.context_hash,
        }],
        findings: Vec::new(),
        reason: None,
    }
}

#[test]
fn missing_evidence_yields_incomplete() {
    let mut value = verdict(HopVerdict::Approve);
    value.status = VerdictStatus::Incomplete;
    value.verdict = None;
    value.reason = Some("Required CI evidence is missing".into());
    value.evidence_refs.clear();

    value.validate().unwrap();

    assert_eq!(value.allowed_action(), AllowedAction::RequestEvidence);
    assert!(!value.merge_gate_eligible(&context(), BASE, HEAD));
}

#[test]
fn approve_verdict_allows_progression_but_not_publish() {
    let value = verdict(HopVerdict::Approve);
    let context = context();

    value.validate_for_context(&context, BASE, HEAD).unwrap();

    assert_eq!(value.allowed_action(), AllowedAction::Continue);
    assert!(value.merge_gate_eligible(&context, BASE, HEAD));
}

#[test]
fn request_changes_verdict_enters_retry_path() {
    let value = verdict(HopVerdict::RequestChanges);

    assert_eq!(value.allowed_action(), AllowedAction::Retry);
    assert!(!value.merge_gate_eligible(&context(), BASE, HEAD));
}

#[test]
fn reject_verdict_blocks_progression() {
    let value = verdict(HopVerdict::Reject);

    assert_eq!(value.allowed_action(), AllowedAction::Block);
    assert!(!value.merge_gate_eligible(&context(), BASE, HEAD));
}

#[test]
fn not_independent_verdict_fails_closed() {
    let mut value = verdict(HopVerdict::Approve);
    value.status = VerdictStatus::NotIndependent;
    value.verdict = None;
    value.reason = Some("Shared reviewer session".into());

    value.validate().unwrap();

    assert_eq!(value.allowed_action(), AllowedAction::Block);
    assert!(!value.is_valid_for_head(HEAD));
}

#[test]
fn verdict_is_invalidated_by_head_sha_drift() {
    let value = verdict(HopVerdict::Approve);

    assert!(value.is_valid_for_head(HEAD));

    let changed_head = "cccccccccccccccccccccccccccccccccccccccc";

    assert!(!value.is_valid_for_head(changed_head));
    assert!(
        ai_memory_adapter::review_verdict::verdict_is_invalidated_by_head_sha_drift(
            &value,
            changed_head
        )
    );
}

#[test]
fn verdict_rejects_base_sha_drift() {
    let value = verdict(HopVerdict::Approve);
    let context = context();

    let changed_base = "cccccccccccccccccccccccccccccccccccccccc";

    assert_eq!(
        value.validate_for_context(&context, changed_base, HEAD),
        Err(ReviewVerdictError::BaseShaMismatch)
    );
}

#[test]
fn verdict_rejects_context_hash_mismatch() {
    let mut value = verdict(HopVerdict::Approve);
    let mismatched_context_hash = "different-context".to_string();

    value.context_hash = mismatched_context_hash.clone();
    for evidence_ref in &mut value.evidence_refs {
        evidence_ref.context_hash = mismatched_context_hash.clone();
    }

    assert_eq!(
        value.validate_for_context(&context(), BASE, HEAD),
        Err(ReviewVerdictError::ContextHashMismatch)
    );

    let valid_verdict = verdict(HopVerdict::Approve);
    let mut tampered_context = context();
    tampered_context.repository_id.push_str("-tampered");

    assert_eq!(
        valid_verdict.validate_for_context(&tampered_context, BASE, HEAD),
        Err(ReviewVerdictError::ContextHashMismatch)
    );
}

#[test]
fn verdict_serialization_round_trip() {
    let value = verdict(HopVerdict::Approve);

    let encoded = value.to_json().unwrap();
    let decoded = ReviewVerdict::from_json(&encoded).unwrap();

    assert_eq!(decoded, value);
}

#[test]
fn verdict_rejects_illegal_enum_values() {
    let input = r#"{
        "schema_version": 1,
        "status": "UNRECOGNIZED",
        "verdict": null,
        "reviewed_base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "reviewed_head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "context_hash": "abc",
        "reviewer_account_id": "reviewer",
        "reviewer_session_id": "session",
        "evidence_refs": [],
        "findings": [],
        "reason": "invalid"
    }"#;

    assert_eq!(
        ReviewVerdict::from_json(input),
        Err(ReviewVerdictError::SerializationFailed)
    );
}

#[test]
fn verdict_rejects_findings_with_unknown_evidence() {
    let mut value = verdict(HopVerdict::RequestChanges);

    value.findings.push(ReviewFinding {
        finding_id: "finding-1".into(),
        severity: FindingSeverity::High,
        title: "Missing validation".into(),
        description: "Validation is absent".into(),
        evidence_refs: vec!["unknown-evidence".into()],
    });

    assert_eq!(
        value.validate(),
        Err(ReviewVerdictError::UnknownFindingEvidence)
    );
}

#[test]
fn verdict_rejects_evidence_bound_to_another_head() {
    let mut value = verdict(HopVerdict::Approve);
    value.evidence_refs[0].head_sha = BASE.into();

    assert_eq!(
        value.validate(),
        Err(ReviewVerdictError::InvalidEvidenceReference)
    );
}

#[test]
fn verdict_rejects_complete_status_without_hop_value() {
    let mut value = verdict(HopVerdict::Approve);
    value.verdict = None;

    assert_eq!(value.validate(), Err(ReviewVerdictError::MissingHopVerdict));
}

#[test]
fn verdict_rejects_non_complete_status_with_hop_value() {
    let mut value = verdict(HopVerdict::Approve);
    value.status = VerdictStatus::Incomplete;

    assert_eq!(
        value.validate(),
        Err(ReviewVerdictError::UnexpectedHopVerdict)
    );
}

#[test]
fn verdict_rejects_context_identity_mismatch() {
    let mut value = verdict(HopVerdict::Approve);
    value.reviewer_session_id = "implementer-session".into();

    assert_eq!(
        value.validate_for_context(&context(), BASE, HEAD),
        Err(ReviewVerdictError::ReviewerIdentityMismatch)
    );
}
