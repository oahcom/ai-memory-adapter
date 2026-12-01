//! Typed engineering memory contracts and validation.
//!
//! This module defines data types and validation only.
//! It deliberately contains no database, filesystem, network, or storage
//! implementation.
//!
//! Serde naming convention:
//! - Rust fields serialize as snake_case.
//! - Enum variants serialize as snake_case.
//! - Unknown struct fields are rejected.
//! - Optional fields are represented explicitly as Option<T>.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::error::{AdapterError, AdapterResult};

pub const MAX_TYPED_CONTENT_BYTES: usize = 8192;
pub const MAX_COMPILED_CONTEXT_BYTES: usize = 8192;
pub const MAX_COMPILED_CONTEXT_ENTRIES: usize = 50;
pub const MAX_COMPILED_RESPONSE_LINE_BYTES: usize = 65536;

/// Typed engineering record categories.
///
/// Reviewer visibility is determined by the closed allowlist in
/// `is_reviewer_visible`; it is never controlled by record metadata.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecordType {
    FrozenSpec,
    Charter,
    ImplementationNote,
    ExecutionResult,
    DeterministicCheck,
    DecisionRecord,
    ReferenceMaterial,
}

impl RecordType {
    /// Returns true only for record types permitted in reviewer context.
    ///
    /// Execution results are deliberately excluded from direct inclusion.
    /// A deterministic check record may carry an immutable reference to
    /// machine-produced output.
    pub fn is_reviewer_visible(self) -> bool {
        matches!(
            self,
            Self::FrozenSpec | Self::Charter | Self::DeterministicCheck
        )
    }
}

/// Provenance source categories retained from contract v0.1.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceSourceType {
    Conversation,
    UserInstruction,
    ExecutionResult,
    ExternalReference,
}

/// Provenance attached to a typed record.
///
/// `captured_at` is normalized by chrono to UTC.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TypedProvenance {
    pub source_type: ProvenanceSourceType,
    pub source_id: String,
    pub captured_at: DateTime<Utc>,
}

impl TypedProvenance {
    pub fn validate(&self) -> AdapterResult<()> {
        if self.source_id.trim().is_empty() {
            return Err(validation_error(
                "provenance.source_id must not be empty",
            ));
        }
        Ok(())
    }
}

/// Immutable ExactAnchor CI observation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CiState {
    Unknown,
    Pending,
    Pass,
    Fail,
    Neutral,
}

/// The sole authority for mutable repository/PR state.
///
/// Records reference `anchor_id`; they must not duplicate repo, PR,
/// base SHA, head SHA, or CI state as independent mutable fields.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExactAnchor {
    pub anchor_id: Uuid,
    pub work_item_id: String,
    pub repo: String,
    pub pr: u64,
    pub base_sha: String,
    pub head_sha: String,
    pub ci_state: CiState,
    pub created_at: DateTime<Utc>,
}

impl ExactAnchor {
    pub fn validate(&self) -> AdapterResult<()> {
        validate_work_item_id(&self.work_item_id)?;

        if self.repo.trim().is_empty() || !is_owner_repository(&self.repo) {
            return Err(validation_error(
                "repo must be a non-empty owner/repository identifier",
            ));
        }

        if self.pr == 0 {
            return Err(validation_error("pr must be a positive integer"));
        }

        validate_git_sha(&self.base_sha, "base_sha")?;
        validate_git_sha(&self.head_sha, "head_sha")?;

        Ok(())
    }
}

/// Typed engineering memory record.
///
/// `anchor_id` is the only reference to mutable repository/PR state.
/// `structured_data` must not duplicate ExactAnchor fields.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TypedMemoryRecord {
    pub record_id: Uuid,
    pub work_item_id: String,
    pub session_id: Option<String>,
    pub record_type: RecordType,
    pub anchor_id: Uuid,
    pub source_ref: String,
    pub content: String,
    pub structured_data: Value,
    pub provenance: TypedProvenance,
    pub created_at: DateTime<Utc>,
}

