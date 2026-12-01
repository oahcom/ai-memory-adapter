//! Memory data models.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::error::{AdapterError, AdapterResult};

/// A persistent memory entry.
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

/// Memory retrieval query.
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

// ===========================================================================
// Typed Engineering Memory
// ===========================================================================

/// Typed memory categories used by the v0.2 protocol.
///
/// `blocker` and `finding` records share OpenFinding.
/// `anchor` records use ExactAnchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypedMemoryKind {
    Invariant,
    Ruling,
    OpenFinding,
    Attempt,
    AntiPattern,
    ExactAnchor,
    DiffArtifact,
    CheckArtifact,
}

/// Backwards-compatible name for existing v0.2 callers.
pub type MemoryKind = TypedMemoryKind;

impl TypedMemoryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invariant => "invariant",
            Self::Ruling => "ruling",
            Self::OpenFinding => "open_finding",
            Self::Attempt => "attempt",
            Self::AntiPattern => "anti_pattern",
            Self::ExactAnchor => "exact_anchor",
            Self::DiffArtifact => "diff_artifact",
            Self::CheckArtifact => "check_artifact",
        }
    }

    /// Stable protocol ordering used by deterministic query and missing-item
    /// ordering.
    pub fn sort_order(self) -> u8 {
        match self {
            Self::Invariant => 0,
            Self::Ruling => 1,
            Self::OpenFinding => 2,
            Self::Attempt => 3,
            Self::AntiPattern => 4,
            Self::ExactAnchor => 5,
            Self::DiffArtifact => 6,
            Self::CheckArtifact => 7,
        }
    }
}

/// Descriptive authority classification.
///
/// This is provenance metadata, NOT an authorization credential.
/// Authorization must be independently established by the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorityClass {
    OwnerInstruction,
    CurrentExternalState,
    VerifiedAnchor,
    VerifiedExecution,
    FrozenConstraint,
    FindingEvidence,
    HistoricalAttempt,
    Narrative,
}

/// Author role associated with a typed memory record.
///
/// The stored value must not be treated as authenticated identity by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryAuthorRole {
    Coordinator,
    Implementer,
    Reviewer,
    System,
}

impl MemoryAuthorRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Coordinator => "coordinator",
            Self::Implementer => "implementer",
            Self::Reviewer => "reviewer",
            Self::System => "system",
        }
    }
}

/// Original source classification retained from protocol v0.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemorySourceType {
    Conversation,
    UserInstruction,
    ExecutionResult,
    ExternalReference,
}

impl MemorySourceType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Conversation => "conversation",
            Self::UserInstruction => "user_instruction",
            Self::ExecutionResult => "execution_result",
            Self::ExternalReference => "external_reference",
        }
    }
}

/// Status values used by typed memory records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    Active,
    Superseded,
    Revoked,
    Open,
    Acknowledged,
    Fixed,
    Verified,
    Rejected,
    Started,
    Completed,
    Aborted,
    Current,
    Stale,
}

impl MemoryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Superseded => "superseded",
            Self::Revoked => "revoked",
            Self::Open => "open",
            Self::Acknowledged => "acknowledged",
            Self::Fixed => "fixed",
            Self::Verified => "verified",
            Self::Rejected => "rejected",
            Self::Started => "started",
            Self::Completed => "completed",
            Self::Aborted => "aborted",
            Self::Current => "current",
            Self::Stale => "stale",
        }
    }
}

/// Legacy finding lifecycle retained for the original revision-based API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    Open,
    Acknowledged,
    Fixed,
    Verified,
    Rejected,
    Superseded,
}

impl FindingStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Acknowledged => "acknowledged",
            Self::Fixed => "fixed",
            Self::Verified => "verified",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
        }
    }
}

/// Compare-and-swap Finding transition request retained for compatibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingTransition {
    pub expected_revision: i64,
    pub from: FindingStatus,
    pub to: FindingStatus,

    /// Required for open/acknowledged -> fixed.
    #[serde(default)]
    pub resolution_anchor_id: Option<String>,

    /// Required for fixed -> verified.
    #[serde(default)]
    pub runner_evidence: Option<String>,

    #[serde(default)]
    pub reason: Option<String>,
}

impl FindingTransition {
    /// Validate lifecycle edges and required evidence.
    ///
    /// Storage must additionally compare `expected_revision` and the persisted
    /// status inside the same transaction.
    pub fn validate(&self) -> AdapterResult<()> {
        if self.expected_revision < 0 {
            return Err(AdapterError::Validation(
                "expected_revision must not be negative".into(),
            ));
        }

        let allowed = matches!(
            (self.from, self.to),
            (FindingStatus::Open, FindingStatus::Acknowledged)
                | (FindingStatus::Open, FindingStatus::Fixed)
                | (FindingStatus::Open, FindingStatus::Rejected)
                | (FindingStatus::Open, FindingStatus::Superseded)
                | (FindingStatus::Acknowledged, FindingStatus::Fixed)
                | (FindingStatus::Acknowledged, FindingStatus::Rejected)
                | (FindingStatus::Acknowledged, FindingStatus::Superseded)
                | (FindingStatus::Fixed, FindingStatus::Verified)
                | (FindingStatus::Fixed, FindingStatus::Open)
        );

        if !allowed {
            return Err(AdapterError::Validation(format!(
                "invalid Finding transition: {} -> {}",
                self.from.as_str(),
                self.to.as_str()
            )));
        }

        if self.to == FindingStatus::Fixed
            && self
                .resolution_anchor_id
                .as_ref()
                .is_none_or(|value| value.trim().is_empty())
        {
            return Err(AdapterError::Validation(
                "transition to fixed requires a resolution anchor".into(),
            ));
        }

        if self.to == FindingStatus::Verified
            && self
                .runner_evidence
                .as_ref()
                .is_none_or(|value| value.trim().is_empty())
        {
            return Err(AdapterError::Validation(
                "transition to verified requires runner evidence".into(),
            ));
        }

        if self.from == FindingStatus::Open && self.to == FindingStatus::Verified {
            return Err(AdapterError::Validation(
                "open -> verified is forbidden".into(),
            ));
        }

        Ok(())
    }
}

/// Finding lifecycle used by the anchor-bound transition API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingState {
    Open,
    Fixed,
    Verified,
    Reopened,
}

impl FindingState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Fixed => "fixed",
            Self::Verified => "verified",
            Self::Reopened => "reopened",
        }
    }

    pub fn permits_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Open, Self::Fixed)
                | (Self::Fixed, Self::Verified)
                | (Self::Verified, Self::Reopened)
                | (Self::Reopened, Self::Fixed)
        )
    }
}

