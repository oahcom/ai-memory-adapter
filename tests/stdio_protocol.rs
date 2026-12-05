//! Process-level integration tests for the JSON-over-stdio binary (T154-18).
//!
//! Every test spawns the real compiled executable and speaks to it through
//! stdin/stdout. Nothing is mocked: the SQLite database is a real file on disk.

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use ai_memory_adapter::capability::{canonical_signing_bytes, Capability};
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;
const TEST_CAPABILITY_KEY: &[u8] = b"0123456789abcdef0123456789abcdef";
use ai_memory_adapter::{adapter::MemoryAdapter, storage::SqliteStorage};
use uuid::Uuid;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_memory-stdio")
}

fn database_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ma-stdio-{label}-{}.sqlite3", Uuid::new_v4()))
}

struct Removal(PathBuf);

impl Drop for Removal {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", self.0.display(), suffix));
        }
    }
}

struct Outcome {
    stdout: String,
    stderr: String,
    code: i32,
}

fn invoke(db: &Path, input: &str) -> Outcome {
    let mut request: Option<Value> = serde_json::from_str(input).ok();
    let mut key_path = None;
    if request
        .as_ref()
        .and_then(|value| value.get("contract_version"))
        .and_then(Value::as_str)
        == Some("0.2")
    {
        let request = request.as_mut().expect("parsed v0.2 request");
        let payload = &request["payload"];
        let item = payload["scope"]["work_item_id"].as_str().unwrap_or("");
        if !item.is_empty() {
            let operation = request["operation"].as_str().unwrap_or("retrieve");
            let session = if operation == "store" {
                payload["memory"]["created_by"]["session_id"].as_str()
            } else {
                payload
                    .get("session_id")
                    .and_then(Value::as_str)
                    .or_else(|| payload["scope"].get("session_id").and_then(Value::as_str))
            };
            let session = session.unwrap_or("session-001");
            let mut capability = Capability {
                capability_id: format!("stdio-test-{}", Uuid::new_v4()),
                issuer: "SO".into(),
                audience: "ma.memory-adapter".into(),
                subject: "stdio-protocol-test".into(),
                role: "Worker".into(),
                work_item_ids: vec![item.to_owned()],
                session_ids: vec![session.to_owned()],
                operations: vec![if operation == "store" {
                    "memory.store"
                } else {
                    "memory.retrieve"
                }
                .into()],
                expires_at: 4_102_444_800,
                max_spawn_depth: 0,
                current_spawn_depth: 0,
                signature: String::new(),
            };
            let mut mac = HmacSha256::new_from_slice(TEST_CAPABILITY_KEY).expect("test HMAC key");
            mac.update(&canonical_signing_bytes(&capability));
            capability.signature = hex::encode(mac.finalize().into_bytes());
            request["capability"] = serde_json::to_value(capability).expect("serialize capability");
            let path =
                std::env::temp_dir().join(format!("ma-stdio-capability-{}.key", Uuid::new_v4()));
            std::fs::write(&path, TEST_CAPABILITY_KEY).expect("write test capability key");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            key_path = Some(path);
        }
    }
    let input = if request
        .as_ref()
        .and_then(|value| value.get("contract_version"))
        .and_then(Value::as_str)
        == Some("0.2")
    {
        format!("{}\n", request.as_ref().expect("parsed v0.2 request"))
    } else {
        input.to_owned()
    };
    let mut command = Command::new(binary());
    command.arg("--db").arg(db);
    if let Some(path) = &key_path {
        command.arg("--capability-key-file").arg(path);
    }
    command
        .env_remove("MA_REQUIRE_CAPABILITY")
        .env_remove("MA_CAPABILITY_KEY_FILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().expect("binary must start");
    child
        .stdin
        .as_mut()
        .expect("stdin piped")
        .write_all(input.as_bytes())
        .expect("request must be writable");
    let output = child.wait_with_output().expect("binary must exit");
    if let Some(path) = key_path {
        let _ = std::fs::remove_file(path);
    }

    Outcome {
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        code: output.status.code().expect("exit code"),
    }
}

/// Exactly one JSON response line, per contract §5.
fn response(outcome: &Outcome) -> Value {
    let lines: Vec<&str> = outcome
        .stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "stdout must hold exactly one line: {:?}",
        outcome.stdout
    );
    assert_eq!(
        outcome.code, 0,
        "protocol responses exit 0: {:?}",
        outcome.stderr
    );
    serde_json::from_str(lines[0]).expect("response is valid JSON")
}

fn work_item() -> String {
    format!("wi_{}", Uuid::new_v4())
}

fn nested_json_value(depth: usize) -> Value {
    let mut value = Value::String("leaf".to_owned());
    for index in 0..depth {
        value = if index % 2 == 0 {
            serde_json::json!([value])
        } else {
            serde_json::json!({"next": value})
        };
    }
    value
}

fn store_request(request_id: &str, work_item: &str, session: &str, content: &str) -> String {
    serde_json::json!({
        "contract_version": "0.1",
        "request_id": request_id,
        "operation": "store",
        "payload": {
            "work_item_id": work_item,
            "session_id": session,
            "content": content,
            "provenance": {
                "source_type": "execution_result",
                "source_id": session,
                "captured_at": "2026-11-21T10:00:00Z"
            },
            "metadata": {"owner": "so", "confidentiality_level": "public"}
        }
    })
    .to_string()
}

fn retrieve_request(request_id: &str, work_item: &str, session: Option<&str>) -> String {
    let mut payload = serde_json::json!({
        "work_item_id": work_item,
        "query": "migration completed",
        "limit": 10,
        "threshold": 0.0
    });
    if let Some(session) = session {
        payload["session_id"] = Value::String(session.to_owned());
    }
    serde_json::json!({
        "contract_version": "0.1",
        "request_id": request_id,
        "operation": "retrieve",
        "payload": payload
    })
    .to_string()
}

fn error_code(response: &Value) -> &str {
    assert_eq!(response["ok"], Value::Bool(false), "{response}");
    response["error"]["code"].as_str().expect("error code")
}

fn typed_store_request(request_id: &str, work_item: &str) -> Value {
    use ai_memory_adapter::storage::typed_memory::{calculate_content_hash, TypedStoreRequest};

    let mut request = serde_json::json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "operation": "store",
        "payload": {
            "scope": {
                "work_item_id": work_item,
                "repository": "oahcom/ai-memory-adapter"
            },
            "memory": {
                "kind": "invariant",
                "schema_version": 1,
                "content_hash": "0000000000000000000000000000000000000000000000000000000000000000",
                "created_by": {
                    "actor_id": "stdio-protocol-test",
                    "role": "implementer",
                    "session_id": "session-001"
                },
                "provenance": {
                    "source_type": "work_item",
                    "source_id": work_item,
                    "captured_at": "2026-11-21T10:00:00Z"
                },
                "verification_status": "verified",
                "payload": {
                    "invariant_id": "invariant-typed-fixture-001",
                    "statement": "typed memory fixture",
                    "severity": "mandatory",
                    "authority": "owner",
                    "status": "active",
                    "supersedes": null
                }
            }
        }
    });

    let typed: TypedStoreRequest = serde_json::from_value(serde_json::json!({
        "request_id": request_id,
        "scope": request["payload"]["scope"],
        "memory": request["payload"]["memory"]
    }))
    .expect("typed store fixture must deserialize");

    let content_hash = calculate_content_hash(&typed.scope, &typed.memory)
        .expect("typed store fixture content hash must calculate");

    request["payload"]["memory"]["content_hash"] = Value::String(content_hash);

    request
}

fn typed_retrieve_request(request_id: &str, work_item: &str) -> Value {
    serde_json::json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "operation": "retrieve",
        "payload": {
            "scope": {
                "work_item_id": work_item,
                "repository": "oahcom/ai-memory-adapter"
            },
            "session_id": "session-001"
        }
    })
}

fn assert_error_message(response: &Value, code: &str, message: &str) {
    assert_eq!(error_code(response), code);
    assert_eq!(response["error"]["message"], message);
    assert_eq!(response["error"]["retryable"], Value::Bool(false));
}

#[test]
fn valid_store_returns_memory_id() {
    let db = database_path("store");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let response = response(&invoke(
        &db,
        &store_request(
            "req_001",
            &item,
            "session-001",
            "The migration was completed.",
        ),
    ));

    assert_eq!(response["contract_version"], "0.1");
    assert_eq!(response["request_id"], "req_001");
    assert_eq!(response["ok"], Value::Bool(true));
    let memory_id = response["result"]["memory_id"].as_str().expect("memory_id");
    assert!(
        Uuid::parse_str(memory_id).is_ok(),
        "memory_id is a UUID: {memory_id}"
    );
}

#[test]
fn valid_retrieve_returns_stored_entry_with_provenance() {
    let db = database_path("retrieve");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    invoke(
        &db,
        &store_request(
            "req_001",
            &item,
            "session-001",
            "The migration was completed.",
        ),
    );

    let response = response(&invoke(&db, &retrieve_request("req_002", &item, None)));

    assert_eq!(response["ok"], Value::Bool(true));
    let entries = response["result"]["entries"]
        .as_array()
        .expect("entries array");
    assert_eq!(
        entries.len(),
        1,
        "cross-session retrieval inside one WorkItem: {response}"
    );
    let entry = &entries[0];
    assert_eq!(entry["work_item_id"], item.as_str());
    assert_eq!(entry["session_id"], "session-001");
    assert_eq!(entry["content"], "The migration was completed.");
    assert_eq!(entry["provenance"]["source_type"], "execution_result");
    assert_eq!(entry["provenance"]["source_id"], "session-001");
    assert_eq!(entry["provenance"]["captured_at"], "2026-11-21T10:00:00Z");
    assert!(entry["created_at"]
        .as_str()
        .is_some_and(|v| v.ends_with('Z')));
    assert!(entry["score"].as_f64().is_some_and(|score| score > 0.0));
    assert_eq!(response["result"]["entries_included"], 1);
    assert_eq!(response["result"]["entries_omitted"], 0);
}

