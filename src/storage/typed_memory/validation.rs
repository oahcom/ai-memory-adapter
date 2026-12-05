use super::canonical::exact_anchor_id;
use super::store::encode;
use crate::provenance::ProvenanceNode;
use serde_json::Map;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;
use std::collections::HashSet;

use super::types::*;

pub(super) fn invalid(message: impl Into<String>) -> TypedMemoryError {
    TypedMemoryError::InvalidTypedMemory(message.into())
}

pub(super) fn storage(error: impl std::fmt::Display) -> TypedMemoryError {
    TypedMemoryError::Storage(error.to_string())
}

pub(super) fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(super) fn is_hex_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn nonempty(value: &str, field: &str) -> Result<(), TypedMemoryError> {
    if value.trim().is_empty() || value.len() > MAX_TYPED_STRING_BYTES {
        return Err(invalid(format!(
            "{field} must be non-empty and at most {MAX_TYPED_STRING_BYTES} UTF-8 bytes"
        )));
    }
    Ok(())
}

pub(super) fn timestamp(value: &str, field: &str) -> Result<(), TypedMemoryError> {
    let parsed = chrono::DateTime::parse_from_rfc3339(value)
        .map_err(|_| invalid(format!("{field} must be RFC3339")))?;
    if parsed.offset().local_minus_utc() != 0 {
        return Err(invalid(format!("{field} must be UTC")));
    }
    Ok(())
}

pub(super) fn git_sha(value: &str, field: &str) -> Result<(), TypedMemoryError> {
    if value.len() != 40 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(format!(
            "{field} must be a full 40-character Git SHA"
        )));
    }
    Ok(())
}

pub(super) fn exact_keys(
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

pub(super) fn object<'a>(
    value: &'a Value,
    field: &str,
) -> Result<&'a Map<String, Value>, TypedMemoryError> {
    value
        .as_object()
        .ok_or_else(|| invalid(format!("{field} must be an object")))
}

pub(super) fn string<'a>(value: &'a Value, field: &str) -> Result<&'a str, TypedMemoryError> {
    let result = value
        .as_str()
        .ok_or_else(|| invalid(format!("{field} must be a string")))?;
    nonempty(result, field)?;
    Ok(result)
}

pub(super) fn nullable_string(value: &Value, field: &str) -> Result<(), TypedMemoryError> {
    if !value.is_null() {
        string(value, field)?;
    }
    Ok(())
}

pub(super) fn enum_string(
    value: &Value,
    field: &str,
    allowed: &[&str],
) -> Result<(), TypedMemoryError> {
    let value = string(value, field)?;
    if !allowed.contains(&value) {
        return Err(invalid(format!("{field} has unsupported value {value:?}")));
    }
    Ok(())
}

pub(super) fn string_array(
    value: &Value,
    field: &str,
    digest_items: bool,
) -> Result<(), TypedMemoryError> {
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

pub(super) fn validate_scope(scope: &TypedScope) -> Result<(), TypedMemoryError> {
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

pub(super) fn validate_envelope_metadata(memory: &StoreMemory) -> Result<(), TypedMemoryError> {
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

pub(super) fn validate_payload(
    kind: TypedMemoryKind,
    payload: &Value,
) -> Result<(), TypedMemoryError> {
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
