use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};
use sha2::Digest;

use ai_memory_adapter::convergence_intake::failure_fingerprint;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct Fixture {
    root: PathBuf,
    snapshot: PathBuf,
    output: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "convergence-intake-test-{}-{id}",
            std::process::id()
        ));
        let snapshot = root.join("snapshot");
        fs::create_dir_all(&snapshot).expect("create snapshot directory");
        Self {
            output: root.join("gate-input.json"),
            root,
            snapshot,
        }
    }

    fn write_json(&self, name: &str, value: &Value) {
        fs::write(
            self.snapshot.join(name),
            serde_json::to_vec_pretty(value).expect("serialize fixture JSON"),
        )
        .expect("write fixture JSON");
    }

    fn write_valid_snapshot(&self) {
        self.write_json(
            "pull-request.json",
            &json!({
                "repository_id": "repo-1",
                "number": 12,
                "state": "closed",
                "draft": false,
                "merged": true,
                "head_sha": "abcdef1234567890",
                "base_sha": "1234567890abcdef"
            }),
        );
        self.write_json(
            "check-runs.json",
            &json!({
                "check_runs": [{
                    "id": 10,
                    "name": "CI",
                    "status": "completed",
                    "conclusion": "success",
                    "started_at": "2026-11-30T10:00:00Z",
                    "completed_at": "2026-11-30T10:01:00Z",
                    "details_url": "https://example.invalid/check/10",
                    "head_sha": "abcdef1234567890",
                    "output": {
                        "annotations_count": 0,
                        "summary": "all checks passed"
                    }
                }]
            }),
        );
        self.write_json(
            "annotations.json",
            &json!({
                "annotations": [{
                    "check_run_id": 10,
                    "available": true,
                    "items": []
                }]
            }),
        );
        self.write_json("review-comments.json", &json!({"comments": []}));
        self.write_json(
            "reviews.json",
            &json!({
                "reviews": [{
                    "id": 1,
                    "state": "APPROVED",
                    "submitted_at": "2026-11-30T10:02:00Z",
                    "commit_id": "abcdef1234567890",
                    "body": "approved"
                }]
            }),
        );
        self.write_json("findings.json", &json!({"findings": []}));
        self.write_json("changed-paths.json", &json!({"changed_paths": []}));
        self.write_json(
            "transitions.json",
            &json!({
                "transitions": [
                    {"from":"INTAKE","to":"SPEC_FROZEN","round":1,"at":"2026-11-30T10:00:00Z","head_sha":"abcdef1234567890"},
                    {"from":"SPEC_FROZEN","to":"IMPLEMENTING","round":1,"at":"2026-11-30T10:00:01Z","head_sha":"abcdef1234567890"},
                    {"from":"IMPLEMENTING","to":"CI_VERIFYING","round":1,"at":"2026-11-30T10:00:02Z","head_sha":"abcdef1234567890"},
                    {"from":"CI_VERIFYING","to":"INDEPENDENT_REVIEW","round":1,"at":"2026-11-30T10:00:03Z","head_sha":"abcdef1234567890"},
                    {"from":"INDEPENDENT_REVIEW","to":"MERGE_GATED","round":1,"at":"2026-11-30T10:00:04Z","head_sha":"abcdef1234567890"},
                    {"from":"MERGE_GATED","to":"MERGED","round":1,"at":"2026-11-30T10:00:05Z","head_sha":"abcdef1234567890"}
                ]
            }),
        );
    }

    fn run_intake(&self) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_convergence-intake"))
            .arg("--snapshot-dir")
            .arg(&self.snapshot)
            .arg("--since")
            .arg("2026-11-30T00:00:00Z")
            .arg("--until")
            .arg("2026-11-30T23:59:59Z")
            .arg("--output")
            .arg(&self.output)
            .output()
            .expect("run convergence-intake")
    }

    fn gate_exit_code(&self) -> i32 {
        let output = Command::new(env!("CARGO_BIN_EXE_convergence-gate"))
            .arg("--input")
            .arg(&self.output)
            .output()
            .expect("run convergence-gate");
        output.status.code().unwrap_or(-1)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn write_findings(fixture: &Fixture, findings: Value) {
    fixture.write_json("findings.json", &findings);
}

fn assert_file_exists(path: &Path) {
    assert!(path.is_file(), "expected file {}", path.display());
}

#[test]
fn fingerprint_is_stable_across_rounds_and_volatile_values() {
    let first =
        "ERROR at src/lib.rs:12:4: failed after 3.2s at 2026-11-30T16:20:01Z addr=0x7ffee123abcd";
    let second =
        "ERROR at src/lib.rs:98:17: failed after 8.1s at 2026-12-01T09:10:11Z addr=0x7fffaaaa1111";
    let fingerprint = failure_fingerprint(first);

    assert_eq!(fingerprint, failure_fingerprint(second));
    assert_eq!(fingerprint.len(), 64);
    assert!(fingerprint
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
}

#[test]
fn fingerprint_matches_golden_vector() {
    let input =
        "ERROR at src/lib.rs:12:4: failed after 3.2s at 2026-11-30T16:20:01Z addr=0x7ffee123abcd";
    assert_eq!(
        failure_fingerprint(input),
        "ca755e4347fd15a29cf995215eda5f70a326544f46ba691f6c45fc6ebe5eff4f"
    );
}

#[test]
fn positive_annotation_count_without_capture_is_incomplete_and_fail_closed() {
    let fixture = Fixture::new();
    fixture.write_valid_snapshot();
    fixture.write_json(
        "check-runs.json",
        &json!({
            "check_runs": [{
                "id": 10,
                "name": "CI",
                "status": "completed",
                "conclusion": "success",
                "started_at": "2026-11-30T10:00:00Z",
                "completed_at": "2026-11-30T10:01:00Z",
                "details_url": "https://example.invalid/check/10",
                "head_sha": "abcdef1234567890",
                "output": {"annotations_count": 2, "summary": ""}
            }]
        }),
    );
    fixture.write_json("annotations.json", &json!({"annotations": []}));

    let output = fixture.run_intake();
    assert_eq!(output.status.code(), Some(2));
    let gate_input: Value =
        serde_json::from_slice(&fs::read(&fixture.output).expect("read fail-closed input"))
            .expect("parse fail-closed input");
    assert_eq!(gate_input, json!({"schema_version": 1, "events": []}));
    assert_eq!(fixture.gate_exit_code(), 2);
}

#[test]
fn bounded_fix_rejects_changed_path_outside_frozen_findings() {
    let fixture = Fixture::new();
    fixture.write_valid_snapshot();
    write_findings(
        &fixture,
        json!({
            "findings": [{
                "severity": "MAJOR",
                "code": "REVIEW-1",
                "path": "src/lib.rs"
            }]
        }),
    );
    fixture.write_json(
        "changed-paths.json",
        &json!({"changed_paths": ["src/unrelated.rs"]}),
    );
    fixture.write_json(
        "transitions.json",
        &json!({
            "transitions": [
                {"from":"INTAKE","to":"SPEC_FROZEN","round":1,"at":"2026-11-30T10:00:00Z","head_sha":"abcdef1234567890"},
                {"from":"SPEC_FROZEN","to":"IMPLEMENTING","round":1,"at":"2026-11-30T10:00:01Z","head_sha":"abcdef1234567890"},
                {"from":"IMPLEMENTING","to":"BOUNDED_FIX","round":1,"at":"2026-11-30T10:00:02Z","head_sha":"abcdef1234567890"}
            ]
        }),
    );

    let output = fixture.run_intake();
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn latest_successful_rerun_supersedes_older_failed_run() {
    let fixture = Fixture::new();
    fixture.write_valid_snapshot();
    fixture.write_json(
        "check-runs.json",
        &json!({
            "check_runs": [
                {
                    "id": 10, "name": "CI", "status": "completed", "conclusion": "failure",
                    "started_at": "2026-11-30T10:00:00Z", "completed_at": "2026-11-30T10:01:00Z",
                    "details_url": "https://example.invalid/check/10", "head_sha": "abcdef1234567890",
                    "output": {"annotations_count": 0, "summary": "failed"}
                },
                {
                    "id": 11, "name": "CI", "status": "completed", "conclusion": "success",
                    "started_at": "2026-11-30T10:02:00Z", "completed_at": "2026-11-30T10:03:00Z",
                    "details_url": "https://example.invalid/check/11", "head_sha": "abcdef1234567890",
                    "output": {"annotations_count": 0, "summary": "passed"}
                }
            ]
        }),
    );
    fixture.write_json(
        "annotations.json",
        &json!({
            "annotations": [
                {"check_run_id": 10, "available": true, "items": []},
                {"check_run_id": 11, "available": true, "items": []}
            ]
        }),
    );

    let output = fixture.run_intake();
    assert_eq!(output.status.code(), Some(0));
    let input: Value = serde_json::from_slice(&fs::read(&fixture.output).expect("read gate input"))
        .expect("parse gate input");
    assert!(input["events"][0]["ci_failures"]
        .as_array()
        .expect("ci failures array")
        .is_empty());
}

#[test]
fn transition_ties_preserve_source_array_order() {
    let fixture = Fixture::new();
    fixture.write_valid_snapshot();
    fixture.write_json(
        "transitions.json",
        &json!({
            "transitions": [
                {"from":"INTAKE","to":"SPEC_FROZEN","round":1,"at":"2026-11-30T10:00:00Z","head_sha":"abcdef1234567890"},
                {"from":"SPEC_FROZEN","to":"IMPLEMENTING","round":1,"at":"2026-11-30T10:00:00Z","head_sha":"abcdef1234567890"}
            ]
        }),
    );

    let output = fixture.run_intake();
    assert_eq!(output.status.code(), Some(0));
    let input: Value = serde_json::from_slice(&fs::read(&fixture.output).expect("read gate input"))
        .expect("parse gate input");
    let events = input["events"].as_array().expect("events array");
    assert_eq!(events[0]["from"], "INTAKE");
    assert_eq!(events[0]["to"], "SPEC_FROZEN");
    assert_eq!(events[1]["from"], "SPEC_FROZEN");
    assert_eq!(events[1]["to"], "IMPLEMENTING");
}

#[test]
fn generated_events_reference_exact_evidence_bytes() {
    let fixture = Fixture::new();
    fixture.write_valid_snapshot();

    let output = fixture.run_intake();
    assert_eq!(output.status.code(), Some(0));
    assert_file_exists(&fixture.output);

    let input: Value = serde_json::from_slice(&fs::read(&fixture.output).expect("read gate input"))
        .expect("parse gate input");
    let artifact = &input["events"][0]["artifact"];
    let evidence_path = fixture
        .root
        .join(artifact["path"].as_str().expect("artifact path string"));
    assert_file_exists(&evidence_path);
    let bytes = fs::read(evidence_path).expect("read evidence bytes");
    let digest = format!("{:x}", sha2::Sha256::digest(&bytes));
    assert_eq!(artifact["sha256"], digest);
    assert_eq!(artifact["type"], "convergence-intake-evidence-v1");
    assert_eq!(artifact["producer"], "convergence-intake-v1");
}

#[test]
fn first_freeze_binds_frozen_head_sha_to_its_transition() {
    let fixture = Fixture::new();
    fixture.write_valid_snapshot();
    fixture.write_json(
        "findings.json",
        &json!({"findings":[{"severity":"MAJOR","code":"R1","path":"src/lib.rs"}]}),
    );
    fixture.write_json(
        "changed-paths.json",
        &json!({"changed_paths":["src/lib.rs"]}),
    );
    fixture.write_json(
        "transitions.json",
        &json!({"transitions":[
            {"from":"INDEPENDENT_REVIEW","to":"BOUNDED_FIX","round":1,"at":"2026-11-30T10:00:00Z","head_sha":"freeze-head-1"},
            {"from":"BOUNDED_FIX","to":"IMPLEMENTING","round":1,"at":"2026-11-30T10:00:01Z","head_sha":"implementation-head-2"},
            {"from":"INDEPENDENT_REVIEW","to":"BOUNDED_FIX","round":2,"at":"2026-11-30T10:00:02Z","head_sha":"freeze-head-2"}
        ]}),
    );

    let output = fixture.run_intake();
    assert_eq!(output.status.code(), Some(0));
    let input: Value = serde_json::from_slice(&fs::read(&fixture.output).unwrap()).unwrap();
    let events = input["events"].as_array().unwrap();

    assert_eq!(events[0]["head_sha"], "freeze-head-1");
    assert_eq!(events[0]["frozen_head_sha"], "freeze-head-1");
    assert!(events[0].get("frozen_findings").is_some());
    assert!(events[0].get("frozen_findings_sha256").is_some());

    assert_eq!(events[1]["head_sha"], "implementation-head-2");
    assert!(events[1].get("frozen_head_sha").is_none());
    assert!(events[1].get("frozen_findings").is_none());

    assert_eq!(events[2]["head_sha"], "freeze-head-2");
    assert!(events[2].get("frozen_head_sha").is_none());
    assert!(events[2].get("frozen_findings").is_none());
}

#[test]
fn finding_statuses_are_attributed_only_to_exact_head_and_round() {
    let fixture = Fixture::new();
    fixture.write_valid_snapshot();
    fixture.write_json(
        "findings.json",
        &json!({"findings":[
            {"severity":"MAJOR","code":"R1","path":"src/lib.rs","status":"NOT_FIXED","head_sha":"head-1","round":1},
            {"severity":"MAJOR","code":"R1","path":"src/lib.rs","status":"FIXED","head_sha":"head-2","round":2},
            {"severity":"MAJOR","code":"R1","path":"src/lib.rs","status":"REGRESSED","head_sha":"unmatched-head","round":2}
        ]}),
    );
    fixture.write_json(
        "transitions.json",
        &json!({"transitions":[
            {"from":"INDEPENDENT_REVIEW","to":"BOUNDED_FIX","round":1,"at":"2026-11-30T10:00:00Z","head_sha":"head-1"},
            {"from":"BOUNDED_FIX","to":"IMPLEMENTING","round":1,"at":"2026-11-30T10:00:01Z","head_sha":"head-1"},
            {"from":"INDEPENDENT_REVIEW","to":"BOUNDED_FIX","round":2,"at":"2026-11-30T10:00:02Z","head_sha":"head-2"}
        ]}),
    );

    let output = fixture.run_intake();
    assert_eq!(output.status.code(), Some(0));
    let input: Value = serde_json::from_slice(&fs::read(&fixture.output).unwrap()).unwrap();
    let events = input["events"].as_array().unwrap();

    assert_eq!(
        events[0]["finding_statuses"],
        json!([{"identity":"MAJOR|R1|src/lib.rs","status":"NOT_FIXED"}])
    );
    assert_eq!(events[1]["finding_statuses"], json!([]));
    assert_eq!(
        events[2]["finding_statuses"],
        json!([{"identity":"MAJOR|R1|src/lib.rs","status":"FIXED"}])
    );
}

#[test]
fn changed_paths_are_emitted_only_on_first_freeze_event() {
    let fixture = Fixture::new();
    fixture.write_valid_snapshot();
    fixture.write_json(
        "findings.json",
        &json!({"findings":[{"severity":"MAJOR","code":"R1","path":"src/lib.rs"}]}),
    );
    fixture.write_json(
        "changed-paths.json",
        &json!({"changed_paths":["src/lib.rs"]}),
    );
    fixture.write_json(
        "transitions.json",
        &json!({"transitions":[
            {"from":"INDEPENDENT_REVIEW","to":"BOUNDED_FIX","round":1,"at":"2026-11-30T10:00:00Z","head_sha":"head-1"},
            {"from":"BOUNDED_FIX","to":"IMPLEMENTING","round":1,"at":"2026-11-30T10:00:01Z","head_sha":"head-1"},
            {"from":"INDEPENDENT_REVIEW","to":"BOUNDED_FIX","round":2,"at":"2026-11-30T10:00:02Z","head_sha":"head-2"}
        ]}),
    );

    let output = fixture.run_intake();
    assert_eq!(output.status.code(), Some(0));
    let input: Value = serde_json::from_slice(&fs::read(&fixture.output).unwrap()).unwrap();
    let events = input["events"].as_array().unwrap();

    assert_eq!(events[0]["changed_paths"], json!(["src/lib.rs"]));
    assert_eq!(events[1]["changed_paths"], json!([]));
    assert_eq!(events[2]["changed_paths"], json!([]));
}
