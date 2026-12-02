//! v0.2 typed engineering memory.
//!
//! The restricted canonicalizer in this module is deliberately independent
//! from serde_json's object serializer. serde_jcs is used only for the full
//! request_digest input.

// The v0.1 typed model is still consumed by `storage::structured` and
// `context::compile`; it stays in `typed_memory_v01` until those callers are
// migrated to this contract-compliant model. Re-exported so existing
// `storage::typed_memory::<Name>` paths keep resolving.
pub use super::typed_memory_v01::{
    AuthorRole, EngineeringMemory, EngineeringMemoryError, EngineeringMemoryFilter,
    EngineeringMemoryReceipt, MemoryType, MemoryTypeData, PullRequest, SourceType,
    StoredEngineeringMemory,
};

use std::collections::{BTreeMap, BTreeSet, HashSet};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, Transaction};
use thiserror::Error;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::{
    capability::VerifiedCapability,
    provenance::{
        AuthorshipEvent, ConfidentialityLabel, ConfidentialityLevel, ContentDigest,
        EvidenceTrustClass, ProvenanceGraph, ProvenanceNode, TransformationRegistry,
    },
    storage::SqliteStorage,
};

pub const MAX_TYPED_JSON_BYTES: usize = 256 * 1024;
pub const MAX_TYPED_STRING_BYTES: usize = 64 * 1024;
pub const MAX_TYPED_ARRAY_ITEMS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    pub fn as_str(self) -> &'static str {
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

    fn parse(value: &str) -> Result<Self, TypedMemoryError> {
        match value {
            "invariant" => Ok(Self::Invariant),
            "ruling" => Ok(Self::Ruling),
            "open_finding" => Ok(Self::OpenFinding),
            "attempt_record" => Ok(Self::AttemptRecord),
            "anti_pattern" => Ok(Self::AntiPattern),
            "exact_anchor" => Ok(Self::ExactAnchor),
            "frozen_spec" => Ok(Self::FrozenSpec),
            "deterministic_check_output" => Ok(Self::DeterministicCheckOutput),
            _ => Err(TypedMemoryError::UnknownMemoryKind(value.to_owned())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedScope {
    pub work_item_id: String,
    pub repository: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoreMemory {
    pub kind: String,
    pub schema_version: i64,
    pub content_hash: String,
    pub created_by: Value,
    pub provenance: Value,
    pub verification_status: String,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedStoreRequest {
    pub request_id: String,
    pub scope: TypedScope,
    pub memory: StoreMemory,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedMemoryEnvelope {
    pub memory_id: String,
    pub work_item_id: String,
    pub repository: String,
    pub kind: String,
    pub schema_version: i64,
    pub content_hash: String,
    pub created_at: String,
    pub created_by: Value,
    pub provenance: Value,
    pub verification_status: String,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreReceipt {
    pub request_id: String,
    pub request_digest: String,
    pub scope_key: String,
    pub memory_id: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredTypedMemory {
    pub memory: TypedMemoryEnvelope,
    pub receipt: StoreReceipt,
    pub duplicate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TypedMemoryFilter {
    pub kind: Option<String>,
    pub verification_status: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Error)]
pub enum TypedMemoryError {
    #[error("INVALID_TYPED_MEMORY: {0}")]
    InvalidTypedMemory(String),
    #[error("UNKNOWN_MEMORY_KIND: {0}")]
    UnknownMemoryKind(String),
    #[error("INVALID_WORK_ITEM_ID: {0}")]
    InvalidWorkItemId(String),
    #[error("IDENTITY_CONFLICT: {0}")]
    IdentityConflict(String),
    #[error("IDEMPOTENCY_CONFLICT: {0}")]
    IdempotencyConflict(String),
    #[error("NOT_FOUND: {0}")]
    NotFound(String),
    #[error("STORAGE_ERROR: {0}")]
    Storage(String),
    #[error("SERIALIZATION_ERROR: {0}")]
    Serialization(String),
}

fn invalid(message: impl Into<String>) -> TypedMemoryError {
    TypedMemoryError::InvalidTypedMemory(message.into())
}

fn storage(error: impl std::fmt::Display) -> TypedMemoryError {
    TypedMemoryError::Storage(error.to_string())
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn is_hex_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn nonempty(value: &str, field: &str) -> Result<(), TypedMemoryError> {
    if value.trim().is_empty() || value.len() > MAX_TYPED_STRING_BYTES {
        return Err(invalid(format!(
            "{field} must be non-empty and at most {MAX_TYPED_STRING_BYTES} UTF-8 bytes"
        )));
    }
    Ok(())
}

fn timestamp(value: &str, field: &str) -> Result<(), TypedMemoryError> {
    let parsed = chrono::DateTime::parse_from_rfc3339(value)
        .map_err(|_| invalid(format!("{field} must be RFC3339")))?;
    if parsed.offset().local_minus_utc() != 0 {
        return Err(invalid(format!("{field} must be UTC")));
    }
    Ok(())
}

fn git_sha(value: &str, field: &str) -> Result<(), TypedMemoryError> {
    if value.len() != 40 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(format!(
            "{field} must be a full 40-character Git SHA"
        )));
    }
    Ok(())
}

fn exact_keys(
    object: &Map<String, Value>,
    required: &[&str],
    optional: &[&str],
    field: &str,
) -> Result<(), TypedMemoryError> {
    for key in required {
        if !object.contains_key(*key) {
            return Err(invalid(format!("{field}.{key} is required")));
        }
    }
    for key in object.keys() {
        if !required.contains(&key.as_str()) && !optional.contains(&key.as_str()) {
            return Err(invalid(format!("{field} contains unknown member {key:?}")));
        }
    }
    Ok(())
}

fn object<'a>(value: &'a Value, field: &str) -> Result<&'a Map<String, Value>, TypedMemoryError> {
    value
        .as_object()
        .ok_or_else(|| invalid(format!("{field} must be an object")))
}

fn string<'a>(value: &'a Value, field: &str) -> Result<&'a str, TypedMemoryError> {
    let result = value
        .as_str()
        .ok_or_else(|| invalid(format!("{field} must be a string")))?;
    nonempty(result, field)?;
    Ok(result)
}

fn nullable_string(value: &Value, field: &str) -> Result<(), TypedMemoryError> {
    if !value.is_null() {
        string(value, field)?;
    }
    Ok(())
}

fn enum_string(value: &Value, field: &str, allowed: &[&str]) -> Result<(), TypedMemoryError> {
    let value = string(value, field)?;
    if !allowed.contains(&value) {
        return Err(invalid(format!("{field} has unsupported value {value:?}")));
    }
    Ok(())
}

fn string_array(value: &Value, field: &str, digest_items: bool) -> Result<(), TypedMemoryError> {
    let values = value
        .as_array()
        .ok_or_else(|| invalid(format!("{field} must be an array")))?;
    if values.len() > MAX_TYPED_ARRAY_ITEMS {
        return Err(invalid(format!("{field} exceeds the array limit")));
    }
    let mut seen = HashSet::new();
    for item in values {
        let item = string(item, field)?;
        if !seen.insert(item) {
            return Err(invalid(format!("{field} contains duplicate values")));
        }
        if digest_items && !is_hex_digest(item) {
            return Err(invalid(format!("{field} contains a non-SHA-256 value")));
        }
    }
    Ok(())
}

fn validate_scope(scope: &TypedScope) -> Result<(), TypedMemoryError> {
    // ^wi_[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$
    // `wi_` is 3 bytes, so the UUID body starts at index 3 and is 36 bytes long.
    let id = &scope.work_item_id;
    let valid = id.len() == 39
        && id.starts_with("wi_")
        && id
            .get(3..)
            .map(|uuid| {
                let b = uuid.as_bytes();
                b.len() == 36
                    && b[8] == b'-'
                    && b[13] == b'-'
                    && b[14] == b'4'
                    && b[18] == b'-'
                    && matches!(b[19], b'8' | b'9' | b'a' | b'b')
                    && b[23] == b'-'
                    && b[0..8].iter().all(u8::is_ascii_hexdigit)
                    && b[9..13].iter().all(u8::is_ascii_hexdigit)
                    && b[15..18].iter().all(u8::is_ascii_hexdigit)
                    && b[20..23].iter().all(u8::is_ascii_hexdigit)
                    && b[24..36].iter().all(u8::is_ascii_hexdigit)
            })
            .unwrap_or(false);
    if !valid {
        return Err(TypedMemoryError::InvalidWorkItemId(
            "work_item_id must match the required wi_ UUIDv4 format".into(),
        ));
    }

    let repo = scope.repository.as_str();
    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or_default();
    let valid_component = |s: &str, allow_dot: bool| {
        !s.is_empty()
            && s.is_ascii()
            && s.bytes().all(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || b == b'-'
                    || b == b'_'
                    || (allow_dot && b == b'.')
            })
            && (s.as_bytes()[0].is_ascii_lowercase() || s.as_bytes()[0].is_ascii_digit())
    };
    if parts.next().is_some() || !valid_component(owner, false) || !valid_component(name, true) {
        return Err(invalid("repository is not canonical owner/repository"));
    }
    Ok(())
}

fn validate_envelope_metadata(memory: &StoreMemory) -> Result<(), TypedMemoryError> {
    if memory.schema_version != 1 {
        return Err(invalid("schema_version must be integer 1"));
    }
    if !matches!(
        memory.verification_status.as_str(),
        "unverified" | "verified" | "rejected"
    ) {
        return Err(invalid("invalid verification_status"));
    }

    let actor = object(&memory.created_by, "created_by")?;
    exact_keys(
        actor,
        &["actor_id", "role", "session_id"],
        &[],
        "created_by",
    )?;
    string(&actor["actor_id"], "created_by.actor_id")?;
    string(&actor["session_id"], "created_by.session_id")?;
    enum_string(
        &actor["role"],
        "created_by.role",
        &["coordinator", "implementer", "reviewer", "system"],
    )?;

    let provenance = object(&memory.provenance, "provenance")?;
    exact_keys(
        provenance,
        &["source_type", "source_id", "captured_at"],
        &[
            "provenance_node",
            "provenance_node_digest",
            "provenance_nodes",
        ],
        "provenance",
    )?;
    if provenance.contains_key("provenance_node")
        != provenance.contains_key("provenance_node_digest")
    {
        return Err(invalid(
            "provenance_node and provenance_node_digest must be supplied together",
        ));
    }
    if let Some(nodes) = provenance.get("provenance_nodes") {
        let nodes = nodes
            .as_array()
            .ok_or_else(|| invalid("provenance_nodes must be an array"))?;
        if nodes.len() > 256 {
            return Err(invalid("provenance_nodes exceeds the 256-node limit"));
        }
        for entry in nodes {
            let entry = object(entry, "provenance_nodes[]")?;
            exact_keys(
                entry,
                &["provenance_node", "content"],
                &[],
                "provenance_nodes[]",
            )?;
            let node: ProvenanceNode = serde_json::from_value(entry["provenance_node"].clone())
                .map_err(|error| invalid(format!("invalid provenance_nodes[] node: {error}")))?;
            let content = encode(&entry["content"])?;
            node.verify_content(content.as_bytes())
                .map_err(|error| invalid(format!("invalid provenance_nodes[] content: {error}")))?;
            node.canonical_digest()
                .map_err(|error| invalid(format!("invalid provenance_nodes[] digest: {error}")))?;
        }
    }
    if let Some(node) = provenance.get("provenance_node") {
        let node: ProvenanceNode = serde_json::from_value(node.clone())
            .map_err(|error| invalid(format!("invalid provenance_node: {error}")))?;
        let digest = node
            .canonical_digest()
            .map_err(|error| invalid(format!("invalid provenance_node: {error}")))?;
        if provenance
            .get("provenance_node_digest")
            .and_then(Value::as_str)
            != Some(digest.as_str())
        {
            return Err(invalid(
                "provenance_node_digest does not match canonical node",
            ));
        }
    }
    string(&provenance["source_type"], "provenance.source_type")?;
    string(&provenance["source_id"], "provenance.source_id")?;
    timestamp(
        string(&provenance["captured_at"], "provenance.captured_at")?,
        "provenance.captured_at",
    )?;
    Ok(())
}

fn validate_payload(kind: TypedMemoryKind, payload: &Value) -> Result<(), TypedMemoryError> {
    let p = object(payload, "payload")?;

    let (required, optional): (&[&str], &[&str]) = match kind {
        TypedMemoryKind::Invariant => (
            &[
                "invariant_id",
                "statement",
                "severity",
                "authority",
                "status",
                "supersedes",
            ],
            &[],
        ),
        TypedMemoryKind::Ruling => (
            &[
                "ruling_id",
                "subject",
                "decision",
                "rationale",
                "authority",
                "status",
                "supersedes",
            ],
            &[],
        ),
        TypedMemoryKind::OpenFinding => (
            &[
                "finding_id",
                "severity",
                "description",
                "status",
                "first_discovered_head_sha",
                "first_discovered_at",
                "closed_at",
                "closed_validation_head_sha",
                "closure_anchor_id",
                "related_attempt_ids",
                "related_anchor_ids",
            ],
            &[],
        ),
        TypedMemoryKind::AttemptRecord => (
            &[
                "attempt_id",
                "round",
                "actor_role",
                "base_sha",
                "head_sha",
                "outcome",
                "started_at",
                "finished_at",
                "error_fingerprints",
                "affected_finding_ids",
                "execution_anchor_ids",
                "summary",
            ],
            &[],
        ),
        TypedMemoryKind::AntiPattern => (
            &[
                "anti_pattern_id",
                "pattern_key",
                "description",
                "error_fingerprints",
                "origin_attempt_ids",
                "status",
                "recommended_avoidance",
            ],
            &[],
        ),
        TypedMemoryKind::ExactAnchor => (
            &[
                "anchor_id",
                "repo",
                "pr",
                "base_sha",
                "head_sha",
                "ci_state",
                "tool_name",
                "tool_output_digest",
                "error_fingerprint",
                "issued_at",
                "issuer",
            ],
            &[],
        ),
        TypedMemoryKind::FrozenSpec => (
            &[
                "spec_id",
                "version",
                "content",
                "content_hash",
                "frozen_at",
                "authority",
            ],
            &[],
        ),
        TypedMemoryKind::DeterministicCheckOutput => (
            &[
                "check_id",
                "anchor_id",
                "check_name",
                "status",
                "output_digest",
                "summary",
                "executed_at",
            ],
            &[],
        ),
    };
    exact_keys(p, required, optional, "payload")?;

    for (key, value) in p {
        if value.is_string() {
            string(value, &format!("payload.{key}"))?;
        }
    }

    match kind {
        TypedMemoryKind::Invariant => {
            for k in ["invariant_id", "statement"] {
                string(&p[k], k)?;
            }
            enum_string(&p["severity"], "severity", &["mandatory", "advisory"])?;
            enum_string(
                &p["authority"],
                "authority",
                &["owner", "architecture_owner"],
            )?;
            enum_string(&p["status"], "status", &["active", "superseded", "revoked"])?;
            nullable_string(&p["supersedes"], "supersedes")?;
        }
        TypedMemoryKind::Ruling => {
            for k in ["ruling_id", "subject", "decision", "rationale"] {
                string(&p[k], k)?;
            }
            enum_string(
                &p["authority"],
                "authority",
                &["owner", "architecture_owner"],
            )?;
            enum_string(&p["status"], "status", &["active", "superseded", "revoked"])?;
            nullable_string(&p["supersedes"], "supersedes")?;
        }
        TypedMemoryKind::OpenFinding => {
            string(&p["finding_id"], "finding_id")?;
            string(&p["description"], "description")?;
            enum_string(&p["severity"], "severity", &["BLOCKER", "MAJOR", "MINOR"])?;
            enum_string(&p["status"], "status", &["open", "closed", "reopened"])?;
            git_sha(
                string(&p["first_discovered_head_sha"], "first_discovered_head_sha")?,
                "first_discovered_head_sha",
            )?;
            timestamp(
                string(&p["first_discovered_at"], "first_discovered_at")?,
                "first_discovered_at",
            )?;
            nullable_string(&p["closed_at"], "closed_at")?;
            nullable_string(
                &p["closed_validation_head_sha"],
                "closed_validation_head_sha",
            )?;
            nullable_string(&p["closure_anchor_id"], "closure_anchor_id")?;
            string_array(&p["related_attempt_ids"], "related_attempt_ids", false)?;
            string_array(&p["related_anchor_ids"], "related_anchor_ids", false)?;
            if p["status"] == "closed"
                && (p["closed_at"].is_null()
                    || p["closed_validation_head_sha"].is_null()
                    || p["closure_anchor_id"].is_null())
            {
                return Err(invalid(
                    "closed finding requires closure timestamp, SHA and anchor",
                ));
            }
            if let Some(sha) = p["closed_validation_head_sha"].as_str() {
                git_sha(sha, "closed_validation_head_sha")?;
            }
            if let Some(at) = p["closed_at"].as_str() {
                timestamp(at, "closed_at")?;
            }
        }
        TypedMemoryKind::AttemptRecord => {
            string(&p["attempt_id"], "attempt_id")?;
            if p["round"].as_i64().filter(|n| *n > 0).is_none() {
                return Err(invalid("round must be a positive integer"));
            }
            enum_string(
                &p["actor_role"],
                "actor_role",
                &["coordinator", "implementer", "reviewer"],
            )?;
            for k in ["base_sha", "head_sha"] {
                if !p[k].is_null() {
                    git_sha(string(&p[k], k)?, k)?;
                }
            }
            enum_string(
                &p["outcome"],
                "outcome",
                &["succeeded", "failed", "abandoned", "incomplete"],
            )?;
            timestamp(string(&p["started_at"], "started_at")?, "started_at")?;
            if !p["finished_at"].is_null() {
                timestamp(string(&p["finished_at"], "finished_at")?, "finished_at")?;
            }
            string_array(&p["error_fingerprints"], "error_fingerprints", true)?;
            string_array(&p["affected_finding_ids"], "affected_finding_ids", false)?;
            string_array(&p["execution_anchor_ids"], "execution_anchor_ids", false)?;
            string(&p["summary"], "summary")?;
        }
        TypedMemoryKind::AntiPattern => {
            for k in [
                "anti_pattern_id",
                "pattern_key",
                "description",
                "recommended_avoidance",
            ] {
                string(&p[k], k)?;
            }
            string_array(&p["error_fingerprints"], "error_fingerprints", true)?;
            string_array(&p["origin_attempt_ids"], "origin_attempt_ids", false)?;
            enum_string(&p["status"], "status", &["active", "retired"])?;
            if p["origin_attempt_ids"].as_array().is_none_or(Vec::is_empty) {
                return Err(invalid("AntiPattern requires at least one origin attempt"));
            }
        }
        TypedMemoryKind::ExactAnchor => {
            string(&p["anchor_id"], "anchor_id")?;
            string(&p["repo"], "repo")?;
            if !p["pr"].is_null() && p["pr"].as_i64().filter(|n| *n > 0).is_none() {
                return Err(invalid("pr must be a positive integer or null"));
            }
            for k in ["base_sha", "head_sha"] {
                git_sha(string(&p[k], k)?, k)?;
            }
            enum_string(
                &p["ci_state"],
                "ci_state",
                &["passed", "failed", "pending", "cancelled", "unknown"],
            )?;
            string(&p["tool_name"], "tool_name")?;
            if !is_hex_digest(string(&p["tool_output_digest"], "tool_output_digest")?) {
                return Err(invalid("tool_output_digest must be lowercase SHA-256"));
            }
            nullable_string(&p["error_fingerprint"], "error_fingerprint")?;
            if let Some(v) = p["error_fingerprint"].as_str() {
                if !is_hex_digest(v) {
                    return Err(invalid("error_fingerprint must be lowercase SHA-256"));
                }
            }
            timestamp(string(&p["issued_at"], "issued_at")?, "issued_at")?;
            string(&p["issuer"], "issuer")?;
            let expected = exact_anchor_id(p)?;
            if p["anchor_id"] != expected {
                return Err(invalid(
                    "anchor_id does not match the deterministic ExactAnchor digest",
                ));
            }
        }
        TypedMemoryKind::FrozenSpec => {
            string(&p["spec_id"], "spec_id")?;
            if p["version"].as_i64().filter(|n| *n > 0).is_none() {
                return Err(invalid("FrozenSpec version must be a positive integer"));
            }
            string(&p["content"], "content")?;
            if !is_hex_digest(string(&p["content_hash"], "content_hash")?) {
                return Err(invalid("FrozenSpec content_hash must be lowercase SHA-256"));
            }
            timestamp(string(&p["frozen_at"], "frozen_at")?, "frozen_at")?;
            string(&p["authority"], "authority")?;
        }
        TypedMemoryKind::DeterministicCheckOutput => {
            for k in ["check_id", "anchor_id", "check_name", "summary"] {
                string(&p[k], k)?;
            }
            enum_string(
                &p["status"],
                "status",
                &["passed", "failed", "pending", "cancelled", "unknown"],
            )?;
            if !is_hex_digest(string(&p["output_digest"], "output_digest")?) {
                return Err(invalid("output_digest must be lowercase SHA-256"));
            }
            timestamp(string(&p["executed_at"], "executed_at")?, "executed_at")?;
        }
    }
    Ok(())
}

fn normalize_value(value: &Value) -> Result<Value, TypedMemoryError> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(value.clone()),
        Value::String(s) => Ok(Value::String(s.nfc().collect())),
        Value::Array(items) => items
            .iter()
            .map(normalize_value)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(map) => {
            let mut normalized = Map::new();
            let mut seen = HashSet::new();
            for (key, value) in map {
                let key: String = key.nfc().collect();
                if !seen.insert(key.clone()) {
                    return Err(invalid("object keys collide after NFC normalization"));
                }
                normalized.insert(key, normalize_value(value)?);
            }
            Ok(Value::Object(normalized))
        }
    }
}

