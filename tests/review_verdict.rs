#[path = "common/research.rs"]
mod research;
#[path = "common/reviewer_auth.rs"]
mod reviewer_auth;
use ai_memory_adapter::loop_closure::MergeReceipt;
use ai_memory_adapter::loop_driver::AllowedAction;
use ai_memory_adapter::review_context::{
    compile_context_authenticated, CheckKind, CompileOptions, DeterministicCheck, EvidenceDocument,
    EvidenceSource, IsolationAttestation, ReviewContextInput, ReviewIdentity,
    ReviewerSessionAttestation, REVIEWER_POLICY_VERSION,
};
use ai_memory_adapter::review_verdict::{
    post_merge_convergence_eligible, verdict_is_invalidated_by_head_sha_drift, AntiPatternAnswer,
    EvidenceRef, FindingSeverity, HopVerdict, PostMergeEvidence, PostMergeEvidenceError,
    ReviewFinding, ReviewVerdict, ReviewVerdictError, VerdictStatus, REVIEW_VERDICT_SCHEMA_VERSION,
};

const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const MERGE_HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";
const TREE: &str = "dddddddddddddddddddddddddddddddddddddddd";

const MACHINE_QUESTIONS: &[&str] = &[
    "AP1-Q1", "AP1-Q3", "AP1-Q4", "AP1-Q5", "AP2-Q1", "AP2-Q2", "AP3-Q1", "AP3-Q2", "AP4-Q1",
    "AP5-Q1", "AP5-Q2", "AP5-Q3", "AP5-Q4", "AP5-Q5",
];

const HUMAN_QUESTIONS: &[&str] = &[
    "AP1-Q2", "AP1-Q6", "AP2-Q3", "AP2-Q4", "AP2-Q5", "AP3-Q3", "AP3-Q4", "AP3-Q5", "AP4-Q2",
    "AP4-Q3", "AP4-Q4", "AP5-Q6",
];

fn machine_check(question_id: &str) -> DeterministicCheck {
    DeterministicCheck {
        check_id: format!("ap-checker-v5/{question_id}"),
        kind: CheckKind::Other,
        command: "python tools/anti_pattern_check.py --root .".into(),
        result: format!("{question_id}: checked"),
        source_ref: format!("anti-pattern-check/{question_id}"),
        head_sha: HEAD.into(),
        trusted_executor: true,
        completed: true,
    }
}

fn report_check(truncated: bool) -> DeterministicCheck {
    let truncated_json = if truncated { "true" } else { "false" };
    let result = format!(
        r#"{{"schema":"anti-pattern-checker-v5","root":".","total_findings":5,"truncated":{truncated_json},"summary":{{}},"findings":[
            {{"id":"AP-UNREACHABLE/dead-const","file":"src/convergence.rs","line":7,"severity":"MAJOR","confidence":"high","message":"baseline dead const"}},
            {{"id":"AP-UNREACHABLE/dead-enum-variant","file":"src/review_context.rs","line":17,"severity":"MAJOR","confidence":"high","message":"baseline dead enum variant"}},
            {{"id":"AP-UNREACHABLE/dead-migration-path","file":"scripts/workitem_scheduler.py","line":27,"severity":"MAJOR","confidence":"high","message":"baseline dead migration path"}},
            {{"id":"AP-MUST-NOT/must-not-constraint","file":"src/storage/sqlite.rs","line":37,"severity":"MAJOR","confidence":"high","message":"baseline must-not constraint one"}},
            {{"id":"AP-MUST-NOT/must-not-constraint","file":"src/storage/sqlite.rs","line":47,"severity":"MAJOR","confidence":"high","message":"baseline must-not constraint two"}}
        ]}}"#
    );

    DeterministicCheck {
        check_id: "ap-checker-v5/report".into(),
        kind: CheckKind::Other,
        command: "python tools/anti_pattern_check.py --root . --json".into(),
        result,
        source_ref: "anti-pattern-check/report".into(),
        head_sha: HEAD.into(),
        trusted_executor: true,
        completed: true,
    }
}

fn context_checks() -> Vec<DeterministicCheck> {
    let mut checks: Vec<DeterministicCheck> = MACHINE_QUESTIONS
        .iter()
        .map(|question_id| machine_check(question_id))
        .collect();

    checks.push(report_check(false));
    checks
}

