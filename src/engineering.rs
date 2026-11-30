//! Typed engineering memory and deterministic context compilation.
//!
//! This module is additive. It does not change `MemoryEntry` or `MemoryAdapter`.
//! It owns the v0.2 domain model, policy checks, the deterministic compiler,
//! and canonical digest generation.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::adapter::{AdapterError, AdapterResult};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RecordKind {
    Invariant,
    Ruling,
    Finding,
    Attempt,
    Antipattern,
    Anchor,
    CheckOutput,
    Note,
}

impl RecordKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invariant => "INVARIANT",
            Self::Ruling => "RULING",
            Self::Finding => "FINDING",
            Self::Attempt => "ATTEMPT",
            Self::Antipattern => "ANTIPATTERN",
            Self::Anchor => "ANCHOR",
            Self::CheckOutput => "CHECK_OUTPUT",
            Self::Note => "NOTE",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RecordStatus {
    Open,
    Closed,
    Superseded,
}

impl RecordStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::Closed => "CLOSED",
            Self::Superseded => "SUPERSEDED",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Severity {
    Blocker,
    Major,
    Minor,
}

impl Severity {
    fn rank(self) -> u8 {
        match self {
            Self::Blocker => 0,
            Self::Major => 1,
            Self::Minor => 2,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blocker => "BLOCKER",
            Self::Major => "MAJOR",
            Self::Minor => "MINOR",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ActorRole {
    Implementer,
    Reviewer,
    Coordinator,
}

impl ActorRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Implementer => "implementer",
            Self::Reviewer => "reviewer",
            Self::Coordinator => "coordinator",
        }
    }
}

/// Parses an asserted actor role from the protocol. Unknown values are invalid.
pub fn actor_parse(value: &str) -> AdapterResult<ActorRole> {
    match value {
        "implementer" => Ok(ActorRole::Implementer),
        "reviewer" => Ok(ActorRole::Reviewer),
        "coordinator" => Ok(ActorRole::Coordinator),
        other => Err(AdapterError::InvalidRole(other.to_owned())),
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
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
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CiState {
    Unknown,
    Pass,
    Fail,
    Running,
}

impl CiState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "UNKNOWN",
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Running => "RUNNING",
        }
    }
}

/// Mirrors the v0.1 provenance contract.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordProvenance {
    pub source_type: String,
    pub source_id: String,
    pub captured_at: DateTime<Utc>,
}