/// Severity shared by Blocker and Finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingSeverity {
    Blocker,
    Critical,
    Major,
    Minor,
}

impl FindingSeverity {
    pub fn sort_rank(self) -> u8 {
        match self {
            Self::Blocker => 0,
            Self::Critical => 1,
            Self::Major => 2,
            Self::Minor => 3,
        }
    }
}

/// Frozen Invariant-specific fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvariantFields {
    pub invariant_code: String,
    pub scope: String,
    pub priority: String,
    pub approved_by: String,
    pub effective_at: DateTime<Utc>,
}

/// Approved Ruling-specific fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulingFields {
    pub ruling_code: String,
    pub decision: String,
    pub rationale: String,
    pub approved_by: String,
    pub effective_at: DateTime<Utc>,
}

/// Finding/Blocker-specific fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFindingFields {
    pub finding_code: String,
    pub severity: FindingSeverity,

    #[serde(default)]
    pub related_anchors: Vec<String>,

    #[serde(default)]
    pub resolution: Option<String>,

    #[serde(default)]
    pub resolved_by: Option<String>,

    #[serde(default)]
    pub resolved_at: Option<DateTime<Utc>>,
}

/// Attempt-specific fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptFields {
    pub attempt_kind: String,

    #[serde(default)]
    pub base_sha: Option<String>,

    #[serde(default)]
    pub head_sha: Option<String>,

    pub result: String,

    #[serde(default)]
    pub error_fingerprint: Option<String>,

    #[serde(default)]
    pub related_findings: Vec<String>,
}

/// AntiPattern-specific fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntiPatternFields {
    pub pattern_code: String,

    #[serde(default)]
    pub error_fingerprint: Option<String>,

    pub occurrence_count: u64,
    pub recommended_response: String,

    #[serde(default)]
    pub related_attempts: Vec<String>,
}

/// Pull request reference embedded in an ExactAnchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestReference {
    pub number: u64,
    pub url: String,
}

/// ExactAnchor-specific fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExactAnchorFields {
    pub repo: String,
    pub base_sha: String,
    pub head_sha: String,
    pub anchor_sha: String,

    #[serde(default)]
    pub pr: Option<PullRequestReference>,

    pub ci_state: String,
    pub checked_at: DateTime<Utc>,
}

/// Structured deterministic check result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeterministicCheckResult {
    Passed,
    Failed,
    Skipped,
    Error,
}

impl DeterministicCheckResult {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Error => "error",
        }
    }

    pub fn is_passed(self) -> bool {
        self == Self::Passed
    }
}

/// Exactly one kind-specific payload per typed memory record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "fields", rename_all = "snake_case")]
pub enum TypedMemoryFields {
    Invariant(InvariantFields),
    Ruling(RulingFields),
    OpenFinding(OpenFindingFields),
    Attempt(AttemptFields),
    AntiPattern(AntiPatternFields),
    ExactAnchor(ExactAnchorFields),
    DiffArtifact(DiffArtifactFields),
    CheckArtifact(CheckArtifactFields),
}

impl TypedMemoryFields {
    pub fn kind(&self) -> TypedMemoryKind {
        match self {
            Self::Invariant(_) => TypedMemoryKind::Invariant,
            Self::Ruling(_) => TypedMemoryKind::Ruling,
            Self::OpenFinding(_) => TypedMemoryKind::OpenFinding,
            Self::Attempt(_) => TypedMemoryKind::Attempt,
            Self::AntiPattern(_) => TypedMemoryKind::AntiPattern,
            Self::ExactAnchor(_) => TypedMemoryKind::ExactAnchor,
            Self::DiffArtifact(_) => TypedMemoryKind::DiffArtifact,
            Self::CheckArtifact(_) => TypedMemoryKind::CheckArtifact,
        }
    }

