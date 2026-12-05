use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use uuid::Uuid;

use ai_memory_adapter::capability::{canonical_signing_bytes, Capability};

type HmacSha256 = Hmac<Sha256>;

const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";
const WI_A: &str = "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const WI_B: &str = "wi_bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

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

fn sign_capability(mut value: Value) -> Value {
    value["signature"] = json!("0".repeat(64));

    let capability: Capability =
        serde_json::from_value(value.clone()).expect("capability fixture must deserialize");
    let bytes = canonical_signing_bytes(&capability);

    let mut mac = HmacSha256::new_from_slice(KEY).expect("test key must be accepted");
    mac.update(&bytes);
    let signature = mac.finalize().into_bytes();

    let encoded = signature
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();

    value["signature"] = json!(encoded);
    value
}

fn capability(role: &str) -> Value {
    let (operations, subject) = if role == "Reviewer" {
        (json!(["memory.retrieve"]), "reviewer-001")
    } else {
        (json!(["memory.store", "memory.retrieve"]), "worker-001")
    };

    sign_capability(json!({
        "capability_id": "cap-test-001",
        "issuer": "SO",
        "audience": "ma.memory-adapter",
        "subject": subject,
        "role": role,
        "work_item_ids": [WI_A],
        "session_ids": ["s001"],
        "operations": operations,
        "expires_at": 4102444800u64,
        "max_spawn_depth": 0,
        "current_spawn_depth": 0,
        "signature": ""
    }))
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

fn invoke_with_options(request: &Value, with_key: bool, require_capability: bool) -> Value {
    let mut files = TemporaryFiles::new();

    let db = files.create("database.sqlite3");
    let key_path = files.create("key");

    if with_key {
        std::fs::write(&key_path, KEY).expect("key file must be writable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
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

    if require_capability {
        command.arg("--require-capability");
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

fn invoke(request: &Value, with_key: bool) -> Value {
    invoke_with_options(request, with_key, false)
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
                "session_id": "s001",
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

#[test]
fn rejects_missing_capability_when_required() {
    let request = json!({
        "contract_version": "0.1",
        "request_id": "missing-capability",
        "operation": "retrieve",
        "payload": {
            "work_item_id": WI_A,
            "query": "test"
        }
    });

    let response = invoke_with_options(&request, false, true);
    assert_error(&response, "CAPABILITY_MISSING");
}

#[test]
fn rejects_cross_session_store() {
    let response = invoke(
        &request(
            "store",
            json!({
                "work_item_id": WI_A,
                "session_id": "s002",
                "content": "unauthorized session"
            }),
            "Worker",
        ),
        true,
    );

    assert_error(&response, "CAPABILITY_SESSION_DENIED");
}

#[test]
fn rejects_cross_session_retrieve() {
    let response = invoke(
        &request(
            "retrieve",
            json!({
                "work_item_id": WI_A,
                "session_id": "s002",
                "query": "unauthorized session",
                "limit": 10
            }),
            "Worker",
        ),
        true,
    );

    assert_error(&response, "CAPABILITY_SESSION_DENIED");
}

#[test]
fn rejects_untrusted_issuer_and_wrong_audience() {
    let mut wrong_issuer = capability("Worker");
    wrong_issuer["issuer"] = json!("untrusted");
    wrong_issuer = sign_capability(wrong_issuer);

    let mut issuer_request = json!({
        "contract_version": "0.1",
        "request_id": "wrong-issuer",
        "operation": "retrieve",
        "payload": {
            "work_item_id": WI_A,
            "session_id": "s001",
            "query": "test"
        },
        "capability": wrong_issuer
    });

    let issuer_response = invoke(&issuer_request, true);
    assert_error(&issuer_response, "CAPABILITY_ISSUER_DENIED");

    let mut wrong_audience = capability("Worker");
    wrong_audience["audience"] = json!("other.service");
    wrong_audience = sign_capability(wrong_audience);

    issuer_request["request_id"] = json!("wrong-audience");
    issuer_request["capability"] = wrong_audience;

    let audience_response = invoke(&issuer_request, true);
    assert_error(&audience_response, "CAPABILITY_AUDIENCE_DENIED");
}

#[test]
fn rejects_uppercase_signature_encoding() {
    let mut cap = capability("Worker");
    let signature = cap["signature"]
        .as_str()
        .expect("signature must be a string")
        .to_uppercase();
    cap["signature"] = json!(signature);

    let request = json!({
        "contract_version": "0.1",
        "request_id": "uppercase-signature",
        "operation": "retrieve",
        "payload": {
            "work_item_id": WI_A,
            "session_id": "s001",
            "query": "test"
        },
        "capability": cap
    });

    let response = invoke(&request, true);
    assert_error(&response, "CAPABILITY_INVALID");
}

#[test]
fn unsupported_unknown_version_is_independent_of_key_configuration() {
    let request = json!({
        "contract_version": "0.3",
        "request_id": "unsupported-version",
        "operation": "retrieve",
        "payload": {
            "work_item_id": WI_A,
            "session_id": "s001",
            "query": "test"
        }
    });

    let response = invoke(&request, false);
    assert_error(&response, "UNSUPPORTED_VERSION");
}

#[cfg(unix)]
#[test]
fn capability_key_file_rejects_wide_mode_and_symlink_fail_closed() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let dir = std::env::temp_dir().join(format!("ma-cap-key-sec-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let db = dir.join("memory.sqlite3");

    let cap = capability("Worker");
    let req = serde_json::json!({
        "contract_version": "0.1",
        "request_id": "req-key-sec-1",
        "operation": "retrieve",
        "capability": cap,
        "payload": {
            "work_item_id": WI_A,
            "query": "test",
            "session_id": "s001",
            "limit": 5,
            "threshold": 0.1
        }
    });

    // 1. Wide 0644 key file must fail closed with CAPABILITY_KEY_UNAVAILABLE
    let wide_key = dir.join("wide.key");
    std::fs::write(&wide_key, KEY).unwrap();
    std::fs::set_permissions(&wide_key, std::fs::Permissions::from_mode(0o644)).unwrap();

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_memory-stdio"));
    cmd.args([
        "--db",
        db.to_str().unwrap(),
        "--capability-key-file",
        wide_key.to_str().unwrap(),
        "--require-capability",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{req}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let resp: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(resp["ok"], false);
    assert_eq!(resp["error"]["code"], "CAPABILITY_KEY_UNAVAILABLE");

    // 2. Symlink to 0600 key file must fail closed with CAPABILITY_KEY_UNAVAILABLE
    let good_key = dir.join("good.key");
    std::fs::write(&good_key, KEY).unwrap();
    std::fs::set_permissions(&good_key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let link_key = dir.join("link.key");
    symlink(&good_key, &link_key).unwrap();

    let mut cmd2 = Command::new(env!("CARGO_BIN_EXE_memory-stdio"));
    cmd2.args([
        "--db",
        db.to_str().unwrap(),
        "--capability-key-file",
        link_key.to_str().unwrap(),
        "--require-capability",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child2 = cmd2.spawn().unwrap();
    writeln!(child2.stdin.take().unwrap(), "{req}").unwrap();
    let out2 = child2.wait_with_output().unwrap();
    assert!(out2.status.success());
    let resp2: serde_json::Value = serde_json::from_slice(&out2.stdout).unwrap();
    assert_eq!(resp2["ok"], false);
    assert_eq!(resp2["error"]["code"], "CAPABILITY_KEY_UNAVAILABLE");

    // 3. Empty (0-byte), short (31-byte), odd hex (63-byte), and oversized (4097-byte) files must fail closed
    for (name, bytes) in [
        ("empty.key", Vec::<u8>::new()),
        ("short31.key", vec![1u8; 31]),
        ("odd63.key", vec![b'a'; 63]),
        ("oversized.key", vec![1u8; 4097]),
    ] {
        let p = dir.join(name);
        std::fs::write(&p, &bytes).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_memory-stdio"));
        c.args([
            "--db",
            db.to_str().unwrap(),
            "--capability-key-file",
            p.to_str().unwrap(),
            "--require-capability",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut ch = c.spawn().unwrap();
        writeln!(ch.stdin.take().unwrap(), "{req}").unwrap();
        let o = ch.wait_with_output().unwrap();
        assert!(o.status.success(), "case {name}");
        let r: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(r["ok"], false, "case {name}");
        assert_eq!(
            r["error"]["code"], "CAPABILITY_KEY_UNAVAILABLE",
            "case {name}"
        );
    }

    // 4. FIFO named pipe must fail closed without blocking
    let fifo_key = dir.join("pipe.key");
    let c_fifo = std::ffi::CString::new(fifo_key.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
    let mut cmd_fifo = Command::new(env!("CARGO_BIN_EXE_memory-stdio"));
    cmd_fifo
        .args([
            "--db",
            db.to_str().unwrap(),
            "--capability-key-file",
            fifo_key.to_str().unwrap(),
            "--require-capability",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch_fifo = cmd_fifo.spawn().unwrap();
    writeln!(ch_fifo.stdin.take().unwrap(), "{req}").unwrap();
    let out_fifo = ch_fifo.wait_with_output().unwrap();
    assert!(out_fifo.status.success());
    let resp_fifo: serde_json::Value = serde_json::from_slice(&out_fifo.stdout).unwrap();
    assert_eq!(resp_fifo["ok"], false);
    assert_eq!(resp_fifo["error"]["code"], "CAPABILITY_KEY_UNAVAILABLE");

    // 5. 64-char ASCII hex key file (with trailing newline) decodes identically to raw 32-byte KEY
    let hex_key_str: String = KEY.iter().map(|b| format!("{b:02x}")).collect::<String>() + "\n";
    let hex_key = dir.join("hex.key");
    std::fs::write(&hex_key, hex_key_str.as_bytes()).unwrap();
    std::fs::set_permissions(&hex_key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut cmd_hex = Command::new(env!("CARGO_BIN_EXE_memory-stdio"));
    cmd_hex
        .args([
            "--db",
            db.to_str().unwrap(),
            "--capability-key-file",
            hex_key.to_str().unwrap(),
            "--require-capability",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch_hex = cmd_hex.spawn().unwrap();
    writeln!(ch_hex.stdin.take().unwrap(), "{req}").unwrap();
    let out_hex = ch_hex.wait_with_output().unwrap();
    assert!(out_hex.status.success());
    let resp_hex: serde_json::Value = serde_json::from_slice(&out_hex.stdout).unwrap();
    assert_eq!(
        resp_hex["ok"], true,
        "hex key file should verify capability: {resp_hex}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
