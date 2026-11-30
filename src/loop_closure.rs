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
    MergeReceiptObserved,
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

/// An immutable, explicitly injected observation of an external merge.
///
/// The two target-branch observations must agree with each other and with
/// the expected branch supplied independently by the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeReceipt {
    pub observed: bool,
    pub merge_commit_sha: String,
    pub merged_at: i64,
    pub target_branch: String,
    pub observed_target_branch: String,
    pub expected_target_branch: String,
    pub merged_head_sha: String,
}

/// Stable error codes returned by the read-only session_ops boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SessionOpsErrorCode {
    Unauthenticated,
    PermissionDenied,
    ResourceExhausted,
    Timeout,
    Internal,
    InvalidArgument,
    NotFound,
    Conflict,
    QuarantinedSession,
    DependencyUnavailable,
}

/// Minimal work-item data required for read-side identity and drift checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionOpsWorkItem {
    pub work_item_id: String,
    pub status: String,
    pub updated_at: String,
}

/// Minimal session association returned by session.list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionOpsSessionLink {
    pub session_id: String,
    pub work_item_id: String,
}

/// Minimal context returned by session.context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionOpsContext {
    pub session_id: String,
    pub context: String,
}

/// Observable calls made through the read-only port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionOpsCall {
    WorkItemGet(String),
    WorkItemList,
    SessionList(String),
    SessionContext(String, String),
}

/// Read-only session_ops boundary.
///
/// No write or association-mutation operation is expressible through this
/// trait. Production adapters must implement only these four operations.
///
/// Write operations are intentionally absent:
///
/// ```compile_fail
/// use ai_memory_adapter::loop_closure::SessionOpsReadPort;
///
/// fn forbidden(port: &mut dyn SessionOpsReadPort) {
///     let _ = port.work_item_update("wi_123", "completed");
/// }
/// ```
pub trait SessionOpsReadPort {
    fn work_item_get(
        &mut self,
        work_item_id: &str,
    ) -> Result<SessionOpsWorkItem, SessionOpsErrorCode>;

    fn work_item_list(
        &mut self,
        status: Option<&str>,
        page_size: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Vec<SessionOpsWorkItem>, SessionOpsErrorCode>;

    fn session_list(
        &mut self,
        work_item_id: &str,
        include_unlinked: bool,
        page_size: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Vec<SessionOpsSessionLink>, SessionOpsErrorCode>;

    fn session_context(
        &mut self,
        session_id: &str,
        query: &str,
        limit: Option<u32>,
    ) -> Result<SessionOpsContext, SessionOpsErrorCode>;
}

/// Deterministic in-memory implementation of the read-only port.
///
/// The fake exposes call order and counts but has no write-side methods.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MemorySessionOpsReadPort {
    pub work_item: Option<SessionOpsWorkItem>,
    pub sessions: Vec<SessionOpsSessionLink>,
    pub context: Option<SessionOpsContext>,
    pub failure: Option<SessionOpsErrorCode>,
    pub calls: Vec<SessionOpsCall>,
}

impl MemorySessionOpsReadPort {
    pub fn call_count(&self) -> usize {
        self.calls.len()
    }
}

impl SessionOpsReadPort for MemorySessionOpsReadPort {
    fn work_item_get(
        &mut self,
        work_item_id: &str,
    ) -> Result<SessionOpsWorkItem, SessionOpsErrorCode> {
        self.calls
            .push(SessionOpsCall::WorkItemGet(work_item_id.to_owned()));
        if let Some(error) = self.failure {
            return Err(error);
        }
        self.work_item.clone().ok_or(SessionOpsErrorCode::NotFound)
    }

    fn work_item_list(
        &mut self,
        _status: Option<&str>,
        _page_size: Option<u32>,
        _cursor: Option<&str>,
    ) -> Result<Vec<SessionOpsWorkItem>, SessionOpsErrorCode> {
        self.calls.push(SessionOpsCall::WorkItemList);
        if let Some(error) = self.failure {
            return Err(error);
        }
        Ok(self.work_item.clone().into_iter().collect())
    }

    fn session_list(
        &mut self,
        work_item_id: &str,
        _include_unlinked: bool,
        _page_size: Option<u32>,
        _cursor: Option<&str>,
    ) -> Result<Vec<SessionOpsSessionLink>, SessionOpsErrorCode> {
        self.calls
            .push(SessionOpsCall::SessionList(work_item_id.to_owned()));
        if let Some(error) = self.failure {
            return Err(error);
        }
        Ok(self.sessions.clone())
    }