fn jcs_string(value: &str) -> Result<String, TypedMemoryError> {
    serde_json::to_string(value).map_err(|e| TypedMemoryError::Serialization(e.to_string()))
}

fn restricted_jcs(value: &Value) -> Result<Vec<u8>, TypedMemoryError> {
    let normalized = normalize_value(value)?;
    let map = object(&normalized, "restricted JCS input")?;
    if map.len() > 64
        || serde_json::to_vec(&normalized)
            .map_err(|e| invalid(e.to_string()))?
            .len()
            > MAX_TYPED_JSON_BYTES
    {
        return Err(invalid("restricted JCS input exceeds hard limits"));
    }

    let mut members = Vec::with_capacity(map.len());
    for (key, value) in map {
        if !key.is_ascii() {
            return Err(invalid("restricted JCS object member names must be ASCII"));
        }
        let encoded = match value {
            Value::String(s) => jcs_string(s)?,
            Value::Number(n) if n.is_i64() || n.is_u64() => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Null => "null".into(),
            Value::Array(items) => {
                if items.len() > MAX_TYPED_ARRAY_ITEMS {
                    return Err(invalid("restricted JCS array exceeds hard limit"));
                }
                let mut out = Vec::new();
                for item in items {
                    let s = item
                        .as_str()
                        .ok_or_else(|| invalid("restricted JCS arrays may contain only strings"))?;
                    out.push(jcs_string(s)?);
                }
                format!("[{}]", out.join(","))
            }
            _ => return Err(invalid("value is outside the restricted JCS domain")),
        };
        members.push((key.clone(), encoded));
    }
    // All permitted member names are ASCII, whose byte order equals UTF-16
    // code-unit order required by RFC 8785.
    members.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let body = members
        .into_iter()
        .map(|(k, v)| Ok(format!("{}:{v}", jcs_string(&k)?)))
        .collect::<Result<Vec<_>, TypedMemoryError>>()?
        .join(",");
    Ok(format!("{{{body}}}").into_bytes())
}

