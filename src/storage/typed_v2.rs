//! Contract v0.2 typed-memory validation, canonicalization and persistence.
//!
//! This module is independent of the legacy `engineering_memories`,
//! `engineering_memory_receipts`, `memories`, and `memory_idempotency` paths.

use std::collections::BTreeSet;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqliteConnection};
use thiserror::Error;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use super::SqliteStorage;

/// Errors returned by the v0.2 typed-memory API.
#[derive(Debug, Error)]
pub enum TypedV2Error {
    #[error("invalid v0.2 request: {0}")]
    Validation(String),
    #[error("canonicalization failed: {0}")]
    Canonicalization(String),
    #[error("idempotency conflict for request_id {0}")]
    IdempotencyConflict(String),
    #[error("typed memory not found: {0}")]
    NotFound(String),
    #[error("stored typed memory is invalid: {0}")]
    CorruptRecord(String),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// The eight v0.2 record kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypedV2Kind {
    Invariant,
    Ruling,
    OpenFinding,
    AttemptRecord,
    AntiPattern,
    ExactAnchor,
    FrozenSpec,
    DeterministicCheckOutput,
}

impl TypedV2Kind {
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

    fn payload_fields(self) -> &'static [&'static str] {
        match self {
            Self::Invariant => &[
                "invariant_id",
                "statement",
                "severity",
                "authority",
                "status",
                "supersedes",
            ],
            Self::Ruling => &[
                "ruling_id",
                "subject",
                "decision",
                "rationale",
                "authority",
                "status",
                "supersedes",
            ],
            Self::OpenFinding => &[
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
            Self::AttemptRecord => &[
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
            Self::AntiPattern => &[
                "anti_pattern_id",
                "pattern_key",
                "description",
                "error_fingerprints",
                "origin_attempt_ids",
                "status",
                "recommended_avoidance",
            ],
            Self::ExactAnchor => &[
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
            Self::FrozenSpec => &[
                "spec_id",
                "version",
                "content",
                "content_hash",
                "frozen_at",
                "authority",
            ],
            Self::DeterministicCheckOutput => &[
                "check_id",
                "anchor_id",
                "check_name",
                "status",
                "output_digest",
                "summary",
                "executed_at",
            ],
        }
    }
}

/// Verification status is explicit; this module never infers `verified`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypedV2VerificationStatus {
    Unverified,
    Verified,
    Rejected,
}

impl TypedV2VerificationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unverified => "unverified",
            Self::Verified => "verified",
            Self::Rejected => "rejected",
        }
    }
}

/// Exact v0.2 scope object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedV2Scope {
    pub work_item_id: String,
    pub repository: String,
}

/// Store actor identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedV2CreatedBy {
    pub actor_id: String,
    pub role: String,
    pub session_id: String,
}

/// Provenance supplied by the Store caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedV2Provenance {
    pub source_type: String,
    pub source_id: String,
    pub captured_at: String,
}

/// The seven-field memory object accepted by a Store request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedV2StoreMemory {
    pub kind: TypedV2Kind,
    pub schema_version: u32,
    pub content_hash: String,
    pub created_by: TypedV2CreatedBy,
    pub provenance: TypedV2Provenance,
    pub verification_status: TypedV2VerificationStatus,
    pub payload: Value,
}

/// Strict v0.2 Store request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedV2StoreRequest {
    pub request_id: String,
    pub scope: TypedV2Scope,
    pub memory: TypedV2StoreMemory,
}

/// Complete persisted v0.2 envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedV2Envelope {
    pub memory_id: Uuid,
    pub work_item_id: String,
    pub kind: TypedV2Kind,
    pub schema_version: u32,
    pub content_hash: String,
    pub created_at: DateTime<Utc>,
    pub created_by: TypedV2CreatedBy,
    pub provenance: TypedV2Provenance,
    pub verification_status: TypedV2VerificationStatus,
    pub payload: Value,
}

/// Durable receipt for one v0.2 Store request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedV2Receipt {
    pub request_id: String,
    pub request_digest: String,
    pub scope_key: String,
    pub memory_id: Uuid,
    pub created_at: DateTime<Utc>,
}