#[test]
fn rust_trim_does_not_treat_c0_file_separators_as_whitespace() {
    let db = database_path("unicode-trim-c0-parity");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let separator = "\u{001c}";
    let mut store: Value = serde_json::from_str(&store_request(
        "req_unicode_trim_store",
        &item,
        "session-001",
        "content",
    ))
    .expect("store request is JSON");
    store["payload"]["session_id"] = Value::String(separator.to_owned());
    store["payload"]["content"] = Value::String(separator.to_owned());
    store["payload"]["provenance"]["source_id"] = Value::String(separator.to_owned());
    let stored = response(&invoke(&db, &store.to_string()));
    assert_eq!(stored["ok"], Value::Bool(true));

    let mut retrieve: Value = serde_json::from_str(&retrieve_request(
        "req_unicode_trim_retrieve",
        &item,
        Some(separator),
    ))
    .expect("retrieve request is JSON");
    retrieve["payload"]["query"] = Value::String(separator.to_owned());
    let retrieved = response(&invoke(&db, &retrieve.to_string()));
    assert_eq!(retrieved["ok"], Value::Bool(true));
}

#[test]
fn unknown_contract_version_is_rejected() {
    let db = database_path("version");
    let _cleanup = Removal(db.clone());

    let request = serde_json::json!({
        "contract_version": "9.9",
        "request_id": "req_003",
        "operation": "retrieve",
        "payload": {"work_item_id": work_item(), "query": "x"}
    });
    let response = response(&invoke(&db, &request.to_string()));

    assert_eq!(error_code(&response), "UNSUPPORTED_VERSION");
    assert_eq!(response["request_id"], "req_003");
}

#[test]
fn invalid_operation_is_rejected() {
    let db = database_path("operation");
    let _cleanup = Removal(db.clone());

    let request = serde_json::json!({
        "contract_version": "0.1",
        "request_id": "req_004",
        "operation": "delete",
        "payload": {"work_item_id": work_item()}
    });
    let response = response(&invoke(&db, &request.to_string()));

    assert_eq!(error_code(&response), "INVALID_OPERATION");
}

#[test]
fn invalid_identifier_is_rejected() {
    let db = database_path("id");
    let _cleanup = Removal(db.clone());

    for bad in [
        "wi_not-a-uuid",
        "550e8400-e29b-41d4-a716-446655440000",
        "wi_",
    ] {
        let response = response(&invoke(
            &db,
            &store_request("req_005", bad, "session-001", "content"),
        ));
        assert_eq!(error_code(&response), "INVALID_ID", "identifier {bad}");
    }
}

// Contract §3 fixes a single canonical form, `wi_<UUIDv4>` in lowercase
// hyphenated notation. `Uuid::parse_str` alone also accepts all four of these.
#[test]
fn non_canonical_work_item_id_forms_are_rejected() {
    let db = database_path("id-canonical");
    let _cleanup = Removal(db.clone());

    for bad in [
        "wi_550e8400e29b41d4a716446655440000",
        "wi_550E8400-E29B-41D4-A716-446655440000",
        "wi_{550e8400-e29b-41d4-a716-446655440000}",
        "wi_urn:uuid:550e8400-e29b-41d4-a716-446655440000",
    ] {
        let response = response(&invoke(
            &db,
            &store_request("req_005a", bad, "session-001", "content"),
        ));
        assert_eq!(
            error_code(&response),
            "INVALID_ID",
            "non-canonical form must be rejected: {bad}"
        );
    }
}

#[test]
fn canonical_work_item_id_is_accepted() {
    let db = database_path("id-accepted");
    let _cleanup = Removal(db.clone());

    let response = response(&invoke(
        &db,
        &store_request(
            "req_005b",
            "wi_550e8400-e29b-41d4-a716-446655440000",
            "session-001",
            "content",
        ),
    ));

    assert_eq!(response["ok"], Value::Bool(true), "response: {response}");
}

#[test]
fn missing_work_item_scope_is_rejected() {
    let db = database_path("scope");
    let _cleanup = Removal(db.clone());

    let request = serde_json::json!({
        "contract_version": "0.1",
        "request_id": "req_006",
        "operation": "retrieve",
        "payload": {"session_id": "session-001", "query": "migration"}
    });
    let response = response(&invoke(&db, &request.to_string()));

    assert_eq!(error_code(&response), "INVALID_SCOPE");
}

#[test]
fn invalid_provenance_is_rejected() {
    let db = database_path("provenance");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let cases = [
        serde_json::json!({}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "0000-01-01T00:00:00Z"}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "2026-11-21T10:00:60Z"}),
        serde_json::json!({"source_type": "guess", "source_id": "s", "captured_at": "2026-11-21T10:00:00Z"}),
        serde_json::json!({"source_type": "conversation", "source_id": "", "captured_at": "2026-11-21T10:00:00Z"}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "yesterday"}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "2026-11-21T10:00:00+01:00"}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "2026-11-21T10:00:00-00:00"}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "2026-11-21T10:00:00,123Z"}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "2026-11-21T10:00:00+00:00:00"}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "2026-11-21 10:00:00Z"}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "2026-11-21t10:00:00Z"}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "2026-11-21T10:00:00z"}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "２０２６-11-21T10:00:00Z"}),
        serde_json::json!({"source_type": "conversation", "source_id": "s", "captured_at": "2026-11-21T10:00:00.1234567890Z"}),
    ];

    for provenance in cases {
        let request = serde_json::json!({
            "contract_version": "0.1",
            "request_id": "req_007",
            "operation": "store",
            "payload": {
                "work_item_id": item,
                "session_id": "session-001",
                "content": "content",
                "provenance": provenance
            }
        });
        let response = response(&invoke(&db, &request.to_string()));
        assert_eq!(error_code(&response), "INVALID_PROVENANCE", "{provenance}");
    }
}

#[test]
fn utc_rfc3339_zero_offset_and_nanosecond_fraction_are_accepted() {
    let db = database_path("provenance-utc-rfc3339");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    for (index, captured_at) in [
        "0001-01-01T00:00:00Z",
        "2026-11-21T10:00:00+00:00",
        "2026-11-21T10:00:00.123456789Z",
    ]
    .into_iter()
    .enumerate()
    {
        let mut request: Value = serde_json::from_str(&store_request(
            &format!("req_utc_{index}"),
            &item,
            "session-001",
            "valid UTC provenance",
        ))
        .expect("store request is JSON");
        request["payload"]["provenance"]["captured_at"] = Value::String(captured_at.to_owned());
        let stored = response(&invoke(&db, &request.to_string()));
        assert_eq!(stored["ok"], Value::Bool(true));
    }
}

#[test]
fn session_filter_narrows_retrieval_within_one_work_item() {
    let db = database_path("session-filter");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    invoke(
        &db,
        &store_request("req_a", &item, "session-a", "migration completed alpha"),
    );
    invoke(
        &db,
        &store_request("req_b", &item, "session-b", "migration completed beta"),
    );

    // Absent session_id: both Sessions inside the WorkItem are visible.
    let all = response(&invoke(&db, &retrieve_request("req_all", &item, None)));
    assert_eq!(all["result"]["entries"].as_array().map(Vec::len), Some(2));

    // Present session_id: narrowed to that Session only.
    let filtered = response(&invoke(
        &db,
        &retrieve_request("req_one", &item, Some("session-b")),
    ));
    let entries = filtered["result"]["entries"]
        .as_array()
        .expect("entries array");
    assert_eq!(entries.len(), 1, "session filter must narrow: {filtered}");
    assert_eq!(entries[0]["session_id"], "session-b");
    assert_eq!(entries[0]["content"], "migration completed beta");
    assert_eq!(entries[0]["work_item_id"], item.as_str());
}

#[test]
fn cross_work_item_entries_are_never_returned() {
    let db = database_path("isolation");
    let _cleanup = Removal(db.clone());
    let (first, second) = (work_item(), work_item());

    invoke(
        &db,
        &store_request("req_a", &first, "session-a", "migration completed alpha"),
    );
    invoke(
        &db,
        &store_request("req_b", &second, "session-b", "migration completed beta"),
    );

    let response = response(&invoke(&db, &retrieve_request("req_c", &first, None)));

    assert_eq!(response["ok"], Value::Bool(true));
    let entries = response["result"]["entries"]
        .as_array()
        .expect("entries array");
    assert_eq!(
        entries.len(),
        1,
        "only the first WorkItem may match: {response}"
    );
    assert_eq!(entries[0]["work_item_id"], first.as_str());
    assert_eq!(entries[0]["content"], "migration completed alpha");
}

#[test]
fn entries_survive_process_restart() {
    let db = database_path("restart");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let stored = response(&invoke(
        &db,
        &store_request(
            "req_001",
            &item,
            "session-001",
            "migration completed durably",
        ),
    ));
    let memory_id = stored["result"]["memory_id"]
        .as_str()
        .expect("memory_id")
        .to_owned();

    // Second process, same database file: proves the commit reached disk.
    let response = response(&invoke(&db, &retrieve_request("req_002", &item, None)));

    let entries = response["result"]["entries"]
        .as_array()
        .expect("entries array");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["memory_id"], memory_id.as_str());
    assert_eq!(entries[0]["content"], "migration completed durably");
}

