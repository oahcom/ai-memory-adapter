//! Structural validation for the v0.2 typed-memory payload schemas.
//!
//! This module validates only constraints that can be decided from the
//! payload itself. Cross-record and execution-plane requirements fail closed
//! with an explicit "not structurally verifiable" error.

use chrono::{DateTime, FixedOffset};
use serde_json::{Map, Value};
use std::collections::HashSet;

use super::typed::MemoryKind;

type ValidationResult<T = ()> = Result<T, String>;

fn object(payload: &Value) -> ValidationResult<&Map<String, Value>> {
    payload
        .as_object()
        .ok_or_else(|| "payload must be a JSON object".to_owned())
}

fn exact_fields(payload: &Value, required: &[&str], optional: &[&str]) -> ValidationResult<()> {
    let fields = object(payload)?;

    for field in required {
        if !fields.contains_key(*field) {
            return Err(format!("payload.{field} is required"));
        }
    }

    for field in fields.keys() {
        if !required.contains(&field.as_str()) && !optional.contains(&field.as_str()) {
            return Err(format!("payload.{field} is not permitted"));
        }
    }

    Ok(())
}

fn value<'a>(payload: &'a Value, field: &str) -> ValidationResult<&'a Value> {
    object(payload)?
        .get(field)
        .ok_or_else(|| format!("payload.{field} is required"))
}

fn non_empty_string(payload: &Value, field: &str) -> ValidationResult<()> {
    match value(payload, field)?.as_str() {
        Some(text) if !text.trim().is_empty() => Ok(()),
        Some(_) => Err(format!("payload.{field} must be a non-empty string")),
        None => Err(format!("payload.{field} must be a string")),
    }
}

fn nullable_string(payload: &Value, field: &str) -> ValidationResult<()> {
    match value(payload, field)? {
        Value::Null => Ok(()),
        Value::String(text) if !text.trim().is_empty() => Ok(()),
        Value::String(_) => Err(format!(
            "payload.{field} must be null or a non-empty string"
        )),
        _ => Err(format!("payload.{field} must be null or a string")),
    }
}

fn enum_value(payload: &Value, field: &str, allowed: &[&str]) -> ValidationResult<()> {
    let actual = value(payload, field)?
        .as_str()
        .ok_or_else(|| format!("payload.{field} must be a string"))?;

    if allowed.contains(&actual) {
        Ok(())
    } else {
        Err(format!(
            "payload.{field} must be one of: {}",
            allowed.join(", ")
        ))
    }
}

fn timestamp(payload: &Value, field: &str) -> ValidationResult<DateTime<FixedOffset>> {
    let text = value(payload, field)?
        .as_str()
        .ok_or_else(|| format!("payload.{field} must be an RFC3339 timestamp"))?;

    DateTime::parse_from_rfc3339(text)
        .map_err(|_| format!("payload.{field} must be an RFC3339 timestamp"))
}

fn nullable_timestamp(
    payload: &Value,
    field: &str,
) -> ValidationResult<Option<DateTime<FixedOffset>>> {
    match value(payload, field)? {
        Value::Null => Ok(None),
        Value::String(text) => DateTime::parse_from_rfc3339(text.as_str())
            .map(Some)
            .map_err(|_| format!("payload.{field} must be null or an RFC3339 timestamp")),
        _ => Err(format!(
            "payload.{field} must be null or an RFC3339 timestamp"
        )),
    }
}

fn integer(payload: &Value, field: &str) -> ValidationResult<i64> {
    value(payload, field)?
        .as_i64()
        .ok_or_else(|| format!("payload.{field} must be an integer"))
}

fn positive_integer(payload: &Value, field: &str) -> ValidationResult<()> {
    if integer(payload, field)? > 0 {
        Ok(())
    } else {
        Err(format!("payload.{field} must be greater than zero"))
    }
}