/// Store result, including the original persisted envelope on replay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedV2StoreResult {
    pub memory: TypedV2Envelope,
    pub receipt: TypedV2Receipt,
}

/// Typed retrieval filters. `work_item_id` is mandatory.
#[derive(Debug, Clone, Default)]
pub struct TypedV2Query {
    pub work_item_id: String,
    pub kind: Option<TypedV2Kind>,
    pub verification_status: Option<TypedV2VerificationStatus>,
    pub limit: Option<u32>,
}

/// Recursively NFC-normalize JSON string values and object keys.
///
/// Normalized key collisions are rejected. Array order and JSON scalar
/// values are preserved.
pub fn normalize_nfc(value: &Value) -> Result<Value, TypedV2Error> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(value.clone()),
        Value::String(text) => Ok(Value::String(text.nfc().collect())),
        Value::Array(items) => items
            .iter()
            .map(normalize_nfc)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(object) => {
            let mut normalized = Map::new();
            let mut keys = BTreeSet::new();

            for (key, item) in object {
                let normalized_key: String = key.nfc().collect();
                if !keys.insert(normalized_key.clone()) {
                    return Err(TypedV2Error::Canonicalization(format!(
                        "duplicate object key after NFC normalization: {normalized_key}"
                    )));
                }
                normalized.insert(normalized_key, normalize_nfc(item)?);
            }

            Ok(Value::Object(normalized))
        }
    }
}

/// RFC 8785 canonical JSON after recursive NFC normalization.
pub fn canonical_jcs<T: Serialize>(value: &T) -> Result<Vec<u8>, TypedV2Error> {
    let json = serde_json::to_value(value)?;
    let normalized = normalize_nfc(&json)?;
    serde_jcs::to_vec(&normalized)
        .map_err(|error| TypedV2Error::Canonicalization(error.to_string()))
}

/// SHA-256 encoded as 64 lowercase hexadecimal characters.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Validate an unprefixed lowercase SHA-256 digest.
pub fn validate_sha256(value: &str, field: &str) -> Result<(), TypedV2Error> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(TypedV2Error::Validation(format!(
            "{field} must be 64 lowercase hexadecimal characters"
        )));
    }
    Ok(())
}

/// Validate a canonical lowercase UUIDv4.
pub fn validate_uuid_v4(value: &str, field: &str) -> Result<(), TypedV2Error> {
    let parsed = Uuid::parse_str(value)
        .map_err(|_| TypedV2Error::Validation(format!("{field} must be a UUIDv4")))?;
    if parsed.get_version_num() != 4 || parsed.hyphenated().to_string() != value {
        return Err(TypedV2Error::Validation(format!(
            "{field} must be a canonical lowercase UUIDv4"
        )));
    }
    Ok(())
}

/// Validate the contract's canonical `wi_` UUIDv4 identifier.
pub fn validate_work_item_id(value: &str) -> Result<(), TypedV2Error> {
    let bytes = value.as_bytes();
    let valid = bytes.len() == 39
        && bytes.starts_with(b"wi_")
        && bytes[3..11].iter().all(u8::is_ascii_hexdigit)
        && bytes[11] == b'-'
        && bytes[12..16].iter().all(u8::is_ascii_hexdigit)
        && bytes[16] == b'-'
        && bytes[17] == b'4'
        && bytes[18..21].iter().all(u8::is_ascii_hexdigit)
        && bytes[21] == b'-'
        && matches!(bytes[22], b'8' | b'9' | b'a' | b'b')
        && bytes[23..26].iter().all(u8::is_ascii_hexdigit)
        && bytes[26] == b'-'
        && bytes[27..39].iter().all(u8::is_ascii_hexdigit)
        && !value.bytes().any(|byte| byte.is_ascii_uppercase());

    if !valid {
        return Err(TypedV2Error::Validation(
            "work_item_id must match wi_ followed by a lowercase UUIDv4".to_owned(),
        ));
    }
    Ok(())
}