fn scope_value(scope: &TypedScope) -> Value {
    serde_json::json!({
        "work_item_id": scope.work_item_id,
        "repository": scope.repository
    })
}

fn scope_key(scope: &TypedScope) -> Result<String, TypedMemoryError> {
    Ok(sha256(&restricted_jcs(&scope_value(scope))?))
}

fn content_preimage(
    work_item_id: &str,
    repository: &str,
    memory: &StoreMemory,
) -> Result<Value, TypedMemoryError> {
    let kind = TypedMemoryKind::parse(&memory.kind)?;
    let p = object(&memory.payload, "payload")?;
    let mut flat = Map::new();
    flat.insert(
        "schema_version".into(),
        Value::Number(Number::from(memory.schema_version)),
    );
    flat.insert("kind".into(), Value::String(memory.kind.clone()));
    flat.insert("work_item_id".into(), Value::String(work_item_id.into()));
    flat.insert("repository".into(), Value::String(repository.into()));
    let expected: &[&str] = match kind {
        TypedMemoryKind::Invariant => &[
            "invariant_id",
            "statement",
            "severity",
            "authority",
            "status",
            "supersedes",
        ],
        TypedMemoryKind::Ruling => &[
            "ruling_id",
            "subject",
            "decision",
            "rationale",
            "authority",
            "status",
            "supersedes",
        ],
        TypedMemoryKind::OpenFinding => &[
            "finding_id",
            "severity",
            "description",
            "status",
            "first_discovered_head_sha",
            "first_discovered_at",
            "closed_at",
            "closed_validation_head_sha",
            "closure_anchor_id",
            "related_attempt_ids",
            "related_anchor_ids",
        ],
        TypedMemoryKind::AttemptRecord => &[
            "attempt_id",
            "round",
            "actor_role",
            "base_sha",
            "head_sha",
            "outcome",
            "started_at",
            "finished_at",
            "error_fingerprints",
            "affected_finding_ids",
            "execution_anchor_ids",
            "summary",
        ],
        TypedMemoryKind::AntiPattern => &[
            "anti_pattern_id",
            "pattern_key",
            "description",
            "error_fingerprints",
            "origin_attempt_ids",
            "status",
            "recommended_avoidance",
        ],
        TypedMemoryKind::ExactAnchor => &[
            "anchor_id",
            "repo",
            "pr",
            "base_sha",
            "head_sha",
            "ci_state",
            "tool_name",
            "tool_output_digest",
            "error_fingerprint",
            "issued_at",
            "issuer",
        ],
        TypedMemoryKind::FrozenSpec => &[
            "spec_id",
            "version",
            "content",
            "content_hash",
            "frozen_at",
            "authority",
        ],
        TypedMemoryKind::DeterministicCheckOutput => &[
            "check_id",
            "anchor_id",
            "check_name",
            "status",
            "output_digest",
            "summary",
            "executed_at",
        ],
    };
    for key in expected {
        if let Some(value) = p.get(*key) {
            flat.insert(format!("payload.{key}"), value.clone());
        }
    }
    Ok(Value::Object(flat))
}

