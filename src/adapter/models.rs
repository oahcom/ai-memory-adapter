//! Memory data models.
//!
//! The v0.1 memory models remain unchanged. The v0.2 typed-memory contract
//! uses separate request, payload and persisted-envelope types.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

use super::error::{AdapterError, AdapterResult};

/// A persistent v0.1 memory entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryEntry {
    pub id: Uuid,
    pub session_id: String,
    /// Optional stable work-item scope shared by related sessions.
    #[serde(default)]
    pub work_item_id: Option<String>,
    pub content: String,
    pub embedding: Option<Vec<f32>>,
    pub metadata: Value,
    pub created_at: DateTime<Utc>,
    pub access_count: i32,
    pub last_accessed: DateTime<Utc>,
}

impl MemoryEntry {
    /// Validate before persistence.
    pub fn validate(&self) -> AdapterResult<()> {
        if self.session_id.trim().is_empty() {
            return Err(AdapterError::Validation(
                "session_id must not be empty".into(),
            ));
        }
        if self
            .work_item_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(AdapterError::Validation(
                "work_item_id must not be empty when provided".into(),
            ));
        }
        if self.content.trim().is_empty() {
            return Err(AdapterError::Validation("content must not be empty".into()));
        }
        if self.access_count < 0 {
            return Err(AdapterError::Validation(
                "access_count must not be negative".into(),
            ));
        }
        if let Some(embedding) = &self.embedding {
            if embedding.is_empty() {
                return Err(AdapterError::Validation(
                    "embedding must not be empty when provided".into(),
                ));
            }
            if embedding.iter().any(|value| !value.is_finite()) {
                return Err(AdapterError::Validation(
                    "embedding must contain only finite values".into(),
                ));
            }
        }
        if self.last_accessed < self.created_at {
            return Err(AdapterError::Validation(
                "last_accessed must not precede created_at".into(),
            ));
        }
        Ok(())
    }
}

/// v0.1 memory retrieval query.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Query {
    pub text: String,
    pub session_id: Option<String>,
    /// Restrict retrieval to one work item across any matching sessions.
    #[serde(default)]
    pub work_item_id: Option<String>,
    pub limit: usize,
    pub threshold: f32,
}

impl Query {
    /// Validate retrieval parameters.
    pub fn validate(&self) -> AdapterResult<()> {
        if self.text.trim().is_empty() {
            return Err(AdapterError::Validation(
                "query text must not be empty".into(),
            ));
        }
        // Retrieval must have at least one scope. Never allow both identifiers
        // to be absent, as that would permit an unbounded cross-work-item scan.
        if self.work_item_id.is_none() && self.session_id.is_none() {
            return Err(AdapterError::Validation(
                "query must be scoped by work_item_id or session_id".into(),
            ));
        }
        if self
            .session_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(AdapterError::Validation(
                "session_id must not be empty when provided".into(),
            ));
        }
        if self
            .work_item_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(AdapterError::Validation(
                "work_item_id must not be empty when provided".into(),
            ));
        }
        if self.limit == 0 {
            return Err(AdapterError::Validation(
                "query limit must be greater than zero".into(),
            ));
        }
        if !self.threshold.is_finite() || !(0.0..=1.0).contains(&self.threshold) {
            return Err(AdapterError::Validation(
                "threshold must be finite and between 0.0 and 1.0".into(),
            ));
        }
        Ok(())
    }
}

// -----------------------------------------------------------------------------
// v0.2 typed-memory contract
// -----------------------------------------------------------------------------

/// The eight v0.2 typed-memory kinds.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TypedMemoryKind {
    Invariant,
    Ruling,
    OpenFinding,
    AttemptRecord,
    AntiPattern,
    ExactAnchor,
    FrozenSpec,
    DeterministicCheckOutput,
}