    pub fn validate(&self) -> AdapterResult<()> {
        fn required(value: &str, field: &str, max: usize) -> AdapterResult<()> {
            if value.trim().is_empty() || value.len() > max {
                return Err(AdapterError::Validation(format!(
                    "{field} must be non-empty and at most {max} UTF-8 bytes"
                )));
            }
            Ok(())
        }

        fn sha(value: &str, field: &str) -> AdapterResult<()> {
            if !matches!(value.len(), 40 | 64)
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            {
                return Err(AdapterError::Validation(format!(
                    "{field} must be a canonical lowercase 40- or 64-character Git SHA"
                )));
            }
            Ok(())
        }

        fn sha256(value: &str, field: &str) -> AdapterResult<()> {
            if value.len() != 64
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            {
                return Err(AdapterError::Validation(format!(
                    "{field} must be a 64-character lowercase SHA-256 digest"
                )));
            }
            Ok(())
        }

        fn fingerprint(value: &str) -> AdapterResult<()> {
            let digest = value.strip_prefix("sha256:").unwrap_or(value);
            sha256(digest, "error_fingerprint")
        }

        fn validate_utc_rfc3339(value: &str, field: &str) -> AdapterResult<()> {
            let parsed = DateTime::parse_from_rfc3339(value)
                .map_err(|_| AdapterError::Validation(format!("{field} must be RFC3339")))?;
            if parsed.offset().local_minus_utc() != 0 {
                return Err(AdapterError::Validation(format!(
                    "{field} must use a UTC offset"
                )));
            }
            Ok(())
        }

        match self {
            Self::Invariant(fields) => {
                required(&fields.invariant_code, "invariant_code", 128)?;
                required(&fields.approved_by, "approved_by", 128)?;

                if !matches!(fields.scope.as_str(), "global" | "repository" | "work_item") {
                    return Err(AdapterError::Validation("invalid invariant scope".into()));
                }

                if fields.priority != "frozen" {
                    return Err(AdapterError::Validation(
                        "invariant priority must be frozen".into(),
                    ));
                }
            }
            Self::Ruling(fields) => {
                required(&fields.ruling_code, "ruling_code", 128)?;
                required(&fields.decision, "decision", 2048)?;
                required(&fields.rationale, "rationale", 4096)?;
                required(&fields.approved_by, "approved_by", 128)?;
            }
            Self::OpenFinding(fields) => {
                required(&fields.finding_code, "finding_code", 128)?;

                if fields.related_anchors.len() > 32 {
                    return Err(AdapterError::Validation(
                        "related_anchors exceeds 32 entries".into(),
                    ));
                }

                if fields
                    .resolution
                    .as_ref()
                    .is_some_and(|value| value.len() > 8192)
                {
                    return Err(AdapterError::Validation(
                        "resolution exceeds 8192 UTF-8 bytes".into(),
                    ));
                }
            }
            Self::Attempt(fields) => {
                if !matches!(
                    fields.attempt_kind.as_str(),
                    "implementation" | "fix" | "test" | "review" | "investigation"
                ) {
                    return Err(AdapterError::Validation("invalid attempt_kind".into()));
                }

                if !matches!(
                    fields.result.as_str(),
                    "succeeded" | "failed" | "inconclusive"
                ) {
                    return Err(AdapterError::Validation("invalid attempt result".into()));
                }

                if let Some(value) = &fields.base_sha {
                    sha(value, "base_sha")?;
                }
                if let Some(value) = &fields.head_sha {
                    sha(value, "head_sha")?;
                }
                if let Some(value) = &fields.error_fingerprint {
                    fingerprint(value)?;
                }
                if fields.related_findings.len() > 32 {
                    return Err(AdapterError::Validation(
                        "related_findings exceeds 32 entries".into(),
                    ));
                }
            }
            Self::AntiPattern(fields) => {
                required(&fields.pattern_code, "pattern_code", 128)?;
                required(&fields.recommended_response, "recommended_response", 4096)?;

                if fields.occurrence_count == 0 {
                    return Err(AdapterError::Validation(
                        "occurrence_count must be at least 1".into(),
                    ));
                }

                if let Some(value) = &fields.error_fingerprint {
                    fingerprint(value)?;
                }
                if fields.related_attempts.len() > 32 {
                    return Err(AdapterError::Validation(
                        "related_attempts exceeds 32 entries".into(),
                    ));
                }
            }
            Self::ExactAnchor(fields) => {
                required(&fields.repo, "repo", 256)?;

                if fields.repo.split('/').count() != 2 {
                    return Err(AdapterError::Validation(
                        "repo must use owner/repository format".into(),
                    ));
                }

                sha(&fields.base_sha, "base_sha")?;
                sha(&fields.head_sha, "head_sha")?;
                sha(&fields.anchor_sha, "anchor_sha")?;

                if !matches!(
                    fields.ci_state.as_str(),
                    "unknown" | "pending" | "passed" | "failed" | "cancelled"
                ) {
                    return Err(AdapterError::Validation("invalid ci_state".into()));
                }

                if let Some(pr) = &fields.pr {
                    if pr.number == 0 || !pr.url.starts_with("https://github.com/") {
                        return Err(AdapterError::Validation(
                            "invalid GitHub pull request reference".into(),
                        ));
                    }
                }
            }
            Self::DiffArtifact(fields) => {
                required(&fields.artifact_id, "artifact_id", 256)?;
                required(&fields.work_item_id, "work_item_id", 128)?;
                required(&fields.finding_id, "finding_id", 128)?;
                required(&fields.diff_ref, "diff_ref", 2048)?;
                required(&fields.generated_by, "generated_by", 256)?;
                sha(&fields.base_sha, "base_sha")?;
                sha(&fields.head_sha, "head_sha")?;
                sha(&fields.anchor_sha, "anchor_sha")?;
                sha256(&fields.diff_sha256, "diff_sha256")?;
                validate_utc_rfc3339(&fields.generated_at, "generated_at")?;
            }
            Self::CheckArtifact(fields) => {
                required(&fields.artifact_id, "artifact_id", 256)?;
                required(&fields.work_item_id, "work_item_id", 128)?;
                required(&fields.finding_id, "finding_id", 128)?;
                required(&fields.check_id, "check_id", 256)?;
                required(&fields.log_ref, "log_ref", 2048)?;
                required(&fields.generated_by, "generated_by", 256)?;
                sha(&fields.anchor_sha, "anchor_sha")?;
                sha(&fields.subject_sha, "subject_sha")?;
                sha256(&fields.command_digest, "command_digest")?;
                sha256(&fields.log_sha256, "log_sha256")?;
                validate_utc_rfc3339(&fields.generated_at, "generated_at")?;

                match fields.result {
                    DeterministicCheckResult::Passed if fields.exit_code != 0 => {
                        return Err(AdapterError::Validation(
                            "passed check must have exit_code 0".into(),
                        ));
                    }
                    DeterministicCheckResult::Failed if fields.exit_code == 0 => {
                        return Err(AdapterError::Validation(
                            "failed check must have a non-zero exit_code".into(),
                        ));
                    }
                    _ => {}
                }
            }
        }

        Ok(())
    }
}

/// Persistable typed memory record.
///
/// `content_hash` is the work-item-scoped idempotency/deduplication key.
/// Canonical content hashing must include both `memory_type` and `content`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedMemoryRecord {
    pub memory_id: String,
    pub work_item_id: String,
    pub memory_type: TypedMemoryKind,
    pub schema_version: u32,
    pub content: TypedMemoryFields,
    pub status: MemoryStatus,
    pub content_hash: String,
}

impl TypedMemoryRecord {
    pub fn validate(&self) -> AdapterResult<()> {
        fn required(value: &str, field: &str, max: usize) -> AdapterResult<()> {
            if value.trim().is_empty() || value.len() > max {
                return Err(AdapterError::Validation(format!(
                    "{field} must be non-empty and at most {max} UTF-8 bytes"
                )));
            }
            Ok(())
        }

        required(&self.memory_id, "memory_id", 128)?;
        required(&self.work_item_id, "work_item_id", 128)?;
        required(&self.content_hash, "content_hash", 71)?;

        if self.schema_version != 1 {
            return Err(AdapterError::Validation(
                "unsupported typed memory schema_version".into(),
            ));
        }

        if self.memory_type != self.content.kind() {
            return Err(AdapterError::Validation(
                "memory_type does not match typed content".into(),
            ));
        }

        let digest = self.content_hash.strip_prefix("sha256:").ok_or_else(|| {
            AdapterError::Validation("content_hash must use the sha256: prefix".into())
        })?;

        if digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(AdapterError::Validation(
                "content_hash must contain a lowercase SHA-256 digest".into(),
            ));
        }

        let valid_status = match self.memory_type {
            TypedMemoryKind::OpenFinding => matches!(
                self.status,
                MemoryStatus::Open
                    | MemoryStatus::Acknowledged
                    | MemoryStatus::Fixed
                    | MemoryStatus::Verified
                    | MemoryStatus::Rejected
                    | MemoryStatus::Superseded
            ),
            TypedMemoryKind::Invariant | TypedMemoryKind::Ruling => matches!(
                self.status,
                MemoryStatus::Active | MemoryStatus::Superseded | MemoryStatus::Revoked
            ),
            TypedMemoryKind::Attempt => matches!(
                self.status,
                MemoryStatus::Started | MemoryStatus::Completed | MemoryStatus::Aborted
            ),
            TypedMemoryKind::AntiPattern => matches!(
                self.status,
                MemoryStatus::Active | MemoryStatus::Superseded | MemoryStatus::Revoked
            ),
            TypedMemoryKind::ExactAnchor => matches!(
                self.status,
                MemoryStatus::Current | MemoryStatus::Stale | MemoryStatus::Superseded
            ),
            TypedMemoryKind::DiffArtifact | TypedMemoryKind::CheckArtifact => {
                matches!(
                    self.status,
                    MemoryStatus::Current | MemoryStatus::Superseded
                )
            }
        };

