//! Deterministic, role-scoped engineering context compilation.

use std::cmp::Ordering;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::adapter::{AdapterError, AdapterResult};
use crate::storage::structured::{
    MemoryRole, MemoryType, StructuredMemory, StructuredMemoryStore, StructuredPrincipal,
    MAX_STRUCTURED_RECORDS, ROLE_ISOLATION_POLICY_VERSION,
};

pub const COMPILER_VERSION: &str = "0.2.0";
pub const MAX_CONTEXT_CHARS: usize = 65_536;
pub const MAX_RESPONSE_BYTES: usize = 65_536;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompileRequest {
    pub work_item_id: String,
    pub role: MemoryRole,
    pub max_chars: usize,
    #[serde(default = "default_true")]
    pub findings_open_only: bool,
    pub include_types: Option<Vec<MemoryType>>,
    #[serde(default)]
    pub include_attempts: bool,
    #[serde(default = "default_true")]
    pub include_metadata: bool,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BudgetResult {
    pub max_chars: usize,
    pub used_chars: usize,
    pub entries_returned: usize,
    pub entries_omitted: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnchorsResult {
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub anchor_set_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompileResult {
    pub work_item_id: String,
    pub role: MemoryRole,
    pub compiler_version: String,
    pub policy_version: String,
    pub budget: BudgetResult,
    pub entries: Vec<StructuredMemory>,
    pub anchors: AnchorsResult,
    pub context_hash: String,
    pub compiled_at: String,
}

fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut keys: Vec<_> = object.keys().collect();
            keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            let mut result = Map::new();
            for key in keys {
                if !matches!(key.as_str(), "compiled_at" | "request_id") {
                    if let Some(value) = object.get(key) {
                        result.insert(key.clone(), canonical(value));
                    }
                }
            }
            Value::Object(result)
        }
        Value::Array(array) => Value::Array(array.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

fn hash_value(value: &Value) -> AdapterResult<String> {
    let bytes = serde_json::to_vec(&canonical(value)).map_err(|error| {
        AdapterError::Storage(format!("canonical serialization failed: {error}"))
    })?;
    Ok(format!("sha256:{}", hex::encode(Sha256::digest(bytes))))
}

fn validate_request(request: &CompileRequest) -> AdapterResult<()> {
    if request.work_item_id.trim().is_empty() || request.work_item_id.len() > 128 {
        return Err(AdapterError::Validation(
            "work_item_id must contain 1..=128 UTF-8 bytes".into(),
        ));
    }
    if request.max_chars > MAX_CONTEXT_CHARS {
        return Err(AdapterError::Validation(
            "max_chars must not exceed 65536".into(),
        ));
    }
    if let Some(types) = &request.include_types {
        if types.len() > 7 {
            return Err(AdapterError::Validation(
                "include_types must contain at most 7 types".into(),
            ));
        }
    }
    for sha in [&request.base_sha, &request.head_sha].into_iter().flatten() {
        if sha.len() != 40 || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(AdapterError::Validation(
                "base_sha and head_sha must be 40 hexadecimal characters".into(),
            ));
        }
    }
    Ok(())
}

fn severity_rank(value: Option<&str>) -> u8 {
    match value {
        Some("blocker") => 0,
        Some("critical") => 1,
        Some("major") => 2,
        Some("minor") => 3,
        _ => 4,
    }
}

fn status_rank(value: Option<&str>) -> u8 {
    match value {
        Some("open") => 0,
        Some("acknowledged") => 1,
        Some("resolved") => 2,
        Some("rejected") => 3,
        Some("superseded") => 4,
        _ => 5,
    }
}

fn compare_optional_time_asc(
    a: Option<chrono::DateTime<Utc>>,
    b: Option<chrono::DateTime<Utc>>,
) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn compare_optional_time_desc(
    a: Option<chrono::DateTime<Utc>>,
    b: Option<chrono::DateTime<Utc>>,
) -> Ordering {
    compare_optional_time_asc(b, a)
}

fn category(record: &StructuredMemory) -> u8 {
    match record.memory_type {
        MemoryType::Invariant => 0,
        MemoryType::Ruling => 1,
        MemoryType::Blocker => 2,
        MemoryType::Finding => 3,
        MemoryType::Anchor => 4,
        MemoryType::Attempt => 5,
        MemoryType::AntiPattern => 6,
    }
}

fn compare_records(a: &StructuredMemory, b: &StructuredMemory) -> Ordering {
    let group = category(a).cmp(&category(b));
    if group != Ordering::Equal {
        return group;
    }
    let inner = match a.memory_type {
        MemoryType::Invariant | MemoryType::Ruling => b
            .priority
            .cmp(&a.priority)
            .then_with(|| compare_optional_time_asc(a.effective_at, b.effective_at)),
        MemoryType::Blocker | MemoryType::Finding => severity_rank(a.severity.as_deref())
            .cmp(&severity_rank(b.severity.as_deref()))
            .then_with(|| status_rank(a.status.as_deref()).cmp(&status_rank(b.status.as_deref())))
            .then_with(|| a.captured_at.cmp(&b.captured_at)),
        MemoryType::Anchor => compare_optional_time_desc(a.checked_at, b.checked_at),
        MemoryType::Attempt => b.captured_at.cmp(&a.captured_at),
        MemoryType::AntiPattern => b
            .occurrence_count
            .cmp(&a.occurrence_count)
            .then_with(|| b.captured_at.cmp(&a.captured_at)),
    };
    inner.then_with(|| a.memory_id.as_bytes().cmp(b.memory_id.as_bytes()))
}

fn entry_chars(record: &StructuredMemory, include_metadata: bool) -> AdapterResult<usize> {
    let mut value =
        serde_json::to_value(record).map_err(|error| AdapterError::Storage(error.to_string()))?;
    if !include_metadata {
        if let Some(object) = value.as_object_mut() {
            object.insert("metadata".into(), Value::Object(Map::new()));
        }
    }
    let encoded = serde_json::to_string(&canonical(&value))
        .map_err(|error| AdapterError::Storage(error.to_string()))?;
    Ok(encoded.chars().count())
}

fn build_anchor_hash(entries: &[StructuredMemory]) -> AdapterResult<String> {
    let anchors: Vec<Value> = entries
        .iter()
        .filter(|entry| entry.memory_type == MemoryType::Anchor)
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()
        .map_err(|error| AdapterError::Storage(error.to_string()))?;
    hash_value(&Value::Array(anchors))
}

pub async fn compile_context(
    store: &StructuredMemoryStore,
    request: &CompileRequest,
    principal: &StructuredPrincipal,
) -> AdapterResult<CompileResult> {
    validate_request(request)?;
    principal.validate(request.role)?;

    let mut entries = store
        .load_for_role(&request.work_item_id, request.role, principal)
        .await?;
    if request.findings_open_only {
        entries.retain(|entry| {
            !matches!(entry.memory_type, MemoryType::Finding | MemoryType::Blocker)
                || matches!(entry.status.as_deref(), Some("open" | "acknowledged"))
        });
    }
    if let Some(include_types) = &request.include_types {
        entries.retain(|entry| include_types.contains(&entry.memory_type));
    }
    if request.role == MemoryRole::Reviewer {
        entries.retain(|entry| {
            !matches!(
                entry.memory_type,
                MemoryType::Attempt | MemoryType::AntiPattern
            )
        });
    } else if !request.include_attempts {
        entries.retain(|entry| {
            !matches!(
                entry.memory_type,
                MemoryType::Attempt | MemoryType::AntiPattern
            )
        });
    }
    if !request.include_metadata {
        for entry in &mut entries {
            entry.metadata = Value::Object(Map::new());
        }
    }

    entries.sort_by(compare_records);
    if entries.len() > MAX_STRUCTURED_RECORDS {
        entries.truncate(MAX_STRUCTURED_RECORDS);
    }

    let all_anchor_hash = build_anchor_hash(&entries)?;
    let mut selected = Vec::new();
    let mut used_chars = 0usize;
    let mut omitted = 0usize;

    for entry in entries {
        let required = entry_chars(&entry, request.include_metadata)?;
        if required <= request.max_chars.saturating_sub(used_chars) {
            used_chars = used_chars.saturating_add(required);
            selected.push(entry);
        } else {
            omitted += 1;
        }
    }

    let anchor_set_hash = build_anchor_hash(&selected)?;
    let anchors = AnchorsResult {
        base_sha: request.base_sha.clone(),
        head_sha: request.head_sha.clone(),
        anchor_set_hash,
    };
    let mut result = CompileResult {
        work_item_id: request.work_item_id.clone(),
        role: request.role,
        compiler_version: COMPILER_VERSION.into(),
        policy_version: ROLE_ISOLATION_POLICY_VERSION.into(),
        budget: BudgetResult {
            max_chars: request.max_chars,
            used_chars,
            entries_returned: selected.len(),
            entries_omitted: omitted,
        },
        entries: selected,
        anchors,
        context_hash: String::new(),
        compiled_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
    };

    let mut hash_input =
        serde_json::to_value(&result).map_err(|error| AdapterError::Storage(error.to_string()))?;
    if let Some(object) = hash_input.as_object_mut() {
        object.remove("context_hash");
        object.remove("compiled_at");
    }
    result.context_hash = hash_value(&hash_input)?;

    let response_size = serde_json::to_vec(&result)
        .map_err(|error| AdapterError::Storage(error.to_string()))?
        .len();
    if response_size > MAX_RESPONSE_BYTES {
        return Err(AdapterError::Validation(
            "compiled response exceeds 65536 bytes".into(),
        ));
    }
    let _ = all_anchor_hash;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_hash_ignores_compiled_at() {
        let first = serde_json::json!({"compiled_at":"one","entries":[{"content":"x"}]});
        let second = serde_json::json!({"compiled_at":"two","entries":[{"content":"x"}]});
        assert_eq!(
            hash_value(&first).expect("hash"),
            hash_value(&second).expect("hash")
        );
    }

    #[test]
    fn canonical_hash_changes_with_content() {
        let first = serde_json::json!({"entries":[{"content":"x"}]});
        let second = serde_json::json!({"entries":[{"content":"y"}]});
        assert_ne!(
            hash_value(&first).expect("hash"),
            hash_value(&second).expect("hash")
        );
    }

    #[test]
    fn compiler_version_is_explicit() {
        assert_eq!(COMPILER_VERSION, "0.2.0");
        assert_eq!(ROLE_ISOLATION_POLICY_VERSION, "reviewer-isolation-v1");
    }
}
