use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

use ai_memory_adapter::adapter::typed::{self, TypedMemoryInput};
use serde_json::{json, Value};
use uuid::Uuid;

const WI: &str = "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const REPO: &str = "oahcom/ai-memory-adapter";
const HEAD_SHA: &str = "0000000000000000000000000000000000000000";

struct TemporaryFiles {
    paths: Vec<PathBuf>,
}

impl TemporaryFiles {
    fn new() -> Self {
        Self { paths: Vec::new() }
    }

    fn create(&mut self, suffix: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("ma-v02-store-{}-{suffix}", Uuid::new_v4()));
        self.paths.push(path.clone());
        path
    }
}

impl Drop for TemporaryFiles {
    fn drop(&mut self) {
        for path in &self.paths {
            let _ = std::fs::remove_file(path);
            let _ = std::fs::remove_file(format!("{}-wal", path.display()));
            let _ = std::fs::remove_file(format!("{}-shm", path.display()));
        }
    }
}

fn open_finding_payload(finding_id: &str) -> Value {
    json!({
        "finding_id": finding_id,
        "severity": "MAJOR",
        "description": "closure gap in the loop driver",
        "status": "open",
        "first_discovered_head_sha": HEAD_SHA,
        "first_discovered_at": "2026-11-30T10:00:00Z",
        "closed_at": null,
        "closed_validation_head_sha": null,
        "closure_anchor_id": null,
        "related_attempt_ids": [],
        "related_anchor_ids": []
    })
}

fn memory(finding_id: &str) -> Value {
    let mut memory = json!({
        "kind": "open_finding",
        "schema_version": 1,
        "content_hash": "0".repeat(64),
        "created_by": {"session_id": "s001", "role": "implementer"},
        "provenance": {"source_id": "work-item"},
        "verification_status": "unverified",
        "payload": open_finding_payload(finding_id)
    });

    let input: TypedMemoryInput =
        serde_json::from_value(memory.clone()).expect("fixture must deserialize");
    memory["content_hash"] = json!(typed::content_hash(WI, &input).expect("hash"));
    memory
}

fn store_request(request_id: &str, finding_id: &str) -> Value {
    json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "operation": "store",
        "scope": {"work_item_id": WI, "repository": REPO},
        "memory": memory(finding_id)
    })
}

fn invoke(request: &Value) -> Value {
    let mut files = TemporaryFiles::new();
    let db = files.create("database.sqlite3");

    let mut child = Command::new(env!("CARGO_BIN_EXE_memory-stdio"))
        .arg("--db")
        .arg(&db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("binary must start");

    child
        .stdin
        .as_mut()
        .expect("stdin must be piped")
        .write_all(format!("{request}\n").as_bytes())
        .expect("request must be writable");
    drop(child.stdin.take());

    let output = child.wait_with_output().expect("binary must exit");
    assert!(
        output.status.success(),
        "memory-stdio must report protocol errors on stdout: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    serde_json::from_slice(&output.stdout).expect("stdout must contain JSON")
}

#[test]
fn v02_store_accepts_top_level_scope_and_memory() {
    let response = invoke(&store_request("req-v02-store", "F-1"));

    assert_eq!(response["ok"], Value::Bool(true), "{response}");
    assert_eq!(response["contract_version"], "0.2");
    assert_eq!(response["request_id"], "req-v02-store");
    assert_eq!(response["result"]["request_id"], "req-v02-store");
    assert!(response["result"]["memory_id"].as_str().is_some());
    assert_eq!(
        response["result"]["request_digest"].as_str().map(str::len),
        Some(64)
    );
    assert_eq!(
        response["result"]["scope_key"].as_str().map(str::len),
        Some(64)
    );
    assert_eq!(
        response["result"]["content_hash"].as_str().map(str::len),
        Some(64)
    );
}

#[test]
fn v02_store_rejects_payload_wrapper() {
    let mut request = store_request("req-v02-wrapper", "F-1");
    let memory = request["memory"].take();
    let scope = request["scope"].take();
    request["payload"] = json!({"scope": scope, "memory": memory});

    let response = invoke(&request);

    assert_eq!(response["ok"], Value::Bool(false), "{response}");
    assert_eq!(response["error"]["code"], "INVALID_REQUEST");
}

#[test]
fn v01_rejects_top_level_scope_and_memory() {
    let mut request = store_request("req-v01-downgrade", "F-1");
    request["contract_version"] = json!("0.1");

    let response = invoke(&request);

    assert_eq!(response["ok"], Value::Bool(false), "{response}");
    assert_eq!(response["error"]["code"], "INVALID_REQUEST");
    assert_eq!(response["contract_version"], "0.1");
}

#[test]
fn v02_replay_returns_the_original_memory_id() {
    // One database, two identical requests.
    let mut files = TemporaryFiles::new();
    let db = files.create("database.sqlite3");
    let request = store_request("req-v02-replay", "F-1");

    let run = || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_memory-stdio"))
            .arg("--db")
            .arg(&db)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("binary must start");
        child
            .stdin
            .as_mut()
            .expect("stdin must be piped")
            .write_all(format!("{request}\n").as_bytes())
            .expect("request must be writable");
        drop(child.stdin.take());
        let output = child.wait_with_output().expect("binary must exit");
        serde_json::from_slice::<Value>(&output.stdout).expect("stdout must contain JSON")
    };

    let first = run();
    let second = run();

    assert_eq!(first["ok"], Value::Bool(true), "{first}");
    assert_eq!(second["ok"], Value::Bool(true), "{second}");
    assert_eq!(first["result"]["memory_id"], second["result"]["memory_id"]);
    assert_eq!(
        first["result"]["request_digest"],
        second["result"]["request_digest"]
    );
}

#[test]
fn v02_conflicting_digest_for_the_same_request_id_is_rejected() {
    let mut files = TemporaryFiles::new();
    let db = files.create("database.sqlite3");

    let run = |request: &Value| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_memory-stdio"))
            .arg("--db")
            .arg(&db)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("binary must start");
        child
            .stdin
            .as_mut()
            .expect("stdin must be piped")
            .write_all(format!("{request}\n").as_bytes())
            .expect("request must be writable");
        drop(child.stdin.take());
        let output = child.wait_with_output().expect("binary must exit");
        serde_json::from_slice::<Value>(&output.stdout).expect("stdout must contain JSON")
    };

    let first = run(&store_request("req-v02-conflict", "F-1"));
    let second = run(&store_request("req-v02-conflict", "F-2"));

    assert_eq!(first["ok"], Value::Bool(true), "{first}");
    assert_eq!(second["ok"], Value::Bool(false), "{second}");
    assert_eq!(second["error"]["code"], "IDEMPOTENCY_CONFLICT");
}

#[test]
fn v02_retrieve_is_an_invalid_operation() {
    let request = json!({
        "contract_version": "0.2",
        "request_id": "req-v02-retrieve",
        "operation": "retrieve",
        "scope": {"work_item_id": WI, "repository": REPO}
    });

    let response = invoke(&request);

    assert_eq!(response["ok"], Value::Bool(false), "{response}");
    assert_eq!(response["error"]["code"], "INVALID_OPERATION");
    assert_eq!(response["contract_version"], "0.2");
}

#[test]
fn v02_store_rejects_a_malformed_scope() {
    let mut request = store_request("req-v02-scope", "F-1");
    request["scope"] = json!({"work_item_id": WI});

    let response = invoke(&request);

    assert_eq!(response["ok"], Value::Bool(false), "{response}");
    assert_eq!(response["error"]["code"], "INVALID_SCOPE");
}
