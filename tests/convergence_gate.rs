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

    // A later observation may report more failures. V2-CONV-20 requires
    // preserving that observation rather than rejecting the trajectory.
    events[0]["ci_failures"] = json!([{"name": "CI-A"}]);
    events[1]["ci_failures"] = json!([
        {"name": "CI-A"},
        {"name": "CI-B"}
    ]);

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

    let fingerprint = "a".repeat(64);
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
    first["error_fingerprints"] = json!([fingerprint]);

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

    second["error_fingerprints"] = json!(["a".repeat(64)]);

    events.push(second);

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 1);
    assert_eq!(
        output.trim(),
        "GATE: VERDICT=VIOLATION code=FINGERPRINT_REPEAT_REQUIRES_STRATEGY_CHANGE"
    );
}

// New regression tests. The original seven integration tests above remain unchanged.

fn minor_finding(path: &str, code: &str) -> Value {
    json!({
        "severity": "MINOR",
        "code": code,
        "path": path
    })
}

fn add_freeze(fixture: &Fixture, events: &mut Vec<Value>, frozen: Vec<Value>, round: u64) {
    let mut entering = event(
        fixture,
        "INDEPENDENT_REVIEW",
        "BOUNDED_FIX",
        round,
        frozen.clone(),
    );
    entering["frozen_findings"] = json!(frozen);
    entering["frozen_findings_sha256"] = json!(ai_memory_adapter::convergence::findings_hash(
        entering["frozen_findings"].as_array().unwrap()
    )
    .unwrap());
    events.push(entering);
}

fn add_repair_cycle(
    fixture: &Fixture,
    events: &mut Vec<Value>,
    round: u64,
    findings: Vec<Value>,
    ci_failures: Vec<Value>,
) {
    let mut implement = event(
        fixture,
        "BOUNDED_FIX",
        "IMPLEMENTING",
        round,
        findings.clone(),
    );
    implement["ci_failures"] = json!(ci_failures);
    events.push(implement);

    let mut verify = event(
        fixture,
        "IMPLEMENTING",
        "CI_VERIFYING",
        round,
        findings.clone(),
    );
    verify["ci_failures"] = json!(ci_failures);
    events.push(verify);

    let mut review = event(
        fixture,
        "CI_VERIFYING",
        "INDEPENDENT_REVIEW",
        round,
        findings,
    );
    review["ci_failures"] = json!(ci_failures);
    events.push(review);
}

#[test]
fn minor_finding_expansion_requires_new_work_item() {
    let fixture = Fixture::new();
    let mut events = initial_events(&fixture);

    let frozen = vec![minor_finding("src/a.rs", "M001")];
    add_freeze(&fixture, &mut events, frozen.clone(), 1);

    let mut implement = event(&fixture, "BOUNDED_FIX", "IMPLEMENTING", 1, frozen.clone());
    implement["new_findings"] = json!([minor_finding("src/b.rs", "M002")]);
    events.push(implement);

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 1);
    assert_eq!(
        output.trim(),
        concat!(
            "GATE: ACTION=OPEN_NEW_WORK_ITEM\n",
            "GATE: VERDICT=VIOLATION code=NEW_FINDING_REQUIRES_NEW_WORK_ITEM"
        )
    );
}

#[test]
fn repair_preserves_frozen_set_and_decreases_vector_to_pass() {
    let fixture = Fixture::new();
    let mut events = initial_events(&fixture);

    let frozen = vec![
        finding("src/a.rs"),
        json!({
            "severity": "MAJOR",
            "code": "M001",
            "path": "src/b.rs"
        }),
    ];
    add_freeze(&fixture, &mut events, frozen.clone(), 1);

    add_repair_cycle(&fixture, &mut events, 1, vec![finding("src/a.rs")], vec![]);

    let mut second = event(&fixture, "INDEPENDENT_REVIEW", "MERGE_GATED", 1, vec![]);
    second["changed_paths"] = json!(["src/a.rs", "src/b.rs"]);
    events.push(second);

    events.push(event(&fixture, "MERGE_GATED", "MERGED", 1, vec![]));

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 0);
    assert_eq!(output.trim(), "GATE: VERDICT=PASS code=OK");
}