impl TypedMemoryRecord {
    pub fn validate(&self) -> AdapterResult<()> {
        validate_work_item_id(&self.work_item_id).map_err(|error| {
            AdapterError::InvalidRecord(error.to_string())
        })?;

        if self
            .session_id
            .as_ref()
            .is_some_and(|value| value.trim().is_empty())
        {
            return Err(AdapterError::InvalidRecord(
                "session_id must not be empty when provided".into(),
            ));
        }

        if self.source_ref.trim().is_empty() {
            return Err(AdapterError::InvalidRecord(
                "source_ref must not be empty".into(),
            ));
        }

        if self.content.trim().is_empty() {
            return Err(AdapterError::InvalidRecord(
                "content must not be empty".into(),
            ));
        }

        if self.content.len() > MAX_TYPED_CONTENT_BYTES {
            return Err(AdapterError::InvalidRecord(format!(
                "content exceeds the {MAX_TYPED_CONTENT_BYTES}-byte UTF-8 limit"
            )));
        }

        if !self.structured_data.is_object() {
            return Err(AdapterError::InvalidRecord(
                "structured_data must be a JSON object".into(),
            ));
        }

        if structured_data_contains_anchor_authority(&self.structured_data) {
            return Err(AdapterError::InvalidRecord(
                "structured_data must reference anchor_id and must not duplicate ExactAnchor fields"
                    .into(),
            ));
        }

        self.provenance.validate().map_err(|error| {
            AdapterError::InvalidRecord(error.to_string())
        })?;

        Ok(())
    }

    pub fn validate_for_role(&self, role: CompileRole) -> AdapterResult<()> {
        self.validate()?;

        if role == CompileRole::Reviewer && !self.record_type.is_reviewer_visible() {
            return Err(AdapterError::ReviewerScopeViolation(
                "record type is not reviewer-visible".into(),
            ));
        }

        Ok(())
    }
}

/// Context compiler role.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompileRole {
    Implementer,
    Reviewer,
}

/// Explicit context output budget.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ContextBudget {
    pub max_output_bytes: usize,
    pub max_entries: usize,
}

impl ContextBudget {
    pub fn validate(&self) -> AdapterResult<()> {
        if !(1..=MAX_COMPILED_CONTEXT_BYTES).contains(&self.max_output_bytes) {
            return Err(AdapterError::ContextBudgetInvalid(format!(
                "max_output_bytes must be between 1 and {MAX_COMPILED_CONTEXT_BYTES}"
            )));
        }

        if !(1..=MAX_COMPILED_CONTEXT_ENTRIES).contains(&self.max_entries) {
            return Err(AdapterError::ContextBudgetInvalid(format!(
                "max_entries must be between 1 and {MAX_COMPILED_CONTEXT_ENTRIES}"
            )));
        }

        Ok(())
    }
}

/// Input to role-aware context compilation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CompileContextRequest {
    pub work_item_id: String,
    pub session_id: Option<String>,
    pub anchor_id: Uuid,
    pub role: CompileRole,
    pub budget: ContextBudget,
}

impl CompileContextRequest {
    pub fn validate(&self) -> AdapterResult<()> {
        validate_work_item_id(&self.work_item_id)?;
        self.budget.validate()?;

        if self
            .session_id
            .as_ref()
            .is_some_and(|value| value.trim().is_empty())
        {
            return Err(validation_error(
                "session_id must not be empty when provided",
            ));
        }

        Ok(())
    }
}

/// Fixed truncation priority. Lower numeric rank means higher priority.
///
/// The compiler must use this order and stable record_id ordering within
/// each priority class. It must not use similarity score or access count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContextPriority {
    Charter = 0,
    FrozenSpec = 1,
    DeterministicCheck = 2,
    ExecutionResultReference = 3,
    OpenFinding = 4,
    InProgressFinding = 5,
    ImplementationNote = 6,
    OtherImplementerReference = 7,
}

impl ContextPriority {
    pub fn for_record(record_type: RecordType, role: CompileRole) -> AdapterResult<Self> {
    let priority = match record_type {
        RecordType::Charter => Self::Charter,
        RecordType::FrozenSpec => Self::FrozenSpec,
        RecordType::DeterministicCheck => Self::DeterministicCheck,
        RecordType::ExecutionResult if role == CompileRole::Implementer => {
            Self::ExecutionResultReference
        }
        RecordType::ImplementationNote if role == CompileRole::Implementer => {
            Self::ImplementationNote
        }
        RecordType::DecisionRecord | RecordType::ReferenceMaterial
            if role == CompileRole::Implementer =>
        {
            Self::OtherImplementerReference
        }
        RecordType::ImplementationNote | RecordType::ExecutionResult
            if role == CompileRole::Reviewer =>
        {
            return Err(AdapterError::ReviewerScopeViolation(
                "record type is not eligible for reviewer context".into(),
            ));
        }
        _ => {
            return Err(validation_error(
                "record type is not eligible for the requested context role",
            ));
        }
    };

    Ok(priority)
}
}

