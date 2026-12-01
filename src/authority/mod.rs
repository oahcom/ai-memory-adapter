//! WI-03 authority-record validation and OpenFinding lifecycle derivation.
//!
//! This module deliberately fails closed for owner-authority writes. The
//! currently available MA capability and SO-MCP publication-receipt APIs do
//! not prove that the request presenter is an owner authorized to issue or
//! supersede an Invariant or Ruling. Do not weaken this boundary by trusting
//! caller-supplied `created_by`, `authority`, or `principal_id` fields.

use serde_json::Value;
use thiserror::Error;

use crate::storage::{TypedMemoryEnvelope, TypedStoreRequest};

pub const FINDING_LIFECYCLE_SCHEMA: &str = "wi-03-finding-lifecycle/v1";
pub const FINDING_LIFECYCLE_SUBJECT_PREFIX: &str = "open_finding:";
pub const FINDING_LIFECYCLE_SUBJECT_SUFFIX: &str = ":lifecycle";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingLifecycleState {
    Open,
    Closed,
}

impl FindingLifecycleState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FindingLifecycleEvent {
    pub memory_id: String,
    pub created_at: String,
    pub ruling_id: String,
    pub finding_id: String,
    pub state: FindingLifecycleState,
    pub evidence: Value,
    pub supersedes_memory_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedFindingLifecycle {
    pub finding_id: String,
    pub state: FindingLifecycleState,
    pub latest_memory_id: Option<String>,
    pub event_count: usize,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AuthorityError {
    #[error("WI03_AUTHORITY_UNAVAILABLE: owner-authorized authority writes are disabled")]
    OwnerAuthorityUnavailable,

    #[error("WI03_INVALID_LIFECYCLE: {0}")]
    InvalidLifecycle(String),

    #[error("WI03_INVALID_AUTHORITY_RECORD: {0}")]
    InvalidAuthorityRecord(String),
}

/// Storage-boundary policy for records whose contract requires owner authority.
///
/// No currently exposed trust artifact authorizes these writes:
/// - `Capability` authenticates a signed claim, not the request presenter.
/// - `VerifiedAuthorityReceipt` is scoped to SO-MCP publication authority.
/// - `created_by.role` and payload `authority` are caller-supplied data.
///
/// This function must be called by `SqliteStorage::store_typed_memory` before
/// any persistence operation. It intentionally rejects these writes until an
/// SO authority-record authorization contract is implemented.
pub fn validate_store_request(request: &TypedStoreRequest) -> Result<(), AuthorityError> {
    let kind = request.memory.kind.as_str();
    let payload = &request.memory.payload;

    match kind {
        "invariant" | "ruling" => {
            return Err(AuthorityError::OwnerAuthorityUnavailable);
        }
        "frozen_spec" => {
            // FrozenSpec creation is also restricted to an authorized SO
            // operation by the supplied contract. WI-03 has no such receipt.
            return Err(AuthorityError::OwnerAuthorityUnavailable);
        }
        "open_finding" => {
            let status = payload
                .get("status")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AuthorityError::InvalidAuthorityRecord(
                        "OpenFinding.status must be a string".into(),
                    )
                })?;

            // The original finding is an immutable discovery record. Closure
            // and reopening are represented by separate append-only Rulings.
            if status != "open" {
                return Err(AuthorityError::InvalidAuthorityRecord(
                    "OpenFinding must be stored initially as open; lifecycle transitions are append-only Rulings".into(),
                ));
            }

            for field in [
                "closed_at",
                "closed_validation_head_sha",
                "closure_anchor_id",
            ] {
                if !payload.get(field).is_some_and(Value::is_null) {
                    return Err(AuthorityError::InvalidAuthorityRecord(format!(
                        "initial OpenFinding.{field} must be null"
                    )));
                }
            }
        }
        "attempt_record" => {
            if request.memory.verification_status == "verified" {
                return Err(AuthorityError::InvalidAuthorityRecord(
                    "AttemptRecord cannot be stored as verified without a separately validated execution-plane anchor".into(),
                ));
            }
        }
        "anti_pattern" | "exact_anchor" | "deterministic_check_output" => {}
        _ => {
            return Err(AuthorityError::InvalidAuthorityRecord(format!(
                "unsupported WI-03 storage kind {kind:?}"
            )));
        }
    }

    Ok(())
}

/// Construct the canonical subject used to locate lifecycle Rulings.
pub fn finding_lifecycle_subject(finding_id: &str) -> String {
    format!("{FINDING_LIFECYCLE_SUBJECT_PREFIX}{finding_id}{FINDING_LIFECYCLE_SUBJECT_SUFFIX}")
}