fn nullable_positive_integer(payload: &Value, field: &str) -> ValidationResult<()> {
    match value(payload, field)? {
        Value::Null => Ok(()),
        Value::Number(number) if number.as_i64().is_some_and(|n| n > 0) => Ok(()),
        Value::Number(_) => Err(format!(
            "payload.{field} must be null or a positive integer"
        )),
        _ => Err(format!(
            "payload.{field} must be null or a positive integer"
        )),
    }
}

fn is_hex(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn full_commit_sha(payload: &Value, field: &str) -> ValidationResult<()> {
    let text = value(payload, field)?
        .as_str()
        .ok_or_else(|| format!("payload.{field} must be a full Git commit SHA"))?;

    // Git repositories may use SHA-1 or SHA-256 object identifiers.
    if (text.len() == 40 || text.len() == 64) && is_hex(text) {
        Ok(())
    } else {
        Err(format!(
            "payload.{field} must be a full 40- or 64-character Git commit SHA"
        ))
    }
}

fn nullable_commit_sha(payload: &Value, field: &str) -> ValidationResult<()> {
    match value(payload, field)? {
        Value::Null => Ok(()),
        Value::String(text) if (text.len() == 40 || text.len() == 64) && is_hex(text.as_str()) => {
            Ok(())
        }
        _ => Err(format!(
            "payload.{field} must be null or a full 40- or 64-character Git commit SHA"
        )),
    }
}

fn sha256_fingerprint(payload: &Value, field: &str) -> ValidationResult<()> {
    let text = value(payload, field)?
        .as_str()
        .ok_or_else(|| format!("payload.{field} entries must be SHA-256 fingerprints"))?;

    if text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(format!(
            "payload.{field} entries must be 64 lowercase hexadecimal characters"
        ))
    }
}

fn string_array(
    payload: &Value,
    field: &str,
    require_non_empty: bool,
    fingerprint_values: bool,
) -> ValidationResult<()> {
    let items = value(payload, field)?
        .as_array()
        .ok_or_else(|| format!("payload.{field} must be an array"))?;

    if require_non_empty && items.is_empty() {
        return Err(format!("payload.{field} must contain at least one item"));
    }

    let mut seen = HashSet::new();

    for (index, item) in items.iter().enumerate() {
        let text = item
            .as_str()
            .ok_or_else(|| format!("payload.{field}[{index}] must be a string"))?;

        if text.trim().is_empty() {
            return Err(format!(
                "payload.{field}[{index}] must be a non-empty string"
            ));
        }

        if !seen.insert(text) {
            return Err(format!("payload.{field} must contain unique values"));
        }

        if fingerprint_values {
            let temporary = serde_json::json!({ "fingerprint": text });
            sha256_fingerprint(&temporary, "fingerprint")?;
        }
    }

    Ok(())
}

fn optional_string_or_null(payload: &Value, field: &str) -> ValidationResult<()> {
    nullable_string(payload, field)
}

fn validate_invariant(payload: &Value) -> ValidationResult<()> {
    exact_fields(
        payload,
        &[
            "invariant_id",
            "statement",
            "severity",
            "authority",
            "status",
            "supersedes",
        ],
        &[],
    )?;

    non_empty_string(payload, "invariant_id")?;
    non_empty_string(payload, "statement")?;
    enum_value(payload, "severity", &["mandatory", "advisory"])?;
    enum_value(payload, "authority", &["owner", "architecture_owner"])?;
    enum_value(payload, "status", &["active", "superseded", "revoked"])?;
    optional_string_or_null(payload, "supersedes")?;

    if !value(payload, "supersedes")?.is_null() {
        return Err(
            "payload.supersedes existence in the same WorkItem is not structurally verifiable"
                .to_owned(),
        );
    }

    if value(payload, "status")?.as_str() != Some("active") {
        return Err(
            "superseded or revoked Invariant authorization and historical state are not structurally verifiable"
                .to_owned(),
        );
    }

    Ok(())
}

