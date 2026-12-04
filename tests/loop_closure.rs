use ai_memory_adapter::loop_closure::{
    closure_scope_digest, map_broker_rejection, observe_merge_receipt_with_research, run_dry_run,
    run_dry_run_with_read_side, run_dry_run_with_read_side_and_research, run_dry_run_with_research,
    ArtifactKind, FakeRemote, HeadAuthority, LoopError, LoopInput, LoopState,
    MemorySessionOpsReadPort, MergeReceipt, ReviewEvidence, SessionOpsContext, SessionOpsErrorCode,
    SessionOpsReadPort, SessionOpsSessionLink, SessionOpsWorkItem,
};
use ai_memory_adapter::loop_driver::Role;
use ai_memory_adapter::sandbox_broker::BrokerErrorCode;
use std::fs;
use std::process::Command;
#[path = "common/research.rs"]
mod research;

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

fn observe_receipt(
    run: &ai_memory_adapter::loop_closure::LoopRun,
    receipt: &MergeReceipt,
) -> ai_memory_adapter::loop_closure::LoopRun {
    let input = valid_input();
    let gate = research::skip_research_gate(
        &run.work_item_id,
        "oahcom/ai-memory-adapter",
        &run.base_sha,
        &closure_scope_digest(&input),
    );
    observe_merge_receipt_with_research(
        run,
        receipt,
        Some(&gate),
        "oahcom/ai-memory-adapter",
        &input.allowed_paths,
        &input.changed_paths,
    )
}

fn execute(input: &LoopInput) -> ai_memory_adapter::loop_closure::LoopRun {
    let gate = research::skip_research_gate(
        &input.work_item_id,
        "oahcom/ai-memory-adapter",
        &input.base_sha,
        &closure_scope_digest(input),
    );
    run_dry_run_with_research(
        input,
        &authority(),
        &FakeRemote::default(),
        Some(&gate),
        "oahcom/ai-memory-adapter",
    )
    .unwrap()
}

fn execute_with_authority(
    input: &LoopInput,
    authority: &HeadAuthority,
    remote: &FakeRemote,
) -> ai_memory_adapter::loop_closure::LoopRun {
    let gate = research::skip_research_gate(
        &input.work_item_id,
        "oahcom/ai-memory-adapter",
        &input.base_sha,
        &closure_scope_digest(input),
    );
    run_dry_run_with_research(
        input,
        authority,
        remote,
        Some(&gate),
        "oahcom/ai-memory-adapter",
    )
    .unwrap()
}

#[test]
fn green_implementation_without_research_cannot_close() {
    let input = valid_input();
    let mut port = valid_session_ops();
    let result = run_dry_run_with_read_side(
        &input,
        &authority(),
        &FakeRemote::default(),
        &mut port,
        "main",
        Some(&valid_merge_receipt()),
    )
    .unwrap();

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::ResearchNotReady
    );
    assert!(result.artifacts.is_empty());
    assert!(!result.merge_observed());
    assert!(result.merge_receipt.is_none());
    assert_eq!(port.call_count(), 0);
}

#[test]
fn run_dry_run_preserves_legacy_merge_gated_semantics() {
    let input = valid_input();
    let result = run_dry_run(&input, &authority(), &FakeRemote::default()).unwrap();
    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(result.failure.is_none());
    assert!(!result.merge_gate_authorized());
    assert!(!result.autonomous_publication);
}

#[test]
fn allowed_continue_and_local_precheck_do_not_authorize_publication() {
    let result = execute(&valid_input());

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(result.failure.is_none());
    assert!(!result.merge_gate_authorized());
    assert!(result.broker_plan.is_none());
    assert!(!result.autonomous_publication);
    assert!(result.artifacts.iter().all(|artifact| {
        artifact.work_item_id == "wi-001"
            && artifact.target_revision == "issue-42"
            && artifact.approved_prompt_digest == "prompt-v1"
            && artifact.base_sha == "base-abc"
            && artifact.head_sha == "head-def"
    }));
    assert!(!result
        .artifacts
        .iter()
        .any(|artifact| artifact.kind == ArtifactKind::BrokerPlanApproved));
}