/// Finding severity.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FindingSeverity {
    Critical,
    High,
    Medium,
    Low,
    Info,
}

/// Finding lifecycle state.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    Open,
    InProgress,
    Closed,
}

/// Only lifecycle transition permitted by v0.2 outside the explicit close action.
/// Same-state updates are permitted and are not lifecycle transitions.
pub const ALLOWED_FINDING_TRANSITIONS: &[(FindingStatus, FindingStatus)] =
    &[(FindingStatus::Open, FindingStatus::InProgress)];

impl FindingStatus {
    pub fn allows_transition_to(self, target: Self) -> bool {
        self == target
            || ALLOWED_FINDING_TRANSITIONS
                .iter()
                .any(|(from, to)| *from == self && *to == target)
    }
}

/// First-class engineering finding.
///
/// A closed finding must carry the exact closing head and at least one
/// evidence reference. Closure without evidence is invalid.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub finding_id: Uuid,
    pub work_item_id: String,
    pub anchor_id: Uuid,
    pub finding_key: String,
    pub severity: FindingSeverity,
    pub status: FindingStatus,
    pub description: String,
    pub source_refs: Vec<String>,
    pub opened_at: DateTime<Utc>,
    pub closing_head_sha: Option<String>,
    pub close_evidence_refs: Option<Vec<String>>,
    pub closed_at: Option<DateTime<Utc>>,
}

impl Finding {
    pub fn validate(&self) -> AdapterResult<()> {
        validate_work_item_id(&self.work_item_id).map_err(|error| {
            AdapterError::InvalidFinding(error.to_string())
        })?;

        if self.finding_key.trim().is_empty() {
            return Err(AdapterError::InvalidFinding(
                "finding_key must not be empty".into(),
            ));
        }

        if self.description.trim().is_empty() {
            return Err(AdapterError::InvalidFinding(
                "finding description must not be empty".into(),
            ));
        }

        if self.source_refs.iter().any(|value| value.trim().is_empty()) {
            return Err(AdapterError::InvalidFinding(
                "finding source_refs must not contain empty references".into(),
            ));
        }

        match self.status {
            FindingStatus::Open | FindingStatus::InProgress => {
                if self.closing_head_sha.is_some()
                    || self.close_evidence_refs.is_some()
                    || self.closed_at.is_some()
                {
                    return Err(AdapterError::InvalidFinding(
                        "non-closed finding must not contain closure fields".into(),
                    ));
                }
            }
            FindingStatus::Closed => {
                let closing_head_sha = self.closing_head_sha.as_deref().ok_or_else(|| {
                    AdapterError::FindingCloseEvidenceRequired(
                        "closed finding requires closing_head_sha".into(),
                    )
                })?;

                validate_git_sha(closing_head_sha, "closing_head_sha").map_err(|error| {
                    AdapterError::FindingCloseEvidenceRequired(error.to_string())
                })?;

                let evidence = self.close_evidence_refs.as_ref().ok_or_else(|| {
                    AdapterError::FindingCloseEvidenceRequired(
                        "closed finding requires close_evidence_refs".into(),
                    )
                })?;

                if evidence.is_empty() || evidence.iter().any(|value| value.trim().is_empty()) {
                    return Err(AdapterError::FindingCloseEvidenceRequired(
                        "closed finding requires non-empty close evidence references".into(),
                    ));
                }

                if self.closed_at.is_none() {
                    return Err(AdapterError::FindingCloseEvidenceRequired(
                        "closed finding requires closed_at".into(),
                    ));
                }
            }
        }

        Ok(())
    }
}

/// Explicit evidence-bearing finding close action.
///
/// A caller cannot close a finding by setting `FindingStatus::Closed` alone.
/// The close action must carry a valid SHA and at least one evidence reference.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FindingCloseAction {
    pub finding_id: Uuid,
    pub closing_head_sha: String,
    pub close_evidence_refs: Vec<String>,
    pub closed_at: DateTime<Utc>,
}

