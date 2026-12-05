use chrono::DateTime;
use chrono::FixedOffset;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;
use std::collections::HashSet;
use thiserror::Error;

pub const MAX_MEMORY_ID_BYTES: usize = 128;
pub const MAX_WORK_ITEM_ID_BYTES: usize = 128;
pub const MAX_SOURCE_ID_BYTES: usize = 128;
pub const MAX_CONTENT_BYTES: usize = 8192;
pub const MAX_METADATA_PROPERTIES: usize = 128;
pub const MAX_ASSOCIATED_IDS: usize = 32;
pub const MAX_PAGE_SIZE: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryType {
    Blocker,
    Finding,
    Invariant,
    Ruling,
    Attempt,
    AntiPattern,
    Anchor,
}

impl MemoryType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blocker => "blocker",
            Self::Finding => "finding",
            Self::Invariant => "invariant",
            Self::Ruling => "ruling",
            Self::Attempt => "attempt",
            Self::AntiPattern => "anti_pattern",
            Self::Anchor => "anchor",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceType {
    Conversation,
    UserInstruction,
    ExecutionResult,
    ExternalReference,
}

impl SourceType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Conversation => "conversation",
            Self::UserInstruction => "user_instruction",
            Self::ExecutionResult => "execution_result",
            Self::ExternalReference => "external_reference",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorRole {
    Coordinator,
    Implementer,
    Reviewer,
    System,
}

impl AuthorRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Coordinator => "coordinator",
            Self::Implementer => "implementer",
            Self::Reviewer => "reviewer",
            Self::System => "system",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "memory_type", rename_all = "snake_case")]
pub enum MemoryTypeData {
    Blocker {
        finding_code: String,
        #[serde(default)]
        related_anchors: Vec<String>,
        resolved_by: Option<String>,
        resolved_at: Option<String>,
        #[serde(default)]
        rejection_evidence: Option<String>,
    },
    Finding {
        finding_code: String,
        #[serde(default)]
        related_anchors: Vec<String>,
        resolution: Option<String>,
        resolved_by: Option<String>,
        resolved_at: Option<String>,
        #[serde(default)]
        rejection_evidence: Option<String>,
    },
    Invariant {
        invariant_code: String,
        scope: String,
        priority: String,
        approved_by: String,
        effective_at: String,
        #[serde(default)]
        revocation_reason: Option<String>,
    },
    Ruling {
        ruling_code: String,
        decision: String,
        rationale: String,
        approved_by: String,
        effective_at: String,
        #[serde(default)]
        revocation_reason: Option<String>,
    },
    Attempt {
        attempt_kind: String,
        base_sha: Option<String>,
        head_sha: Option<String>,
        result: Option<String>,
        error_fingerprint: Option<String>,
        #[serde(default)]
        related_findings: Vec<String>,
    },
    AntiPattern {
        pattern_code: String,
        error_fingerprint: Option<String>,
        occurrence_count: u64,
        recommended_response: String,
        #[serde(default)]
        related_attempts: Vec<String>,
    },
    Anchor {
        repo: String,
        base_sha: String,
        head_sha: String,
        pr: Option<PullRequest>,
        ci_state: String,
        checked_at: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
}

impl MemoryTypeData {
    pub fn memory_type(&self) -> MemoryType {
        match self {
            Self::Blocker { .. } => MemoryType::Blocker,
            Self::Finding { .. } => MemoryType::Finding,
            Self::Invariant { .. } => MemoryType::Invariant,
            Self::Ruling { .. } => MemoryType::Ruling,
            Self::Attempt { .. } => MemoryType::Attempt,
            Self::AntiPattern { .. } => MemoryType::AntiPattern,
            Self::Anchor { .. } => MemoryType::Anchor,
        }
    }

