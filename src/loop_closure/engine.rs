use super::*;
use crate::loop_driver::{validate_research_gate, ProcessingState, ResearchGateArtifact};
use crate::sandbox_broker::{
    plan_with_ports, AuthoritySnapshot, BrokerErrorCode, BrokerPortError, MemoryGitHubPort,
    MemoryWorkItemPort, PublishAction, PublishDecision, PublishRequest,
};

fn non_empty(value: &str) -> bool {
    !value.trim().is_empty()
}

fn artifact(
    input: &LoopInput,
    sequence: u32,
    kind: ArtifactKind,
    state: LoopState,
    payload: &str,
) -> LoopArtifact {
    LoopArtifact {
        sequence,
        kind,
        state,
        work_item_id: input.work_item_id.clone(),
        target_revision: input.target_revision.clone(),
        approved_prompt_digest: input.approved_prompt_digest.clone(),
        base_sha: input.base_sha.clone(),
        head_sha: input.head_sha.clone(),
        payload: payload.to_owned(),
    }
}

fn validate_input(input: &LoopInput) -> Result<(), LoopError> {
    if !non_empty(&input.work_item_id)
        || !non_empty(&input.target_revision)
        || !non_empty(&input.approved_prompt_digest)
        || !non_empty(&input.base_sha)
        || !non_empty(&input.head_sha)
        || !non_empty(&input.implementer_id)
        || !non_empty(&input.implementer_session_id)
        || !non_empty(&input.worker_id)
        || !non_empty(&input.idempotency_key)
    {
        return Err(LoopError::EmptyIdentifier);
    }

    if input.allowed_paths.is_empty() {
        return Err(LoopError::EmptyAllowedPaths);
    }

    if input.changed_paths.is_empty() {
        return Err(LoopError::EmptyChangedPaths);
    }

    Ok(())
}

fn check_head(observed_head: &str, authority: &HeadAuthority) -> Result<(), LoopError> {
    if observed_head != authority.head_sha {
        return Err(LoopError::HeadDrift);
    }

    Ok(())
}

fn blocked(
    input: &LoopInput,
    artifacts: Vec<LoopArtifact>,
    state: LoopState,
    error: LoopError,
) -> LoopRun {
    LoopRun {
        work_item_id: input.work_item_id.clone(),
        target_revision: input.target_revision.clone(),
        approved_prompt_digest: input.approved_prompt_digest.clone(),
        base_sha: input.base_sha.clone(),
        head_sha: input.head_sha.clone(),
        initial_state: LoopState::Intake,
        terminal_state: LoopState::Blocked,
        failure: Some(LoopFailure {
            code: error,
            blocked_at: state,
        }),
        artifacts,
        broker_plan: None,
        autonomous_publication: false,
        merge_receipt: None,
    }
}

fn session_ops_error(code: SessionOpsErrorCode) -> LoopError {
    LoopError::SessionOpsFailure(code)
}

/// Converts an already-created run into a fail-closed read-side result.
///
/// In particular, a broker plan must not survive a read-side authority
/// failure, because the plan was created against evidence that is no
/// longer considered authoritative by this execution.
fn block_read_side(mut run: LoopRun, state: LoopState, error: LoopError) -> LoopRun {
    run.terminal_state = LoopState::Blocked;
    run.failure = Some(LoopFailure {
        code: error,
        blocked_at: state,
    });
    run.broker_plan = None;
    run.merge_receipt = None;
    run
}

/// Validates the identity and minimum completeness of a SessionOps
/// work-item observation.
fn validate_session_ops_work_item(
    item: &SessionOpsWorkItem,
    expected_work_item_id: &str,
) -> Result<(), LoopError> {
    if item.work_item_id != expected_work_item_id {
        return Err(LoopError::SessionOpsWorkItemMismatch);
    }

    if !non_empty(&item.status) || !non_empty(&item.updated_at) {
        return Err(LoopError::SessionOpsInvalidEvidence);
    }

    Ok(())
}

fn broker_error_mapping(code: BrokerErrorCode) -> LoopError {
    // Keep this exhaustive: adding a broker rejection requires an
    // explicit FSM mapping.
    LoopError::BrokerRejected(code)
}