fn anti_pattern_answers() -> Vec<AntiPatternAnswer> {
    let mut answers = Vec::new();

    for question_id in MACHINE_QUESTIONS {
        let check = machine_check(question_id);
        answers.push(AntiPatternAnswer {
            question_id: (*question_id).into(),
            answer: "PASS".into(),
            evidence_ref: Some(check.source_ref.clone()),
            reason: None,
            deterministic_check: Some(check),
        });
    }

    for question_id in HUMAN_QUESTIONS {
        answers.push(AntiPatternAnswer {
            question_id: (*question_id).into(),
            answer: "PASS".into(),
            evidence_ref: None,
            reason: Some(format!(
                "Reviewed the relevant source and documented the reasoning for {question_id}"
            )),
            deterministic_check: None,
        });
    }

    answers
}

fn attach_skip_research_artifact(context: &mut ai_memory_adapter::review_context::ReviewerContext) {
    let scope = &context.research_scope;
    let digest = ai_memory_adapter::loop_driver::research_scope_digest_from_parts(
        &scope.work_item_id,
        &scope.target_revision,
        &scope.approved_prompt_digest,
        &scope.allowed_paths,
        &scope.changed_paths,
    );
    context.checks.push(research::skip_research_check(
        &scope.work_item_id,
        &context.repository_id,
        BASE,
        &digest,
        HEAD,
    ));
    context.context_hash =
        ai_memory_adapter::review_context::recompute_context_hash(context).unwrap();
}

fn context_with_checks(
    checks: Vec<DeterministicCheck>,
) -> ai_memory_adapter::review_context::ReviewerContext {
    let mut attestation = ReviewerSessionAttestation {
        reviewer_session_id: "review-session".into(),
        implementer_session_id: "implement-session".into(),
        reviewer_account_id: "reviewer".into(),
        implementer_account_id: "implementer".into(),
        new_session_requested: true,
        session_created_by_new: true,
        conversation_id: "review-conversation".into(),
        implementer_conversation_id: "implement-conversation".into(),
        reviewed_head_sha: HEAD.into(),
        context_hash: "review-context-binding".into(),
        attestation_hash: String::new(),
    };
    attestation.attestation_hash =
        ai_memory_adapter::review_context::recompute_session_attestation_hash(&attestation)
            .unwrap();

    let input = ReviewContextInput {
        identity: ReviewIdentity {
            reviewer_account_id: "reviewer".into(),
            implementer_account_id: "implementer".into(),
            reviewer_session_id: "review-session".into(),
            implementer_session_id: "implement-session".into(),
            independent_account_binding: true,
            independent_session_created: true,
        },
        repository_id: "oahcom/ai-memory-adapter".into(),
        work_item_id: "wi-review-fixture".into(),
        candidate_id: "candidate-review-fixture".into(),
        tree_sha: "c".repeat(40),
        handoff_target_repository_id: None,
        cross_repository_handoff_verified: false,
        base_sha: BASE.into(),
        head_sha: HEAD.into(),
        target_revision: "main".into(),
        approved_prompt_digest: "review-context-prompt".into(),
        allowed_paths: vec!["src".into()],
        changed_paths: vec!["src/lib.rs".into()],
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
        repo_context: Some(EvidenceDocument {
            content: "Read-only repository context".into(),
            source: EvidenceSource::RepoContext,
            source_ref: "git-show/HEAD/04-repo-context.md".into(),
            base_sha: None,
            head_sha: Some(HEAD.into()),
        }),
        session_attestation: Some(attestation),
        checks,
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
    };
    let fixture = reviewer_auth::fixture(&input);
    compile_context_authenticated(
        input,
        CompileOptions::default(),
        &fixture.root,
        fixture.isolation,
        fixture.authorization,
        &fixture.binding,
    )
    .unwrap()
}

fn context() -> ai_memory_adapter::review_context::ReviewerContext {
    context_with_checks(context_checks())
}

fn rebind_verdict_to_context(
    value: &mut ReviewVerdict,
    context: &ai_memory_adapter::review_context::ReviewerContext,
) {
    value.context_hash = context.context_hash.clone();
    for evidence_ref in &mut value.evidence_refs {
        evidence_ref.context_hash = context.context_hash.clone();
    }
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
        anti_pattern_answers: anti_pattern_answers(),
        reason: None,
    }
}