#[test]
fn stdout_and_stderr_stay_separated() {
    let db = database_path("streams");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let outcome = invoke(
        &db,
        &store_request("req_001", &item, "session-001", "migration completed"),
    );

    let parsed = response(&outcome);
    assert_eq!(parsed["ok"], Value::Bool(true));
    assert!(
        !outcome.stdout.contains("memory-stdio:"),
        "diagnostics must not reach stdout: {:?}",
        outcome.stdout
    );
    assert!(
        !outcome.stderr.contains("contract_version"),
        "protocol data must not reach stderr: {:?}",
        outcome.stderr
    );
    assert!(
        outcome.stdout.lines().count() == 1,
        "stdout must contain exactly one response line"
    );
}

#[test]
fn malformed_json_is_rejected_without_panicking() {
    let db = database_path("malformed");
    let _cleanup = Removal(db.clone());

    for bad in [
        "{not json",
        "[]",
        "\"a string\"",
        "{\"contract_version\":\"0.1\"}",
    ] {
        let outcome = invoke(&db, bad);
        let parsed = response(&outcome);
        assert_eq!(error_code(&parsed), "INVALID_REQUEST", "input {bad}");
        assert_eq!(outcome.code, 0);
    }
}

#[test]
fn storage_failure_is_reported_as_storage_error() {
    let root = std::env::temp_dir().join(format!("ma-stdio-missing-{}", Uuid::new_v4()));
    let db = root.join("absent").join("memory.sqlite3");
    let _cleanup = Removal(root);

    let response = response(&invoke(
        &db,
        &store_request(
            "req_001",
            &work_item(),
            "session-001",
            "migration completed",
        ),
    ));

    assert_eq!(error_code(&response), "STORAGE_ERROR");
    assert_eq!(response["error"]["retryable"], Value::Bool(false));
}