#[test]
fn every_execution_step_fails_closed_when_head_drifts() {
    let input = valid_input();

    let mismatched_authority = HeadAuthority {
        head_sha: "different-head".to_owned(),
    };

    let result = execute_with_authority(&input, &mismatched_authority, &FakeRemote::default());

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

    let result = execute_with_authority(&input, &authority(), &remote);

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(result.failure.is_none());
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
    assert!(result.failure.is_none());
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
fn merge_receipt_collector_blocks_without_research_before_receipt_observation() {
    let run = merge_gated_run();
    let run_path = std::env::temp_dir().join(format!(
        "merge-receipt-collector-no-research-{}-{}.json",
        std::process::id(),
        run.work_item_id,
    ));
    fs::write(&run_path, serde_json::to_vec(&run).unwrap()).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_merge-receipt-collector"))
        .args([
            "--repo",
            "oahcom/ai-memory-adapter",
            "--pr",
            "1",
            "--run-json",
        ])
        .arg(&run_path)
        .args([
            "--target-branch",
            "main",
            "--allowed-path",
            "src",
            "--allowed-path",
            "tests",
            "--changed-path",
            "src/loop_closure.rs",
        ])
        .output()
        .unwrap();
    let _ = fs::remove_file(&run_path);

    assert!(output.status.success());
    let blocked: ai_memory_adapter::loop_closure::LoopRun =
        serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(blocked.terminal_state, LoopState::Blocked);
    assert_eq!(
        blocked.failure.as_ref().unwrap().code,
        LoopError::ResearchNotReady
    );
    assert!(blocked.merge_receipt.is_none());
    assert!(!blocked.merge_observed());
    assert!(!blocked
        .artifacts
        .iter()
        .any(|artifact| artifact.kind == ArtifactKind::MergeReceiptObserved));
}

#[test]
fn merge_receipt_observer_rejects_missing_research_evidence() {
    let input = valid_input();
    let result = observe_merge_receipt_with_research(
        &merge_gated_run(),
        &valid_merge_receipt(),
        None,
        "oahcom/ai-memory-adapter",
        &input.allowed_paths,
        &input.changed_paths,
    );
    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::ResearchNotReady
    );
    assert!(!result.merge_observed());
    assert!(!result
        .artifacts
        .iter()
        .any(|a| a.kind == ArtifactKind::MergeReceiptObserved));
}

#[test]
fn merge_receipt_observer_rejects_scope_mismatch() {
    let input = valid_input();
    let gate = research::skip_research_gate(
        "wi-001",
        "oahcom/ai-memory-adapter",
        "base-abc",
        "sha256-rg1:wrong",
    );
    let result = observe_merge_receipt_with_research(
        &merge_gated_run(),
        &valid_merge_receipt(),
        Some(&gate),
        "oahcom/ai-memory-adapter",
        &input.allowed_paths,
        &input.changed_paths,
    );
    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.as_ref().unwrap().code,
        LoopError::ResearchNotReady
    );
}

#[test]
fn valid_merge_receipt_reaches_merged() {
    let result = observe_receipt(&merge_gated_run(), &valid_merge_receipt());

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

    let result = observe_receipt(&merge_gated_run(), &receipt);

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

    let result = observe_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(result.failure.unwrap().code, LoopError::MergeCommitMissing);
}

#[test]
fn merge_tree_drift_fails_closed() {
    let mut receipt = valid_merge_receipt();
    receipt.merge_commit_tree_sha = Some("different-tree".to_owned());

    let result = observe_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(result.failure.unwrap().code, LoopError::MergeTreeMismatch);
}

#[test]
fn missing_merge_timestamp_fails_closed() {
    let mut receipt = valid_merge_receipt();
    receipt.merged_at_utc_unix_seconds = None;

    let result = observe_receipt(&merge_gated_run(), &receipt);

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

    let result = observe_receipt(&merge_gated_run(), &receipt);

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

    let result = observe_receipt(&merge_gated_run(), &receipt);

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

    let result = observe_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(result.failure.unwrap().code, LoopError::MergeHeadDrift);
}