/// Executes the loop using only deterministic in-memory ports.
///
/// `authority.head_sha` is checked before every state transition.
/// Any mismatch terminates the run in `Blocked`.
///
/// The dry run follows the broker-authorized plan through `MERGE_GATED`;
/// it never performs publication and cannot reach `MERGED`. Research
/// readiness is enforced by the explicit research-gated variants.
///
/// The supplied role is retained as input provenance. It does not grant
/// the executor permission to impersonate an owner or reviewer.
pub fn run_dry_run(
    input: &LoopInput,
    _authority: &HeadAuthority,
    _remote: &FakeRemote,
) -> Result<LoopRun, LoopError> {
    validate_input(input)?;
    run_dry_run_unchecked(input, _authority, _remote)
}

/// Research-gated variant used by production closure callers.
pub fn run_dry_run_with_research(
    input: &LoopInput,
    authority: &HeadAuthority,
    remote: &FakeRemote,
    research: Option<&ResearchGateArtifact>,
    repository: &str,
) -> Result<LoopRun, LoopError> {
    validate_input(input)?;
    let scope_digest = closure_scope_digest(input);
    if validate_research_gate(
        research,
        &input.work_item_id,
        repository,
        &input.base_sha,
        &scope_digest,
    )
    .is_err()
    {
        return Ok(blocked(
            input,
            Vec::new(),
            LoopState::Intake,
            LoopError::ResearchNotReady,
        ));
    }
    run_dry_run_unchecked(input, authority, remote)
}

pub fn closure_scope_digest(input: &LoopInput) -> String {
    closure_scope_digest_from_parts(
        &input.work_item_id,
        &input.target_revision,
        &input.approved_prompt_digest,
        &input.allowed_paths,
        &input.changed_paths,
    )
}

/// Recomputes the research scope from independently supplied path lists.
pub fn closure_scope_digest_from_parts(
    work_item_id: &str,
    target_revision: &str,
    approved_prompt_digest: &str,
    allowed_paths: &[String],
    changed_paths: &[String],
) -> String {
    use sha2::{Digest, Sha256};
    let mut allowed_paths = allowed_paths.to_vec();
    let mut changed_paths = changed_paths.to_vec();
    allowed_paths.sort();
    changed_paths.sort();
    let material = serde_json::to_vec(&(
        work_item_id,
        target_revision,
        approved_prompt_digest,
        allowed_paths,
        changed_paths,
    ))
    .expect("serializing loop scope is infallible");
    let mut hasher = Sha256::new();
    hasher.update(crate::loop_driver::RESEARCH_SCOPE_DOMAIN);
    hasher.update(material);
    format!("sha256-rg1:{}", hex::encode(hasher.finalize()))
}

