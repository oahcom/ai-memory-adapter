#[path = "common/research.rs"]
mod research;
#[path = "common/reviewer_auth.rs"]
mod reviewer_auth;
use ai_memory_adapter::review_context::{
    compile_context_authenticated, independent_identity, recompute_session_attestation_hash,
    verify_context_hash, verify_reviewer_session_attestation, Anchor, AnchorKind, AuthorRole,
    CompileOptions, ContextRecord, DeterministicCheck, EvidenceDocument, EvidenceSource,
    FindingState, IsolationAttestation, RecordKind, ReviewContextError, ReviewContextInput,
    ReviewIdentity, ReviewerSessionAttestation, REVIEWER_POLICY_VERSION,
};

const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn identity() -> ReviewIdentity {
    ReviewIdentity {
        reviewer_account_id: "reviewer-account".into(),
        implementer_account_id: "implementer-account".into(),
        reviewer_session_id: "reviewer-session".into(),
        implementer_session_id: "implementer-session".into(),
        independent_account_binding: true,
        independent_session_created: true,
    }
}

fn isolation() -> IsolationAttestation {
    IsolationAttestation {
        policy_version: Some(REVIEWER_POLICY_VERSION.into()),
        isolation_proof_present: true,
        precompiled: false,
        precompiled_mixed_context: false,
        source_provenance_complete: true,
        filter_completed: true,
        result_complete: true,
    }
}

fn attestation_for_head(head: &str) -> ReviewerSessionAttestation {
    let mut attestation = ReviewerSessionAttestation {
        reviewer_session_id: "reviewer-session".into(),
        implementer_session_id: "implementer-session".into(),
        reviewer_account_id: "reviewer-account".into(),
        implementer_account_id: "implementer-account".into(),
        new_session_requested: true,
        session_created_by_new: true,
        conversation_id: "reviewer-conversation".into(),
        implementer_conversation_id: "implementer-conversation".into(),
        reviewed_head_sha: head.into(),
        context_hash: "context-binding-for-this-review".into(),
        attestation_hash: String::new(),
    };

    attestation.attestation_hash =
        recompute_session_attestation_hash(&attestation).expect("test attestation serializes");
    attestation
}

fn attestation() -> ReviewerSessionAttestation {
    attestation_for_head(HEAD)
}

fn repo_context_for_head(head: &str) -> EvidenceDocument {
    EvidenceDocument {
        content: "Read-only repository context at the reviewed commit".into(),
        source: EvidenceSource::RepoContext,
        source_ref: "git-show/HEAD/04-repo-context.md".into(),
        base_sha: None,
        head_sha: Some(head.into()),
    }
}

fn finding(id: &str, kind: RecordKind, role: AuthorRole, source: EvidenceSource) -> ContextRecord {
    ContextRecord {
        record_id: id.into(),
        kind,
        author_role: role,
        source,
        source_ref: format!("evidence/{id}"),
        state: Some(FindingState::Open),
        content: format!("Finding {id}"),
        trusted: true,
        visibility_verified: true,
    }
}

fn input() -> ReviewContextInput {
    ReviewContextInput {
        identity: identity(),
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
            content: "Frozen reviewer specification".into(),
            source: EvidenceSource::FrozenSpecification,
            source_ref: "frozen-spec-v1".into(),
            base_sha: None,
            head_sha: None,
        },
        diff: EvidenceDocument {
            content: "Base..Head diff".into(),
            source: EvidenceSource::GitDiff,
            source_ref: "git-diff".into(),
            base_sha: Some(BASE.into()),
            head_sha: Some(HEAD.into()),
        },
        repo_context: Some(repo_context_for_head(HEAD)),
        session_attestation: Some(attestation()),
        checks: vec![
            DeterministicCheck {
                check_id: "ci-001".into(),
                kind: ai_memory_adapter::review_context::CheckKind::Ci,
                command: "cargo test".into(),
                result: "success".into(),
                source_ref: "ci/run/001".into(),
                head_sha: HEAD.into(),
                trusted_executor: true,
                completed: true,
            },
            research::skip_research_check(
                "wi-review-fixture",
                "oahcom/ai-memory-adapter",
                BASE,
                &ai_memory_adapter::loop_driver::research_scope_digest_from_parts(
                    "wi-review-fixture",
                    "main",
                    "review-context-prompt",
                    &["src".into()],
                    &["src/lib.rs".into()],
                ),
                HEAD,
            ),
        ],
        records: Vec::new(),
        anchors: Vec::new(),
        isolation: isolation(),
    }
}