impl FindingCloseAction {
    pub fn validate(&self) -> AdapterResult<()> {
        if self.closing_head_sha.trim().is_empty() {
            return Err(AdapterError::FindingCloseEvidenceRequired(
                "closing_head_sha must not be empty".into(),
            ));
        }

        // A malformed SHA is a close-evidence failure too. Do not allow the
        // generic Validation variant to escape into the stdio error mapper.
        validate_git_sha(&self.closing_head_sha, "closing_head_sha").map_err(|error| {
            AdapterError::FindingCloseEvidenceRequired(format!(
                "closing_head_sha is invalid: {error}"
            ))
        })?;

        if self.close_evidence_refs.is_empty() {
            return Err(AdapterError::FindingCloseEvidenceRequired(
                "finding close requires at least one evidence reference".into(),
            ));
        }

        if self
            .close_evidence_refs
            .iter()
            .any(|reference| reference.trim().is_empty())
        {
            return Err(AdapterError::FindingCloseEvidenceRequired(
                "finding close evidence references must not be empty".into(),
            ));
        }

        Ok(())
    }
}

/// Truncation reason returned by the context compiler.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TruncationReason {
    None,
    ByteLimit,
    EntryLimit,
    ByteAndEntryLimits,
}

/// A complete typed record included in compiled context.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CompiledContextEntry {
    pub record_id: Uuid,
    pub record_type: RecordType,
    pub source_ref: String,
    pub content: String,
    pub structured_data: Value,
    pub provenance: TypedProvenance,
}

/// A first-class Finding included in implementer context.
///
/// Finding identity is deliberately distinct from `record_id` and
/// `RecordType`; this object is never persisted in `typed_memory_records`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CompiledFindingEntry {
    pub finding_id: Uuid,
    pub finding_key: String,
    pub anchor_id: Uuid,
    pub severity: FindingSeverity,
    pub status: FindingStatus,
    pub description: String,
    pub source_refs: Vec<String>,
    pub closing_head_sha: Option<String>,
    pub close_evidence_refs: Option<Vec<String>>,
}

/// Heterogeneous context item.
///
/// `untagged` preserves the direct object shape of record entries while
/// distinguishing findings by their disjoint `finding_id` field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum CompiledContextItem {
    Record(CompiledContextEntry),
    Finding(CompiledFindingEntry),
}

impl CompiledContextItem {
    pub fn validate_for_role(&self, role: CompileRole) -> AdapterResult<()> {
    match self {
        Self::Record(entry) => {
            if role == CompileRole::Reviewer
                && !entry.record_type.is_reviewer_visible()
            {
                return Err(AdapterError::ReviewerScopeViolation(
                    "prohibited record in reviewer result".into(),
                ));
            }

            if entry.source_ref.trim().is_empty() {
                return Err(validation_error(
                    "compiled context source_ref must not be empty",
                ));
            }

            if entry.content.trim().is_empty() {
                return Err(validation_error(
                    "compiled context content must not be empty",
                ));
            }

            entry.provenance.validate()
        }
        Self::Finding(finding) => {
            if role == CompileRole::Reviewer {
                return Err(AdapterError::ReviewerScopeViolation(
                    "reviewer context must contain zero findings".into(),
                ));
            }

            if finding.finding_key.trim().is_empty()
                || finding.description.trim().is_empty()
                || finding.source_refs.iter().any(|value| value.trim().is_empty())
            {
                return Err(validation_error(
                    "compiled finding identity, description, and source references must be non-empty",
                ));
            }

            match finding.status {
                FindingStatus::Open | FindingStatus::InProgress => {
                    if finding.closing_head_sha.is_some()
                        || finding.close_evidence_refs.is_some()
                    {
                        return Err(validation_error(
                            "non-closed compiled finding must not contain closure fields",
                        ));
                    }
                }
                FindingStatus::Closed => {
                    let sha = finding.closing_head_sha.as_deref().ok_or_else(|| {
                        AdapterError::FindingCloseEvidenceRequired(
                            "closed compiled finding requires closing_head_sha".into(),
                        )
                    })?;

                    validate_git_sha(sha, "closing_head_sha")?;

                    let refs = finding.close_evidence_refs.as_ref().ok_or_else(|| {
                        AdapterError::FindingCloseEvidenceRequired(
                            "closed compiled finding requires close evidence".into(),
                        )
                    })?;

                    if refs.is_empty() || refs.iter().any(|value| value.trim().is_empty()) {
                        return Err(AdapterError::FindingCloseEvidenceRequired(
                            "closed compiled finding requires non-empty close evidence".into(),
                        ));
                    }
                }
            }

            Ok(())
        }
    }
}
}