fn run_dry_run_unchecked(
    input: &LoopInput,
    authority: &HeadAuthority,
    remote: &FakeRemote,
) -> Result<LoopRun, LoopError> {
    validate_input(input)?;

    let mut artifacts = Vec::new();

    let steps = [
        (LoopState::Intake, ArtifactKind::IntakeAccepted),
        (LoopState::SpecFrozen, ArtifactKind::SpecificationFrozen),
        (
            LoopState::Implementing,
            ArtifactKind::ImplementationRecorded,
        ),
        (LoopState::CiVerifying, ArtifactKind::CiVerificationRecorded),
        (
            LoopState::IndependentReview,
            ArtifactKind::IndependentReviewRecorded,
        ),
        (LoopState::BoundedFix, ArtifactKind::BoundedFixRecorded),
    ];

    for (index, (state, kind)) in steps.iter().enumerate() {
        if let Err(error) = check_head(&input.head_sha, authority) {
            return Ok(blocked(input, artifacts, *state, error));
        }

        let failure = match state {
            LoopState::Intake => None,
            LoopState::SpecFrozen => {
                if input.specification_frozen {
                    None
                } else {
                    Some(LoopError::SpecificationNotFrozen)
                }
            }
            LoopState::Implementing => {
                if input.implementation_recorded {
                    None
                } else {
                    Some(LoopError::ImplementationMissing)
                }
            }
            LoopState::CiVerifying => {
                if input.ci_passed {
                    None
                } else {
                    Some(LoopError::CiFailed)
                }
            }
            LoopState::IndependentReview => match input.review.as_ref() {
                None => Some(LoopError::ReviewMissing),
                Some(review) => {
                    if review.reviewer_id == review.implementer_id
                        || review.reviewer_session_id == review.implementer_session_id
                        || review.reviewer_id == input.implementer_id
                        || review.reviewer_session_id == input.implementer_session_id
                    {
                        Some(LoopError::ReviewerNotIndependent)
                    } else if review.reviewed_head_sha.as_deref()
                        != Some(authority.head_sha.as_str())
                    {
                        Some(LoopError::ReviewHeadMismatch)
                    } else if !review.approved {
                        Some(LoopError::ReviewNotApproved)
                    } else {
                        None
                    }
                }
            },
            LoopState::BoundedFix => {
                if input.bounded_fix_recorded {
                    None
                } else {
                    Some(LoopError::BoundedFixMissing)
                }
            }
            _ => None,
        };

        if let Some(error) = failure {
            return Ok(blocked(input, artifacts, *state, error));
        }

        let payload = match state {
            LoopState::Intake => "work_item_binding_validated",
            LoopState::SpecFrozen => "specification_frozen",
            LoopState::Implementing => "implementation_recorded",
            LoopState::CiVerifying => "ci_success",
            LoopState::IndependentReview => "independent_review_approved",
            LoopState::BoundedFix => "bounded_fix_recorded",
            _ => "invalid_state",
        };

        artifacts.push(artifact(input, index as u32, *kind, *state, payload));
    }

    if let Err(error) = check_head(&input.head_sha, authority) {
        return Ok(blocked(input, artifacts, LoopState::MergeGated, error));
    }

    // Construct the exact broker request. No alternate authorization
    // path exists in this module.
    let request = PublishRequest {
        idempotency_key: input.idempotency_key.clone(),
        work_item_id: input.work_item_id.clone(),
        worker_id: input.worker_id.clone(),
        fencing_token: input.fencing_token,
        expected_state_version: 1,
        action: PublishAction::Merge,
        base_sha: input.base_sha.clone(),
        head_sha: input.head_sha.clone(),
        work_item_state: ProcessingState::Eligible,
        prompt_digest: input.approved_prompt_digest.clone(),
        owner_approved: input.owner_approved,
        changed_paths: input.changed_paths.clone(),
    };

    let snapshot = AuthoritySnapshot {
        storage_available: true,
        work_item_id: input.work_item_id.clone(),
        state_version: 1,
        current_worker_id: input.worker_id.clone(),
        current_fencing_token: input.fencing_token,
        lease_expires_at: input.lease_expires_at,
        work_item_state: ProcessingState::Eligible,
        base_sha: input.base_sha.clone(),
        head_sha: authority.head_sha.clone(),
        prompt_digest: input.approved_prompt_digest.clone(),
        owner_approved: input.owner_approved,
        allowed_paths: input.allowed_paths.clone(),
        allowed_actions: vec![PublishAction::Merge],
        last_seen_time: input.now,
    };

    let mut work_items = MemoryWorkItemPort::default();
    work_items.insert(snapshot);

    let github = MemoryGitHubPort::default();

    let decision = match plan_with_ports(&request, &work_items, &github, input.now) {
        Ok(decision) => decision,
        Err(BrokerPortError::StorageUnavailable | BrokerPortError::NotFound) => {
            return Ok(blocked(
                input,
                artifacts,
                LoopState::MergeGated,
                LoopError::BrokerPortFailure,
            ));
        }
    };

    let plan = match decision {
        PublishDecision::Approved(plan) => plan,
        PublishDecision::Rejected(code) => {
            return Ok(blocked(
                input,
                artifacts,
                LoopState::MergeGated,
                broker_error_mapping(code),
            ));
        }
    };

    // A local precheck plan is advisory only. MA cannot authorize or dispatch
    // publication; the SO-MCP receipt consumer is the only authority boundary.
    // Keep the loop merge-gated without manufacturing a failure: a later,
    // independently verified publication receipt may still be reconciled.
    let _ = (plan, github, remote);
    Ok(LoopRun {
        work_item_id: input.work_item_id.clone(),
        target_revision: input.target_revision.clone(),
        approved_prompt_digest: input.approved_prompt_digest.clone(),
        base_sha: input.base_sha.clone(),
        head_sha: input.head_sha.clone(),
        initial_state: LoopState::Intake,
        terminal_state: LoopState::MergeGated,
        failure: None,
        artifacts,
        broker_plan: None,
        autonomous_publication: false,
        merge_receipt: None,
    })
}