fn compile(
    value: ReviewContextInput,
) -> Result<ai_memory_adapter::review_context::ReviewerContext, ReviewContextError> {
    compile_with_options(value, CompileOptions::default())
}

fn compile_with_options(
    value: ReviewContextInput,
    options: CompileOptions,
) -> Result<ai_memory_adapter::review_context::ReviewerContext, ReviewContextError> {
    let fixture = reviewer_auth::fixture(&value);
    compile_context_authenticated(
        value,
        options,
        &fixture.root,
        fixture.isolation,
        fixture.authorization,
        &fixture.binding,
    )
}

#[test]
fn research_artifact_scope_must_match_independent_review_scope() {
    let mut value = input();
    let check = value
        .checks
        .iter_mut()
        .find(|check| check.kind == ai_memory_adapter::review_context::CheckKind::ResearchArtifact)
        .unwrap();
    let mut gate: serde_json::Value = serde_json::from_str(&check.result).unwrap();
    gate["brief"]["scope_digest"] = serde_json::Value::String("sha256-rg1:stale-scope".into());
    gate["dossier"]["scope_digest"] = serde_json::Value::String("sha256-rg1:stale-scope".into());
    check.result = serde_json::to_string(&gate).unwrap();
    assert_eq!(
        compile(value),
        Err(ReviewContextError::ResearchArtifactInvalid)
    );
}

#[test]
fn research_artifact_is_included_as_an_untrusted_reviewer_claim() {
    let context = compile(input()).expect("valid research artifact compiles");
    let check = context
        .checks
        .iter()
        .find(|check| check.kind == ai_memory_adapter::review_context::CheckKind::ResearchArtifact)
        .expect("research artifact is retained for reviewer inspection");
    assert!(!check.trusted_executor);
    assert!(check.completed);
}

#[test]
fn research_artifact_cannot_be_promoted_to_trusted_executor_evidence() {
    let mut value = input();
    let check = value
        .checks
        .iter_mut()
        .find(|check| check.kind == ai_memory_adapter::review_context::CheckKind::ResearchArtifact)
        .unwrap();
    check.trusted_executor = true;
    assert_eq!(
        compile(value),
        Err(ReviewContextError::ResearchArtifactInvalid)
    );
}

#[test]
fn reviewer_authorization_rejects_cross_purpose_expiry_sha_and_session_replay() {
    let value = input();
    let fixture = reviewer_auth::fixture(&value);

    let replay = ai_memory_adapter::so_mcp_authority::verify_purpose_envelope(
        &fixture.root,
        fixture.isolation.clone(),
        "reviewer-authorization",
        "ma.reviewer-context",
    );
    assert!(
        replay.is_err(),
        "isolation attestation cannot be replayed as authorization"
    );

    let mut expired = fixture.authorization.clone();
    expired.issued_at = fixture.now - 3_600;
    expired.expires_at = fixture.now - 1;
    reviewer_auth::resign_envelope(&mut expired, &fixture.authorization_signer);
    let compile_result = compile_context_authenticated(
        value.clone(),
        CompileOptions::default(),
        &fixture.root,
        fixture.isolation.clone(),
        expired.clone(),
        &fixture.binding,
    );
    assert_eq!(
        compile_result,
        Err(ReviewContextError::CandidateAuthorizationInvalid)
    );
    assert!(
        ai_memory_adapter::so_mcp_authority::verify_purpose_envelope(
            &fixture.root,
            expired,
            "reviewer-authorization",
            "ma.reviewer-context",
        )
        .is_err()
    );

    for mutate in [
        ("work_item_id", "wi-other".to_owned()),
        ("candidate_id", "candidate-other".to_owned()),
        ("repo", "other/repository".to_owned()),
        ("base_sha", "e".repeat(40)),
        ("head_sha", "f".repeat(40)),
        ("tree_sha", "d".repeat(40)),
        ("reviewer_session_id", "another-session".to_owned()),
    ] {
        let mut binding = fixture.binding.clone();
        match mutate.0 {
            "work_item_id" => binding.work_item_id = mutate.1,
            "candidate_id" => binding.candidate_id = mutate.1,
            "repo" => binding.repository = mutate.1,
            "base_sha" => binding.base_sha = mutate.1,
            "head_sha" => binding.head_sha = mutate.1,
            "tree_sha" => binding.tree_sha = mutate.1,
            _ => binding.reviewer_session_id = mutate.1,
        }
        let result = compile_context_authenticated(
            value.clone(),
            CompileOptions::default(),
            &fixture.root,
            fixture.isolation.clone(),
            fixture.authorization.clone(),
            &binding,
        );
        assert_eq!(
            result,
            Err(ReviewContextError::CandidateAuthorizationInvalid)
        );
    }
}