pub fn calculate_content_hash(
    scope: &TypedScope,
    memory: &StoreMemory,
) -> Result<String, TypedMemoryError> {
    validate_scope(scope)?;
    validate_envelope_metadata(memory)?;
    validate_payload(TypedMemoryKind::parse(&memory.kind)?, &memory.payload)?;
    let preimage = content_preimage(&scope.work_item_id, &scope.repository, memory)?;
    Ok(sha256(&restricted_jcs(&preimage)?))
}

fn exact_anchor_id(payload: &Map<String, Value>) -> Result<String, TypedMemoryError> {
    let mut input = Map::new();
    for key in [
        "repo",
        "pr",
        "base_sha",
        "head_sha",
        "tool_name",
        "tool_output_digest",
    ] {
        input.insert(
            key.into(),
            payload
                .get(key)
                .cloned()
                .ok_or_else(|| invalid(format!("missing {key}")))?,
        );
    }
    Ok(sha256(&restricted_jcs(&Value::Object(input))?))
}

fn identity_key(kind: TypedMemoryKind, payload: &Value) -> Result<String, TypedMemoryError> {
    let p = object(payload, "payload")?;
    let single = match kind {
        TypedMemoryKind::Invariant => Some("invariant_id"),
        TypedMemoryKind::Ruling => Some("ruling_id"),
        TypedMemoryKind::OpenFinding => Some("finding_id"),
        TypedMemoryKind::AttemptRecord => Some("attempt_id"),
        TypedMemoryKind::AntiPattern => Some("anti_pattern_id"),
        TypedMemoryKind::ExactAnchor => Some("anchor_id"),
        TypedMemoryKind::DeterministicCheckOutput => Some("check_id"),
        TypedMemoryKind::FrozenSpec => None,
    };
    if let Some(field) = single {
        return Ok(string(&p[field], field)?.to_owned());
    }
    let mut id = Map::new();
    id.insert("spec_id".into(), p["spec_id"].clone());
    id.insert("version".into(), p["version"].clone());
    String::from_utf8(restricted_jcs(&Value::Object(id))?)
        .map_err(|e| TypedMemoryError::Serialization(e.to_string()))
}

fn request_digest(request: &TypedStoreRequest) -> Result<String, TypedMemoryError> {
    let mut memory = Map::new();
    memory.insert("kind".into(), Value::String(request.memory.kind.clone()));
    memory.insert(
        "schema_version".into(),
        Value::Number(Number::from(request.memory.schema_version)),
    );
    memory.insert(
        "content_hash".into(),
        Value::String(request.memory.content_hash.clone()),
    );
    memory.insert("created_by".into(), request.memory.created_by.clone());
    memory.insert("provenance".into(), request.memory.provenance.clone());
    memory.insert(
        "verification_status".into(),
        Value::String(request.memory.verification_status.clone()),
    );
    memory.insert("payload".into(), request.memory.payload.clone());

    let value = serde_json::json!({
        "contract_version": "0.2",
        "operation": "store",
        "request_id": request.request_id,
        "scope": scope_value(&request.scope),
        "memory": Value::Object(memory)
    });
    let normalized = normalize_value(&value)?;
    let bytes = serde_jcs::to_vec(&normalized)
        .map_err(|e| TypedMemoryError::Serialization(e.to_string()))?;
    Ok(sha256(&bytes))
}

fn validate_request(
    request: &TypedStoreRequest,
) -> Result<(String, String, String), TypedMemoryError> {
    nonempty(&request.request_id, "request_id")?;
    if request.request_id.len() > 128 {
        return Err(invalid("request_id exceeds 128 bytes"));
    }
    validate_scope(&request.scope)?;
    let hash = calculate_content_hash(&request.scope, &request.memory)?;
    if !is_hex_digest(&request.memory.content_hash) || request.memory.content_hash != hash {
        return Err(invalid(
            "content_hash does not match the v0.2 flat preimage digest",
        ));
    }
    let digest = request_digest(request)?;
    let scope = scope_key(&request.scope)?;
    let kind = TypedMemoryKind::parse(&request.memory.kind)?;
    let identity = identity_key(kind, &request.memory.payload)?;
    Ok((digest, scope, identity))
}

fn encode(value: &Value) -> Result<String, TypedMemoryError> {
    serde_json::to_string(value).map_err(|e| TypedMemoryError::Serialization(e.to_string()))
}

fn decode_envelope(row: &sqlx::sqlite::SqliteRow) -> Result<TypedMemoryEnvelope, TypedMemoryError> {
    Ok(TypedMemoryEnvelope {
        memory_id: row.try_get("memory_id").map_err(storage)?,
        work_item_id: row.try_get("work_item_id").map_err(storage)?,
        repository: row.try_get("repository").map_err(storage)?,
        kind: row.try_get("kind").map_err(storage)?,
        schema_version: row.try_get("schema_version").map_err(storage)?,
        content_hash: row.try_get("content_hash").map_err(storage)?,
        created_at: row.try_get("created_at").map_err(storage)?,
        created_by: serde_json::from_str(
            &row.try_get::<String, _>("created_by_json")
                .map_err(storage)?,
        )
        .map_err(|e| TypedMemoryError::Serialization(e.to_string()))?,
        provenance: serde_json::from_str(
            &row.try_get::<String, _>("provenance_json")
                .map_err(storage)?,
        )
        .map_err(|e| TypedMemoryError::Serialization(e.to_string()))?,
        verification_status: row.try_get("verification_status").map_err(storage)?,
        payload: serde_json::from_str(&row.try_get::<String, _>("payload_json").map_err(storage)?)
            .map_err(|e| TypedMemoryError::Serialization(e.to_string()))?,
    })
}