/// Validates externally retrieved merge facts without performing I/O.
///
/// The caller must retrieve all fields from authoritative GitHub state.
/// This function never assumes that a broker plan means a merge occurred.
///
/// Failure policy:
/// - Missing SHA, nonexistent commit, tree mismatch, invalid timestamp,
///   target mismatch, or HEAD drift => BLOCKED.
/// - Target branch not yet containing the merge commit => MERGE_GATED.
/// - CI not yet completed => MERGE_GATED.
/// - Completed unsuccessful CI => BLOCKED.
/// - All facts consistent => MERGED.
///
/// Revalidates the research artifact against the run and independently supplied
/// path scope. The scope fingerprint itself is never accepted from run JSON.
pub fn validate_merge_receipt_research(
    run: &LoopRun,
    research: Option<&ResearchGateArtifact>,
    repository: &str,
    allowed_paths: &[String],
    changed_paths: &[String],
) -> Result<(), LoopError> {
    let scope_digest = closure_scope_digest_from_parts(
        &run.work_item_id,
        &run.target_revision,
        &run.approved_prompt_digest,
        allowed_paths,
        changed_paths,
    );
    validate_research_gate(
        research,
        &run.work_item_id,
        repository,
        &run.base_sha,
        &scope_digest,
    )
    .map(|_| ())
    .map_err(|_| LoopError::ResearchNotReady)
}

/// Validates the research artifact against independently supplied scope before
/// allowing externally observed merge facts to close a run.
pub fn observe_merge_receipt_with_research(
    run: &LoopRun,
    receipt: &MergeReceipt,
    research: Option<&ResearchGateArtifact>,
    repository: &str,
    allowed_paths: &[String],
    changed_paths: &[String],
) -> LoopRun {
    let scope_digest = closure_scope_digest_from_parts(
        &run.work_item_id,
        &run.target_revision,
        &run.approved_prompt_digest,
        allowed_paths,
        changed_paths,
    );
    if validate_research_gate(
        research,
        &run.work_item_id,
        repository,
        &run.base_sha,
        &scope_digest,
    )
    .is_err()
    {
        let mut blocked = run.clone();
        blocked.terminal_state = LoopState::Blocked;
        blocked.failure = Some(LoopFailure {
            code: LoopError::ResearchNotReady,
            blocked_at: LoopState::MergeGated,
        });
        blocked.merge_receipt = None;
        return blocked;
    }
    observe_merge_receipt_unchecked(run, receipt)
}

fn observe_merge_receipt_unchecked(run: &LoopRun, receipt: &MergeReceipt) -> LoopRun {
    let mut result = run.clone();

    let fail = |result: &mut LoopRun, error: LoopError| {
        result.terminal_state = LoopState::Blocked;
        result.failure = Some(LoopFailure {
            code: error,
            blocked_at: LoopState::MergeGated,
        });
        result.merge_receipt = None;
    };

    if run.terminal_state != LoopState::MergeGated || run.failure.is_some() {
        fail(&mut result, LoopError::MergeReceiptMissing);
        return result;
    }

    let merge_sha = match receipt.merge_commit_sha.as_deref() {
        Some(value) if non_empty(value) => value,
        _ => {
            fail(&mut result, LoopError::MergeCommitShaMissing);
            return result;
        }
    };

    if !receipt.merge_commit_exists || !non_empty(merge_sha) {
        fail(&mut result, LoopError::MergeCommitMissing);
        return result;
    }

    if receipt.merge_commit_tree_sha.as_deref() != Some(receipt.expected_head_tree_sha.as_str())
        || !non_empty(&receipt.expected_head_tree_sha)
    {
        fail(&mut result, LoopError::MergeTreeMismatch);
        return result;
    }

    let merged_at = match receipt.merged_at_utc_unix_seconds {
        Some(value) => value,
        None => {
            fail(&mut result, LoopError::MergeTimestampInvalid);
            return result;
        }
    };

    if receipt
        .previous_merged_at_utc_unix_seconds
        .is_some_and(|previous| merged_at <= previous)
    {
        fail(&mut result, LoopError::MergeTimestampInvalid);
        return result;
    }

    if receipt.base_ref != receipt.expected_target_branch
        || !non_empty(&receipt.expected_target_branch)
    {
        fail(&mut result, LoopError::MergeTargetBranchMismatch);
        return result;
    }

    if receipt.observed_head_sha != run.head_sha {
        fail(&mut result, LoopError::MergeHeadDrift);
        return result;
    }

    if receipt.ci_completed && !receipt.ci_success {
        fail(&mut result, LoopError::MergeCiFailed);
        return result;
    }

    if !receipt.ci_completed {
        result.terminal_state = LoopState::MergeGated;
        result.failure = None;
        result.merge_receipt = None;
        return result;
    }

    if !receipt.target_branch_contains_merge {
        result.terminal_state = LoopState::MergeGated;
        result.failure = None;
        result.merge_receipt = None;
        return result;
    }

    result.terminal_state = LoopState::Merged;
    result.failure = None;
    result.merge_receipt = Some(receipt.clone());
    result.artifacts.push(LoopArtifact {
        sequence: result.artifacts.len() as u32,
        kind: ArtifactKind::MergeReceiptObserved,
        state: LoopState::Merged,
        work_item_id: result.work_item_id.clone(),
        target_revision: result.target_revision.clone(),
        approved_prompt_digest: result.approved_prompt_digest.clone(),
        base_sha: result.base_sha.clone(),
        head_sha: result.head_sha.clone(),
        payload: format!("merge_commit_sha={merge_sha}"),
    });
    result
}

