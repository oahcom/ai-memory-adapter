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
            .map_or(false, |id| id.trim().is_empty())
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
            .map_or(false, |id| id.trim().is_empty())
        {
            return Err(AdapterError::Validation(
                "session_id must not be empty when provided".into(),
            ));
        }
        if self
            .work_item_id
            .as_ref()
            .map_or(false, |id| id.trim().is_empty())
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
// Typed Engineering Memory — protocol v0.2
// ===========================================================================

/// The six storage-level memory kinds.
///
/// Contract-level `blocker` and `finding` records share OpenFinding.
/// Contract-level `anchor` records use ExactAnchor.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Invariant,
    Ruling,
    OpenFinding,
    Attempt,
    AntiPattern,
    ExactAnchor,
}

impl MemoryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invariant => "invariant",
            Self::Ruling => "ruling",
            Self::OpenFinding => "open_finding",
            Self::Attempt => "attempt",
            Self::AntiPattern => "anti_pattern",
            Self::ExactAnchor => "exact_anchor",
        }
    }
}

/// Descriptive authority classification.
///
/// This is provenance metadata, NOT an authorization credential.
/// Authorization must be independently established by the service.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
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
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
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
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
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

/// Finding lifecycle.
///
/// `Fixed` means a resolution has been recorded.
/// `Verified` requires independent runner evidence.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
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

/// Compare-and-swap Finding transition request.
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
                .map_or(true, |value| value.trim().is_empty())
        {
            return Err(AdapterError::Validation(
                "transition to fixed requires a resolution anchor".into(),
            ));
        }

        if self.to == FindingStatus::Verified
            && self
                .runner_evidence
                .as_ref()
                .map_or(true, |value| value.trim().is_empty())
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

/// Severity shared by Blocker and Finding.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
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

    #[serde(default)]
    pub pr: Option<PullRequestReference>,

    pub ci_state: String,
    pub checked_at: DateTime<Utc>,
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
}

impl TypedMemoryFields {
    pub fn kind(&self) -> MemoryKind {
        match self {
            Self::Invariant(_) => MemoryKind::Invariant,
            Self::Ruling(_) => MemoryKind::Ruling,
            Self::OpenFinding(_) => MemoryKind::OpenFinding,
            Self::Attempt(_) => MemoryKind::Attempt,
            Self::AntiPattern(_) => MemoryKind::AntiPattern,
            Self::ExactAnchor(_) => MemoryKind::ExactAnchor,
        }
    }

    fn validate(&self) -> AdapterResult<()> {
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
                || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return Err(AdapterError::Validation(format!(
                    "{field} must be a 40- or 64-character hexadecimal SHA"
                )));
            }
            Ok(())
        }

        fn fingerprint(value: &str) -> AdapterResult<()> {
            let digest = value.strip_prefix("sha256:").unwrap_or(value);

            if digest.len() != 64
                || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return Err(AdapterError::Validation(
                    "error_fingerprint must contain a SHA-256 digest".into(),
                ));
            }

            Ok(())
        }

        match self {
            Self::Invariant(fields) => {
                required(&fields.invariant_code, "invariant_code", 128)?;
                required(&fields.approved_by, "approved_by", 128)?;

                if !matches!(
                    fields.scope.as_str(),
                    "global" | "repository" | "work_item"
                ) {
                    return Err(AdapterError::Validation(
                        "invalid invariant scope".into(),
                    ));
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
                    .map_or(false, |value| value.len() > 8192)
                {
                    return Err(AdapterError::Validation(
                        "resolution exceeds 8192 UTF-8 bytes".into(),
                    ));
                }
            }

            Self::Attempt(fields) => {
                if !matches!(
                    fields.attempt_kind.as_str(),
                    "implementation"
                        | "fix"
                        | "test"
                        | "review"
                        | "investigation"
                ) {
                    return Err(AdapterError::Validation(
                        "invalid attempt_kind".into(),
                    ));
                }

                if !matches!(
                    fields.result.as_str(),
                    "succeeded" | "failed" | "inconclusive"
                ) {
                    return Err(AdapterError::Validation(
                        "invalid attempt result".into(),
                    ));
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
                required(
                    &fields.recommended_response,
                    "recommended_response",
                    4096,
                )?;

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

                if !matches!(
                    fields.ci_state.as_str(),
                    "unknown" | "pending" | "passed" | "failed" | "cancelled"
                ) {
                    return Err(AdapterError::Validation(
                        "invalid ci_state".into(),
                    ));
                }

                if let Some(pr) = &fields.pr {
                    if pr.number == 0
                        || !pr.url.starts_with("https://github.com/")
                    {
                        return Err(AdapterError::Validation(
                            "invalid GitHub pull request reference".into(),
                        ));
                    }
                }
            }
        }

        Ok(())
    }
}