    fn validate(
        &self,
        status: &str,
        role: AuthorRole,
        source: SourceType,
    ) -> Result<(), EngineeringMemoryError> {
        match self {
            Self::Blocker {
                finding_code,
                related_anchors,
                resolved_by,
                resolved_at,
                rejection_evidence,
            } => {
                validate_identifier(finding_code, "finding_code", 128)?;
                validate_ids(related_anchors, "related_anchors")?;
                validate_optional_identifier(resolved_by.as_deref(), "resolved_by")?;
                validate_optional_timestamp(resolved_at.as_deref())?;
                validate_status(
                    status,
                    &["open", "acknowledged", "resolved", "rejected", "superseded"],
                )?;
                if status == "resolved" && (resolved_by.is_none() || resolved_at.is_none()) {
                    return Err(invalid_status(
                        "resolved Blocker requires resolved_by and resolved_at",
                    ));
                }
                if status == "rejected" && rejection_evidence.as_deref().is_none_or(str::is_empty) {
                    return Err(invalid_status(
                        "rejected Blocker requires rejection_evidence",
                    ));
                }
                if status == "open" && (resolved_by.is_some() || resolved_at.is_some()) {
                    return Err(invalid_status(
                        "open Blocker cannot contain resolution fields",
                    ));
                }
            }
            Self::Finding {
                finding_code,
                related_anchors,
                resolution,
                resolved_by,
                resolved_at,
                rejection_evidence,
            } => {
                validate_identifier(finding_code, "finding_code", 128)?;
                validate_ids(related_anchors, "related_anchors")?;
                validate_optional_length(resolution.as_deref(), 8192, "resolution")?;
                validate_optional_identifier(resolved_by.as_deref(), "resolved_by")?;
                validate_optional_timestamp(resolved_at.as_deref())?;
                validate_status(
                    status,
                    &["open", "acknowledged", "resolved", "rejected", "superseded"],
                )?;
                if status == "resolved"
                    && (resolution.as_deref().is_none_or(str::is_empty)
                        || resolved_by.is_none()
                        || resolved_at.is_none())
                {
                    return Err(invalid_status(
                        "resolved Finding requires resolution, resolved_by and resolved_at",
                    ));
                }
                if status == "rejected" && rejection_evidence.as_deref().is_none_or(str::is_empty) {
                    return Err(invalid_status(
                        "rejected Finding requires rejection_evidence",
                    ));
                }
                if status == "open"
                    && (resolution.is_some() || resolved_by.is_some() || resolved_at.is_some())
                {
                    return Err(invalid_status(
                        "open Finding cannot contain resolution fields",
                    ));
                }
            }
            Self::Invariant {
                invariant_code,
                scope,
                priority,
                approved_by,
                effective_at,
                revocation_reason,
            } => {
                validate_identifier(invariant_code, "invariant_code", 128)?;
                if !["global", "repository", "work_item"].contains(&scope.as_str()) {
                    return Err(invalid_status("invalid Invariant scope"));
                }
                if priority != "frozen" {
                    return Err(invalid_status("Invariant priority must be frozen"));
                }
                validate_identifier(approved_by, "approved_by", 128)?;
                validate_timestamp(effective_at)?;
                validate_status(status, &["active", "superseded", "revoked"])?;
                if status == "active" && role == AuthorRole::Implementer {
                    return Err(EngineeringMemoryError::ScopeViolation(
                        "Implementer cannot create an active Invariant".into(),
                    ));
                }
                if status == "active" && approved_by.is_empty() {
                    return Err(EngineeringMemoryError::ScopeViolation(
                        "active Invariant requires an approval source".into(),
                    ));
                }
                if status == "revoked" && revocation_reason.as_deref().is_none_or(str::is_empty) {
                    return Err(invalid_status(
                        "revoked Invariant requires revocation_reason",
                    ));
                }
            }
            Self::Ruling {
                ruling_code,
                decision,
                rationale,
                approved_by,
                effective_at,
                revocation_reason,
            } => {
                validate_identifier(ruling_code, "ruling_code", 128)?;
                validate_length(decision, 2048, "decision")?;
                validate_length(rationale, 4096, "rationale")?;
                validate_identifier(approved_by, "approved_by", 128)?;
                validate_timestamp(effective_at)?;
                validate_status(status, &["active", "superseded", "revoked"])?;
                if status == "active" && role != AuthorRole::Coordinator {
                    return Err(EngineeringMemoryError::ScopeViolation(
                        "active Ruling requires Coordinator role".into(),
                    ));
                }
                if status == "active" && source != SourceType::UserInstruction {
                    return Err(EngineeringMemoryError::ScopeViolation(
                        "active Ruling requires an Owner-decision source".into(),
                    ));
                }
                if status == "revoked" && revocation_reason.as_deref().is_none_or(str::is_empty) {
                    return Err(invalid_status("revoked Ruling requires revocation_reason"));
                }
            }
            Self::Attempt {
                attempt_kind,
                base_sha,
                head_sha,
                result,
                error_fingerprint,
                related_findings,
            } => {
                if !["implementation", "fix", "test", "review", "investigation"]
                    .contains(&attempt_kind.as_str())
                {
                    return Err(invalid_status("invalid attempt_kind"));
                }
                validate_optional_sha(base_sha.as_deref())?;
                validate_optional_sha(head_sha.as_deref())?;
                validate_optional_fingerprint(error_fingerprint.as_deref())?;
                validate_ids(related_findings, "related_findings")?;
                validate_status(status, &["started", "completed", "aborted"])?;
                if status == "completed"
                    && !matches!(
                        result.as_deref(),
                        Some("succeeded" | "failed" | "inconclusive")
                    )
                {
                    return Err(invalid_status("completed Attempt requires a valid result"));
                }
                if result.is_some()
                    && !matches!(
                        result.as_deref(),
                        Some("succeeded" | "failed" | "inconclusive")
                    )
                {
                    return Err(invalid_status("invalid Attempt result"));
                }
            }
            Self::AntiPattern {
                pattern_code,
                error_fingerprint,
                occurrence_count,
                recommended_response,
                related_attempts,
            } => {
                validate_identifier(pattern_code, "pattern_code", 128)?;
                validate_optional_fingerprint(error_fingerprint.as_deref())?;
                if *occurrence_count == 0 {
                    return Err(invalid_status("occurrence_count must be at least one"));
                }
                validate_length(recommended_response, 4096, "recommended_response")?;
                validate_ids(related_attempts, "related_attempts")?;
                validate_status(status, &["active", "superseded", "revoked"])?;
                if source == SourceType::Conversation || related_attempts.is_empty() {
                    return Err(EngineeringMemoryError::ScopeViolation(
                        "AntiPattern requires traceable historical evidence".into(),
                    ));
                }
            }
            Self::Anchor {
                repo,
                base_sha,
                head_sha,
                pr,
                ci_state,
                checked_at,
            } => {
                validate_length(repo, 256, "repo")?;
                let mut parts = repo.split('/');
                if parts.next().is_none_or(str::is_empty)
                    || parts.next().is_none_or(str::is_empty)
                    || parts.next().is_some()
                {
                    return Err(invalid_anchor("repo must be owner/repository"));
                }
                validate_sha(base_sha)?;
                validate_sha(head_sha)?;
                if let Some(pr) = pr {
                    if pr.number == 0
                        || !pr.url.starts_with("https://github.com/")
                        || !pr.url.contains("/pull/")
                    {
                        return Err(invalid_anchor("invalid GitHub pull request"));
                    }
                    let expected = format!("/{}/pull/{}/", repo, pr.number);
                    let expected_end = format!("/{}/pull/{}", repo, pr.number);
                    if !pr.url.contains(&expected) && !pr.url.ends_with(&expected_end) {
                        return Err(invalid_anchor(
                            "pull request URL does not match repo and number",
                        ));
                    }
                }
                if !["unknown", "pending", "passed", "failed", "cancelled"]
                    .contains(&ci_state.as_str())
                {
                    return Err(invalid_anchor("invalid ci_state"));
                }
                validate_timestamp(checked_at)?;
                validate_status(status, &["current", "stale", "superseded"])?;
                if status == "current"
                    && (role != AuthorRole::System || source != SourceType::ExecutionResult)
                {
                    return Err(EngineeringMemoryError::ScopeViolation(
                        "current Anchor requires system execution evidence".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineeringMemory {
    pub memory_id: String,
    pub work_item_id: String,
    pub schema_version: u32,
    pub content: String,
    pub status: String,
    pub severity: Option<String>,
    pub source_type: SourceType,
    pub source_id: String,
    pub author_role: AuthorRole,
    pub captured_at: String,
    pub supersedes: Option<String>,
    pub metadata: Value,
    pub data: MemoryTypeData,
}

impl EngineeringMemory {
    pub fn memory_type(&self) -> MemoryType {
        self.data.memory_type()
    }

    /// Validate the record independently of whether it is newly created.
    pub fn validate(&self) -> Result<(), EngineeringMemoryError> {
        validate_identifier(&self.memory_id, "memory_id", MAX_MEMORY_ID_BYTES)?;
        validate_identifier(&self.work_item_id, "work_item_id", MAX_WORK_ITEM_ID_BYTES)?;
        validate_identifier(&self.source_id, "source_id", MAX_SOURCE_ID_BYTES)?;
        validate_length(&self.content, MAX_CONTENT_BYTES, "content")?;

        if self.schema_version != 1 {
            return Err(EngineeringMemoryError::InvalidMemory(
                "schema_version must be 1".into(),
            ));
        }

        validate_timestamp(&self.captured_at)?;

        if let Some(id) = &self.supersedes {
            validate_identifier(id, "supersedes", MAX_MEMORY_ID_BYTES)?;
            if id == &self.memory_id {
                return Err(EngineeringMemoryError::MemoryConflict(
                    "a memory cannot supersede itself".into(),
                ));
            }
        }

        if !self.metadata.is_object() {
            return Err(EngineeringMemoryError::InvalidMemory(
                "metadata must be a JSON object".into(),
            ));
        }

        if self.metadata.as_object().map_or(0, |m| m.len()) > MAX_METADATA_PROPERTIES {
            return Err(EngineeringMemoryError::InvalidMemory(
                "metadata exceeds 128 top-level properties".into(),
            ));
        }

        match self.memory_type() {
            MemoryType::Blocker | MemoryType::Finding => {
                if !matches!(
                    self.severity.as_deref(),
                    Some("blocker" | "critical" | "major" | "minor")
                ) {
                    return Err(EngineeringMemoryError::InvalidMemory(
                        "Blocker and Finding require a valid severity".into(),
                    ));
                }
            }
            _ if self.severity.is_some() => {
                return Err(EngineeringMemoryError::InvalidMemory(
                    "severity is not applicable to this memory type".into(),
                ));
            }
            _ => {}
        }

        self.data
            .validate(&self.status, self.author_role, self.source_type)
    }

    /// Validate the additional state constraints for a newly inserted record.
    ///
    /// This is intentionally separate from `validate()`, so a record already
    /// in a later lifecycle state can still be validated when read or updated.
    pub fn validate_for_create(&self) -> Result<(), EngineeringMemoryError> {
        self.validate()?;

        match self.memory_type() {
            MemoryType::Blocker | MemoryType::Finding if self.status != "open" => {
                return Err(invalid_status(
                    "new Blocker and Finding records must start open",
                ));
            }
            MemoryType::Invariant | MemoryType::Ruling | MemoryType::AntiPattern
                if self.status != "active" =>
            {
                return Err(invalid_status(
                    "new Invariant, Ruling and AntiPattern records must start active",
                ));
            }
            MemoryType::Anchor if !matches!(self.status.as_str(), "current" | "stale") => {
                return Err(invalid_status("new Anchor must start current or stale"));
            }
            MemoryType::Attempt if self.status != "started" => {
                return Err(invalid_status("new Attempt must start started"));
            }
            _ => {}
        }

        Ok(())
    }

    /// Hashes the canonical business fields. memory_id and captured_at are excluded.
    pub fn content_hash(&self) -> Result<String, EngineeringMemoryError> {
        #[derive(Serialize)]
        struct Canonical<'a> {
            work_item_id: &'a str,
            memory_type: MemoryType,
            schema_version: u32,
            content: &'a str,
            type_data: &'a MemoryTypeData,
            source_type: SourceType,
            source_id: &'a str,
            author_role: AuthorRole,
            supersedes: &'a Option<String>,
        }

        let canonical = Canonical {
            work_item_id: &self.work_item_id,
            memory_type: self.memory_type(),
            schema_version: self.schema_version,
            content: &self.content,
            type_data: &self.data,
            source_type: self.source_type,
            source_id: &self.source_id,
            author_role: self.author_role,
            supersedes: &self.supersedes,
        };

        let bytes = serde_json::to_vec(&canonical)
            .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?;
        Ok(format!("sha256:{}", hex::encode(Sha256::digest(bytes))))
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct PersistedTypeData {
    pub(super) severity: Option<String>,
    pub(super) data: MemoryTypeData,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineeringMemoryReceipt {
    pub receipt_id: String,
    pub work_item_id: String,
    pub memory_id: String,
    pub content_hash: String,
    pub write_status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredEngineeringMemory {
    pub memory: EngineeringMemory,
    pub content_hash: String,
    pub superseded_by: Option<String>,
    pub receipt: Option<EngineeringMemoryReceipt>,
    pub duplicate: bool,
}

#[derive(Debug, Clone, Default)]
pub struct EngineeringMemoryFilter {
    pub memory_type: Option<MemoryType>,
    pub status: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Error)]
pub enum EngineeringMemoryError {
    #[error("INVALID_MEMORY_TYPE: {0}")]
    InvalidMemoryType(String),
    #[error("INVALID_MEMORY_STATUS: {0}")]
    InvalidMemoryStatus(String),
    #[error("INVALID_MEMORY: {0}")]
    InvalidMemory(String),
    #[error("INVALID_ANCHOR: {0}")]
    InvalidAnchor(String),
    #[error("INVALID_SCOPE: {0}")]
    InvalidScope(String),
    #[error("SCOPE_VIOLATION: {0}")]
    ScopeViolation(String),
    #[error("MEMORY_CONFLICT: {0}")]
    MemoryConflict(String),
    #[error("IDEMPOTENCY_CONFLICT: {0}")]
    IdempotencyConflict(String),
    #[error("STORAGE_ERROR: {0}")]
    Storage(String),
    #[error("SERIALIZATION_ERROR: {0}")]
    Serialization(String),
}

pub(super) fn invalid_status(message: &str) -> EngineeringMemoryError {
    EngineeringMemoryError::InvalidMemoryStatus(message.into())
}

pub(super) fn invalid_anchor(message: &str) -> EngineeringMemoryError {
    EngineeringMemoryError::InvalidAnchor(message.into())
}

pub(super) fn validate_identifier(
    value: &str,
    field: &str,
    max: usize,
) -> Result<(), EngineeringMemoryError> {
    if value.trim().is_empty() || value.len() > max {
        return Err(EngineeringMemoryError::InvalidMemory(format!(
            "{field} must contain 1..={max} UTF-8 bytes"
        )));
    }
    Ok(())
}

pub(super) fn validate_length(
    value: &str,
    max: usize,
    field: &str,
) -> Result<(), EngineeringMemoryError> {
    if value.trim().is_empty() || value.len() > max {
        return Err(EngineeringMemoryError::InvalidMemory(format!(
            "{field} must be non-empty and at most {max} UTF-8 bytes"
        )));
    }
    Ok(())
}

pub(super) fn validate_optional_length(
    value: Option<&str>,
    max: usize,
    field: &str,
) -> Result<(), EngineeringMemoryError> {
    if let Some(value) = value {
        if value.len() > max {
            return Err(EngineeringMemoryError::InvalidMemory(format!(
                "{field} exceeds {max} UTF-8 bytes"
            )));
        }
    }
    Ok(())
}

pub(super) fn validate_optional_identifier(
    value: Option<&str>,
    field: &str,
) -> Result<(), EngineeringMemoryError> {
    if let Some(value) = value {
        validate_identifier(value, field, 128)?;
    }
    Ok(())
}

pub(super) fn validate_ids(values: &[String], field: &str) -> Result<(), EngineeringMemoryError> {
    if values.len() > MAX_ASSOCIATED_IDS {
        return Err(EngineeringMemoryError::InvalidMemory(format!(
            "{field} exceeds 32 entries"
        )));
    }

    let mut seen = HashSet::new();
    for value in values {
        validate_identifier(value, field, 128)?;
        if !seen.insert(value) {
            return Err(EngineeringMemoryError::InvalidMemory(format!(
                "{field} contains duplicate IDs"
            )));
        }
    }

    Ok(())
}

pub(super) fn validate_status(
    status: &str,
    allowed: &[&str],
) -> Result<(), EngineeringMemoryError> {
    if !allowed.contains(&status) {
        return Err(invalid_status(&format!(
            "status {status:?} is not valid for this type"
        )));
    }
    Ok(())
}

pub(super) fn validate_timestamp(value: &str) -> Result<(), EngineeringMemoryError> {
    let parsed = DateTime::<FixedOffset>::parse_from_rfc3339(value).map_err(|_| {
        EngineeringMemoryError::InvalidMemory("timestamp must be RFC3339 UTC".into())
    })?;

    if parsed.offset().local_minus_utc() != 0 {
        return Err(EngineeringMemoryError::InvalidMemory(
            "timestamp must use UTC offset +00:00 or Z".into(),
        ));
    }

    Ok(())
}

pub(super) fn validate_optional_timestamp(
    value: Option<&str>,
) -> Result<(), EngineeringMemoryError> {
    if let Some(value) = value {
        validate_timestamp(value)?;
    }
    Ok(())
}

pub(super) fn validate_sha(value: &str) -> Result<(), EngineeringMemoryError> {
    if !matches!(value.len(), 40 | 64) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid_anchor(
            "Git SHA must contain 40 or 64 hexadecimal characters",
        ));
    }
    Ok(())
}

pub(super) fn validate_optional_sha(value: Option<&str>) -> Result<(), EngineeringMemoryError> {
    if let Some(value) = value {
        validate_sha(value)?;
    }
    Ok(())
}

pub(super) fn validate_optional_fingerprint(
    value: Option<&str>,
) -> Result<(), EngineeringMemoryError> {
    if let Some(value) = value {
        let suffix = value.strip_prefix("sha256:").ok_or_else(|| {
            EngineeringMemoryError::InvalidMemory("fingerprint must use sha256: prefix".into())
        })?;

        if suffix.len() != 64 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(EngineeringMemoryError::InvalidMemory(
                "fingerprint must contain 64 hexadecimal characters".into(),
            ));
        }
    }

    Ok(())
}

pub(super) fn storage_error(error: impl std::fmt::Display) -> EngineeringMemoryError {
    EngineeringMemoryError::Storage(error.to_string())
}