/// Maps every broker rejection code into the FSM's stable rejection form.
///
/// Exposed for exhaustive mapping tests and downstream audit consumers.
pub fn map_broker_rejection(code: BrokerErrorCode) -> LoopError {
    broker_error_mapping(code)
}

/// Executes a broker-gated dry run using read-only SessionOps observations.
///
/// The operation order is fixed:
///
/// 1. Read the work item and verify that it appears in the work-item list.
/// 2. Read its linked sessions and context for one matching session.
/// 3. Execute the existing `run_dry_run` implementation unchanged.
/// 4. Re-read the work item and reject any authority change.
/// 5. If a receipt is supplied, compare its configured target branch before
///    delegating receipt closure to the research-gated observer API.
///
/// This function never invokes a SessionOps mutation, Broker write method,
/// GitHub client, or `FakeRemote` publication method. Because this compatibility
/// API has no research-evidence input, a supplied receipt is rejected with
/// `ResearchNotReady` before read-side operations; receipt reconciliation must
/// use `run_dry_run_with_read_side_and_research` instead.
///
/// A missing receipt leaves the run at `MERGE_GATED`. An incomplete receipt
/// may still return `Err(LoopError::MergeReceiptIncomplete)` when external
/// facts are pending. Neither case is a successful merge.
pub fn run_dry_run_with_read_side<P: SessionOpsReadPort>(
    input: &LoopInput,
    _authority: &HeadAuthority,
    _remote: &FakeRemote,
    _session_ops: &mut P,
    _expected_target_branch: &str,
    _receipt: Option<&MergeReceipt>,
) -> Result<LoopRun, LoopError> {
    validate_input(input)?;
    if _receipt.is_some() {
        // This compatibility entry point has no research-evidence parameter.
        // Never allow it to consume a merge receipt and close the loop without
        // an independently validated research gate.
        return Ok(blocked(
            input,
            Vec::new(),
            LoopState::Intake,
            LoopError::ResearchNotReady,
        ));
    }
    run_dry_run_with_read_side_unchecked(
        input,
        _authority,
        _remote,
        _session_ops,
        _expected_target_branch,
        _receipt,
    )
}

#[allow(clippy::too_many_arguments)] // Mirrors the established read-side API plus its gate proof.
pub fn run_dry_run_with_read_side_and_research<P: SessionOpsReadPort>(
    input: &LoopInput,
    authority: &HeadAuthority,
    remote: &FakeRemote,
    session_ops: &mut P,
    expected_target_branch: &str,
    receipt: Option<&MergeReceipt>,
    research: Option<&ResearchGateArtifact>,
    repository: &str,
) -> Result<LoopRun, LoopError> {
    validate_input(input)?;
    if validate_research_gate(
        research,
        &input.work_item_id,
        repository,
        &input.base_sha,
        &closure_scope_digest(input),
    )
    .is_err()
    {
        return Ok(blocked(
            input,
            Vec::new(),
            LoopState::Intake,
            LoopError::ResearchNotReady,
        ));
    }
    run_dry_run_with_read_side_unchecked(
        input,
        authority,
        remote,
        session_ops,
        expected_target_branch,
        receipt,
    )
}