/// Budget accounting returned by the compiler.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ContextBudgetReport {
    pub max_output_bytes: usize,
    pub max_entries: usize,
    pub output_bytes: usize,
    pub entries_included: usize,
    pub entries_omitted: usize,
}

/// Complete context compilation result.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CompileContextResult {
    pub work_item_id: String,
    pub anchor_id: Uuid,
    pub role: CompileRole,
    pub budget: ContextBudgetReport,
    pub truncated: bool,
    pub truncation_reason: TruncationReason,
    pub entries: Vec<CompiledContextItem>,
}

impl CompileContextResult {
    /// Validate result invariants and the serialized result byte budget.
    ///
    /// `output_bytes` is the UTF-8 byte length of this complete serialized
    /// result object, including JSON keys, values, separators, and escaping.
    pub fn validate(&self, requested_budget: &ContextBudget) -> AdapterResult<()> {
    requested_budget.validate()?;
    validate_work_item_id(&self.work_item_id)?;

    if self.entries.len() > requested_budget.max_entries {
        return Err(validation_error("compiled context exceeds max_entries"));
    }

    if self.budget.max_output_bytes != requested_budget.max_output_bytes
        || self.budget.max_entries != requested_budget.max_entries
    {
        return Err(validation_error(
            "context budget report does not match the request",
        ));
    }

    if self.budget.entries_included != self.entries.len() {
        return Err(validation_error(
            "entries_included does not match entries length",
        ));
    }

    if self.truncated != (self.budget.entries_omitted > 0) {
        return Err(validation_error("truncated must match entries_omitted"));
    }

    if !self.truncated && self.truncation_reason != TruncationReason::None {
        return Err(validation_error(
            "untruncated result must use truncation_reason none",
        ));
    }

    if self.truncated && self.truncation_reason == TruncationReason::None {
        return Err(validation_error(
            "truncated result must specify a truncation reason",
        ));
    }

    for entry in &self.entries {
        entry.validate_for_role(self.role)?;

        if let CompiledContextItem::Finding(finding) = entry {
            if finding.anchor_id != self.anchor_id {
                return Err(AdapterError::AnchorMismatch(
                    "compiled finding ExactAnchor does not match result anchor_id".into(),
                ));
            }
        }
    }

    let actual_bytes = serde_json::to_vec(self)?.len();

    if actual_bytes > requested_budget.max_output_bytes {
        return Err(AdapterError::ContextBudgetExceeded(
            "serialized result exceeds max_output_bytes".into(),
        ));
    }

    if self.budget.output_bytes != actual_bytes {
        return Err(validation_error(
            "output_bytes does not match serialized result byte length",
        ));
    }

    Ok(())
}
}

/// Validate the canonical v0.1 WorkItem identifier form.
pub fn validate_work_item_id(value: &str) -> AdapterResult<()> {
    let Some(uuid_text) = value.strip_prefix("wi_") else {
        return Err(validation_error(
            "work_item_id must use wi_<UUIDv4> format",
        ));
    };

    if uuid_text.len() != 36 {
        return Err(validation_error(
            "work_item_id UUID must use canonical 36-character form",
        ));
    }

    let parsed = Uuid::parse_str(uuid_text)
        .map_err(|_| validation_error("work_item_id must contain a valid UUID"))?;

    if parsed.get_version_num() != 4 || parsed.to_string() != uuid_text {
        return Err(validation_error(
            "work_item_id must contain a lowercase canonical UUIDv4",
        ));
    }

    Ok(())
}

/// Validate a lowercase 40- or 64-character Git object SHA.
pub fn validate_git_sha(value: &str, field: &str) -> AdapterResult<()> {
    if !matches!(value.len(), 40 | 64)
        || value.bytes().any(|byte| {
            !byte.is_ascii_digit() && !(b'a'..=b'f').contains(&byte)
        })
    {
        return Err(validation_error(format!(
            "{field} must be a lowercase 40- or 64-character hexadecimal SHA"
        )));
    }

    Ok(())
}