fn decode_receipt(row: &sqlx::sqlite::SqliteRow) -> Result<StoreReceipt, TypedMemoryError> {
    Ok(StoreReceipt {
        request_id: row.try_get("request_id").map_err(storage)?,
        request_digest: row.try_get("request_digest").map_err(storage)?,
        scope_key: row.try_get("scope_key").map_err(storage)?,
        memory_id: row.try_get("memory_id").map_err(storage)?,
        created_at: row.try_get("created_at").map_err(storage)?,
    })
}

async fn receipt_by_request(
    connection: &mut Transaction<'_, Sqlite>,
    request_id: &str,
) -> Result<Option<StoreReceipt>, TypedMemoryError> {
    let row = sqlx::query(
        "SELECT request_id, request_digest, scope_key, memory_id, created_at
         FROM store_receipts WHERE request_id = ?",
    )
    .bind(request_id)
    .fetch_optional(&mut **connection)
    .await
    .map_err(storage)?;
    row.map(|row| decode_receipt(&row)).transpose()
}

impl SqliteStorage {
    /// Store one v0.2 request atomically with its globally unique receipt.
    async fn store_typed_memory_in_transaction(
        &self,
        request: &TypedStoreRequest,
        transaction: &mut Transaction<'_, Sqlite>,
    ) -> Result<StoredTypedMemory, TypedMemoryError> {
        let (digest, scope_hash, identity) = validate_request(request)?;
        let kind = TypedMemoryKind::parse(&request.memory.kind)?;
        let result = async {
            if let Some(existing) = receipt_by_request(transaction, &request.request_id).await? {
                if existing.request_digest != digest || existing.scope_key != scope_hash {
                    return Err(TypedMemoryError::IdempotencyConflict(
                        "request_id is already bound to a different digest or scope".into(),
                    ));
                }
                let row = sqlx::query("SELECT * FROM typed_memories WHERE memory_id = ?")
                    .bind(&existing.memory_id)
                    .fetch_one(&mut **transaction)
                    .await
                    .map_err(storage)?;
                let memory = decode_envelope(&row)?;
                return Ok(StoredTypedMemory {
                    memory,
                    receipt: existing,
                    duplicate: true,
                });
            }

            let existing = sqlx::query(
                "SELECT * FROM typed_memories
             WHERE work_item_id = ? AND repository = ? AND kind = ? AND identity_key = ?",
            )
            .bind(&request.scope.work_item_id)
            .bind(&request.scope.repository)
            .bind(kind.as_str())
            .bind(&identity)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(storage)?;

            let (memory_id, memory, duplicate) = if let Some(_row) = existing {
                return Err(TypedMemoryError::IdentityConflict(
                    "logical identity already exists for a different request_id".into(),
                ));
            } else {
                let memory_id = Uuid::new_v4().to_string();
                let created_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
                let envelope = TypedMemoryEnvelope {
                    memory_id: memory_id.clone(),
                    work_item_id: request.scope.work_item_id.clone(),
                    repository: request.scope.repository.clone(),
                    kind: request.memory.kind.clone(),
                    schema_version: request.memory.schema_version,
                    content_hash: request.memory.content_hash.clone(),
                    created_at,
                    created_by: request.memory.created_by.clone(),
                    provenance: request.memory.provenance.clone(),
                    verification_status: request.memory.verification_status.clone(),
                    payload: request.memory.payload.clone(),
                };
                sqlx::query(
                    "INSERT INTO typed_memories (
                    memory_id, work_item_id, repository, kind, identity_key,
                    schema_version, content_hash, created_at, created_by_json,
                    provenance_json, verification_status, payload_json
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&envelope.memory_id)
                .bind(&envelope.work_item_id)
                .bind(&request.scope.repository)
                .bind(&envelope.kind)
                .bind(&identity)
                .bind(envelope.schema_version)
                .bind(&envelope.content_hash)
                .bind(&envelope.created_at)
                .bind(encode(&envelope.created_by)?)
                .bind(encode(&envelope.provenance)?)
                .bind(&envelope.verification_status)
                .bind(encode(&envelope.payload)?)
                .execute(&mut **transaction)
                .await
                .map_err(storage)?;
                (memory_id, envelope, false)
            };

            let receipt = StoreReceipt {
                request_id: request.request_id.clone(),
                request_digest: digest,
                scope_key: scope_hash,
                memory_id,
                created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            };
            sqlx::query(
                "INSERT INTO store_receipts
             (request_id, request_digest, scope_key, memory_id, created_at)
             VALUES (?, ?, ?, ?, ?)",
            )
            .bind(&receipt.request_id)
            .bind(&receipt.request_digest)
            .bind(&receipt.scope_key)
            .bind(&receipt.memory_id)
            .bind(&receipt.created_at)
            .execute(&mut **transaction)
            .await
            .map_err(storage)?;

            Ok(StoredTypedMemory {
                memory,
                receipt,
                duplicate,
            })
        }
        .await;
        result
    }

    /// Store one v0.2 request atomically with its globally unique receipt.
    pub async fn store_typed_memory(
        &self,
        request: TypedStoreRequest,
    ) -> Result<StoredTypedMemory, TypedMemoryError> {
        let mut transaction = self
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(storage)?;
        match self
            .store_typed_memory_in_transaction(&request, &mut transaction)
            .await
        {
            Ok(value) => {
                transaction.commit().await.map_err(storage)?;
                Ok(value)
            }
            Err(error) => {
                transaction.rollback().await.map_err(storage)?;
                Err(error)
            }
        }
    }

    /// Unauthenticated compatibility read: public, verified, non-AttemptRecord
    /// entries with a complete persisted C/P proof only.
    pub async fn get_typed_memory(
        &self,
        work_item_id: &str,
        memory_id: &str,
    ) -> Result<Option<TypedMemoryEnvelope>, TypedMemoryError> {
        let row = sqlx::query("SELECT * FROM typed_memories WHERE work_item_id = ? AND memory_id = ? AND kind != 'attempt_record' AND verification_status = 'verified' AND provenance_node_id IS NOT NULL")
            .bind(work_item_id).bind(memory_id).fetch_optional(self.pool()).await.map_err(storage)?;
        let Some(row) = row else { return Ok(None) };
        let envelope = decode_envelope(&row)?;
        if self.verify_typed_provenance(&envelope, None).await? {
            Ok(Some(envelope))
        } else {
            Ok(None)
        }
    }

    /// Unauthenticated compatibility list: only public, verified, graph-proven records.
    pub async fn list_typed_memories(
        &self,
        work_item_id: &str,
        filter: TypedMemoryFilter,
    ) -> Result<Vec<TypedMemoryEnvelope>, TypedMemoryError> {
        if let Some(kind) = &filter.kind {
            TypedMemoryKind::parse(kind)?;
        }
        if let Some(status) = &filter.verification_status {
            if !["unverified", "verified", "rejected"].contains(&status.as_str()) {
                return Err(invalid("invalid verification_status filter"));
            }
        }
        let limit = if filter.limit == 0 { 50 } else { filter.limit };
        if limit > 100 {
            return Err(invalid("limit must not exceed 100"));
        }
        let rows = sqlx::query("SELECT * FROM typed_memories WHERE work_item_id = ? AND (? IS NULL OR kind = ?) AND (? IS NULL OR verification_status = ?) AND kind != 'attempt_record' AND verification_status = 'verified' AND provenance_node_id IS NOT NULL ORDER BY created_at DESC, memory_id ASC LIMIT ? OFFSET ?")
            .bind(work_item_id).bind(filter.kind.as_deref()).bind(filter.kind.as_deref()).bind(filter.verification_status.as_deref()).bind(filter.verification_status.as_deref()).bind(limit as i64).bind(filter.offset as i64).fetch_all(self.pool()).await.map_err(storage)?;
        let mut exposed = Vec::new();
        for row in rows {
            let envelope = decode_envelope(&row)?;
            if self.verify_typed_provenance(&envelope, None).await? {
                exposed.push(envelope);
            }
        }
        Ok(exposed)
    }