fn run_dry_run_with_read_side_unchecked<P: SessionOpsReadPort>(
    input: &LoopInput,
    authority: &HeadAuthority,
    remote: &FakeRemote,
    session_ops: &mut P,
    expected_target_branch: &str,
    receipt: Option<&MergeReceipt>,
) -> Result<LoopRun, LoopError> {
    // Initial work-item authority read.
    let initial_item = match session_ops.work_item_get(&input.work_item_id) {
        Ok(item) => item,
        Err(code) => {
            return Ok(blocked(
                input,
                Vec::new(),
                LoopState::Intake,
                session_ops_error(code),
            ));
        }
    };

    if let Err(error) = validate_session_ops_work_item(&initial_item, &input.work_item_id) {
        return Ok(blocked(input, Vec::new(), LoopState::Intake, error));
    }

    // Cross-check the point read against the list view. The list operation
    // is read-only and is not treated as a replacement for the point read.
    let listed_items = match session_ops.work_item_list(Some(&initial_item.status), Some(100), None)
    {
        Ok(items) => items,
        Err(code) => {
            return Ok(blocked(
                input,
                Vec::new(),
                LoopState::Intake,
                session_ops_error(code),
            ));
        }
    };

    if !listed_items.iter().any(|item| item == &initial_item) {
        return Ok(blocked(
            input,
            Vec::new(),
            LoopState::Intake,
            LoopError::SessionOpsWorkItemMismatch,
        ));
    }

    // Require at least one link for this work item. Unrelated links returned
    // by an adapter are ignored rather than being used as authority.
    let session_links = match session_ops.session_list(&input.work_item_id, false, Some(100), None)
    {
        Ok(links) => links,
        Err(code) => {
            return Ok(blocked(
                input,
                Vec::new(),
                LoopState::Intake,
                session_ops_error(code),
            ));
        }
    };

    let linked_session = match session_links
        .iter()
        .find(|link| link.work_item_id == input.work_item_id && non_empty(&link.session_id))
    {
        Some(link) => link,
        None => {
            return Ok(blocked(
                input,
                Vec::new(),
                LoopState::Intake,
                LoopError::SessionOpsNoLinkedSession,
            ));
        }
    };

    let session_context =
        match session_ops.session_context(&linked_session.session_id, "loop-closure", Some(100)) {
            Ok(context) => context,
            Err(code) => {
                return Ok(blocked(
                    input,
                    Vec::new(),
                    LoopState::Intake,
                    session_ops_error(code),
                ));
            }
        };

    if session_context.session_id != linked_session.session_id
        || !non_empty(&session_context.context)
    {
        return Ok(blocked(
            input,
            Vec::new(),
            LoopState::Intake,
            LoopError::SessionOpsInvalidEvidence,
        ));
    }

    // Reuse the existing FSM and broker authorization path. No duplicate
    // transition logic is introduced here.
    let run = run_dry_run_unchecked(input, authority, remote)?;

    // A MergeGated result still requires read-side merge receipt validation.
    // The absence of a broker plan is not evidence of a completed merge and
    // must not bypass the fail-closed receipt checks below.
    if run.terminal_state != LoopState::MergeGated || run.failure.is_some() {
        return Ok(run);
    }

    // Re-read the work item after dry-run authorization. A changed status,
    // timestamp, or identity invalidates the observations used above.
    let final_item = match session_ops.work_item_get(&input.work_item_id) {
        Ok(item) => item,
        Err(code) => {
            return Ok(block_read_side(
                run,
                LoopState::MergeGated,
                session_ops_error(code),
            ));
        }
    };

    if let Err(error) = validate_session_ops_work_item(&final_item, &input.work_item_id) {
        return Ok(block_read_side(run, LoopState::MergeGated, error));
    }

    if final_item != initial_item {
        return Ok(block_read_side(
            run,
            LoopState::MergeGated,
            LoopError::SessionOpsAuthorityChanged,
        ));
    }

    let receipt = match receipt {
        Some(receipt) => receipt,
        // Without a receipt there is no closure claim to validate. Preserve
        // the dry-run's MERGE_GATED result rather than treating absence as a
        // failed execution.
        None => return Ok(run),
    };

    // The configured target is checked before invoking the #88 validator.
    // The validator remains the sole authority for receipt consistency.
    if !non_empty(expected_target_branch)
        || receipt.expected_target_branch != expected_target_branch
    {
        return Ok(block_read_side(
            run,
            LoopState::MergeGated,
            LoopError::MergeTargetBranchMismatch,
        ));
    }

    let observed = observe_merge_receipt_unchecked(&run, receipt);

    match observed.terminal_state {
        LoopState::Merged => Ok(observed),
        LoopState::Blocked => Ok(block_read_side(
            observed.clone(),
            LoopState::MergeGated,
            observed
                .failure
                .as_ref()
                .map(|failure| failure.code.clone())
                .unwrap_or(LoopError::MergeReceiptMissing),
        )),
        LoopState::MergeGated => Err(LoopError::MergeReceiptIncomplete),
        _ => Ok(block_read_side(
            observed,
            LoopState::MergeGated,
            LoopError::MergeReceiptMissing,
        )),
    }
}