    fn session_context(
        &mut self,
        session_id: &str,
        query: &str,
        _limit: Option<u32>,
    ) -> Result<SessionOpsContext, SessionOpsErrorCode> {
        self.calls.push(SessionOpsCall::SessionContext(
            session_id.to_owned(),
            query.to_owned(),
        ));
        if let Some(error) = self.failure {
            return Err(error);
        }
        self.context.clone().ok_or(SessionOpsErrorCode::NotFound)
    }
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

    #[error("merge receipt is incomplete or has not been observed")]
    MergeReceiptIncomplete,

    #[error("merge receipt target branch does not match the expected branch")]
    MergeReceiptTargetBranchMismatch,

    #[error("merge receipt contains contradictory observations")]
    MergeReceiptInconsistent,

    #[error("merge receipt head differs from authoritative HEAD")]
    MergeReceiptHeadMismatch,

    #[error("merge receipt contains an invalid required field")]
    MergeReceiptInvalid,

    #[error("session_ops returned an error: {0:?}")]
    SessionOpsFailure(SessionOpsErrorCode),

    #[error("session_ops returned a mismatched work-item identity")]
    SessionOpsWorkItemMismatch,

    #[error("session_ops returned changed work-item authority")]
    SessionOpsAuthorityChanged,

    #[error("session_ops returned no linked session")]
    SessionOpsNoLinkedSession,