    /// Atomically store the v0.2 record, receipt, and authenticated C/P graph.
    /// No typed-memory row becomes visible before the complete graph verifies.
    pub async fn store_typed_memory_authorized(
        &self,
        request: TypedStoreRequest,
        principal: &VerifiedCapability,
    ) -> Result<StoredTypedMemory, TypedMemoryError> {
        if !principal.permits_work_item(&request.scope.work_item_id)
            || !principal.permits_operation("memory.store")
        {
            return Err(invalid("CAPABILITY_SCOPE_DENIED"));
        }
        let session_id = request
            .memory
            .created_by
            .get("session_id")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("CAPABILITY_SESSION_DENIED"))?;
        if !principal.permits_session(session_id) {
            return Err(invalid("CAPABILITY_SESSION_DENIED"));
        }
        let capability_role = match principal.role() {
            "Worker" => "implementer",
            "Reviewer" => "reviewer",
            "System" => "system",
            _ => return Err(invalid("CAPABILITY_ROLE_DENIED")),
        };
        let supplied_node = request.memory.provenance.get("provenance_node").cloned();
        let supplied_nodes = request.memory.provenance.get("provenance_nodes").cloned();
        let supplied_digest = request
            .memory
            .provenance
            .get("provenance_node_digest")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut tx = self
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(storage)?;
        let stored = self
            .store_typed_memory_in_transaction(&request, &mut tx)
            .await?;
        if request
            .memory
            .created_by
            .get("actor_id")
            .and_then(Value::as_str)
            != Some(principal.subject())
            || request
                .memory
                .created_by
                .get("role")
                .and_then(Value::as_str)
                != Some(capability_role)
        {
            return Err(invalid("CAPABILITY_ACTOR_BINDING_MISMATCH"));
        }
        let existing_root: Option<String> =
            sqlx::query_scalar("SELECT provenance_node_id FROM typed_memories WHERE memory_id = ?")
                .bind(&stored.memory.memory_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(storage)?;
        if existing_root.is_some() {
            if self
                .verify_typed_provenance_in_transaction(&stored.memory, Some(principal), &mut tx)
                .await?
            {
                tx.commit().await.map_err(storage)?;
                return Ok(stored);
            }
            return Err(invalid("PROVENANCE_EXISTING_BINDING_INVALID"));
        }
        let content = encode(&stored.memory.payload)?.into_bytes();
        let role = capability_role;
        let node = if let Some(value) = supplied_node {
            let node: ProvenanceNode = serde_json::from_value(value)
                .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?;
            if node.producer_identity != principal.subject()
                || node.producer_role != role
                || matches!(
                    node.evidence_trust_class,
                    EvidenceTrustClass::IndependentlyVerified | EvidenceTrustClass::Frozen
                )
                || !node
                    .signature_or_attestation_refs
                    .iter()
                    .any(|reference| reference == principal.capability_id())
                || node.object_id != sha256(&content)
                || supplied_digest.as_deref()
                    != Some(
                        node.canonical_digest()
                            .map_err(|e| invalid(e.to_string()))?
                            .as_str(),
                    )
            {
                return Err(invalid("PROVENANCE_CAPABILITY_BINDING_MISMATCH"));
            }
            node.verify_content(&content)
                .map_err(|error| invalid(format!("PROVENANCE_CONTENT_MISMATCH: {error}")))?;
            node
        } else {
            ProvenanceNode {
                provenance_node_id: Uuid::new_v4().to_string(),
                object_id: sha256(&content),
                content_digest: ContentDigest {
                    algorithm: "SHA-256".into(),
                    value: sha256(&content),
                },
                producer_identity: principal.subject().to_owned(),
                producer_role: role.into(),
                created_at: Utc::now().to_rfc3339(),
                transformation_id: "source".into(),
                transformation_version: "1".into(),
                source_node_ids: Vec::new(),
                source_node_digests: BTreeMap::new(),
                authorship_events: vec![AuthorshipEvent {
                    event_id: Uuid::new_v4().to_string(),
                    principal: principal.subject().to_owned(),
                    role: role.into(),
                    occurred_at: Utc::now().to_rfc3339(),
                }],
                signature_or_attestation_refs: vec![principal.capability_id().to_owned()],
                confidentiality_labels: vec![ConfidentialityLabel {
                    level: ConfidentialityLevel::Restricted,
                    permitted_principals: BTreeSet::from([principal.subject().to_owned()]),
                    permitted_purposes: BTreeSet::from(["memory.context.retrieve".into()]),
                    permitted_audiences: BTreeSet::from([role.into(), "reviewer".into()]),
                }],
                evidence_trust_class: EvidenceTrustClass::Authenticated,
            }
        };
        let digest = node
            .canonical_digest()
            .map_err(|e| TypedMemoryError::Serialization(e.to_string()))?;
        if let Some(nodes) = supplied_nodes.and_then(|value| value.as_array().cloned()) {
            for entry in nodes {
                let ancestor: ProvenanceNode =
                    serde_json::from_value(entry["provenance_node"].clone())
                        .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?;
                let ancestor_content = encode(&entry["content"])?.into_bytes();
                ancestor
                    .verify_content(&ancestor_content)
                    .map_err(|error| {
                        invalid(format!("PROVENANCE_ANCESTOR_CONTENT_MISMATCH: {error}"))
                    })?;
                if matches!(
                    ancestor.evidence_trust_class,
                    EvidenceTrustClass::IndependentlyVerified | EvidenceTrustClass::Frozen
                ) || (ancestor.evidence_trust_class == EvidenceTrustClass::Authenticated
                    && (ancestor.producer_identity != principal.subject()
                        || !ancestor
                            .signature_or_attestation_refs
                            .iter()
                            .any(|reference| reference == principal.capability_id())))
                {
                    return Err(invalid("PROVENANCE_ANCESTOR_TRUST_NOT_AUTHENTICATED"));
                }
                let ancestor_digest = ancestor
                    .canonical_digest()
                    .map_err(|error| invalid(error.to_string()))?;
                let ancestor_json = encode(
                    &serde_json::to_value(&ancestor)
                        .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?,
                )?;
                sqlx::query("INSERT INTO typed_provenance_nodes (provenance_node_id, canonical_digest, node_json, content) VALUES (?, ?, ?, ?) ON CONFLICT(provenance_node_id) DO NOTHING")
                    .bind(&ancestor.provenance_node_id).bind(&ancestor_digest).bind(&ancestor_json).bind(&ancestor_content)
                    .execute(&mut *tx).await.map_err(storage)?;
                let persisted: (String, String, Vec<u8>) = sqlx::query_as("SELECT canonical_digest, node_json, content FROM typed_provenance_nodes WHERE provenance_node_id = ?")
                    .bind(&ancestor.provenance_node_id).fetch_one(&mut *tx).await.map_err(storage)?;
                if persisted.0 != ancestor_digest
                    || persisted.1 != ancestor_json
                    || persisted.2 != ancestor_content
                {
                    return Err(invalid("PROVENANCE_NODE_ID_REBINDING"));
                }
            }
        }

        sqlx::query("INSERT INTO typed_provenance_nodes (provenance_node_id, canonical_digest, node_json, content) VALUES (?, ?, ?, ?) ON CONFLICT(provenance_node_id) DO NOTHING")
            .bind(&node.provenance_node_id).bind(&digest).bind(encode(&serde_json::to_value(&node).map_err(|e| TypedMemoryError::Serialization(e.to_string()))?)?).bind(&content).execute(&mut *tx).await.map_err(storage)?;
        let persisted: (String, String) = sqlx::query_as("SELECT canonical_digest, node_json FROM typed_provenance_nodes WHERE provenance_node_id = ?")
            .bind(&node.provenance_node_id).fetch_one(&mut *tx).await.map_err(storage)?;
        if persisted.0 != digest
            || persisted.1
                != encode(
                    &serde_json::to_value(&node)
                        .map_err(|e| TypedMemoryError::Serialization(e.to_string()))?,
                )?
        {
            return Err(invalid("PROVENANCE_NODE_ID_REBINDING"));
        }
        let updated = sqlx::query("UPDATE typed_memories SET provenance_node_id = ?, provenance_node_digest = ? WHERE memory_id = ? AND provenance_node_id IS NULL")
            .bind(&node.provenance_node_id).bind(&digest).bind(&stored.memory.memory_id).execute(&mut *tx).await.map_err(storage)?;
        if updated.rows_affected() != 1 {
            return Err(invalid("PROVENANCE_LEAF_BINDING_CONFLICT"));
        }
        if !self
            .verify_typed_provenance_in_transaction(&stored.memory, Some(principal), &mut tx)
            .await?
        {
            return Err(invalid("PROVENANCE_GRAPH_VERIFICATION_FAILED"));
        }
        tx.commit().await.map_err(storage)?;
        Ok(stored)
    }