        if !valid_status {
            return Err(AdapterError::Validation(
                "status is invalid for memory_type".into(),
            ));
        }

        self.content.validate()?;

        match &self.content {
            TypedMemoryFields::DiffArtifact(fields) if fields.work_item_id != self.work_item_id => {
                return Err(AdapterError::Validation(
                    "diff artifact work_item_id does not match its record".into(),
                ));
            }
            TypedMemoryFields::CheckArtifact(fields)
                if fields.work_item_id != self.work_item_id =>
            {
                return Err(AdapterError::Validation(
                    "check artifact work_item_id does not match its record".into(),
                ));
            }
            _ => {}
        }

        let expected_hash = self.stable_content_hash()?;
        if self.content_hash != expected_hash {
            return Err(AdapterError::Validation(
                "content_hash does not match the stable typed content hash".into(),
            ));
        }

        Ok(())
    }

    /// Compute a stable hash over the work-item scope, kind and typed content.
    ///
    /// Object keys are recursively sorted by UTF-8 byte order; array ordering
    /// is preserved.
    pub fn stable_content_hash(&self) -> AdapterResult<String> {
        self.content.validate()?;

        let canonical_record = serde_json::json!({
            "work_item_id": self.work_item_id,
            "memory_type": self.memory_type,
            "schema_version": self.schema_version,
            "content": self.content,
        });

        let canonical = canonicalize_json(canonical_record);
        let bytes = serde_json::to_vec(&canonical)?;
        let digest = Sha256::digest(&bytes);

        Ok(format!("sha256:{}", hex::encode(digest)))
    }
}

/// Result of storing a typed memory record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreTypedResponse {
    pub record_id: i64,
    pub work_item_id: String,
    pub kind: TypedMemoryKind,
    pub content_hash: String,
    pub inserted: bool,
}

/// Request for role-scoped typed-record retrieval before compilation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryTypedForCompileRequest {
    pub work_item_id: String,
    pub role: CompileRole,
    #[serde(default)]
    pub anchor_sha: Option<String>,
}

impl QueryTypedForCompileRequest {
    pub fn validate(&self) -> AdapterResult<()> {
        if self.work_item_id.trim().is_empty() || self.work_item_id.len() > 128 {
            return Err(AdapterError::Validation(
                "work_item_id must be non-empty and at most 128 bytes".into(),
            ));
        }

        if let Some(anchor_sha) = &self.anchor_sha {
            if !matches!(anchor_sha.len(), 40 | 64)
                || !anchor_sha
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            {
                return Err(AdapterError::Validation(
                    "anchor_sha must be a canonical lowercase Git SHA".into(),
                ));
            }
        }

        Ok(())
    }
}

/// Typed records returned by the storage query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryTypedForCompileResponse {
    pub records: Vec<TypedMemoryRecord>,
}

/// Result of an anchor-bound finding lifecycle transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransitionFindingResponse {
    pub finding_id: String,
    pub previous_state: FindingState,
    pub current_state: FindingState,
    pub changed: bool,
}

/// Recursively sort JSON object keys before deterministic serialization.
fn canonicalize_json(value: Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut entries: Vec<_> = object.into_iter().collect();
            entries.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));

            let mut canonical = Map::new();
            for (key, value) in entries {
                canonical.insert(key, canonicalize_json(value));
            }

            Value::Object(canonical)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize_json).collect()),
        other => other,
    }
}

// ===========================================================================
// Role-scoped compilation
// ===========================================================================

/// Target role for an independently compiled context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompileRole {
    Implementer,
    Reviewer,
    Coordinator,
}

impl CompileRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Implementer => "implementer",
            Self::Reviewer => "reviewer",
            Self::Coordinator => "coordinator",
        }
    }

    pub fn policy_version(self) -> &'static str {
        match self {
            Self::Implementer => "implementer-isolation-v1",
            Self::Reviewer => "reviewer-isolation-v1",
            Self::Coordinator => "coordinator-isolation-v1",
        }
    }
}

/// Request for deterministic role-scoped compilation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompileRequest {
    pub work_item_id: String,
    pub role: CompileRole,
    pub max_chars: usize,

    #[serde(default = "default_true")]
    pub findings_open_only: bool,

    #[serde(default)]
    pub include_types: Option<Vec<TypedMemoryKind>>,

    #[serde(default)]
    pub include_attempts: bool,

    #[serde(default = "default_true")]
    pub include_metadata: bool,

    #[serde(default)]
    pub base_sha: Option<String>,

    #[serde(default)]
    pub head_sha: Option<String>,
}

fn default_true() -> bool {
    true
}

impl CompileRequest {
    pub fn validate(&self) -> AdapterResult<()> {
        if self.work_item_id.trim().is_empty() || self.work_item_id.len() > 128 {
            return Err(AdapterError::Validation(
                "work_item_id must be non-empty and at most 128 bytes".into(),
            ));
        }

        if self.max_chars > 65_536 {
            return Err(AdapterError::Validation(
                "max_chars exceeds 65536 Unicode scalar values".into(),
            ));
        }

        if let Some(types) = &self.include_types {
            if types.len() > 8 {
                return Err(AdapterError::Validation(
                    "include_types exceeds eight memory kinds".into(),
                ));
            }

            for (index, kind) in types.iter().enumerate() {
                if types[..index].contains(kind) {
                    return Err(AdapterError::Validation(
                        "include_types contains duplicate memory kinds".into(),
                    ));
                }
            }
        }

        Ok(())
    }
}

/// One compiled record in the role-scoped context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledItem {
    pub memory_id: String,
    pub memory_type: TypedMemoryKind,
    pub schema_version: u32,
    pub content: TypedMemoryFields,
    pub content_hash: String,
}

