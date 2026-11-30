//! Deterministic loop-closure FSM and dry-run executor.
//!
//! # Implemented
//!
//! - A separate eight-state loop lifecycle.
//! - Immutable work-item, revision, prompt, base SHA and path bindings.
//! - Per-step authoritative HEAD comparison.
//! - SHA-bound independent review validation.
//! - Broker-only merge-gate authorization through `plan_with_ports`.
//! - Stable broker rejection mapping.
//! - Deterministic artifacts and injectable logical time.
//! - An inert fake-remote boundary for proving zero publication calls.
//!
//! # Not implemented
//!
//! - GitHub API access or webhook ingestion.
//! - LLM execution or implementation generation.
//! - Actual CI execution.
//! - Independent reviewer authentication.
//! - Durable distributed fencing or transactional storage.
//! - Git push, pull-request updates or merging.
//! - Production MCP integration.
//!
//! `LoopState` is deliberately independent of `ProcessingState`.
//! The latter remains the broker's work-item eligibility vocabulary.
//!
//! FNV-1a digests are correlation identifiers, not cryptographic
//! authentication or integrity proofs.

use crate::loop_driver::ProcessingState;
use crate::loop_driver::Role;
use crate::sandbox_broker::{
    plan_with_ports, record_approved_plan, AuthoritySnapshot, BrokerErrorCode, BrokerPortError,
    MemoryGitHubPort, MemoryWorkItemPort, PublishAction, PublishDecision, PublishPlan,
    PublishRequest,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The lifecycle of one bounded repository loop.
///
/// This type must not be substituted for `ProcessingState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LoopState {
    Intake,
    SpecFrozen,
    Implementing,
    CiVerifying,
    IndependentReview,
    BoundedFix,
    MergeGated,
    Merged,
    Blocked,
}

/// Stable identifiers for loop artifacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    IntakeAccepted,
    SpecificationFrozen,
    ImplementationRecorded,
    CiVerificationRecorded,
    IndependentReviewRecorded,
    BoundedFixRecorded,
    BrokerPlanApproved,
}

/// A deterministic artifact bound to one exact repository HEAD.
///
/// `payload` is canonicalized by the deterministic serialization of
/// the enclosing artifact structure. Consumers must not interpret the
/// FNV-1a digest as a cryptographic signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopArtifact {
    pub sequence: u32,
    pub kind: ArtifactKind,
    pub state: LoopState,
    pub work_item_id: String,
    pub target_revision: String,
    pub approved_prompt_digest: String,
    pub base_sha: String,
    pub head_sha: String,
    pub payload: String,
}

/// The independent review evidence supplied to the loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewEvidence {
    pub reviewer_id: String,
    pub reviewer_session_id: String,
    pub implementer_id: String,
    pub implementer_session_id: String,
    pub reviewed_head_sha: Option<String>,
    pub approved: bool,
}

/// Immutable loop input.
///
/// All values which would otherwise depend on wall-clock time or random
/// generation are supplied by the caller. This makes repeated executions
/// with identical input byte-deterministic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopInput {
    pub work_item_id: String,
    pub target_revision: String,
    pub approved_prompt_digest: String,
    pub base_sha: String,
    pub head_sha: String,
    pub allowed_paths: Vec<String>,
    pub changed_paths: Vec<String>,
    pub role: Role,
    pub implementer_id: String,
    pub implementer_session_id: String,
    pub worker_id: String,
    pub fencing_token: u64,
    pub lease_expires_at: i64,
    pub now: i64,
    pub idempotency_key: String,
    pub owner_approved: bool,
    pub specification_frozen: bool,
    pub implementation_recorded: bool,
    pub ci_passed: bool,
    pub review: Option<ReviewEvidence>,
    pub bounded_fix_recorded: bool,
}

/// The authoritative repository snapshot supplied to the executor.
///
/// Every transition checks the caller's observed HEAD against this value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadAuthority {
    pub head_sha: String,
}

