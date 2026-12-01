use ai_memory_adapter::adapter::{typed::MemoryKind, typed_payload::validate_payload};
use serde_json::{json, Value};

const SHA40: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA64: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn payload(kind: MemoryKind) -> Value {
    match kind {
        MemoryKind::Invariant => json!({
            "invariant_id": "inv-001",
            "statement": "Retrieval must enforce explicit WorkItem scope.",
            "severity": "mandatory",
            "authority": "owner",
            "status": "active",
            "supersedes": null
        }),
        MemoryKind::Ruling => json!({
            "ruling_id": "rul-001",
            "subject": "required_context_scope",
            "decision": "Reviewer context excludes implementer self-reports.",
            "rationale": "Independent review requires evidence isolation.",
            "authority": "owner",
            "status": "active",
            "supersedes": null
        }),
        MemoryKind::OpenFinding => json!({
            "finding_id": "finding-001",
            "severity": "BLOCKER",
            "description": "Cross-WorkItem retrieval is not isolated.",
            "status": "open",
            "first_discovered_head_sha": SHA40,
            "first_discovered_at": "2026-11-30T10:00:00Z",
            "closed_at": null,
            "closed_validation_head_sha": null,
            "closure_anchor_id": null,
            "related_attempt_ids": [],
            "related_anchor_ids": []
        }),
        MemoryKind::AttemptRecord => json!({
            "attempt_id": "attempt-001",
            "round": 1,
            "actor_role": "implementer",
            "base_sha": SHA40,
            "head_sha": SHA40,
            "outcome": "failed",
            "started_at": "2026-11-30T10:00:00Z",
            "finished_at": "2026-11-30T10:10:00Z",
            "error_fingerprints": [SHA64],
            "affected_finding_ids": ["finding-001"],
            "execution_anchor_ids": [],
            "summary": "The attempted repair did not pass CI."
        }),
        MemoryKind::AntiPattern => json!({
            "anti_pattern_id": "anti-001",
            "pattern_key": "migration-without-schema-validation",
            "description": "Migration changes were made without testing old databases.",
            "error_fingerprints": [SHA64],
            "origin_attempt_ids": ["attempt-001"],
            "status": "active",
            "recommended_avoidance": "Run migration compatibility tests first."
        }),
        MemoryKind::ExactAnchor => json!({
            "anchor_id": "anchor-001",
            "repo": "oahcom/ai-memory-adapter",
            "pr": 1832,
            "base_sha": SHA40,
            "head_sha": SHA40,
            "ci_state": "passed",
            "tool_name": "sandbox-executor",
            "tool_output_digest": SHA64,
            "error_fingerprint": null,
            "issued_at": "2026-11-30T10:00:00Z",
            "issuer": "execution-plane"
        }),
        MemoryKind::FrozenSpec => json!({
            "spec_id": "spec-001",
            "version": 1,
            "content": "Frozen implementation requirements.",
            "content_hash": SHA64,
            "frozen_at": "2026-11-30T10:00:00Z",
            "authority": "coordinator"
        }),
        MemoryKind::DeterministicCheckOutput => json!({
            "check_id": "check-001",
            "anchor_id": "anchor-001",
            "check_name": "cargo-test",
            "status": "passed",
            "output_digest": SHA64,
            "summary": "All tests passed.",
            "executed_at": "2026-11-30T10:00:00Z"
        }),
    }
}

fn expected_external_verification_error(kind: MemoryKind) -> bool {
    matches!(
        kind,
        MemoryKind::AttemptRecord
            | MemoryKind::AntiPattern
            | MemoryKind::ExactAnchor
            | MemoryKind::FrozenSpec
            | MemoryKind::DeterministicCheckOutput
    )
}

#[test]
fn invariant_accepts_valid_payload_and_rejects_missing_field_and_bad_enum() {
    let valid = payload(MemoryKind::Invariant);
    assert_eq!(validate_payload(MemoryKind::Invariant, &valid), Ok(()));

    let mut missing = valid.clone();
    missing.as_object_mut().unwrap().remove("statement");
    assert_eq!(
        validate_payload(MemoryKind::Invariant, &missing).unwrap_err(),
        "payload.statement is required"
    );

    let mut bad_enum = valid;
    bad_enum["severity"] = json!("critical");
    assert!(validate_payload(MemoryKind::Invariant, &bad_enum)
        .unwrap_err()
        .contains("payload.severity must be one of"));
}