fn post_merge_evidence(verdict: &ReviewVerdict) -> PostMergeEvidence {
    PostMergeEvidence {
        merge_receipt: MergeReceipt {
            merge_commit_sha: Some(MERGE_HEAD.into()),
            merge_commit_exists: true,
            merge_commit_tree_sha: Some(TREE.into()),
            expected_head_tree_sha: TREE.into(),
            merged_at_utc_unix_seconds: Some(1_800_000_000),
            previous_merged_at_utc_unix_seconds: Some(1_799_999_000),
            base_ref: "main".into(),
            expected_target_branch: "main".into(),
            observed_head_sha: verdict.reviewed_head_sha.clone(),
            target_branch_contains_merge: true,
            ci_completed: true,
            ci_success: true,
        },
        merge_commit_sha: Some(MERGE_HEAD.into()),
        merge_commit_check_runs: vec![DeterministicCheck {
            check_id: "merge-commit-ci-001".into(),
            kind: CheckKind::Ci,
            command: "cargo test".into(),
            result: "success".into(),
            source_ref: "github/actions/merge-commit-run".into(),
            head_sha: MERGE_HEAD.into(),
            trusted_executor: true,
            completed: true,
        }],
        rebase_integrity_new_head: Some(MERGE_HEAD.into()),
        reviewed_head_sha: verdict.reviewed_head_sha.clone(),
        context_hash: verdict.context_hash.clone(),
        observed_target_head_sha: MERGE_HEAD.into(),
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
fn complete_verdict_without_research_artifact_remains_valid() {
    let mut context = context();
    context
        .checks
        .retain(|check| check.kind != CheckKind::ResearchArtifact);
    context.context_hash =
        ai_memory_adapter::review_context::recompute_context_hash(&context).unwrap();
    let mut value = verdict(HopVerdict::Approve);
    rebind_verdict_to_context(&mut value, &context);
    value.validate_for_context(&context, BASE, HEAD).unwrap();
}

#[test]
fn complete_verdict_rejects_research_claim_promoted_to_trusted_executor() {
    let mut context = context();
    attach_skip_research_artifact(&mut context);
    context
        .checks
        .iter_mut()
        .find(|check| check.kind == CheckKind::ResearchArtifact)
        .unwrap()
        .trusted_executor = true;
    context.context_hash =
        ai_memory_adapter::review_context::recompute_context_hash(&context).unwrap();
    let mut value = verdict(HopVerdict::Approve);
    rebind_verdict_to_context(&mut value, &context);
    assert_eq!(
        value.validate_for_context(&context, BASE, HEAD),
        Err(ai_memory_adapter::review_verdict::ReviewVerdictError::ResearchEvidenceInvalid)
    );
}

#[test]
fn verdict_rejects_research_artifact_with_stale_independent_scope() {
    let mut context = context();
    attach_skip_research_artifact(&mut context);
    let check = context
        .checks
        .iter_mut()
        .find(|check| check.kind == CheckKind::ResearchArtifact)
        .unwrap();
    let mut gate: serde_json::Value = serde_json::from_str(&check.result).unwrap();
    gate["brief"]["scope_digest"] = serde_json::Value::String("sha256-rg1:stale-scope".into());
    check.result = serde_json::to_string(&gate).unwrap();
    context.context_hash =
        ai_memory_adapter::review_context::recompute_context_hash(&context).unwrap();
    let mut value = verdict(HopVerdict::Approve);
    rebind_verdict_to_context(&mut value, &context);
    assert_eq!(
        value.validate_for_context(&context, BASE, HEAD),
        Err(ReviewVerdictError::ResearchEvidenceInvalid)
    );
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
fn verdict_rejects_base_sha_drift() {
    let value = verdict(HopVerdict::Approve);
    let context = context();

    let changed_base = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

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
        "schema_version": 3,
        "status": "UNRECOGNIZED",
        "verdict": null,
        "reviewed_base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "reviewed_head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "context_hash": "abc",
        "reviewer_account_id": "reviewer",
        "reviewer_session_id": "session",
        "evidence_refs": [],
        "findings": [],
        "anti_pattern_answers": [],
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

#[test]
fn pre_merge_c_is_complete_without_merge_commit_evidence() {
    let value = verdict(HopVerdict::Approve);
    let context = context();

    // A merge commit does not exist yet. Pre-merge eligibility depends only
    // on the complete approval and validation against this review context.
    assert!(value.merge_gate_eligible(&context, BASE, HEAD));
}

#[test]
fn post_merge_evidence_missing_is_not_converged() {
    let value = verdict(HopVerdict::Approve);

    assert_eq!(
        post_merge_convergence_eligible(None, &value),
        Err(PostMergeEvidenceError::EvidenceMissing)
    );
}

#[test]
fn post_merge_evidence_head_mismatch_is_not_converged() {
    let value = verdict(HopVerdict::Approve);
    let mut evidence = post_merge_evidence(&value);

    evidence.rebase_integrity_new_head = Some(HEAD.into());

    assert_eq!(
        post_merge_convergence_eligible(Some(&evidence), &value),
        Err(PostMergeEvidenceError::RebaseIntegrityHeadMismatch)
    );

    let mut receipt_mismatch = post_merge_evidence(&value);
    receipt_mismatch.merge_receipt.observed_head_sha = BASE.into();

    assert_eq!(
        post_merge_convergence_eligible(Some(&receipt_mismatch), &value),
        Err(PostMergeEvidenceError::ReviewedHeadMismatch)
    );
}

#[test]
fn head_drift_invalidates_verdict() {
    let value = verdict(HopVerdict::Approve);
    let changed_head = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

    assert!(!value.is_valid_for_head(changed_head));
    assert!(verdict_is_invalidated_by_head_sha_drift(
        &value,
        changed_head
    ));
}

#[test]
fn anti_pattern_machine_items_require_check_evidence() {
    let mut value = verdict(HopVerdict::Approve);

    let answer = value
        .anti_pattern_answers
        .iter_mut()
        .find(|answer| answer.question_id == "AP1-Q1")
        .unwrap();

    answer.deterministic_check = None;

    assert_eq!(
        value.validate(),
        Err(ReviewVerdictError::IncompleteAntiPatternEvidence)
    );
}

#[test]
fn anti_pattern_human_items_require_reason() {
    let mut value = verdict(HopVerdict::Approve);

    let answer = value
        .anti_pattern_answers
        .iter_mut()
        .find(|answer| answer.question_id == "AP1-Q2")
        .unwrap();

    answer.reason = None;

    assert_eq!(
        value.validate(),
        Err(ReviewVerdictError::IncompleteAntiPatternEvidence)
    );
}

#[test]
fn anti_pattern_missing_answer_names_question_id() {
    let mut value = verdict(HopVerdict::Approve);
    value.status = VerdictStatus::Incomplete;
    value.verdict = None;
    value
        .anti_pattern_answers
        .retain(|answer| answer.question_id != "AP2-Q3");
    value.reason = Some("Missing required human review answer AP2-Q3".into());

    assert_eq!(value.validate(), Ok(()));

    value.reason = Some("A human checklist answer is missing".into());

    assert_eq!(
        value.validate(),
        Err(ReviewVerdictError::MissingAntiPatternAnswer)
    );
}

#[test]
fn anti_pattern_report_check_required() {
    let mut checks: Vec<DeterministicCheck> = MACHINE_QUESTIONS
        .iter()
        .map(|question_id| machine_check(question_id))
        .collect();
    checks.retain(|check| check.check_id != "ap-checker-v5/report");

    let context = context_with_checks(checks);
    let mut value = verdict(HopVerdict::Approve);
    rebind_verdict_to_context(&mut value, &context);

    assert_eq!(
        value.validate_for_context(&context, BASE, HEAD),
        Err(ReviewVerdictError::IncompleteAntiPatternEvidence)
    );
}

#[test]
fn anti_pattern_report_truncated_is_rejected() {
    let mut checks: Vec<DeterministicCheck> = MACHINE_QUESTIONS
        .iter()
        .map(|question_id| machine_check(question_id))
        .collect();
    checks.push(report_check(true));

    let context = context_with_checks(checks);
    let mut value = verdict(HopVerdict::Approve);
    rebind_verdict_to_context(&mut value, &context);

    assert_eq!(
        value.validate_for_context(&context, BASE, HEAD),
        Err(ReviewVerdictError::IncompleteAntiPatternEvidence)
    );
}