impl CompiledItem {
    pub fn validate(&self) -> AdapterResult<()> {
        if self.memory_id.trim().is_empty() || self.memory_id.len() > 128 {
            return Err(AdapterError::Validation(
                "memory_id must be non-empty and at most 128 bytes".into(),
            ));
        }

        if self.schema_version != 1 {
            return Err(AdapterError::Validation(
                "unsupported compiled item schema_version".into(),
            ));
        }

        if self.memory_type != self.content.kind() {
            return Err(AdapterError::Validation(
                "compiled item memory_type does not match content".into(),
            ));
        }

        if !self.content_hash.starts_with("sha256:") {
            return Err(AdapterError::Validation(
                "compiled item content_hash must use sha256: prefix".into(),
            ));
        }

        self.content.validate()
    }
}

/// Result of deterministic context compilation.
///
/// `complete` means that no required item is missing. It does not mean that
/// the underlying work passed review or that any check passed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledContext {
    pub work_item_id: String,
    pub role: CompileRole,
    pub anchor_sha: Option<String>,
    pub items: Vec<CompiledItem>,
    pub complete: bool,
    pub missing_items: Vec<MissingItem>,
    pub included_chars: usize,
    pub budget_chars: usize,
}

impl CompiledContext {
    pub fn validate(&self) -> AdapterResult<()> {
        if self.work_item_id.trim().is_empty() || self.work_item_id.len() > 128 {
            return Err(AdapterError::Validation(
                "work_item_id must be non-empty and at most 128 bytes".into(),
            ));
        }

        if self.included_chars > self.budget_chars {
            return Err(AdapterError::Validation(
                "included_chars exceeds budget_chars".into(),
            ));
        }

        if self.complete != self.missing_items.is_empty() {
            return Err(AdapterError::Validation(
                "complete must equal missing_items.is_empty()".into(),
            ));
        }

        if let Some(anchor_sha) = &self.anchor_sha {
            if !matches!(anchor_sha.len(), 40 | 64)
                || !anchor_sha
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            {
                return Err(AdapterError::Validation(
                    "anchor_sha must be a canonical lowercase Git SHA".into(),
                ));
            }
        }

        if self
            .missing_items
            .windows(2)
            .any(|pair| pair[0].sort_key() > pair[1].sort_key())
        {
            return Err(AdapterError::Validation(
                "missing_items must use deterministic protocol ordering".into(),
            ));
        }

        for item in &self.items {
            item.validate()?;
        }

        if self.role == CompileRole::Reviewer {
            self.validate_reviewer_items()?;
        }

        Ok(())
    }

    fn validate_reviewer_items(&self) -> AdapterResult<()> {
        let mut has_invariant = false;
        let mut has_ruling = false;
        let mut has_open_finding = false;
        let mut has_exact_anchor = false;
        let mut diffs = Vec::new();
        let mut checks = Vec::new();

        for item in &self.items {
            if !matches!(
                item.memory_type,
                TypedMemoryKind::Invariant
                    | TypedMemoryKind::Ruling
                    | TypedMemoryKind::OpenFinding
                    | TypedMemoryKind::ExactAnchor
                    | TypedMemoryKind::DiffArtifact
                    | TypedMemoryKind::CheckArtifact
            ) {
                return Err(AdapterError::Validation(
                    "reviewer context contains a forbidden memory kind".into(),
                ));
            }

            match &item.content {
                TypedMemoryFields::Invariant(_) => has_invariant = true,
                TypedMemoryFields::Ruling(_) => has_ruling = true,
                TypedMemoryFields::OpenFinding(_) => has_open_finding = true,
                TypedMemoryFields::ExactAnchor(fields) => {
                    has_exact_anchor = true;
                    if self.anchor_sha.as_deref() != Some(fields.anchor_sha.as_str()) {
                        return Err(AdapterError::Validation(
                            "reviewer exact anchor does not match the compiled anchor".into(),
                        ));
                    }
                }
                TypedMemoryFields::DiffArtifact(fields) => {
                    if fields.work_item_id != self.work_item_id {
                        return Err(AdapterError::Validation(
                            "reviewer diff artifact belongs to another work item".into(),
                        ));
                    }
                    if self.anchor_sha.as_deref() != Some(fields.anchor_sha.as_str()) {
                        return Err(AdapterError::Validation(
                            "reviewer diff artifact does not match the compiled anchor".into(),
                        ));
                    }
                    diffs.push((fields.finding_id.as_str(), fields.head_sha.as_str()));
                }
                TypedMemoryFields::CheckArtifact(fields) => {
                    if fields.work_item_id != self.work_item_id {
                        return Err(AdapterError::Validation(
                            "reviewer check artifact belongs to another work item".into(),
                        ));
                    }
                    if self.anchor_sha.as_deref() != Some(fields.anchor_sha.as_str()) {
                        return Err(AdapterError::Validation(
                            "reviewer check artifact does not match the compiled anchor".into(),
                        ));
                    }
                    checks.push((fields.finding_id.as_str(), fields.subject_sha.as_str()));
                }
                _ => {
                    return Err(AdapterError::Validation(
                        "reviewer item memory_type does not match its content".into(),
                    ));
                }
            }
        }

        if !has_invariant
            || !has_ruling
            || !has_open_finding
            || !has_exact_anchor
            || diffs.is_empty()
            || checks.is_empty()
        {
            return Err(AdapterError::Validation(
                "reviewer context is missing required invariant, ruling, finding, exact anchor, diff artifact, or deterministic check evidence".into(),
            ));
        }

        let finding_ids: std::collections::HashSet<&str> = self
            .items
            .iter()
            .filter(|item| item.memory_type == TypedMemoryKind::OpenFinding)
            .map(|item| item.memory_id.as_str())
            .collect();

        for (finding_id, _) in &diffs {
            if !finding_ids.contains(finding_id) {
                return Err(AdapterError::Validation(
                    "reviewer diff artifact references a missing or cross-work-item finding".into(),
                ));
            }
        }

        for (finding_id, _) in &checks {
            if !finding_ids.contains(finding_id) {
                return Err(AdapterError::Validation(
                    "reviewer check artifact references a missing or cross-work-item finding"
                        .into(),
                ));
            }
        }

        for (finding_id, head_sha) in &diffs {
            if !checks.iter().any(|(check_finding_id, subject_sha)| {
                check_finding_id == finding_id && subject_sha == head_sha
            }) {
                return Err(AdapterError::Validation(
                    "reviewer diff artifact lacks a check for the same finding and head SHA".into(),
                ));
            }
        }

        for (finding_id, subject_sha) in &checks {
            if !diffs.iter().any(|(diff_finding_id, head_sha)| {
                diff_finding_id == finding_id && head_sha == subject_sha
            }) {
                return Err(AdapterError::Validation(
                    "reviewer check artifact does not match a diff for the same finding and subject SHA"
                        .into(),
                ));
            }
        }

        Ok(())
    }
}