#[test]
fn target_branch_not_containing_merge_remains_merge_gated() {
    let mut receipt = valid_merge_receipt();
    receipt.target_branch_contains_merge = false;

    let result = observe_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(result.merge_receipt.is_none());
}

#[test]
fn incomplete_ci_remains_merge_gated() {
    let mut receipt = valid_merge_receipt();
    receipt.ci_completed = false;

    let result = observe_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(result.merge_receipt.is_none());
}

#[test]
fn failed_ci_blocks_merge() {
    let mut receipt = valid_merge_receipt();
    receipt.ci_success = false;

    let result = observe_receipt(&merge_gated_run(), &receipt);

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(result.failure.unwrap().code, LoopError::MergeCiFailed);
}

fn valid_session_ops() -> MemorySessionOpsReadPort {
    MemorySessionOpsReadPort {
        work_item: Some(SessionOpsWorkItem {
            work_item_id: "wi-001".to_owned(),
            status: "eligible".to_owned(),
            updated_at: "2026-11-30T10:00:00Z".to_owned(),
        }),
        sessions: vec![SessionOpsSessionLink {
            session_id: "session-implementer".to_owned(),
            work_item_id: "wi-001".to_owned(),
        }],
        context: Some(SessionOpsContext {
            session_id: "session-implementer".to_owned(),
            context: "approved loop context".to_owned(),
        }),
        ..MemorySessionOpsReadPort::default()
    }
}

fn execute_with_read_side(
    port: &mut impl SessionOpsReadPort,
    receipt: Option<&MergeReceipt>,
) -> Result<ai_memory_adapter::loop_closure::LoopRun, LoopError> {
    let input = valid_input();
    let gate = research::skip_research_gate(
        &input.work_item_id,
        "oahcom/ai-memory-adapter",
        &input.base_sha,
        &closure_scope_digest(&input),
    );
    run_dry_run_with_read_side_and_research(
        &input,
        &authority(),
        &FakeRemote::default(),
        port,
        "main",
        receipt,
        Some(&gate),
        "oahcom/ai-memory-adapter",
    )
}

#[test]
fn session_ops_read_port_records_all_four_read_operations_and_second_read() {
    let mut port = valid_session_ops();

    let result = execute_with_read_side(&mut port, Some(&valid_merge_receipt())).unwrap();

    assert_eq!(result.terminal_state, LoopState::Merged);
    assert_eq!(port.call_count(), 5);
    assert!(matches!(
        port.calls[0],
        ai_memory_adapter::loop_closure::SessionOpsCall::WorkItemGet(_)
    ));
    assert_eq!(
        port.calls[1],
        ai_memory_adapter::loop_closure::SessionOpsCall::WorkItemList
    );
    assert!(matches!(
        port.calls[2],
        ai_memory_adapter::loop_closure::SessionOpsCall::SessionList(_)
    ));
    assert!(matches!(
        port.calls[3],
        ai_memory_adapter::loop_closure::SessionOpsCall::SessionContext(_, _)
    ));
    assert!(matches!(
        port.calls[4],
        ai_memory_adapter::loop_closure::SessionOpsCall::WorkItemGet(_)
    ));
}

#[test]
fn every_session_ops_error_code_is_preserved_by_the_loop_mapping() {
    let codes = [
        SessionOpsErrorCode::Unauthenticated,
        SessionOpsErrorCode::PermissionDenied,
        SessionOpsErrorCode::ResourceExhausted,
        SessionOpsErrorCode::Timeout,
        SessionOpsErrorCode::Internal,
        SessionOpsErrorCode::InvalidArgument,
        SessionOpsErrorCode::NotFound,
        SessionOpsErrorCode::Conflict,
        SessionOpsErrorCode::QuarantinedSession,
        SessionOpsErrorCode::DependencyUnavailable,
    ];

    for code in codes {
        let mut port = valid_session_ops();
        port.failure = Some(code);

        let result = execute_with_read_side(&mut port, Some(&valid_merge_receipt())).unwrap();

        assert_eq!(result.terminal_state, LoopState::Blocked);
        assert_eq!(
            result.failure.unwrap().code,
            LoopError::SessionOpsFailure(code)
        );
        assert!(result.broker_plan.is_none());
        assert!(result.merge_receipt.is_none());
    }
}