fn validate_ruling(payload: &Value) -> ValidationResult<()> {
    exact_fields(
        payload,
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
    )?;

    non_empty_string(payload, "ruling_id")?;
    non_empty_string(payload, "subject")?;
    non_empty_string(payload, "decision")?;
    non_empty_string(payload, "rationale")?;
    enum_value(payload, "authority", &["owner", "architecture_owner"])?;
    enum_value(payload, "status", &["active", "superseded", "revoked"])?;
    optional_string_or_null(payload, "supersedes")?;

    if !value(payload, "supersedes")?.is_null() {
        return Err(
            "payload.supersedes existence in the same WorkItem is not structurally verifiable"
                .to_owned(),
        );
    }

    if value(payload, "status")?.as_str() != Some("active") {
        return Err(
            "superseded or revoked Ruling authorization and historical state are not structurally verifiable"
                .to_owned(),
        );
    }

    Ok(())
}

fn validate_open_finding(payload: &Value) -> ValidationResult<()> {
    exact_fields(
        payload,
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
    )?;

    non_empty_string(payload, "finding_id")?;
    enum_value(payload, "severity", &["BLOCKER", "MAJOR", "MINOR"])?;
    non_empty_string(payload, "description")?;
    enum_value(payload, "status", &["open", "closed", "reopened"])?;
    full_commit_sha(payload, "first_discovered_head_sha")?;
    timestamp(payload, "first_discovered_at")?;
    nullable_timestamp(payload, "closed_at")?;
    nullable_commit_sha(payload, "closed_validation_head_sha")?;
    nullable_string(payload, "closure_anchor_id")?;
    string_array(payload, "related_attempt_ids", false, false)?;
    string_array(payload, "related_anchor_ids", false, false)?;

    if value(payload, "status")?.as_str() == Some("closed") {
        if value(payload, "closed_at")?.is_null()
            || value(payload, "closed_validation_head_sha")?.is_null()
            || value(payload, "closure_anchor_id")?.is_null()
        {
            return Err(
                "closed findings require non-null closed_at, closed_validation_head_sha, and closure_anchor_id"
                    .to_owned(),
            );
        }

        return Err(
            "closure anchor existence, WorkItem/repository ownership, and anchor head_sha equality are not structurally verifiable"
                .to_owned(),
        );
    }

    if value(payload, "status")?.as_str() == Some("reopened") {
        return Err(
            "reopened finding lifecycle events and preservation of previous closure evidence are not structurally verifiable"
                .to_owned(),
        );
    }

    Ok(())
}

fn validate_attempt_record(payload: &Value) -> ValidationResult<()> {
    exact_fields(
        payload,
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
    )?;

    non_empty_string(payload, "attempt_id")?;
    positive_integer(payload, "round")?;
    enum_value(
        payload,
        "actor_role",
        &["coordinator", "implementer", "reviewer"],
    )?;
    nullable_commit_sha(payload, "base_sha")?;
    nullable_commit_sha(payload, "head_sha")?;
    enum_value(
        payload,
        "outcome",
        &["succeeded", "failed", "abandoned", "incomplete"],
    )?;

    let started_at = timestamp(payload, "started_at")?;
    let finished_at = nullable_timestamp(payload, "finished_at")?;

    if finished_at.is_some_and(|finished| finished < started_at) {
        return Err("payload.finished_at must not precede started_at".to_owned());
    }

    string_array(payload, "error_fingerprints", false, true)?;
    string_array(payload, "affected_finding_ids", false, false)?;
    string_array(payload, "execution_anchor_ids", false, false)?;
    non_empty_string(payload, "summary")?;

    if value(payload, "outcome")?.as_str() == Some("succeeded") {
        let anchors = value(payload, "execution_anchor_ids")?
            .as_array()
            .expect("array validated above");

        if anchors.is_empty() {
            return Err(
                "a succeeded AttemptRecord requires an execution anchor before it can be verified"
                    .to_owned(),
            );
        }

        return Err(
            "execution anchor validity and execution-plane verification are not structurally verifiable"
                .to_owned(),
        );
    }

    Err(
        "AttemptRecord round association with the WorkItem convergence history is not structurally verifiable"
            .to_owned(),
    )
}

