//! Deterministic, model-free event and decision orchestration.
//!
//! Digests in this sandbox implementation use FNV-1a 64-bit. They provide
//! deterministic correlation, not cryptographic authentication.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use thiserror::Error;
use uuid::Uuid;

pub const MAX_STATE_PACKET_BYTES: usize = 32 * 1024;
pub const DIGEST_PREFIX: &str = "sha256-v2";
pub const STATE_PACKET_DOMAIN: &[u8] = b"ai-memory-adapter/state-packet/v2\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventType {
    JobTerminal,
    PrCheckCompleted,
    ReviewSubmitted,
}

impl EventType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::JobTerminal => "job.terminal",
            Self::PrCheckCompleted => "pr.check_completed",
            Self::ReviewSubmitted => "review.submitted",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EventEnvelope {
    pub contract_version: String,
    pub repository_id: u64,
    pub delivery_id: String,
    pub event_type: String,
    pub entity_number: u64,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommonPayload {
    pub repository_id: u64,
    pub delivery_id: String,
    pub work_item_id: String,
    pub target_revision: String,
    pub work_category: String,
    pub approved_prompt_digest: String,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JobTerminalPayload {
    #[serde(flatten)]
    pub common: CommonPayload,
    pub job_id: String,
    pub terminal_status: TerminalStatus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TerminalStatus {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrCheckCompletedPayload {
    #[serde(flatten)]
    pub common: CommonPayload,
    pub pr_number: u64,
    pub head_sha: String,
    pub base_sha: String,
    pub conclusion: CheckConclusion,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckConclusion {
    Success,
    Failure,
    Cancelled,
    Neutral,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewSubmittedPayload {
    #[serde(flatten)]
    pub common: CommonPayload,
    pub pr_number: u64,
    pub review_id: String,
    pub review_state: ReviewState,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProcessingState {
    Discovered,
    Eligible,
    Queued,
    Leased,
    Running,
    EvidencePending,
    Completed,
    Blocked,
    RetryWait,
    DeadLetter,
    Cancelled,
    Superseded,
    Failed,
}

/// Explicit evidence required to authorize a ProcessingState transition.
///
/// These variants are evidence declarations, not cryptographic proofs. The
/// caller remains responsible for verifying the underlying authority artifact.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProcessingStateGuard {
    WorkItemValidated,
    DagDependenciesSatisfied,
    AuthoritativeLeaseIssued,
    FencingValid,
    ExecutionEvidenceSubmitted,
    EvidenceVerified,
    RetryableFailureCircuitClosed,
    BackoffElapsedTokenUpdated,
    BlockingConditionEstablished,
    RevisionSuperseded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ProcessingStateTransitionError {
    #[error("terminal processing state cannot transition")]
    TerminalState,
    #[error("processing state transition is not permitted")]
    InvalidTransition,
    #[error("processing state transition guard is not satisfied")]
    GuardNotSatisfied,
}

impl ProcessingState {
    /// Returns whether this state is terminal and cannot transition further.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed
                | Self::Blocked
                | Self::DeadLetter
                | Self::Cancelled
                | Self::Superseded
                | Self::Failed
        )
    }

    /// Validates one explicit state transition and returns the target state.
    ///
    /// This method does not mutate the source state or verify external evidence.
    /// Callers must verify the authority artifact represented by `guard` before
    /// requesting the transition.
    pub fn transition(
        &self,
        to: Self,
        guard: ProcessingStateGuard,
    ) -> Result<Self, ProcessingStateTransitionError> {
        if self.is_terminal() {
            return Err(ProcessingStateTransitionError::TerminalState);
        }

        let required_guard = match (self, &to) {
            (Self::Discovered, Self::Eligible) => ProcessingStateGuard::WorkItemValidated,
            (Self::Eligible, Self::Queued) => ProcessingStateGuard::DagDependenciesSatisfied,
            (Self::Queued, Self::Leased) => ProcessingStateGuard::AuthoritativeLeaseIssued,
            (Self::Leased, Self::Running) => ProcessingStateGuard::FencingValid,
            (Self::Running, Self::EvidencePending) => {
                ProcessingStateGuard::ExecutionEvidenceSubmitted
            }
            (Self::EvidencePending, Self::Completed) => ProcessingStateGuard::EvidenceVerified,
            (Self::Running, Self::RetryWait) => ProcessingStateGuard::RetryableFailureCircuitClosed,
            (Self::RetryWait, Self::Queued) => ProcessingStateGuard::BackoffElapsedTokenUpdated,
            (_, Self::Blocked) => ProcessingStateGuard::BlockingConditionEstablished,
            (_, Self::Superseded) => ProcessingStateGuard::RevisionSuperseded,
            _ => return Err(ProcessingStateTransitionError::InvalidTransition),
        };

        if guard != required_guard {
            return Err(ProcessingStateTransitionError::GuardNotSatisfied);
        }

        Ok(to)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedEvent {
    pub event_type: EventType,
    pub common: CommonPayload,
    pub entity_number: u64,
    pub delivery_key: String,
    pub work_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptResult {
    Accepted,
    DuplicateDelivery,
    DuplicateWork,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessingRecord {
    pub event_id: i64,
    pub request: DecisionRequest,
    pub created_at: i64,
}

#[derive(Debug, Error)]
pub enum EventStoreError {
    #[error("event store database operation failed: {0}")]
    Database(#[from] sqlx::Error),

    #[error("event store serialization failed: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("processing record does not match validated event")]
    RecordMismatch,
}

#[async_trait::async_trait]
pub trait EventStore: Send + Sync {
    async fn accept_event(
        &self,
        event: &ValidatedEvent,
        record: &ProcessingRecord,
    ) -> Result<AcceptResult, EventStoreError>;
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DriverError {
    #[error("unsupported contract version")]
    UnsupportedContract,
    #[error("unknown event type")]
    UnknownEvent,
    #[error("event payload is invalid")]
    InvalidPayload,
    #[error("event envelope and payload disagree")]
    EnvelopeMismatch,
    #[error("required identifier is empty")]
    EmptyIdentifier,
    #[error("state packet exceeds maximum size")]
    PacketTooLarge,
    #[error("decision request has expired")]
    DecisionTimeout,
    #[error("decision action is not allowed")]
    ActionNotAllowed,
    #[error("decision receipt does not match request")]
    ReceiptMismatch,
    #[error("duplicate delivery")]
    DuplicateDelivery,
    #[error("duplicate work item")]
    DuplicateWork,
}

fn non_empty(value: &str) -> bool {
    !value.trim().is_empty()
}

pub fn delivery_idempotency_key(repository_id: u64, delivery_id: &str) -> String {
    format!("github:{repository_id}:{delivery_id}")
}

pub fn work_idempotency_key(
    repository_id: u64,
    entity_number: u64,
    target_revision: &str,
    work_category: &str,
    approved_prompt_digest: &str,
) -> String {
    format!(
        "github:{repository_id}:{entity_number}:{target_revision}:{work_category}:{approved_prompt_digest}"
    )
}

pub fn parse_event(envelope: &EventEnvelope) -> Result<ValidatedEvent, DriverError> {
    if envelope.contract_version != "0.1" {
        return Err(DriverError::UnsupportedContract);
    }

    if !non_empty(&envelope.delivery_id) || envelope.entity_number == 0 {
        return Err(DriverError::EmptyIdentifier);
    }

    let (event_type, common) = match envelope.event_type.as_str() {
        "job.terminal" => {
            let payload: JobTerminalPayload = serde_json::from_value(envelope.payload.clone())
                .map_err(|_| DriverError::InvalidPayload)?;
            (EventType::JobTerminal, payload.common)
        }
        "pr.check_completed" => {
            let payload: PrCheckCompletedPayload = serde_json::from_value(envelope.payload.clone())
                .map_err(|_| DriverError::InvalidPayload)?;
            (EventType::PrCheckCompleted, payload.common)
        }
        "review.submitted" => {
            let payload: ReviewSubmittedPayload = serde_json::from_value(envelope.payload.clone())
                .map_err(|_| DriverError::InvalidPayload)?;
            (EventType::ReviewSubmitted, payload.common)
        }
        _ => return Err(DriverError::UnknownEvent),
    };

    if common.repository_id != envelope.repository_id || common.delivery_id != envelope.delivery_id
    {
        return Err(DriverError::EnvelopeMismatch);
    }

    if !non_empty(&common.work_item_id)
        || !non_empty(&common.target_revision)
        || !non_empty(&common.work_category)
        || !non_empty(&common.approved_prompt_digest)
    {
        return Err(DriverError::EmptyIdentifier);
    }

    let delivery_key =
        delivery_idempotency_key(envelope.repository_id, envelope.delivery_id.as_str());

    let work_key = work_idempotency_key(
        envelope.repository_id,
        envelope.entity_number,
        common.target_revision.as_str(),
        common.work_category.as_str(),
        common.approved_prompt_digest.as_str(),
    );

    Ok(ValidatedEvent {
        event_type,
        common,
        entity_number: envelope.entity_number,
        delivery_key,
        work_key,
    })
}

pub fn digest_with_domain(domain: &[u8], bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(bytes);

    let digest = hasher.finalize();
    let mut encoded = String::with_capacity(digest.len() * 2);

    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut encoded, "{byte:02x}");
    }

    format!("{DIGEST_PREFIX}:{encoded}")
}

pub fn deterministic_digest(bytes: &[u8]) -> String {
    digest_with_domain(STATE_PACKET_DOMAIN, bytes)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StatePacket {
    pub work_item_id: String,
    pub state_version: u64,
    pub work_item_state: ProcessingState,
    pub target_revision: String,
    pub base_sha: String,
    pub head_sha: String,
    pub fencing_token: u64,
    pub prompt_digest: String,
    pub allowed_paths: Vec<String>,
    pub owner_approved: bool,
}

impl StatePacket {
    pub fn digest(&self) -> Result<String, DriverError> {
        let bytes = serde_json::to_vec(self).map_err(|_| DriverError::InvalidPayload)?;

        if bytes.len() > MAX_STATE_PACKET_BYTES {
            return Err(DriverError::PacketTooLarge);
        }

        Ok(deterministic_digest(&bytes))
    }

    pub fn validate_size(&self) -> Result<(), DriverError> {
        let bytes = serde_json::to_vec(self).map_err(|_| DriverError::InvalidPayload)?;

        if bytes.len() > MAX_STATE_PACKET_BYTES {
            return Err(DriverError::PacketTooLarge);
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    AOwnerArbiter,
    BArchitectureAuthority,
    CImplementationWorker,
    DVerificationWorker,
    ESecurityReviewer,
    FIntegrationWorker,
    GReleaseAuthority,
    HEvidenceAuditor,
    IRecoveryWorker,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AllowedAction {
    Continue,
    RequestEvidence,
    Block,
    Retry,
    Complete,
    Cancel,
    NoOp,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TimeoutPolicy {
    NoOpTimeout,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DecisionRequest {
    pub request_id: String,
    pub role: Role,
    pub work_item_id: String,
    pub event_delivery_id: String,
    pub state_packet: StatePacket,
    pub state_packet_digest: String,
    pub allowed_actions: Vec<AllowedAction>,
    pub created_at: DateTime<Utc>,
    pub deadline: DateTime<Utc>,
    pub timeout_policy: TimeoutPolicy,
}

pub fn build_decision_request(
    role: Role,
    event: &ValidatedEvent,
    packet: StatePacket,
    allowed_actions: Vec<AllowedAction>,
    created_at: DateTime<Utc>,
    deadline: DateTime<Utc>,
) -> Result<DecisionRequest, DriverError> {
    packet.validate_size()?;

    if !non_empty(&packet.work_item_id)
        || packet.work_item_id != event.common.work_item_id
        || deadline <= created_at
        || allowed_actions.is_empty()
    {
        return Err(DriverError::InvalidPayload);
    }

    let state_packet_digest = packet.digest()?;

    Ok(DecisionRequest {
        request_id: Uuid::new_v4().to_string(),
        role,
        work_item_id: packet.work_item_id.clone(),
        event_delivery_id: event.common.delivery_id.clone(),
        state_packet: packet,
        state_packet_digest,
        allowed_actions,
        created_at,
        deadline,
        timeout_policy: TimeoutPolicy::NoOpTimeout,
    })
}

pub fn check_timeout(request: &DecisionRequest, now: DateTime<Utc>) -> Result<(), DriverError> {
    if now >= request.deadline {
        return Err(DriverError::DecisionTimeout);
    }

    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DecisionReceipt {
    pub request_id: String,
    pub work_item_id: String,
    pub action: AllowedAction,
    pub basis: String,
    pub base_sha: String,
    pub head_sha: String,
    pub work_item_state: ProcessingState,
    pub state_version: u64,
    pub issued_at: DateTime<Utc>,
}

pub fn parse_receipt(
    request: &DecisionRequest,
    receipt: DecisionReceipt,
    now: DateTime<Utc>,
) -> Result<DecisionReceipt, DriverError> {
    check_timeout(request, now)?;

    if receipt.request_id != request.request_id
        || receipt.work_item_id != request.work_item_id
        || receipt.base_sha != request.state_packet.base_sha
        || receipt.head_sha != request.state_packet.head_sha
        || receipt.work_item_state != request.state_packet.work_item_state
        || receipt.state_version != request.state_packet.state_version
        || !non_empty(&receipt.basis)
        || !request.allowed_actions.contains(&receipt.action)
    {
        return Err(DriverError::ReceiptMismatch);
    }

    Ok(receipt)
}

/// In-memory delivery and work-level deduplication test adapter.
/// Production dispatch must use an EventStore implementation.
#[derive(Debug, Default)]
pub struct LoopDriver {
    deliveries: HashSet<String>,
    works: HashSet<String>,
}

impl LoopDriver {
    pub fn accept(&mut self, event: &ValidatedEvent) -> Result<(), DriverError> {
        if self.deliveries.contains(&event.delivery_key) {
            return Err(DriverError::DuplicateDelivery);
        }

        if self.works.contains(&event.work_key) {
            return Err(DriverError::DuplicateWork);
        }

        self.deliveries.insert(event.delivery_key.clone());
        self.works.insert(event.work_key.clone());

        Ok(())
    }

    pub fn delivery_count(&self) -> usize {
        self.deliveries.len()
    }

    pub fn work_count(&self) -> usize {
        self.works.len()
    }
}
