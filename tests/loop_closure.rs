use ai_memory_adapter::loop_closure::{
    map_broker_rejection, observe_merge_receipt, run_dry_run, ArtifactKind, FakeRemote,
    HeadAuthority, LoopError, LoopInput, LoopState, MergeReceipt, ReviewEvidence,
};
use ai_memory_adapter::loop_driver::Role;
use ai_memory_adapter::sandbox_broker::BrokerErrorCode;

fn valid_input() -> LoopInput {
    LoopInput {
        work_item_id: "wi-001".to_owned(),
        target_revision: "issue-42".to_owned(),
        approved_prompt_digest: "prompt-v1".to_owned(),
        base_sha: "base-abc".to_owned(),
        head_sha: "head-def".to_owned(),
        allowed_paths: vec!["src".to_owned(), "tests".to_owned()],
        changed_paths: vec!["src/loop_closure.rs".to_owned()],
        role: Role::CImplementationWorker,
        implementer_id: "implementer".to_owned(),
        implementer_session_id: "session-implementer".to_owned(),
        worker_id: "worker-001".to_owned(),
        fencing_token: 7,
        lease_expires_at: 200,
        now: 100,
        idempotency_key: "loop-wi-001".to_owned(),
        owner_approved: true,
        specification_frozen: true,
        implementation_recorded: true,
        ci_passed: true,
        review: Some(ReviewEvidence {
            reviewer_id: "reviewer".to_owned(),
            reviewer_session_id: "session-reviewer".to_owned(),
            implementer_id: "implementer".to_owned(),
            implementer_session_id: "session-implementer".to_owned(),
            reviewed_head_sha: Some("head-def".to_owned()),
            approved: true,
        }),
        bounded_fix_recorded: true,
    }
}

fn authority() -> HeadAuthority {
    HeadAuthority {
        head_sha: "head-def".to_owned(),
    }
}

fn valid_merge_receipt() -> MergeReceipt {
    MergeReceipt {
        merge_commit_sha: Some("merge-123".to_owned()),
        merge_commit_exists: true,
        merge_commit_tree_sha: Some("tree-head-def".to_owned()),
        expected_head_tree_sha: "tree-head-def".to_owned(),
        merged_at_utc_unix_seconds: Some(1_800_000_100),
        previous_merged_at_utc_unix_seconds: Some(1_800_000_000),
        base_ref: "main".to_owned(),
        expected_target_branch: "main".to_owned(),
        observed_head_sha: "head-def".to_owned(),
        target_branch_contains_merge: true,
        ci_completed: true,
        ci_success: true,
    }
}

fn merge_gated_run() -> ai_memory_adapter::loop_closure::LoopRun {
    execute(&valid_input())
}

fn execute(input: &LoopInput) -> ai_memory_adapter::loop_closure::LoopRun {
    run_dry_run(input, &authority(), &FakeRemote::default()).unwrap()
}

#[test]
fn complete_loop_binds_every_artifact_to_one_head_and_work_item() {
    let result = execute(&valid_input());

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(result.failure.is_none());
    assert!(result.merge_gate_authorized());
    assert_eq!(result.artifacts.len(), 7);

    for artifact in &result.artifacts {
        assert_eq!(artifact.work_item_id, "wi-001");
        assert_eq!(artifact.target_revision, "issue-42");
        assert_eq!(artifact.approved_prompt_digest, "prompt-v1");
        assert_eq!(artifact.base_sha, "base-abc");
        assert_eq!(artifact.head_sha, "head-def");
    }

    assert_eq!(result.artifacts[0].kind, ArtifactKind::IntakeAccepted);
    assert_eq!(result.artifacts[6].kind, ArtifactKind::BrokerPlanApproved);

    let plan = result.broker_plan.as_ref().unwrap();
    assert_eq!(plan.expected_head_sha, "head-def");
    assert_eq!(plan.expected_base_sha, "base-abc");
}

#[test]
fn every_execution_step_fails_closed_when_head_drifts() {
    let input = valid_input();

    let mismatched_authority = HeadAuthority {
        head_sha: "different-head".to_owned(),
    };

    let result = run_dry_run(&input, &mismatched_authority, &FakeRemote::default()).unwrap();

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(result.failure.as_ref().unwrap().code, LoopError::HeadDrift);
    assert!(result.broker_plan.is_none());
    assert!(result.artifacts.is_empty());
}