    fn authorize_typed_read(
        capability: &VerifiedCapability,
        work_item_id: &str,
        session_id: &str,
    ) -> Result<(), TypedMemoryError> {
        if !capability.permits_work_item(work_item_id)
            || !capability.permits_session(session_id)
            || !capability.permits_operation("memory.retrieve")
        {
            return Err(TypedMemoryError::InvalidTypedMemory(
                "CAPABILITY_SCOPE_DENIED".into(),
            ));
        }
        Ok(())
    }

    async fn verify_typed_provenance(
        &self,
        envelope: &TypedMemoryEnvelope,
        principal: Option<&VerifiedCapability>,
    ) -> Result<bool, TypedMemoryError> {
        let leaf_row = sqlx::query("SELECT provenance_node_id, provenance_node_digest FROM typed_memories WHERE memory_id = ?")
            .bind(&envelope.memory_id).fetch_one(self.pool()).await.map_err(storage)?;
        let leaf_id: Option<String> = leaf_row.try_get("provenance_node_id").map_err(storage)?;
        let leaf_digest: Option<String> = leaf_row
            .try_get("provenance_node_digest")
            .map_err(storage)?;
        let (Some(leaf_id), Some(leaf_digest)) = (leaf_id, leaf_digest) else {
            return Ok(false);
        };
        let mut pending = vec![leaf_id.clone()];
        let mut visited = BTreeSet::new();
        let mut graph = ProvenanceGraph::default();
        let mut contents = BTreeMap::new();
        let mut found_leaf = false;
        while let Some(id) = pending.pop() {
            if !visited.insert(id.clone()) {
                continue;
            }
            let row = sqlx::query("SELECT provenance_node_id, canonical_digest, node_json, content FROM typed_provenance_nodes WHERE provenance_node_id = ?")
                .bind(&id).fetch_optional(self.pool()).await.map_err(storage)?;
            let Some(row) = row else {
                return Err(invalid("PROVENANCE_SOURCE_NODE_MISSING"));
            };
            let persisted_id: String = row.try_get("provenance_node_id").map_err(storage)?;
            let digest: String = row.try_get("canonical_digest").map_err(storage)?;
            let json: String = row.try_get("node_json").map_err(storage)?;
            let content: Vec<u8> = row.try_get("content").map_err(storage)?;
            let node: ProvenanceNode = serde_json::from_str(&json)
                .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?;
            if node.provenance_node_id != persisted_id
                || node.provenance_node_id != id
                || node
                    .canonical_digest()
                    .map_err(|error| invalid(error.to_string()))?
                    != digest
            {
                return Err(invalid("PROVENANCE_PERSISTED_BINDING_MISMATCH"));
            }
            node.verify_content(&content)
                .map_err(|error| invalid(format!("PROVENANCE_CONTENT_MISMATCH: {error}")))?;
            if id == leaf_id {
                if digest != leaf_digest
                    || node.object_id != sha256(&encode(&envelope.payload)?.into_bytes())
                    || content != encode(&envelope.payload)?.into_bytes()
                {
                    return Err(invalid("PROVENANCE_PERSISTED_LEAF_MISMATCH"));
                }
                found_leaf = true;
            }
            pending.extend(node.source_node_ids.iter().cloned());
            contents.insert(id, content);
            graph
                .insert(node)
                .map_err(|error| invalid(format!("PROVENANCE_GRAPH_INVALID: {error}")))?;
        }
        if !found_leaf {
            return Ok(false);
        }
        let registry =
            TransformationRegistry::standard().map_err(|error| invalid(error.to_string()))?;
        let (confidentiality, provenance) = graph
            .verify_object_with_contents(&leaf_id, &contents, &registry)
            .map_err(|error| invalid(format!("PROVENANCE_RELOAD_VERIFICATION_FAILED: {error}")))?;
        if provenance.evidence_trust_class == EvidenceTrustClass::Untrusted {
            return Ok(false);
        }
        if let Some(cap) = principal {
            let audience = match cap.role() {
                "Worker" => "implementer",
                "Reviewer" => "reviewer",
                "System" => "system",
                _ => return Ok(false),
            };
            if !confidentiality.permits(cap.subject(), "memory.context.retrieve", audience) {
                return Ok(false);
            }
            if audience == "reviewer"
                && !provenance.evidence_trust_class.permits_reviewer_evidence()
            {
                return Ok(false);
            }
        } else if confidentiality.level != ConfidentialityLevel::Public {
            return Ok(false);
        }
        Ok(true)
    }

    async fn verify_typed_provenance_in_transaction(
        &self,
        envelope: &TypedMemoryEnvelope,
        principal: Option<&VerifiedCapability>,
        transaction: &mut Transaction<'_, Sqlite>,
    ) -> Result<bool, TypedMemoryError> {
        let leaf_row = sqlx::query("SELECT provenance_node_id, provenance_node_digest FROM typed_memories WHERE memory_id = ?")
            .bind(&envelope.memory_id).fetch_one(&mut **transaction).await.map_err(storage)?;
        let leaf_id: Option<String> = leaf_row.try_get("provenance_node_id").map_err(storage)?;
        let leaf_digest: Option<String> = leaf_row
            .try_get("provenance_node_digest")
            .map_err(storage)?;
        let (Some(leaf_id), Some(leaf_digest)) = (leaf_id, leaf_digest) else {
            return Ok(false);
        };
        let mut pending = vec![leaf_id.clone()];
        let mut visited = BTreeSet::new();
        let mut graph = ProvenanceGraph::default();
        let mut contents = BTreeMap::new();
        let mut found_leaf = false;
        while let Some(id) = pending.pop() {
            if !visited.insert(id.clone()) {
                continue;
            }
            let row = sqlx::query("SELECT provenance_node_id, canonical_digest, node_json, content FROM typed_provenance_nodes WHERE provenance_node_id = ?")
                .bind(&id).fetch_optional(&mut **transaction).await.map_err(storage)?;
            let Some(row) = row else {
                return Err(invalid("PROVENANCE_SOURCE_NODE_MISSING"));
            };
            let persisted_id: String = row.try_get("provenance_node_id").map_err(storage)?;
            let digest: String = row.try_get("canonical_digest").map_err(storage)?;
            let json: String = row.try_get("node_json").map_err(storage)?;
            let content: Vec<u8> = row.try_get("content").map_err(storage)?;
            let node: ProvenanceNode = serde_json::from_str(&json)
                .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?;
            if node.provenance_node_id != persisted_id
                || node.provenance_node_id != id
                || node
                    .canonical_digest()
                    .map_err(|error| invalid(error.to_string()))?
                    != digest
            {
                return Err(invalid("PROVENANCE_PERSISTED_BINDING_MISMATCH"));
            }
            node.verify_content(&content)
                .map_err(|error| invalid(format!("PROVENANCE_CONTENT_MISMATCH: {error}")))?;
            if id == leaf_id {
                if digest != leaf_digest
                    || node.object_id != sha256(&encode(&envelope.payload)?.into_bytes())
                    || content != encode(&envelope.payload)?.into_bytes()
                {
                    return Err(invalid("PROVENANCE_PERSISTED_LEAF_MISMATCH"));
                }
                found_leaf = true;
            }
            pending.extend(node.source_node_ids.iter().cloned());
            contents.insert(id, content);
            graph
                .insert(node)
                .map_err(|error| invalid(format!("PROVENANCE_GRAPH_INVALID: {error}")))?;
        }
        if !found_leaf {
            return Ok(false);
        }
        let registry =
            TransformationRegistry::standard().map_err(|error| invalid(error.to_string()))?;
        let (confidentiality, provenance) = graph
            .verify_object_with_contents(&leaf_id, &contents, &registry)
            .map_err(|error| invalid(format!("PROVENANCE_RELOAD_VERIFICATION_FAILED: {error}")))?;
        if provenance.evidence_trust_class == EvidenceTrustClass::Untrusted {
            return Ok(false);
        }
        if let Some(cap) = principal {
            let audience = match cap.role() {
                "Worker" => "implementer",
                "Reviewer" => "reviewer",
                "System" => "system",
                _ => return Ok(false),
            };
            if !confidentiality.permits(cap.subject(), "memory.context.retrieve", audience) {
                return Ok(false);
            }
            if audience == "reviewer"
                && !provenance.evidence_trust_class.permits_reviewer_evidence()
            {
                return Ok(false);
            }
        } else if confidentiality.level != ConfidentialityLevel::Public {
            return Ok(false);
        }
        Ok(true)
    }