    #[error("session_ops returned invalid session evidence")]
    SessionOpsInvalidEvidence,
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

fn fail_read_side(mut result: LoopRun, state: LoopState, error: LoopError) -> LoopRun {
    result.terminal_state = LoopState::Blocked;
    result.failure = Some(LoopFailure {
        code: error,
        blocked_at: state,
    });
    result.broker_plan = None;
    result
}

fn incomplete_merge_receipt(mut result: LoopRun) -> LoopRun {
    result.failure = Some(LoopFailure {
        code: LoopError::MergeReceiptIncomplete,
        blocked_at: LoopState::MergeGated,
    });
    result
}

fn validate_merge_receipt(
    receipt: &MergeReceipt,
    expected_target_branch: &str,
    authority: &HeadAuthority,
) -> Result<(), LoopError> {
    if !receipt.observed {
        return Err(LoopError::MergeReceiptIncomplete);
    }

    if receipt.expected_target_branch != expected_target_branch {
        return Err(LoopError::MergeReceiptTargetBranchMismatch);
    }

    if receipt.target_branch != receipt.observed_target_branch {
        return Err(LoopError::MergeReceiptInconsistent);
    }

    if receipt.target_branch != expected_target_branch {
        return Err(LoopError::MergeReceiptTargetBranchMismatch);
    }

    if receipt.merged_head_sha != authority.head_sha {
        return Err(LoopError::MergeReceiptHeadMismatch);
    }

    if !non_empty(&receipt.merge_commit_sha)
        || !non_empty(&receipt.target_branch)
        || !non_empty(&receipt.observed_target_branch)
        || !non_empty(&receipt.expected_target_branch)
        || !non_empty(&receipt.merged_head_sha)
        || receipt.merged_at <= 0
    {
        return Err(LoopError::MergeReceiptInvalid);
    }

    Ok(())
}

fn session_ops_error(error: SessionOpsErrorCode) -> LoopError {
    LoopError::SessionOpsFailure(error)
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

/// Executes the deterministic loop and observes session_ops through a
/// read-only port. This function performs no publication operation.
///
/// A missing merge receipt remains at MERGE_GATED and is reported as
/// INCOMPLETE. A contradictory receipt or failed read terminates BLOCKED.
pub fn run_dry_run_with_read_side(
    input: &LoopInput,
    authority: &HeadAuthority,
    remote: &FakeRemote,
    read_port: &mut dyn SessionOpsReadPort,
    expected_target_branch: &str,
    receipt: Option<&MergeReceipt>,
) -> Result<LoopRun, LoopError> {
    validate_input(input)?;

    let initial_work_item = match read_port.work_item_get(&input.work_item_id) {
        Ok(item) => item,
        Err(error) => {
            return Ok(blocked(
                input,
                Vec::new(),
                LoopState::Intake,
                session_ops_error(error),
            ));
        }
    };

    if initial_work_item.work_item_id != input.work_item_id {
        return Ok(blocked(
            input,
            Vec::new(),
            LoopState::Intake,
            LoopError::SessionOpsWorkItemMismatch,
        ));
    }

    if !non_empty(&initial_work_item.status) || !non_empty(&initial_work_item.updated_at) {
        return Ok(blocked(
            input,
            Vec::new(),
            LoopState::Intake,
            LoopError::SessionOpsInvalidEvidence,
        ));
    }

    let sessions = match read_port.session_list(&input.work_item_id, false, Some(100), None) {
        Ok(sessions) => sessions,
        Err(error) => {
            return Ok(blocked(
                input,
                Vec::new(),
                LoopState::Intake,
                session_ops_error(error),
            ));
        }
    };

    if sessions.iter().any(|session| {
        session.work_item_id != input.work_item_id || !non_empty(&session.session_id)
    }) {
        return Ok(blocked(
            input,
            Vec::new(),
            LoopState::Intake,
            LoopError::SessionOpsInvalidEvidence,
        ));
    }

    let session = match sessions.first() {
        Some(session) => session,
        None => {
            return Ok(blocked(
                input,
                Vec::new(),
                LoopState::Intake,
                LoopError::SessionOpsNoLinkedSession,
            ));
        }
    };

    if !input.specification_frozen {
        return run_dry_run(input, authority, remote);
    }

    let intake_artifact = artifact(
        input,
        0,
        ArtifactKind::IntakeAccepted,
        LoopState::Intake,
        "work_item_binding_validated",
    );

    let specification_context = match read_port.session_context(
        &session.session_id,
        "approved specification context",
        Some(20),
    ) {
        Ok(context) => context,
        Err(error) => {
            return Ok(blocked(
                input,
                vec![intake_artifact],
                LoopState::SpecFrozen,
                session_ops_error(error),
            ));
        }
    };

    if specification_context.session_id != session.session_id
        || !non_empty(&specification_context.context)
    {
        return Ok(blocked(
            input,
            vec![intake_artifact],
            LoopState::SpecFrozen,
            LoopError::SessionOpsInvalidEvidence,
        ));
    }

    if !input.implementation_recorded {
        return run_dry_run(input, authority, remote);
    }

    let implementation_prefix = vec![
        intake_artifact,
        artifact(
            input,
            1,
            ArtifactKind::SpecificationFrozen,
            LoopState::SpecFrozen,
            "specification_frozen",
        ),
    ];

    let implementation_context = match read_port.session_context(
        &session.session_id,
        "approved implementation context",
        Some(20),
    ) {
        Ok(context) => context,
        Err(error) => {
            return Ok(blocked(
                input,
                implementation_prefix,
                LoopState::Implementing,
                session_ops_error(error),
            ));
        }
    };

    if implementation_context.session_id != session.session_id
        || !non_empty(&implementation_context.context)
    {
        return Ok(blocked(
            input,
            implementation_prefix,
            LoopState::Implementing,
            LoopError::SessionOpsInvalidEvidence,
        ));
    }

    let mut result = run_dry_run(input, authority, remote)?;

    if result.terminal_state != LoopState::MergeGated {
        return Ok(result);
    }

    if !non_empty(expected_target_branch) {
        return Ok(fail_read_side(
            result,
            LoopState::MergeGated,
            LoopError::MergeReceiptInvalid,
        ));
    }

    let final_work_item = match read_port.work_item_get(&input.work_item_id) {
        Ok(item) => item,
        Err(error) => {
            return Ok(fail_read_side(
                result,
                LoopState::MergeGated,
                session_ops_error(error),
            ));
        }
    };

    if final_work_item.work_item_id != initial_work_item.work_item_id {
        return Ok(fail_read_side(
            result,
            LoopState::MergeGated,
            LoopError::SessionOpsWorkItemMismatch,
        ));
    }

    if final_work_item != initial_work_item {
        return Ok(fail_read_side(
            result,
            LoopState::MergeGated,
            LoopError::SessionOpsAuthorityChanged,
        ));
    }

    let receipt = match receipt {
        Some(receipt) => receipt,
        None => return Ok(incomplete_merge_receipt(result)),
    };

    if let Err(error) = validate_merge_receipt(receipt, expected_target_branch, authority) {
        if error == LoopError::MergeReceiptIncomplete {
            return Ok(incomplete_merge_receipt(result));
        }
        return Ok(fail_read_side(result, LoopState::MergeGated, error));
    }

    let payload = serde_json::to_string(receipt).map_err(|_| LoopError::SerializationFailure)?;
    result.artifacts.push(artifact(
        input,
        7,
        ArtifactKind::MergeReceiptObserved,
        LoopState::Merged,
        &payload,
    ));
    result.terminal_state = LoopState::Merged;
    result.failure = None;

    Ok(result)
}

/// Maps every broker rejection code into the FSM's stable rejection form.
///
/// Exposed for exhaustive mapping tests and downstream audit consumers.
pub fn map_broker_rejection(code: BrokerErrorCode) -> LoopError {
    broker_error_mapping(code)
}