/// Reviewer-only context view retained as an additional validation boundary.
///
/// This type does not replace storage-side authentication, provenance
/// validation or role filtering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewerContext {
    pub work_item_id: String,
    pub entries: Vec<TypedMemoryRecord>,
}

impl ReviewerContext {
    pub fn try_new(work_item_id: String, entries: Vec<TypedMemoryRecord>) -> AdapterResult<Self> {
        if work_item_id.trim().is_empty() {
            return Err(AdapterError::Validation(
                "reviewer context requires work_item_id".into(),
            ));
        }

        for entry in &entries {
            if entry.work_item_id != work_item_id
                || matches!(
                    entry.memory_type,
                    TypedMemoryKind::Attempt | TypedMemoryKind::AntiPattern
                )
            {
                return Err(AdapterError::Validation(
                    "reviewer context contains a forbidden record".into(),
                ));
            }

            entry.validate()?;
        }

        Ok(Self {
            work_item_id,
            entries,
        })
    }
}

// ===========================================================================
// Model tests
// ===========================================================================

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
    fn finding_open_to_verified_is_forbidden() {
        let transition = FindingTransition {
            expected_revision: 0,
            from: FindingStatus::Open,
            to: FindingStatus::Verified,
            resolution_anchor_id: None,
            runner_evidence: None,
            reason: None,
        };

        assert!(transition.validate().is_err());
    }

    #[test]
    fn finding_open_to_fixed_requires_anchor() {
        let transition = FindingTransition {
            expected_revision: 0,
            from: FindingStatus::Open,
            to: FindingStatus::Fixed,
            resolution_anchor_id: None,
            runner_evidence: None,
            reason: None,
        };

        assert!(transition.validate().is_err());
    }

    #[test]
    fn finding_open_to_fixed_accepts_anchor() {
        let transition = FindingTransition {
            expected_revision: 0,
            from: FindingStatus::Open,
            to: FindingStatus::Fixed,
            resolution_anchor_id: Some("anchor-001".into()),
            runner_evidence: None,
            reason: None,
        };

        assert!(transition.validate().is_ok());
    }

    #[test]
    fn finding_fixed_to_verified_requires_runner_evidence() {
        let transition = FindingTransition {
            expected_revision: 0,
            from: FindingStatus::Fixed,
            to: FindingStatus::Verified,
            resolution_anchor_id: None,
            runner_evidence: None,
            reason: None,
        };

        assert!(transition.validate().is_err());
    }

    #[test]
    fn finding_fixed_to_verified_accepts_runner_evidence() {
        let transition = FindingTransition {
            expected_revision: 0,
            from: FindingStatus::Fixed,
            to: FindingStatus::Verified,
            resolution_anchor_id: None,
            runner_evidence: Some("runner-check-001".into()),
            reason: None,
        };

        assert!(transition.validate().is_ok());
    }

    #[test]
    fn finding_negative_revision_is_rejected() {
        let transition = FindingTransition {
            expected_revision: -1,
            from: FindingStatus::Open,
            to: FindingStatus::Acknowledged,
            resolution_anchor_id: None,
            runner_evidence: None,
            reason: None,
        };

        assert!(transition.validate().is_err());
    }

    fn sample_typed_finding() -> TypedMemoryRecord {
        let content = TypedMemoryFields::OpenFinding(OpenFindingFields {
            finding_code: "TEST_FINDING".into(),
            severity: FindingSeverity::Major,
            related_anchors: vec![],
            resolution: None,
            resolved_by: None,
            resolved_at: None,
        });

        let mut record = TypedMemoryRecord {
            memory_id: "finding-001".into(),
            work_item_id: "work-item-001".into(),
            memory_type: TypedMemoryKind::OpenFinding,
            schema_version: 1,
            content,
            status: MemoryStatus::Open,
            content_hash: String::new(),
        };

        record.content_hash = record.stable_content_hash().unwrap();
        record
    }

    #[test]
    fn typed_record_rejects_kind_field_mismatch() {
        let mut record = sample_typed_finding();
        record.memory_type = TypedMemoryKind::Attempt;

        assert!(record.validate().is_err());
    }

    #[test]
    fn typed_record_rejects_invalid_finding_code() {
        let mut record = sample_typed_finding();
        record.content = TypedMemoryFields::OpenFinding(OpenFindingFields {
            finding_code: "".into(),
            severity: FindingSeverity::Major,
            related_anchors: vec![],
            resolution: None,
            resolved_by: None,
            resolved_at: None,
        });

        assert!(record.content.validate().is_err());
    }

    #[test]
    fn typed_record_hash_is_stable() {
        let first = sample_typed_finding();
        let mut second = first.clone();
        second.memory_id = "finding-002".into();

        assert_eq!(
            first.stable_content_hash().unwrap(),
            second.stable_content_hash().unwrap()
        );
    }

    #[test]
    fn typed_record_hash_includes_memory_kind_and_content() {
        let first = sample_typed_finding();
        let first_hash = first.stable_content_hash().unwrap();

        let second_content = TypedMemoryFields::Attempt(AttemptFields {
            attempt_kind: "test".into(),
            base_sha: None,
            head_sha: None,
            result: "succeeded".into(),
            error_fingerprint: None,
            related_findings: vec![],
        });

        let second = TypedMemoryRecord {
            memory_id: "attempt-001".into(),
            work_item_id: first.work_item_id.clone(),
            memory_type: TypedMemoryKind::Attempt,
            schema_version: 1,
            content: second_content,
            status: MemoryStatus::Completed,
            content_hash: String::new(),
        };

        assert_ne!(first_hash, second.stable_content_hash().unwrap());
    }

    #[test]
    fn compile_request_rejects_duplicate_kinds() {
        let request = CompileRequest {
            work_item_id: "work-item-001".into(),
            role: CompileRole::Reviewer,
            max_chars: 1000,
            findings_open_only: true,
            include_types: Some(vec![TypedMemoryKind::Invariant, TypedMemoryKind::Invariant]),
            include_attempts: false,
            include_metadata: true,
            base_sha: None,
            head_sha: None,
        };

        assert!(request.validate().is_err());
    }

    #[test]
    fn compile_request_accepts_zero_budget() {
        let request = CompileRequest {
            work_item_id: "work-item-001".into(),
            role: CompileRole::Reviewer,
            max_chars: 0,
            findings_open_only: true,
            include_types: None,
            include_attempts: false,
            include_metadata: true,
            base_sha: None,
            head_sha: None,
        };

        assert!(request.validate().is_ok());
    }

    #[test]
    fn compiled_context_requires_consistent_complete_flag() {
        let context = CompiledContext {
            work_item_id: "work-item-001".into(),
            role: CompileRole::Implementer,
            anchor_sha: None,
            items: vec![],
            complete: true,
            missing_items: vec![MissingItem {
                memory_type: TypedMemoryKind::ExactAnchor,
                item_id: None,
                requirement: "current anchor".into(),
                reason: MissingReason::NotFound,
            }],
            included_chars: 0,
            budget_chars: 100,
        };

        assert!(context.validate().is_err());
    }

    #[test]
    fn missing_items_have_stable_ordering() {
        let mut missing = [
            MissingItem {
                memory_type: TypedMemoryKind::CheckArtifact,
                item_id: None,
                requirement: "check".into(),
                reason: MissingReason::NotFound,
            },
            MissingItem {
                memory_type: TypedMemoryKind::Invariant,
                item_id: Some("z-item".into()),
                requirement: "z item".into(),
                reason: MissingReason::NotFound,
            },
            MissingItem {
                memory_type: TypedMemoryKind::Invariant,
                item_id: Some("a-item".into()),
                requirement: "z requirement".into(),
                reason: MissingReason::NotFound,
            },
            MissingItem {
                memory_type: TypedMemoryKind::Invariant,
                item_id: Some("a-item".into()),
                requirement: "invalid artifact".into(),
                reason: MissingReason::InvalidArtifact,
            },
            MissingItem {
                memory_type: TypedMemoryKind::Invariant,
                item_id: None,
                requirement: "required type".into(),
                reason: MissingReason::RequiredTypeAbsent,
            },
            MissingItem {
                memory_type: TypedMemoryKind::Invariant,
                item_id: None,
                requirement: "not found".into(),
                reason: MissingReason::NotFound,
            },
            MissingItem {
                memory_type: TypedMemoryKind::Invariant,
                item_id: Some("a-item".into()),
                requirement: "a requirement".into(),
                reason: MissingReason::NotFound,
            },
            MissingItem {
                memory_type: TypedMemoryKind::Ruling,
                item_id: None,
                requirement: "ruling".into(),
                reason: MissingReason::NotFound,
            },
        ];

        missing.sort_by_key(MissingItem::sort_key);

        assert_eq!(missing.len(), 8);

        // memory_type ordering: Invariant, Ruling, CheckArtifact.
        assert_eq!(missing[0].memory_type, TypedMemoryKind::Invariant);
        assert_eq!(missing[7].memory_type, TypedMemoryKind::CheckArtifact);
        assert_eq!(missing[6].memory_type, TypedMemoryKind::Ruling);

        // For the same memory_type, item_id=None sorts before Some(...).
        assert_eq!(missing[0].item_id, None);
        assert_eq!(missing[1].item_id, None);

        // For item_id=None, reason ordering precedes requirement ordering.
        assert_eq!(missing[0].reason, MissingReason::NotFound);
        assert_eq!(missing[0].requirement, "not found");
        assert_eq!(missing[1].reason, MissingReason::RequiredTypeAbsent);

        // For item_id=Some(...), item_id value sorts before reason.
        assert_eq!(missing[2].item_id.as_deref(), Some("a-item"));
        assert_eq!(missing[3].item_id.as_deref(), Some("a-item"));
        assert_eq!(missing[4].item_id.as_deref(), Some("a-item"));
        assert_eq!(missing[5].item_id.as_deref(), Some("z-item"));

        // For identical memory_type and item_id, reason then requirement sort.
        assert_eq!(missing[2].reason, MissingReason::NotFound);
        assert_eq!(missing[2].requirement, "a requirement");
        assert_eq!(missing[3].reason, MissingReason::NotFound);
        assert_eq!(missing[3].requirement, "z requirement");
        assert_eq!(missing[4].reason, MissingReason::InvalidArtifact);
    }

    #[test]
    fn transition_finding_rejects_forbidden_edges() {
        let request = TransitionFindingRequest {
            work_item_id: "work-item-001".into(),
            finding_id: "finding-001".into(),
            expected_state: FindingState::Open,
            new_state: FindingState::Verified,
            anchor_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            transition_id: "transition-001".into(),
            evidence_refs: vec!["sha256:artifact".into()],
            expected_revision: 0,
        };

        assert!(request.validate().is_err());
    }

    #[test]
    fn passed_check_requires_zero_exit_code() {
        let fields = TypedMemoryFields::CheckArtifact(CheckArtifactFields {
            artifact_id: "check-001".into(),
            finding_id: "finding-001".into(),
            work_item_id: "work-item-001".into(),
            anchor_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            subject_sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            check_id: "cargo-test".into(),
            command_digest: "a".repeat(64),
            result: DeterministicCheckResult::Passed,
            exit_code: 1,
            log_sha256: "b".repeat(64),
            log_ref: "artifact://logs/check-001".into(),
            generated_by: "deterministic-runner".into(),
            generated_at: "2026-01-01T00:00:00Z".into(),
        });

        assert!(fields.validate().is_err());
    }
}