/// Persistable v0.2 engineering memory record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedMemoryRecord {
    pub memory_id: String,
    pub work_item_id: String,
    pub memory_type: MemoryKind,
    pub schema_version: u32,
    pub content: String,
    pub status: String,
    pub source_type: MemorySourceType,
    pub source_id: String,
    pub captured_at: DateTime<Utc>,
    pub author_role: MemoryAuthorRole,
    pub authority_class: AuthorityClass,

    #[serde(default)]
    pub supersedes: Option<String>,

    #[serde(default)]
    pub metadata: Value,

    pub fields: TypedMemoryFields,
}

impl TypedMemoryRecord {
    /// Validate common fields, type-specific fields and status compatibility.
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
        required(&self.content, "content", 8192)?;
        required(&self.source_id, "source_id", 128)?;

        if self.schema_version != 1 {
            return Err(AdapterError::Validation(
                "unsupported typed memory schema_version".into(),
            ));
        }

        if self.memory_type != self.fields.kind() {
            return Err(AdapterError::Validation(
                "memory_type does not match typed fields".into(),
            ));
        }

        if self.supersedes.as_deref() == Some(self.memory_id.as_str()) {
            return Err(AdapterError::Validation(
                "a memory record cannot supersede itself".into(),
            ));
        }

        if !self.metadata.is_object() {
            return Err(AdapterError::Validation(
                "metadata must be a JSON object".into(),
            ));
        }

        if self
            .metadata
            .as_object()
            .map_or(false, |metadata| metadata.len() > 128)
        {
            return Err(AdapterError::Validation(
                "metadata exceeds 128 top-level properties".into(),
            ));
        }

        let valid_status = match self.memory_type {
            MemoryKind::OpenFinding => matches!(
                self.status.as_str(),
                "open"
                    | "acknowledged"
                    | "fixed"
                    | "verified"
                    | "rejected"
                    | "superseded"
            ),

            MemoryKind::Invariant | MemoryKind::Ruling => {
                matches!(self.status.as_str(), "active" | "superseded" | "revoked")
            }

            MemoryKind::Attempt => {
                matches!(self.status.as_str(), "started" | "completed" | "aborted")
            }

            MemoryKind::AntiPattern => {
                matches!(self.status.as_str(), "active" | "superseded" | "revoked")
            }

            MemoryKind::ExactAnchor => {
                matches!(self.status.as_str(), "current" | "stale" | "superseded")
            }
        };

        if !valid_status {
            return Err(AdapterError::Validation(
                "status is invalid for memory_type".into(),
            ));
        }

        self.fields.validate()
    }

    /// Compute the v0.2 stable content hash.
    ///
    /// Included:
    /// - work_item_id
    /// - memory_type
    /// - schema_version
    /// - content
    /// - kind-specific fields
    /// - source_type
    /// - source_id
    /// - author_role
    /// - supersedes
    ///
    /// Excluded:
    /// - memory_id
    /// - captured_at
    /// - metadata
    /// - service-side access counters
    ///
    /// Object keys are recursively sorted by UTF-8 byte order.
    /// Array ordering is preserved.
    pub fn stable_content_hash(&self) -> AdapterResult<String> {
        self.validate()?;

        let canonical_record = serde_json::json!({
            "work_item_id": self.work_item_id,
            "memory_type": self.memory_type,
            "schema_version": self.schema_version,
            "content": self.content,
            "fields": self.fields,
            "source_type": self.source_type,
            "source_id": self.source_id,
            "author_role": self.author_role,
            "supersedes": self.supersedes,
        });

        let canonical = canonicalize_json(canonical_record);
        let bytes = serde_json::to_vec(&canonical)?;
        let digest = Sha256::digest(&bytes);

        Ok(format!("sha256:{}", hex::encode(digest)))
    }
}

/// Recursively sort JSON object keys before deterministic serialization.
fn canonicalize_json(value: Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut entries: Vec<_> = object.into_iter().collect();

            entries.sort_by(|left, right| {
                left.0.as_bytes().cmp(right.0.as_bytes())
            });

            let mut canonical = Map::new();

            for (key, value) in entries {
                canonical.insert(key, canonicalize_json(value));
            }

            Value::Object(canonical)
        }

        Value::Array(items) => Value::Array(
            items.into_iter().map(canonicalize_json).collect(),
        ),

        other => other,
    }
}

// ===========================================================================
// Role-scoped compilation
// ===========================================================================