    pub async fn get_typed_memory_in_scope_authorized(
        &self,
        work_item_id: &str,
        repository: Option<&str>,
        memory_id: &str,
        capability: &VerifiedCapability,
        session_id: &str,
    ) -> Result<Option<TypedMemoryEnvelope>, TypedMemoryError> {
        Self::authorize_typed_read(capability, work_item_id, session_id)?;
        let row = sqlx::query("SELECT * FROM typed_memories WHERE work_item_id = ? AND (? IS NULL OR repository = ?) AND memory_id = ? AND json_extract(created_by_json, '$.session_id') = ? AND kind != 'attempt_record' AND verification_status = 'verified' AND provenance_node_id IS NOT NULL")
            .bind(work_item_id).bind(repository).bind(repository).bind(memory_id).bind(session_id).fetch_optional(self.pool()).await.map_err(storage)?;
        let memory = row.map(|row| decode_envelope(&row)).transpose()?;
        if let Some(envelope) = memory {
            if envelope
                .created_by
                .get("session_id")
                .and_then(Value::as_str)
                != Some(session_id)
            {
                return Ok(None);
            }
            if self
                .verify_typed_provenance(&envelope, Some(capability))
                .await?
            {
                Ok(Some(envelope))
            } else {
                Ok(None)
            }
        } else {
            Ok(None)
        }
    }

    pub async fn list_typed_memories_in_scope_authorized(
        &self,
        work_item_id: &str,
        repository: Option<&str>,
        filter: TypedMemoryFilter,
        capability: &VerifiedCapability,
        session_id: &str,
    ) -> Result<Vec<TypedMemoryEnvelope>, TypedMemoryError> {
        Self::authorize_typed_read(capability, work_item_id, session_id)?;
        let limit = if filter.limit == 0 { 50 } else { filter.limit };
        if limit > 100 {
            return Err(invalid("limit must not exceed 100"));
        }
        let rows = sqlx::query("SELECT * FROM typed_memories WHERE work_item_id = ? AND (? IS NULL OR repository = ?) AND (? IS NULL OR kind = ?) AND json_extract(created_by_json, '$.session_id') = ? AND (? IS NULL OR verification_status = ?) AND kind != 'attempt_record' AND verification_status = 'verified' AND provenance_node_id IS NOT NULL ORDER BY created_at DESC, memory_id ASC LIMIT ? OFFSET ?")
            .bind(work_item_id).bind(repository).bind(repository).bind(filter.kind.as_deref()).bind(filter.kind.as_deref()).bind(session_id).bind(filter.verification_status.as_deref()).bind(filter.verification_status.as_deref()).bind(limit as i64).bind(filter.offset as i64).fetch_all(self.pool()).await.map_err(storage)?;
        let candidates = rows
            .iter()
            .map(decode_envelope)
            .collect::<Result<Vec<_>, _>>()?;
        let mut exposed = Vec::with_capacity(candidates.len());
        for envelope in candidates {
            if envelope
                .created_by
                .get("session_id")
                .and_then(Value::as_str)
                != Some(session_id)
            {
                continue;
            }
            if self
                .verify_typed_provenance(&envelope, Some(capability))
                .await?
            {
                exposed.push(envelope);
            }
        }
        Ok(exposed)
    }

    /// Read-only idempotency receipt lookup; does not expose memory content.
    pub async fn get_store_receipt(
        &self,
        request_id: &str,
    ) -> Result<Option<StoreReceipt>, TypedMemoryError> {
        let row = sqlx::query("SELECT request_id, request_digest, scope_key, memory_id, created_at FROM store_receipts WHERE request_id = ?")
            .bind(request_id).fetch_optional(self.pool()).await.map_err(storage)?;
        row.map(|row| decode_receipt(&row)).transpose()
    }

    pub async fn get_store_receipt_in_scope_authorized(
        &self,
        work_item_id: &str,
        repository: Option<&str>,
        request_id: &str,
        capability: &VerifiedCapability,
        session_id: &str,
    ) -> Result<Option<StoreReceipt>, TypedMemoryError> {
        Self::authorize_typed_read(capability, work_item_id, session_id)?;
        self.get_store_receipt_in_scope(work_item_id, repository, request_id, session_id)
            .await
    }

    async fn get_store_receipt_in_scope(
        &self,
        work_item_id: &str,
        repository: Option<&str>,
        request_id: &str,
        session_id: &str,
    ) -> Result<Option<StoreReceipt>, TypedMemoryError> {
        let row = sqlx::query(
            "SELECT sr.request_id, sr.request_digest, sr.scope_key,
                    sr.memory_id, sr.created_at, tm.created_by_json
             FROM store_receipts AS sr
             INNER JOIN typed_memories AS tm ON tm.memory_id = sr.memory_id
             WHERE tm.work_item_id = ?
               AND (? IS NULL OR tm.repository = ?)
               AND json_extract(tm.created_by_json, '$.session_id') = ?
               AND sr.request_id = ?",
        )
        .bind(work_item_id)
        .bind(repository)
        .bind(repository)
        .bind(session_id)
        .bind(request_id)
        .fetch_optional(self.pool())
        .await
        .map_err(storage)?;
        if let Some(row) = row {
            let created_by_json: String = row.try_get("created_by_json").map_err(storage)?;
            let created_by: Value = serde_json::from_str(&created_by_json)
                .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?;
            if created_by.get("session_id").and_then(Value::as_str) != Some(session_id) {
                return Ok(None);
            }
            Ok(Some(decode_receipt(&row)?))
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod canonical_tests {
    use super::*;

    #[test]
    fn restricted_jcs_orders_ascii_keys_and_keeps_array_order() {
        let value = serde_json::json!({"z": ["b", "a"], "a": "é"});
        assert_eq!(
            String::from_utf8(restricted_jcs(&value).unwrap()).unwrap(),
            r#"{"a":"é","z":["b","a"]}"#
        );
    }

    #[test]
    fn restricted_jcs_rejects_nested_objects_and_floats() {
        assert!(restricted_jcs(&serde_json::json!({"x": {"y": 1}})).is_err());
        assert!(restricted_jcs(&serde_json::json!({"x": 1.25})).is_err());
    }

    #[test]
    fn nfc_is_applied_before_hashing() {
        let composed = serde_json::json!({"x": "é"});
        let decomposed = serde_json::json!({"x": "e\u{301}"});
        assert_eq!(
            restricted_jcs(&composed).unwrap(),
            restricted_jcs(&decomposed).unwrap()
        );
    }

    #[test]
    fn work_item_id_requires_uuid_v4() {
        let scope = TypedScope {
            work_item_id: "WI-001".into(),
            repository: "oahcom/ai-memory-adapter".into(),
        };
        assert!(validate_scope(&scope).is_err());
    }
}