/// Parse a lifecycle Ruling.
///
/// The Ruling payload's `rationale` is a JSON string with exact fields:
/// `schema`, `finding_id`, `event`, `evidence`, `supersedes_memory_id`.
///
/// The ordinary Ruling `supersedes` field points to the preceding Ruling's
/// `ruling_id`; `supersedes_memory_id` binds the event chain to the preceding
/// persisted envelope's `memory_id`.
pub fn parse_finding_lifecycle_event(
    envelope: &TypedMemoryEnvelope,
    finding_id: &str,
) -> Result<FindingLifecycleEvent, AuthorityError> {
    if envelope.kind != "ruling" {
        return Err(AuthorityError::InvalidLifecycle(
            "lifecycle event must be a Ruling".into(),
        ));
    }

    let payload = envelope.payload.as_object().ok_or_else(|| {
        AuthorityError::InvalidLifecycle("Ruling payload must be an object".into())
    })?;

    let expected_subject = finding_lifecycle_subject(finding_id);
    if payload.get("subject").and_then(Value::as_str) != Some(expected_subject.as_str()) {
        return Err(AuthorityError::InvalidLifecycle(
            "Ruling subject does not identify this finding lifecycle".into(),
        ));
    }

    let ruling_id = payload
        .get("ruling_id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| AuthorityError::InvalidLifecycle("Ruling.ruling_id is missing".into()))?
        .to_owned();

    let decision = payload
        .get("decision")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            AuthorityError::InvalidLifecycle("Ruling.decision must be a string".into())
        })?;

    let rationale = payload
        .get("rationale")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            AuthorityError::InvalidLifecycle("Ruling.rationale must be a JSON string".into())
        })?;

    let rationale: Value = serde_json::from_str(rationale).map_err(|_| {
        AuthorityError::InvalidLifecycle("Ruling.rationale is not valid JSON".into())
    })?;

    let object = rationale.as_object().ok_or_else(|| {
        AuthorityError::InvalidLifecycle("lifecycle rationale must be an object".into())
    })?;

    const REQUIRED: [&str; 5] = [
        "schema",
        "finding_id",
        "event",
        "evidence",
        "supersedes_memory_id",
    ];

    if object.len() != REQUIRED.len() || REQUIRED.iter().any(|key| !object.contains_key(*key)) {
        return Err(AuthorityError::InvalidLifecycle(
            "lifecycle rationale has missing or unknown fields".into(),
        ));
    }

    if object.get("schema").and_then(Value::as_str) != Some(FINDING_LIFECYCLE_SCHEMA) {
        return Err(AuthorityError::InvalidLifecycle(
            "unsupported lifecycle schema".into(),
        ));
    }

    if object.get("finding_id").and_then(Value::as_str) != Some(finding_id) {
        return Err(AuthorityError::InvalidLifecycle(
            "lifecycle rationale finding_id does not match".into(),
        ));
    }

    let event = object.get("event").and_then(Value::as_str).ok_or_else(|| {
        AuthorityError::InvalidLifecycle("lifecycle event must be a string".into())
    })?;

    let (expected_decision, state) = match event {
        "closed" => ("finding.close", FindingLifecycleState::Closed),
        "reopened" => ("finding.reopen", FindingLifecycleState::Open),
        _ => {
            return Err(AuthorityError::InvalidLifecycle(
                "event must be closed or reopened".into(),
            ))
        }
    };

    if decision != expected_decision {
        return Err(AuthorityError::InvalidLifecycle(
            "decision does not match lifecycle event".into(),
        ));
    }

    let evidence = object
        .get("evidence")
        .cloned()
        .ok_or_else(|| AuthorityError::InvalidLifecycle("lifecycle evidence is missing".into()))?;

    validate_lifecycle_evidence(event, &evidence)?;

    let supersedes_memory_id = match object.get("supersedes_memory_id") {
        Some(Value::Null) => None,
        Some(Value::String(value)) if !value.trim().is_empty() => Some(value.clone()),
        _ => {
            return Err(AuthorityError::InvalidLifecycle(
                "supersedes_memory_id must be a non-empty string or null".into(),
            ))
        }
    };

    Ok(FindingLifecycleEvent {
        memory_id: envelope.memory_id.clone(),
        created_at: envelope.created_at.clone(),
        ruling_id,
        finding_id: finding_id.to_owned(),
        state,
        evidence,
        supersedes_memory_id,
    })
}

