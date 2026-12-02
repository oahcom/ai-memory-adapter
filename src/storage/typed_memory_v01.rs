//! Typed engineering memory models, validation, hashing and SQLite operations.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};
use thiserror::Error;
use uuid::Uuid;

use crate::{
    provenance::{ProvenanceGraph, ProvenanceNode, TransformationRegistry},
    storage::SqliteStorage,
};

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
struct PersistedTypeData {
    severity: Option<String>,
    data: MemoryTypeData,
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

fn invalid_status(message: &str) -> EngineeringMemoryError {
    EngineeringMemoryError::InvalidMemoryStatus(message.into())
}

fn invalid_anchor(message: &str) -> EngineeringMemoryError {
    EngineeringMemoryError::InvalidAnchor(message.into())
}

fn validate_identifier(value: &str, field: &str, max: usize) -> Result<(), EngineeringMemoryError> {
    if value.trim().is_empty() || value.len() > max {
        return Err(EngineeringMemoryError::InvalidMemory(format!(
            "{field} must contain 1..={max} UTF-8 bytes"
        )));
    }
    Ok(())
}

fn validate_length(value: &str, max: usize, field: &str) -> Result<(), EngineeringMemoryError> {
    if value.trim().is_empty() || value.len() > max {
        return Err(EngineeringMemoryError::InvalidMemory(format!(
            "{field} must be non-empty and at most {max} UTF-8 bytes"
        )));
    }
    Ok(())
}

fn validate_optional_length(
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

fn validate_optional_identifier(
    value: Option<&str>,
    field: &str,
) -> Result<(), EngineeringMemoryError> {
    if let Some(value) = value {
        validate_identifier(value, field, 128)?;
    }
    Ok(())
}

fn validate_ids(values: &[String], field: &str) -> Result<(), EngineeringMemoryError> {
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

fn validate_status(status: &str, allowed: &[&str]) -> Result<(), EngineeringMemoryError> {
    if !allowed.contains(&status) {
        return Err(invalid_status(&format!(
            "status {status:?} is not valid for this type"
        )));
    }
    Ok(())
}

fn validate_timestamp(value: &str) -> Result<(), EngineeringMemoryError> {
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

fn validate_optional_timestamp(value: Option<&str>) -> Result<(), EngineeringMemoryError> {
    if let Some(value) = value {
        validate_timestamp(value)?;
    }
    Ok(())
}

fn validate_sha(value: &str) -> Result<(), EngineeringMemoryError> {
    if !matches!(value.len(), 40 | 64) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid_anchor(
            "Git SHA must contain 40 or 64 hexadecimal characters",
        ));
    }
    Ok(())
}

fn validate_optional_sha(value: Option<&str>) -> Result<(), EngineeringMemoryError> {
    if let Some(value) = value {
        validate_sha(value)?;
    }
    Ok(())
}

fn validate_optional_fingerprint(value: Option<&str>) -> Result<(), EngineeringMemoryError> {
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

fn storage_error(error: impl std::fmt::Display) -> EngineeringMemoryError {
    EngineeringMemoryError::Storage(error.to_string())
}

fn decode_memory(
    row: &sqlx::sqlite::SqliteRow,
) -> Result<EngineeringMemory, EngineeringMemoryError> {
    let memory_type: String = row.try_get("memory_type").map_err(storage_error)?;
    let type_data_json: String = row.try_get("type_data_json").map_err(storage_error)?;
    let persisted: PersistedTypeData = serde_json::from_str(&type_data_json)
        .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?;
    let data = persisted.data;

    let expected = match memory_type.as_str() {
        "blocker" => MemoryType::Blocker,
        "finding" => MemoryType::Finding,
        "invariant" => MemoryType::Invariant,
        "ruling" => MemoryType::Ruling,
        "attempt" => MemoryType::Attempt,
        "anti_pattern" => MemoryType::AntiPattern,
        "anchor" => MemoryType::Anchor,
        other => return Err(EngineeringMemoryError::InvalidMemoryType(other.into())),
    };

    if data.memory_type() != expected {
        return Err(EngineeringMemoryError::InvalidMemory(
            "memory_type does not match type_data_json".into(),
        ));
    }

    let metadata_json: String = row.try_get("metadata_json").map_err(storage_error)?;
    let metadata: Value = serde_json::from_str(&metadata_json)
        .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?;

    let memory = EngineeringMemory {
        memory_id: row.try_get("memory_id").map_err(storage_error)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        schema_version: row
            .try_get::<i64, _>("schema_version")
            .map_err(storage_error)? as u32,
        content: row.try_get("content").map_err(storage_error)?,
        status: row.try_get("status").map_err(storage_error)?,
        severity: persisted.severity,
        source_type: serde_json::from_str(&format!(
            "\"{}\"",
            row.try_get::<String, _>("source_type")
                .map_err(storage_error)?
        ))
        .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?,
        source_id: row.try_get("source_id").map_err(storage_error)?,
        author_role: serde_json::from_str(&format!(
            "\"{}\"",
            row.try_get::<String, _>("author_role")
                .map_err(storage_error)?
        ))
        .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?,
        captured_at: row.try_get("captured_at").map_err(storage_error)?,
        supersedes: row.try_get("supersedes").map_err(storage_error)?,
        metadata,
        data,
    };

    Ok(memory)
}

impl SqliteStorage {
    /// Reload and cryptographically re-verify the persisted provenance graph for
    /// a v0.1 engineering memory. Every ancestor's canonical metadata digest and
    /// content bytes are checked; missing/tampered rows fail closed.
    pub(crate) async fn verify_engineering_memory_provenance(
        &self,
        memory: &EngineeringMemory,
    ) -> Result<
        (
            crate::provenance::EffectiveConfidentiality,
            crate::provenance::EffectiveProvenance,
        ),
        EngineeringMemoryError,
    > {
        let leaf_value = memory
            .metadata
            .get("provenance_node")
            .ok_or_else(|| EngineeringMemoryError::InvalidMemory("PROVENANCE_MISSING".into()))?;
        let leaf: ProvenanceNode = serde_json::from_value(leaf_value.clone())
            .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
        if leaf.object_id != memory.memory_id {
            return Err(EngineeringMemoryError::InvalidMemory(
                "PROVENANCE_OBJECT_BINDING_MISMATCH".into(),
            ));
        }
        let leaf_digest = leaf
            .canonical_digest()
            .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
        if memory
            .metadata
            .get("provenance_node_digest")
            .and_then(Value::as_str)
            != Some(leaf_digest.as_str())
        {
            return Err(EngineeringMemoryError::InvalidMemory(
                "PROVENANCE_CANONICAL_DIGEST_MISMATCH".into(),
            ));
        }

        let rows = sqlx::query(
            "SELECT provenance_node_id, object_id, content_digest,
                    canonical_digest, node_json, content
             FROM engineering_provenance_nodes",
        )
        .fetch_all(self.pool())
        .await
        .map_err(storage_error)?;
        let mut graph = ProvenanceGraph::default();
        let mut contents = BTreeMap::new();
        let mut leaf_found = false;
        for row in rows {
            let node_id: String = row.try_get("provenance_node_id").map_err(storage_error)?;
            let object_id: String = row.try_get("object_id").map_err(storage_error)?;
            let content_digest: String = row.try_get("content_digest").map_err(storage_error)?;
            let stored_canonical_digest: String =
                row.try_get("canonical_digest").map_err(storage_error)?;
            let node_json: String = row.try_get("node_json").map_err(storage_error)?;
            let content: Vec<u8> = row.try_get("content").map_err(storage_error)?;
            let node: ProvenanceNode = serde_json::from_str(&node_json)
                .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
            let computed_canonical_digest = node
                .canonical_digest()
                .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
            if node.provenance_node_id != node_id
                || node.object_id != object_id
                || node.content_digest.value != content_digest
                || computed_canonical_digest != stored_canonical_digest
            {
                return Err(EngineeringMemoryError::InvalidMemory(
                    "PROVENANCE_PERSISTED_BINDING_MISMATCH".into(),
                ));
            }
            node.verify_content(&content).map_err(|_| {
                EngineeringMemoryError::InvalidMemory("PROVENANCE_DIGEST_MISMATCH".into())
            })?;
            if node_id == leaf.provenance_node_id {
                leaf_found = node == leaf && content == memory.content.as_bytes();
                if !leaf_found {
                    return Err(EngineeringMemoryError::InvalidMemory(
                        "PROVENANCE_PERSISTED_LEAF_MISMATCH".into(),
                    ));
                }
            }
            contents.insert(node_id, content);
            graph.insert(node).map_err(|error| {
                EngineeringMemoryError::InvalidMemory(format!("PROVENANCE_GRAPH_INVALID: {error}"))
            })?;
        }
        if !leaf_found {
            return Err(EngineeringMemoryError::InvalidMemory(
                "PROVENANCE_PERSISTED_LEAF_MISSING".into(),
            ));
        }
        let registry = TransformationRegistry::standard().map_err(|error| {
            EngineeringMemoryError::InvalidMemory(format!("PROVENANCE_REGISTRY_INVALID: {error}"))
        })?;
        graph
            .verify_object_with_contents(&leaf.provenance_node_id, &contents, &registry)
            .map_err(|error| {
                EngineeringMemoryError::InvalidMemory(format!(
                    "PROVENANCE_RELOAD_VERIFICATION_FAILED: {error}"
                ))
            })
    }

    /// Store a typed record and its durable receipt in one SQLite transaction.
    pub async fn store_engineering_memory(
        &self,
        memory: EngineeringMemory,
    ) -> Result<StoredEngineeringMemory, EngineeringMemoryError> {
        memory.validate_for_create()?;
        let hash = memory.content_hash()?;
        let pool: &SqlitePool = self.pool();

        let mut tx = pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(storage_error)?;

        if let Some(row) = sqlx::query("SELECT * FROM engineering_memories WHERE memory_id = ?")
            .bind(&memory.memory_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?
        {
            let existing_hash: String = row.try_get("content_hash").map_err(storage_error)?;
            if existing_hash != hash {
                return Err(EngineeringMemoryError::IdempotencyConflict(
                    "memory_id already exists with a different content hash".into(),
                ));
            }

            let existing = decode_memory(&row)?;
            let receipt = get_receipt_by_memory_id_in_tx(&mut tx, &existing.memory_id).await?;
            tx.commit().await.map_err(storage_error)?;

            return Ok(StoredEngineeringMemory {
                memory: existing,
                content_hash: existing_hash,
                superseded_by: None,
                receipt,
                duplicate: true,
            });
        }

        // B07 is independent of request receipts and content-hash identity.
        // Legacy direct v0.1 writes without a provenance node remain readable;
        // authenticated StructuredMemoryStore writes always provide one.
        let provenance_node = if let Some(provenance) = memory.metadata.get("provenance_node") {
            let provenance_node: crate::provenance::ProvenanceNode =
                serde_json::from_value(provenance.clone())
                    .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
            provenance_node
                .verify_content(memory.content.as_bytes())
                .map_err(|_| {
                    EngineeringMemoryError::InvalidMemory("PROVENANCE_DIGEST_MISMATCH".into())
                })?;
            let canonical_provenance_digest = provenance_node
                .canonical_digest()
                .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
            if memory
                .metadata
                .get("provenance_node_digest")
                .and_then(Value::as_str)
                != Some(canonical_provenance_digest.as_str())
            {
                return Err(EngineeringMemoryError::InvalidMemory(
                    "PROVENANCE_CANONICAL_DIGEST_MISMATCH".into(),
                ));
            }
            Some((provenance_node, canonical_provenance_digest))
        } else {
            None
        };

        if let Some((provenance_node, canonical_provenance_digest)) = &provenance_node {
            if let Some(existing) = sqlx::query(
                "SELECT pn.object_id, pn.canonical_digest, em.*
             FROM engineering_provenance_nodes pn
             JOIN engineering_memories em ON em.memory_id = pn.object_id
             WHERE pn.provenance_node_id = ? AND pn.content_digest = ?",
            )
            .bind(&provenance_node.provenance_node_id)
            .bind(&provenance_node.content_digest.value)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?
            {
                let existing_object_id: String =
                    existing.try_get("object_id").map_err(storage_error)?;
                let existing_node_digest: String = existing
                    .try_get("canonical_digest")
                    .map_err(storage_error)?;
                if existing_object_id != provenance_node.object_id
                    || existing_node_digest != *canonical_provenance_digest
                {
                    return Err(EngineeringMemoryError::MemoryConflict(
                        "provenance node identity is already bound to different canonical content"
                            .into(),
                    ));
                }
                let existing_memory = decode_memory(&existing)?;
                let existing_hash: String =
                    existing.try_get("content_hash").map_err(storage_error)?;
                let receipt =
                    get_receipt_by_memory_id_in_tx(&mut tx, &existing_memory.memory_id).await?;
                tx.commit().await.map_err(storage_error)?;
                return Ok(StoredEngineeringMemory {
                    memory: existing_memory,
                    content_hash: existing_hash,
                    superseded_by: None,
                    receipt,
                    duplicate: true,
                });
            }

            // Every ancestor must already be durable and match its pinned canonical
            // digest. This prevents a leaf from persisting with dangling/tampered ancestry.
            for parent_id in &provenance_node.source_node_ids {
                let parent = sqlx::query(
                    "SELECT canonical_digest FROM engineering_provenance_nodes
                 WHERE provenance_node_id = ?",
                )
                .bind(parent_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage_error)?
                .ok_or_else(|| {
                    EngineeringMemoryError::InvalidMemory("PROVENANCE_ANCESTRY_MISSING".into())
                })?;
                let parent_digest: String =
                    parent.try_get("canonical_digest").map_err(storage_error)?;
                if provenance_node.source_node_digests.get(parent_id) != Some(&parent_digest) {
                    return Err(EngineeringMemoryError::InvalidMemory(
                        "PROVENANCE_ANCESTRY_DIGEST_MISMATCH".into(),
                    ));
                }
            }
        }

        if let Some(previous_id) = &memory.supersedes {
            let previous = sqlx::query(
                "SELECT work_item_id, memory_type, status FROM engineering_memories WHERE memory_id = ?",
            )
            .bind(previous_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?
            .ok_or_else(|| {
                EngineeringMemoryError::MemoryConflict(
                    "supersedes target does not exist".into(),
                )
            })?;

            let previous_work_item: String =
                previous.try_get("work_item_id").map_err(storage_error)?;
            if previous_work_item != memory.work_item_id {
                return Err(EngineeringMemoryError::InvalidScope(
                    "supersedes target belongs to another WorkItem".into(),
                ));
            }

            let previous_type: String = previous.try_get("memory_type").map_err(storage_error)?;
            if previous_type != memory.memory_type().as_str() {
                return Err(EngineeringMemoryError::MemoryConflict(
                    "supersedes target must have the same memory_type".into(),
                ));
            }

            let existing_successor = sqlx::query(
                "SELECT memory_id FROM engineering_memories WHERE work_item_id = ? AND supersedes = ?",
            )
            .bind(&memory.work_item_id)
            .bind(previous_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?;

            if existing_successor.is_some() {
                return Err(EngineeringMemoryError::MemoryConflict(
                    "supersedes target already has a successor".into(),
                ));
            }

            let mut cursor = Some(previous_id.clone());
            let mut visited = HashSet::new();

            while let Some(id) = cursor {
                if !visited.insert(id.clone()) || id == memory.memory_id {
                    return Err(EngineeringMemoryError::MemoryConflict(
                        "supersedes chain contains a cycle".into(),
                    ));
                }

                cursor = sqlx::query_scalar::<_, Option<String>>(
                    "SELECT supersedes FROM engineering_memories WHERE memory_id = ?",
                )
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage_error)?
                .flatten();
            }
        }

        let type_data_json = serde_json::to_string(&PersistedTypeData {
            severity: memory.severity.clone(),
            data: memory.data.clone(),
        })
        .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?;

        let metadata_json = serde_json::to_string(&memory.metadata)
            .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?;

        let created_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let receipt = EngineeringMemoryReceipt {
            receipt_id: Uuid::new_v4().to_string(),
            work_item_id: memory.work_item_id.clone(),
            memory_id: memory.memory_id.clone(),
            content_hash: hash.clone(),
            write_status: "created".into(),
            created_at,
        };

        sqlx::query(
            "INSERT INTO engineering_memories (
                memory_id, work_item_id, memory_type, schema_version, content,
                status, source_type, source_id, author_role, captured_at,
                content_hash, supersedes, type_data_json, metadata_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&memory.memory_id)
        .bind(&memory.work_item_id)
        .bind(memory.memory_type().as_str())
        .bind(i64::from(memory.schema_version))
        .bind(&memory.content)
        .bind(&memory.status)
        .bind(memory.source_type.as_str())
        .bind(&memory.source_id)
        .bind(memory.author_role.as_str())
        .bind(&memory.captured_at)
        .bind(&hash)
        .bind(&memory.supersedes)
        .bind(type_data_json)
        .bind(metadata_json)
        .bind(&receipt.created_at)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;

        if let Some((provenance_node, canonical_provenance_digest)) = &provenance_node {
            sqlx::query(
                "INSERT INTO engineering_provenance_nodes (
                provenance_node_id, object_id, content_digest, canonical_digest,
                node_json, content
            ) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&provenance_node.provenance_node_id)
            .bind(&memory.memory_id)
            .bind(&provenance_node.content_digest.value)
            .bind(canonical_provenance_digest)
            .bind(
                serde_json::to_string(&provenance_node)
                    .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?,
            )
            .bind(memory.content.as_bytes())
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;
        }

        if let Some(previous_id) = &memory.supersedes {
            sqlx::query(
                "UPDATE engineering_memories SET status = 'superseded' WHERE memory_id = ?",
            )
            .bind(previous_id)
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;
        }

        sqlx::query(
            "INSERT INTO engineering_memory_receipts (
                receipt_id, work_item_id, memory_id, content_hash, write_status, created_at
            ) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&receipt.receipt_id)
        .bind(&receipt.work_item_id)
        .bind(&receipt.memory_id)
        .bind(&receipt.content_hash)
        .bind(&receipt.write_status)
        .bind(&receipt.created_at)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;

        tx.commit().await.map_err(storage_error)?;

        Ok(StoredEngineeringMemory {
            memory,
            content_hash: hash,
            superseded_by: None,
            receipt: Some(receipt),
            duplicate: false,
        })
    }

    /// Retrieve one record by WorkItem and memory ID.
    pub async fn get_engineering_memory(
        &self,
        work_item_id: &str,
        memory_id: &str,
    ) -> Result<Option<StoredEngineeringMemory>, EngineeringMemoryError> {
        validate_identifier(work_item_id, "work_item_id", MAX_WORK_ITEM_ID_BYTES)?;

        let row = sqlx::query(
            "SELECT * FROM engineering_memories WHERE work_item_id = ? AND memory_id = ?",
        )
        .bind(work_item_id)
        .bind(memory_id)
        .fetch_optional(self.pool())
        .await
        .map_err(storage_error)?;

        let Some(row) = row else {
            return Ok(None);
        };

        let memory = decode_memory(&row)?;
        let _ = self.verify_engineering_memory_provenance(&memory).await?;
        let content_hash: String = row.try_get("content_hash").map_err(storage_error)?;
        let receipt = get_receipt_by_memory_id(self.pool(), memory_id).await?;

        let superseded_by = sqlx::query_scalar::<_, String>(
            "SELECT memory_id FROM engineering_memories WHERE work_item_id = ? AND supersedes = ?",
        )
        .bind(work_item_id)
        .bind(memory_id)
        .fetch_optional(self.pool())
        .await
        .map_err(storage_error)?;

        Ok(Some(StoredEngineeringMemory {
            memory,
            content_hash,
            superseded_by,
            receipt,
            duplicate: false,
        }))
    }

    /// List records in stable captured_at/memory_id order.
    pub async fn list_engineering_memories(
        &self,
        work_item_id: &str,
        filter: EngineeringMemoryFilter,
    ) -> Result<Vec<StoredEngineeringMemory>, EngineeringMemoryError> {
        validate_identifier(work_item_id, "work_item_id", MAX_WORK_ITEM_ID_BYTES)?;

        let limit = if filter.limit == 0 {
            MAX_PAGE_SIZE
        } else {
            filter.limit
        };

        if limit > MAX_PAGE_SIZE {
            return Err(EngineeringMemoryError::InvalidMemory(
                "page size cannot exceed 50".into(),
            ));
        }

        if let Some(status) = &filter.status {
            if status.trim().is_empty() {
                return Err(EngineeringMemoryError::InvalidMemoryStatus(
                    "empty status filter".into(),
                ));
            }
        }

        let rows = sqlx::query(
            "SELECT * FROM engineering_memories
             WHERE work_item_id = ?
               AND (? IS NULL OR memory_type = ?)
               AND (? IS NULL OR status = ?)
             ORDER BY captured_at DESC, memory_id ASC
             LIMIT ? OFFSET ?",
        )
        .bind(work_item_id)
        .bind(filter.memory_type.map(MemoryType::as_str))
        .bind(filter.memory_type.map(MemoryType::as_str))
        .bind(filter.status.as_deref())
        .bind(filter.status.as_deref())
        .bind(limit as i64)
        .bind(filter.offset as i64)
        .fetch_all(self.pool())
        .await
        .map_err(storage_error)?;

        let mut result = Vec::with_capacity(rows.len());

        for row in rows {
            let memory = decode_memory(&row)?;
            let _ = self.verify_engineering_memory_provenance(&memory).await?;
            let content_hash: String = row.try_get("content_hash").map_err(storage_error)?;
            let receipt = get_receipt_by_memory_id(self.pool(), &memory.memory_id).await?;

            let superseded_by = sqlx::query_scalar::<_, String>(
                "SELECT memory_id FROM engineering_memories WHERE work_item_id = ? AND supersedes = ?",
            )
            .bind(work_item_id)
            .bind(&memory.memory_id)
            .fetch_optional(self.pool())
            .await
            .map_err(storage_error)?;

            result.push(StoredEngineeringMemory {
                memory,
                content_hash,
                superseded_by,
                receipt,
                duplicate: false,
            });
        }

        Ok(result)
    }

    /// Find the durable receipt for a WorkItem/content hash pair.
    pub async fn get_engineering_memory_receipt(
        &self,
        work_item_id: &str,
        content_hash: &str,
    ) -> Result<Option<EngineeringMemoryReceipt>, EngineeringMemoryError> {
        get_receipt(self.pool(), work_item_id, content_hash).await
    }
}

async fn get_receipt(
    pool: &SqlitePool,
    work_item_id: &str,
    content_hash: &str,
) -> Result<Option<EngineeringMemoryReceipt>, EngineeringMemoryError> {
    let row = sqlx::query(
        "SELECT receipt_id, work_item_id, memory_id, content_hash, write_status, created_at
         FROM engineering_memory_receipts WHERE work_item_id = ? AND content_hash = ?",
    )
    .bind(work_item_id)
    .bind(content_hash)
    .fetch_optional(pool)
    .await
    .map_err(storage_error)?;

    row.map(decode_receipt).transpose()
}

async fn get_receipt_by_memory_id(
    pool: &SqlitePool,
    memory_id: &str,
) -> Result<Option<EngineeringMemoryReceipt>, EngineeringMemoryError> {
    let row = sqlx::query(
        "SELECT receipt_id, work_item_id, memory_id, content_hash, write_status, created_at
         FROM engineering_memory_receipts WHERE memory_id = ?",
    )
    .bind(memory_id)
    .fetch_optional(pool)
    .await
    .map_err(storage_error)?;
    row.map(decode_receipt).transpose()
}

async fn get_receipt_by_memory_id_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    memory_id: &str,
) -> Result<Option<EngineeringMemoryReceipt>, EngineeringMemoryError> {
    let row = sqlx::query(
        "SELECT receipt_id, work_item_id, memory_id, content_hash, write_status, created_at
         FROM engineering_memory_receipts WHERE memory_id = ?",
    )
    .bind(memory_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage_error)?;
    row.map(decode_receipt).transpose()
}

fn decode_receipt(
    row: sqlx::sqlite::SqliteRow,
) -> Result<EngineeringMemoryReceipt, EngineeringMemoryError> {
    Ok(EngineeringMemoryReceipt {
        receipt_id: row.try_get("receipt_id").map_err(storage_error)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        memory_id: row.try_get("memory_id").map_err(storage_error)?,
        content_hash: row.try_get("content_hash").map_err(storage_error)?,
        write_status: row.try_get("write_status").map_err(storage_error)?,
        created_at: row.try_get("created_at").map_err(storage_error)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_finding() -> EngineeringMemory {
        EngineeringMemory {
            memory_id: "fnd-001".into(),
            work_item_id: "WI-001".into(),
            schema_version: 1,
            content: "A typed finding".into(),
            status: "open".into(),
            severity: Some("major".into()),
            source_type: SourceType::ExecutionResult,
            source_id: "run-001".into(),
            author_role: AuthorRole::Reviewer,
            captured_at: "2026-11-30T06:00:00Z".into(),
            supersedes: None,
            metadata: json!({}),
            data: MemoryTypeData::Finding {
                finding_code: "FINDING_001".into(),
                related_anchors: vec![],
                resolution: None,
                resolved_by: None,
                resolved_at: None,
                rejection_evidence: None,
            },
        }
    }

    #[test]
    fn valid_finding_validates() {
        assert!(sample_finding().validate().is_ok());
        assert!(sample_finding().validate_for_create().is_ok());
    }

    #[test]
    fn resolved_finding_requires_evidence() {
        let mut memory = sample_finding();
        memory.status = "resolved".into();
        assert!(memory.validate().is_err());
    }

    #[test]
    fn content_hash_excludes_memory_id_and_capture_time() {
        let first = sample_finding();
        let mut second = first.clone();
        second.memory_id = "different-id".into();
        second.captured_at = "2026-11-30T07:00:00Z".into();
        assert_eq!(
            first.content_hash().unwrap(),
            second.content_hash().unwrap()
        );
    }

    #[test]
    fn invalid_git_sha_is_rejected() {
        let mut memory = sample_finding();
        memory.data = MemoryTypeData::Anchor {
            repo: "owner/repo".into(),
            base_sha: "bad".into(),
            head_sha: "b".repeat(40),
            pr: None,
            ci_state: "passed".into(),
            checked_at: "2026-11-30T06:00:00Z".into(),
        };
        memory.status = "stale".into();
        memory.severity = None;
        assert!(memory.validate().is_err());
    }

    #[test]
    fn later_lifecycle_state_is_valid_but_not_a_create_state() {
        let mut memory = sample_finding();
        memory.status = "acknowledged".into();
        assert!(memory.validate().is_ok());
        assert!(memory.validate_for_create().is_err());
    }
}