impl TypedMemoryKind {
    pub const ALL: [Self; 8] = [
        Self::Invariant,
        Self::Ruling,
        Self::OpenFinding,
        Self::AttemptRecord,
        Self::AntiPattern,
        Self::ExactAnchor,
        Self::FrozenSpec,
        Self::DeterministicCheckOutput,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Invariant => "invariant",
            Self::Ruling => "ruling",
            Self::OpenFinding => "open_finding",
            Self::AttemptRecord => "attempt_record",
            Self::AntiPattern => "anti_pattern",
            Self::ExactAnchor => "exact_anchor",
            Self::FrozenSpec => "frozen_spec",
            Self::DeterministicCheckOutput => "deterministic_check_output",
        }
    }
}

/// Verification state of a v0.2 typed memory.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TypedVerificationStatus {
    Unverified,
    Verified,
    Rejected,
}

/// Actor attribution supplied with a typed-memory request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TypedMemoryActor {
    pub actor_id: String,
    pub role: String,
    pub session_id: String,
}

impl TypedMemoryActor {
    pub fn validate(&self) -> AdapterResult<()> {
        require_non_empty("created_by.actor_id", &self.actor_id)?;
        require_non_empty("created_by.role", &self.role)?;
        require_non_empty("created_by.session_id", &self.session_id)
    }
}

/// Provenance supplied with a typed-memory request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TypedMemoryProvenance {
    pub source_type: String,
    pub source_id: String,
    pub captured_at: DateTime<Utc>,
}

impl TypedMemoryProvenance {
    pub fn validate(&self) -> AdapterResult<()> {
        require_non_empty("provenance.source_type", &self.source_type)?;
        require_non_empty("provenance.source_id", &self.source_id)
    }
}

/// Exact WorkItem and repository scope for a v0.2 Store request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TypedMemoryScope {
    pub work_item_id: String,
    pub repository: String,
}

impl TypedMemoryScope {
    pub fn validate(&self) -> AdapterResult<()> {
        if !is_canonical_work_item_id(&self.work_item_id) {
            return Err(validation_error(
                "scope.work_item_id must be a canonical wi_ UUIDv4 identifier",
            ));
        }
        if !is_canonical_repository(&self.repository) {
            return Err(validation_error(
                "scope.repository must be a canonical lowercase owner/repository identifier",
            ));
        }
        Ok(())
    }
}

/// The request-memory object has exactly the seven contract fields.
/// Server-generated fields such as memory_id, work_item_id and created_at
/// are deliberately not part of this type.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TypedMemoryInput {
    pub kind: TypedMemoryKind,
    pub schema_version: u32,
    pub content_hash: String,
    pub created_by: TypedMemoryActor,
    pub provenance: TypedMemoryProvenance,
    pub verification_status: TypedVerificationStatus,
    pub payload: TypedMemoryPayload,
}

impl TypedMemoryInput {
    pub fn validate(&self) -> AdapterResult<()> {
        if self.schema_version != 1 {
            return Err(validation_error("typed memory schema_version must be 1"));
        }
        if !is_lowercase_sha256(&self.content_hash) {
            return Err(validation_error(
                "content_hash must be 64 lowercase hexadecimal characters",
            ));
        }
        self.created_by.validate()?;
        self.provenance.validate()?;
        self.payload.validate_for_kind(self.kind)
    }
}

/// A complete v0.2 Store request.
///
/// The top-level request has only request_id, scope and memory. The nested
/// scope and memory types reject unknown fields during deserialization.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TypedMemoryStoreRequest {
    pub request_id: String,
    pub scope: TypedMemoryScope,
    pub memory: TypedMemoryInput,
}

impl TypedMemoryStoreRequest {
    pub fn validate(&self) -> AdapterResult<()> {
        require_non_empty("request_id", &self.request_id)?;
        self.scope.validate()?;
        self.memory.validate()
    }
}