#[test]
fn nr001_disclosure_is_mandatory_signed_claim() {
    let value = input();
    let fixture = reviewer_auth::fixture(&value);
    let mut attestation = fixture.isolation.clone();
    attestation.claims["nr_001_disclosure"] = serde_json::Value::String("NR-001 omitted".into());
    reviewer_auth::resign_envelope(&mut attestation, &fixture.isolation_signer);
    let result = compile_context_authenticated(
        value,
        CompileOptions::default(),
        &fixture.root,
        attestation,
        fixture.authorization,
        &fixture.binding,
    );
    assert_eq!(result, Err(ReviewContextError::IsolationProofMissing));
}

#[test]
fn reviewer_authorization_is_bound_to_exact_candidate_and_session() {
    let value = input();
    let mut fixture = reviewer_auth::fixture(&value);
    fixture.binding.candidate_id.push_str("-other");
    let result = compile_context_authenticated(
        value,
        CompileOptions::default(),
        &fixture.root,
        fixture.isolation,
        fixture.authorization,
        &fixture.binding,
    );
    assert_eq!(
        result,
        Err(ReviewContextError::CandidateAuthorizationInvalid)
    );
}

#[test]
fn reviewer_context_excludes_implementer_attempts() {
    let mut value = input();
    value.records.push(finding(
        "attempt-1",
        RecordKind::Attempt,
        AuthorRole::Implementer,
        EvidenceSource::TrustedReviewer,
    ));

    let context = compile(value).unwrap();
    assert!(context.findings.is_empty());
}

#[test]
fn reviewer_context_excludes_implementer_anti_patterns() {
    let mut value = input();
    value.records.push(finding(
        "anti-1",
        RecordKind::AntiPattern,
        AuthorRole::Implementer,
        EvidenceSource::TrustedReviewer,
    ));

    let context = compile(value).unwrap();
    assert!(context.findings.is_empty());
}

#[test]
fn reviewer_context_excludes_conversation_records() {
    let mut value = input();
    value.records.push(finding(
        "conversation-1",
        RecordKind::Conversation,
        AuthorRole::Implementer,
        EvidenceSource::Untrusted,
    ));

    let context = compile(value).unwrap();
    assert!(context.findings.is_empty());
}

#[test]
fn reviewer_context_excludes_implementer_findings() {
    let mut value = input();
    value.records.push(finding(
        "implementer-finding",
        RecordKind::Finding,
        AuthorRole::Implementer,
        EvidenceSource::TrustedReviewer,
    ));

    let context = compile(value).unwrap();
    assert!(context.findings.is_empty());
}

#[test]
fn reviewer_context_accepts_trusted_reviewer_findings() {
    let mut value = input();
    value.records.push(finding(
        "reviewer-finding",
        RecordKind::Finding,
        AuthorRole::Reviewer,
        EvidenceSource::TrustedReviewer,
    ));

    let context = compile(value).unwrap();

    assert_eq!(context.findings.len(), 1);
    assert_eq!(context.findings[0].record_id, "reviewer-finding");
}

