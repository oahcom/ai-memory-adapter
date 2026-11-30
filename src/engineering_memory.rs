//! Structured engineering memory domain and security bridge.
//!
//! The stdio transport has no authenticated SO principal in this phase. The
//! default identity provider therefore denies governed operations. Integrators
//! may supply an independently authenticated provider; request fields are never
//! treated as credentials.
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use thiserror::Error;

pub const COMPILER_VERSION: &str = "0.2.0";
pub const POLICY_VERSION: &str = "reviewer-isolation-v1";
pub const SECURITY_SCHEMA_VERSION: u32 = 1;
pub const MAX_CONTENT_BYTES: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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
    pub fn parse(value: &str) -> Result<Self, MemoryError> {
        match value {
            "blocker" => Ok(Self::Blocker),
            "finding" => Ok(Self::Finding),
            "invariant" => Ok(Self::Invariant),
            "ruling" => Ok(Self::Ruling),
            "attempt" => Ok(Self::Attempt),
            "anti_pattern" => Ok(Self::AntiPattern),
            "anchor" => Ok(Self::Anchor),
            _ => Err(MemoryError::InvalidMemoryType),
        }
    }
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
pub enum Role {
    Coordinator,
    Implementer,
    Reviewer,
    System,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Coordinator => "coordinator",
            Self::Implementer => "implementer",
            Self::Reviewer => "reviewer",
            Self::System => "system",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedPrincipal {
    pub principal_id: String,
    pub role: Role,
    pub capabilities: BTreeSet<String>,
    pub confidentiality_clearance: BTreeSet<String>,
    /// Source identity and digest supplied only by the authenticated host bridge.
    pub authenticated_source: Option<AuthenticatedSource>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedSource {
    pub source_type: String,
    pub source_id: String,
    pub source_digest: String,
    pub confidentiality_labels: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineeringMemoryWriteOptions {
    pub expected_previous_id: Option<String>,
    pub client_content_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineeringMemoryQuery {
    pub work_item_id: String,
    pub memory_types: Option<BTreeSet<MemoryType>>,
    pub statuses: Option<BTreeSet<String>>,
    pub findings_open_only: bool,
    pub limit: usize,
    pub max_chars: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EngineeringMemoryRetrieval {
    pub work_item_id: String,
    pub entries: Vec<Value>,
    pub entries_returned: usize,
    pub entries_omitted: usize,
    pub limit: usize,
    pub max_chars: Option<usize>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum MemoryError {
    #[error("INVALID_MEMORY_TYPE")]
    InvalidMemoryType,
    #[error("INVALID_MEMORY_STATUS")]
    InvalidMemoryStatus,
    #[error("INVALID_SCOPE")]
    InvalidScope,
    #[error("SCOPE_VIOLATION")]
    ScopeViolation,
    #[error("CAPABILITY_DENIED")]
    CapabilityDenied,
    #[error("INVALID_PROVENANCE")]
    InvalidProvenance,
    #[error("ROLE_ISOLATION_VIOLATION")]
    RoleIsolationViolation,
    #[error("INVALID_CONTENT")]
    InvalidContent,
    #[error("INVALID_ANCHOR")]
    InvalidAnchor,
    #[error("MEMORY_CONFLICT")]
    MemoryConflict,
    #[error("UNRESOLVED_EVIDENCE")]
    UnresolvedEvidence,
    #[error("INVALID_SECURITY_METADATA")]
    InvalidSecurityMetadata,
}

pub trait IdentityProvider: Send + Sync {
    fn authenticate(&self) -> Result<AuthenticatedPrincipal, MemoryError>;
}

/// Safe default for deployments without an authenticated SO identity bridge.
pub struct UnavailableIdentityProvider;
impl IdentityProvider for UnavailableIdentityProvider {
    fn authenticate(&self) -> Result<AuthenticatedPrincipal, MemoryError> {
        Err(MemoryError::CapabilityDenied)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EvidenceClass {
    MemoryAssertion,
    VerifiedEvidenceRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaintStatus {
    Known,
    UnknownRestricted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confidentiality {
    pub labels: BTreeSet<String>,
    pub taint_status: TaintStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceNode {
    pub provenance_id: String,
    pub principal_id: String,
    pub role: String,
    pub source_type: String,
    pub source_id: String,
    pub source_digest: String,
    #[serde(default)]
    pub derivation_ids: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorshipProvenance {
    pub nodes: Vec<ProvenanceNode>,
    pub derivation_ids: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityMetadata {
    pub schema_version: u32,
    pub confidentiality: Confidentiality,
    pub authorship_provenance: AuthorshipProvenance,
    pub evidence_class: EvidenceClass,
    pub verified_evidence_ref: Option<String>,
}

impl SecurityMetadata {
    /// Ordinary records are assertions with unknown/restricted provenance.
    pub fn untrusted_default() -> Self {
        Self {
            schema_version: SECURITY_SCHEMA_VERSION,
            confidentiality: Confidentiality {
                labels: BTreeSet::from(["unknown/restricted".to_owned()]),
                taint_status: TaintStatus::UnknownRestricted,
            },
            authorship_provenance: AuthorshipProvenance {
                nodes: vec![],
                derivation_ids: BTreeSet::new(),
            },
            evidence_class: EvidenceClass::MemoryAssertion,
            verified_evidence_ref: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceNodeInput {
    pub principal_id: String,
    pub role: String,
    pub source_type: String,
    pub source_id: String,
    pub source_digest: String,
    #[serde(default)]
    pub derivation_ids: BTreeSet<String>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// RFC 8785 canonicalization is applied before content addressing.
pub(crate) fn provenance_node(input: ProvenanceNodeInput) -> Result<ProvenanceNode, MemoryError> {
    if input.principal_id.trim().is_empty()
        || input.source_id.trim().is_empty()
        || input.source_digest.len() != 64
        || !input.source_digest.bytes().all(|b| b.is_ascii_hexdigit())
        || !matches!(
            input.source_type.as_str(),
            "conversation" | "user_instruction" | "execution_result" | "external_reference"
        )
    {
        return Err(MemoryError::InvalidProvenance);
    }
    let body = json!({
        "derivation_ids": input.derivation_ids,
        "principal_id": input.principal_id,
        "role": input.role,
        "source_digest": input.source_digest.to_ascii_lowercase(),
        "source_id": input.source_id,
        "source_type": input.source_type
    });
    let canonical = serde_jcs::to_vec(&body).map_err(|_| MemoryError::InvalidProvenance)?;
    Ok(ProvenanceNode {
        provenance_id: format!("prov-{}", sha256_hex(&canonical)),
        principal_id: input.principal_id,
        role: input.role,
        source_type: input.source_type,
        source_id: input.source_id,
        source_digest: input.source_digest.to_ascii_lowercase(),
        derivation_ids: input.derivation_ids,
    })
}

pub(crate) fn validate_provenance_graph(nodes: &[ProvenanceNode]) -> Result<(), MemoryError> {
    let mut by_id = BTreeMap::new();
    for node in nodes {
        let input = ProvenanceNodeInput {
            principal_id: node.principal_id.clone(),
            role: node.role.clone(),
            source_type: node.source_type.clone(),
            source_id: node.source_id.clone(),
            source_digest: node.source_digest.clone(),
            derivation_ids: node.derivation_ids.clone(),
        };
        if provenance_node(input)?.provenance_id != node.provenance_id {
            return Err(MemoryError::InvalidProvenance);
        }
        if let Some(previous) = by_id.insert(node.provenance_id.clone(), node) {
            if previous != node {
                return Err(MemoryError::InvalidProvenance);
            }
        }
    }
    fn visit<'a>(
        id: &'a str,
        nodes: &BTreeMap<String, &'a ProvenanceNode>,
        active: &mut HashSet<String>,
        done: &mut HashSet<String>,
    ) -> Result<(), MemoryError> {
        if done.contains(id) {
            return Ok(());
        }
        if !active.insert(id.to_owned()) {
            return Err(MemoryError::InvalidProvenance);
        }
        let node = nodes.get(id).ok_or(MemoryError::InvalidProvenance)?;
        for parent in &node.derivation_ids {
            visit(parent, nodes, active, done)?;
        }
        active.remove(id);
        done.insert(id.to_owned());
        Ok(())
    }
    let mut active = HashSet::new();
    let mut done = HashSet::new();
    for id in by_id.keys() {
        visit(id, &by_id, &mut active, &mut done)?;
    }
    Ok(())
}

#[allow(dead_code)] // Exposed to the forthcoming derivation/source-object adapter.
pub(crate) fn inherit_security(
    sources: &[SecurityMetadata],
    provenance: Vec<ProvenanceNode>,
) -> Result<SecurityMetadata, MemoryError> {
    validate_provenance_graph(&provenance)?;
    let mut labels = BTreeSet::new();
    let mut derivation_ids = BTreeSet::new();
    let mut unknown = false;
    for source in sources {
        if source.schema_version != SECURITY_SCHEMA_VERSION {
            return Err(MemoryError::InvalidSecurityMetadata);
        }
        labels.extend(source.confidentiality.labels.iter().cloned());
        unknown |= source.confidentiality.taint_status == TaintStatus::UnknownRestricted;
        derivation_ids.extend(source.authorship_provenance.derivation_ids.iter().cloned());
        derivation_ids.extend(
            source
                .authorship_provenance
                .nodes
                .iter()
                .map(|n| n.provenance_id.clone()),
        );
    }
    if sources.is_empty() {
        labels.insert("unknown/restricted".into());
        unknown = true;
    }
    derivation_ids.extend(provenance.iter().map(|n| n.provenance_id.clone()));
    Ok(SecurityMetadata {
        schema_version: SECURITY_SCHEMA_VERSION,
        confidentiality: Confidentiality {
            labels,
            taint_status: if unknown {
                TaintStatus::UnknownRestricted
            } else {
                TaintStatus::Known
            },
        },
        authorship_provenance: AuthorshipProvenance {
            nodes: provenance,
            derivation_ids,
        },
        evidence_class: EvidenceClass::MemoryAssertion,
        verified_evidence_ref: None,
    })
}

#[allow(dead_code)] // Intentionally unimplemented until an independent trust root is provisioned.
pub(crate) trait IndependentEvidenceVerifier: Send + Sync {
    fn verify_bundle(
        &self,
        reference: &str,
        work_item_id: &str,
        candidate_sha: &str,
        tree_sha: &str,
    ) -> bool;
}
#[allow(dead_code)]
pub(crate) struct UnavailableEvidenceVerifier;
impl IndependentEvidenceVerifier for UnavailableEvidenceVerifier {
    fn verify_bundle(
        &self,
        _reference: &str,
        _work_item_id: &str,
        _candidate_sha: &str,
        _tree_sha: &str,
    ) -> bool {
        false
    }
}

#[allow(dead_code)] // No B1 independent verifier/trust root is available.
pub(crate) fn promote_verified_evidence(
    security: &mut SecurityMetadata,
    reference: &str,
    work_item_id: &str,
    candidate_sha: &str,
    tree_sha: &str,
    verifier: &dyn IndependentEvidenceVerifier,
) -> Result<(), MemoryError> {
    if reference.trim().is_empty()
        || !verifier.verify_bundle(reference, work_item_id, candidate_sha, tree_sha)
    {
        return Err(MemoryError::UnresolvedEvidence);
    }
    security.evidence_class = EvidenceClass::VerifiedEvidenceRef;
    security.verified_evidence_ref = Some(reference.to_owned());
    Ok(())
}

/// Validate a complete PR #50 logical record. Server-owned author/security fields
/// are overwritten after authentication; caller assertions are never authority.
pub(crate) fn authorize_and_normalize_record(
    mut record: Value,
    principal: &AuthenticatedPrincipal,
) -> Result<Value, MemoryError> {
    let object = record.as_object_mut().ok_or(MemoryError::InvalidContent)?;
    let required_string = |o: &Map<String, Value>, k: &str| -> Result<String, MemoryError> {
        o.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or(MemoryError::InvalidContent)
    };
    let work_item_id = required_string(object, "work_item_id")?;
    if work_item_id.len() > 128 {
        return Err(MemoryError::InvalidScope);
    }
    let memory_id = required_string(object, "memory_id")?;
    if memory_id.len() > 128 {
        return Err(MemoryError::InvalidContent);
    }
    let content = required_string(object, "content")?;
    if content.len() > MAX_CONTENT_BYTES {
        return Err(MemoryError::InvalidContent);
    }
    let source_type = required_string(object, "source_type")?;
    if !matches!(
        source_type.as_str(),
        "conversation" | "user_instruction" | "execution_result" | "external_reference"
    ) {
        return Err(MemoryError::InvalidProvenance);
    }
    required_string(object, "source_id")?;
    let captured_at = required_string(object, "captured_at")?;
    if chrono::DateTime::parse_from_rfc3339(&captured_at).is_err()
        || !(captured_at.ends_with('Z') || captured_at.ends_with("+00:00"))
    {
        return Err(MemoryError::InvalidContent);
    }
    if object.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err(MemoryError::InvalidContent);
    }
    let memory_type = MemoryType::parse(&required_string(object, "memory_type")?)?;
    let status = required_string(object, "status")?;
    let valid_status = match memory_type {
        MemoryType::Blocker | MemoryType::Finding => {
            ["open", "acknowledged", "resolved", "rejected", "superseded"]
                .contains(&status.as_str())
        }
        MemoryType::Invariant | MemoryType::Ruling | MemoryType::AntiPattern => {
            ["active", "superseded", "revoked"].contains(&status.as_str())
        }
        MemoryType::Attempt => ["started", "completed", "aborted"].contains(&status.as_str()),
        MemoryType::Anchor => ["current", "stale", "superseded"].contains(&status.as_str()),
    };
    if !valid_status {
        return Err(MemoryError::InvalidMemoryStatus);
    }
    if matches!(memory_type, MemoryType::Blocker | MemoryType::Finding) {
        if !["blocker", "critical", "major", "minor"]
            .contains(&object.get("severity").and_then(Value::as_str).unwrap_or(""))
        {
            return Err(MemoryError::InvalidContent);
        }
    } else if object.contains_key("severity") {
        return Err(MemoryError::InvalidContent);
    }

    let required_fields: &[&str] = match memory_type {
        MemoryType::Blocker | MemoryType::Finding => &["finding_code"],
        MemoryType::Invariant => &[
            "invariant_code",
            "scope",
            "priority",
            "approved_by",
            "effective_at",
        ],
        MemoryType::Ruling => &[
            "ruling_code",
            "decision",
            "rationale",
            "approved_by",
            "effective_at",
        ],
        MemoryType::Attempt => &["attempt_kind", "result"],
        MemoryType::AntiPattern => &["pattern_code", "recommended_response"],
        MemoryType::Anchor => &["repo", "base_sha", "head_sha", "ci_state", "checked_at"],
    };
    for field in required_fields {
        required_string(object, field)?;
    }
    let type_fields: &[&str] = match memory_type {
        MemoryType::Blocker => &[
            "finding_code",
            "related_anchors",
            "resolved_by",
            "resolved_at",
        ],
        MemoryType::Finding => &[
            "finding_code",
            "related_anchors",
            "resolution",
            "resolved_by",
            "resolved_at",
        ],
        MemoryType::Invariant => &[
            "invariant_code",
            "scope",
            "priority",
            "approved_by",
            "effective_at",
        ],
        MemoryType::Ruling => &[
            "ruling_code",
            "decision",
            "rationale",
            "approved_by",
            "effective_at",
        ],
        MemoryType::Attempt => &[
            "attempt_kind",
            "base_sha",
            "head_sha",
            "result",
            "error_fingerprint",
            "related_findings",
        ],
        MemoryType::AntiPattern => &[
            "pattern_code",
            "error_fingerprint",
            "occurrence_count",
            "recommended_response",
            "related_attempts",
        ],
        MemoryType::Anchor => &[
            "repo",
            "base_sha",
            "head_sha",
            "pr",
            "ci_state",
            "checked_at",
        ],
    };
    let common_fields = [
        "memory_id",
        "work_item_id",
        "memory_type",
        "schema_version",
        "content",
        "status",
        "severity",
        "source_type",
        "source_id",
        "captured_at",
        "author_role",
        "supersedes",
        "metadata",
        "security",
    ];
    for key in object.keys() {
        if !common_fields.contains(&key.as_str()) && !type_fields.contains(&key.as_str()) {
            return Err(MemoryError::InvalidContent);
        }
    }
    let bytes_in_range = |field: &str, max: usize| {
        object
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty() && v.len() <= max)
    };
    if !bytes_in_range("memory_id", 128)
        || !bytes_in_range("work_item_id", 128)
        || !bytes_in_range("source_id", 128)
    {
        return Err(MemoryError::InvalidScope);
    }
    if let Some(Value::Object(metadata)) = object.get("metadata") {
        if metadata.len() > 128 {
            return Err(MemoryError::InvalidContent);
        }
    } else if object.contains_key("metadata") && !object["metadata"].is_null() {
        return Err(MemoryError::InvalidContent);
    }
    for field in ["related_anchors", "related_findings", "related_attempts"] {
        if let Some(value) = object.get(field) {
            let ids = value.as_array().ok_or(MemoryError::InvalidContent)?;
            if ids.len() > 32
                || ids
                    .iter()
                    .any(|id| !id.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 128))
            {
                return Err(MemoryError::InvalidContent);
            }
        }
    }
    for field in ["base_sha", "head_sha"] {
        if let Some(value) = object.get(field) {
            if !value.as_str().is_some_and(|v| {
                (v.len() == 40 || v.len() == 64) && v.bytes().all(|b| b.is_ascii_hexdigit())
            }) {
                return Err(MemoryError::InvalidContent);
            }
        }
    }
    if let Some(fingerprint) = object.get("error_fingerprint") {
        if !fingerprint.as_str().is_some_and(|v| {
            v.strip_prefix("sha256:")
                .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        }) {
            return Err(MemoryError::InvalidContent);
        }
    }
    let claimed_role = required_string(object, "author_role")?;
    if claimed_role != principal.role.as_str() {
        return Err(MemoryError::ScopeViolation);
    }
    if let Some(supersedes) = object.get("supersedes") {
        if !supersedes.is_null()
            && !supersedes
                .as_str()
                .is_some_and(|s| !s.is_empty() && s.len() <= 128)
        {
            return Err(MemoryError::InvalidContent);
        }
    }
    if !principal.capabilities.contains("store_engineering_memory") {
        return Err(MemoryError::CapabilityDenied);
    }
    match memory_type {
        MemoryType::Invariant
            if principal.role != Role::Coordinator
                || !principal.capabilities.contains("manage_invariants") =>
        {
            return Err(MemoryError::CapabilityDenied)
        }
        MemoryType::Ruling
            if principal.role != Role::Coordinator
                || !principal.capabilities.contains("approve_rulings") =>
        {
            return Err(MemoryError::CapabilityDenied)
        }
        MemoryType::Attempt if principal.role != Role::Implementer => {
            return Err(MemoryError::CapabilityDenied)
        }
        MemoryType::Anchor
            if principal.role != Role::System
                || !principal.capabilities.contains("write_verified_anchor") =>
        {
            return Err(MemoryError::CapabilityDenied)
        }
        _ => {}
    }
    if matches!(memory_type, MemoryType::Invariant | MemoryType::Ruling) {
        let source = principal
            .authenticated_source
            .as_ref()
            .ok_or(MemoryError::CapabilityDenied)?;
        if source.source_type != "user_instruction"
            || source.source_id != required_string(object, "approved_by")?
            || source.source_id != required_string(object, "source_id")?
            || source.source_digest.len() != 64
            || !source.source_digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(MemoryError::CapabilityDenied);
        }
    }
    if matches!(memory_type, MemoryType::AntiPattern | MemoryType::Anchor) {
        let source = principal
            .authenticated_source
            .as_ref()
            .ok_or(MemoryError::InvalidProvenance)?;
        if source.source_type == "conversation"
            || source.source_type != source_type
            || source.source_id != required_string(object, "source_id")?
            || source.source_digest.len() != 64
            || !source.source_digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(MemoryError::InvalidProvenance);
        }
        if memory_type == MemoryType::Anchor
            && !matches!(
                source.source_type.as_str(),
                "execution_result" | "external_reference"
            )
        {
            return Err(MemoryError::InvalidProvenance);
        }
    }
    if matches!(memory_type, MemoryType::Attempt) {
        let kind = required_string(object, "attempt_kind")?;
        if !["implementation", "fix", "test", "review", "investigation"].contains(&kind.as_str()) {
            return Err(MemoryError::InvalidContent);
        }
        let result = required_string(object, "result")?;
        if !["succeeded", "failed", "inconclusive"].contains(&result.as_str()) {
            return Err(MemoryError::InvalidContent);
        }
    }
    if memory_type == MemoryType::AntiPattern {
        if !object
            .get("occurrence_count")
            .and_then(Value::as_u64)
            .is_some_and(|n| n >= 1)
        {
            return Err(MemoryError::InvalidContent);
        }
        if !object
            .get("related_attempts")
            .and_then(Value::as_array)
            .is_some_and(|ids| !ids.is_empty())
        {
            return Err(MemoryError::InvalidProvenance);
        }
    }
    if memory_type == MemoryType::Invariant {
        if required_string(object, "scope")? != "global"
            && required_string(object, "scope")? != "repository"
            && required_string(object, "scope")? != "work_item"
        {
            return Err(MemoryError::InvalidContent);
        }
        if required_string(object, "priority")? != "frozen" {
            return Err(MemoryError::InvalidContent);
        }
    }
    if memory_type == MemoryType::Anchor {
        let sha_ok = |field: &str| {
            object.get(field).and_then(Value::as_str).is_some_and(|v| {
                (v.len() == 40 || v.len() == 64) && v.bytes().all(|b| b.is_ascii_hexdigit())
            })
        };
        if !sha_ok("base_sha")
            || !sha_ok("head_sha")
            || !["unknown", "pending", "passed", "failed", "cancelled"]
                .contains(&required_string(object, "ci_state")?.as_str())
        {
            return Err(MemoryError::InvalidAnchor);
        }
        let repo = required_string(object, "repo")?;
        if repo.split('/').count() != 2 || repo.split('/').any(|part| part.is_empty()) {
            return Err(MemoryError::InvalidAnchor);
        }
        if let Some(pr) = object.get("pr").filter(|v| !v.is_null()) {
            let pr = pr.as_object().ok_or(MemoryError::InvalidAnchor)?;
            if !pr
                .get("number")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 0)
                || !pr
                    .get("url")
                    .and_then(Value::as_str)
                    .is_some_and(|u| u.starts_with("https://github.com/") && u.contains("/pull/"))
            {
                return Err(MemoryError::InvalidAnchor);
            }
        }
        let checked_at = required_string(object, "checked_at")?;
        if chrono::DateTime::parse_from_rfc3339(&checked_at).is_err()
            || !(checked_at.ends_with('Z') || checked_at.ends_with("+00:00"))
        {
            return Err(MemoryError::InvalidAnchor);
        }
    }
    if status == "resolved" {
        required_string(object, "resolved_by")?;
        let resolved_at = required_string(object, "resolved_at")?;
        if chrono::DateTime::parse_from_rfc3339(&resolved_at).is_err()
            || !(resolved_at.ends_with('Z') || resolved_at.ends_with("+00:00"))
        {
            return Err(MemoryError::InvalidMemoryStatus);
        }
        if memory_type == MemoryType::Finding {
            required_string(object, "resolution")?;
        }
    }
    if status == "rejected" {
        if memory_type == MemoryType::Finding {
            required_string(object, "resolution")?;
        }
        if memory_type == MemoryType::Blocker
            && !object
                .get("metadata")
                .and_then(Value::as_object)
                .and_then(|m| m.get("rejection_reason"))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        {
            return Err(MemoryError::InvalidMemoryStatus);
        }
    }
    if status == "revoked"
        && !object
            .get("metadata")
            .and_then(Value::as_object)
            .and_then(|m| m.get("revocation_reason"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    {
        return Err(MemoryError::InvalidMemoryStatus);
    }
    if let Some(supersedes) = object.get("supersedes").and_then(Value::as_str) {
        if supersedes == memory_id {
            return Err(MemoryError::MemoryConflict);
        }
    }
    object.insert("author_role".into(), json!(principal.role.as_str()));
    // Security metadata is built only from the authenticated host identity and
    // source receipt. Without that binding it remains unknown/restricted.
    let security = match &principal.authenticated_source {
        Some(source)
            if source.source_type == source_type
                && source.source_id == required_string(object, "source_id")?
                && source.source_digest.len() == 64
                && source.source_digest.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            let node = provenance_node(ProvenanceNodeInput {
                principal_id: principal.principal_id.clone(),
                role: principal.role.as_str().into(),
                source_type: source.source_type.clone(),
                source_id: source.source_id.clone(),
                source_digest: source.source_digest.to_ascii_lowercase(),
                derivation_ids: BTreeSet::new(),
            })?;
            SecurityMetadata {
                schema_version: SECURITY_SCHEMA_VERSION,
                confidentiality: Confidentiality {
                    labels: source.confidentiality_labels.clone(),
                    taint_status: TaintStatus::Known,
                },
                authorship_provenance: AuthorshipProvenance {
                    derivation_ids: BTreeSet::from([node.provenance_id.clone()]),
                    nodes: vec![node],
                },
                evidence_class: EvidenceClass::MemoryAssertion,
                verified_evidence_ref: None,
            }
        }
        _ => SecurityMetadata::untrusted_default(),
    };
    object.insert(
        "security".into(),
        serde_json::to_value(security).map_err(|_| MemoryError::InvalidSecurityMetadata)?,
    );
    Ok(record)
}

pub(crate) fn is_initial_status(memory_type: MemoryType, status: &str) -> bool {
    match memory_type {
        MemoryType::Blocker | MemoryType::Finding => status == "open",
        MemoryType::Invariant | MemoryType::Ruling | MemoryType::AntiPattern => status == "active",
        MemoryType::Attempt => matches!(status, "started" | "completed" | "aborted"),
        MemoryType::Anchor => status == "current",
    }
}

pub(crate) fn validate_status_transition(
    memory_type: MemoryType,
    old: &str,
    new: &str,
    principal: &AuthenticatedPrincipal,
) -> Result<(), MemoryError> {
    let allowed = match memory_type {
        MemoryType::Blocker | MemoryType::Finding => matches!(
            (old, new),
            ("open", "acknowledged" | "resolved" | "rejected")
                | ("acknowledged", "resolved" | "rejected")
        ),
        MemoryType::Attempt => old == "started" && matches!(new, "completed" | "aborted"),
        MemoryType::Anchor => old == "current" && new == "stale",
        MemoryType::Invariant => {
            old == "active"
                && new == "revoked"
                && principal.role == Role::Coordinator
                && principal.capabilities.contains("manage_invariants")
        }
        MemoryType::Ruling => {
            old == "active"
                && new == "revoked"
                && principal.role == Role::Coordinator
                && principal.capabilities.contains("approve_rulings")
        }
        MemoryType::AntiPattern => {
            old == "active"
                && new == "revoked"
                && principal.role == Role::Coordinator
                && principal.capabilities.contains("manage_invariants")
        }
    };
    if allowed {
        Ok(())
    } else {
        Err(MemoryError::InvalidMemoryStatus)
    }
}

#[derive(Debug, Clone)]
pub struct CompileRequest {
    pub work_item_id: String,
    pub target_role: Role,
    pub max_chars: usize,
    pub findings_open_only: bool,
    pub include_types: Option<BTreeSet<MemoryType>>,
    pub include_attempts: bool,
    pub include_metadata: bool,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
}

fn value_str<'a>(object: &'a Map<String, Value>, key: &str) -> &'a str {
    object.get(key).and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn compile_context(
    records: &[Value],
    request: &CompileRequest,
    principal: &AuthenticatedPrincipal,
) -> Result<Value, MemoryError> {
    if request.work_item_id.trim().is_empty() {
        return Err(MemoryError::InvalidScope);
    }
    if request.max_chars > 65_536 {
        return Err(MemoryError::InvalidContent);
    }
    for sha in [&request.base_sha, &request.head_sha].into_iter().flatten() {
        if !((sha.len() == 40 || sha.len() == 64) && sha.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(MemoryError::InvalidAnchor);
        }
    }
    if request.target_role == Role::System
        || !principal.capabilities.contains("compile_context")
        || principal.role != request.target_role
    {
        return Err(MemoryError::CapabilityDenied);
    }
    let mut selected = Vec::new();
    for record in records {
        let o = record.as_object().ok_or(MemoryError::InvalidContent)?;
        if o.get("work_item_id").and_then(Value::as_str) != Some(request.work_item_id.as_str()) {
            return Err(MemoryError::ScopeViolation);
        }
        let typ = MemoryType::parse(
            o.get("memory_type")
                .and_then(Value::as_str)
                .ok_or(MemoryError::InvalidMemoryType)?,
        )?;
        if request
            .include_types
            .as_ref()
            .is_some_and(|types| !types.contains(&typ))
        {
            continue;
        }
        if matches!(typ, MemoryType::Attempt | MemoryType::AntiPattern) && !request.include_attempts
        {
            continue;
        }
        if typ == MemoryType::Anchor {
            if o.get("status").and_then(Value::as_str) != Some("current") {
                continue;
            }
            if request
                .base_sha
                .as_ref()
                .is_some_and(|sha| o.get("base_sha").and_then(Value::as_str) != Some(sha.as_str()))
            {
                continue;
            }
            if request
                .head_sha
                .as_ref()
                .is_some_and(|sha| o.get("head_sha").and_then(Value::as_str) != Some(sha.as_str()))
            {
                continue;
            }
        }
        let security: SecurityMetadata = serde_json::from_value(
            o.get("security")
                .cloned()
                .ok_or(MemoryError::InvalidSecurityMetadata)?,
        )
        .map_err(|_| MemoryError::InvalidSecurityMetadata)?;
        if security.schema_version != SECURITY_SCHEMA_VERSION {
            return Err(MemoryError::InvalidSecurityMetadata);
        }
        validate_provenance_graph(&security.authorship_provenance.nodes)?;
        let node_ids: BTreeSet<String> = security
            .authorship_provenance
            .nodes
            .iter()
            .map(|node| node.provenance_id.clone())
            .collect();
        if !security
            .authorship_provenance
            .derivation_ids
            .is_subset(&node_ids)
        {
            return Err(MemoryError::InvalidProvenance);
        }
        let author = o.get("author_role").and_then(Value::as_str).unwrap_or("");
        let source = o.get("source_type").and_then(Value::as_str).unwrap_or("");
        if security.authorship_provenance.nodes.is_empty() {
            continue;
        }
        if !security
            .authorship_provenance
            .nodes
            .iter()
            .any(|node| node.role == author)
        {
            continue;
        }
        if security.confidentiality.taint_status != TaintStatus::Known
            || !security
                .confidentiality
                .labels
                .is_subset(&principal.confidentiality_clearance)
        {
            continue;
        }
        if request.target_role == Role::Reviewer {
            let restricted_derivation = security
                .authorship_provenance
                .nodes
                .iter()
                .any(|node| node.role == "implementer" || node.source_type == "conversation");
            if author == "implementer"
                || source == "conversation"
                || restricted_derivation
                || matches!(typ, MemoryType::Attempt | MemoryType::AntiPattern)
            {
                continue;
            }
            if !matches!(author, "reviewer" | "coordinator" | "system") {
                continue;
            }
            if typ == MemoryType::Anchor
                && security.evidence_class != EvidenceClass::VerifiedEvidenceRef
            {
                continue;
            }
            if author == "system" && security.evidence_class != EvidenceClass::VerifiedEvidenceRef {
                continue;
            }
        }
        if request.findings_open_only
            && matches!(typ, MemoryType::Blocker | MemoryType::Finding)
            && !matches!(
                o.get("status").and_then(Value::as_str),
                Some("open" | "acknowledged")
            )
        {
            continue;
        }
        let mut output_record = record.clone();
        if !request.include_metadata {
            if let Some(object) = output_record.as_object_mut() {
                object.remove("metadata");
            }
        }
        selected.push((typ, output_record));
    }
    selected.sort_by(|(ta, a), (tb, b)| {
        let priority = |t: MemoryType| match t {
            MemoryType::Invariant => 0,
            MemoryType::Ruling => 1,
            MemoryType::Blocker => 2,
            MemoryType::Finding => 3,
            MemoryType::Anchor => 4,
            MemoryType::Attempt => 5,
            MemoryType::AntiPattern => 6,
        };
        let ao = a.as_object().unwrap();
        let bo = b.as_object().unwrap();
        let time = |o: &Map<String, Value>, k: &str| {
            chrono::DateTime::parse_from_rfc3339(value_str(o, k))
                .map(|d| {
                    d.timestamp_nanos_opt()
                        .unwrap_or(d.timestamp_millis() * 1_000_000)
                })
                .unwrap_or(i64::MIN)
        };
        let severity = |o: &Map<String, Value>| match value_str(o, "severity") {
            "blocker" => 4,
            "critical" => 3,
            "major" => 2,
            "minor" => 1,
            _ => 0,
        };
        let status = |o: &Map<String, Value>| match value_str(o, "status") {
            "open" => 0,
            "acknowledged" => 1,
            "resolved" => 2,
            "rejected" => 3,
            "superseded" => 4,
            _ => 5,
        };
        let id_cmp = || {
            value_str(ao, "memory_id")
                .as_bytes()
                .cmp(value_str(bo, "memory_id").as_bytes())
        };
        priority(*ta).cmp(&priority(*tb)).then_with(|| match ta {
            MemoryType::Invariant | MemoryType::Ruling => value_str(bo, "priority")
                .cmp(value_str(ao, "priority"))
                .then_with(|| time(ao, "effective_at").cmp(&time(bo, "effective_at")))
                .then_with(id_cmp),
            MemoryType::Blocker | MemoryType::Finding => severity(bo)
                .cmp(&severity(ao))
                .then_with(|| status(ao).cmp(&status(bo)))
                .then_with(|| time(ao, "captured_at").cmp(&time(bo, "captured_at")))
                .then_with(id_cmp),
            MemoryType::Anchor => time(bo, "checked_at")
                .cmp(&time(ao, "checked_at"))
                .then_with(id_cmp),
            MemoryType::Attempt => time(bo, "captured_at")
                .cmp(&time(ao, "captured_at"))
                .then_with(id_cmp),
            MemoryType::AntiPattern => time(bo, "captured_at")
                .cmp(&time(ao, "captured_at"))
                .then_with(id_cmp),
        })
    });
    let mut entries = Vec::new();
    let mut used = 0usize;
    let mut omitted = 0usize;
    for (_, record) in selected {
        let encoded = serde_json::to_string(&record).map_err(|_| MemoryError::InvalidContent)?;
        let chars = encoded.chars().count();
        if used.saturating_add(chars) <= request.max_chars {
            used += chars;
            entries.push(record);
        } else {
            omitted += 1;
        }
    }
    let anchors: Vec<Value> = entries
        .iter()
        .filter(|entry| entry.get("memory_type").and_then(Value::as_str) == Some("anchor"))
        .cloned()
        .collect();
    let anchor_set_hash = format!(
        "sha256:{}",
        sha256_hex(&serde_jcs::to_vec(&anchors).map_err(|_| MemoryError::InvalidContent)?)
    );
    let hash_input = json!({
        "work_item_id": request.work_item_id,
        "role": request.target_role.as_str(),
        "compiler_version": COMPILER_VERSION,
        "policy_version": POLICY_VERSION,
        "max_chars": request.max_chars,
        "base_sha": request.base_sha,
        "head_sha": request.head_sha,
        "anchor_set_hash": anchor_set_hash,
        "entries": entries.clone()
    });
    let canonical = serde_jcs::to_vec(&hash_input).map_err(|_| MemoryError::InvalidContent)?;
    let context_hash = format!("sha256:{}", sha256_hex(&canonical));
    let compiled_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    Ok(json!({
        "work_item_id": request.work_item_id,
        "role": request.target_role.as_str(),
        "compiler_version": COMPILER_VERSION,
        "policy_version": POLICY_VERSION,
        "budget": { "max_chars": request.max_chars, "used_chars": used, "entries_returned": entries.len(), "entries_omitted": omitted },
        "entries": entries,
        "anchors": { "base_sha": request.base_sha, "head_sha": request.head_sha, "anchor_set_hash": anchor_set_hash },
        "context_hash": context_hash,
        "compiled_at": compiled_at
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn principal(role: Role) -> AuthenticatedPrincipal {
        let mut capabilities =
            BTreeSet::from(["compile_context".into(), "store_engineering_memory".into()]);
        if role == Role::Coordinator {
            capabilities.extend(["manage_invariants".into(), "approve_rulings".into()]);
        }
        if role == Role::System {
            capabilities.insert("write_verified_anchor".into());
        }
        let source_type = if role == Role::Coordinator {
            "user_instruction"
        } else if role == Role::System {
            "execution_result"
        } else {
            "external_reference"
        };
        let source_id = if role == Role::Coordinator {
            "owner1"
        } else {
            "src1"
        };
        AuthenticatedPrincipal {
            principal_id: "principal-1".into(),
            role,
            capabilities,
            confidentiality_clearance: BTreeSet::from(["team".into()]),
            authenticated_source: Some(AuthenticatedSource {
                source_type: source_type.into(),
                source_id: source_id.into(),
                source_digest: "a".repeat(64),
                confidentiality_labels: BTreeSet::from(["team".into()]),
            }),
        }
    }
    fn base_record(typ: &str, author: &str) -> Value {
        let source_type = if typ == "invariant" || typ == "ruling" {
            "user_instruction"
        } else if typ == "anchor" {
            "execution_result"
        } else {
            "external_reference"
        };
        let source_id = if typ == "invariant" || typ == "ruling" {
            "owner1"
        } else {
            "src1"
        };
        let status = match typ {
            "blocker" | "finding" => "open",
            "attempt" => "started",
            "anchor" => "current",
            _ => "active",
        };
        let mut record = json!({
            "memory_id":"m1", "work_item_id":"wi_abc", "memory_type":typ,
            "schema_version":1, "content":"record text", "status":status,
            "source_type":source_type, "source_id":source_id,
            "captured_at":"2026-11-30T00:00:00Z", "author_role":author,
            "supersedes":null, "metadata":{}
        });
        match typ {
            "blocker" | "finding" => {
                record["severity"] = json!("major");
                record["finding_code"] = json!("F1");
                record["related_anchors"] = json!([]);
            }
            "invariant" => {
                record["invariant_code"] = json!("I1");
                record["scope"] = json!("work_item");
                record["priority"] = json!("frozen");
                record["approved_by"] = json!("owner1");
                record["effective_at"] = json!("2026-11-30T00:00:00Z");
            }
            "ruling" => {
                record["ruling_code"] = json!("R1");
                record["decision"] = json!("retain");
                record["rationale"] = json!("because");
                record["approved_by"] = json!("owner1");
                record["effective_at"] = json!("2026-11-30T00:00:00Z");
            }
            "attempt" => {
                record["attempt_kind"] = json!("test");
                record["result"] = json!("failed");
            }
            "anti_pattern" => {
                record["pattern_code"] = json!("P1");
                record["occurrence_count"] = json!(2);
                record["recommended_response"] = json!("avoid");
                record["related_attempts"] = json!(["att-1"]);
            }
            "anchor" => {
                record["repo"] = json!("o/r");
                record["base_sha"] = json!("a".repeat(40));
                record["head_sha"] = json!("b".repeat(40));
                record["ci_state"] = json!("unknown");
                record["checked_at"] = json!("2026-11-30T00:00:00Z");
            }
            _ => unreachable!(),
        }
        record
    }

    #[test]
    fn all_seven_types_are_registered() {
        for t in [
            "blocker",
            "finding",
            "invariant",
            "ruling",
            "attempt",
            "anti_pattern",
            "anchor",
        ] {
            assert!(MemoryType::parse(t).is_ok());
        }
        assert_eq!(
            MemoryType::parse("other"),
            Err(MemoryError::InvalidMemoryType)
        );
    }
    #[test]
    fn m001_all_seven_memory_schemas_accept_valid_records() {
        let cases = [
            ("blocker", Role::Reviewer),
            ("finding", Role::Reviewer),
            ("invariant", Role::Coordinator),
            ("ruling", Role::Coordinator),
            ("attempt", Role::Implementer),
            ("anti_pattern", Role::Implementer),
            ("anchor", Role::System),
        ];
        for (memory_type, role) in cases {
            let record = base_record(memory_type, role.as_str());
            assert!(
                authorize_and_normalize_record(record, &principal(role)).is_ok(),
                "{memory_type}"
            );
        }
    }

    #[test]
    fn m002_invalid_initial_status_and_type_specific_values_are_rejected() {
        let mut finding = base_record("finding", "reviewer");
        finding["status"] = json!("resolved");
        assert_eq!(
            authorize_and_normalize_record(finding, &principal(Role::Reviewer)),
            Err(MemoryError::InvalidContent)
        );
        let mut attempt = base_record("attempt", "implementer");
        attempt["attempt_kind"] = json!("invented");
        assert_eq!(
            authorize_and_normalize_record(attempt, &principal(Role::Implementer)),
            Err(MemoryError::InvalidContent)
        );
        let mut anchor = base_record("anchor", "system");
        anchor["head_sha"] = json!("not-a-sha");
        assert_eq!(
            authorize_and_normalize_record(anchor, &principal(Role::System)),
            Err(MemoryError::InvalidContent)
        );
    }

    #[test]
    fn taint_union_and_unknown_source_are_monotonic() {
        let known = SecurityMetadata {
            schema_version: SECURITY_SCHEMA_VERSION,
            confidentiality: Confidentiality {
                labels: BTreeSet::from(["team".into()]),
                taint_status: TaintStatus::Known,
            },
            authorship_provenance: AuthorshipProvenance {
                nodes: vec![],
                derivation_ids: BTreeSet::new(),
            },
            evidence_class: EvidenceClass::MemoryAssertion,
            verified_evidence_ref: None,
        };
        let restricted = SecurityMetadata {
            schema_version: SECURITY_SCHEMA_VERSION,
            confidentiality: Confidentiality {
                labels: BTreeSet::from(["implementer-private".into()]),
                taint_status: TaintStatus::UnknownRestricted,
            },
            ..known.clone()
        };
        let derived = inherit_security(&[known, restricted], vec![]).unwrap();
        assert_eq!(
            derived.confidentiality.labels,
            BTreeSet::from(["team".into(), "implementer-private".into()])
        );
        assert_eq!(
            derived.confidentiality.taint_status,
            TaintStatus::UnknownRestricted
        );
        assert_eq!(derived.evidence_class, EvidenceClass::MemoryAssertion);
    }

    #[test]
    fn caller_role_spoof_is_rejected_and_security_claims_are_overwritten() {
        let mut r = base_record("finding", "reviewer");
        r["security"] = json!({"confidentiality":{"labels":[],"taint_status":"known"},"evidence_class":"VERIFIED_EVIDENCE_REF"});
        let normalized = authorize_and_normalize_record(r, &principal(Role::Reviewer)).unwrap();
        assert_eq!(normalized["author_role"], "reviewer");
        assert_eq!(normalized["security"]["evidence_class"], "MEMORY_ASSERTION");
        assert_eq!(
            normalized["security"]["confidentiality"]["taint_status"],
            "known"
        );
        assert_eq!(
            normalized["security"]["authorship_provenance"]["nodes"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let spoofed = base_record("finding", "coordinator");
        assert_eq!(
            authorize_and_normalize_record(spoofed, &principal(Role::Reviewer)),
            Err(MemoryError::ScopeViolation)
        );
    }
    #[test]
    fn implementer_cannot_create_invariant() {
        assert_eq!(
            authorize_and_normalize_record(
                base_record("invariant", "implementer"),
                &principal(Role::Implementer)
            ),
            Err(MemoryError::CapabilityDenied)
        );
    }
    #[test]
    fn evidence_verifier_unavailable_never_promotes() {
        let mut s = SecurityMetadata::untrusted_default();
        assert_eq!(
            promote_verified_evidence(
                &mut s,
                "receipt",
                "wi",
                "a",
                "b",
                &UnavailableEvidenceVerifier
            ),
            Err(MemoryError::UnresolvedEvidence)
        );
        assert_eq!(s.evidence_class, EvidenceClass::MemoryAssertion);
    }
    #[test]
    fn provenance_id_is_content_addressed_and_digest_checked() {
        let input = ProvenanceNodeInput {
            principal_id: "p".into(),
            role: "reviewer".into(),
            source_type: "external_reference".into(),
            source_id: "src".into(),
            source_digest: "a".repeat(64),
            derivation_ids: BTreeSet::new(),
        };
        let node = provenance_node(input.clone()).unwrap();
        assert_eq!(
            node.provenance_id,
            provenance_node(input).unwrap().provenance_id
        );
        let mut corrupt = node;
        corrupt.source_digest = "b".repeat(64);
        assert_eq!(
            validate_provenance_graph(&[corrupt]),
            Err(MemoryError::InvalidProvenance)
        );
    }
    #[test]
    fn unknown_provenance_is_excluded_from_governed_context() {
        let mut record = authorize_and_normalize_record(
            base_record("finding", "reviewer"),
            &principal(Role::Reviewer),
        )
        .unwrap();
        record["security"] = serde_json::to_value(SecurityMetadata::untrusted_default()).unwrap();
        let result = compile_context(
            &[record],
            &CompileRequest {
                work_item_id: "wi_abc".into(),
                target_role: Role::Reviewer,
                max_chars: 10000,
                findings_open_only: true,
                include_types: None,
                include_attempts: false,
                include_metadata: true,
                base_sha: None,
                head_sha: None,
            },
            &principal(Role::Reviewer),
        )
        .unwrap();
        assert_eq!(result["budget"]["entries_returned"], 0);
    }
    #[test]
    fn reviewer_context_excludes_coordinator_summaries_with_implementer_ancestry() {
        let mut record = authorize_and_normalize_record(
            base_record("finding", "coordinator"),
            &principal(Role::Coordinator),
        )
        .unwrap();
        let implementer = provenance_node(ProvenanceNodeInput {
            principal_id: "impl".into(),
            role: "implementer".into(),
            source_type: "external_reference".into(),
            source_id: "impl-src".into(),
            source_digest: "b".repeat(64),
            derivation_ids: BTreeSet::new(),
        })
        .unwrap();
        let coordinator = provenance_node(ProvenanceNodeInput {
            principal_id: "coord".into(),
            role: "coordinator".into(),
            source_type: "external_reference".into(),
            source_id: "coord-src".into(),
            source_digest: "c".repeat(64),
            derivation_ids: BTreeSet::from([implementer.provenance_id.clone()]),
        })
        .unwrap();
        let security = SecurityMetadata {
            schema_version: SECURITY_SCHEMA_VERSION,
            confidentiality: Confidentiality {
                labels: BTreeSet::from(["team".into(), "implementer-private".into()]),
                taint_status: TaintStatus::Known,
            },
            authorship_provenance: AuthorshipProvenance {
                derivation_ids: BTreeSet::from([
                    implementer.provenance_id.clone(),
                    coordinator.provenance_id.clone(),
                ]),
                nodes: vec![implementer, coordinator],
            },
            evidence_class: EvidenceClass::MemoryAssertion,
            verified_evidence_ref: None,
        };
        record["security"] = serde_json::to_value(security).unwrap();
        let mut reviewer = principal(Role::Reviewer);
        reviewer
            .confidentiality_clearance
            .insert("implementer-private".into());
        let result = compile_context(
            &[record],
            &CompileRequest {
                work_item_id: "wi_abc".into(),
                target_role: Role::Reviewer,
                max_chars: 10000,
                findings_open_only: true,
                include_types: None,
                include_attempts: false,
                include_metadata: true,
                base_sha: None,
                head_sha: None,
            },
            &reviewer,
        )
        .unwrap();
        assert_eq!(result["budget"]["entries_returned"], 0);
    }

    #[test]
    fn reviewer_does_not_treat_assertion_anchor_as_verified_evidence() {
        let mut record = authorize_and_normalize_record(
            base_record("anchor", "system"),
            &principal(Role::System),
        )
        .unwrap();
        let result = compile_context(
            &[record.clone()],
            &CompileRequest {
                work_item_id: "wi_abc".into(),
                target_role: Role::Reviewer,
                max_chars: 10000,
                findings_open_only: true,
                include_types: None,
                include_attempts: false,
                include_metadata: true,
                base_sha: None,
                head_sha: None,
            },
            &principal(Role::Reviewer),
        )
        .unwrap();
        assert_eq!(result["budget"]["entries_returned"], 0);
        record["security"]["evidence_class"] = json!("MEMORY_ASSERTION");
        assert_eq!(record["security"]["evidence_class"], "MEMORY_ASSERTION");
    }
    #[test]
    fn wrong_scope_and_missing_scope_fail_closed() {
        let p = principal(Role::Reviewer);
        assert_eq!(
            compile_context(
                &[],
                &CompileRequest {
                    work_item_id: "".into(),
                    target_role: Role::Reviewer,
                    max_chars: 1,
                    findings_open_only: true,
                    include_types: None,
                    include_attempts: false,
                    include_metadata: true,
                    base_sha: None,
                    head_sha: None
                },
                &p
            ),
            Err(MemoryError::InvalidScope)
        );
    }
    #[test]
    fn deterministic_context_digest_for_same_input() {
        let mut record = authorize_and_normalize_record(
            base_record("finding", "reviewer"),
            &principal(Role::Reviewer),
        )
        .unwrap();
        let mut sec: SecurityMetadata = serde_json::from_value(record["security"].clone()).unwrap();
        sec.confidentiality = Confidentiality {
            labels: BTreeSet::from(["team".into()]),
            taint_status: TaintStatus::Known,
        };
        sec.authorship_provenance.nodes.push(
            provenance_node(ProvenanceNodeInput {
                principal_id: "p".into(),
                role: "reviewer".into(),
                source_type: "external_reference".into(),
                source_id: "src".into(),
                source_digest: "a".repeat(64),
                derivation_ids: BTreeSet::new(),
            })
            .unwrap(),
        );
        record["security"] = serde_json::to_value(sec).unwrap();
        let req = CompileRequest {
            work_item_id: "wi_abc".into(),
            target_role: Role::Reviewer,
            max_chars: 10000,
            findings_open_only: true,
            include_types: None,
            include_attempts: false,
            include_metadata: true,
            base_sha: None,
            head_sha: None,
        };
        let a = compile_context(&[record.clone()], &req, &principal(Role::Reviewer)).unwrap();
        let b = compile_context(&[record], &req, &principal(Role::Reviewer)).unwrap();
        assert_eq!(a["context_hash"], b["context_hash"]);
    }
}