#[test]
fn ruling_accepts_valid_payload_and_rejects_missing_field_and_bad_enum() {
    let valid = payload(MemoryKind::Ruling);
    assert_eq!(validate_payload(MemoryKind::Ruling, &valid), Ok(()));

    let mut missing = valid.clone();
    missing.as_object_mut().unwrap().remove("rationale");
    assert_eq!(
        validate_payload(MemoryKind::Ruling, &missing).unwrap_err(),
        "payload.rationale is required"
    );

    let mut bad_enum = valid;
    bad_enum["authority"] = json!("coordinator");
    assert!(validate_payload(MemoryKind::Ruling, &bad_enum)
        .unwrap_err()
        .contains("payload.authority must be one of"));
}

#[test]
fn open_finding_accepts_open_payload_and_rejects_invalid_closure_state() {
    let valid = payload(MemoryKind::OpenFinding);
    assert_eq!(validate_payload(MemoryKind::OpenFinding, &valid), Ok(()));

    let mut missing = valid.clone();
    missing
        .as_object_mut()
        .unwrap()
        .remove("first_discovered_at");
    assert_eq!(
        validate_payload(MemoryKind::OpenFinding, &missing).unwrap_err(),
        "payload.first_discovered_at is required"
    );

    let mut bad_enum = valid.clone();
    bad_enum["severity"] = json!("major");
    assert!(validate_payload(MemoryKind::OpenFinding, &bad_enum)
        .unwrap_err()
        .contains("payload.severity must be one of"));

    let mut inconsistent_closed = valid;
    inconsistent_closed["status"] = json!("closed");
    inconsistent_closed["closed_at"] = json!("2026-11-30T10:30:00Z");
    inconsistent_closed["closed_validation_head_sha"] = json!(SHA40);
    inconsistent_closed["closure_anchor_id"] = json!("anchor-closure");
    assert!(
        validate_payload(MemoryKind::OpenFinding, &inconsistent_closed)
            .unwrap_err()
            .contains("not structurally verifiable")
    );
}

#[test]
fn attempt_record_checks_local_shape_and_rejects_unverifiable_round_history() {
    let valid_shape = payload(MemoryKind::AttemptRecord);
    assert!(validate_payload(MemoryKind::AttemptRecord, &valid_shape)
        .unwrap_err()
        .contains("convergence history is not structurally verifiable"));

    let mut missing = valid_shape.clone();
    missing.as_object_mut().unwrap().remove("summary");
    assert_eq!(
        validate_payload(MemoryKind::AttemptRecord, &missing).unwrap_err(),
        "payload.summary is required"
    );

    let mut bad_enum = valid_shape.clone();
    bad_enum["outcome"] = json!("success");
    assert!(validate_payload(MemoryKind::AttemptRecord, &bad_enum)
        .unwrap_err()
        .contains("payload.outcome must be one of"));

    let mut bad_round = valid_shape.clone();
    bad_round["round"] = json!(0);
    assert_eq!(
        validate_payload(MemoryKind::AttemptRecord, &bad_round).unwrap_err(),
        "payload.round must be greater than zero"
    );

    let mut bad_times = valid_shape;
    bad_times["finished_at"] = json!("2026-11-30T09:59:59Z");
    assert_eq!(
        validate_payload(MemoryKind::AttemptRecord, &bad_times).unwrap_err(),
        "payload.finished_at must not precede started_at"
    );
}

#[test]
fn anti_pattern_checks_local_shape_and_rejects_unverifiable_origin_attempt() {
    let valid_shape = payload(MemoryKind::AntiPattern);
    let error = validate_payload(MemoryKind::AntiPattern, &valid_shape).unwrap_err();
    assert!(error.contains("not structurally verifiable"));

    let mut missing = valid_shape.clone();
    missing
        .as_object_mut()
        .unwrap()
        .remove("origin_attempt_ids");
    assert_eq!(
        validate_payload(MemoryKind::AntiPattern, &missing).unwrap_err(),
        "payload.origin_attempt_ids is required"
    );

    let mut empty_origins = valid_shape.clone();
    empty_origins["origin_attempt_ids"] = json!([]);
    assert_eq!(
        validate_payload(MemoryKind::AntiPattern, &empty_origins).unwrap_err(),
        "payload.origin_attempt_ids must contain at least one item"
    );

    let mut bad_enum = valid_shape;
    bad_enum["status"] = json!("deleted");
    assert!(validate_payload(MemoryKind::AntiPattern, &bad_enum)
        .unwrap_err()
        .contains("payload.status must be one of"));
}