fn validate_lifecycle_evidence(event: &str, evidence: &Value) -> Result<(), AuthorityError> {
    let evidence = evidence
        .as_object()
        .ok_or_else(|| AuthorityError::InvalidLifecycle("evidence must be an object".into()))?;

    match event {
        "closed" => {
            let closed_at = evidence
                .get("closed_at")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AuthorityError::InvalidLifecycle("close evidence requires closed_at".into())
                })?;

            validate_utc_timestamp(closed_at, "closed_at")?;

            let head_sha = evidence
                .get("closed_validation_head_sha")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AuthorityError::InvalidLifecycle(
                        "close evidence requires closed_validation_head_sha".into(),
                    )
                })?;

            if head_sha.len() != 40 || !head_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(AuthorityError::InvalidLifecycle(
                    "closed_validation_head_sha must be a full Git SHA".into(),
                ));
            }

            let anchor_id = evidence
                .get("closure_anchor_id")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AuthorityError::InvalidLifecycle(
                        "close evidence requires closure_anchor_id".into(),
                    )
                })?;

            if !is_lower_hex_digest(anchor_id) {
                return Err(AuthorityError::InvalidLifecycle(
                    "closure_anchor_id must be lowercase SHA-256".into(),
                ));
            }
        }
        "reopened" => {
            let reopened_at = evidence
                .get("reopened_at")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AuthorityError::InvalidLifecycle("reopen evidence requires reopened_at".into())
                })?;

            validate_utc_timestamp(reopened_at, "reopened_at")?;

            if evidence
                .get("reason")
                .and_then(Value::as_str)
                .is_none_or(|reason| reason.trim().is_empty())
            {
                return Err(AuthorityError::InvalidLifecycle(
                    "reopen evidence requires a non-empty reason".into(),
                ));
            }
        }
        _ => {
            return Err(AuthorityError::InvalidLifecycle(
                "unsupported lifecycle event".into(),
            ))
        }
    }

    Ok(())
}

fn validate_utc_timestamp(value: &str, field: &str) -> Result<(), AuthorityError> {
    let parsed = chrono::DateTime::parse_from_rfc3339(value)
        .map_err(|_| AuthorityError::InvalidLifecycle(format!("{field} must be RFC3339")))?;

    if parsed.offset().local_minus_utc() != 0 {
        return Err(AuthorityError::InvalidLifecycle(format!(
            "{field} must be UTC"
        )));
    }

    Ok(())
}

fn is_lower_hex_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Derive current lifecycle state from the complete set of candidate lifecycle
/// Rulings. The caller must fetch all Rulings for this WorkItem and repository,
/// then pass the results here. This function sorts by `(created_at, memory_id)`
/// and validates the append-only predecessor chain.
///
/// The initial state is `open`. Invalid events fail the derivation; they are
/// never silently skipped.
pub fn derive_finding_lifecycle(
    finding_id: &str,
    envelopes: &[TypedMemoryEnvelope],
) -> Result<DerivedFindingLifecycle, AuthorityError> {
    let subject = finding_lifecycle_subject(finding_id);

    let mut candidates = envelopes
        .iter()
        .filter(|envelope| {
            envelope.kind == "ruling"
                && envelope.payload.get("subject").and_then(Value::as_str) == Some(subject.as_str())
        })
        .collect::<Vec<_>>();

    candidates.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.memory_id.cmp(&right.memory_id))
    });

    let mut state = FindingLifecycleState::Open;
    let mut previous_memory_id: Option<String> = None;
    let mut previous_ruling_id: Option<String> = None;
    let mut event_count = 0usize;

    for envelope in candidates {
        let event = parse_finding_lifecycle_event(envelope, finding_id)?;

        if event.supersedes_memory_id != previous_memory_id {
            return Err(AuthorityError::InvalidLifecycle(
                "supersedes_memory_id does not identify the preceding lifecycle event".into(),
            ));
        }

        let payload_supersedes = envelope
            .payload
            .get("supersedes")
            .and_then(Value::as_str)
            .map(str::to_owned);

        if payload_supersedes != previous_ruling_id {
            return Err(AuthorityError::InvalidLifecycle(
                "Ruling.supersedes does not identify the preceding lifecycle Ruling".into(),
            ));
        }

        match (state, event.state) {
            (FindingLifecycleState::Open, FindingLifecycleState::Closed) => {}
            (FindingLifecycleState::Closed, FindingLifecycleState::Open) => {}
            _ => {
                return Err(AuthorityError::InvalidLifecycle(
                    "lifecycle event is not a valid transition from the current state".into(),
                ))
            }
        }

        state = event.state;
        previous_memory_id = Some(event.memory_id);
        previous_ruling_id = Some(event.ruling_id);
        event_count += 1;
    }

    Ok(DerivedFindingLifecycle {
        finding_id: finding_id.to_owned(),
        state,
        latest_memory_id: previous_memory_id,
        event_count,
    })
}
