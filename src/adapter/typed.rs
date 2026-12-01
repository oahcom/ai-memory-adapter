//! MA v0.2 typed-memory envelope and canonical digests.

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

pub const CONTRACT_VERSION: &str = "0.2";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Invariant,
    Ruling,
    OpenFinding,
    AttemptRecord,
    AntiPattern,
    ExactAnchor,
    FrozenSpec,
    DeterministicCheckOutput,
}

impl MemoryKind {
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypedMemoryInput {
    pub kind: MemoryKind,
    pub schema_version: u32,
    pub content_hash: String,
    pub created_by: Value,
    pub provenance: Value,
    pub verification_status: Value,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypedEnvelope {
    pub memory_id: String,
    pub work_item_id: String,
    pub kind: MemoryKind,
    pub schema_version: u32,
    pub content_hash: String,
    pub created_at: String,
    pub created_by: Value,
    pub provenance: Value,
    pub verification_status: Value,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypedScope {
    pub work_item_id: String,
    pub repository: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypedStoreResult {
    pub memory_id: String,
    pub request_id: String,
    pub request_digest: String,
    pub scope_key: String,
    pub content_hash: String,
}

pub fn normalize_nfc(value: &Value) -> Result<Value, String> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(value.clone()),
        Value::String(s) => Ok(Value::String(s.nfc().collect())),
        Value::Array(items) => items
            .iter()
            .map(normalize_nfc)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(object) => {
            let mut normalized = Map::new();
            for (key, value) in object {
                let key: String = key.nfc().collect();
                if normalized.contains_key(&key) {
                    return Err("JSON object keys collide after NFC normalization".into());
                }
                normalized.insert(key, normalize_nfc(value)?);
            }
            Ok(Value::Object(normalized))
        }
    }
}

pub fn canonical_bytes(value: &Value) -> Result<Vec<u8>, String> {
    let normalized = normalize_nfc(value)?;
    serde_jcs::to_vec(&normalized).map_err(|e| format!("JCS serialization failed: {e}"))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn canonical_hash(value: &Value) -> Result<String, String> {
    Ok(sha256_hex(&canonical_bytes(value)?))
}

pub fn validate_scope(value: &Value) -> Result<TypedScope, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "scope must be a JSON object".to_owned())?;

    if object.len() != 2
        || !object.contains_key("work_item_id")
        || !object.contains_key("repository")
    {
        return Err("scope must contain exactly work_item_id and repository".into());
    }

    let work_item_id = object["work_item_id"]
        .as_str()
        .ok_or_else(|| "scope.work_item_id must be a string".to_owned())?;
    let repository = object["repository"]
        .as_str()
        .ok_or_else(|| "scope.repository must be a string".to_owned())?;

    let uuid = work_item_id
        .strip_prefix("wi_")
        .ok_or_else(|| "scope.work_item_id must match wi_<uuidv4>".to_owned())?;
    let uuid_bytes = uuid.as_bytes();
    if uuid_bytes.len() != 36
        || uuid_bytes[8] != b'-'
        || uuid_bytes[13] != b'-'
        || uuid_bytes[18] != b'-'
        || uuid_bytes[23] != b'-'
        || !uuid
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
        || Uuid::parse_str(uuid).map_or(true, |id| id.get_version_num() != 4)
    {
        return Err("scope.work_item_id must match wi_<uuidv4>".into());
    }

    let mut parts = repository.split('/');
    let owner = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or_default();
    let valid_component = |s: &str| {
        s.as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    };
    let valid_repo_char = |s: &str, allow_dot: bool| {
        !s.is_empty()
            && s.bytes().all(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || b == b'-'
                    || (allow_dot && b == b'.')
                    || (allow_dot && b == b'_')
            })
    };
    if parts.next().is_some()
        || !valid_component(owner)
        || !valid_repo_char(owner, false)
        || !valid_component(name)
        || !valid_repo_char(name, true)
    {
        return Err("scope.repository must match owner/repository using lowercase ASCII".into());
    }

    Ok(TypedScope {
        work_item_id: work_item_id.to_owned(),
        repository: repository.to_owned(),
    })
}

fn require_exact_memory_fields(value: &Value) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| "memory must be a JSON object".to_owned())?;
    const FIELDS: [&str; 7] = [
        "kind",
        "schema_version",
        "content_hash",
        "created_by",
        "provenance",
        "verification_status",
        "payload",
    ];
    if object.len() != FIELDS.len() || FIELDS.iter().any(|field| !object.contains_key(*field)) {
        return Err("memory must contain exactly the seven v0.2 request fields".into());
    }
    Ok(())
}

pub fn validate_memory(value: &Value) -> Result<TypedMemoryInput, String> {
    require_exact_memory_fields(value)?;
    let normalized = normalize_nfc(value)?;
    let memory: TypedMemoryInput = serde_json::from_value(normalized)
        .map_err(|_| "memory fields have invalid types or values".to_owned())?;

    if memory.schema_version != 1 {
        return Err("schema_version must be integer 1".into());
    }
    if memory.content_hash.len() != 64
        || !memory
            .content_hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("content_hash must be 64 lowercase hexadecimal characters".into());
    }
    if !memory.created_by.is_object()
        || !memory.provenance.is_object()
        || !memory.payload.is_object()
    {
        return Err("created_by, provenance, and payload must be JSON objects".into());
    }

    crate::adapter::typed_payload::validate_payload(memory.kind, &memory.payload)?;

    Ok(memory)
}

pub fn content_hash(work_item_id: &str, memory: &TypedMemoryInput) -> Result<String, String> {
    let value = serde_json::json!({
        "work_item_id": work_item_id,
        "kind": memory.kind,
        "schema_version": memory.schema_version,
        "created_by": memory.created_by,
        "provenance": memory.provenance,
        "verification_status": memory.verification_status,
        "payload": memory.payload,
    });
    canonical_hash(&value)
}

pub fn scope_key(scope: &TypedScope) -> Result<String, String> {
    canonical_hash(&serde_json::json!({
        "work_item_id": scope.work_item_id,
        "repository": scope.repository,
    }))
}

pub fn request_digest(
    request_id: &str,
    scope_value: &Value,
    memory_value: &Value,
) -> Result<String, String> {
    canonical_hash(&serde_json::json!({
        "contract_version": CONTRACT_VERSION,
        "operation": "store",
        "request_id": request_id,
        "scope": scope_value,
        "memory": memory_value,
    }))
}

pub fn build_envelope(
    scope: &TypedScope,
    memory: TypedMemoryInput,
) -> Result<TypedEnvelope, String> {
    let expected = content_hash(&scope.work_item_id, &memory)?;
    if expected != memory.content_hash {
        return Err("content_hash does not match the canonical memory content".into());
    }

    Ok(TypedEnvelope {
        memory_id: Uuid::new_v4().hyphenated().to_string(),
        work_item_id: scope.work_item_id.clone(),
        kind: memory.kind,
        schema_version: memory.schema_version,
        content_hash: memory.content_hash,
        created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true),
        created_by: memory.created_by,
        provenance: memory.provenance,
        verification_status: memory.verification_status,
        payload: memory.payload,
    })
}