/// Stable failure codes for the loop lifecycle.
///
/// Broker failures are represented by their original broker code in
/// `BrokerRejected`, rather than being silently collapsed.
#[derive(Debug, Error, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoopError {
    #[error("required loop identifier is empty")]
    EmptyIdentifier,

    #[error("allowed path set is empty")]
    EmptyAllowedPaths,

    #[error("changed path set is empty")]
    EmptyChangedPaths,

    #[error("observed HEAD differs from authoritative HEAD")]
    HeadDrift,

    #[error("specification has not been frozen")]
    SpecificationNotFrozen,

    #[error("implementation has not been recorded")]
    ImplementationMissing,

    #[error("CI verification did not pass")]
    CiFailed,

    #[error("independent review evidence is missing")]
    ReviewMissing,

    #[error("review evidence does not bind the authoritative HEAD")]
    ReviewHeadMismatch,

    #[error("review evidence does not identify an independent reviewer")]
    ReviewerNotIndependent,

    #[error("review did not approve the change")]
    ReviewNotApproved,

    #[error("bounded-fix evidence is missing")]
    BoundedFixMissing,

    #[error("broker rejected publication plan: {0:?}")]
    BrokerRejected(BrokerErrorCode),

    #[error("broker port operation failed")]
    BrokerPortFailure,

    #[error("deterministic serialization failed")]
    SerializationFailure,
}

/// A stable explanation of the state reached by the executor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopFailure {
    pub code: LoopError,
    pub blocked_at: LoopState,
}

/// A fake remote which counts attempted publication operations.
///
/// The dry-run executor never calls these methods. They exist as an
/// explicit testable boundary, not as a GitHub client.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FakeRemote {
    pub push_calls: u64,
    pub pull_request_calls: u64,
    pub merge_calls: u64,
}

impl FakeRemote {
    /// Returns the total number of remote publication attempts.
    pub fn total_calls(&self) -> u64 {
        self.push_calls + self.pull_request_calls + self.merge_calls
    }
}

/// The deterministic result of one loop execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopRun {
    pub work_item_id: String,
    pub target_revision: String,
    pub approved_prompt_digest: String,
    pub base_sha: String,
    pub head_sha: String,
    pub initial_state: LoopState,
    pub terminal_state: LoopState,
    pub failure: Option<LoopFailure>,
    pub artifacts: Vec<LoopArtifact>,
    pub broker_plan: Option<PublishPlan>,
    pub autonomous_publication: bool,
}

impl LoopRun {
    /// Serializes the complete result into deterministic JSON bytes.
    pub fn deterministic_bytes(&self) -> Result<Vec<u8>, LoopError> {
        serde_json::to_vec(self).map_err(|_| LoopError::SerializationFailure)
    }

    /// Returns whether the run reached the broker-authorized merge gate.
    pub fn merge_gate_authorized(&self) -> bool {
        self.terminal_state == LoopState::MergeGated
            && self.broker_plan.is_some()
            && self.failure.is_none()
    }

    /// Returns whether the loop stopped in a fail-closed state.
    pub fn is_blocked(&self) -> bool {
        self.terminal_state == LoopState::Blocked
    }
}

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
    }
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
/// `MERGED` is intentionally unreachable in this implementation:
/// the broker authorizes an inert plan but does not perform publication.
///
/// The supplied role is retained as input provenance. It does not grant
/// the executor permission to impersonate an owner or reviewer.
pub fn run_dry_run(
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

    let mut github = MemoryGitHubPort::default();

    let decision = match plan_with_ports(&request, &work_items, &github, input.now) {
        Ok(decision) => decision,
        Err(
            BrokerPortError::StorageUnavailable
            | BrokerPortError::NotFound
            | BrokerPortError::FencingTokenExhausted,
        ) => {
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

    if record_approved_plan(&PublishDecision::Approved(plan.clone()), &mut github).is_err() {
        return Ok(blocked(
            input,
            artifacts,
            LoopState::MergeGated,
            LoopError::BrokerPortFailure,
        ));
    }

    // The fake remote is deliberately not invoked. A plan is not a
    // publication operation.
    let _ = remote;

    artifacts.push(artifact(
        input,
        6,
        ArtifactKind::BrokerPlanApproved,
        LoopState::MergeGated,
        "broker_fencing_plan_approved_inert",
    ));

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
        broker_plan: Some(plan),
        autonomous_publication: false,
    })
}

/// Maps every broker rejection code into the FSM's stable rejection form.
///
/// Exposed for exhaustive mapping tests and downstream audit consumers.
pub fn map_broker_rejection(code: BrokerErrorCode) -> LoopError {
    broker_error_mapping(code)
}