#[test]
fn reviewer_context_accepts_validated_anchors() {
    let mut value = input();
    value.anchors.push(Anchor {
        anchor_id: "git-anchor-1".into(),
        kind: AnchorKind::GitCommit,
        source: EvidenceSource::TrustedGit,
        source_ref: "git/commit/head".into(),
        base_sha: BASE.into(),
        head_sha: HEAD.into(),
        trusted_source: true,
    });

    let context = compile(value).unwrap();

    assert_eq!(context.anchors.len(), 1);
    assert_eq!(context.anchors_metadata.base_sha, BASE);
    assert_eq!(context.anchors_metadata.head_sha, HEAD);
    assert!(!context.anchors_metadata.anchor_set_hash.is_empty());
}

#[test]
fn reviewer_cannot_override_visibility_with_include_attempts() {
    let mut value = input();
    value.records.push(finding(
        "attempt-override",
        RecordKind::Attempt,
        AuthorRole::Implementer,
        EvidenceSource::TrustedReviewer,
    ));

    let context = compile_with_options(
        value,
        CompileOptions {
            max_chars: 100_000,
            findings_open_only: false,
            include_attempts: true,
        },
    )
    .unwrap();

    assert!(context.findings.is_empty());
}

#[test]
fn unverified_author_role_fails_closed() {
    let mut value = input();
    value.records.push(finding(
        "unknown-author-finding",
        RecordKind::Finding,
        AuthorRole::Unknown,
        EvidenceSource::TrustedReviewer,
    ));

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::UnverifiedAuthorRole
    );
}

#[test]
fn unverified_account_binding_fails_closed() {
    let mut value = input();
    value.identity.independent_account_binding = false;

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::UnverifiedAccountBinding
    );
}

#[test]
fn unverified_session_creation_fails_closed() {
    let mut value = input();
    value.identity.independent_session_created = false;

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::UnverifiedSessionCreation
    );
}

#[test]
fn isolation_failure_returns_error_not_partial_context() {
    let mut value = input();
    value.isolation.filter_completed = false;

    let result = compile(value);

    assert_eq!(
        result.unwrap_err(),
        ReviewContextError::FilterExecutionFailed
    );
}

#[test]
fn precompiled_mixed_context_is_rejected_for_reviewer() {
    let mut value = input();
    value.isolation.precompiled = true;
    value.isolation.precompiled_mixed_context = true;

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::MixedPrecompiledContext
    );
}

#[test]
fn reviewer_context_isolation_survives_cross_repository_handoff() {
    let mut value = input();
    value.handoff_target_repository_id = Some("oahcom/AiMemoryBrainArchitecture".into());
    value.cross_repository_handoff_verified = true;

    let context = compile(value).unwrap();

    assert_eq!(context.repository_id, "oahcom/ai-memory-adapter");
    assert!(context.findings.is_empty());
}

#[test]
fn reviewer_identity_is_bound_to_independent_account() {
    let mut value = input();
    value.identity.reviewer_account_id = value.identity.implementer_account_id.clone();

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::SharedAccount
    );
}

#[test]
fn shared_context_is_not_independent() {
    let mut value = input();
    value.identity.reviewer_session_id = value.identity.implementer_session_id.clone();

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::SharedSession
    );
}

#[test]
fn context_hash_is_stable_for_identical_inputs() {
    let first = compile(input()).unwrap();
    let second = compile(input()).unwrap();

    assert_eq!(first.context_hash, second.context_hash);
    assert_eq!(verify_context_hash(&first), Ok(()));
    assert_eq!(verify_context_hash(&second), Ok(()));

    let mut tampered = first.clone();
    tampered.repository_id.push_str("-tampered");

    assert_eq!(
        verify_context_hash(&tampered),
        Err(ReviewContextError::ContextHashMismatch)
    );
}