/// Diff artifact produced by a deterministic runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffArtifactFields {
    pub artifact_id: String,
    pub finding_id: String,
    pub work_item_id: String,
    pub base_sha: String,
    pub head_sha: String,
    pub anchor_sha: String,
    pub diff_sha256: String,
    pub diff_ref: String,
    pub generated_by: String,
    pub generated_at: String,
}

/// Check artifact produced by a deterministic runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckArtifactFields {
    pub artifact_id: String,
    pub finding_id: String,
    pub work_item_id: String,
    pub anchor_sha: String,
    pub subject_sha: String,
    pub check_id: String,
    pub command_digest: String,
    pub result: DeterministicCheckResult,
    pub exit_code: i32,
    pub log_sha256: String,
    pub log_ref: String,
    pub generated_by: String,
    pub generated_at: String,
}

/// Why a required typed-memory item is absent from a compiled context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingReason {
    NotFound,
    RequiredTypeAbsent,
    AnchorMismatch,
    InvalidArtifact,
    BudgetExceeded,
    NotDeterministic,
    NotAvailable,
}

impl MissingReason {
    pub fn sort_order(self) -> u8 {
        match self {
            Self::NotFound => 0,
            Self::RequiredTypeAbsent => 1,
            Self::AnchorMismatch => 2,
            Self::InvalidArtifact => 3,
            Self::BudgetExceeded => 4,
            Self::NotDeterministic => 5,
            Self::NotAvailable => 6,
        }
    }
}