/// Spawns the binary, feeds stdin, and tolerates the process exiting before the
/// write lands (EPIPE): startup-failure cases legitimately exit before reading.
fn invoke_raw(db_arg: Option<&str>, input: &str) -> Outcome {
    let mut command = Command::new(binary());
    if let Some(db) = db_arg {
        command.arg("--db").arg(db);
    }
    command
        .env_remove("MA_SQLITE_PATH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().expect("binary must start");
    let _ = child
        .stdin
        .as_mut()
        .expect("stdin piped")
        .write_all(input.as_bytes());
    let output = child.wait_with_output().expect("binary must exit");

    Outcome {
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        code: output.status.code().expect("exit code"),
    }
}

#[test]
fn missing_database_path_aborts_without_protocol_output() {
    let outcome = invoke_raw(None, "{\"contract_version\":\"0.1\"}\n");

    assert_eq!(outcome.code, 2, "startup failure exit code");
    assert!(
        outcome.stdout.is_empty(),
        "no protocol output without a database"
    );
    assert!(
        outcome.stderr.contains("--db"),
        "stderr must explain the missing configuration"
    );
}

#[test]
fn relative_database_path_is_rejected() {
    let outcome = invoke_raw(Some("relative/memory.sqlite3"), "{}\n");

    assert_eq!(outcome.code, 2);
    assert!(outcome.stdout.is_empty());
    assert!(
        outcome.stderr.contains("absolute"),
        "stderr must state the absolute-path requirement"
    );
}

#[test]
fn empty_retrieval_is_a_successful_result() {
    let db = database_path("empty");
    let _cleanup = Removal(db.clone());

    let response = response(&invoke(
        &db,
        &retrieve_request("req_001", &work_item(), None),
    ));

    assert_eq!(response["ok"], Value::Bool(true));
    assert_eq!(
        response["result"]["entries"].as_array().map(Vec::len),
        Some(0)
    );
    assert_eq!(response["result"]["entries_included"], 0);
}

#[test]
fn max_chars_bounds_the_returned_entries() {
    let db = database_path("max-chars");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    invoke(
        &db,
        &store_request("req_a", &item, "session-001", "migration completed alpha"),
    );
    invoke(
        &db,
        &store_request("req_b", &item, "session-001", "migration completed beta"),
    );

    // Absent max_chars keeps the old behaviour: nothing is omitted.
    let unbounded = response(&invoke(&db, &retrieve_request("req_c", &item, None)));
    assert_eq!(
        unbounded["result"]["entries"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(unbounded["result"]["entries_omitted"], 0);

    // "migration completed alpha" is 25 characters, "... beta" is 24.
    let mut request: Value = serde_json::from_str(&retrieve_request("req_d", &item, None))
        .expect("retrieve request is JSON");
    request["payload"]["max_chars"] = Value::from(24);
    let bounded = response(&invoke(&db, &request.to_string()));
    assert_eq!(bounded["result"]["entries_included"], 1);
    assert_eq!(bounded["result"]["entries_omitted"], 1);
}

/// Contract §9: max_chars counts Unicode scalar values, not UTF-8 bytes.
/// Entries are either included whole or omitted whole; content is never truncated.
#[test]
fn retrieve_max_chars_counts_unicode_scalars() {
    let db = database_path("unicode-scalars");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let content = "中🙂";

    assert_eq!(content.chars().count(), 2);
    assert_eq!(content.len(), 7);

    invoke(
        &db,
        &store_request("req_unicode_store", &item, "session-unicode", content),
    );

    let mut exact_request: Value =
        serde_json::from_str(&retrieve_request("req_unicode_exact", &item, None))
            .expect("retrieve request is JSON");

    exact_request["payload"]["max_chars"] = Value::from(2);

    let exact = response(&invoke(&db, &exact_request.to_string()));

    let exact_entries = exact["result"]["entries"]
        .as_array()
        .expect("entries must be an array");

    assert_eq!(
        exact_entries.len(),
        1,
        "two Unicode scalar values must fit budget 2"
    );
    assert_eq!(
        exact_entries[0]["content"], content,
        "accepted content must remain completely unchanged"
    );
    assert_eq!(exact["result"]["entries_included"], 1);
    assert_eq!(exact["result"]["entries_omitted"], 0);

    let mut insufficient_request: Value =
        serde_json::from_str(&retrieve_request("req_unicode_short", &item, None))
            .expect("retrieve request is JSON");

    insufficient_request["payload"]["max_chars"] = Value::from(1);

    let insufficient = response(&invoke(&db, &insufficient_request.to_string()));

    let insufficient_entries = insufficient["result"]["entries"]
        .as_array()
        .expect("entries must be an array");

    assert!(
        insufficient_entries.is_empty(),
        "a two-scalar entry must not be partially returned under budget 1"
    );
    assert_eq!(insufficient["result"]["entries_included"], 0);
    assert_eq!(insufficient["result"]["entries_omitted"], 1);
}

/// Contract §9: max_chars is an aggregate budget over complete entries.
/// The budget counts Unicode scalar values, accepts exact boundaries,
/// and never truncates content.
#[test]
fn retrieve_max_chars_obeys_entry_budget_boundaries() {
    // ASCII exact boundary: "abc" fits budget 3.
    {
        let db = database_path("budget-ascii-exact");
        let _cleanup = Removal(db.clone());
        let item = work_item();

        invoke(&db, &store_request("req_a1", &item, "session-a", "abc"));

        let mut request: Value = serde_json::from_str(&retrieve_request("req_a2", &item, None))
            .expect("retrieve request is JSON");
        request["payload"]["max_chars"] = Value::from(3);

        let result = response(&invoke(&db, &request.to_string()));

        assert_eq!(
            result["result"]["entries"].as_array().map(Vec::len),
            Some(1),
            "ASCII content of length 3 must fit budget 3"
        );
        assert_eq!(result["result"]["entries"][0]["content"], "abc");
        assert_eq!(result["result"]["entries_included"], 1);
        assert_eq!(result["result"]["entries_omitted"], 0);
    }

    // ASCII over budget: "abcd" does not fit budget 3.
    {
        let db = database_path("budget-ascii-over");
        let _cleanup = Removal(db.clone());
        let item = work_item();

        invoke(&db, &store_request("req_b1", &item, "session-b", "abcd"));

        let mut request: Value = serde_json::from_str(&retrieve_request("req_b2", &item, None))
            .expect("retrieve request is JSON");
        request["payload"]["max_chars"] = Value::from(3);

        let result = response(&invoke(&db, &request.to_string()));

        assert!(
            result["result"]["entries"].as_array().unwrap().is_empty(),
            "ASCII content of length 4 must be omitted under budget 3"
        );
        assert_eq!(result["result"]["entries_included"], 0);
        assert_eq!(result["result"]["entries_omitted"], 1);
    }

    // Exact cumulative boundary: "ab" + "cd" consumes exactly 4.
    {
        let db = database_path("budget-cumulative-exact");
        let _cleanup = Removal(db.clone());
        let item = work_item();

        invoke(&db, &store_request("req_d1", &item, "session-d", "ab"));
        invoke(&db, &store_request("req_d2", &item, "session-d", "cd"));

        let mut request: Value = serde_json::from_str(&retrieve_request("req_d3", &item, None))
            .expect("retrieve request is JSON");
        request["payload"]["max_chars"] = Value::from(4);

        let result = response(&invoke(&db, &request.to_string()));

        assert_eq!(
            result["result"]["entries"].as_array().map(Vec::len),
            Some(2),
            "two entries totaling exactly 4 characters must both fit"
        );
        assert_eq!(result["result"]["entries_included"], 2);
        assert_eq!(result["result"]["entries_omitted"], 0);
    }

    // Cumulative over budget: "ab" fits, but adding "cde" exceeds 4.
    // "cde" is stored first so that "ab" is returned first deterministically.
    {
        let db = database_path("budget-cumulative-over");
        let _cleanup = Removal(db.clone());
        let item = work_item();

        invoke(&db, &store_request("req_e1", &item, "session-e", "cde"));
        invoke(&db, &store_request("req_e2", &item, "session-e", "ab"));

        let mut request: Value = serde_json::from_str(&retrieve_request("req_e3", &item, None))
            .expect("retrieve request is JSON");
        request["payload"]["max_chars"] = Value::from(4);

        let result = response(&invoke(&db, &request.to_string()));

        let entries = result["result"]["entries"]
            .as_array()
            .expect("entries must be an array");

        assert_eq!(
            entries.len(),
            1,
            "only the first two-character entry must fit before the second exceeds budget"
        );
        assert_eq!(
            entries[0]["content"], "ab",
            "the first entry must be retained whole"
        );
        assert_eq!(result["result"]["entries_included"], 1);
        assert_eq!(result["result"]["entries_omitted"], 1);
    }
}

/// Contract §9: max_chars must be a strictly positive integer.
/// Floats, booleans, strings, zero, and negative values are invalid.
#[test]
fn non_positive_or_non_integer_max_chars_is_rejected() {
    let db = database_path("max-chars-invalid");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let invalid_values = [
        ("zero", Value::from(0)),
        ("negative", Value::from(-1)),
        ("fractional", serde_json::json!(1.5)),
        ("boolean", Value::Bool(true)),
        ("string", Value::String("2".to_owned())),
    ];

    for (label, bad) in invalid_values {
        let mut request: Value =
            serde_json::from_str(&retrieve_request("req_invalid", &item, None))
                .expect("retrieve request is JSON");

        request["payload"]["max_chars"] = bad.clone();

        let parsed = response(&invoke(&db, &request.to_string()));

        assert_eq!(
            error_code(&parsed),
            "INVALID_REQUEST",
            "max_chars {label} ({bad}) must be rejected"
        );
    }
}

/// Contract §10: provenance is always an object.
/// Missing, null, and non-object metadata normalize to an empty object.
/// A valid object is preserved without modification.
/// Every returned entry has exactly seven fields.
#[test]
fn provenance_is_always_an_object_and_preserves_valid_objects() {
    let db = database_path("provenance-matrix");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let valid_provenance = serde_json::json!({
        "source_type": "execution_result",
        "source_id": "session-valid",
        "captured_at": "2026-11-21T10:00:00Z",
        "custom": {
            "origin": "integration-test"
        }
    });

    let cases = [
        ("missing", None),
        ("null", Some(Value::Null)),
        ("string", Some(Value::String("invalid".to_owned()))),
        ("array", Some(serde_json::json!(["invalid"]))),
        ("number", Some(Value::from(42))),
        ("object", Some(valid_provenance.clone())),
    ];

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime must build");

    runtime.block_on(async {
        let storage = SqliteStorage::open(&db).await.expect("storage must open");

        for (label, provenance) in &cases {
            let mut metadata = serde_json::json!({
                "owner": "so",
                "confidentiality_level": "public",
                "tainted": false
            });

            if let Some(provenance) = provenance {
                metadata["_so_contract"] = serde_json::json!({
                    "provenance": provenance
                });
            }

            let now = chrono::Utc::now();

            storage
                .store(ai_memory_adapter::adapter::MemoryEntry {
                    id: Uuid::new_v4(),
                    session_id: format!("session-{label}"),
                    work_item_id: Some(item.clone()),
                    content: format!("migration completed provenance-{label}"),
                    embedding: None,
                    metadata,
                    created_at: now,
                    access_count: 0,
                    last_accessed: now,
                })
                .await
                .expect("entry must store");
        }
    });

    let parsed = response(&invoke(
        &db,
        &retrieve_request("req_provenance_matrix", &item, None),
    ));

    let entries = parsed["result"]["entries"]
        .as_array()
        .expect("entries must be an array");

    assert_eq!(
        entries.len(),
        cases.len(),
        "all six provenance cases must be retrieved"
    );

    for (label, expected) in cases {
        let content = format!("migration completed provenance-{label}");

        let entry = entries
            .iter()
            .find(|entry| entry["content"] == content)
            .unwrap_or_else(|| panic!("missing provenance case: {label}"));

        assert_eq!(
            entry.as_object().map(serde_json::Map::len),
            Some(7),
            "entry {label} must contain exactly seven fields"
        );

        assert!(
            entry.get("memory_id").is_some(),
            "entry {label} must contain memory_id"
        );
        assert!(
            entry.get("work_item_id").is_some(),
            "entry {label} must contain work_item_id"
        );
        assert!(
            entry.get("session_id").is_some(),
            "entry {label} must contain session_id"
        );
        assert!(
            entry.get("content").is_some(),
            "entry {label} must contain content"
        );
        assert!(
            entry.get("provenance").is_some(),
            "entry {label} must contain provenance"
        );
        assert!(
            entry.get("created_at").is_some(),
            "entry {label} must contain created_at"
        );
        assert!(
            entry.get("score").is_some(),
            "entry {label} must contain score"
        );

        match expected {
            Some(value) if value.is_object() => {
                assert_eq!(
                    entry["provenance"], value,
                    "valid provenance object must be preserved unchanged"
                );
            }
            _ => {
                assert_eq!(
                    entry["provenance"],
                    serde_json::json!({}),
                    "missing, null, and non-object provenance must normalize to {{}}"
                );
            }
        }
    }
}

/// Contract §5: only the first complete request line is processed.
/// A second request is never executed, and the process must respond without
/// waiting for the client to close stdin.
#[test]
fn multiple_request_lines_only_process_the_first() {
    let db = database_path("first-request-only");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let first = store_request(
        "req_first",
        &item,
        "session-001",
        "migration completed first",
    );
    let second = store_request(
        "req_second",
        &item,
        "session-002",
        "migration completed second",
    );

    let mut child = Command::new(binary())
        .arg("--db")
        .arg(&db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("binary must start");

    let mut stdin = child.stdin.take().expect("stdin piped");

    stdin
        .write_all(format!("{first}\n{second}\n").as_bytes())
        .expect("both request lines must be writable");
    stdin.flush().expect("requests must be flushed");

    let (tx, rx) = std::sync::mpsc::channel();

    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });

    // stdin remains open. The process must terminate after processing
    // the first request, without waiting for EOF or executing the second.
    let output = rx
        .recv_timeout(std::time::Duration::from_secs(3))
        .expect("process must respond without waiting for stdin EOF")
        .expect("binary must exit");

    drop(stdin);

    let outcome = Outcome {
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        code: output.status.code().expect("exit code"),
    };

    let parsed = response(&outcome);

    assert_eq!(
        parsed["request_id"], "req_first",
        "the first request must determine the response"
    );
    assert_eq!(
        parsed["ok"],
        Value::Bool(true),
        "the first Store request must execute successfully"
    );

    let retrieved = response(&invoke(&db, &retrieve_request("req_verify", &item, None)));

    assert_eq!(
        retrieved["request_id"], "req_verify",
        "verification request must receive its own response"
    );

    let entries = retrieved["result"]["entries"]
        .as_array()
        .expect("entries must be an array");

    assert_eq!(
        entries.len(),
        1,
        "only the first Store request may have executed"
    );

    assert_eq!(
        entries[0]["content"], "migration completed first",
        "the second Store request must never execute"
    );

    assert_eq!(
        entries[0]["session_id"], "session-001",
        "the first request's session must be retained"
    );
}

/// Contract §5: EOF terminates a final non-empty request line
/// even when the client does not append a newline.
#[test]
fn eof_terminated_request_is_processed() {
    let db = database_path("eof-terminated");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let request = store_request(
        "req_eof",
        &item,
        "session-eof",
        "migration completed without newline",
    );

    assert!(
        !request.ends_with('\n'),
        "the test request must not contain a trailing newline"
    );

    let parsed = response(&invoke(&db, &request));

    assert_eq!(parsed["ok"], Value::Bool(true));
    assert_eq!(parsed["request_id"], "req_eof");

    let retrieved = response(&invoke(
        &db,
        &retrieve_request("req_eof_verify", &item, None),
    ));

    let entries = retrieved["result"]["entries"]
        .as_array()
        .expect("entries must be an array");

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["content"], "migration completed without newline");
}

#[test]
fn empty_stdin_returns_one_invalid_request_response() {
    let db = database_path("empty-stdin");
    let _cleanup = Removal(db.clone());

    let parsed = response(&invoke(&db, ""));
    assert_eq!(error_code(&parsed), "INVALID_REQUEST");
}
#[test]
fn store_rejects_content_over_utf8_byte_budget() {
    let db = database_path("content-budget");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let request = store_request("req_large", &item, "session-001", &"中".repeat(2731));
    let rejected = response(&invoke(&db, &request));
    assert_eq!(error_code(&rejected), "INVALID_CONTENT");
    let persisted = response(&invoke(
        &db,
        &retrieve_request("req_after_reject", &item, None),
    ));
    assert_eq!(
        persisted["result"]["entries"].as_array().map(Vec::len),
        Some(0)
    );
}

#[test]
fn retrieve_rejects_query_over_utf8_byte_budget() {
    let db = database_path("query-budget");
    let _cleanup = Removal(db.clone());
    let mut request: Value =
        serde_json::from_str(&retrieve_request("req_query", &work_item(), None))
            .expect("retrieve request is JSON");
    request["payload"]["query"] = Value::String("中".repeat(2731));
    let response = response(&invoke(&db, &request.to_string()));
    assert_eq!(error_code(&response), "INVALID_REQUEST");
}

#[test]
fn retrieve_rejects_result_limit_over_fifty() {
    let db = database_path("result-limit");
    let _cleanup = Removal(db.clone());
    let mut request: Value =
        serde_json::from_str(&retrieve_request("req_limit", &work_item(), None))
            .expect("retrieve request is JSON");
    request["payload"]["limit"] = Value::from(51);
    let response = response(&invoke(&db, &request.to_string()));
    assert_eq!(error_code(&response), "INVALID_REQUEST");
}

#[test]
fn oversized_request_frame_is_rejected_without_unbounded_read() {
    let db = database_path("request-frame");
    let _cleanup = Removal(db.clone());
    let outcome = invoke(&db, &format!("{}\n", " ".repeat(65_536)));
    let response = response(&outcome);
    assert_eq!(error_code(&response), "INVALID_REQUEST");
    assert!(outcome.stdout.len() <= 65_536);
}
#[test]
fn oversized_retrieval_response_is_replaced_by_bounded_error_envelope() {
    let db = database_path("response-frame");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    for index in 0..9 {
        let content = format!("needle {index} {}", "x".repeat(8_180));
        invoke(
            &db,
            &store_request(
                &format!("req_store_{index}"),
                &item,
                "session-001",
                &content,
            ),
        );
    }
    let outcome = invoke(&db, &retrieve_request("req_retrieve", &item, None));
    let response = response(&outcome);
    assert_eq!(error_code(&response), "SERIALIZATION_ERROR");
    assert_eq!(response["request_id"], "req_retrieve");
    assert!(outcome.stdout.len() <= 65_536);
}
#[test]
fn request_frame_exact_limit_is_accepted() {
    let db = database_path("request-frame-exact");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let prefix = format!(
        "{{\"contract_version\":\"0.1\",\"request_id\":\"req_exact\",\"operation\":\"retrieve\",\"payload\":{{\"work_item_id\":\"{item}\",\"query\":\"q\"}},\"padding\":\""
    );
    let suffix = "\"}\n";
    let padding = "x".repeat(65_536 - prefix.len() - suffix.len());
    let request = format!("{prefix}{padding}{suffix}");
    assert_eq!(request.len(), 65_536);
    let response = response(&invoke(&db, &request));
    assert_eq!(response["ok"], Value::Bool(true));
}

#[test]
fn store_content_exact_utf8_byte_limit_is_accepted() {
    let db = database_path("content-exact");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let content = format!("needle {}", "x".repeat(8_185));
    assert_eq!(content.len(), 8_192);
    let response = response(&invoke(
        &db,
        &store_request("req_content_exact", &item, "session-001", &content),
    ));
    assert_eq!(response["ok"], Value::Bool(true));
}

#[test]
fn retrieve_limit_fifty_is_accepted() {
    let db = database_path("result-limit-exact");
    let _cleanup = Removal(db.clone());
    let mut request: Value =
        serde_json::from_str(&retrieve_request("req_limit_exact", &work_item(), None))
            .expect("retrieve request is JSON");
    request["payload"]["limit"] = Value::from(50);
    let response = response(&invoke(&db, &request.to_string()));
    assert_eq!(response["ok"], Value::Bool(true));
}
#[test]
fn metadata_over_8192_bytes_is_accepted_within_request_frame() {
    let db = database_path("metadata-over-8192");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let mut request: Value = serde_json::from_str(&store_request(
        "req_metadata_large",
        &item,
        "session-001",
        "metadata above the former envelope cap",
    ))
    .expect("store request is JSON");
    request["payload"]["metadata"] = serde_json::json!({
        "large": "x".repeat(9_000),
        "nested": {
            "float": 1.25,
            "negative_zero": -0.0,
            "scientific": 1e-7,
            "unicode": "雪とé",
            "escaped": r#"quote: " slash: \\ newline: \\n"#
        }
    });
    let encoded = request.to_string();
    assert!(encoded.len() > 8_192);
    assert!(encoded.len() < 65_536);
    let accepted = response(&invoke(&db, &encoded));
    assert_eq!(accepted["ok"], Value::Bool(true));
    assert_eq!(accepted["request_id"], "req_metadata_large");
}

#[test]
fn caller_metadata_cannot_override_reserved_contract_provenance() {
    let db = database_path("reserved-contract-metadata");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let mut request: Value = serde_json::from_str(&store_request(
        "req_reserved_contract_metadata",
        &item,
        "session-001",
        "reserved metadata key",
    ))
    .expect("store request is JSON");
    request["payload"]["metadata"] = serde_json::json!({"_so_contract": {}});
    let rejected = response(&invoke(&db, &request.to_string()));
    assert_eq!(error_code(&rejected), "INVALID_PROVENANCE");
}

#[test]
fn json_depth_64_is_accepted() {
    let db = database_path("json-depth-64");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let mut request: Value = serde_json::from_str(&store_request(
        "req_depth_64",
        &item,
        "session-001",
        "depth boundary accepted",
    ))
    .expect("store request is JSON");
    // request root (1) -> payload (2) -> metadata (3) -> nested value
    // (4); 60 wrappers place the leaf exactly at depth 64.
    request["payload"]["metadata"] = serde_json::json!({
        "deep": nested_json_value(60)
    });
    let accepted = response(&invoke(&db, &request.to_string()));
    assert_eq!(accepted["ok"], Value::Bool(true));
}

#[test]
fn json_depth_65_is_rejected() {
    let db = database_path("json-depth-65");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let mut request: Value = serde_json::from_str(&store_request(
        "req_depth_65",
        &item,
        "session-001",
        "depth boundary rejected",
    ))
    .expect("store request is JSON");
    request["payload"]["metadata"] = serde_json::json!({
        "deep": nested_json_value(61)
    });
    let rejected = response(&invoke(&db, &request.to_string()));
    assert_eq!(error_code(&rejected), "INVALID_REQUEST");
}

#[test]
fn oversized_metadata_request_frame_is_rejected_without_persisting() {
    let db = database_path("metadata-frame-over");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let mut request: Value = serde_json::from_str(&store_request(
        "req_metadata_frame_over",
        &item,
        "session-001",
        "must not persist",
    ))
    .expect("store request is JSON");
    request["payload"]["metadata"] = serde_json::json!({
        "large": "x".repeat(65_536)
    });
    let encoded = request.to_string();
    assert!(encoded.len() > 65_536);
    let rejected = response(&invoke(&db, &encoded));
    assert_eq!(error_code(&rejected), "INVALID_REQUEST");
    let persisted = response(&invoke(
        &db,
        &retrieve_request("req_metadata_frame_check", &item, None),
    ));
    assert_eq!(
        persisted["result"]["entries"].as_array().map(Vec::len),
        Some(0)
    );
}

#[test]
fn metadata_property_count_128_is_accepted_and_129_is_rejected() {
    let db = database_path("metadata-property-limit");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let mut request: Value = serde_json::from_str(&store_request(
        "req_metadata_128",
        &item,
        "session-001",
        "metadata property boundary",
    ))
    .expect("store request is JSON");
    let mut metadata = serde_json::Map::new();
    for index in 0..127 {
        metadata.insert(format!("k{index}"), Value::String("v".into()));
    }
    metadata.insert(
        "confidentiality_level".into(),
        Value::String("public".into()),
    );
    request["payload"]["metadata"] = Value::Object(metadata.clone());
    let accepted = response(&invoke(&db, &request.to_string()));
    assert_eq!(accepted["ok"], Value::Bool(true));

    metadata.insert("k127".into(), Value::String("v".into()));
    request["request_id"] = Value::String("req_metadata_129".into());
    request["payload"]["metadata"] = Value::Object(metadata);
    let rejected = response(&invoke(&db, &request.to_string()));
    assert_eq!(error_code(&rejected), "INVALID_REQUEST");
    let persisted = response(&invoke(
        &db,
        &retrieve_request("req_metadata_count_check", &item, None),
    ));
    assert_eq!(
        persisted["result"]["entries"].as_array().map(Vec::len),
        Some(1)
    );
}
#[test]
fn retrieve_query_exact_utf8_byte_limit_is_accepted() {
    let db = database_path("query-exact");
    let _cleanup = Removal(db.clone());
    let mut request: Value =
        serde_json::from_str(&retrieve_request("req_query_exact", &work_item(), None))
            .expect("retrieve request is JSON");
    request["payload"]["query"] = Value::String("q".repeat(8_192));
    let response = response(&invoke(&db, &request.to_string()));
    assert_eq!(response["ok"], Value::Bool(true));
}

#[test]
fn legacy_v01_store_unchanged() {
    let db = database_path("legacy-v01-store");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let stored = response(&invoke(
        &db,
        &store_request(
            "legacy_store",
            &item,
            "legacy-session",
            "legacy v0.1 store content",
        ),
    ));

    assert_eq!(stored["contract_version"], "0.1");
    assert_eq!(stored["request_id"], "legacy_store");
    assert_eq!(stored["ok"], Value::Bool(true));
    assert!(stored["result"]["memory_id"].as_str().is_some());
    assert!(stored["error"].is_null());
}

#[test]
fn legacy_v01_retrieve_unchanged() {
    let db = database_path("legacy-v01-retrieve");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let stored = response(&invoke(
        &db,
        &store_request(
            "legacy_store",
            &item,
            "legacy-session",
            "legacy retrieve content",
        ),
    ));
    assert_eq!(stored["ok"], Value::Bool(true));

    let retrieved = response(&invoke(
        &db,
        &retrieve_request("legacy_retrieve", &item, None),
    ));

    assert_eq!(retrieved["contract_version"], "0.1");
    assert_eq!(retrieved["request_id"], "legacy_retrieve");
    assert_eq!(retrieved["ok"], Value::Bool(true));
    assert_eq!(
        retrieved["result"]["entries"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        retrieved["result"]["entries"][0]["content"],
        "legacy retrieve content"
    );
    assert_eq!(retrieved["result"]["entries_included"], 1);
    assert_eq!(retrieved["result"]["entries_omitted"], 0);
}

#[test]
fn legacy_v01_session_scope_unchanged() {
    let db = database_path("legacy-v01-session-scope");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    invoke(
        &db,
        &store_request("session_a", &item, "session-a", "session alpha content"),
    );
    invoke(
        &db,
        &store_request("session_b", &item, "session-b", "session beta content"),
    );

    let all = response(&invoke(&db, &retrieve_request("session_all", &item, None)));
    assert_eq!(all["result"]["entries"].as_array().map(Vec::len), Some(2));

    let one = response(&invoke(
        &db,
        &retrieve_request("session_one", &item, Some("session-b")),
    ));
    assert_eq!(one["result"]["entries"].as_array().map(Vec::len), Some(1));
    assert_eq!(one["result"]["entries"][0]["session_id"], "session-b");
    assert_eq!(
        one["result"]["entries"][0]["content"],
        "session beta content"
    );
}

#[test]
fn legacy_v01_cross_session_scope() {
    let db = database_path("legacy-v01-cross-session");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    invoke(
        &db,
        &store_request("cross_a", &item, "session-a", "visible across sessions"),
    );

    let retrieved = response(&invoke(
        &db,
        &retrieve_request("cross_b", &item, Some("session-b")),
    ));

    assert_eq!(retrieved["ok"], Value::Bool(true));
    assert_eq!(
        retrieved["result"]["entries"].as_array().map(Vec::len),
        Some(0)
    );
}

#[test]
fn legacy_v01_max_chars_unchanged() {
    let db = database_path("legacy-v01-max-chars");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    invoke(
        &db,
        &store_request("max_a", &item, "session-a", "first entry"),
    );
    invoke(
        &db,
        &store_request("max_b", &item, "session-a", "second entry"),
    );

    let mut request: Value = serde_json::from_str(&retrieve_request("max_retrieve", &item, None))
        .expect("retrieve request is JSON");
    request["payload"]["max_chars"] = Value::from(11);

    let retrieved = response(&invoke(&db, &request.to_string()));

    assert_eq!(retrieved["ok"], Value::Bool(true));
    assert_eq!(retrieved["result"]["entries_included"], 1);
    assert_eq!(retrieved["result"]["entries_omitted"], 1);
    assert_eq!(retrieved["result"]["entries"][0]["content"], "first entry");
}

#[test]
fn jsonl_first_request_only() {
    let db = database_path("jsonl-first-request-only");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let first = store_request("jsonl_first", &item, "session-first", "first JSONL request");
    let second = store_request(
        "jsonl_second",
        &item,
        "session-second",
        "second JSONL request must not run",
    );

    let mut child = Command::new(binary())
        .arg("--db")
        .arg(&db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("binary must start");

    let mut stdin = child.stdin.take().expect("stdin piped");
    stdin
        .write_all(format!("{first}\n{second}\n").as_bytes())
        .expect("both request lines must be writable");
    stdin.flush().expect("requests must be flushed");

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });

    let output = rx
        .recv_timeout(std::time::Duration::from_secs(3))
        .expect("process must finish without waiting for EOF")
        .expect("binary must exit");
    drop(stdin);

    let outcome = Outcome {
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        code: output.status.code().expect("exit code"),
    };
    let first_response = response(&outcome);

    assert_eq!(first_response["request_id"], "jsonl_first");
    assert_eq!(first_response["ok"], Value::Bool(true));

    let verified = response(&invoke(&db, &retrieve_request("jsonl_verify", &item, None)));
    let entries = verified["result"]["entries"]
        .as_array()
        .expect("entries array");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["content"], "first JSONL request");
}