#[test]
fn context_hash_changes_when_review_evidence_changes() {
    let first = compile(input()).unwrap();

    let mut changed = input();
    changed.diff.content = "Different diff".into();

    let second = compile(changed).unwrap();

    assert_ne!(first.context_hash, second.context_hash);
}

#[test]
fn reviewer_context_rejects_stale_check_results() {
    let mut value = input();
    value.checks[0].head_sha = BASE.into();

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::HeadShaMismatch
    );
}

#[test]
fn reviewer_context_rejects_untrusted_anchors() {
    let mut value = input();
    value.anchors.push(Anchor {
        anchor_id: "untrusted".into(),
        kind: AnchorKind::GitCommit,
        source: EvidenceSource::Untrusted,
        source_ref: "unknown".into(),
        base_sha: BASE.into(),
        head_sha: HEAD.into(),
        trusted_source: false,
    });

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::UntrustedSource
    );
}

#[test]
fn reviewer_context_open_only_excludes_closed_findings() {
    let mut value = input();
    let mut record = finding(
        "closed-1",
        RecordKind::Finding,
        AuthorRole::Reviewer,
        EvidenceSource::TrustedReviewer,
    );
    record.state = Some(FindingState::Closed);
    value.records.push(record);

    let context = compile_with_options(
        value,
        CompileOptions {
            max_chars: 100_000,
            findings_open_only: true,
            include_attempts: false,
        },
    )
    .unwrap();

    assert!(context.findings.is_empty());
}

#[test]
fn cross_repository_handoff_without_proof_fails_closed() {
    let mut value = input();
    value.handoff_target_repository_id = Some("oahcom/AiMemoryBrainArchitecture".into());

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::UnverifiedRepositoryHandoff
    );
}

#[test]
fn independent_identity_requires_both_independent_bindings() {
    let mut value = identity();
    value.independent_session_created = false;

    assert!(!independent_identity(&value));
}

#[test]
fn missing_repo_context_is_incomplete() {
    let mut value = input();
    value.repo_context = None;

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::MissingRepoContext
    );
}

#[test]
fn repo_context_head_mismatch_is_rejected() {
    let mut value = input();
    value.repo_context.as_mut().unwrap().head_sha = Some(BASE.into());

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::HeadShaMismatch
    );
}

#[test]
fn repo_context_counts_against_mandatory_budget() {
    let baseline = compile(input()).unwrap();
    assert!(baseline.findings.is_empty());

    // The compiled mandatory budget includes the repository-context document.
    // Reduce it by one character: no findings can be dropped to make it fit.
    let max_chars = baseline.budget.used_chars.saturating_sub(1);
    assert!(max_chars > 0);

    let result = compile_with_options(
        input(),
        CompileOptions {
            max_chars,
            findings_open_only: false,
            include_attempts: false,
        },
    );

    assert_eq!(result.unwrap_err(), ReviewContextError::ContextTooLarge);
}

#[test]
fn reviewer_sharing_context_with_implementer_is_not_independent() {
    let mut shared_session = input();
    shared_session
        .session_attestation
        .as_mut()
        .unwrap()
        .reviewer_session_id = "implementer-session".into();
    let attestation = shared_session.session_attestation.as_mut().unwrap();
    attestation.attestation_hash =
        recompute_session_attestation_hash(attestation).expect("test attestation serializes");

    assert_eq!(
        compile(shared_session).unwrap_err(),
        ReviewContextError::SharedSession
    );

    let mut shared_account = input();
    shared_account
        .session_attestation
        .as_mut()
        .unwrap()
        .reviewer_account_id = "implementer-account".into();
    let attestation = shared_account.session_attestation.as_mut().unwrap();
    attestation.attestation_hash =
        recompute_session_attestation_hash(attestation).expect("test attestation serializes");

    assert_eq!(
        compile(shared_account).unwrap_err(),
        ReviewContextError::SharedAccount
    );

    let mut cross_mismatch = input();
    cross_mismatch
        .session_attestation
        .as_mut()
        .unwrap()
        .reviewer_session_id = "different-reviewer-session".into();
    let attestation = cross_mismatch.session_attestation.as_mut().unwrap();
    attestation.attestation_hash =
        recompute_session_attestation_hash(attestation).expect("test attestation serializes");

    assert_eq!(
        compile(cross_mismatch).unwrap_err(),
        ReviewContextError::UnverifiedSessionCreation
    );
}

