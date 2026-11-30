use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

use serde_json::{json, Value};
use uuid::Uuid;

const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";
const WI_A: &str = "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const WI_B: &str = "wi_bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

const WORKER_SIGNATURE: &str = "071c446dd2b7e70369aa9ca909b18bbcb326e9598ccba380d433445b698466d6";

const REVIEWER_SIGNATURE: &str = "e1bac1c8dedb118bced0390176bb28a6ea6190ba0c99904f0cd463313a626665";

struct TemporaryFiles {
    paths: Vec<PathBuf>,
}

impl TemporaryFiles {
    fn new() -> Self {
        Self { paths: Vec::new() }
    }

    fn create(&mut self, suffix: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("ma-capability-{}-{suffix}", Uuid::new_v4()));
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

fn capability(role: &str) -> Value {
    let (operations, signature) = if role == "Reviewer" {
        (json!(["memory.retrieve"]), REVIEWER_SIGNATURE)
    } else {
        (json!(["memory.store", "memory.retrieve"]), WORKER_SIGNATURE)
    };

    json!({
        "capability_id": "cap-test-001",
        "role": role,
        "work_item_ids": [WI_A],
        "operations": operations,
        "expires_at": 4102444800u64,
        "max_spawn_depth": 0,
        "current_spawn_depth": 0,
        "signature": signature
    })
}

fn request(operation: &str, payload: Value, role: &str) -> Value {
    json!({
        "contract_version": "0.1",
        "request_id": "capability-test-request",
        "operation": operation,
        "payload": payload,
        "capability": capability(role)
    })
}

fn invoke(request: &Value, with_key: bool) -> Value {
    let mut files = TemporaryFiles::new();

    let db = files.create("database.sqlite3");
    let key_path = files.create("key");

    if with_key {
        std::fs::write(&key_path, KEY).expect("key file must be writable");
    }

    let mut command = Command::new(env!("CARGO_BIN_EXE_memory-stdio"));
    command
        .arg("--db")
        .arg(&db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if with_key {
        command.arg("--capability-key-file").arg(&key_path);
    }

    let mut child = command.spawn().expect("binary must start");

    let input = format!("{}\n", request);
    child
        .stdin
        .as_mut()
        .expect("stdin must be piped")
        .write_all(input.as_bytes())
        .expect("request must be writable");

    drop(child.stdin.take());

    let output = child.wait_with_output().expect("binary must exit");

    assert!(
        output.status.success(),
        "memory-stdio must return protocol errors through stdout: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    serde_json::from_slice(&output.stdout).expect("stdout must contain JSON")
}

fn assert_error(response: &Value, expected: &str) {
    assert_eq!(response["ok"], false);
    assert_eq!(response["error"]["code"], expected);
}

#[test]
fn rejects_spawn_when_session_creation_disabled() {
    let response = invoke(
        &request(
            "session.create",
            json!({
                "work_item_id": WI_A,
                "parent_session_id": "s001",
                "spawn_depth": 1
            }),
            "Worker",
        ),
        true,
    );

    assert_error(&response, "CAPABILITY_OPERATION_DENIED");
}

#[test]
fn rejects_implementer_self_review() {
    let response = invoke(
        &request(
            "verdict.submit",
            json!({
                "work_item_id": WI_A,
                "head_sha": "abcdef0123456789abcdef0123456789abcdef01",
                "verdict": "APPROVE"
            }),
            "Worker",
        ),
        true,
    );

    assert_error(&response, "VERDICT_SELF_REVIEW_DENIED");
}

#[test]
fn rejects_cross_work_item_with_session() {
    let response = invoke(
        &request(
            "retrieve",
            json!({
                "work_item_id": WI_B,
                "session_id": "s001",
                "query": "test",
                "limit": 10
            }),
            "Worker",
        ),
        true,
    );

    assert_error(&response, "CAPABILITY_SCOPE_DENIED");
}

#[test]
fn rejects_cross_work_item_without_session() {
    let response = invoke(
        &request(
            "retrieve",
            json!({
                "work_item_id": WI_B,
                "query": "test",
                "limit": 10
            }),
            "Worker",
        ),
        true,
    );

    assert_error(&response, "CAPABILITY_SCOPE_DENIED");
}

#[test]
fn rejects_reviewer_store() {
    let response = invoke(
        &request(
            "store",
            json!({
                "work_item_id": WI_A,
                "session_id": "s-reviewer",
                "content": "review result"
            }),
            "Reviewer",
        ),
        true,
    );

    assert_error(&response, "CAPABILITY_OPERATION_DENIED");
}

#[test]
fn rejects_session_merge() {
    let response = invoke(
        &request(
            "merge",
            json!({
                "work_item_id": WI_A,
                "head_sha": "abcdef0123456789abcdef0123456789abcdef01",
                "fencing_token": 42,
                "self_asserted_role": "Coordinator"
            }),
            "Worker",
        ),
        true,
    );

    assert_error(&response, "MERGE_UNAUTHORIZED");
}

#[test]
fn v01_requests_preserve_existing_behavior() {
    let mut files = TemporaryFiles::new();
    let db = files.create("legacy.sqlite3");

    let request = json!({
        "contract_version": "0.1",
        "request_id": "legacy-regression",
        "operation": "retrieve",
        "payload": {
            "work_item_id": WI_A,
            "query": "migration completed",
            "limit": 10,
            "threshold": 0.0
        }
    });

    let mut child = Command::new(env!("CARGO_BIN_EXE_memory-stdio"))
        .arg("--db")
        .arg(&db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("binary must start");

    let input = format!("{}\n", request);
    child
        .stdin
        .as_mut()
        .expect("stdin must be piped")
        .write_all(input.as_bytes())
        .expect("request must be writable");

    drop(child.stdin.take());

    let output = child.wait_with_output().expect("binary must exit");

    assert!(output.status.success());

    let response: Value = serde_json::from_slice(&output.stdout).expect("response must be JSON");

    assert_eq!(response["contract_version"], "0.1");
    assert_eq!(response["request_id"], "legacy-regression");
    assert_eq!(response["ok"], true);
    assert!(response["result"]["entries"].is_array());
    assert_eq!(response["result"]["entries_included"], 0);
}