#[test]
fn jsonl_no_eof_wait() {
    let db = database_path("jsonl-no-eof-wait");
    let _cleanup = Removal(db.clone());
    let request = store_request(
        "jsonl_no_eof",
        &work_item(),
        "session-no-eof",
        "respond before stdin EOF",
    );

    let mut child = Command::new(binary())
        .arg("--db")
        .arg(&db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("binary must start");

    let mut stdin = child.stdin.take().expect("stdin piped");
    stdin
        .write_all(format!("{request}\n").as_bytes())
        .expect("request line must be writable");
    stdin.flush().expect("request line must be flushed");

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });

    let output = rx
        .recv_timeout(std::time::Duration::from_secs(3))
        .expect("process must respond while stdin remains open")
        .expect("binary must exit");
    drop(stdin);

    let outcome = Outcome {
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        code: output.status.code().expect("exit code"),
    };
    let parsed = response(&outcome);

    assert_eq!(parsed["request_id"], "jsonl_no_eof");
    assert_eq!(parsed["ok"], Value::Bool(true));
}

#[test]
fn jsonl_single_response() {
    let db = database_path("jsonl-single-response");
    let _cleanup = Removal(db.clone());

    let outcome = invoke(
        &db,
        &format!(
            "{}\n{}\n",
            store_request("jsonl_single_first", &work_item(), "session-first", "first"),
            store_request(
                "jsonl_single_second",
                &work_item(),
                "session-second",
                "second"
            )
        ),
    );

    let parsed = response(&outcome);
    assert_eq!(parsed["request_id"], "jsonl_single_first");
    assert_eq!(outcome.stdout.lines().count(), 1);
}