impl RecordProvenance {
    pub fn validate(&self) -> AdapterResult<()> {
        if !matches!(
            self.source_type.as_str(),
            "conversation" | "user_instruction" | "execution_result" | "external_reference"
        ) {
            return Err(AdapterError::InvalidRecord(
                "unsupported provenance source_type".into(),
            ));
        }
        if self.source_id.trim().is_empty() {
            return Err(AdapterError::InvalidRecord(
                "provenance source_id must not be empty".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EngineeringRecord {
    pub record_id: Uuid,
    pub work_item_id: String,
    pub kind: RecordKind,
    pub status: RecordStatus,
    pub content: String,
    pub content_hash: String,
    pub severity: Option<Severity>,
    pub first_seen_sha: Option<String>,
    pub closed_by_sha: Option<String>,
    pub error_fingerprint: Option<String>,
    pub session_id: Option<String>,
    pub provenance: RecordProvenance,
    pub created_at: DateTime<Utc>,
}

impl EngineeringRecord {
    pub fn validate(&self) -> AdapterResult<()> {
        validate_work_item_id(&self.work_item_id)?;
        if self.content.trim().is_empty() {
            return Err(AdapterError::InvalidRecord(
                "content must not be empty".into(),
            ));
        }
        self.provenance.validate()?;
        if self
            .session_id
            .as_ref()
            .is_some_and(|s| s.trim().is_empty())
        {
            return Err(AdapterError::InvalidRecord(
                "session_id must not be empty when provided".into(),
            ));
        }
        match self.kind {
            RecordKind::Finding => {
                if self.severity.is_none() {
                    return Err(AdapterError::InvalidRecord(
                        "FINDING requires severity".into(),
                    ));
                }
                if self.first_seen_sha.is_none() {
                    return Err(AdapterError::InvalidRecord(
                        "FINDING requires first_seen_sha".into(),
                    ));
                }
                validate_git_sha(self.first_seen_sha.as_deref())?;
            }
            RecordKind::Attempt | RecordKind::Antipattern => {
                if self
                    .error_fingerprint
                    .as_ref()
                    .is_none_or(|s| s.trim().is_empty())
                {
                    return Err(AdapterError::InvalidRecord(
                        "ATTEMPT and ANTIPATTERN require error_fingerprint".into(),
                    ));
                }
            }
            _ => {
                if self.severity.is_some()
                    || self.first_seen_sha.is_some()
                    || self.closed_by_sha.is_some()
                {
                    return Err(AdapterError::InvalidRecord(
                        "severity and finding-specific fields are only valid for FINDING".into(),
                    ));
                }
                // Final decision #2: non ATTEMPT/ANTIPATTERN cannot carry fingerprint.
                if self.error_fingerprint.is_some() {
                    return Err(AdapterError::InvalidRecord(
                        "error_fingerprint is only valid for ATTEMPT and ANTIPATTERN".into(),
                    ));
                }
            }
        }
        if let Some(sha) = &self.closed_by_sha {
            validate_git_sha(Some(sha))?;
        }
        let expected = content_hash(&self.content);
        if self.content_hash != expected {
            return Err(AdapterError::InvalidRecord(
                "content_hash does not match content".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Anchor {
    pub work_item_id: String,
    pub repo: String,
    pub branch: String,
    pub base_sha: String,
    pub head_sha: String,
    pub ci_state: CiState,
    pub fencing_token: i64,
    pub provenance: RecordProvenance,
    pub updated_at: DateTime<Utc>,
}

impl Anchor {
    pub fn validate(&self) -> AdapterResult<()> {
        validate_work_item_id(&self.work_item_id)?;
        if self.repo.trim().is_empty() || self.branch.trim().is_empty() {
            return Err(AdapterError::InvalidAnchor(
                "repo and branch must not be empty".into(),
            ));
        }
        validate_git_sha(Some(&self.base_sha))?;
        validate_git_sha(Some(&self.head_sha))?;
        if self.fencing_token < 0 {
            return Err(AdapterError::InvalidAnchor(
                "fencing_token must not be negative".into(),
            ));
        }
        self.provenance.validate()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordInput {
    pub work_item_id: String,
    pub kind: RecordKind,
    pub content: String,
    #[serde(default)]
    pub status: Option<RecordStatus>,
    #[serde(default)]
    pub severity: Option<Severity>,
    #[serde(default)]
    pub first_seen_sha: Option<String>,
    #[serde(default)]
    pub error_fingerprint: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    pub provenance: RecordProvenance,
}

impl RecordInput {
    pub fn validate(&self) -> AdapterResult<()> {
        validate_work_item_id(&self.work_item_id)?;
        if self.content.trim().is_empty() {
            return Err(AdapterError::InvalidRecord(
                "content must not be empty".into(),
            ));
        }
        self.provenance.validate()?;
        // Final decision #1: new records must start OPEN so every later state
        // change has a transition-ledger entry.
        if self
            .status
            .is_some_and(|status| status != RecordStatus::Open)
        {
            return Err(AdapterError::InvalidRecord(
                "new records must start in OPEN status".into(),
            ));
        }
        match self.kind {
            RecordKind::Finding => {
                if self.severity.is_none() || self.first_seen_sha.is_none() {
                    return Err(AdapterError::InvalidRecord(
                        "FINDING requires severity and first_seen_sha".into(),
                    ));
                }
                validate_git_sha(self.first_seen_sha.as_deref())?;
            }
            RecordKind::Attempt | RecordKind::Antipattern => {
                if self
                    .error_fingerprint
                    .as_ref()
                    .is_none_or(|s| s.trim().is_empty())
                {
                    return Err(AdapterError::InvalidRecord(
                        "error_fingerprint is required".into(),
                    ));
                }
            }
            _ => {
                if self.severity.is_some() || self.first_seen_sha.is_some() {
                    return Err(AdapterError::InvalidRecord(
                        "finding-specific fields are invalid for this kind".into(),
                    ));
                }
                if self.error_fingerprint.is_some() {
                    return Err(AdapterError::InvalidRecord(
                        "error_fingerprint is only valid for ATTEMPT and ANTIPATTERN".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransitionInput {
    pub work_item_id: String,
    pub record_id: Uuid,
    pub from: RecordStatus,
    pub to: RecordStatus,
    pub artifact_sha: String,
    pub provenance: RecordProvenance,
}

impl TransitionInput {
    pub fn validate(&self) -> AdapterResult<()> {
        validate_work_item_id(&self.work_item_id)?;
        validate_git_sha(Some(&self.artifact_sha))?;
        self.provenance.validate()?;
        if !legal_transition(self.from, self.to) {
            return Err(AdapterError::InvalidTransition(format!(
                "{} -> {} is not legal",
                self.from.as_str(),
                self.to.as_str()
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransitionResult {
    pub transition_id: Uuid,
    pub record_id: Uuid,
    pub from: RecordStatus,
    pub to: RecordStatus,
    pub artifact_sha: String,
}

pub fn legal_transition(from: RecordStatus, to: RecordStatus) -> bool {
    matches!(
        (from, to),
        (RecordStatus::Open, RecordStatus::Closed)
            | (RecordStatus::Open, RecordStatus::Superseded)
            | (RecordStatus::Closed, RecordStatus::Superseded)
    )
}

pub fn validate_git_sha(value: Option<&str>) -> AdapterResult<()> {
    let Some(value) = value else {
        return Err(AdapterError::InvalidRecord("missing Git SHA".into()));
    };
    if !matches!(value.len(), 40 | 64) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AdapterError::InvalidRecord(
            "Git SHA must be 40 or 64 hexadecimal characters".into(),
        ));
    }
    Ok(())
}

/// v0.1 WorkItem format is preserved: wi_<UUIDv4>.
pub fn validate_work_item_id(value: &str) -> AdapterResult<()> {
    let Some(uuid_text) = value.strip_prefix("wi_") else {
        return Err(AdapterError::Validation(
            "work_item_id must use wi_<UUIDv4>".into(),
        ));
    };
    let uuid = Uuid::parse_str(uuid_text)
        .map_err(|_| AdapterError::Validation("invalid WorkItem UUID".into()))?;
    if uuid.get_version_num() != 4 {
        return Err(AdapterError::Validation(
            "WorkItem identifier must contain UUIDv4".into(),
        ));
    }
    Ok(())
}

pub fn content_hash(content: &str) -> String {
    hex_digest(content.as_bytes())
}

pub fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn authorize_record_write(role: ActorRole, kind: RecordKind) -> AdapterResult<()> {
    let allowed = match role {
        ActorRole::Implementer => matches!(
            kind,
            RecordKind::Attempt
                | RecordKind::Antipattern
                | RecordKind::CheckOutput
                | RecordKind::Note
                | RecordKind::Finding
        ),
        ActorRole::Reviewer => matches!(kind, RecordKind::Finding | RecordKind::CheckOutput),
        ActorRole::Coordinator => true,
    };
    if !allowed {
        return Err(AdapterError::PolicyDenied(format!(
            "{} cannot create {}",
            role.as_str(),
            kind.as_str()
        )));
    }
    Ok(())
}

pub fn authorize_transition(
    role: ActorRole,
    kind: RecordKind,
    to: RecordStatus,
) -> AdapterResult<()> {
    if kind == RecordKind::Ruling {
        return Err(AdapterError::PolicyDenied("RULING is immutable".into()));
    }
    if role == ActorRole::Reviewer {
        return Err(AdapterError::PolicyDenied(
            "reviewer cannot perform state transitions".into(),
        ));
    }
    if kind == RecordKind::Finding && to == RecordStatus::Closed && role != ActorRole::Coordinator {
        return Err(AdapterError::PolicyDenied(
            "only coordinator may close a FINDING".into(),
        ));
    }
    Ok(())
}

pub fn authorize_anchor_write(role: ActorRole) -> AdapterResult<()> {
    if role != ActorRole::Coordinator {
        return Err(AdapterError::PolicyDenied(
            "only coordinator may write an Anchor".into(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompileRequest {
    pub work_item_id: String,
    pub role: CompileRole,
    pub budget_chars: usize,
    pub anchor_required: bool,
    #[serde(default)]
    pub query: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakerState {
    pub work_item_id: String,
    pub fix_rounds: i64,
    pub open_blocker: i64,
    pub open_major: i64,
    pub fingerprint_repeats: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledContext {
    pub work_item_id: String,
    pub role: CompileRole,
    pub context: String,
    pub bundle_digest: String,
    pub entries_included: usize,
    pub entries_omitted: usize,
    pub chars_used: usize,
    pub anchor: Option<Anchor>,
    pub included_record_ids: Vec<Uuid>,
    pub omitted_record_ids: Vec<Uuid>,
}

#[derive(Debug, Clone)]
pub struct CompileEntry {
    pub record: EngineeringRecord,
    pub rendered: String,
}

/// Reviewer isolation is applied before rendering and ranking.
fn role_allows(role: CompileRole, kind: RecordKind) -> bool {
    match role {
        CompileRole::Reviewer => matches!(
            kind,
            RecordKind::Invariant | RecordKind::Finding | RecordKind::CheckOutput
        ),
        CompileRole::Implementer | CompileRole::Coordinator => true,
    }
}

fn status_rank(status: RecordStatus) -> u8 {
    match status {
        RecordStatus::Open => 0,
        RecordStatus::Closed => 1,
        RecordStatus::Superseded => 2,
    }
}

fn section_rank(kind: RecordKind) -> u8 {
    match kind {
        RecordKind::Invariant => 0,
        RecordKind::Ruling => 1,
        RecordKind::Finding => 2,
        RecordKind::Antipattern => 3,
        RecordKind::Anchor => 4,
        RecordKind::CheckOutput => 5,
        RecordKind::Note => 6,
        RecordKind::Attempt => 7,
    }
}

fn lexical_score(query: &str, content: &str) -> usize {
    let query_tokens: BTreeSet<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect();
    if query_tokens.is_empty() {
        return 0;
    }
    let content_tokens: BTreeSet<String> = content
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect();
    query_tokens.intersection(&content_tokens).count()
}

fn escape_content(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '[' | ']' => out.push_str(&format!("\\u{{{:x}}}", ch as u32)),
            _ if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') => {
                out.push_str(&format!("\\u{{{:x}}}", ch as u32));
            }
            _ => out.push(ch),
        }
    }
    out
}

fn render_entry(record: &EngineeringRecord) -> String {
    format!(
        "[kind={} status={} id={} created_at={}] {}",
        record.kind.as_str(),
        record.status.as_str(),
        record.record_id,
        record.created_at.to_rfc3339(),
        escape_content(&record.content)
    )
}

fn canonical_value(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let sorted: BTreeMap<String, Value> = object
                .iter()
                .map(|(k, v)| (k.clone(), canonical_value(v)))
                .collect();
            let mut result = Map::new();
            for (key, value) in sorted {
                result.insert(key, value);
            }
            Value::Object(result)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_value).collect()),
        _ => value.clone(),
    }
}

pub fn canonical_json(value: &Value) -> AdapterResult<Vec<u8>> {
    let canonical = canonical_value(value);
    serde_json::to_vec(&canonical).map_err(|e| AdapterError::Digest(e.to_string()))
}

pub fn bundle_digest(
    work_item_id: &str,
    role: CompileRole,
    context: &str,
    included: &[Uuid],
    omitted: &[Uuid],
    anchor: &Option<Anchor>,
) -> AdapterResult<String> {
    let bundle = serde_json::json!({
        "work_item_id": work_item_id,
        "role": role.as_str(),
        "context": context,
        "included_record_ids": included,
        "omitted_record_ids": omitted,
        "anchor": anchor
    });
    Ok(hex_digest(&canonical_json(&bundle)?))
}

/// Pure deterministic compiler. The caller MUST supply records already fetched
/// under the explicit WorkItem predicate; this function independently verifies it.
pub fn compile_records(
    request: &CompileRequest,
    records: Vec<EngineeringRecord>,
    anchor: Option<Anchor>,
) -> AdapterResult<CompiledContext> {
    validate_work_item_id(&request.work_item_id)?;
    if request.budget_chars == 0 {
        return Err(AdapterError::InvalidBudget(
            "budget_chars must be greater than zero".into(),
        ));
    }
    if request.anchor_required && anchor.is_none() {
        return Err(AdapterError::AnchorMissing);
    }
    if let Some(ref value) = anchor {
        if value.work_item_id != request.work_item_id {
            return Err(AdapterError::Storage(
                "anchor violates WorkItem scope".into(),
            ));
        }
    }

    let mut eligible = Vec::new();
    for record in records {
        if record.work_item_id != request.work_item_id {
            return Err(AdapterError::Storage(
                "record violates WorkItem scope".into(),
            ));
        }
        if !role_allows(request.role, record.kind) {
            continue;
        }
        record.validate()?;
        eligible.push(record);
    }

    eligible.sort_by(|a, b| {
        let section = section_rank(a.kind).cmp(&section_rank(b.kind));
        if section != std::cmp::Ordering::Equal {
            return section;
        }
        match a.kind {
            RecordKind::Finding => status_rank(a.status)
                .cmp(&status_rank(b.status))
                .then_with(|| {
                    a.severity
                        .map(Severity::rank)
                        .unwrap_or(3)
                        .cmp(&b.severity.map(Severity::rank).unwrap_or(3))
                })
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.record_id.cmp(&b.record_id)),
            RecordKind::Antipattern | RecordKind::CheckOutput | RecordKind::Attempt => b
                .created_at
                .cmp(&a.created_at)
                .then_with(|| a.record_id.cmp(&b.record_id)),
            RecordKind::Note => lexical_score(&request.query, &b.content)
                .cmp(&lexical_score(&request.query, &a.content))
                .then_with(|| a.record_id.cmp(&b.record_id)),
            _ => a
                .created_at
                .cmp(&b.created_at)
                .then_with(|| a.record_id.cmp(&b.record_id)),
        }
    });

    let mut sections: BTreeMap<u8, Vec<String>> = BTreeMap::new();
    let mut context = String::new();
    let mut included = Vec::new();
    let mut omitted = Vec::new();
    let mut chars_used = 0usize;

    for record in &eligible {
        let line = render_entry(record);
        let section = section_rank(record.kind);
        let section_header = format!("## {}\n", record.kind.as_str());
        let already_has_section = sections.contains_key(&section);
        let prefix_chars = if already_has_section {
            1
        } else {
            section_header.chars().count()
        };
        let separator_chars = if context.is_empty() { 0 } else { 1 };
        let required = line
            .chars()
            .count()
            .saturating_add(prefix_chars)
            .saturating_add(separator_chars);

        if required > request.budget_chars.saturating_sub(chars_used) {
            omitted.push(record.record_id);
            continue;
        }

        if !already_has_section {
            if !context.is_empty() {
                context.push('\n');
                chars_used += 1;
            }
            context.push_str(&section_header);
            chars_used += section_header.chars().count();
            sections.insert(section, Vec::new());
        } else {
            context.push('\n');
            chars_used += 1;
        }

        context.push_str(&line);
        chars_used += line.chars().count();
        included.push(record.record_id);
    }

    let digest = bundle_digest(
        &request.work_item_id,
        request.role,
        &context,
        &included,
        &omitted,
        &anchor,
    )?;

    Ok(CompiledContext {
        work_item_id: request.work_item_id.clone(),
        role: request.role,
        context,
        bundle_digest: digest,
        entries_included: included.len(),
        entries_omitted: omitted.len(),
        chars_used,
        anchor,
        included_record_ids: included,
        omitted_record_ids: omitted,
    })
}