#[test]
fn exact_anchor_checks_local_shape_and_rejects_unverifiable_issuer() {
    let valid_shape = payload(MemoryKind::ExactAnchor);
    let error = validate_payload(MemoryKind::ExactAnchor, &valid_shape).unwrap_err();
    assert!(error.contains("not structurally verifiable"));

    let mut missing = valid_shape.clone();
    missing.as_object_mut().unwrap().remove("head_sha");
    assert_eq!(
        validate_payload(MemoryKind::ExactAnchor, &missing).unwrap_err(),
        "payload.head_sha is required"
    );

    let mut bad_enum = valid_shape.clone();
    bad_enum["ci_state"] = json!("green");
    assert!(validate_payload(MemoryKind::ExactAnchor, &bad_enum)
        .unwrap_err()
        .contains("payload.ci_state must be one of"));

    let mut bad_digest = valid_shape;
    bad_digest["tool_output_digest"] = json!("not-a-digest");
    assert_eq!(
        validate_payload(MemoryKind::ExactAnchor, &bad_digest).unwrap_err(),
        "payload.tool_output_digest entries must be 64 lowercase hexadecimal characters"
    );
}

#[test]
fn frozen_spec_checks_local_shape_and_rejects_unverifiable_so_authority() {
    let valid_shape = payload(MemoryKind::FrozenSpec);
    assert!(validate_payload(MemoryKind::FrozenSpec, &valid_shape)
        .unwrap_err()
        .contains("SO freeze authorization"));

    let mut missing = valid_shape.clone();
    missing.as_object_mut().unwrap().remove("content_hash");
    assert_eq!(
        validate_payload(MemoryKind::FrozenSpec, &missing).unwrap_err(),
        "payload.content_hash is required"
    );

    let mut bad_version = valid_shape;
    bad_version["version"] = json!(0);
    assert_eq!(
        validate_payload(MemoryKind::FrozenSpec, &bad_version).unwrap_err(),
        "payload.version must be greater than zero"
    );
}

#[test]
fn deterministic_check_output_checks_local_shape_and_rejects_unverifiable_anchor() {
    let valid_shape = payload(MemoryKind::DeterministicCheckOutput);
    let error = validate_payload(MemoryKind::DeterministicCheckOutput, &valid_shape).unwrap_err();
    assert!(error.contains("not structurally verifiable"));

    let mut missing = valid_shape.clone();
    missing.as_object_mut().unwrap().remove("output_digest");
    assert_eq!(
        validate_payload(MemoryKind::DeterministicCheckOutput, &missing).unwrap_err(),
        "payload.output_digest is required"
    );

    let mut bad_enum = valid_shape.clone();
    bad_enum["status"] = json!("green");
    assert!(
        validate_payload(MemoryKind::DeterministicCheckOutput, &bad_enum)
            .unwrap_err()
            .contains("payload.status must be one of")
    );

    let mut empty_anchor = valid_shape;
    empty_anchor["anchor_id"] = json!("");
    assert_eq!(
        validate_payload(MemoryKind::DeterministicCheckOutput, &empty_anchor).unwrap_err(),
        "payload.anchor_id must be a non-empty string"
    );
}

#[test]
fn every_kind_has_a_payload_fixture() {
    let kinds = [
        MemoryKind::Invariant,
        MemoryKind::Ruling,
        MemoryKind::OpenFinding,
        MemoryKind::AttemptRecord,
        MemoryKind::AntiPattern,
        MemoryKind::ExactAnchor,
        MemoryKind::FrozenSpec,
        MemoryKind::DeterministicCheckOutput,
    ];

    for kind in kinds {
        let result = validate_payload(kind, &payload(kind));

        if expected_external_verification_error(kind) {
            assert!(
                result
                    .as_ref()
                    .is_err_and(|error| error.contains("not structurally verifiable")),
                "expected an explicit external-verification error for {}",
                kind.as_str()
            );
        } else {
            assert!(
                result.is_ok(),
                "expected local structural acceptance for {}: {:?}",
                kind.as_str(),
                result
            );
        }
    }
}
