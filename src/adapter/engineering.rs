use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use uuid::Uuid;

use super::{AdapterError, AdapterResult};

#[derive(Debug, Clone, PartialEq)]
pub struct TypedRecordInput {
    pub work_item_id: String,
    pub idempotency_key: String,
    pub content: RecordContent,
    pub created_at: DateTime<Utc>,
    pub created_by_role: Role,
    pub visibility: Visibility,
    pub exact_anchor: ExactAnchor,
    pub evidence_refs: Vec<String>,
}

pub const TYPED_SCHEMA_VERSION: &str = "0.2";
pub const FINGERPRINT_VERSION: &str = "v1";

/// Deterministic OpenFinding business key. The tuple order is part of v1.
pub fn open_finding_idempotency_key(
    work_item_id: &str,
    repository: &str,
    first_seen_sha: &str,
    fingerprint: &str,
) -> AdapterResult<String> {
    let canonical = serde_json::to_vec(&(work_item_id, repository, first_seen_sha, fingerprint))?;
    Ok(format!("of:v1:{}", sha256_hex(&canonical)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordType {
    Invariant,
    Ruling,
    OpenFinding,
    Attempt,
    AntiPattern,
}

impl RecordType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invariant => "invariant",
            Self::Ruling => "ruling",
            Self::OpenFinding => "open_finding",
            Self::Attempt => "attempt",
            Self::AntiPattern => "anti_pattern",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Implementer,
    IndependentReviewer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Public,
    ImplementerPrivate,
    ReviewerPrivate,
    OwnerOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiState {
    Success,
    Failure,
    Pending,
    Cancelled,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExactAnchor {
    pub repo: String,
    pub pr: Option<u64>,
    pub base_sha: String,
    pub head_sha: String,
    pub ci_state: CiState,
}

impl ExactAnchor {
    pub fn validate(&self) -> AdapterResult<()> {
        let repo_parts: Vec<_> = self.repo.split('/').collect();
        if repo_parts.len() != 2
            || repo_parts.iter().any(|part| {
                part.is_empty()
                    || part.trim() != *part
                    || part.chars().any(|c| matches!(c, ' ' | '\\' | ':'))
            })
        {
            return Err(AdapterError::Validation(
                "anchor repo must be canonical owner/name".into(),
            ));
        }
        for (field, sha) in [
            ("base_sha", self.base_sha.as_str()),
            ("head_sha", self.head_sha.as_str()),
        ] {
            let valid_length = sha.len() == 40 || sha.len() == 64;
            if !valid_length || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(AdapterError::Validation(format!(
                    "anchor {field} must be a full 40- or 64-character commit SHA"
                )));
            }
        }
        Ok(())
    }

    pub fn matches(&self, other: &Self) -> bool {
        self == other
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvariantSeverity {
    Blocking,
    Critical,
    Advisory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvariantStatus {
    Active,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Invariant {
    pub invariant_id: String,
    pub statement: String,
    pub scope: Value,
    pub severity: InvariantSeverity,
    pub status: InvariantStatus,
}

impl Invariant {
    pub fn is_non_discardable(&self) -> bool {
        self.status == InvariantStatus::Active
            && matches!(
                self.severity,
                InvariantSeverity::Blocking | InvariantSeverity::Critical
            )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ruling {
    pub ruling_id: String,
    pub decision: String,
    pub rationale: String,
    pub decision_scope: Value,
    pub ruling_role: Role,
    pub ruled_at: DateTime<Utc>,
    pub evidence_refs: Vec<String>,
    pub exact_anchor: ExactAnchor,
    pub supersedes: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    Open,
    Closed,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FindingClosure {
    pub closed_at: DateTime<Utc>,
    pub closed_by_role: Role,
    pub close_verification_sha: String,
    pub close_evidence_refs: Vec<String>,
    pub result: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenFinding {
    pub finding_id: String,
    pub repository: String,
    pub fingerprint: String,
    pub summary: String,
    pub first_seen_sha: String,
    pub first_seen_at: DateTime<Utc>,
    pub discovered_by_role: Role,
    pub evidence_refs: Vec<String>,
    pub status: FindingStatus,
    pub closure: Option<FindingClosure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptResult {
    Succeeded,
    Failed,
    Blocked,
    TimedOut,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub attempt_id: String,
    pub action: String,
    pub command: String,
    pub result: AttemptResult,
    pub error_fingerprint: Option<String>,
    pub started_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
    pub actor_role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AntiPatternStatus {
    Active,
    Invalidated,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AntiPattern {
    pub anti_pattern_id: String,
    pub title: String,
    pub description: String,
    pub error_fingerprint: String,
    pub supporting_attempt_ids: Vec<String>,
    pub applicability: Value,
    pub created_by_role: Role,
    pub status: AntiPatternStatus,
    pub invalidation_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "record", rename_all = "snake_case")]
pub enum RecordContent {
    Invariant(Invariant),
    Ruling(Ruling),
    OpenFinding(OpenFinding),
    Attempt(AttemptRecord),
    AntiPattern(AntiPattern),
}

impl RecordContent {
    pub fn record_type(&self) -> RecordType {
        match self {
            Self::Invariant(_) => RecordType::Invariant,
            Self::Ruling(_) => RecordType::Ruling,
            Self::OpenFinding(_) => RecordType::OpenFinding,
            Self::Attempt(_) => RecordType::Attempt,
            Self::AntiPattern(_) => RecordType::AntiPattern,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordState {
    Active,
    Superseded,
    Closed,
    Invalidated,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedRecord {
    pub record_id: String,
    pub work_item_id: String,
    pub record_type: RecordType,
    pub schema_version: String,
    pub idempotency_key: String,
    pub content: RecordContent,
    pub created_at: DateTime<Utc>,
    pub created_by_role: Role,
    pub visibility: Visibility,
    pub exact_anchor: ExactAnchor,
    pub evidence_refs: Vec<String>,
    pub state: RecordState,
}

impl TypedRecord {
    pub fn new(input: TypedRecordInput) -> Self {
        let record_type = input.content.record_type();
        Self {
            record_id: Uuid::new_v4().to_string(),
            work_item_id: input.work_item_id,
            record_type,
            schema_version: TYPED_SCHEMA_VERSION.into(),
            idempotency_key: input.idempotency_key,
            content: input.content,
            created_at: input.created_at,
            created_by_role: input.created_by_role,
            visibility: input.visibility,
            exact_anchor: input.exact_anchor,
            evidence_refs: input.evidence_refs,
            state: RecordState::Active,
        }
    }

    pub fn validate(&self) -> AdapterResult<()> {
        if self.work_item_id.trim().is_empty() || self.work_item_id.len() > 128 {
            return Err(AdapterError::Validation("invalid work_item_id".into()));
        }
        if self.idempotency_key.trim().is_empty() || self.idempotency_key.len() > 256 {
            return Err(AdapterError::Validation("invalid idempotency_key".into()));
        }
        if self.record_id.trim().is_empty() {
            return Err(AdapterError::Validation(
                "record_id must not be empty".into(),
            ));
        }
        if self.schema_version != TYPED_SCHEMA_VERSION {
            return Err(AdapterError::Validation(
                "unsupported typed schema_version".into(),
            ));
        }
        if self.record_type != self.content.record_type() {
            return Err(AdapterError::Validation(
                "record_type/content mismatch".into(),
            ));
        }
        self.exact_anchor.validate()?;
        if self.evidence_refs.iter().any(|r| r.trim().is_empty()) {
            return Err(AdapterError::Validation("empty evidence reference".into()));
        }

        match &self.content {
            RecordContent::Invariant(v) => {
                if v.invariant_id.trim().is_empty() || v.statement.trim().is_empty() {
                    return Err(AdapterError::Validation(
                        "invariant requires id and statement".into(),
                    ));
                }
            }
            RecordContent::Ruling(v) => {
                if v.ruling_id.trim().is_empty()
                    || v.decision.trim().is_empty()
                    || v.rationale.trim().is_empty()
                    || v.evidence_refs.is_empty()
                    || v.exact_anchor.validate().is_err()
                {
                    return Err(AdapterError::Validation(
                        "ruling requires id, decision, rationale, scope, anchor and evidence"
                            .into(),
                    ));
                }
            }
            RecordContent::OpenFinding(v) => {
                validate_sha(&v.first_seen_sha, "first_seen_sha")?;
                validate_repo(&v.repository)?;
                if v.finding_id.trim().is_empty()
                    || v.summary.trim().is_empty()
                    || v.fingerprint.trim().is_empty()
                    || v.evidence_refs.is_empty()
                {
                    return Err(AdapterError::Validation(
                        "finding requires id, summary, fingerprint and evidence".into(),
                    ));
                }
                let expected_key = open_finding_idempotency_key(
                    &self.work_item_id,
                    &v.repository,
                    &v.first_seen_sha,
                    &v.fingerprint,
                )?;
                if self.idempotency_key != expected_key {
                    return Err(AdapterError::Validation(
                        "OpenFinding idempotency_key does not match canonical business key".into(),
                    ));
                }
                if v.status == FindingStatus::Closed && v.closure.is_none() {
                    return Err(AdapterError::Validation(
                        "closed finding requires closure".into(),
                    ));
                }
                if let Some(c) = &v.closure {
                    validate_sha(&c.close_verification_sha, "close_verification_sha")?;
                    if c.close_evidence_refs.is_empty() || c.result.trim().is_empty() {
                        return Err(AdapterError::Validation(
                            "finding closure requires evidence and result".into(),
                        ));
                    }
                }
            }
            RecordContent::Attempt(v) => {
                if v.attempt_id.trim().is_empty()
                    || v.action.trim().is_empty()
                    || v.command.trim().is_empty()
                    || v.completed_at < v.started_at
                {
                    return Err(AdapterError::Validation("invalid attempt record".into()));
                }
                if v.result == AttemptResult::Succeeded && v.error_fingerprint.is_some() {
                    return Err(AdapterError::Validation(
                        "successful attempt must not have an error fingerprint".into(),
                    ));
                }
            }
            RecordContent::AntiPattern(v) => {
                if v.anti_pattern_id.trim().is_empty()
                    || v.title.trim().is_empty()
                    || v.description.trim().is_empty()
                    || v.error_fingerprint.trim().is_empty()
                    || v.supporting_attempt_ids.is_empty()
                {
                    return Err(AdapterError::Validation(
                        "anti-pattern requires identity, description, fingerprint and supporting attempts".into(),
                    ));
                }
                if v.status == AntiPatternStatus::Invalidated
                    && v.invalidation_reason
                        .as_deref()
                        .unwrap_or("")
                        .trim()
                        .is_empty()
                {
                    return Err(AdapterError::Validation(
                        "invalidated anti-pattern requires invalidation_reason".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Canonical business payload. The record_id is excluded so a retry with
    /// the same business key compares the caller's semantic content, not a new UUID.
    pub fn canonical_payload(&self) -> AdapterResult<String> {
        let mut value = serde_json::to_value(self)?;
        if let Value::Object(ref mut map) = value {
            map.remove("record_id");
        }
        canonical_json(&value)
    }

    pub fn canonical_digest(&self) -> AdapterResult<String> {
        Ok(sha256_hex(self.canonical_payload()?.as_bytes()))
    }

    pub fn is_non_discardable(&self) -> bool {
        match &self.content {
            RecordContent::Invariant(v) => v.is_non_discardable(),
            RecordContent::OpenFinding(v) => v.status == FindingStatus::Open,
            _ => false,
        }
    }

    pub fn close_finding(
        &mut self,
        actor: TrustedActor,
        closure: FindingClosure,
    ) -> AdapterResult<()> {
        let RecordContent::OpenFinding(finding) = &mut self.content else {
            return Err(AdapterError::Validation(
                "record is not an OpenFinding".into(),
            ));
        };
        if finding.status != FindingStatus::Open || finding.closure.is_some() {
            return Err(AdapterError::Validation(
                "finding transition is not monotonic".into(),
            ));
        }
        if actor.role != Role::IndependentReviewer || actor.role == finding.discovered_by_role {
            return Err(AdapterError::Validation("FINDING_CLOSE_DENIED".into()));
        }
        validate_sha(&closure.close_verification_sha, "close_verification_sha")?;
        if closure.close_evidence_refs.is_empty() || closure.result.trim().is_empty() {
            return Err(AdapterError::Validation("FINDING_CLOSE_INVALID".into()));
        }
        finding.status = FindingStatus::Closed;
        finding.closure = Some(closure);
        self.state = RecordState::Closed;
        Ok(())
    }
}

/// This capability is created only by trusted in-process code. It is not
/// deserializable and must never be constructed from a protocol role field.
#[derive(Debug, Clone, Copy)]
pub struct TrustedActor {
    role: Role,
}

impl TrustedActor {
    // Only the trusted protocol adapter in this crate may mint this capability.
    #[allow(dead_code)]
    pub(crate) fn independent_reviewer() -> Self {
        Self {
            role: Role::IndependentReviewer,
        }
    }

    pub fn role(&self) -> Role {
        self.role
    }

    #[cfg(feature = "test-support")]
    pub fn test_only_for_role(role: Role) -> Self {
        Self { role }
    }
}

fn validate_sha(value: &str, field: &str) -> AdapterResult<()> {
    if !((value.len() == 40 || value.len() == 64) && value.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err(AdapterError::Validation(format!(
            "{field} must be a full commit SHA"
        )));
    }
    Ok(())
}

fn validate_repo(value: &str) -> AdapterResult<()> {
    let parts: Vec<_> = value.split('/').collect();
    if parts.len() != 2 || parts.iter().any(|p| p.is_empty() || p.trim() != *p) {
        return Err(AdapterError::Validation(
            "repository must be owner/name".into(),
        ));
    }
    Ok(())
}

fn canonical_json(value: &Value) -> AdapterResult<String> {
    fn normalize(v: &Value) -> Value {
        match v {
            Value::Object(map) => {
                let sorted: BTreeMap<String, Value> =
                    map.iter().map(|(k, v)| (k.clone(), normalize(v))).collect();
                serde_json::to_value(sorted).expect("BTreeMap serialization is infallible")
            }
            Value::Array(values) => Value::Array(values.iter().map(normalize).collect()),
            _ => v.clone(),
        }
    }
    serde_json::to_string(&normalize(value)).map_err(AdapterError::from)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Conservative v1 normalization. It intentionally recognizes only common,
/// explicit volatile forms; it does not delete arbitrary UUIDs or numbers.
pub fn normalize_error_v1(input: &str) -> String {
    let mut text = input.replace("\r\n", "\n").replace('\r', "\n");
    text = strip_ansi(&text);
    let mut lines = Vec::new();
    let mut previous_blank = false;
    for raw in text.lines() {
        let mut line = raw.trim().to_string();

        // Timestamps in common log-prefix positions.
        if let Some(pos) = line.find("20") {
            if pos <= 32 && line[pos..].len() >= 19 {
                let candidate = &line[pos..];
                if candidate.as_bytes().get(4) == Some(&b'-')
                    && candidate.as_bytes().get(7) == Some(&b'-')
                {
                    let end = candidate
                        .find(char::is_whitespace)
                        .unwrap_or(candidate.len());
                    line.replace_range(pos..pos + end, "<TIMESTAMP>");
                }
            }
        }

        // Known volatile runner/process identifiers.
        for (prefix, replacement) in [
            ("runner-", "runner-<ID>"),
            ("Runner.Worker_", "Runner.Worker_<ID>"),
            ("pid=", "pid=<ID>"),
            ("process_id=", "process_id=<ID>"),
            ("request_id=", "request_id=<ID>"),
        ] {
            if let Some(pos) = line.find(prefix) {
                let start = pos + prefix.len();
                let end = line[start..]
                    .find(|c: char| c.is_whitespace() || c == ',' || c == ';')
                    .map(|n| start + n)
                    .unwrap_or(line.len());
                if end > start {
                    line.replace_range(pos..end, replacement);
                }
            }
        }

        // Workspace roots and common temporary roots.
        line = line.replace("/workspace/", "$WORKSPACE/");
        line = line.replace("/__w/", "$WORKSPACE/");
        line = line.replace("\\workspace\\", "$WORKSPACE\\");

        // Normalize terminal source locations such as file.rs:123:45.
        if let Some(colon) = line.rfind(':') {
            let suffix = &line[colon + 1..];
            if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
                let before = &line[..colon];
                if let Some(second) = before.rfind(':') {
                    let row = &before[second + 1..];
                    if !row.is_empty() && row.bytes().all(|b| b.is_ascii_digit()) {
                        line.truncate(second);
                        line.push_str(":<LINE>");
                    } else {
                        line.truncate(colon);
                        line.push_str(":<LINE>");
                    }
                } else {
                    line.truncate(colon);
                    line.push_str(":<LINE>");
                }
            }
        }

        let blank = line.is_empty();
        if !(blank && previous_blank) {
            lines.push(line);
        }
        previous_blank = blank;
    }
    lines.join("\n")
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

pub fn error_fingerprint_v1(input: &str) -> String {
    let normalized = normalize_error_v1(input);
    format!(
        "{FINGERPRINT_VERSION}:{}",
        sha256_hex(format!("{FINGERPRINT_VERSION}\n{normalized}").as_bytes())
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureGroup {
    pub work_item_id: String,
    pub repository: String,
    pub action_class: String,
    pub error_fingerprint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptOutcome {
    Failed,
    TimedOut,
    Succeeded,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailureStreak {
    pub count: u32,
    pub review_required: bool,
    pub breaker_recommended: bool,
    pub stop_auto_retries: bool,
}

pub fn next_failure_streak(
    previous_group: Option<&FailureGroup>,
    previous_count: u32,
    group: &FailureGroup,
    outcome: AttemptOutcome,
) -> FailureStreak {
    let same = previous_group == Some(group);
    let count = match outcome {
        AttemptOutcome::Succeeded => 0,
        AttemptOutcome::Failed | AttemptOutcome::TimedOut if same => {
            previous_count.saturating_add(1)
        }
        AttemptOutcome::Failed | AttemptOutcome::TimedOut => 1,
        AttemptOutcome::Other => 0,
    };
    FailureStreak {
        count,
        review_required: count >= 2,
        breaker_recommended: count >= 3,
        stop_auto_retries: count >= 5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vector_abc() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