#[test]
fn jsonl_stdout_protocol_only() {
    let db = database_path("jsonl-stdout-protocol-only");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let outcome = invoke(
        &db,
        &store_request(
            "jsonl_stdout",
            &item,
            "session-stdout",
            "stdout protocol payload",
        ),
    );
    let parsed = response(&outcome);

    assert_eq!(parsed["ok"], Value::Bool(true));
    assert_eq!(outcome.stdout.lines().count(), 1);
    assert!(!outcome.stdout.contains("memory-stdio:"));
    assert!(!outcome.stderr.contains("contract_version"));
    assert!(serde_json::from_str::<Value>(outcome.stdout.trim()).is_ok());
}

#[test]
fn v02_typed_store_persists_record() {
    let db = database_path("v02-store-persists");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let request_id = "v02_store_persists";

    let request = typed_store_request(request_id, &item);
    let expected_hash = request["payload"]["memory"]["content_hash"]
        .as_str()
        .expect("content_hash")
        .to_owned();

    let parsed = response(&invoke(&db, &request.to_string()));

    assert_eq!(parsed["contract_version"], "0.2");
    assert_eq!(parsed["request_id"], request_id);
    assert_eq!(parsed["ok"], Value::Bool(true));

    let memory_id = parsed["result"]["memory_id"].as_str().expect("memory_id");

    assert_eq!(memory_id.len(), 36);
    assert_eq!(
        Uuid::parse_str(memory_id)
            .expect("memory_id must be UUID")
            .to_string(),
        memory_id
    );

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");

    runtime.block_on(async {
        use sqlx::Row;

        let storage = SqliteStorage::open(&db).await.expect("storage must open");

        let memory_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
            .fetch_one(storage.pool())
            .await
            .expect("count typed memories");

        let receipt_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
            .fetch_one(storage.pool())
            .await
            .expect("count store receipts");

        assert_eq!(memory_count, 1);
        assert_eq!(receipt_count, 1);

        let receipt = sqlx::query(
            "SELECT request_id, request_digest, scope_key, memory_id
             FROM store_receipts WHERE request_id = ?",
        )
        .bind(request_id)
        .fetch_one(storage.pool())
        .await
        .expect("store receipt must exist");

        assert_eq!(receipt.get::<String, _>("request_id"), request_id);
        assert_eq!(receipt.get::<String, _>("memory_id"), memory_id);

        for field in ["request_digest", "scope_key"] {
            let value = receipt.get::<String, _>(field);
            assert_eq!(value.len(), 64, "{field}");
            assert!(
                value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "{field} must be lowercase hexadecimal"
            );
        }

        assert!(storage.get_typed_memory(&item, memory_id).await
            .expect("unauthenticated compatibility lookup must be safe").is_none(),
            "restricted typed records must not pass the unauthenticated compatibility read");
        let root_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories WHERE memory_id = ? AND provenance_node_id IS NOT NULL")
            .bind(memory_id).fetch_one(storage.pool()).await.expect("C/P root must be persisted");
        assert_eq!(root_count, 1);

        let persisted_hash: String = sqlx::query_scalar("SELECT content_hash FROM typed_memories WHERE memory_id = ?")
            .bind(memory_id).fetch_one(storage.pool()).await.expect("persisted content hash");
        assert_eq!(persisted_hash, expected_hash);
    });
}

#[test]
fn v02_typed_store_rejects_invalid_envelope() {
    let db = database_path("v02-store-invalid-envelope");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let mut invalid_schema = typed_store_request("v02_schema_invalid", &item);
    invalid_schema["payload"]["memory"]["schema_version"] = Value::from(2);
    let rejected = response(&invoke(&db, &invalid_schema.to_string()));
    assert_eq!(error_code(&rejected), "INVALID_TYPED_MEMORY");

    let mut forbidden_field = typed_store_request("v02_forbidden_field", &item);
    forbidden_field["payload"]["memory"]["memory_id"] = Value::String("forbidden".to_owned());
    let rejected = response(&invoke(&db, &forbidden_field.to_string()));
    assert_eq!(error_code(&rejected), "INVALID_TYPED_MEMORY");
}

#[test]
fn v02_typed_store_rejects_unknown_kind() {
    let db = database_path("v02-store-unknown-kind");
    let _cleanup = Removal(db.clone());
    let mut request = typed_store_request("v02_unknown_kind", &work_item());
    request["payload"]["memory"]["kind"] = Value::String("unknown_kind".to_owned());

    let rejected = response(&invoke(&db, &request.to_string()));

    assert_eq!(error_code(&rejected), "UNKNOWN_MEMORY_KIND");
}