fn is_owner_repository(value: &str) -> bool {
    let mut parts = value.split('/');
    let owner = parts.next().unwrap_or_default();
    let repository = parts.next().unwrap_or_default();

    !owner.trim().is_empty()
        && !repository.trim().is_empty()
        && parts.next().is_none()
        && !owner.contains(char::is_whitespace)
        && !repository.contains(char::is_whitespace)
}

/// Prevent typed records from creating a second authority for mutable
/// ExactAnchor fields. `anchor_id` is the only permitted anchor reference.
fn structured_data_contains_anchor_authority(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return true;
    };

    const RESERVED_KEYS: [&str; 5] = [
        "repo",
        "pr",
        "base_sha",
        "head_sha",
        "ci_state",
    ];

    RESERVED_KEYS.iter().any(|key| object.contains_key(*key))
}

fn validation_error(message: impl Into<String>) -> AdapterError {
    AdapterError::Validation(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_work_item_id() -> String {
        "wi_550e8400-e29b-41d4-a716-446655440000".to_owned()
    }

    fn valid_sha() -> String {
        "0123456789abcdef0123456789abcdef01234567".to_owned()
    }

    fn valid_anchor() -> ExactAnchor {
        ExactAnchor {
            anchor_id: Uuid::new_v4(),
            work_item_id: valid_work_item_id(),
            repo: "oahcom/ai-memory-adapter".to_owned(),
            pr: 123,
            base_sha: valid_sha(),
            head_sha: "abcdefabcdefabcdefabcdefabcdefabcdefabcd".to_owned(),
            ci_state: CiState::Pending,
            created_at: Utc::now(),
        }
    }

    fn valid_provenance() -> TypedProvenance {
        TypedProvenance {
            source_type: ProvenanceSourceType::UserInstruction,
            source_id: "session-001".to_owned(),
            captured_at: Utc::now(),
        }
    }

    fn valid_record(record_type: RecordType) -> TypedMemoryRecord {
        TypedMemoryRecord {
            record_id: Uuid::new_v4(),
            work_item_id: valid_work_item_id(),
            session_id: Some("session-001".to_owned()),
            record_type,
            anchor_id: Uuid::new_v4(),
            source_ref: "repo://docs/spec.md#acceptance".to_owned(),
            content: "Preserve the legacy contract.".to_owned(),
            structured_data: serde_json::json!({
                "acceptance_id": "AC-001"
            }),
            provenance: valid_provenance(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn work_item_id_requires_canonical_uuid_v4() {
        assert!(validate_work_item_id(&valid_work_item_id()).is_ok());
        assert!(validate_work_item_id("wi_not-a-uuid").is_err());
        assert!(
            validate_work_item_id("wi_550E8400-E29B-41D4-A716-446655440000").is_err()
        );
    }

    #[test]
    fn exact_anchor_requires_valid_repository_and_shas() {
        assert!(valid_anchor().validate().is_ok());

        let mut invalid = valid_anchor();
        invalid.head_sha = "not-a-sha".to_owned();

        assert!(invalid.validate().is_err());
    }

    #[test]
    fn exact_anchor_requires_owner_repository_form() {
        let mut invalid = valid_anchor();
        invalid.repo = "ai-memory-adapter".to_owned();

        assert!(invalid.validate().is_err());
    }

    #[test]
    fn typed_record_requires_object_structured_data() {
        let mut record = valid_record(RecordType::FrozenSpec);
        record.structured_data = Value::String("not an object".to_owned());

        assert!(record.validate().is_err());
    }

    #[test]
    fn typed_record_rejects_duplicated_anchor_authority() {
        let mut record = valid_record(RecordType::FrozenSpec);
        record.structured_data = serde_json::json!({
            "acceptance_id": "AC-001",
            "head_sha": valid_sha()
        });

        assert!(record.validate().is_err());
    }

    #[test]
    fn typed_record_enforces_utf8_byte_limit() {
        let mut record = valid_record(RecordType::FrozenSpec);
        record.content = "é".repeat(MAX_TYPED_CONTENT_BYTES / 2 + 1);

        assert!(record.content.len() > MAX_TYPED_CONTENT_BYTES);
        assert!(record.validate().is_err());
    }

    #[test]
    fn reviewer_allowlist_excludes_implementer_narrative() {
        let frozen_spec = valid_record(RecordType::FrozenSpec);
        assert!(
            frozen_spec
                .validate_for_role(CompileRole::Reviewer)
                .is_ok()
        );

        let implementation_note = valid_record(RecordType::ImplementationNote);
        assert!(
            implementation_note
                .validate_for_role(CompileRole::Reviewer)
                .is_err()
        );
    }

    #[test]
    fn reviewer_allowlist_is_closed() {
        assert!(RecordType::FrozenSpec.is_reviewer_visible());
        assert!(RecordType::Charter.is_reviewer_visible());
        assert!(RecordType::DeterministicCheck.is_reviewer_visible());

        assert!(!RecordType::ImplementationNote.is_reviewer_visible());
        assert!(!RecordType::ExecutionResult.is_reviewer_visible());
        assert!(!RecordType::DecisionRecord.is_reviewer_visible());
        assert!(!RecordType::ReferenceMaterial.is_reviewer_visible());
    }

    #[test]
    fn context_budget_enforces_absolute_limits() {
        assert!(
            ContextBudget {
                max_output_bytes: 8192,
                max_entries: 50,
            }
            .validate()
            .is_ok()
        );

        assert!(
            ContextBudget {
                max_output_bytes: 8193,
                max_entries: 50,
            }
            .validate()
            .is_err()
        );

        assert!(
            ContextBudget {
                max_output_bytes: 8192,
                max_entries: 51,
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn context_priority_is_deterministic() {
        assert!(
            ContextPriority::Charter < ContextPriority::FrozenSpec
        );
        assert!(
            ContextPriority::FrozenSpec < ContextPriority::DeterministicCheck
        );
        assert!(
            ContextPriority::DeterministicCheck
                < ContextPriority::ImplementationNote
        );
    }

    #[test]
    fn finding_cannot_close_without_sha_and_evidence() {
        let finding = Finding {
            finding_id: Uuid::new_v4(),
            work_item_id: valid_work_item_id(),
            anchor_id: Uuid::new_v4(),
            finding_key: "BF-001".to_owned(),
            severity: FindingSeverity::High,
            status: FindingStatus::Closed,
            description: "Missing acceptance evidence.".to_owned(),
            source_refs: vec!["repo://review/report.md".to_owned()],
            opened_at: Utc::now(),
            closing_head_sha: None,
            close_evidence_refs: None,
            closed_at: Some(Utc::now()),
        };

        assert!(finding.validate().is_err());
    }

    #[test]
    fn finding_close_action_requires_valid_sha_and_evidence() {
        let valid = FindingCloseAction {
            finding_id: Uuid::new_v4(),
            closing_head_sha: valid_sha(),
            close_evidence_refs: vec![
                "repo://checks/test-report.json".to_owned(),
            ],
            closed_at: Utc::now(),
        };

        assert!(valid.validate().is_ok());

        let invalid = FindingCloseAction {
            finding_id: Uuid::new_v4(),
            closing_head_sha: valid_sha(),
            close_evidence_refs: Vec::new(),
            closed_at: Utc::now(),
        };

        assert!(invalid.validate().is_err());
    }

    #[test]
    fn finding_close_action_rejects_malformed_sha() {
        let invalid = FindingCloseAction {
            finding_id: Uuid::new_v4(),
            closing_head_sha: "not-a-sha".to_owned(),
            close_evidence_refs: vec![
                "repo://checks/test-report.json".to_owned(),
            ],
            closed_at: Utc::now(),
        };

        assert!(invalid.validate().is_err());
    }

    #[test]
    fn serde_uses_snake_case_for_enum_values() {
        assert_eq!(
            serde_json::to_string(&RecordType::FrozenSpec).unwrap(),
            "\"frozen_spec\""
        );

        assert_eq!(
            serde_json::to_string(&CompileRole::Reviewer).unwrap(),
            "\"reviewer\""
        );

        assert_eq!(
            serde_json::to_string(&FindingStatus::InProgress).unwrap(),
            "\"in_progress\""
        );
    }
}