/// Target role for an independently compiled context.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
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
    pub include_types: Option<Vec<MemoryKind>>,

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
            if types.len() > 6 {
                return Err(AdapterError::Validation(
                    "include_types exceeds six memory kinds".into(),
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

/// Result of deterministic context compilation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledContext {
    pub work_item_id: String,
    pub role: CompileRole,
    pub compiler_version: String,
    pub policy_version: String,

    pub max_chars: usize,
    pub used_chars: usize,
    pub entries_included: usize,
    pub entries_omitted: usize,

    pub entries: Vec<TypedMemoryRecord>,

    pub base_sha: Option<String>,
    pub head_sha: Option<String>,

    pub anchor_set_hash: String,
    pub context_hash: String,

    pub compiled_at: DateTime<Utc>,
}

/// Reviewer-only context view.
///
/// This type provides an additional validation boundary. It does not replace
/// storage-side authentication, provenance validation or role filtering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewerContext {
    pub work_item_id: String,
    pub entries: Vec<TypedMemoryRecord>,
}

impl ReviewerContext {
    pub fn try_new(
        work_item_id: String,
        entries: Vec<TypedMemoryRecord>,
    ) -> AdapterResult<Self> {
        if work_item_id.trim().is_empty() {
            return Err(AdapterError::Validation(
                "reviewer context requires work_item_id".into(),
            ));
        }

        for entry in &entries {
            if entry.work_item_id != work_item_id
                || entry.author_role == MemoryAuthorRole::Implementer
                || matches!(
                    entry.memory_type,
                    MemoryKind::Attempt | MemoryKind::AntiPattern
                )
                || entry.source_type == MemorySourceType::Conversation
            {
                return Err(AdapterError::Validation(
                    "reviewer context contains a forbidden record".into(),
                ));
            }
        }

        Ok(Self {
            work_item_id,
            entries,
        })
    }
}

// ===========================================================================
// Existing v0.1 model tests — retained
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

        assert!(matches!(
            entry.validate(),
            Err(AdapterError::Validation(_))
        ));
    }

    #[test]
    fn negative_access_count_fails() {
        let mut entry = sample_entry();
        entry.access_count = -1;

        assert!(matches!(
            entry.validate(),
            Err(AdapterError::Validation(_))
        ));
    }

    #[test]
    fn non_finite_embedding_fails() {
        let mut entry = sample_entry();
        entry.embedding = Some(vec![0.1, f32::NAN]);

        assert!(matches!(
            entry.validate(),
            Err(AdapterError::Validation(_))
        ));
    }

    #[test]
    fn last_access_before_creation_fails() {
        let mut entry = sample_entry();
        entry.last_accessed = entry.created_at - chrono::Duration::seconds(1);

        assert!(matches!(
            entry.validate(),
            Err(AdapterError::Validation(_))
        ));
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

        assert!(matches!(
            entry.validate(),
            Err(AdapterError::Validation(_))
        ));

        let query = Query {
            text: "Rust".into(),
            session_id: None,
            work_item_id: Some("  ".into()),
            limit: 5,
            threshold: 0.5,
        };

        assert!(matches!(
            query.validate(),
            Err(AdapterError::Validation(_))
        ));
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

    // -----------------------------------------------------------------------
    // v0.2 model tests
    // -----------------------------------------------------------------------

    fn sample_finding_transition(
        from: FindingStatus,
        to: FindingStatus,
    ) -> FindingTransition {
        FindingTransition {
            expected_revision: 0,
            from,
            to,
            resolution_anchor_id: None,
            runner_evidence: None,
            reason: None,
        }
    }

    #[test]
    fn finding_open_to_verified_is_forbidden() {
        let transition = sample_finding_transition(
            FindingStatus::Open,
            FindingStatus::Verified,
        );

        assert!(transition.validate().is_err());
    }

    #[test]
    fn finding_open_to_fixed_requires_anchor() {
        let transition = sample_finding_transition(
            FindingStatus::Open,
            FindingStatus::Fixed,
        );

        assert!(transition.validate().is_err());
    }

    #[test]
    fn finding_open_to_fixed_accepts_anchor() {
        let mut transition = sample_finding_transition(
            FindingStatus::Open,
            FindingStatus::Fixed,
        );

        transition.resolution_anchor_id = Some("anchor-001".into());

        assert!(transition.validate().is_ok());
    }

    #[test]
    fn finding_fixed_to_verified_requires_runner_evidence() {
        let transition = sample_finding_transition(
            FindingStatus::Fixed,
            FindingStatus::Verified,
        );

        assert!(transition.validate().is_err());
    }

    #[test]
    fn finding_fixed_to_verified_accepts_runner_evidence() {
        let mut transition = sample_finding_transition(
            FindingStatus::Fixed,
            FindingStatus::Verified,
        );

        transition.runner_evidence = Some("runner-check-001".into());

        assert!(transition.validate().is_ok());
    }

    #[test]
    fn finding_negative_revision_is_rejected() {
        let mut transition = sample_finding_transition(
            FindingStatus::Open,
            FindingStatus::Acknowledged,
        );

        transition.expected_revision = -1;

        assert!(transition.validate().is_err());
    }

    #[test]
    fn reviewer_context_rejects_implementer_records() {
        let record = sample_typed_finding(MemoryAuthorRole::Implementer);

        let result = ReviewerContext::try_new(
            "work-item-001".into(),
            vec![record],
        );

        assert!(result.is_err());
    }

    #[test]
    fn reviewer_context_rejects_attempts() {
        let mut record = sample_typed_finding(MemoryAuthorRole::Reviewer);
        record.memory_type = MemoryKind::Attempt;
        record.fields = TypedMemoryFields::Attempt(AttemptFields {
            attempt_kind: "test".into(),
            base_sha: None,
            head_sha: None,
            result: "succeeded".into(),
            error_fingerprint: None,
            related_findings: vec![],
        });
        record.status = "completed".into();

        let result = ReviewerContext::try_new(
            "work-item-001".into(),
            vec![record],
        );

        assert!(result.is_err());
    }

    fn sample_typed_finding(role: MemoryAuthorRole) -> TypedMemoryRecord {
        TypedMemoryRecord {
            memory_id: "finding-001".into(),
            work_item_id: "work-item-001".into(),
            memory_type: MemoryKind::OpenFinding,
            schema_version: 1,
            content: "A test finding".into(),
            status: "open".into(),
            source_type: MemorySourceType::ExternalReference,
            source_id: "review-001".into(),
            captured_at: Utc::now(),
            author_role: role,
            authority_class: AuthorityClass::FindingEvidence,
            supersedes: None,
            metadata: json!({}),
            fields: TypedMemoryFields::OpenFinding(OpenFindingFields {
                finding_code: "TEST_FINDING".into(),
                severity: FindingSeverity::Major,
                related_anchors: vec![],
                resolution: None,
                resolved_by: None,
                resolved_at: None,
            }),
        }
    }

    #[test]
    fn typed_record_rejects_kind_field_mismatch() {
        let mut record = sample_typed_finding(MemoryAuthorRole::Reviewer);
        record.memory_type = MemoryKind::Attempt;

        assert!(record.validate().is_err());
    }

    #[test]
    fn typed_record_rejects_invalid_finding_code() {
        let mut record = sample_typed_finding(MemoryAuthorRole::Reviewer);

        record.fields = TypedMemoryFields::OpenFinding(OpenFindingFields {
            finding_code: "".into(),
            severity: FindingSeverity::Major,
            related_anchors: vec![],
            resolution: None,
            resolved_by: None,
            resolved_at: None,
        });

        assert!(record.validate().is_err());
    }

    #[test]
    fn typed_record_rejects_self_supersession() {
        let mut record = sample_typed_finding(MemoryAuthorRole::Reviewer);
        record.supersedes = Some(record.memory_id.clone());

        assert!(record.validate().is_err());
    }

    #[test]
    fn typed_record_hash_is_stable() {
        let first = sample_typed_finding(MemoryAuthorRole::Reviewer);
        let mut second = first.clone();

        second.memory_id = "finding-002".into();
        second.captured_at = second.captured_at + chrono::Duration::seconds(10);

        assert_eq!(
            first.stable_content_hash().unwrap(),
            second.stable_content_hash().unwrap()
        );
    }

    #[test]
    fn typed_record_hash_includes_memory_kind() {
        let first = sample_typed_finding(MemoryAuthorRole::Reviewer);
        let first_hash = first.stable_content_hash().unwrap();

        let mut second = first.clone();
        second.memory_type = MemoryKind::Attempt;
        second.fields = TypedMemoryFields::Attempt(AttemptFields {
            attempt_kind: "test".into(),
            base_sha: None,
            head_sha: None,
            result: "succeeded".into(),
            error_fingerprint: None,
            related_findings: vec![],
        });
        second.status = "completed".into();

        let second_hash = second.stable_content_hash().unwrap();

        assert_ne!(first_hash, second_hash);
    }

    #[test]
    fn compile_request_rejects_duplicate_kinds() {
        let request = CompileRequest {
            work_item_id: "work-item-001".into(),
            role: CompileRole::Reviewer,
            max_chars: 1000,
            findings_open_only: true,
            include_types: Some(vec![
                MemoryKind::Invariant,
                MemoryKind::Invariant,
            ]),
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
}