#[test]
fn session_ops_read_failure_blocks_and_does_not_retain_a_broker_plan() {
    let mut port = valid_session_ops();
    port.failure = Some(SessionOpsErrorCode::PermissionDenied);

    let result = execute_with_read_side(&mut port, Some(&valid_merge_receipt())).unwrap();

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.unwrap().code,
        LoopError::SessionOpsFailure(SessionOpsErrorCode::PermissionDenied)
    );
    assert!(result.broker_plan.is_none());
    assert!(result.merge_receipt.is_none());
}

#[test]
fn session_ops_work_item_identity_mismatch_blocks_before_dry_run() {
    let mut port = valid_session_ops();
    port.work_item.as_mut().unwrap().work_item_id = "wi-other".to_owned();

    let result = execute_with_read_side(&mut port, Some(&valid_merge_receipt())).unwrap();

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.unwrap().code,
        LoopError::SessionOpsWorkItemMismatch
    );
    assert!(result.broker_plan.is_none());
}

#[test]
fn session_ops_missing_linked_session_blocks_before_dry_run() {
    let mut port = valid_session_ops();
    port.sessions.clear();

    let result = execute_with_read_side(&mut port, Some(&valid_merge_receipt())).unwrap();

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.unwrap().code,
        LoopError::SessionOpsNoLinkedSession
    );
    assert!(result.broker_plan.is_none());
}

#[test]
fn session_ops_context_must_match_the_linked_session() {
    let mut port = valid_session_ops();
    port.context.as_mut().unwrap().session_id = "session-other".to_owned();

    let result = execute_with_read_side(&mut port, Some(&valid_merge_receipt())).unwrap();

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.unwrap().code,
        LoopError::SessionOpsInvalidEvidence
    );
    assert!(result.broker_plan.is_none());
}

struct ChangingWorkItemPort {
    inner: MemorySessionOpsReadPort,
    get_count: usize,
}

impl SessionOpsReadPort for ChangingWorkItemPort {
    fn work_item_get(
        &mut self,
        work_item_id: &str,
    ) -> Result<SessionOpsWorkItem, SessionOpsErrorCode> {
        self.get_count += 1;

        let mut item = self.inner.work_item_get(work_item_id)?;

        if self.get_count == 2 {
            item.updated_at = "2026-11-30T10:01:00Z".to_owned();
        }

        Ok(item)
    }