/// Validate the canonical lowercase `owner/repository` identifier.
pub fn validate_repository(value: &str) -> Result<(), TypedV2Error> {
    let mut parts = value.split('/');
    let owner = parts.next().unwrap_or_default();
    let repository = parts.next().unwrap_or_default();

    let valid_part = |part: &str, allow_dot_underscore: bool| {
        !part.is_empty()
            && part.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || byte == b'-'
                    || (allow_dot_underscore && (byte == b'.' || byte == b'_'))
            })
            && part
                .as_bytes()
                .first()
                .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    };

    if parts.next().is_some() || !valid_part(owner, false) || !valid_part(repository, true) {
        return Err(TypedV2Error::Validation(
            "repository must be canonical lowercase owner/repository".to_owned(),
        ));
    }
    Ok(())
}

fn validate_nonempty(value: &str, field: &str) -> Result<(), TypedV2Error> {
    if value.trim().is_empty() {
        return Err(TypedV2Error::Validation(format!(
            "{field} must not be empty"
        )));
    }
    Ok(())
}

fn validate_timestamp(value: &str, field: &str) -> Result<(), TypedV2Error> {
    DateTime::parse_from_rfc3339(value)
        .map_err(|error| TypedV2Error::Validation(format!("{field} must be RFC3339: {error}")))?;
    Ok(())
}

fn validate_full_sha(value: &str, field: &str) -> Result<(), TypedV2Error> {
    if !matches!(value.len(), 40 | 64)
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(TypedV2Error::Validation(format!(
            "{field} must be a full lowercase hexadecimal commit SHA"
        )));
    }
    Ok(())
}

fn object_field<'a>(
    object: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a Value, TypedV2Error> {
    object
        .get(field)
        .ok_or_else(|| TypedV2Error::Validation(format!("payload missing field {field}")))
}

fn string_field(object: &Map<String, Value>, field: &str) -> Result<String, TypedV2Error> {
    let value = object_field(object, field)?;
    let text = value.as_str().ok_or_else(|| {
        TypedV2Error::Validation(format!("payload field {field} must be a string"))
    })?;
    validate_nonempty(text, field)?;
    Ok(text.to_owned())
}

fn nullable_string_field(object: &Map<String, Value>, field: &str) -> Result<(), TypedV2Error> {
    let value = object_field(object, field)?;
    if !value.is_null() && value.as_str().is_none() {
        return Err(TypedV2Error::Validation(format!(
            "payload field {field} must be a string or null"
        )));
    }
    Ok(())
}

fn enum_field(
    object: &Map<String, Value>,
    field: &str,
    allowed: &[&str],
) -> Result<(), TypedV2Error> {
    let value = string_field(object, field)?;
    if !allowed.contains(&value.as_str()) {
        return Err(TypedV2Error::Validation(format!(
            "payload field {field} has unsupported value {value}"
        )));
    }
    Ok(())
}