fn validate_anti_pattern(payload: &Value) -> ValidationResult<()> {
    exact_fields(
        payload,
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
    )?;

    non_empty_string(payload, "anti_pattern_id")?;
    non_empty_string(payload, "pattern_key")?;
    non_empty_string(payload, "description")?;
    string_array(payload, "error_fingerprints", false, true)?;
    string_array(payload, "origin_attempt_ids", true, false)?;
    enum_value(payload, "status", &["active", "retired"])?;
    non_empty_string(payload, "recommended_avoidance")?;

    Err(
        "origin_attempt_ids must resolve to existing failed or abandoned AttemptRecords; this is not structurally verifiable"
            .to_owned(),
    )
}

fn validate_exact_anchor(payload: &Value) -> ValidationResult<()> {
    exact_fields(
        payload,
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
    )?;

    non_empty_string(payload, "anchor_id")?;
    non_empty_string(payload, "repo")?;
    nullable_positive_integer(payload, "pr")?;
    full_commit_sha(payload, "base_sha")?;
    full_commit_sha(payload, "head_sha")?;
    enum_value(
        payload,
        "ci_state",
        &["passed", "failed", "pending", "cancelled", "unknown"],
    )?;
    non_empty_string(payload, "tool_name")?;
    sha256_fingerprint(payload, "tool_output_digest")?;
    nullable_string(payload, "error_fingerprint")?;

    if !value(payload, "error_fingerprint")?.is_null() {
        sha256_fingerprint(payload, "error_fingerprint")?;
    }

    timestamp(payload, "issued_at")?;
    non_empty_string(payload, "issuer")?;

    Err(
        "deterministic execution-plane issuance and issuer authorization are not structurally verifiable"
            .to_owned(),
    )
}

fn validate_frozen_spec(payload: &Value) -> ValidationResult<()> {
    exact_fields(
        payload,
        &[
            "spec_id",
            "version",
            "content",
            "content_hash",
            "frozen_at",
            "authority",
        ],
        &[],
    )?;

    non_empty_string(payload, "spec_id")?;
    positive_integer(payload, "version")?;
    non_empty_string(payload, "content")?;
    sha256_fingerprint(payload, "content_hash")?;
    timestamp(payload, "frozen_at")?;
    non_empty_string(payload, "authority")?;

    Err(
        "SO freeze authorization, authoritative version selection, and immutable version history are not structurally verifiable"
            .to_owned(),
    )
}

fn validate_deterministic_check_output(payload: &Value) -> ValidationResult<()> {
    exact_fields(
        payload,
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
    )?;

    non_empty_string(payload, "check_id")?;
    non_empty_string(payload, "anchor_id")?;
    non_empty_string(payload, "check_name")?;
    enum_value(
        payload,
        "status",
        &["passed", "failed", "pending", "cancelled", "unknown"],
    )?;
    sha256_fingerprint(payload, "output_digest")?;
    non_empty_string(payload, "summary")?;
    timestamp(payload, "executed_at")?;

    Err(
        "anchor existence and output_digest equality with execution evidence are not structurally verifiable"
            .to_owned(),
    )
}

/// Validate one payload against its kind-specific §4.3–§4.10 schema.
///
/// A successful result means that all payload-local structural constraints
/// were satisfied. Requirements that depend on other records or trusted
/// execution-plane evidence fail closed with an explicit error.
pub fn validate_payload(kind: MemoryKind, payload: &Value) -> Result<(), String> {
    object(payload)?;

    match kind {
        MemoryKind::Invariant => validate_invariant(payload),
        MemoryKind::Ruling => validate_ruling(payload),
        MemoryKind::OpenFinding => validate_open_finding(payload),
        MemoryKind::AttemptRecord => validate_attempt_record(payload),
        MemoryKind::AntiPattern => validate_anti_pattern(payload),
        MemoryKind::ExactAnchor => validate_exact_anchor(payload),
        MemoryKind::FrozenSpec => validate_frozen_spec(payload),
        MemoryKind::DeterministicCheckOutput => validate_deterministic_check_output(payload),
    }
}
