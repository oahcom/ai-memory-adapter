use serde_json::Map;
use serde_json::Number;
use serde_json::Value;
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

use super::types::*;
use super::validation::*;

pub(super) fn normalize_value(value: &Value) -> Result<Value, TypedMemoryError> {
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

pub(super) fn jcs_string(value: &str) -> Result<String, TypedMemoryError> {
    serde_json::to_string(value).map_err(|e| TypedMemoryError::Serialization(e.to_string()))
}

pub(super) fn restricted_jcs(value: &Value) -> Result<Vec<u8>, TypedMemoryError> {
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

pub(super) fn scope_value(scope: &TypedScope) -> Value {
    serde_json::json!({
        "work_item_id": scope.work_item_id,
        "repository": scope.repository
    })
}

pub(super) fn scope_key(scope: &TypedScope) -> Result<String, TypedMemoryError> {
    Ok(sha256(&restricted_jcs(&scope_value(scope))?))
}

pub(super) fn content_preimage(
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

pub(super) fn exact_anchor_id(payload: &Map<String, Value>) -> Result<String, TypedMemoryError> {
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

pub(super) fn identity_key(
    kind: TypedMemoryKind,
    payload: &Value,
) -> Result<String, TypedMemoryError> {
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

pub(super) fn request_digest(request: &TypedStoreRequest) -> Result<String, TypedMemoryError> {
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

pub(super) fn validate_request(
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