/// Complete persisted v0.2 typed-memory envelope.
///
/// memory_id and created_at are generated by MA on first successful
/// persistence. work_item_id is copied from the validated request scope.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PersistedTypedMemory {
    pub memory_id: Uuid,
    pub work_item_id: String,
    pub kind: TypedMemoryKind,
    pub schema_version: u32,
    pub content_hash: String,
    pub created_at: DateTime<Utc>,
    pub created_by: TypedMemoryActor,
    pub provenance: TypedMemoryProvenance,
    pub verification_status: TypedVerificationStatus,
    pub payload: TypedMemoryPayload,
}

impl PersistedTypedMemory {
    pub fn validate(&self) -> AdapterResult<()> {
        if self.schema_version != 1 {
            return Err(validation_error("typed memory schema_version must be 1"));
        }
        if !is_canonical_uuid_v4(&self.memory_id.to_string()) {
            return Err(validation_error(
                "memory_id must be a canonical lowercase UUIDv4",
            ));
        }
        if !is_canonical_work_item_id(&self.work_item_id) {
            return Err(validation_error(
                "work_item_id must be a canonical wi_ UUIDv4 identifier",
            ));
        }
        if !is_lowercase_sha256(&self.content_hash) {
            return Err(validation_error(
                "content_hash must be 64 lowercase hexadecimal characters",
            ));
        }
        self.created_by.validate()?;
        self.provenance.validate()?;
        self.payload.validate_for_kind(self.kind)
    }
}

/// Typed payload union. The payload object itself contains no discriminator;
/// the corresponding kind is carried by the enclosing memory envelope.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum TypedMemoryPayload {
    Invariant(InvariantPayload),
    Ruling(RulingPayload),
    OpenFinding(OpenFindingPayload),
    AttemptRecord(AttemptRecordPayload),
    AntiPattern(AntiPatternPayload),
    ExactAnchor(ExactAnchorPayload),
    FrozenSpec(FrozenSpecPayload),
    DeterministicCheckOutput(DeterministicCheckOutputPayload),
}

impl TypedMemoryPayload {
    pub fn validate_for_kind(&self, kind: TypedMemoryKind) -> AdapterResult<()> {
        match (kind, self) {
            (TypedMemoryKind::Invariant, Self::Invariant(payload)) => payload.validate(),
            (TypedMemoryKind::Ruling, Self::Ruling(payload)) => payload.validate(),
            (TypedMemoryKind::OpenFinding, Self::OpenFinding(payload)) => payload.validate(),
            (TypedMemoryKind::AttemptRecord, Self::AttemptRecord(payload)) => payload.validate(),
            (TypedMemoryKind::AntiPattern, Self::AntiPattern(payload)) => payload.validate(),
            (TypedMemoryKind::ExactAnchor, Self::ExactAnchor(payload)) => payload.validate(),
            (TypedMemoryKind::FrozenSpec, Self::FrozenSpec(payload)) => payload.validate(),
            (
                TypedMemoryKind::DeterministicCheckOutput,
                Self::DeterministicCheckOutput(payload),
            ) => payload.validate(),
            _ => Err(validation_error(
                "payload schema does not match typed memory kind",
            )),
        }
    }
}

