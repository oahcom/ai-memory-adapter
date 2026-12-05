use super::*;
use serde_json::json;

fn sample_finding() -> EngineeringMemory {
    EngineeringMemory {
        memory_id: "fnd-001".into(),
        work_item_id: "WI-001".into(),
        schema_version: 1,
        content: "A typed finding".into(),
        status: "open".into(),
        severity: Some("major".into()),
        source_type: SourceType::ExecutionResult,
        source_id: "run-001".into(),
        author_role: AuthorRole::Reviewer,
        captured_at: "2026-11-30T06:00:00Z".into(),
        supersedes: None,
        metadata: json!({}),
        data: MemoryTypeData::Finding {
            finding_code: "FINDING_001".into(),
            related_anchors: vec![],
            resolution: None,
            resolved_by: None,
            resolved_at: None,
            rejection_evidence: None,
        },
    }
}

#[test]
fn valid_finding_validates() {
    assert!(sample_finding().validate().is_ok());
    assert!(sample_finding().validate_for_create().is_ok());
}

#[test]
fn resolved_finding_requires_evidence() {
    let mut memory = sample_finding();
    memory.status = "resolved".into();
    assert!(memory.validate().is_err());
}

#[test]
fn content_hash_excludes_memory_id_and_capture_time() {
    let first = sample_finding();
    let mut second = first.clone();
    second.memory_id = "different-id".into();
    second.captured_at = "2026-11-30T07:00:00Z".into();
    assert_eq!(
        first.content_hash().unwrap(),
        second.content_hash().unwrap()
    );
}

#[test]
fn invalid_git_sha_is_rejected() {
    let mut memory = sample_finding();
    memory.data = MemoryTypeData::Anchor {
        repo: "owner/repo".into(),
        base_sha: "bad".into(),
        head_sha: "b".repeat(40),
        pr: None,
        ci_state: "passed".into(),
        checked_at: "2026-11-30T06:00:00Z".into(),
    };
    memory.status = "stale".into();
    memory.severity = None;
    assert!(memory.validate().is_err());
}

#[test]
fn later_lifecycle_state_is_valid_but_not_a_create_state() {
    let mut memory = sample_finding();
    memory.status = "acknowledged".into();
    assert!(memory.validate().is_ok());
    assert!(memory.validate_for_create().is_err());
}
