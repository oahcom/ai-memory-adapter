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
pub const RESEARCH_SCOPE_DOMAIN: &[u8] = b"ai-memory-adapter/research-scope/v1\0";
pub const DEFAULT_DEEP_RESEARCH_EFFORT_PERCENT: u8 = 55;
pub const HIGH_RISK_DEEP_RESEARCH_EFFORT_PERCENT: u8 = 65;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedEvent {
    pub event_type: EventType,
    pub common: CommonPayload,
    pub entity_number: u64,
    pub delivery_key: String,
    pub work_key: String,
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

/// In-memory delivery and work-level deduplication.
/// The production implementation must persist these keys durably.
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

/// Research depth selected before a work item is allowed to advance.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ResearchClassification {
    SkipResearch,
    LightResearch,
    DeepResearch,
}

/// Evidence provenance is descriptive and is never upgraded by validation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ResearchEvidenceTrust {
    Verified,
    Inferred,
    Unverified,
    Conflicted,
}

/// An explicit applicability decision; `NotApplicable` is not an omitted field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ResearchApplicability {
    Applicable { evidence: Vec<ResearchEvidence> },
    NotApplicable { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResearchRiskMetadata {
    pub difficulty: u8,
    pub uncertainty: u8,
    pub authority_impact: u8,
    pub cross_repository_impact: u8,
    pub security_data_integrity_risk: u8,
    pub concurrency_state_machine_complexity: u8,
    pub frozen_contract_affected: bool,
    pub cross_repository_change: bool,
    pub authority_lifecycle_publication_change: bool,
    pub schema_migration_trigger_transaction_or_persistence_change: bool,
    pub security_provenance_trust_or_declassification_change: bool,
    pub concurrency_replay_dedup_or_state_machine_change: bool,
    pub conflicting_specification_semantics: bool,
    pub unclassifiable_difficulty_or_uncertainty: bool,
    pub mechanical_trivial: bool,
    pub single_module: bool,
    pub zero_schema_change: bool,
    pub zero_authority_change: bool,
    pub zero_cross_repository_change: bool,
    pub no_concurrency_or_semantic_contract_implication: bool,
    pub all_symbols_callers_and_contracts_verified: bool,
    pub no_unresolved_assumptions: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResearchDecision {
    pub classification: ResearchClassification,
    pub score: u16,
    pub override_reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResearchEvidence {
    pub evidence_id: String,
    pub description: String,
    pub source_ref: String,
    pub trust: ResearchEvidenceTrust,
    pub mandatory: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResearchSymbolEvidence {
    pub symbol: String,
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub definition_ref: String,
    pub caller_refs: Vec<String>,
    pub caller_search_reason: Option<String>,
    pub trust: ResearchEvidenceTrust,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RankedResearchOption {
    pub rank: u32,
    pub option: String,
    pub trade_offs: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResearchAcceptanceCriterion {
    pub criterion_id: String,
    pub statement: String,
    pub evidence_refs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvidenceDossier {
    pub dossier_id: String,
    pub repository: String,
    pub baseline_commit: String,
    pub scope_digest: String,
    pub symbols: Vec<ResearchSymbolEvidence>,
    pub database_invariants: ResearchApplicability,
    pub cross_repository_compatibility: ResearchApplicability,
    pub frozen_contract_compatibility: ResearchApplicability,
    pub failure_mode_analysis: String,
    pub semantic_conflict_analysis: String,
    pub ranked_alternatives: Vec<RankedResearchOption>,
    pub acceptance_criteria: Vec<ResearchAcceptanceCriterion>,
    pub evidence: Vec<ResearchEvidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResearchAccounting {
    pub tokens_used: u64,
    pub turns_used: u32,
    pub estimated_effort_percent: u8,
    pub budget_exhausted: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ResearchBriefStatus {
    Ready,
    Blocked,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResearchBrief {
    pub research_id: String,
    pub work_item_id: String,
    pub repository: String,
    pub baseline_commit: String,
    pub scope_digest: String,
    pub classification: ResearchClassification,
    pub score: u16,
    pub dossier_ref: String,
    pub authority_findings: Vec<String>,
    pub unresolved_authority_findings: Vec<String>,
    pub compatibility_findings: Vec<String>,
    pub semantic_conflicts: Vec<String>,
    pub ranked_options: Vec<RankedResearchOption>,
    pub selected_recommendation: String,
    pub open_questions: Vec<String>,
    pub conclusion: String,
    pub residual_unknowns: Vec<String>,
    pub skip_justification: String,
    pub status: ResearchBriefStatus,
    pub accounting: ResearchAccounting,
}

/// Transient, WorkItem-bound research input carried in the event payload.
/// It is not a lifecycle authorization and is never written to public stdio.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResearchGateArtifact {
    pub risk_metadata: Option<ResearchRiskMetadata>,
    pub decision: ResearchDecision,
    pub dossier: Option<EvidenceDossier>,
    pub brief: Option<ResearchBrief>,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ResearchGateParseError {
    #[error("research gate payload is malformed")]
    Malformed,
}

/// Parse an additive event-payload field without changing the frozen event
/// envelope or CommonPayload structure.
pub fn parse_research_gate_payload(
    payload: &Value,
) -> Result<Option<ResearchGateArtifact>, ResearchGateParseError> {
    match payload.get("research_gate") {
        None => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|_| ResearchGateParseError::Malformed),
    }
}

/// A scope fingerprint with its own domain and version, independent of the
/// StatePacket digest contract.
pub fn research_scope_digest(event: &ValidatedEvent) -> String {
    research_scope_digest_with_paths(event, &[], &[])
}

pub fn research_scope_digest_with_paths(
    event: &ValidatedEvent,
    allowed_paths: &[String],
    changed_paths: &[String],
) -> String {
    research_scope_digest_from_parts(
        &event.common.work_item_id,
        &event.common.target_revision,
        &event.common.approved_prompt_digest,
        allowed_paths,
        changed_paths,
    )
}

/// Computes the v1 research scope using the exact tuple serialization and
/// sorting contract shared by dispatch, closure, and independent review.
pub fn research_scope_digest_from_parts(
    work_item_id: &str,
    target_revision: &str,
    approved_prompt_digest: &str,
    allowed_paths: &[String],
    changed_paths: &[String],
) -> String {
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
    .expect("serializing a tuple of strings is infallible");
    let mut hasher = Sha256::new();
    hasher.update(RESEARCH_SCOPE_DOMAIN);
    hasher.update(material);
    format!("sha256-rg1:{}", hex::encode(hasher.finalize()))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResearchReadiness {
    pub decision: ResearchDecision,
    pub dossier_id: Option<String>,
    pub brief_id: Option<String>,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ResearchGateError {
    #[error("research gate artifact is missing")]
    MissingArtifact,
    #[error("research classification or score does not match deterministic policy")]
    ClassificationMismatch,
    #[error("research baseline is stale or repository binding is wrong")]
    StaleBaseline,
    #[error("research scope digest is stale")]
    ScopeChanged,
    #[error("research WorkItem binding is wrong")]
    WorkItemMismatch,
    #[error("deep research dossier is missing or incomplete")]
    IncompleteDossier,
    #[error("mandatory research evidence is not verified")]
    UnverifiedMandatoryEvidence,
    #[error("research evidence contains a semantic or authority conflict")]
    UnresolvedConflict,
    #[error("research compatibility applicability is missing")]
    MissingCompatibilityMatrix,
    #[error("research acceptance criteria are missing")]
    MissingAcceptanceCriteria,
    #[error("research brief is missing, blocked, or incomplete")]
    BriefNotReady,
    #[error("skip-research justification does not prove every skip condition")]
    InvalidSkipJustification,
    #[error("research allocation is below the classification minimum")]
    InsufficientResearchAllocation,
}

fn research_score(risk: &ResearchRiskMetadata) -> Result<u16, ResearchGateError> {
    let dimensions = [
        risk.difficulty,
        risk.uncertainty,
        risk.authority_impact,
        risk.cross_repository_impact,
        risk.security_data_integrity_risk,
        risk.concurrency_state_machine_complexity,
    ];
    if dimensions.iter().any(|value| *value > 5) {
        return Err(ResearchGateError::ClassificationMismatch);
    }
    Ok(u16::from(risk.difficulty) * 4
        + u16::from(risk.uncertainty) * 4
        + u16::from(risk.authority_impact) * 5
        + u16::from(risk.cross_repository_impact) * 3
        + u16::from(risk.security_data_integrity_risk) * 5
        + u16::from(risk.concurrency_state_machine_complexity) * 3)
}

/// Deterministic ShouldResearch? classifier. Missing metadata fails upward.
pub fn classify_research(risk: Option<&ResearchRiskMetadata>) -> ResearchDecision {
    let Some(risk) = risk else {
        return ResearchDecision {
            classification: ResearchClassification::DeepResearch,
            score: 120,
            override_reasons: vec!["risk metadata missing; fail-closed default".to_owned()],
        };
    };
    let score = research_score(risk).unwrap_or(120);
    let mut override_reasons = Vec::new();
    for (condition, reason) in [
        (
            risk.frozen_contract_affected,
            "Frozen Contract boundary touched or potentially affected",
        ),
        (risk.cross_repository_change, "cross-repository change"),
        (
            risk.authority_lifecycle_publication_change,
            "authority/lifecycle/publication change",
        ),
        (
            risk.schema_migration_trigger_transaction_or_persistence_change,
            "schema/migration/trigger/transaction/persistence invariant change",
        ),
        (
            risk.security_provenance_trust_or_declassification_change,
            "security/provenance/trust/declassification change",
        ),
        (
            risk.concurrency_replay_dedup_or_state_machine_change,
            "concurrency/replay/dedup/state-machine change",
        ),
        (
            risk.conflicting_specification_semantics,
            "conflicting specification or implementation semantics",
        ),
        (
            risk.unclassifiable_difficulty_or_uncertainty,
            "difficulty or uncertainty cannot be reliably classified",
        ),
    ] {
        if condition {
            override_reasons.push(reason.to_owned());
        }
    }
    let skip_eligible = risk.mechanical_trivial
        && risk.single_module
        && risk.zero_schema_change
        && risk.zero_authority_change
        && risk.authority_impact == 0
        && risk.zero_cross_repository_change
        && risk.cross_repository_impact == 0
        && risk.security_data_integrity_risk == 0
        && risk.concurrency_state_machine_complexity == 0
        && risk.no_concurrency_or_semantic_contract_implication
        && risk.all_symbols_callers_and_contracts_verified
        && risk.no_unresolved_assumptions
        && score < 20
        && override_reasons.is_empty();
    let classification = if !override_reasons.is_empty() {
        ResearchClassification::DeepResearch
    } else if skip_eligible {
        ResearchClassification::SkipResearch
    } else if score >= 45 {
        ResearchClassification::DeepResearch
    } else if score >= 20 {
        ResearchClassification::LightResearch
    } else {
        // A low score without the complete skip proof is still LIGHT.
        ResearchClassification::LightResearch
    };
    ResearchDecision {
        classification,
        score,
        override_reasons,
    }
}

/// Recommended accounting allocation; this is guidance only and never
/// substitutes for evidence or changes a BLOCKED brief to READY.
pub fn default_research_effort_percent(
    classification: ResearchClassification,
    risk: Option<&ResearchRiskMetadata>,
) -> u8 {
    match classification {
        ResearchClassification::SkipResearch => 3,
        ResearchClassification::LightResearch => 15,
        ResearchClassification::DeepResearch => {
            let high_risk = risk.is_none_or(|risk| {
                risk.authority_impact >= 4
                    || risk.security_data_integrity_risk >= 4
                    || risk.concurrency_state_machine_complexity >= 4
                    || risk.frozen_contract_affected
                    || risk.conflicting_specification_semantics
            });
            if high_risk {
                HIGH_RISK_DEEP_RESEARCH_EFFORT_PERCENT
            } else {
                DEFAULT_DEEP_RESEARCH_EFFORT_PERCENT
            }
        }
    }
}

fn applicability_is_explicit(value: &ResearchApplicability) -> bool {
    match value {
        ResearchApplicability::NotApplicable { reason } => !reason.trim().is_empty(),
        ResearchApplicability::Applicable { evidence } => !evidence.is_empty(),
    }
}

fn evidence_is_verified(evidence: &ResearchEvidence) -> bool {
    !evidence.evidence_id.trim().is_empty()
        && !evidence.description.trim().is_empty()
        && !evidence.source_ref.trim().is_empty()
        && evidence.trust == ResearchEvidenceTrust::Verified
}

fn is_commit_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn ranked_options_are_valid(options: &[RankedResearchOption]) -> bool {
    !options.is_empty()
        && options.iter().enumerate().all(|(index, option)| {
            option.rank == index as u32 + 1
                && !option.option.trim().is_empty()
                && !option.trade_offs.trim().is_empty()
                && !options[..index]
                    .iter()
                    .any(|prior| prior.option == option.option)
        })
}

/// Validates identity, freshness, evidence provenance and classification readiness.
pub fn validate_research_gate(
    gate: Option<&ResearchGateArtifact>,
    expected_work_item_id: &str,
    expected_repository: &str,
    expected_baseline_commit: &str,
    expected_scope_digest: &str,
) -> Result<ResearchReadiness, ResearchGateError> {
    let gate = gate.ok_or(ResearchGateError::MissingArtifact)?;
    let decision = classify_research(gate.risk_metadata.as_ref());
    if decision != gate.decision {
        return Err(ResearchGateError::ClassificationMismatch);
    }
    let brief = gate
        .brief
        .as_ref()
        .ok_or(ResearchGateError::BriefNotReady)?;
    if brief.repository != expected_repository || brief.baseline_commit != expected_baseline_commit
    {
        return Err(ResearchGateError::StaleBaseline);
    }
    if brief.work_item_id != expected_work_item_id {
        return Err(ResearchGateError::WorkItemMismatch);
    }
    if brief.research_id.trim().is_empty() || brief.accounting.budget_exhausted {
        return Err(ResearchGateError::BriefNotReady);
    }
    match decision.classification {
        ResearchClassification::SkipResearch => {
            let brief = gate
                .brief
                .as_ref()
                .ok_or(ResearchGateError::BriefNotReady)?;
            let risk = gate
                .risk_metadata
                .as_ref()
                .ok_or(ResearchGateError::InvalidSkipJustification)?;
            if !risk.mechanical_trivial
                || !risk.single_module
                || !risk.zero_schema_change
                || !risk.zero_authority_change
                || !risk.zero_cross_repository_change
                || !risk.no_concurrency_or_semantic_contract_implication
                || !risk.all_symbols_callers_and_contracts_verified
                || !risk.no_unresolved_assumptions
                || brief.skip_justification.trim().is_empty()
                || brief.status != ResearchBriefStatus::Ready
                || brief.scope_digest != expected_scope_digest
                || brief.work_item_id != expected_work_item_id
                || brief.classification != ResearchClassification::SkipResearch
                || brief.score != decision.score
            {
                return Err(ResearchGateError::InvalidSkipJustification);
            }
            if brief.accounting.estimated_effort_percent > 5 {
                return Err(ResearchGateError::InsufficientResearchAllocation);
            }
            Ok(ResearchReadiness {
                decision,
                dossier_id: None,
                brief_id: Some(brief.research_id.clone()),
            })
        }
        ResearchClassification::LightResearch => {
            let dossier = gate
                .dossier
                .as_ref()
                .ok_or(ResearchGateError::IncompleteDossier)?;
            let brief = gate
                .brief
                .as_ref()
                .ok_or(ResearchGateError::BriefNotReady)?;
            if dossier.repository != expected_repository
                || brief.repository != expected_repository
                || !is_commit_sha(&dossier.baseline_commit)
                || !is_commit_sha(&brief.baseline_commit)
                || !is_commit_sha(expected_baseline_commit)
                || dossier.baseline_commit != expected_baseline_commit
                || brief.baseline_commit != expected_baseline_commit
            {
                return Err(ResearchGateError::StaleBaseline);
            }
            if dossier.scope_digest != expected_scope_digest {
                return Err(ResearchGateError::ScopeChanged);
            }
            if brief.scope_digest != expected_scope_digest {
                return Err(ResearchGateError::ScopeChanged);
            }
            if !applicability_is_explicit(&dossier.database_invariants)
                || !applicability_is_explicit(&dossier.cross_repository_compatibility)
                || !applicability_is_explicit(&dossier.frozen_contract_compatibility)
            {
                return Err(ResearchGateError::MissingCompatibilityMatrix);
            }
            for applicability in [
                &dossier.database_invariants,
                &dossier.cross_repository_compatibility,
                &dossier.frozen_contract_compatibility,
            ] {
                if let ResearchApplicability::Applicable { evidence } = applicability {
                    if evidence
                        .iter()
                        .any(|item| item.mandatory && !evidence_is_verified(item))
                    {
                        return Err(ResearchGateError::UnverifiedMandatoryEvidence);
                    }
                    if evidence
                        .iter()
                        .any(|item| item.trust == ResearchEvidenceTrust::Conflicted)
                    {
                        return Err(ResearchGateError::UnresolvedConflict);
                    }
                }
            }
            if dossier
                .evidence
                .iter()
                .any(|item| item.mandatory && !evidence_is_verified(item))
            {
                return Err(ResearchGateError::UnverifiedMandatoryEvidence);
            }
            if dossier
                .evidence
                .iter()
                .any(|item| item.trust == ResearchEvidenceTrust::Conflicted)
            {
                return Err(ResearchGateError::UnresolvedConflict);
            }
            if dossier.symbols.is_empty()
                || dossier.symbols.iter().any(|s| {
                    s.symbol.trim().is_empty()
                        || s.path.trim().is_empty()
                        || s.start_line == 0
                        || s.end_line < s.start_line
                        || s.definition_ref.trim().is_empty()
                        || (s.caller_refs.is_empty()
                            && s.caller_search_reason
                                .as_deref()
                                .map(str::trim)
                                .filter(|reason| !reason.is_empty())
                                .is_none())
                        || s.trust != ResearchEvidenceTrust::Verified
                })
            {
                return Err(ResearchGateError::IncompleteDossier);
            }
            if brief.work_item_id != expected_work_item_id {
                return Err(ResearchGateError::WorkItemMismatch);
            }
            if brief.status != ResearchBriefStatus::Ready
                || brief.classification != decision.classification
                || brief.score != decision.score
                || brief.dossier_ref != dossier.dossier_id
                || brief.conclusion.trim().is_empty()
                || brief.residual_unknowns.is_empty()
            {
                return Err(ResearchGateError::BriefNotReady);
            }
            if brief.accounting.estimated_effort_percent < 10
                || brief.accounting.estimated_effort_percent > 20
                || brief.accounting.tokens_used == 0
                || brief.accounting.turns_used == 0
            {
                return Err(ResearchGateError::InsufficientResearchAllocation);
            }
            Ok(ResearchReadiness {
                decision,
                dossier_id: Some(dossier.dossier_id.clone()),
                brief_id: Some(brief.research_id.clone()),
            })
        }
        ResearchClassification::DeepResearch => {
            let dossier = gate
                .dossier
                .as_ref()
                .ok_or(ResearchGateError::IncompleteDossier)?;
            let brief = gate
                .brief
                .as_ref()
                .ok_or(ResearchGateError::BriefNotReady)?;
            if dossier.repository != expected_repository
                || brief.repository != expected_repository
                || !is_commit_sha(&dossier.baseline_commit)
                || !is_commit_sha(&brief.baseline_commit)
                || !is_commit_sha(expected_baseline_commit)
                || dossier.baseline_commit != expected_baseline_commit
                || brief.baseline_commit != expected_baseline_commit
            {
                return Err(ResearchGateError::StaleBaseline);
            }
            if dossier.scope_digest != expected_scope_digest {
                return Err(ResearchGateError::ScopeChanged);
            }
            if brief.scope_digest != expected_scope_digest {
                return Err(ResearchGateError::ScopeChanged);
            }
            if dossier.symbols.is_empty()
                || dossier.symbols.iter().any(|s| {
                    s.symbol.trim().is_empty()
                        || s.path.trim().is_empty()
                        || s.start_line == 0
                        || s.end_line < s.start_line
                        || s.definition_ref.trim().is_empty()
                        || (s.caller_refs.is_empty()
                            && s.caller_search_reason
                                .as_deref()
                                .map(str::trim)
                                .filter(|reason| !reason.is_empty())
                                .is_none())
                        || s.trust != ResearchEvidenceTrust::Verified
                })
            {
                return Err(ResearchGateError::IncompleteDossier);
            }
            if !applicability_is_explicit(&dossier.database_invariants)
                || !applicability_is_explicit(&dossier.cross_repository_compatibility)
                || !applicability_is_explicit(&dossier.frozen_contract_compatibility)
            {
                return Err(ResearchGateError::MissingCompatibilityMatrix);
            }
            for applicability in [
                &dossier.database_invariants,
                &dossier.cross_repository_compatibility,
                &dossier.frozen_contract_compatibility,
            ] {
                if let ResearchApplicability::Applicable { evidence } = applicability {
                    if evidence
                        .iter()
                        .any(|e| e.mandatory && !evidence_is_verified(e))
                    {
                        return Err(ResearchGateError::UnverifiedMandatoryEvidence);
                    }
                    if evidence
                        .iter()
                        .any(|e| e.trust == ResearchEvidenceTrust::Conflicted)
                    {
                        return Err(ResearchGateError::UnresolvedConflict);
                    }
                }
            }
            if dossier
                .evidence
                .iter()
                .any(|e| e.mandatory && !evidence_is_verified(e))
            {
                return Err(ResearchGateError::UnverifiedMandatoryEvidence);
            }
            if dossier
                .evidence
                .iter()
                .any(|e| e.trust == ResearchEvidenceTrust::Conflicted)
            {
                return Err(ResearchGateError::UnresolvedConflict);
            }
            if dossier.dossier_id.trim().is_empty()
                || dossier.repository.trim().is_empty()
                || dossier.scope_digest.trim().is_empty()
                || dossier.failure_mode_analysis.trim().is_empty()
                || dossier.semantic_conflict_analysis.trim().is_empty()
                || !ranked_options_are_valid(&dossier.ranked_alternatives)
                || brief.ranked_options != dossier.ranked_alternatives
                || !dossier
                    .ranked_alternatives
                    .iter()
                    .any(|option| option.option == brief.selected_recommendation)
            {
                return Err(ResearchGateError::IncompleteDossier);
            }
            if dossier.acceptance_criteria.is_empty()
                || dossier
                    .acceptance_criteria
                    .iter()
                    .enumerate()
                    .any(|(index, criterion)| {
                        criterion.criterion_id.trim().is_empty()
                            || dossier.acceptance_criteria[..index]
                                .iter()
                                .any(|prior| prior.criterion_id == criterion.criterion_id)
                            || criterion.statement.trim().is_empty()
                            || criterion.evidence_refs.is_empty()
                            || criterion
                                .evidence_refs
                                .iter()
                                .any(|reference| reference.trim().is_empty())
                            || criterion.evidence_refs.iter().any(|reference| {
                                !dossier.evidence.iter().any(|evidence| {
                                    evidence.evidence_id == *reference
                                        && evidence.mandatory
                                        && evidence.trust == ResearchEvidenceTrust::Verified
                                })
                            })
                    })
            {
                return Err(ResearchGateError::MissingAcceptanceCriteria);
            }
            if brief.work_item_id != expected_work_item_id {
                return Err(ResearchGateError::WorkItemMismatch);
            }
            if brief.status != ResearchBriefStatus::Ready
                || brief.classification != decision.classification
                || brief.score != decision.score
                || brief.dossier_ref != dossier.dossier_id
                || brief.authority_findings.is_empty()
                || !brief.unresolved_authority_findings.is_empty()
                || brief.compatibility_findings.is_empty()
                || !brief.semantic_conflicts.is_empty()
                || brief.selected_recommendation.trim().is_empty()
                || brief.ranked_options.is_empty()
                || brief.open_questions.iter().any(|q| q.trim().is_empty())
            {
                return Err(ResearchGateError::BriefNotReady);
            }
            let risk = gate
                .risk_metadata
                .as_ref()
                .ok_or(ResearchGateError::ClassificationMismatch)?;
            let high_risk_effort = risk.authority_impact >= 4
                || risk.security_data_integrity_risk >= 4
                || risk.concurrency_state_machine_complexity >= 4
                || risk.frozen_contract_affected
                || risk.conflicting_specification_semantics;
            let minimum_effort = if high_risk_effort {
                HIGH_RISK_DEEP_RESEARCH_EFFORT_PERCENT
            } else {
                40
            };
            if brief.accounting.estimated_effort_percent < minimum_effort
                || brief.accounting.tokens_used == 0
                || brief.accounting.turns_used == 0
            {
                return Err(ResearchGateError::InsufficientResearchAllocation);
            }
            // Exhaustion is deliberately not a readiness transition.
            Ok(ResearchReadiness {
                decision,
                dossier_id: Some(dossier.dossier_id.clone()),
                brief_id: Some(brief.research_id.clone()),
            })
        }
    }
}