#[test]
fn attestation_rebound_to_new_head_required() {
    let mut value = input();
    value.session_attestation = Some(attestation_for_head(BASE));

    assert_eq!(
        compile(value).unwrap_err(),
        ReviewContextError::HeadShaMismatch
    );
}

#[test]
fn repo_context_is_covered_by_context_hash() {
    let context = compile(input()).unwrap();
    assert_eq!(verify_context_hash(&context), Ok(()));

    let mut tampered = context;
    tampered.repo_context.content.push_str(" tampered");

    assert_eq!(
        verify_context_hash(&tampered),
        Err(ReviewContextError::ContextHashMismatch)
    );
}

#[test]
fn session_attestation_hash_is_recomputed() {
    let original = attestation();
    assert_eq!(verify_reviewer_session_attestation(&original, HEAD), Ok(()));

    let mut changed = original.clone();
    changed.context_hash.push_str("-changed");

    let recomputed =
        recompute_session_attestation_hash(&changed).expect("test attestation serializes");

    assert_ne!(original.attestation_hash, recomputed);
    assert_eq!(
        verify_reviewer_session_attestation(&changed, HEAD),
        Err(ReviewContextError::ContextHashMismatch)
    );
}

#[test]
fn reviewer_cannot_self_attest_isolation() {
    let value = input();
    let mut fixture = reviewer_auth::fixture(&value);
    fixture.isolation.signer_identity = value.identity.reviewer_account_id.clone();
    fixture.isolation.key_id = "reviewer-key".into();
    reviewer_auth::resign_envelope(&mut fixture.isolation, &fixture.authorization_signer);
    let result = compile_context_authenticated(
        value,
        CompileOptions::default(),
        &fixture.root,
        fixture.isolation,
        fixture.authorization,
        &fixture.binding,
    );
    assert_eq!(result, Err(ReviewContextError::IsolationProofMissing));
}

#[test]
fn public_trusted_clock_rejects_validly_signed_expiry_and_effective_revocation() {
    let value = input();
    let fixture = reviewer_auth::fixture(&value);
    let mut expired = fixture.authorization.clone();
    expired.issued_at = fixture.now - 3_600;
    expired.expires_at = fixture.now - 1;
    reviewer_auth::resign_envelope(&mut expired, &fixture.authorization_signer);
    let compile_result = compile_context_authenticated(
        value.clone(),
        CompileOptions::default(),
        &fixture.root,
        fixture.isolation.clone(),
        expired.clone(),
        &fixture.binding,
    );
    assert_eq!(
        compile_result,
        Err(ReviewContextError::CandidateAuthorizationInvalid)
    );
    assert!(
        ai_memory_adapter::so_mcp_authority::verify_purpose_envelope(
            &fixture.root,
            expired,
            "reviewer-authorization",
            "ma.reviewer-context"
        )
        .is_err()
    );

    let revoked = reviewer_auth::fixture_with_revoked_key(&value, true);
    assert!(
        ai_memory_adapter::so_mcp_authority::verify_purpose_envelope(
            &revoked.root,
            revoked.authorization,
            "reviewer-authorization",
            "ma.reviewer-context"
        )
        .is_err()
    );
}

#[test]
fn reviewer_authorization_rejects_mutated_diff_content() {
    let mut value = input();
    let fixture = reviewer_auth::fixture(&value);
    value.diff.content.push_str("\nmutated");
    assert_eq!(
        compile_context_authenticated(
            value,
            CompileOptions::default(),
            &fixture.root,
            fixture.isolation,
            fixture.authorization,
            &fixture.binding,
        ),
        Err(ReviewContextError::CandidateAuthorizationInvalid)
    );
}