/// A missing requirement in a compiled context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingItem {
    pub memory_type: TypedMemoryKind,
    pub item_id: Option<String>,
    pub requirement: String,
    pub reason: MissingReason,
}

impl MissingItem {
    pub fn sort_key(&self) -> (u8, bool, String, u8, Vec<u8>) {
        (
            self.memory_type.sort_order(),
            self.item_id.is_some(),
            self.item_id.clone().unwrap_or_default(),
            self.reason.sort_order(),
            self.requirement.as_bytes().to_vec(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreTypedRequest {
    pub work_item_id: String,
    pub kind: TypedMemoryKind,
    pub content_hash: String,
    pub fields: TypedMemoryFields,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub memory_id: Option<String>,
    #[serde(default = "default_typed_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub status: Option<MemoryStatus>,
}

fn default_typed_schema_version() -> u32 {
    1
}

impl StoreTypedRequest {
    pub fn validate(&self) -> AdapterResult<()> {
        if self.work_item_id.trim().is_empty() || self.work_item_id.len() > 128 {
            return Err(AdapterError::Validation(
                "work_item_id must be non-empty and at most 128 bytes".into(),
            ));
        }

        if self.kind != self.fields.kind() {
            return Err(AdapterError::Validation(
                "kind does not match typed fields".into(),
            ));
        }

        if self.schema_version != 1 {
            return Err(AdapterError::Validation(
                "unsupported typed memory schema_version".into(),
            ));
        }

        if self
            .memory_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty() || id.len() > 128)
        {
            return Err(AdapterError::Validation(
                "memory_id must be non-empty and at most 128 bytes".into(),
            ));
        }

        let digest = self.content_hash.strip_prefix("sha256:").ok_or_else(|| {
            AdapterError::Validation("content_hash must use sha256: prefix".into())
        })?;

        if digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(AdapterError::Validation(
                "content_hash must contain a lowercase SHA-256 digest".into(),
            ));
        }

        if self
            .idempotency_key
            .as_ref()
            .is_some_and(|key| key.trim().is_empty() || key.len() > 256)
        {
            return Err(AdapterError::Validation(
                "idempotency_key must be non-empty and at most 256 bytes".into(),
            ));
        }

        if let Some(status) = self.status.as_ref() {
            let valid_status = match self.kind {
                TypedMemoryKind::OpenFinding => matches!(
                    status,
                    MemoryStatus::Open
                        | MemoryStatus::Acknowledged
                        | MemoryStatus::Fixed
                        | MemoryStatus::Verified
                        | MemoryStatus::Rejected
                        | MemoryStatus::Superseded
                ),
                TypedMemoryKind::Invariant | TypedMemoryKind::Ruling => matches!(
                    status,
                    MemoryStatus::Active | MemoryStatus::Superseded | MemoryStatus::Revoked
                ),
                TypedMemoryKind::Attempt => matches!(
                    status,
                    MemoryStatus::Started | MemoryStatus::Completed | MemoryStatus::Aborted
                ),
                TypedMemoryKind::AntiPattern => matches!(
                    status,
                    MemoryStatus::Active | MemoryStatus::Superseded | MemoryStatus::Revoked
                ),
                TypedMemoryKind::ExactAnchor => matches!(
                    status,
                    MemoryStatus::Current | MemoryStatus::Stale | MemoryStatus::Superseded
                ),
                TypedMemoryKind::DiffArtifact | TypedMemoryKind::CheckArtifact => {
                    matches!(status, MemoryStatus::Current | MemoryStatus::Superseded)
                }
            };

            if !valid_status {
                return Err(AdapterError::Validation(
                    "status is invalid for memory_type".into(),
                ));
            }
        }

        self.fields.validate()?;

        match &self.fields {
            TypedMemoryFields::DiffArtifact(fields) if fields.work_item_id != self.work_item_id => {
                return Err(AdapterError::Validation(
                    "diff artifact work_item_id does not match request work_item_id".into(),
                ));
            }
            TypedMemoryFields::CheckArtifact(fields)
                if fields.work_item_id != self.work_item_id =>
            {
                return Err(AdapterError::Validation(
                    "check artifact work_item_id does not match request work_item_id".into(),
                ));
            }
            _ => {}
        }

        let canonical_record = serde_json::json!({
            "work_item_id": self.work_item_id,
            "memory_type": self.kind,
            "schema_version": self.schema_version,
            "content": self.fields,
        });
        let canonical = canonicalize_json(canonical_record);
        let bytes = serde_json::to_vec(&canonical)?;
        let expected_hash = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));

        if self.content_hash != expected_hash {
            return Err(AdapterError::Validation(
                "content_hash does not match the stable typed content hash".into(),
            ));
        }

        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransitionFindingRequest {
    pub work_item_id: String,
    pub finding_id: String,
    pub expected_state: FindingState,
    pub new_state: FindingState,
    pub anchor_sha: String,
    pub transition_id: String,
    pub evidence_refs: Vec<String>,
    pub expected_revision: i64,
}

impl TransitionFindingRequest {
    pub fn validate(&self) -> AdapterResult<()> {
        if self.work_item_id.trim().is_empty() || self.work_item_id.len() > 128 {
            return Err(AdapterError::Validation(
                "work_item_id must be non-empty and at most 128 bytes".into(),
            ));
        }
        if self.finding_id.trim().is_empty() || self.finding_id.len() > 128 {
            return Err(AdapterError::Validation(
                "finding_id must be non-empty and at most 128 bytes".into(),
            ));
        }
        if self.transition_id.trim().is_empty() || self.transition_id.len() > 256 {
            return Err(AdapterError::Validation(
                "transition_id must be non-empty and at most 256 bytes".into(),
            ));
        }
        if self.expected_revision < 0 {
            return Err(AdapterError::Validation(
                "expected_revision must not be negative".into(),
            ));
        }
        if !self.expected_state.permits_transition_to(self.new_state) {
            return Err(AdapterError::Validation(format!(
                "invalid Finding transition: {} -> {}",
                self.expected_state.as_str(),
                self.new_state.as_str()
            )));
        }
        if !matches!(self.anchor_sha.len(), 40 | 64)
            || !self
                .anchor_sha
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(AdapterError::Validation(
                "anchor_sha must be a canonical lowercase Git SHA".into(),
            ));
        }
        if self.evidence_refs.is_empty()
            || self.evidence_refs.len() > 64
            || self
                .evidence_refs
                .iter()
                .any(|value| value.trim().is_empty() || value.len() > 2048)
        {
            return Err(AdapterError::Validation(
                "evidence_refs must contain between 1 and 64 non-empty references".into(),
            ));
        }
        Ok(())
    }
}
