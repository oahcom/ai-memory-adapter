use ai_memory_adapter::convergence::sha256;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
    input: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("convergence-gate-{}-{id}", std::process::id()));

        fs::create_dir_all(&root).unwrap();

        Self {
            input: root.join("workflow.json"),
            root,
        }
    }

    fn evidence(&self, name: &str) -> Value {
        let bytes = format!("evidence:{name}").into_bytes();
        let path = self.root.join(name);
        fs::write(&path, &bytes).unwrap();

        json!({
            "path": name,
            "type": "test-evidence",
            "sha256": sha256(&bytes),
            "producer": "convergence-gate-test"
        })
    }

    fn save(&self, document: &Value) {
        fs::write(&self.input, serde_json::to_vec_pretty(document).unwrap()).unwrap();
    }

    fn run(&self) -> (i32, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_convergence-gate"))
            .arg(&self.input)
            .output()
            .unwrap();

        (
            output.status.code().unwrap_or(-1),
            String::from_utf8(output.stdout).unwrap(),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn finding(path: &str) -> Value {
    json!({
        "severity": "BLOCKER",
        "code": "B001",
        "path": path
    })
}

fn event(fixture: &Fixture, from: &str, to: &str, round: u64, findings: Vec<Value>) -> Value {
    json!({
        "from": from,
        "to": to,
        "round": round,
        "artifact": fixture.evidence("event-evidence.txt"),
        "findings": findings,
        "changed_paths": [],
        "ci_failures": [],
        "error_fingerprints": []
    })
}

fn initial_events(fixture: &Fixture) -> Vec<Value> {
    vec![
        event(fixture, "INTAKE", "SPEC_FROZEN", 0, vec![]),
        event(fixture, "SPEC_FROZEN", "IMPLEMENTING", 0, vec![]),
        event(fixture, "IMPLEMENTING", "CI_VERIFYING", 0, vec![]),
        event(fixture, "CI_VERIFYING", "INDEPENDENT_REVIEW", 0, vec![]),
    ]
}

fn document(events: Vec<Value>) -> Value {
    json!({
        "schema_version": 1,
        "events": events
    })
}

#[test]
fn legal_all_green_trajectory_passes() {
    let fixture = Fixture::new();
    let mut events = initial_events(&fixture);

    events.push(event(
        &fixture,
        "INDEPENDENT_REVIEW",
        "MERGE_GATED",
        0,
        vec![],
    ));

    events.push(event(&fixture, "MERGE_GATED", "MERGED", 0, vec![]));

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 0);
    assert_eq!(output.trim(), "GATE: VERDICT=PASS code=OK");
}

#[test]
fn incomplete_missing_sha_returns_two() {
    let fixture = Fixture::new();

    let mut events = initial_events(&fixture);
    events[0]["artifact"]
        .as_object_mut()
        .unwrap()
        .remove("sha256");

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 2);
    assert_eq!(
        output.trim(),
        "GATE: VERDICT=INCOMPLETE code=ARTIFACT_SHA256_MISSING"
    );
}

#[test]
fn incomplete_unreadable_artifact_returns_two() {
    let fixture = Fixture::new();

    let events = vec![json!({
        "from": "INTAKE",
        "to": "SPEC_FROZEN",
        "round": 0,
        "artifact": {
            "path": "missing.txt",
            "type": "test",
            "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
            "producer": "test"
        },
        "findings": [],
        "changed_paths": [],
        "ci_failures": [],
        "error_fingerprints": []
    })];

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 2);
    assert_eq!(
        output.trim(),
        "GATE: VERDICT=INCOMPLETE code=ARTIFACT_UNREADABLE"
    );
}

#[test]
fn illegal_transition_returns_one() {
    let fixture = Fixture::new();

    let events = vec![event(&fixture, "INTAKE", "MERGED", 0, vec![])];

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 1);
    assert_eq!(
        output.trim(),
        "GATE: VERDICT=VIOLATION code=FSM_ILLEGAL_TRANSITION"
    );
}