#[test]
fn v02_typed_store_rejects_malformed_content_hash() {
    let db = database_path("v02-store-invalid-content-hash");
    let _cleanup = Removal(db.clone());
    let mut request = typed_store_request("v02_bad_hash", &work_item());
    request["payload"]["memory"]["content_hash"] =
        Value::String("ABCDEF-not-a-valid-hash".to_owned());

    let rejected = response(&invoke(&db, &request.to_string()));

    assert_error_message(
        &rejected,
        "INVALID_TYPED_MEMORY",
        "INVALID_TYPED_MEMORY: content_hash does not match the v0.2 flat preimage digest",
    );
}

#[test]
fn v02_typed_retrieve_returns_stored_record() {
    let db = database_path("v02-retrieve-stored");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let store_request = typed_store_request("v02_retrieve_seed", &item);
    let expected_hash = store_request["payload"]["memory"]["content_hash"]
        .as_str()
        .expect("content_hash")
        .to_owned();

    let stored = response(&invoke(&db, &store_request.to_string()));

    assert_eq!(stored["ok"], Value::Bool(true));
    assert_eq!(stored["request_id"], "v02_retrieve_seed");

    let memory_id = stored["result"]["memory_id"]
        .as_str()
        .expect("memory_id")
        .to_owned();

    let retrieve_request = typed_retrieve_request("v02_retrieve_stored", &item);

    let retrieved = response(&invoke(&db, &retrieve_request.to_string()));

    assert_eq!(retrieved["contract_version"], "0.2");
    assert_eq!(retrieved["request_id"], "v02_retrieve_stored");
    assert_eq!(retrieved["ok"], Value::Bool(true));

    let memories = retrieved["result"]["memories"]
        .as_array()
        .expect("memories array");

    assert_eq!(memories.len(), 1, "{retrieved}");
    assert_eq!(memories[0]["memory_id"], memory_id);
    assert_eq!(memories[0]["kind"], "invariant");
    assert_eq!(memories[0]["content_hash"], expected_hash);

    assert_eq!(memories[0]["content_hash"].as_str().unwrap().len(), 64);
    assert!(memories[0]["content_hash"]
        .as_str()
        .unwrap()
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");

    runtime.block_on(async {
        let storage = SqliteStorage::open(&db).await.expect("storage must open");

        let records = storage
            .list_typed_memories(
                &item,
                ai_memory_adapter::storage::typed_memory::TypedMemoryFilter {
                    kind: Some("invariant".to_owned()),
                    ..Default::default()
                },
            )
            .await
            .expect("list typed memories");

        assert!(
            records.is_empty(),
            "unauthenticated typed list must not expose restricted records"
        );
    });
}

#[test]
fn v02_retrieve_requires_scope() {
    let db = database_path("v02-retrieve-requires-scope");
    let _cleanup = Removal(db.clone());

    let request = serde_json::json!({
        "contract_version": "0.2",
        "request_id": "v02_retrieve_missing_scope",
        "operation": "retrieve",
        "payload": {
            "query": "typed retrieval without scope"
        }
    });

    let parsed = response(&invoke(&db, &request.to_string()));

    assert_error_message(
        &parsed,
        "CAPABILITY_MISSING",
        "a verified capability is required for v0.2 typed store/retrieve",
    );
}

#[test]
fn v01_rejects_v02_only_fields() {
    let db = database_path("v01-rejects-v02-only-fields");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let mut memory_field = serde_json::from_str::<Value>(&store_request(
        "v01_memory_field",
        &item,
        "session-001",
        "v0.1 request with v0.2 memory",
    ))
    .expect("store request is JSON");
    memory_field["payload"]["memory"] =
        typed_store_request("fixture", &item)["payload"]["memory"].clone();

    let rejected = response(&invoke(&db, &memory_field.to_string()));
    assert_error_message(
        &rejected,
        "INVALID_REQUEST",
        "v0.1 request contains v0.2-only fields or typed-record semantics",
    );

    let mut repository_field = serde_json::from_str::<Value>(&store_request(
        "v01_repository_field",
        &item,
        "session-001",
        "v0.1 request with repository scope",
    ))
    .expect("store request is JSON");
    repository_field["payload"]["scope"] = serde_json::json!({
        "work_item_id": item,
        "repository": "oahcom/ai-memory-adapter"
    });

    let rejected = response(&invoke(&db, &repository_field.to_string()));
    assert_error_message(
        &rejected,
        "INVALID_REQUEST",
        "v0.1 request contains v0.2-only fields or typed-record semantics",
    );
}

#[test]
fn unsupported_operation_is_version_independent() {
    let db = database_path("unsupported-operation-version-independent");
    let _cleanup = Removal(db.clone());

    let operations = [
        "store_typed",
        "retrieve_typed",
        "record_convergence",
        "retrieve_convergence",
        "frobnicate",
        "explode",
    ];

    for version in ["0.1", "0.2"] {
        for operation in operations {
            let request = serde_json::json!({
                "contract_version": version,
                "request_id": format!("unsupported_{version}_{operation}"),
                "operation": operation,
                "payload": {}
            });
            let parsed = response(&invoke(&db, &request.to_string()));
            assert_eq!(error_code(&parsed), "INVALID_OPERATION");
            let expected = format!("unsupported operation: {operation}");
            assert_eq!(parsed["error"]["message"], expected);
            let message = parsed["error"]["message"].as_str().expect("error message");
            assert!(!message.contains("registered"));
            assert!(!message.contains("reserved"));
            assert!(!message.contains("not implemented"));
        }
    }
}

#[test]
fn v01_v02_version_separation() {
    let db = database_path("v01-v02-version-separation");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    // Scenario 1: v0.1 Store retains its original success envelope and result shape.
    let v01_store = response(&invoke(
        &db,
        &store_request(
            "separation_v01_store",
            &item,
            "separation-session",
            "v0.1 stored content",
        ),
    ));
    assert_eq!(v01_store["contract_version"], "0.1");
    assert_eq!(v01_store["request_id"], "separation_v01_store");
    assert_eq!(v01_store["ok"], Value::Bool(true));
    assert!(v01_store["result"]["memory_id"].as_str().is_some());
    assert!(v01_store.get("error").is_none());

    // Scenario 2: v0.1 Retrieve continues to retrieve the v0.1 stored record.
    let v01_retrieve = response(&invoke(
        &db,
        &retrieve_request("separation_v01_retrieve", &item, None),
    ));
    assert_eq!(v01_retrieve["contract_version"], "0.1");
    assert_eq!(v01_retrieve["request_id"], "separation_v01_retrieve");
    assert_eq!(v01_retrieve["ok"], Value::Bool(true));
    assert_eq!(
        v01_retrieve["result"]["entries"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        v01_retrieve["result"]["entries"][0]["content"],
        "v0.1 stored content"
    );

    // Scenario 3: a valid v0.2 typed Store persists successfully.
    let v02_store = response(&invoke(
        &db,
        &typed_store_request("separation_v02_store", &item).to_string(),
    ));
    assert_eq!(v02_store["contract_version"], "0.2");
    assert_eq!(v02_store["request_id"], "separation_v02_store");
    assert_eq!(v02_store["ok"], Value::Bool(true));
    assert!(v02_store["result"]["memory_id"].as_str().is_some());

    // Scenario 4: an invalid v0.2 typed envelope fails schema validation first.
    let mut invalid_typed = typed_store_request("separation_v02_invalid", &item);
    invalid_typed["payload"]["memory"]["schema_version"] = Value::from(2);
    let v02_invalid = response(&invoke(&db, &invalid_typed.to_string()));
    assert_eq!(v02_invalid["contract_version"], "0.2");
    assert_eq!(v02_invalid["request_id"], "separation_v02_invalid");
    assert_eq!(error_code(&v02_invalid), "INVALID_TYPED_MEMORY");

    // Scenario 5: a valid v0.2 Retrieve returns the previously stored record.
    let v02_retrieve = response(&invoke(
        &db,
        &typed_retrieve_request("separation_v02_retrieve", &item).to_string(),
    ));
    assert_eq!(v02_retrieve["contract_version"], "0.2");
    assert_eq!(v02_retrieve["request_id"], "separation_v02_retrieve");
    assert_eq!(v02_retrieve["ok"], Value::Bool(true));
    assert_eq!(
        v02_retrieve["result"]["memories"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(v02_retrieve["result"]["memories"][0]["kind"], "invariant");

    // Scenario 6: v0.1 rejects v0.2-only fields before operation-specific processing.
    let mut v01_with_memory = serde_json::from_str::<Value>(&store_request(
        "separation_v01_v02_field",
        &item,
        "separation-session",
        "must be rejected",
    ))
    .expect("store request is JSON");
    v01_with_memory["payload"]["memory"] =
        typed_store_request("fixture", &item)["payload"]["memory"].clone();

    let v01_rejected = response(&invoke(&db, &v01_with_memory.to_string()));
    assert_eq!(v01_rejected["contract_version"], "0.1");
    assert_eq!(v01_rejected["request_id"], "separation_v01_v02_field");
    assert_error_message(
        &v01_rejected,
        "INVALID_REQUEST",
        "v0.1 request contains v0.2-only fields or typed-record semantics",
    );
}

#[test]
fn v01_store_is_idempotent_and_scoped_by_work_item() {
    let db = database_path("v01-store-idempotent");
    let _cleanup = Removal(db.clone());
    let first_item = work_item();
    let second_item = work_item();
    let request = store_request("v01_stable_request", &first_item, "session", "same payload");

    let first = response(&invoke(&db, &request));
    assert_eq!(first["ok"], Value::Bool(true));
    let first_id = first["result"]["memory_id"].as_str().unwrap().to_owned();
    let replay = response(&invoke(&db, &request));
    assert_eq!(replay["result"]["memory_id"], first_id);

    let mut conflict: Value = serde_json::from_str(&request).unwrap();
    conflict["payload"]["content"] = Value::String("different payload".into());
    assert_eq!(
        error_code(&response(&invoke(&db, &conflict.to_string()))),
        "IDEMPOTENCY_CONFLICT"
    );

    let cross_scope = store_request(
        "v01_stable_request",
        &second_item,
        "session",
        "same payload",
    );
    assert_eq!(
        error_code(&response(&invoke(&db, &cross_scope))),
        "IDEMPOTENCY_CONFLICT"
    );

    let isolated = response(&invoke(
        &db,
        &store_request(
            "v01_other_work_item",
            &second_item,
            "session",
            "same payload",
        ),
    ));
    assert_eq!(isolated["ok"], Value::Bool(true));
    assert_ne!(isolated["result"]["memory_id"], first_id);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let storage = SqliteStorage::open(&db).await.expect("storage");
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
            .fetch_one(storage.pool())
            .await
            .expect("memory count");
        assert_eq!(count, 2, "replay and conflicts must not add rows");
        for item in [&first_item, &second_item] {
            let scoped: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE work_item_id = ?")
                    .bind(item)
                    .fetch_one(storage.pool())
                    .await
                    .expect("scoped memory count");
            assert_eq!(scoped, 1, "each WorkItem must retain only its own row");
        }
    });
}

#[test]
fn v02_typed_store_is_idempotent_per_request_id() {
    let db = database_path("v02-store-idempotent");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let request_id = "v02_store_idempotent";

    let request = typed_store_request(request_id, &item);

    let first = response(&invoke(&db, &request.to_string()));
    assert_eq!(first["ok"], Value::Bool(true));
    assert_eq!(first["request_id"], request_id);

    let first_memory_id = first["result"]["memory_id"]
        .as_str()
        .expect("first memory_id")
        .to_owned();

    assert_eq!(first_memory_id.len(), 36);
    assert_eq!(
        Uuid::parse_str(&first_memory_id).expect("UUID").to_string(),
        first_memory_id
    );

    let second = response(&invoke(&db, &request.to_string()));

    assert_eq!(second["contract_version"], "0.2");
    assert_eq!(second["request_id"], request_id);
    assert_eq!(second["ok"], Value::Bool(true));

    let second_memory_id = second["result"]["memory_id"]
        .as_str()
        .expect("replayed memory_id");

    assert_eq!(
        second_memory_id, first_memory_id,
        "replaying the same request_id must return the original memory_id"
    );

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");

    runtime.block_on(async {
        use sqlx::Row;

        let storage = SqliteStorage::open(&db).await.expect("storage must open");

        let memory_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
            .fetch_one(storage.pool())
            .await
            .expect("count typed memories");

        let receipt_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
            .fetch_one(storage.pool())
            .await
            .expect("count store receipts");

        assert_eq!(
            memory_count, 1,
            "replay must not create a second typed memory"
        );
        assert_eq!(receipt_count, 1, "replay must not create a second receipt");

        let receipt = sqlx::query(
            "SELECT request_id, request_digest, scope_key, memory_id
             FROM store_receipts WHERE request_id = ?",
        )
        .bind(request_id)
        .fetch_one(storage.pool())
        .await
        .expect("receipt must exist");

        assert_eq!(receipt.get::<String, _>("request_id"), request_id);
        assert_eq!(receipt.get::<String, _>("memory_id"), first_memory_id);

        for field in ["request_digest", "scope_key"] {
            let value = receipt.get::<String, _>(field);
            assert_eq!(value.len(), 64, "{field}");
            assert!(
                value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "{field} must be lowercase hexadecimal"
            );
        }

        assert!(storage
            .get_typed_memory(&item, &first_memory_id)
            .await
            .expect("unauthenticated compatibility lookup must be safe")
            .is_none());
    });
}

struct KeyRemoval(PathBuf);

impl Drop for KeyRemoval {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn signed_capability(
    role: &str,
    operations: &[&str],
    work_items: &[&str],
    sessions: &[&str],
    key: &[u8],
) -> Value {
    let mut capability = serde_json::json!({
        "capability_id": format!("test-capability-{}", Uuid::new_v4()),
        "issuer": "SO",
        "audience": "ma.memory-adapter",
        "subject": "stdio-protocol-test",
        "role": role,
        "work_item_ids": work_items,
        "session_ids": sessions,
        "operations": operations,
        "expires_at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_secs() + 3600,
        "max_spawn_depth": 1,
        "current_spawn_depth": 0,
        "signature": ""
    });

    let parsed: Capability =
        serde_json::from_value(capability.clone()).expect("capability structure");

    let signing_bytes = canonical_signing_bytes(&parsed);
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC key");
    mac.update(&signing_bytes);

    let signature = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();

    capability["signature"] = Value::String(signature);
    capability
}

fn invoke_signed(db: &Path, request: &Value, key: &[u8]) -> Outcome {
    let key_path =
        std::env::temp_dir().join(format!("ma-stdio-capability-key-{}.bin", Uuid::new_v4()));
    let _key_cleanup = KeyRemoval(key_path.clone());

    std::fs::write(&key_path, key).expect("write capability key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    let mut command = Command::new(binary());
    command
        .arg("--db")
        .arg(db)
        .env("MA_CAPABILITY_KEY_FILE", &key_path)
        .env("MA_REQUIRE_CAPABILITY", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().expect("binary must start");
    child
        .stdin
        .as_mut()
        .expect("stdin piped")
        .write_all(format!("{request}\n").as_bytes())
        .expect("request must be writable");

    let output = child.wait_with_output().expect("binary must exit");

    Outcome {
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        code: output.status.code().expect("exit code"),
    }
}

fn compile_request(request_id: &str, work_item: &str) -> Value {
    serde_json::json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "operation": "retrieve",
        "payload": {
            "capability": "compile_context",
            "scope": {
                "repository": "oahcom/ai-memory-adapter",
                "work_item_id": work_item
            }
        }
    })
}

fn attach_capability(mut request: Value, capability: Value) -> Value {
    request["capability"] = capability;
    request
}

#[test]
fn compile_context_worker_capability_returns_typed_result() {
    let db = database_path("compile-context-worker");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let key = [0x5au8; 32];

    let capability = signed_capability(
        "Worker",
        &["memory.retrieve", "retrieve"],
        &[&item],
        &["session-001"],
        &key,
    );

    let request = attach_capability(compile_request("compile_worker_001", &item), capability);

    let outcome = invoke_signed(&db, &request, &key);
    let result = response(&outcome);

    assert_eq!(result["ok"], Value::Bool(true), "{result}");
    assert_eq!(result["contract_version"], "0.2");
    assert_eq!(result["request_id"], "compile_worker_001");
    assert_eq!(result["result"]["work_item_id"], item);
    assert_eq!(result["result"]["role"], "implementer");
}

#[test]
fn compile_context_rejects_work_item_outside_capability_scope() {
    let db = database_path("compile-context-scope-denied");
    let _cleanup = Removal(db.clone());
    let allowed_item = work_item();
    let requested_item = work_item();
    let key = [0x5bu8; 32];

    let capability = signed_capability(
        "Worker",
        &["memory.retrieve", "retrieve"],
        &[&allowed_item],
        &["session-001"],
        &key,
    );

    let request = attach_capability(
        compile_request("compile_scope_denied_001", &requested_item),
        capability,
    );

    let result = response(&invoke_signed(&db, &request, &key));

    assert_eq!(error_code(&result), "CAPABILITY_SCOPE_DENIED");
    assert!(!result.to_string().contains(&requested_item));
}

#[test]
fn compile_context_rejects_capability_without_retrieve_operation() {
    let db = database_path("compile-context-operation-denied");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let key = [0x5cu8; 32];

    let capability = signed_capability(
        "Worker",
        &["memory.store"],
        &[&item],
        &["session-001"],
        &key,
    );

    let request = attach_capability(
        compile_request("compile_operation_denied_001", &item),
        capability,
    );

    let result = response(&invoke_signed(&db, &request, &key));

    assert_eq!(error_code(&result), "CAPABILITY_OPERATION_DENIED");
    assert!(!result.to_string().contains(&item));
}

#[test]
fn compile_context_reviewer_does_not_return_legacy_implementer_store_record() {
    let db = database_path("compile-context-reviewer-isolation");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let key = [0x5du8; 32];
    let session = "session-reviewer-isolation";
    let private_content = "IMPLEMENTER-SELF-REPORT-MUST-NOT-APPEAR-IN-REVIEWER-CONTEXT";

    // Seed a legacy v0.1 execution_result using a signed Worker capability.
    let worker_capability = signed_capability(
        "Worker",
        &["memory.store", "store"],
        &[&item],
        &[session],
        &key,
    );

    let mut store = serde_json::from_str::<Value>(&store_request(
        "reviewer_seed_001",
        &item,
        session,
        private_content,
    ))
    .expect("v0.1 store request");

    store["capability"] = worker_capability;

    let seeded = response(&invoke_signed(&db, &store, &key));
    assert_eq!(seeded["ok"], Value::Bool(true), "{seeded}");

    // Compile with a separate Reviewer capability, restricted to retrieve.
    let reviewer_capability = signed_capability(
        "Reviewer",
        &["memory.retrieve", "retrieve"],
        &[&item],
        &[session],
        &key,
    );

    let request = attach_capability(
        compile_request("reviewer_compile_001", &item),
        reviewer_capability,
    );

    let result = response(&invoke_signed(&db, &request, &key));

    assert_eq!(result["ok"], Value::Bool(true), "{result}");
    assert_eq!(result["result"]["role"], "reviewer");
    assert!(
        !result.to_string().contains(private_content),
        "legacy implementer record must not appear in typed reviewer context"
    );
}