    fn work_item_list(
        &mut self,
        status: Option<&str>,
        page_size: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Vec<SessionOpsWorkItem>, SessionOpsErrorCode> {
        self.inner.work_item_list(status, page_size, cursor)
    }

    fn session_list(
        &mut self,
        work_item_id: &str,
        include_unlinked: bool,
        page_size: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Vec<SessionOpsSessionLink>, SessionOpsErrorCode> {
        self.inner
            .session_list(work_item_id, include_unlinked, page_size, cursor)
    }

    fn session_context(
        &mut self,
        session_id: &str,
        query: &str,
        limit: Option<u32>,
    ) -> Result<SessionOpsContext, SessionOpsErrorCode> {
        self.inner.session_context(session_id, query, limit)
    }
}

#[test]
fn second_work_item_read_detects_authority_change_and_clears_plan() {
    let mut port = ChangingWorkItemPort {
        inner: valid_session_ops(),
        get_count: 0,
    };

    let input = valid_input();
    let gate = research::skip_research_gate(
        &input.work_item_id,
        "oahcom/ai-memory-adapter",
        &input.base_sha,
        &closure_scope_digest(&input),
    );
    let result = run_dry_run_with_read_side_and_research(
        &input,
        &authority(),
        &FakeRemote::default(),
        &mut port,
        "main",
        Some(&valid_merge_receipt()),
        Some(&gate),
        "oahcom/ai-memory-adapter",
    )
    .unwrap();

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.unwrap().code,
        LoopError::SessionOpsAuthorityChanged
    );
    assert!(result.broker_plan.is_none());
    assert!(result.merge_receipt.is_none());
}

#[test]
fn absent_merge_receipt_remains_merge_gated_without_claiming_merged() {
    let input = valid_input();
    let mut port = valid_session_ops();

    let result = run_dry_run_with_read_side(
        &input,
        &authority(),
        &FakeRemote::default(),
        &mut port,
        "main",
        None,
    )
    .unwrap();

    assert_eq!(result.terminal_state, LoopState::MergeGated);
    assert!(result.failure.is_none());
    assert!(!result.merge_observed());
    assert_eq!(port.call_count(), 5);
}

#[test]
fn valid_existing_merge_receipt_reaches_merged_through_read_side() {
    let mut port = valid_session_ops();

    let result = execute_with_read_side(&mut port, Some(&valid_merge_receipt())).unwrap();

    assert_eq!(result.terminal_state, LoopState::Merged);
    assert!(result.failure.is_none());
    assert!(result.merge_observed());
    assert_eq!(
        result.merge_receipt.unwrap().merge_commit_sha.as_deref(),
        Some("merge-123")
    );
}

#[test]
fn contradictory_receipt_keeps_the_original_hash_eight_error() {
    let mut port = valid_session_ops();
    let mut receipt = valid_merge_receipt();
    receipt.merge_commit_tree_sha = Some("wrong-tree".to_owned());

    let result = execute_with_read_side(&mut port, Some(&receipt)).unwrap();

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(result.failure.unwrap().code, LoopError::MergeTreeMismatch);
    assert!(result.broker_plan.is_none());
    assert!(result.merge_receipt.is_none());
}

#[test]
fn incomplete_ci_or_unconfirmed_ancestry_returns_incomplete() {
    let mut ci_port = valid_session_ops();
    let mut ci_receipt = valid_merge_receipt();
    ci_receipt.ci_completed = false;

    let ci_result = execute_with_read_side(&mut ci_port, Some(&ci_receipt));

    assert_eq!(ci_result, Err(LoopError::MergeReceiptIncomplete));

    let mut ancestry_port = valid_session_ops();
    let mut ancestry_receipt = valid_merge_receipt();
    ancestry_receipt.target_branch_contains_merge = false;

    let ancestry_result = execute_with_read_side(&mut ancestry_port, Some(&ancestry_receipt));

    assert_eq!(ancestry_result, Err(LoopError::MergeReceiptIncomplete));
}

#[test]
fn configured_target_branch_is_checked_before_receipt_observation() {
    let mut port = valid_session_ops();

    let input = valid_input();
    let gate = research::skip_research_gate(
        &input.work_item_id,
        "oahcom/ai-memory-adapter",
        &input.base_sha,
        &closure_scope_digest(&input),
    );
    let result = run_dry_run_with_read_side_and_research(
        &input,
        &authority(),
        &FakeRemote::default(),
        &mut port,
        "release",
        Some(&valid_merge_receipt()),
        Some(&gate),
        "oahcom/ai-memory-adapter",
    )
    .unwrap();

    assert_eq!(result.terminal_state, LoopState::Blocked);
    assert_eq!(
        result.failure.unwrap().code,
        LoopError::MergeTargetBranchMismatch
    );
    assert!(result.broker_plan.is_none());
}

#[test]
fn read_side_execution_never_calls_fake_remote_publication_methods() {
    let mut port = valid_session_ops();
    let remote = FakeRemote::default();

    let input = valid_input();
    let gate = research::skip_research_gate(
        &input.work_item_id,
        "oahcom/ai-memory-adapter",
        &input.base_sha,
        &closure_scope_digest(&input),
    );
    let result = run_dry_run_with_read_side_and_research(
        &input,
        &authority(),
        &remote,
        &mut port,
        "main",
        Some(&valid_merge_receipt()),
        Some(&gate),
        "oahcom/ai-memory-adapter",
    )
    .unwrap();

    assert_eq!(result.terminal_state, LoopState::Merged);
    assert_eq!(remote.total_calls(), 0);
    assert_eq!(remote.push_calls, 0);
    assert_eq!(remote.pull_request_calls, 0);
    assert_eq!(remote.merge_calls, 0);
}