#[test]
fn three_consecutive_stagnant_reviews_emit_strategy_action() {
    let fixture = Fixture::new();
    let mut events = initial_events(&fixture);

    let ci_failure = json!({"name": "CI", "conclusion": "failure"});
    let frozen = vec![finding("src/a.rs")];

    let mut entering = event(
        &fixture,
        "INDEPENDENT_REVIEW",
        "BOUNDED_FIX",
        1,
        frozen.clone(),
    );
    entering["frozen_findings"] = json!(frozen.clone());
    entering["frozen_findings_sha256"] = json!(sha256(b"BLOCKER|B001|src/a.rs"));
    entering["ci_failures"] = json!([ci_failure.clone()]);
    events.push(entering);

    // Three subsequent independent-review observations retain the same V.
    for round in 1..=3 {
        let mut implement = event(
            &fixture,
            "BOUNDED_FIX",
            "IMPLEMENTING",
            round,
            vec![finding("src/a.rs")],
        );
        implement["ci_failures"] = json!([ci_failure.clone()]);
        events.push(implement);

        let mut verify = event(
            &fixture,
            "IMPLEMENTING",
            "CI_VERIFYING",
            round,
            vec![finding("src/a.rs")],
        );
        verify["ci_failures"] = json!([ci_failure.clone()]);
        events.push(verify);

        let mut review = event(
            &fixture,
            "CI_VERIFYING",
            "INDEPENDENT_REVIEW",
            round,
            vec![finding("src/a.rs")],
        );
        review["ci_failures"] = json!([ci_failure.clone()]);
        events.push(review);

        if round < 3 {
            let mut next = event(
                &fixture,
                "INDEPENDENT_REVIEW",
                "BOUNDED_FIX",
                round + 1,
                vec![finding("src/a.rs")],
            );
            next["ci_failures"] = json!([ci_failure.clone()]);
            events.push(next);
        }
    }

    let mut merge_gate = event(&fixture, "INDEPENDENT_REVIEW", "MERGE_GATED", 3, vec![]);
    merge_gate["ci_failures"] = json!([]);
    events.push(merge_gate);

    events.push(event(&fixture, "MERGE_GATED", "MERGED", 3, vec![]));

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 1);
    assert_eq!(
        output.trim(),
        concat!(
            "GATE: ACTION=CHANGE_STRATEGY\n",
            "GATE: VERDICT=VIOLATION code=CONTROL_ACTION_REQUIRED"
        )
    );
}

#[test]
fn new_regression_evidence_is_a_violation() {
    let fixture = Fixture::new();
    let mut events = initial_events(&fixture);

    let frozen = vec![finding("src/a.rs")];
    add_freeze(&fixture, &mut events, frozen.clone(), 1);

    let mut implement = event(&fixture, "BOUNDED_FIX", "IMPLEMENTING", 1, frozen.clone());
    implement["regressions"] = json!([{
        "severity": "MAJOR",
        "code": "REGRESSION-1",
        "path": "src/a.rs"
    }]);
    events.push(implement);

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 1);
    assert_eq!(
        output.trim(),
        "GATE: VERDICT=VIOLATION code=NEW_REGRESSION_DETECTED"
    );
}

#[test]
fn strictly_decreasing_vector_reaches_pass() {
    let fixture = Fixture::new();
    let mut events = initial_events(&fixture);

    let frozen = vec![
        finding("src/a.rs"),
        json!({
            "severity": "MAJOR",
            "code": "M001",
            "path": "src/b.rs"
        }),
    ];
    add_freeze(&fixture, &mut events, frozen, 1);

    let first_ci = json!({"name": "CI", "conclusion": "failure"});
    events.last_mut().unwrap()["ci_failures"] = json!([first_ci.clone()]);

    let mut implement = event(
        &fixture,
        "BOUNDED_FIX",
        "IMPLEMENTING",
        1,
        vec![finding("src/a.rs")],
    );
    implement["ci_failures"] = json!([first_ci.clone()]);
    events.push(implement);

    let mut verify = event(
        &fixture,
        "IMPLEMENTING",
        "CI_VERIFYING",
        1,
        vec![finding("src/a.rs")],
    );
    verify["ci_failures"] = json!([first_ci.clone()]);
    events.push(verify);

    let mut review = event(
        &fixture,
        "CI_VERIFYING",
        "INDEPENDENT_REVIEW",
        1,
        vec![finding("src/a.rs")],
    );
    review["ci_failures"] = json!([first_ci]);
    events.push(review);

    let mut merge_gate = event(&fixture, "INDEPENDENT_REVIEW", "MERGE_GATED", 1, vec![]);
    merge_gate["ci_failures"] = json!([]);
    events.push(merge_gate);

    events.push(event(&fixture, "MERGE_GATED", "MERGED", 1, vec![]));

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 0);
    assert_eq!(output.trim(), "GATE: VERDICT=PASS code=OK");
}

#[test]
fn frozen_findings_replacement_on_later_round_is_rejected() {
    let fixture = Fixture::new();
    let mut events = initial_events(&fixture);

    let frozen = vec![finding("src/a.rs")];
    add_freeze(&fixture, &mut events, frozen.clone(), 1);

    add_repair_cycle(&fixture, &mut events, 1, frozen.clone(), vec![]);

    let replacement = vec![finding("src/b.rs")];
    let mut second_freeze = event(
        &fixture,
        "INDEPENDENT_REVIEW",
        "BOUNDED_FIX",
        2,
        replacement.clone(),
    );
    second_freeze["frozen_findings"] = json!(replacement.clone());
    second_freeze["frozen_findings_sha256"] = json!(sha256(b"BLOCKER|B001|src/b.rs"));
    events.push(second_freeze);

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 1);
    assert_eq!(
        output.trim(),
        "GATE: VERDICT=VIOLATION code=FROZEN_FINDINGS_REPLACED"
    );
}

#[test]
fn fingerprint_rejects_prefixed_digest() {
    let fixture = Fixture::new();
    let mut events = initial_events(&fixture);
    events[0]["error_fingerprints"] = json!([
        "failure-fingerprint-v1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    ]);

    fixture.save(&document(events));

    let (code, output) = fixture.run();

    assert_eq!(code, 1);
    assert_eq!(
        output.trim(),
        "GATE: VERDICT=VIOLATION code=FINGERPRINT_INVALID"
    );
}
