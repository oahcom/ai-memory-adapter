use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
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
        let path = std::env::temp_dir().join(format!(
            "ma-capability-regression-{}-{suffix}",
            Uuid::new_v4()
        ));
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

struct Fixture {
    _files: TemporaryFiles,
    db_path: PathBuf,
    key_path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let mut files = TemporaryFiles::new();
        let db_path = files.create("database.sqlite3");
        let key_path = files.create("key");

        std::fs::write(&key_path, KEY).expect("test key file must be writable");

        Self {
            _files: files,
            db_path,
            key_path,
        }
    }

    fn invoke(&self, request: &Value, require_capability: bool) -> Value {
        let mut command = Command::new(env!("CARGO_BIN_EXE_memory-stdio"));
        command
            .arg("--db")
            .arg(&self.db_path)
            .arg("--capability-key-file")
            .arg(&self.key_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if require_capability {
            command.arg("--require-capability");
        }

        let mut child = command.spawn().expect("memory-stdio must start");

        let input = format!("{request}\n");
        child
            .stdin
            .as_mut()
            .expect("stdin must be piped")
            .write_all(input.as_bytes())
            .expect("request must be writable");

        drop(child.stdin.take());

        let output = child.wait_with_output().expect("memory-stdio must exit");

        assert!(
            output.status.success(),
            "memory-stdio must return protocol errors through stdout: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        serde_json::from_slice(&output.stdout)
            .expect("memory-stdio stdout must contain a JSON response")
    }

    fn seed_one_memory(&self) {
        let response = self.invoke(
            &request("store", store_payload(), capability("Worker")),
            false,
        );

        assert_ok(&response);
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
        "capability_id": format!("cap-{}", Uuid::new_v4()),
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

fn request_with_capability(operation: &str, payload: Value, capability: Value) -> Value {
    json!({
        "contract_version": "0.1",
        "request_id": format!("capability-regression-{}", Uuid::new_v4()),
        "operation": operation,
        "payload": payload,
        "capability": capability
    })
}

fn request(operation: &str, payload: Value, capability: Value) -> Value {
    request_with_capability(operation, payload, capability)
}

fn retrieve_payload(work_item_id: &str, session_id: &str) -> Value {
    json!({
        "work_item_id": work_item_id,
        "session_id": session_id,
        "query": "capability regression test",
        "limit": 10,
        "threshold": 0.0
    })
}

fn store_payload() -> Value {
    json!({
        "work_item_id": WI_A,
        "session_id": "s001",
        "content": "capability enforcement regression seed",
        "provenance": {
            "source_type": "conversation",
            "source_id": "capability-enforcement-regression",
            "captured_at": "2026-11-30T00:00:00Z"
        }
    })
}

fn assert_ok(response: &Value) {
    assert_eq!(response["ok"], true, "unexpected response: {response}");
}

fn assert_error(response: &Value, expected: &str) {
    assert_eq!(response["ok"], false, "unexpected response: {response}");
    assert_eq!(
        response["error"]["code"], expected,
        "unexpected response: {response}"
    );
}

async fn count_memories(path: &Path) -> i64 {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .create_if_missing(false);

    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .expect("test must be able to open the existing SQLite database read-only");

    let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM memories")
        .fetch_one(&mut connection)
        .await
        .expect("memories table must exist");

    connection
        .close()
        .await
        .expect("read-only SQLite connection must close");

    count
}

async fn assert_rejected_store_does_not_write(
    fixture: &Fixture,
    request: &Value,
    expected_error: &str,
) {
    fixture.seed_one_memory();

    let before = count_memories(&fixture.db_path).await;

    let response = fixture.invoke(request, false);
    assert_error(&response, expected_error);

    let after = count_memories(&fixture.db_path).await;
    assert_eq!(
        after, before,
        "rejected request must not change SELECT COUNT(*) FROM memories"
    );
}

#[tokio::test]
async fn worker_store_is_allowed_and_persists_memory() {
    let fixture = Fixture::new();

    let response = fixture.invoke(
        &request("store", store_payload(), capability("Worker")),
        false,
    );

    assert_ok(&response);
    assert_eq!(count_memories(&fixture.db_path).await, 1);
}

#[tokio::test]
async fn worker_retrieve_is_allowed() {
    let fixture = Fixture::new();

    let response = fixture.invoke(
        &request(
            "retrieve",
            retrieve_payload(WI_A, "s001"),
            capability("Worker"),
        ),
        false,
    );

    assert_ok(&response);
    assert!(response["result"]["entries"].is_array());
}

#[tokio::test]
async fn reviewer_retrieve_is_allowed() {
    let fixture = Fixture::new();

    let response = fixture.invoke(
        &request(
            "retrieve",
            retrieve_payload(WI_A, "s001"),
            capability("Reviewer"),
        ),
        false,
    );

    assert_ok(&response);
    assert!(response["result"]["entries"].is_array());
}

#[tokio::test]
async fn reviewer_store_is_denied_without_database_mutation() {
    let fixture = Fixture::new();

    let request = request("store", store_payload(), capability("Reviewer"));

    assert_rejected_store_does_not_write(&fixture, &request, "CAPABILITY_OPERATION_DENIED").await;
}

#[tokio::test]
async fn expired_capability_is_denied_without_database_mutation() {
    let fixture = Fixture::new();

    let mut expired = capability("Worker");
    expired["expires_at"] = json!(1u64);
    let expired = sign_capability(expired);

    let request = request("store", store_payload(), expired);

    assert_rejected_store_does_not_write(&fixture, &request, "CAPABILITY_EXPIRED").await;
}

#[tokio::test]
async fn unknown_role_is_denied_without_database_mutation() {
    let fixture = Fixture::new();

    let unknown_role = capability("Auditor");
    let request = request("store", store_payload(), unknown_role);

    assert_rejected_store_does_not_write(&fixture, &request, "CAPABILITY_OPERATION_DENIED").await;
}

#[tokio::test]
async fn unknown_operation_is_denied_without_database_mutation() {
    let fixture = Fixture::new();

    let request = request("memory.delete", store_payload(), capability("Worker"));

    assert_rejected_store_does_not_write(&fixture, &request, "CAPABILITY_OPERATION_DENIED").await;
}

#[tokio::test]
async fn wrong_issuer_is_denied() {
    let fixture = Fixture::new();

    let mut wrong_issuer = capability("Worker");
    wrong_issuer["issuer"] = json!("untrusted-issuer");
    let wrong_issuer = sign_capability(wrong_issuer);

    let response = fixture.invoke(
        &request("retrieve", retrieve_payload(WI_A, "s001"), wrong_issuer),
        false,
    );

    assert_error(&response, "CAPABILITY_ISSUER_DENIED");
}

#[tokio::test]
async fn wrong_audience_is_denied() {
    let fixture = Fixture::new();

    let mut wrong_audience = capability("Worker");
    wrong_audience["audience"] = json!("other.service");
    let wrong_audience = sign_capability(wrong_audience);

    let response = fixture.invoke(
        &request("retrieve", retrieve_payload(WI_A, "s001"), wrong_audience),
        false,
    );

    assert_error(&response, "CAPABILITY_AUDIENCE_DENIED");
}

#[tokio::test]
async fn wrong_work_item_is_denied() {
    let fixture = Fixture::new();

    let response = fixture.invoke(
        &request(
            "retrieve",
            retrieve_payload(WI_B, "s001"),
            capability("Worker"),
        ),
        false,
    );

    assert_error(&response, "CAPABILITY_SCOPE_DENIED");
}

#[tokio::test]
async fn wrong_session_is_denied() {
    let fixture = Fixture::new();

    let response = fixture.invoke(
        &request(
            "retrieve",
            retrieve_payload(WI_A, "s002"),
            capability("Worker"),
        ),
        false,
    );

    assert_error(&response, "CAPABILITY_SESSION_DENIED");
}

#[tokio::test]
async fn missing_capability_is_denied_when_required() {
    let fixture = Fixture::new();

    let request = json!({
        "contract_version": "0.1",
        "request_id": format!("missing-capability-{}", Uuid::new_v4()),
        "operation": "retrieve",
        "payload": retrieve_payload(WI_A, "s001")
    });

    let response = fixture.invoke(&request, true);

    assert_error(&response, "CAPABILITY_MISSING");
}