// -----------------------------------------------------------------------------
// §4.3 Invariant
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InvariantSeverity {
    Mandatory,
    Advisory,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthoritativeMemoryRole {
    Owner,
    ArchitectureOwner,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthoritativeRecordStatus {
    Active,
    Superseded,
    Revoked,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InvariantPayload {
    pub invariant_id: String,
    pub statement: String,
    pub severity: InvariantSeverity,
    pub authority: AuthoritativeMemoryRole,
    pub status: AuthoritativeRecordStatus,
    pub supersedes: Option<String>,
}

impl InvariantPayload {
    pub fn validate(&self) -> AdapterResult<()> {
        require_non_empty("invariant_id", &self.invariant_id)?;
        require_non_empty("statement", &self.statement)?;
        validate_optional_non_empty("supersedes", self.supersedes.as_deref())
    }
}

// -----------------------------------------------------------------------------
// §4.4 Ruling
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RulingPayload {
    pub ruling_id: String,
    pub subject: String,
    pub decision: String,
    pub rationale: String,
    pub authority: AuthoritativeMemoryRole,
    pub status: AuthoritativeRecordStatus,
    pub supersedes: Option<String>,
}

impl RulingPayload {
    pub fn validate(&self) -> AdapterResult<()> {
        require_non_empty("ruling_id", &self.ruling_id)?;
        require_non_empty("subject", &self.subject)?;
        require_non_empty("decision", &self.decision)?;
        require_non_empty("rationale", &self.rationale)?;
        validate_optional_non_empty("supersedes", self.supersedes.as_deref())
    }
}

// -----------------------------------------------------------------------------
// §4.5 OpenFinding
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FindingSeverity {
    Blocker,
    Major,
    Minor,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    Open,
    Closed,
    Reopened,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OpenFindingPayload {
    pub finding_id: String,
    pub severity: FindingSeverity,
    pub description: String,
    pub status: FindingStatus,
    pub first_discovered_head_sha: String,
    pub first_discovered_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
    pub closed_validation_head_sha: Option<String>,
    pub closure_anchor_id: Option<String>,
    pub related_attempt_ids: Vec<String>,
    pub related_anchor_ids: Vec<String>,
}

impl OpenFindingPayload {
    pub fn validate(&self) -> AdapterResult<()> {
        require_non_empty("finding_id", &self.finding_id)?;
        require_non_empty("description", &self.description)?;
        validate_git_sha("first_discovered_head_sha", &self.first_discovered_head_sha)?;
        validate_unique_non_empty_ids("related_attempt_ids", &self.related_attempt_ids)?;
        validate_unique_non_empty_ids("related_anchor_ids", &self.related_anchor_ids)?;

        validate_optional_git_sha(
            "closed_validation_head_sha",
            self.closed_validation_head_sha.as_deref(),
        )?;
        validate_optional_non_empty("closure_anchor_id", self.closure_anchor_id.as_deref())?;

        if self.status == FindingStatus::Closed
            && (self.closed_at.is_none()
                || self.closed_validation_head_sha.is_none()
                || self.closure_anchor_id.is_none())
        {
            return Err(validation_error(
                "closed finding requires closed_at, closed_validation_head_sha and closure_anchor_id",
            ));
        }

        Ok(())
    }
}

// -----------------------------------------------------------------------------
// §4.6 AttemptRecord
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AttemptActorRole {
    Coordinator,
    Implementer,
    Reviewer,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AttemptOutcome {
    Succeeded,
    Failed,
    Abandoned,
    Incomplete,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AttemptRecordPayload {
    pub attempt_id: String,
    pub round: u64,
    pub actor_role: AttemptActorRole,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub outcome: AttemptOutcome,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub error_fingerprints: Vec<String>,
    pub affected_finding_ids: Vec<String>,
    pub execution_anchor_ids: Vec<String>,
    pub summary: String,
}

impl AttemptRecordPayload {
    pub fn validate(&self) -> AdapterResult<()> {
        require_non_empty("attempt_id", &self.attempt_id)?;
        if self.round == 0 {
            return Err(validation_error("attempt round must be greater than zero"));
        }
        validate_optional_git_sha("base_sha", self.base_sha.as_deref())?;
        validate_optional_git_sha("head_sha", self.head_sha.as_deref())?;

        if self
            .finished_at
            .is_some_and(|finished_at| finished_at < self.started_at)
        {
            return Err(validation_error("finished_at must not precede started_at"));
        }

        validate_unique_sha256s("error_fingerprints", &self.error_fingerprints)?;
        validate_unique_non_empty_ids("affected_finding_ids", &self.affected_finding_ids)?;
        validate_unique_non_empty_ids("execution_anchor_ids", &self.execution_anchor_ids)?;
        require_non_empty("summary", &self.summary)
    }
}

// -----------------------------------------------------------------------------
// §4.7 AntiPattern
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AntiPatternStatus {
    Active,
    Retired,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AntiPatternPayload {
    pub anti_pattern_id: String,
    pub pattern_key: String,
    pub description: String,
    pub error_fingerprints: Vec<String>,
    pub origin_attempt_ids: Vec<String>,
    pub status: AntiPatternStatus,
    pub recommended_avoidance: String,
}

impl AntiPatternPayload {
    pub fn validate(&self) -> AdapterResult<()> {
        require_non_empty("anti_pattern_id", &self.anti_pattern_id)?;
        require_non_empty("pattern_key", &self.pattern_key)?;
        require_non_empty("description", &self.description)?;
        validate_unique_sha256s("error_fingerprints", &self.error_fingerprints)?;
        validate_unique_non_empty_ids("origin_attempt_ids", &self.origin_attempt_ids)?;
        if self.origin_attempt_ids.is_empty() {
            return Err(validation_error(
                "anti-pattern requires at least one originating attempt ID",
            ));
        }
        require_non_empty("recommended_avoidance", &self.recommended_avoidance)
    }
}

// -----------------------------------------------------------------------------
// §4.8 ExactAnchor
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnchorCiState {
    Passed,
    Failed,
    Pending,
    Cancelled,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExactAnchorPayload {
    pub anchor_id: String,
    pub repo: String,
    pub pr: Option<u64>,
    pub base_sha: String,
    pub head_sha: String,
    pub ci_state: AnchorCiState,
    pub tool_name: String,
    pub tool_output_digest: String,
    pub error_fingerprint: Option<String>,
    pub issued_at: DateTime<Utc>,
    pub issuer: String,
}

impl ExactAnchorPayload {
    pub fn validate(&self) -> AdapterResult<()> {
        require_non_empty("anchor_id", &self.anchor_id)?;
        if !is_canonical_repository(&self.repo) {
            return Err(validation_error(
                "anchor repo must be a canonical lowercase owner/repository identifier",
            ));
        }
        if self.pr == Some(0) {
            return Err(validation_error("anchor pr must be positive when provided"));
        }
        validate_git_sha("base_sha", &self.base_sha)?;
        validate_git_sha("head_sha", &self.head_sha)?;
        require_non_empty("tool_name", &self.tool_name)?;
        if !is_lowercase_sha256(&self.tool_output_digest) {
            return Err(validation_error(
                "tool_output_digest must be 64 lowercase hexadecimal characters",
            ));
        }
        validate_optional_sha256("error_fingerprint", self.error_fingerprint.as_deref())?;
        require_non_empty("issuer", &self.issuer)
    }
}

// -----------------------------------------------------------------------------
// §4.9 FrozenSpec
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FrozenSpecPayload {
    pub spec_id: String,
    pub version: u64,
    pub content: String,
    pub content_hash: String,
    pub frozen_at: DateTime<Utc>,
    pub authority: String,
}

impl FrozenSpecPayload {
    pub fn validate(&self) -> AdapterResult<()> {
        require_non_empty("spec_id", &self.spec_id)?;
        if self.version == 0 {
            return Err(validation_error(
                "FrozenSpec version must be greater than zero",
            ));
        }
        require_non_empty("content", &self.content)?;
        if !is_lowercase_sha256(&self.content_hash) {
            return Err(validation_error(
                "FrozenSpec content_hash must be 64 lowercase hexadecimal characters",
            ));
        }
        require_non_empty("authority", &self.authority)
    }
}

// -----------------------------------------------------------------------------
// §4.10 DeterministicCheckOutput
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DeterministicCheckOutputPayload {
    pub check_id: String,
    pub anchor_id: String,
    pub check_name: String,
    pub status: String,
    pub output_digest: String,
    pub summary: String,
    pub executed_at: DateTime<Utc>,
}

impl DeterministicCheckOutputPayload {
    pub fn validate(&self) -> AdapterResult<()> {
        require_non_empty("check_id", &self.check_id)?;
        require_non_empty("anchor_id", &self.anchor_id)?;
        require_non_empty("check_name", &self.check_name)?;
        require_non_empty("status", &self.status)?;
        if !is_lowercase_sha256(&self.output_digest) {
            return Err(validation_error(
                "output_digest must be 64 lowercase hexadecimal characters",
            ));
        }
        require_non_empty("summary", &self.summary)
    }
}

// -----------------------------------------------------------------------------
// Shared validation helpers
// -----------------------------------------------------------------------------

fn validation_error(message: &str) -> AdapterError {
    AdapterError::Validation(message.to_string())
}

fn require_non_empty(field: &str, value: &str) -> AdapterResult<()> {
    if value.trim().is_empty() {
        return Err(validation_error(&format!("{field} must not be empty")));
    }
    Ok(())
}

fn validate_optional_non_empty(field: &str, value: Option<&str>) -> AdapterResult<()> {
    if let Some(value) = value {
        require_non_empty(field, value)?;
    }
    Ok(())
}

fn is_lowercase_hex(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn is_lowercase_sha256(value: &str) -> bool {
    value.len() == 64 && is_lowercase_hex(value)
}

fn validate_optional_sha256(field: &str, value: Option<&str>) -> AdapterResult<()> {
    if let Some(value) = value {
        if !is_lowercase_sha256(value) {
            return Err(validation_error(&format!(
                "{field} must be 64 lowercase hexadecimal characters"
            )));
        }
    }
    Ok(())
}

fn validate_git_sha(field: &str, value: &str) -> AdapterResult<()> {
    let valid_length = value.len() == 40 || value.len() == 64;
    if !valid_length || !is_lowercase_hex(value) {
        return Err(validation_error(&format!(
            "{field} must be a full lowercase Git commit SHA"
        )));
    }
    Ok(())
}

fn validate_optional_git_sha(field: &str, value: Option<&str>) -> AdapterResult<()> {
    if let Some(value) = value {
        validate_git_sha(field, value)?;
    }
    Ok(())
}

fn validate_unique_non_empty_ids(field: &str, values: &[String]) -> AdapterResult<()> {
    let mut seen = HashSet::with_capacity(values.len());
    for value in values {
        require_non_empty(field, value)?;
        if !seen.insert(value) {
            return Err(validation_error(&format!(
                "{field} must not contain duplicate IDs"
            )));
        }
    }
    Ok(())
}

fn validate_unique_sha256s(field: &str, values: &[String]) -> AdapterResult<()> {
    let mut seen = HashSet::with_capacity(values.len());
    for value in values {
        if !is_lowercase_sha256(value) {
            return Err(validation_error(&format!(
                "{field} entries must be 64 lowercase hexadecimal characters"
            )));
        }
        if !seen.insert(value) {
            return Err(validation_error(&format!(
                "{field} must not contain duplicate fingerprints"
            )));
        }
    }
    Ok(())
}

pub fn is_canonical_uuid_v4(value: &str) -> bool {
    if value.len() != 36 || value.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return false;
    }
    Uuid::parse_str(value)
        .map(|uuid| uuid.get_version_num() == 4 && uuid.hyphenated().to_string() == value)
        .unwrap_or(false)
}

pub fn is_canonical_work_item_id(value: &str) -> bool {
    let Some(uuid) = value.strip_prefix("wi_") else {
        return false;
    };
    is_canonical_uuid_v4(uuid)
}

pub fn is_canonical_repository(value: &str) -> bool {
    let Some((owner, repository)) = value.split_once('/') else {
        return false;
    };
    if owner.is_empty() || repository.is_empty() || repository.contains('/') {
        return false;
    }

    let valid_owner = owner
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    let valid_repository = repository.bytes().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_' | b'.')
    });

    valid_owner
        && valid_repository
        && owner
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_lowercase_or_digit)
        && repository
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_lowercase_or_digit)
}

trait AsciiLowercaseOrDigit {
    fn is_ascii_lowercase_or_digit(&self) -> bool;
}

impl AsciiLowercaseOrDigit for u8 {
    fn is_ascii_lowercase_or_digit(&self) -> bool {
        self.is_ascii_lowercase() || self.is_ascii_digit()
    }
}

// -----------------------------------------------------------------------------
// Existing v0.1 adapter-model tests
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_entry() -> MemoryEntry {
        let now = Utc::now();
        MemoryEntry {
            id: Uuid::new_v4(),
            session_id: "session-001".into(),
            work_item_id: Some("work-item-001".into()),
            content: "Rust memory adapter".into(),
            embedding: Some(vec![0.1, 0.2, 0.3]),
            metadata: json!({"source": "test"}),
            created_at: now,
            access_count: 0,
            last_accessed: now,
        }
    }

    #[test]
    fn valid_memory_entry_passes() {
        assert!(sample_entry().validate().is_ok());
    }

    #[test]
    fn empty_session_id_fails() {
        let mut entry = sample_entry();
        entry.session_id = " ".into();
        assert!(matches!(entry.validate(), Err(AdapterError::Validation(_))));
    }

    #[test]
    fn negative_access_count_fails() {
        let mut entry = sample_entry();
        entry.access_count = -1;
        assert!(matches!(entry.validate(), Err(AdapterError::Validation(_))));
    }

    #[test]
    fn non_finite_embedding_fails() {
        let mut entry = sample_entry();
        entry.embedding = Some(vec![0.1, f32::NAN]);
        assert!(matches!(entry.validate(), Err(AdapterError::Validation(_))));
    }

    #[test]
    fn last_access_before_creation_fails() {
        let mut entry = sample_entry();
        entry.last_accessed = entry.created_at - chrono::Duration::seconds(1);
        assert!(matches!(entry.validate(), Err(AdapterError::Validation(_))));
    }

    #[test]
    fn valid_query_passes() {
        let query = Query {
            text: "Rust".into(),
            session_id: Some("session-001".into()),
            work_item_id: None,
            limit: 10,
            threshold: 0.75,
        };
        assert!(query.validate().is_ok());
    }

    #[test]
    fn zero_limit_fails() {
        let query = Query {
            text: "Rust".into(),
            session_id: None,
            work_item_id: None,
            limit: 0,
            threshold: 0.5,
        };
        assert!(query.validate().is_err());
    }

    #[test]
    fn invalid_threshold_fails() {
        let query = Query {
            text: "Rust".into(),
            session_id: None,
            work_item_id: None,
            limit: 10,
            threshold: f32::NAN,
        };
        assert!(query.validate().is_err());
    }

    #[test]
    fn empty_work_item_id_is_rejected_for_entries_and_queries() {
        let mut entry = sample_entry();
        entry.work_item_id = Some("  ".into());
        assert!(matches!(entry.validate(), Err(AdapterError::Validation(_))));

        let query = Query {
            text: "Rust".into(),
            session_id: None,
            work_item_id: Some("  ".into()),
            limit: 5,
            threshold: 0.5,
        };
        assert!(matches!(query.validate(), Err(AdapterError::Validation(_))));
    }

    #[test]
    fn legacy_serialized_entries_and_queries_default_work_item_scope_to_none() {
        let now = Utc::now();
        let legacy_entry = json!({
            "id": Uuid::new_v4(),
            "session_id": "legacy-session",
            "content": "legacy content",
            "embedding": null,
            "metadata": {},
            "created_at": now,
            "access_count": 0,
            "last_accessed": now
        });
        let entry: MemoryEntry = serde_json::from_value(legacy_entry).unwrap();
        assert_eq!(entry.work_item_id, None);

        let legacy_query = json!({
            "text": "legacy query",
            "session_id": "legacy-session",
            "limit": 5,
            "threshold": 0.5
        });
        let query: Query = serde_json::from_value(legacy_query).unwrap();
        assert_eq!(query.work_item_id, None);
    }

    #[test]
    fn typed_memory_kind_has_exact_contract_names() {
        let names = TypedMemoryKind::ALL.map(TypedMemoryKind::as_str);
        assert_eq!(
            names,
            [
                "invariant",
                "ruling",
                "open_finding",
                "attempt_record",
                "anti_pattern",
                "exact_anchor",
                "frozen_spec",
                "deterministic_check_output",
            ]
        );
    }

    #[test]
    fn canonical_scope_validates_without_rewriting() {
        let scope = TypedMemoryScope {
            work_item_id: "wi_123e4567-e89b-42d3-a456-426614174000".into(),
            repository: "oahcom/ai-memory-adapter".into(),
        };
        assert!(scope.validate().is_ok());

        let uppercase_repository = TypedMemoryScope {
            repository: "OAHCOM/ai-memory-adapter".into(),
            ..scope.clone()
        };
        assert!(uppercase_repository.validate().is_err());

        let malformed_work_item = TypedMemoryScope {
            work_item_id: "wi_123e4567-e89b-12d3-a456-426614174000".into(),
            ..scope
        };
        assert!(malformed_work_item.validate().is_err());
    }

    #[test]
    fn typed_payload_rejects_duplicate_ids_and_invalid_fingerprints() {
        let duplicate_ids = OpenFindingPayload {
            finding_id: "finding-001".into(),
            severity: FindingSeverity::Blocker,
            description: "A finding".into(),
            status: FindingStatus::Open,
            first_discovered_head_sha: "a".repeat(40),
            first_discovered_at: Utc::now(),
            closed_at: None,
            closed_validation_head_sha: None,
            closure_anchor_id: None,
            related_attempt_ids: vec!["attempt-1".into(), "attempt-1".into()],
            related_anchor_ids: vec![],
        };
        assert!(duplicate_ids.validate().is_err());

        let invalid_fingerprint = AttemptRecordPayload {
            attempt_id: "attempt-001".into(),
            round: 1,
            actor_role: AttemptActorRole::Implementer,
            base_sha: None,
            head_sha: None,
            outcome: AttemptOutcome::Failed,
            started_at: Utc::now(),
            finished_at: None,
            error_fingerprints: vec!["sha256:abcd".into()],
            affected_finding_ids: vec![],
            execution_anchor_ids: vec![],
            summary: "Failed attempt".into(),
        };
        assert!(invalid_fingerprint.validate().is_err());
    }

    #[test]
    fn typed_payload_kind_must_match_variant() {
        let payload = TypedMemoryPayload::Invariant(InvariantPayload {
            invariant_id: "inv-001".into(),
            statement: "Keep WorkItem scope explicit".into(),
            severity: InvariantSeverity::Mandatory,
            authority: AuthoritativeMemoryRole::Owner,
            status: AuthoritativeRecordStatus::Active,
            supersedes: None,
        });

        assert!(payload
            .validate_for_kind(TypedMemoryKind::Invariant)
            .is_ok());
        assert!(payload.validate_for_kind(TypedMemoryKind::Ruling).is_err());
    }

    #[test]
    fn canonical_repository_rejects_extra_components_and_whitespace() {
        for invalid in [
            "",
            "/repository",
            "owner/",
            "owner/repository/extra",
            "owner /repository",
            "owner/repo name",
            "https://github.com/owner/repository",
            "Owner/repository",
        ] {
            assert!(
                !is_canonical_repository(invalid),
                "repository must be rejected: {invalid:?}"
            );
        }
    }
}