#[test]
fn missing_review_head_binding_is_rejected() {
    let mut input = valid_input();

    input.review.as_mut().unwrap().reviewed_head_sha = None;

    let result = execute(&input);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::ReviewHeadMismatch
    );
    assert!(result.broker_plan.is_none());
}

#[test]
fn review_for_another_head_is_rejected() {
    let mut input = valid_input();

    input.review.as_mut().unwrap().reviewed_head_sha = Some("old-head".to_owned());

    let result = execute(&input);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::ReviewHeadMismatch
    );
}

#[test]
fn implementer_cannot_review_own_implementation() {
    let mut input = valid_input();

    input.review.as_mut().unwrap().reviewer_id = "implementer".to_owned();

    let result = execute(&input);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::ReviewerNotIndependent
    );
}

#[test]
fn same_session_cannot_satisfy_independent_review() {
    let mut input = valid_input();

    input.review.as_mut().unwrap().reviewer_session_id = "session-implementer".to_owned();

    let result = execute(&input);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::ReviewerNotIndependent
    );
}

#[test]
fn broker_rejection_prevents_merge_gate_authorization() {
    let mut input = valid_input();

    input.owner_approved = false;

    let result = execute(&input);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert!(!result.merge_gate_authorized());
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::BrokerRejected(BrokerErrorCode::OwnerApprovalMissing)
    );
    assert!(result.broker_plan.is_none());
}

#[test]
fn every_broker_rejection_code_has_an_explicit_fsm_mapping() {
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
        BrokerErrorCode::BaseShaMismatch,
        BrokerErrorCode::HeadShaMismatch,
        BrokerErrorCode::PathNotAllowed,
        BrokerErrorCode::PathInvalid,
        BrokerErrorCode::ActionNotAllowed,
    ];

    for code in codes {
        assert_eq!(map_broker_rejection(code), LoopError::BrokerRejected(code));
    }
}

#[test]
fn dry_run_never_invokes_remote_publication_operations() {
    let input = valid_input();
    let remote = FakeRemote::default();

    let result = run_dry_run(&input, &authority(), &remote).unwrap();

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert_eq!(remote.push_calls, 0);
    assert_eq!(remote.pull_request_calls, 0);
    assert_eq!(remote.merge_calls, 0);
    assert_eq!(remote.total_calls(), 0);
    assert!(!result.autonomous_publication);
}

#[test]
fn identical_inputs_produce_identical_artifact_bytes() {
    let input = valid_input();

    let first = execute(&input);
    let second = execute(&input);

    assert_eq!(
        first.deterministic_bytes().unwrap(),
        second.deterministic_bytes().unwrap()
    );

    assert_eq!(first.artifacts, second.artifacts);
    assert_eq!(first.broker_plan, second.broker_plan);
}

#[test]
fn specification_failure_blocks_before_implementation() {
    let mut input = valid_input();

    input.specification_frozen = false;

    let result = execute(&input);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::SpecificationNotFrozen
    );
    assert_eq!(result.artifacts.len(), 1);
}

#[test]
fn implementation_failure_blocks_before_ci() {
    let mut input = valid_input();

    input.implementation_recorded = false;

    let result = execute(&input);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::ImplementationMissing
    );
    assert_eq!(result.artifacts.len(), 2);
}

#[test]
fn ci_failure_blocks_before_independent_review() {
    let mut input = valid_input();

    input.ci_passed = false;

    let result = execute(&input);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(result.failure.as_ref().unwrap().code, LoopError::CiFailed);
    assert_eq!(result.artifacts.len(), 3);
}

#[test]
fn bounded_fix_failure_blocks_before_broker_authorization() {
    let mut input = valid_input();

    input.bounded_fix_recorded = false;

    let result = execute(&input);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::BoundedFixMissing
    );
    assert_eq!(result.artifacts.len(), 5);
    assert!(result.broker_plan.is_none());
}

#[test]
fn expired_fencing_lease_is_rejected_by_the_broker() {
    let mut input = valid_input();

    input.lease_expires_at = input.now;

    let result = execute(&input);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::BrokerRejected(BrokerErrorCode::LeaseExpired)
    );
    assert!(result.broker_plan.is_none());
}