fn unique_string_array(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Vec<String>, TypedV2Error> {
    let values = object_field(object, field)?.as_array().ok_or_else(|| {
        TypedV2Error::Validation(format!("payload field {field} must be an array"))
    })?;
    let mut seen = BTreeSet::new();
    let mut result = Vec::with_capacity(values.len());

    for value in values {
        let text = value.as_str().ok_or_else(|| {
            TypedV2Error::Validation(format!("payload field {field} must contain only strings"))
        })?;
        validate_nonempty(text, field)?;
        if !seen.insert(text.to_owned()) {
            return Err(TypedV2Error::Validation(format!(
                "payload field {field} contains duplicate identifier {text}"
            )));
        }
        result.push(text.to_owned());
    }
    Ok(result)
}

fn validate_payload(kind: TypedV2Kind, payload: &Value) -> Result<(), TypedV2Error> {
    let object = payload
        .as_object()
        .ok_or_else(|| TypedV2Error::Validation("payload must be a JSON object".to_owned()))?;
    let expected = kind.payload_fields();

    for key in object.keys() {
        if !expected.contains(&key.as_str()) {
            return Err(TypedV2Error::Validation(format!(
                "unknown {} payload field: {key}",
                kind.as_str()
            )));
        }
    }
    for field in expected {
        object_field(object, field)?;
    }

    match kind {
        TypedV2Kind::Invariant => {
            string_field(object, "invariant_id")?;
            string_field(object, "statement")?;
            enum_field(object, "severity", &["mandatory", "advisory"])?;
            enum_field(object, "authority", &["owner", "architecture_owner"])?;
            enum_field(object, "status", &["active", "superseded", "revoked"])?;
            nullable_string_field(object, "supersedes")?;
        }
        TypedV2Kind::Ruling => {
            string_field(object, "ruling_id")?;
            string_field(object, "subject")?;
            string_field(object, "decision")?;
            string_field(object, "rationale")?;
            enum_field(object, "authority", &["owner", "architecture_owner"])?;
            enum_field(object, "status", &["active", "superseded", "revoked"])?;
            nullable_string_field(object, "supersedes")?;
        }
        TypedV2Kind::OpenFinding => {
            string_field(object, "finding_id")?;
            enum_field(object, "severity", &["BLOCKER", "MAJOR", "MINOR"])?;
            string_field(object, "description")?;
            enum_field(object, "status", &["open", "closed", "reopened"])?;
            validate_full_sha(
                &string_field(object, "first_discovered_head_sha")?,
                "first_discovered_head_sha",
            )?;
            validate_timestamp(
                &string_field(object, "first_discovered_at")?,
                "first_discovered_at",
            )?;
            for field in [
                "closed_at",
                "closed_validation_head_sha",
                "closure_anchor_id",
            ] {
                nullable_string_field(object, field)?;
            }
            unique_string_array(object, "related_attempt_ids")?;
            unique_string_array(object, "related_anchor_ids")?;
            if string_field(object, "status")? == "closed" {
                for field in [
                    "closed_at",
                    "closed_validation_head_sha",
                    "closure_anchor_id",
                ] {
                    let value = object_field(object, field)?;
                    if value.is_null() {
                        return Err(TypedV2Error::Validation(format!(
                            "closed finding requires {field}"
                        )));
                    }
                }
                let closed_at = string_field(object, "closed_at")?;
                validate_timestamp(&closed_at, "closed_at")?;
                validate_full_sha(
                    &string_field(object, "closed_validation_head_sha")?,
                    "closed_validation_head_sha",
                )?;
            }
        }
        TypedV2Kind::AttemptRecord => {
            string_field(object, "attempt_id")?;
            let round = object_field(object, "round")?
                .as_u64()
                .filter(|round| *round > 0)
                .ok_or_else(|| {
                    TypedV2Error::Validation("round must be a positive integer".to_owned())
                })?;
            let _ = round;
            enum_field(
                object,
                "actor_role",
                &["coordinator", "implementer", "reviewer"],
            )?;
            for field in ["base_sha", "head_sha"] {
                let value = object_field(object, field)?;
                if !value.is_null() {
                    let sha = value.as_str().ok_or_else(|| {
                        TypedV2Error::Validation(format!("{field} must be a full SHA or null"))
                    })?;
                    validate_full_sha(sha, field)?;
                }
            }
            enum_field(
                object,
                "outcome",
                &["succeeded", "failed", "abandoned", "incomplete"],
            )?;
            validate_timestamp(&string_field(object, "started_at")?, "started_at")?;
            let finished = object_field(object, "finished_at")?;
            if !finished.is_null() {
                let finished_text = finished.as_str().ok_or_else(|| {
                    TypedV2Error::Validation(
                        "finished_at must be an RFC3339 string or null".to_owned(),
                    )
                })?;
                validate_timestamp(finished_text, "finished_at")?;
                let started = DateTime::parse_from_rfc3339(&string_field(object, "started_at")?)
                    .map_err(|error| TypedV2Error::Validation(error.to_string()))?;
                let ended = DateTime::parse_from_rfc3339(finished_text)
                    .map_err(|error| TypedV2Error::Validation(error.to_string()))?;
                if ended < started {
                    return Err(TypedV2Error::Validation(
                        "finished_at must not precede started_at".to_owned(),
                    ));
                }
            }
            for fingerprint in unique_string_array(object, "error_fingerprints")? {
                validate_sha256(&fingerprint, "error_fingerprints")?;
            }
            unique_string_array(object, "affected_finding_ids")?;
            unique_string_array(object, "execution_anchor_ids")?;
            string_field(object, "summary")?;
        }
        TypedV2Kind::AntiPattern => {
            string_field(object, "anti_pattern_id")?;
            string_field(object, "pattern_key")?;
            string_field(object, "description")?;
            for fingerprint in unique_string_array(object, "error_fingerprints")? {
                validate_sha256(&fingerprint, "error_fingerprints")?;
            }
            unique_string_array(object, "origin_attempt_ids")?;
            enum_field(object, "status", &["active", "retired"])?;
            string_field(object, "recommended_avoidance")?;
        }
        TypedV2Kind::ExactAnchor => {
            string_field(object, "anchor_id")?;
            let repo = string_field(object, "repo")?;
            validate_repository(&repo)?;
            let pr = object_field(object, "pr")?;
            if !pr.is_null() && pr.as_u64().is_none_or(|number| number == 0) {
                return Err(TypedV2Error::Validation(
                    "pr must be a positive integer or null".to_owned(),
                ));
            }
            validate_full_sha(&string_field(object, "base_sha")?, "base_sha")?;
            validate_full_sha(&string_field(object, "head_sha")?, "head_sha")?;
            enum_field(
                object,
                "ci_state",
                &["passed", "failed", "pending", "cancelled", "unknown"],
            )?;
            string_field(object, "tool_name")?;
            validate_sha256(
                &string_field(object, "tool_output_digest")?,
                "tool_output_digest",
            )?;
            nullable_string_field(object, "error_fingerprint")?;
            let fingerprint = object_field(object, "error_fingerprint")?;
            if let Some(value) = fingerprint.as_str() {
                validate_sha256(value, "error_fingerprint")?;
            }
            validate_timestamp(&string_field(object, "issued_at")?, "issued_at")?;
            string_field(object, "issuer")?;
        }
        TypedV2Kind::FrozenSpec => {
            string_field(object, "spec_id")?;
            let version = object_field(object, "version")?
                .as_u64()
                .filter(|version| *version > 0)
                .ok_or_else(|| {
                    TypedV2Error::Validation("version must be a positive integer".to_owned())
                })?;
            let _ = version;
            string_field(object, "content")?;
            validate_sha256(&string_field(object, "content_hash")?, "content_hash")?;
            validate_timestamp(&string_field(object, "frozen_at")?, "frozen_at")?;
            string_field(object, "authority")?;
        }
        TypedV2Kind::DeterministicCheckOutput => {
            string_field(object, "check_id")?;
            string_field(object, "anchor_id")?;
            string_field(object, "check_name")?;
            string_field(object, "status")?;
            validate_sha256(&string_field(object, "output_digest")?, "output_digest")?;
            string_field(object, "summary")?;
            validate_timestamp(&string_field(object, "executed_at")?, "executed_at")?;
        }
    }

    Ok(())
}

/// Validate the complete Store request before any database write.
pub fn validate_store_request(request: &TypedV2StoreRequest) -> Result<(), TypedV2Error> {
    validate_nonempty(&request.request_id, "request_id")?;
    if request.request_id.trim() != request.request_id {
        return Err(TypedV2Error::Validation(
            "request_id must not contain surrounding whitespace".to_owned(),
        ));
    }
    validate_work_item_id(&request.scope.work_item_id)?;
    validate_repository(&request.scope.repository)?;

    if request.memory.schema_version != 1 {
        return Err(TypedV2Error::Validation(
            "schema_version must be 1".to_owned(),
        ));
    }
    validate_sha256(&request.memory.content_hash, "content_hash")?;
    validate_nonempty(&request.memory.created_by.actor_id, "created_by.actor_id")?;
    validate_nonempty(&request.memory.created_by.role, "created_by.role")?;
    validate_nonempty(
        &request.memory.created_by.session_id,
        "created_by.session_id",
    )?;
    validate_nonempty(
        &request.memory.provenance.source_type,
        "provenance.source_type",
    )?;
    validate_nonempty(&request.memory.provenance.source_id, "provenance.source_id")?;
    validate_timestamp(
        &request.memory.provenance.captured_at,
        "provenance.captured_at",
    )?;
    validate_payload(request.memory.kind, &request.memory.payload)?;

    let calculated = calculate_content_hash(&request.scope.work_item_id, &request.memory)?;
    if calculated != request.memory.content_hash {
        return Err(TypedV2Error::Validation(
            "content_hash does not match canonical typed-memory content".to_owned(),
        ));
    }
    Ok(())
}

/// Compute the canonical content hash for the Store memory.
pub fn calculate_content_hash(
    work_item_id: &str,
    memory: &TypedV2StoreMemory,
) -> Result<String, TypedV2Error> {
    let value = serde_json::json!({
        "work_item_id": work_item_id,
        "kind": memory.kind,
        "schema_version": memory.schema_version,
        "created_by": memory.created_by,
        "provenance": memory.provenance,
        "verification_status": memory.verification_status,
        "payload": memory.payload,
    });
    Ok(sha256_hex(&canonical_jcs(&value)?))
}

/// Compute the scope key from the exact `{work_item_id, repository}` object.
pub fn calculate_scope_key(scope: &TypedV2Scope) -> Result<String, TypedV2Error> {
    validate_work_item_id(&scope.work_item_id)?;
    validate_repository(&scope.repository)?;
    Ok(sha256_hex(&canonical_jcs(scope)?))
}

/// Compute the request digest from the exact contract v0.2 Store request.
pub fn calculate_request_digest(request: &TypedV2StoreRequest) -> Result<String, TypedV2Error> {
    let value = serde_json::json!({
        "contract_version": "0.2",
        "operation": "store",
        "request_id": request.request_id,
        "scope": request.scope,
        "memory": request.memory,
    });
    Ok(sha256_hex(&canonical_jcs(&value)?))
}

fn timestamp_text(timestamp: DateTime<Utc>) -> String {
    timestamp.to_rfc3339_opts(SecondsFormat::Millis, true)
}

async fn load_memory(
    connection: &mut SqliteConnection,
    memory_id: &str,
) -> Result<TypedV2Envelope, TypedV2Error> {
    let row = sqlx::query(
        r#"
        SELECT memory_id, work_item_id, kind, schema_version, content_hash,
               created_at, created_by_json, provenance_json,
               verification_status, payload_json
        FROM typed_memories
        WHERE memory_id = ?
        "#,
    )
    .bind(memory_id)
    .fetch_optional(connection)
    .await?
    .ok_or_else(|| TypedV2Error::NotFound(memory_id.to_owned()))?;

    let id_text: String = row.try_get("memory_id")?;
    let id = Uuid::parse_str(&id_text)
        .map_err(|error| TypedV2Error::CorruptRecord(format!("memory_id: {error}")))?;
    if id.get_version_num() != 4 || id.hyphenated().to_string() != id_text {
        return Err(TypedV2Error::CorruptRecord(
            "memory_id is not a canonical UUIDv4".to_owned(),
        ));
    }

    let kind_text: String = row.try_get("kind")?;
    let kind = match kind_text.as_str() {
        "invariant" => TypedV2Kind::Invariant,
        "ruling" => TypedV2Kind::Ruling,
        "open_finding" => TypedV2Kind::OpenFinding,
        "attempt_record" => TypedV2Kind::AttemptRecord,
        "anti_pattern" => TypedV2Kind::AntiPattern,
        "exact_anchor" => TypedV2Kind::ExactAnchor,
        "frozen_spec" => TypedV2Kind::FrozenSpec,
        "deterministic_check_output" => TypedV2Kind::DeterministicCheckOutput,
        _ => {
            return Err(TypedV2Error::CorruptRecord(format!(
                "unknown kind {kind_text}"
            )))
        }
    };

    let status_text: String = row.try_get("verification_status")?;
    let verification_status = match status_text.as_str() {
        "unverified" => TypedV2VerificationStatus::Unverified,
        "verified" => TypedV2VerificationStatus::Verified,
        "rejected" => TypedV2VerificationStatus::Rejected,
        _ => {
            return Err(TypedV2Error::CorruptRecord(format!(
                "unknown verification_status {status_text}"
            )))
        }
    };

    let created_at_text: String = row.try_get("created_at")?;
    let created_at = DateTime::parse_from_rfc3339(&created_at_text)
        .map_err(|error| TypedV2Error::CorruptRecord(format!("created_at: {error}")))?
        .with_timezone(&Utc);
    let created_by_json: String = row.try_get("created_by_json")?;
    let provenance_json: String = row.try_get("provenance_json")?;
    let payload_json: String = row.try_get("payload_json")?;

    let envelope = TypedV2Envelope {
        memory_id: id,
        work_item_id: row.try_get("work_item_id")?,
        kind,
        schema_version: row.try_get("schema_version")?,
        content_hash: row.try_get("content_hash")?,
        created_at,
        created_by: serde_json::from_str(&created_by_json)?,
        provenance: serde_json::from_str(&provenance_json)?,
        verification_status,
        payload: serde_json::from_str(&payload_json)?,
    };

    validate_sha256(&envelope.content_hash, "stored content_hash")
        .map_err(|error| TypedV2Error::CorruptRecord(error.to_string()))?;
    if envelope.schema_version != 1 {
        return Err(TypedV2Error::CorruptRecord(
            "unsupported stored schema_version".to_owned(),
        ));
    }
    validate_payload(envelope.kind, &envelope.payload)
        .map_err(|error| TypedV2Error::CorruptRecord(error.to_string()))?;

    Ok(envelope)
}

async fn load_receipt(
    connection: &mut SqliteConnection,
    request_id: &str,
) -> Result<Option<TypedV2Receipt>, TypedV2Error> {
    let row = sqlx::query(
        r#"
        SELECT request_id, request_digest, scope_key, memory_id, created_at
        FROM store_receipts
        WHERE request_id = ?
        "#,
    )
    .bind(request_id)
    .fetch_optional(connection)
    .await?;

    row.map(|row| {
        let memory_id_text: String = row.try_get("memory_id")?;
        let memory_id = Uuid::parse_str(&memory_id_text)
            .map_err(|error| TypedV2Error::CorruptRecord(format!("receipt memory_id: {error}")))?;
        let created_at_text: String = row.try_get("created_at")?;
        let created_at = DateTime::parse_from_rfc3339(&created_at_text)
            .map_err(|error| TypedV2Error::CorruptRecord(format!("receipt created_at: {error}")))?
            .with_timezone(&Utc);

        Ok(TypedV2Receipt {
            request_id: row.try_get("request_id")?,
            request_digest: row.try_get("request_digest")?,
            scope_key: row.try_get("scope_key")?,
            memory_id,
            created_at,
        })
    })
    .transpose()
}

async fn insert_memory(
    connection: &mut SqliteConnection,
    memory: &TypedV2Envelope,
) -> Result<(), TypedV2Error> {
    sqlx::query(
        r#"
        INSERT INTO typed_memories (
            memory_id, work_item_id, kind, schema_version, content_hash,
            created_at, created_by_json, provenance_json,
            verification_status, payload_json
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(memory.memory_id.to_string())
    .bind(&memory.work_item_id)
    .bind(memory.kind.as_str())
    .bind(memory.schema_version)
    .bind(&memory.content_hash)
    .bind(timestamp_text(memory.created_at))
    .bind(serde_json::to_string(&memory.created_by)?)
    .bind(serde_json::to_string(&memory.provenance)?)
    .bind(memory.verification_status.as_str())
    .bind(serde_json::to_string(&memory.payload)?)
    .execute(connection)
    .await?;

    Ok(())
}

async fn insert_receipt(
    connection: &mut SqliteConnection,
    receipt: &TypedV2Receipt,
) -> Result<(), TypedV2Error> {
    sqlx::query(
        r#"
        INSERT INTO store_receipts (
            request_id, request_digest, scope_key, memory_id, created_at
        ) VALUES (?, ?, ?, ?, ?)
        "#,
    )
    .bind(&receipt.request_id)
    .bind(&receipt.request_digest)
    .bind(&receipt.scope_key)
    .bind(receipt.memory_id.to_string())
    .bind(timestamp_text(receipt.created_at))
    .execute(connection)
    .await?;

    Ok(())
}

impl SqliteStorage {
    /// Store one v0.2 typed record and its durable idempotency receipt.
    ///
    /// A replay with the same request_id, request_digest, and scope_key
    /// returns the original receipt and envelope without allocating a UUID
    /// or modifying either row. A changed digest or scope is rejected.
    pub async fn store_typed_v2(
        &self,
        request: TypedV2StoreRequest,
    ) -> Result<TypedV2StoreResult, TypedV2Error> {
        validate_store_request(&request)?;

        let request_digest = calculate_request_digest(&request)?;
        let scope_key = calculate_scope_key(&request.scope)?;
        let mut connection = self.pool().acquire().await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;

        let operation = async {
            if let Some(existing) = load_receipt(&mut connection, &request.request_id).await? {
                if existing.request_digest != request_digest || existing.scope_key != scope_key {
                    return Err(TypedV2Error::IdempotencyConflict(
                        request.request_id.clone(),
                    ));
                }
                let memory = load_memory(&mut connection, &existing.memory_id.to_string()).await?;
                return Ok(TypedV2StoreResult {
                    memory,
                    receipt: existing,
                });
            }

            let now = DateTime::<Utc>::from_timestamp_millis(Utc::now().timestamp_millis())
                .expect("current timestamp must be representable");
            let memory_id = Uuid::new_v4();
            let memory = TypedV2Envelope {
                memory_id,
                work_item_id: request.scope.work_item_id.clone(),
                kind: request.memory.kind,
                schema_version: request.memory.schema_version,
                content_hash: request.memory.content_hash,
                created_at: now,
                created_by: request.memory.created_by,
                provenance: request.memory.provenance,
                verification_status: request.memory.verification_status,
                payload: request.memory.payload,
            };
            let receipt = TypedV2Receipt {
                request_id: request.request_id,
                request_digest,
                scope_key,
                memory_id,
                created_at: now,
            };

            insert_memory(&mut connection, &memory).await?;
            insert_receipt(&mut connection, &receipt).await?;

            Ok(TypedV2StoreResult { memory, receipt })
        }
        .await;

        match operation {
            Ok(result) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(result)
            }
            Err(error) => {
                let rollback = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                match rollback {
                    Ok(_) => Err(error),
                    Err(rollback_error) => Err(TypedV2Error::Database(rollback_error)),
                }
            }
        }
    }

    /// Retrieve a v0.2 typed envelope by its globally unique memory_id.
    pub async fn get_typed_v2(&self, memory_id: Uuid) -> Result<TypedV2Envelope, TypedV2Error> {
        let mut connection = self.pool().acquire().await?;
        load_memory(&mut connection, &memory_id.to_string()).await
    }

    /// Retrieve v0.2 records by work-item scope and optional typed dimensions.
    ///
    /// This query never reads the v0.1 `memories` table.
    pub async fn query_typed_v2(
        &self,
        query: TypedV2Query,
    ) -> Result<Vec<TypedV2Envelope>, TypedV2Error> {
        validate_work_item_id(&query.work_item_id)?;
        if matches!(query.limit, Some(0)) {
            return Err(TypedV2Error::Validation(
                "limit must be a positive integer".to_owned(),
            ));
        }

        let mut sql = String::from(
            r#"
            SELECT memory_id, work_item_id, kind, schema_version, content_hash,
                   created_at, created_by_json, provenance_json,
                   verification_status, payload_json
            FROM typed_memories
            WHERE work_item_id = ?
            "#,
        );

        if query.kind.is_some() {
            sql.push_str(" AND kind = ?");
        }
        if query.verification_status.is_some() {
            sql.push_str(" AND verification_status = ?");
        }
        sql.push_str(" ORDER BY created_at DESC, memory_id ASC LIMIT ?");

        let mut statement = sqlx::query(&sql).bind(&query.work_item_id);
        if let Some(kind) = query.kind {
            statement = statement.bind(kind.as_str());
        }
        if let Some(status) = query.verification_status {
            statement = statement.bind(status.as_str());
        }
        statement = statement.bind(i64::from(query.limit.unwrap_or(100)));

        let mut connection = self.pool().acquire().await?;
        let rows = statement.fetch_all(&mut *connection).await?;
        let mut result = Vec::with_capacity(rows.len());

        for row in rows {
            let memory_id: String = row.try_get("memory_id")?;
            result.push(load_memory(&mut connection, &memory_id).await?);
        }

        Ok(result)
    }

    /// Retrieve a durable v0.2 Store receipt by request_id.
    pub async fn get_typed_v2_receipt(
        &self,
        request_id: &str,
    ) -> Result<Option<TypedV2Receipt>, TypedV2Error> {
        validate_nonempty(request_id, "request_id")?;
        let mut connection = self.pool().acquire().await?;
        load_receipt(&mut connection, request_id).await
    }
}