#[test]
fn frozen_scope_expansion_returns_one() {
    let fixture = Fixture::new();
    let mut events = initial_events(&fixture);

    let frozen = vec![finding("src/a.rs")];
    let frozen_hash = sha256(b"BLOCKER|B001|src/a.rs");

    let mut entering = event(
        &fixture,
        "INDEPENDENT_REVIEW",
        "BOUNDED_FIX",
        1,
        frozen.clone(),
    );

    entering["frozen_findings"] = json!(frozen);
    entering["frozen_findings_sha256"] = json!(frozen_hash);
    entering["changed_paths"] = json!(["src/outside.rs"]);

    events.push(entering);

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 1);
    assert_eq!(
        output.trim(),
        "GATE: VERDICT=VIOLATION code=FROZEN_SCOPE_EXPANSION"
    );
}

#[test]
fn fix_round_rollback_detects_oscillation() {
    let fixture = Fixture::new();
    let mut events = initial_events(&fixture);

    let frozen = vec![finding("src/a.rs")];
    let frozen_hash = sha256(b"BLOCKER|B001|src/a.rs");

    let mut first = event(
        &fixture,
        "INDEPENDENT_REVIEW",
        "BOUNDED_FIX",
        1,
        frozen.clone(),
    );

    first["frozen_findings"] = json!(frozen);
    first["frozen_findings_sha256"] = json!(frozen_hash);

    events.push(first);

    events.push(event(
        &fixture,
        "BOUNDED_FIX",
        "IMPLEMENTING",
        1,
        vec![finding("src/a.rs")],
    ));

    events.push(event(
        &fixture,
        "IMPLEMENTING",
        "CI_VERIFYING",
        1,
        vec![finding("src/a.rs")],
    ));

    events.push(event(
        &fixture,
        "CI_VERIFYING",
        "INDEPENDENT_REVIEW",
        1,
        vec![finding("src/a.rs")],
    ));

    let mut rollback = event(
        &fixture,
        "INDEPENDENT_REVIEW",
        "BOUNDED_FIX",
        1,
        vec![finding("src/a.rs")],
    );

    rollback["changed_paths"] = json!(["src/a.rs"]);
    events.push(rollback);

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 1);
    assert_eq!(
        output.trim(),
        "GATE: VERDICT=VIOLATION code=DIVERGENCE_OSCILLATION"
    );
}

#[test]
fn repeated_fingerprint_requires_strategy_change() {
    let fixture = Fixture::new();
    let mut events = initial_events(&fixture);

    let frozen = vec![finding("src/a.rs")];
    let frozen_hash = sha256(b"BLOCKER|B001|src/a.rs");

    let mut first = event(
        &fixture,
        "INDEPENDENT_REVIEW",
        "BOUNDED_FIX",
        1,
        frozen.clone(),
    );

    first["frozen_findings"] = json!(frozen);
    first["frozen_findings_sha256"] = json!(frozen_hash);
    first["error_fingerprints"] = json!(["E-001"]);

    events.push(first);

    events.push(event(
        &fixture,
        "BOUNDED_FIX",
        "IMPLEMENTING",
        1,
        vec![finding("src/a.rs")],
    ));

    events.push(event(
        &fixture,
        "IMPLEMENTING",
        "CI_VERIFYING",
        1,
        vec![finding("src/a.rs")],
    ));

    events.push(event(
        &fixture,
        "CI_VERIFYING",
        "INDEPENDENT_REVIEW",
        1,
        vec![finding("src/a.rs")],
    ));

    let mut second = event(
        &fixture,
        "INDEPENDENT_REVIEW",
        "BOUNDED_FIX",
        2,
        vec![finding("src/a.rs")],
    );

    second["error_fingerprints"] = json!(["E-001"]);

    events.push(second);

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 1);
    assert_eq!(
        output.trim(),
        "GATE: VERDICT=VIOLATION code=FINGERPRINT_REPEAT_REQUIRES_STRATEGY_CHANGE"
    );
}