#[test]
fn path_outside_authorized_scope_is_rejected() {
    let mut input = valid_input();

    input.changed_paths = vec!["secrets/private.txt".to_owned()];

    let result = execute(&input);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::BrokerRejected(BrokerErrorCode::PathNotAllowed)
    );
}

#[test]
fn loop_lifecycle_does_not_claim_that_merge_occurred() {
    let result = execute(&valid_input());

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(!result.merge_observed());
    assert!(result.merge_receipt.is_none());
    assert!(!result.autonomous_publication);
}

#[test]
fn dry_run_still_stops_at_merge_gated_without_receipt() {
    let result = merge_gated_run();

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(result.merge_receipt.is_none());
    assert!(!result.merge_observed());
}

#[test]
fn missing_merge_receipt_cannot_reach_merged() {
    let result = merge_gated_run();

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(result.merge_receipt.is_none());
}

#[test]
fn valid_merge_receipt_reaches_merged() {
    let result = observe_merge_receipt(&merge_gated_run(), &valid_merge_receipt());

    assert_eq!(result.terminal_state, LoopState::Merged);
    assert!(result.failure.is_none());
    assert!(result.merge_observed());
    assert!(result.merge_gate_authorized());
    assert_eq!(
        result.merge_receipt.unwrap().merge_commit_sha.as_deref(),
        Some("merge-123")
    );
    assert_eq!(
        result.artifacts.last().unwrap().kind,
        ArtifactKind::MergeReceiptObserved
    );
}

#[test]
fn missing_merge_sha_fails_closed() {
    let mut receipt = valid_merge_receipt();
    receipt.merge_commit_sha = None;

    let result = observe_merge_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.unwrap().code,
        LoopError::MergeCommitShaMissing
    );
}

#[test]
fn nonexistent_merge_commit_fails_closed() {
    let mut receipt = valid_merge_receipt();
    receipt.merge_commit_exists = false;

    let result = observe_merge_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(result.failure.unwrap().code, LoopError::MergeCommitMissing);
}

#[test]
fn merge_tree_drift_fails_closed() {
    let mut receipt = valid_merge_receipt();
    receipt.merge_commit_tree_sha = Some("different-tree".to_owned());

    let result = observe_merge_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(result.failure.unwrap().code, LoopError::MergeTreeMismatch);
}

#[test]
fn missing_merge_timestamp_fails_closed() {
    let mut receipt = valid_merge_receipt();
    receipt.merged_at_utc_unix_seconds = None;

    let result = observe_merge_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.unwrap().code,
        LoopError::MergeTimestampInvalid
    );
}

#[test]
fn non_monotonic_merge_timestamp_fails_closed() {
    let mut receipt = valid_merge_receipt();
    receipt.merged_at_utc_unix_seconds = Some(1_800_000_000);

    let result = observe_merge_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.unwrap().code,
        LoopError::MergeTimestampInvalid
    );
}

#[test]
fn inconsistent_target_branch_fails_closed() {
    let mut receipt = valid_merge_receipt();
    receipt.base_ref = "develop".to_owned();

    let result = observe_merge_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.unwrap().code,
        LoopError::MergeTargetBranchMismatch
    );
}

#[test]
fn head_drift_fails_closed() {
    let mut receipt = valid_merge_receipt();
    receipt.observed_head_sha = "different-head".to_owned();

    let result = observe_merge_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(result.failure.unwrap().code, LoopError::MergeHeadDrift);
}

#[test]
fn target_branch_not_containing_merge_remains_merge_gated() {
    let mut receipt = valid_merge_receipt();
    receipt.target_branch_contains_merge = false;

    let result = observe_merge_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(result.merge_receipt.is_none());
}

#[test]
fn incomplete_ci_remains_merge_gated() {
    let mut receipt = valid_merge_receipt();
    receipt.ci_completed = false;

    let result = observe_merge_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(result.merge_receipt.is_none());
}

#[test]
fn failed_ci_blocks_merge() {
    let mut receipt = valid_merge_receipt();
    receipt.ci_success = false;

    let result = observe_merge_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(result.failure.unwrap().code, LoopError::MergeCiFailed);
}