#[test]
fn reviewer_authorization_rejects_mutated_diff_source_ref() {
    let mut value = input();
    let fixture = reviewer_auth::fixture(&value);
    value.diff.source_ref.push_str("/mutated");
    assert_eq!(
        compile_context_authenticated(
            value,
            CompileOptions::default(),
            &fixture.root,
            fixture.isolation,
            fixture.authorization,
            &fixture.binding,
        ),
        Err(ReviewContextError::CandidateAuthorizationInvalid)
    );
}

#[test]
fn reviewer_authorization_rejects_mutated_repo_context_content() {
    let mut value = input();
    let fixture = reviewer_auth::fixture(&value);
    value
        .repo_context
        .as_mut()
        .unwrap()
        .content
        .push_str("\nmutated");
    assert_eq!(
        compile_context_authenticated(
            value,
            CompileOptions::default(),
            &fixture.root,
            fixture.isolation,
            fixture.authorization,
            &fixture.binding,
        ),
        Err(ReviewContextError::CandidateAuthorizationInvalid)
    );
}

#[test]
fn reviewer_authorization_rejects_mutated_repo_context_source_ref() {
    let mut value = input();
    let fixture = reviewer_auth::fixture(&value);
    value
        .repo_context
        .as_mut()
        .unwrap()
        .source_ref
        .push_str("/mutated");
    assert_eq!(
        compile_context_authenticated(
            value,
            CompileOptions::default(),
            &fixture.root,
            fixture.isolation,
            fixture.authorization,
            &fixture.binding,
        ),
        Err(ReviewContextError::CandidateAuthorizationInvalid)
    );
}

#[test]
fn reviewer_authorization_rejects_missing_artifacts_claim() {
    let value = input();
    let mut fixture = reviewer_auth::fixture(&value);
    fixture
        .authorization
        .claims
        .as_object_mut()
        .unwrap()
        .remove("artifacts");
    reviewer_auth::resign_envelope(&mut fixture.authorization, &fixture.authorization_signer);
    assert_eq!(
        compile_context_authenticated(
            value,
            CompileOptions::default(),
            &fixture.root,
            fixture.isolation,
            fixture.authorization,
            &fixture.binding,
        ),
        Err(ReviewContextError::CandidateAuthorizationInvalid)
    );
}

#[test]
fn reviewer_authorization_rejects_missing_or_mismatched_repo_snapshot_tree_sha() {
    let value = input();
    let fixture = reviewer_auth::fixture(&value);

    for replacement in [None, Some("0".repeat(40))] {
        let mut authorization = fixture.authorization.clone();
        let artifact = authorization.claims["artifacts"][0]
            .as_object_mut()
            .unwrap();
        match replacement.as_deref() {
            Some(tree_sha) => {
                artifact.insert(
                    "tree_sha".into(),
                    serde_json::Value::String(tree_sha.into()),
                );
            }
            None => {
                artifact.remove("tree_sha");
            }
        }
        reviewer_auth::resign_envelope(&mut authorization, &fixture.authorization_signer);

        assert_eq!(
            compile_context_authenticated(
                value.clone(),
                CompileOptions::default(),
                &fixture.root,
                fixture.isolation.clone(),
                authorization,
                &fixture.binding,
            ),
            Err(ReviewContextError::CandidateAuthorizationInvalid),
            "a valid signature cannot authorize a missing or mismatched repository tree SHA"
        );
    }
}

#[test]
fn reviewer_authorization_rejects_resigned_candidate_artifact_digest_mismatches() {
    let value = input();
    let fixture = reviewer_auth::fixture(&value);

    for claim in ["source_tree_digest", "unified_diff_digest"] {
        let mut authorization = fixture.authorization.clone();
        authorization.claims[claim] = serde_json::Value::String("0".repeat(64));
        reviewer_auth::resign_envelope(&mut authorization, &fixture.authorization_signer);

        assert_eq!(
            compile_context_authenticated(
                value.clone(),
                CompileOptions::default(),
                &fixture.root,
                fixture.isolation.clone(),
                authorization,
                &fixture.binding,
            ),
            Err(ReviewContextError::CandidateAuthorizationInvalid),
            "a valid signature cannot authorize an incorrect {claim}"
        );
    }
}
