//! WI-01 contract-version and JSONL acceptance tests.
//!
//! These tests exercise the compiled memory-stdio process and a real SQLite
//! database. They intentionally live separately from the legacy protocol tests.

use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use serde_json::{json, Value};
use uuid::Uuid;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_memory-stdio")
}

fn database_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ma-stdio-v02-{label}-{}.sqlite3", Uuid::new_v4()))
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

fn spawn(db: &Path) -> Child {
    Command::new(binary())
        .arg("--db")
        .arg(db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("memory-stdio must start")
}

fn invoke(db: &Path, input: &str) -> Outcome {
    let mut child = spawn(db);
    child
        .stdin
        .as_mut()
        .expect("stdin is piped")
        .write_all(input.as_bytes())
        .expect("request must be writable");
    drop(child.stdin.take());

    let output = child.wait_with_output().expect("memory-stdio must exit");
    Outcome {
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        code: output.status.code().expect("process has an exit code"),
    }
}

fn response(outcome: &Outcome) -> Value {
    let lines: Vec<&str> = outcome
        .stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();

    assert_eq!(
        lines.len(),
        1,
        "expected exactly one stdout response line, got {:?}",
        outcome.stdout
    );
    assert_eq!(
        outcome.code, 0,
        "protocol response must exit successfully; stderr: {:?}",
        outcome.stderr
    );
    serde_json::from_str(lines[0]).expect("response line must be valid JSON")
}

fn store_request(request_id: &str, work_item_id: &str, session_id: &str, content: &str) -> String {
    json!({
        "contract_version": "0.1",
        "request_id": request_id,
        "operation": "store",
        "payload": {
            "work_item_id": work_item_id,
            "session_id": session_id,
            "content": content,
            "provenance": {
                "source_type": "execution_result",
                "source_id": session_id,
                "captured_at": "2026-11-21T10:00:00Z"
            },
            "metadata": {"owner": "wi-01-test"}
        }
    })
    .to_string()
}

fn retrieve_request(
    request_id: &str,
    work_item_id: &str,
    session_id: Option<&str>,
    max_chars: Option<usize>,
) -> String {
    let mut payload = json!({
        "work_item_id": work_item_id,
        "query": "WI-01 acceptance test content",
        "limit": 10,
        "threshold": 0.0
    });

    if let Some(session_id) = session_id {
        payload["session_id"] = Value::String(session_id.to_owned());
    }
    if let Some(max_chars) = max_chars {
        payload["max_chars"] = json!(max_chars);
    }

    json!({
        "contract_version": "0.1",
        "request_id": request_id,
        "operation": "retrieve",
        "payload": payload
    })
    .to_string()
}

fn work_item() -> String {
    format!("wi_{}", Uuid::new_v4())
}

fn assert_ok(value: &Value) {
    assert_eq!(value["ok"], Value::Bool(true), "{value}");
}

fn assert_error_code(value: &Value, expected: &str) {
    assert_eq!(value["ok"], Value::Bool(false), "{value}");
    assert_eq!(value["error"]["code"].as_str(), Some(expected), "{value}");
}

#[test]
fn legacy_v01_store_unchanged() {
    let db = database_path("legacy-store");
    let _removal = Removal(db.clone());
    let request = store_request(
        "legacy-store-001",
        &work_item(),
        "session-a",
        "legacy-store-marker",
    );

    let outcome = invoke(&db, &format!("{request}\n"));
    let value = response(&outcome);

    assert_ok(&value);
    assert_eq!(value["contract_version"], "0.1");
    assert_eq!(value["request_id"], "legacy-store-001");
    assert!(
        value.to_string().contains("memory_id"),
        "successful legacy store must return a memory_id: {value}"
    );
}

#[test]
fn legacy_v01_retrieve_unchanged() {
    let db = database_path("legacy-retrieve");
    let _removal = Removal(db.clone());
    let item = work_item();

    let stored = invoke(
        &db,
        &format!(
            "{}\n",
            store_request(
                "legacy-retrieve-store",
                &item,
                "session-a",
                "legacy-retrieve-marker"
            )
        ),
    );
    assert_ok(&response(&stored));

    let retrieved = invoke(
        &db,
        &format!(
            "{}\n",
            retrieve_request("legacy-retrieve-get", &item, None, None)
        ),
    );
    let value = response(&retrieved);

    assert_ok(&value);
    assert_eq!(value["contract_version"], "0.1");
    assert_eq!(value["request_id"], "legacy-retrieve-get");
    assert!(
        value.to_string().contains("legacy-retrieve-marker"),
        "retrieve must return the stored legacy content: {value}"
    );
}

#[test]
fn legacy_v01_session_scope_unchanged() {
    let db = database_path("legacy-session-scope");
    let _removal = Removal(db.clone());
    let item = work_item();

    for (request_id, session, content) in [
        ("session-store-a", "session-a", "session-a-marker"),
        ("session-store-b", "session-b", "session-b-marker"),
    ] {
        let stored = invoke(
            &db,
            &format!("{}\n", store_request(request_id, &item, session, content)),
        );
        assert_ok(&response(&stored));
    }

    let retrieved = invoke(
        &db,
        &format!(
            "{}\n",
            retrieve_request("session-get-a", &item, Some("session-a"), None)
        ),
    );
    let value = response(&retrieved);
    let serialized = value.to_string();

    assert_ok(&value);
    assert!(serialized.contains("session-a-marker"), "{value}");
    assert!(!serialized.contains("session-b-marker"), "{value}");
}

#[test]
fn legacy_v01_cross_session_scope() {
    let db = database_path("legacy-cross-session");
    let _removal = Removal(db.clone());
    let item = work_item();

    for (request_id, session, content) in [
        ("cross-store-a", "session-a", "cross-session-a-marker"),
        ("cross-store-b", "session-b", "cross-session-b-marker"),
    ] {
        let stored = invoke(
            &db,
            &format!("{}\n", store_request(request_id, &item, session, content)),
        );
        assert_ok(&response(&stored));
    }

    let retrieved = invoke(
        &db,
        &format!("{}\n", retrieve_request("cross-get-all", &item, None, None)),
    );
    let value = response(&retrieved);
    let serialized = value.to_string();

    assert_ok(&value);
    assert!(serialized.contains("cross-session-a-marker"), "{value}");
    assert!(serialized.contains("cross-session-b-marker"), "{value}");
}

#[test]
fn legacy_v01_max_chars_unchanged() {
    let db = database_path("legacy-max-chars");
    let _removal = Removal(db.clone());
    let item = work_item();

    let stored = invoke(
        &db,
        &format!(
            "{}\n",
            store_request(
                "max-chars-store",
                &item,
                "session-a",
                "max-chars-content-marker"
            )
        ),
    );
    assert_ok(&response(&stored));

    let retrieved = invoke(
        &db,
        &format!(
            "{}\n",
            retrieve_request("max-chars-get", &item, None, Some(4))
        ),
    );
    let value = response(&retrieved);

    assert_ok(&value);
    let serialized = value.to_string();
    assert!(
        !serialized.contains("max-chars-content-marker"),
        "max_chars must bound returned content: {value}"
    );
}

#[test]
fn jsonl_first_request_only() {
    let db = database_path("first-request");
    let _removal = Removal(db.clone());
    let item = work_item();
    let first = store_request(
        "first-request-id",
        &item,
        "session-a",
        "first-request-marker",
    );
    let second = store_request(
        "second-request-id",
        &item,
        "session-a",
        "second-request-marker",
    );

    let outcome = invoke(&db, &format!("{first}\n{second}\n"));
    let value = response(&outcome);

    assert_eq!(value["request_id"], "first-request-id");
    assert!(
        !outcome.stdout.contains("second-request-id"),
        "the second request must not be processed: {:?}",
        outcome.stdout
    );
}

#[test]
fn jsonl_no_eof_wait() {
    let db = database_path("no-eof-wait");
    let _removal = Removal(db.clone());
    let item = work_item();
    let request = format!(
        "{}\n",
        store_request(
            "open-stdin-request",
            &item,
            "session-a",
            "open-stdin-marker"
        )
    );

    let mut child = spawn(&db);
    let mut stdin = child.stdin.take().expect("stdin is piped");
    stdin
        .write_all(request.as_bytes())
        .expect("complete request line must be writable");

    let stdout = child.stdout.take().expect("stdout is piped");
    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line);
        let _ = sender.send(result.map(|_| line));
    });

    let received = receiver.recv_timeout(Duration::from_secs(5));
    drop(stdin);

    let line = match received {
        Ok(Ok(line)) => line,
        Ok(Err(error)) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            panic!("failed reading response while stdin remained open: {error}");
        }
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            panic!("no response before stdin EOF (bounded wait): {error}");
        }
    };

    let status = child.wait().expect("child must exit after stdin closes");
    reader.join().expect("stdout reader thread must finish");
    assert_eq!(status.code(), Some(0));

    let value: Value = serde_json::from_str(line.trim_end())
        .expect("response must be valid JSON before stdin is closed");
    assert_ok(&value);
    assert_eq!(value["request_id"], "open-stdin-request");
}

#[test]
fn jsonl_single_response() {
    let db = database_path("single-response");
    let _removal = Removal(db.clone());
    let item = work_item();
    let first = store_request(
        "single-response-first",
        &item,
        "session-a",
        "single-response-marker",
    );
    let second = store_request(
        "single-response-second",
        &item,
        "session-a",
        "must-not-be-stored",
    );

    let outcome = invoke(&db, &format!("{first}\n{second}\n"));
    let nonempty_lines: Vec<&str> = outcome
        .stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();

    assert_eq!(nonempty_lines.len(), 1, "{:?}", outcome.stdout);
    let value: Value = serde_json::from_str(nonempty_lines[0]).expect("one JSON response");
    assert_eq!(value["request_id"], "single-response-first");
}

#[test]
fn jsonl_stdout_protocol_only() {
    let db = database_path("stdout-only");
    let _removal = Removal(db.clone());
    let request = store_request(
        "stdout-only-request",
        &work_item(),
        "session-a",
        "stdout-only-marker",
    );

    let outcome = invoke(&db, &format!("{request}\n"));
    let value = response(&outcome);

    assert_ok(&value);
    assert_eq!(outcome.stdout.trim().lines().count(), 1);
    assert!(
        !outcome.stdout.contains("diagnostic"),
        "stdout must contain only the protocol response: {:?}",
        outcome.stdout
    );
}

#[test]
fn v01_v02_version_separation() {
    let db = database_path("version-separation");
    let _removal = Removal(db.clone());
    let item = work_item();

    let legacy_request = store_request(
        "version-v01-request",
        &item,
        "session-a",
        "version-v01-marker",
    );
    let legacy = invoke(&db, &format!("{legacy_request}\n"));
    let legacy_value = response(&legacy);

    assert_ok(&legacy_value);
    assert_eq!(legacy_value["contract_version"], "0.1");
    assert_eq!(legacy_value["request_id"], "version-v01-request");

    // Typed-memory fields are not part of the v0.1 store contract.
    let typed_v01 = json!({
        "contract_version": "0.1",
        "request_id": "typed-under-v01",
        "operation": "store",
        "payload": {
            "work_item_id": item,
            "memory": {
                "memory_id": Uuid::new_v4().to_string(),
                "kind": "decision",
                "schema_version": 1,
                "content_hash": format!("sha256:{}", "a".repeat(64)),
                "created_at": "2026-11-21T10:00:00Z",
                "created_by": "wi-01-test",
                "provenance": {},
                "verification_status": "unverified",
                "payload": {}
            }
        }
    });
    let rejected = invoke(&db, &format!("{typed_v01}\n"));
    let rejected_value = response(&rejected);

    assert_error_code(&rejected_value, "INVALID_REQUEST");
    assert_eq!(rejected_value["contract_version"], "0.1");
    assert_eq!(rejected_value["request_id"], "typed-under-v01");

    // This satisfies the WI-01 v0.2 structural validator. Typed persistence
    // is deferred, so a supported record_type reaches the staged STORAGE_ERROR.
    let typed_v02 = json!({
        "contract_version": "0.2",
        "request_id": "typed-under-v02",
        "operation": "store",
        "payload": {
            "scope": {
                "work_item_id": item,
                "repository": "oahcom/ai-memory-adapter"
            },
            "memory": {
                "memory_id": Uuid::new_v4().to_string(),
                "record_id": "wi-01-v02-record-001",
                "record_type": "Invariant",
                "schema_version": 1,
                "content_hash": format!("sha256:{}", "a".repeat(64)),
                "created_at": "2026-11-21T10:00:00Z",
                "created_by": "wi-01-test",
                "provenance": {
                    "source": "wi-01-acceptance-test",
                    "work_item_id": item
                },
                "verification_status": "unverified",
                "payload": {}
            }
        }
    });
    let v02 = invoke(&db, &format!("{typed_v02}\n"));
    let v02_value = response(&v02);

    assert_error_code(&v02_value, "STORAGE_ERROR");
    assert_eq!(v02_value["contract_version"], "0.2");
    assert_eq!(v02_value["request_id"], "typed-under-v02");
}

#[test]
fn complete_first_jsonl_line_is_answered_before_stdin_eof() {
    let db = database_path("first-line-before-eof");
    let _removal = Removal(db.clone());
    let request_id = "first-line-before-eof-request";
    let request = retrieve_request(request_id, &work_item(), None, None);

    let mut child = spawn(&db);
    let stdout = child.stdout.take().expect("child stdout must be piped");
    let (sender, receiver) = mpsc::channel();

    let reader = thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line);
        let _ = sender.send(result.map(|bytes| (bytes, line)));
    });

    // Deliberately retain child.stdin: EOF is not sent after this write.
    let write_result = child
        .stdin
        .as_mut()
        .expect("child stdin must be piped")
        .write_all(format!("{request}\n").as_bytes());

    if let Err(error) = write_result {
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader.join();
        panic!("complete JSONL request must be writable: {error}");
    }

    // The response must arrive while the parent still owns the open stdin pipe.
    let received = receiver.recv_timeout(Duration::from_secs(5));

    // Reap the child on both the response and timeout paths. If it has already
    // exited after answering, kill() may fail harmlessly; wait() still reaps it.
    let _ = child.kill();
    let _status = child.wait().expect("child must be reaped");
    assert!(
        reader.join().is_ok(),
        "stdout reader thread must terminate after the child is reaped"
    );

    let line = match received {
        Ok(Ok((bytes, line))) if bytes > 0 => line,
        Ok(Ok((_bytes, _line))) => {
            panic!("child closed stdout without returning a response line")
        }
        Ok(Err(error)) => panic!("reading the response line failed: {error}"),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!("child did not answer the complete first line before stdin EOF")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("stdout reader disconnected before returning a response")
        }
    };

    assert!(
        line.ends_with('\n'),
        "response must be a complete JSONL line: {line:?}"
    );
    let value: Value =
        serde_json::from_str(line.trim_end()).expect("response line must be valid JSON");

    assert_ok(&value);
    assert_eq!(value["contract_version"], "0.1");
    assert_eq!(value["request_id"], request_id);
}

#[tokio::test]
async fn typed_memory_schema_rejects_invalid_kind() {
    let db = database_path("invalid-typed-kind");
    let _removal = Removal(db.clone());
    let item = work_item();

    for (request_id, record_type) in [
        ("typed-kind-frozen-spec", "FrozenSpec"),
        ("typed-kind-unknown", "not_a_kind"),
    ] {
        let request = json!({
            "contract_version": "0.2",
            "request_id": request_id,
            "operation": "store",
            "payload": {
                "scope": {
                    "work_item_id": item,
                    "repository": "oahcom/ai-memory-adapter"
                },
                "memory": {
                    "memory_id": Uuid::new_v4().to_string(),
                    "record_id": format!("record-{request_id}"),
                    "record_type": record_type,
                    "schema_version": 1,
                    "content_hash": format!("sha256:{}", "b".repeat(64)),
                    "created_at": "2026-11-21T10:00:00Z",
                    "created_by": "wi-01-test",
                    "provenance": {
                        "source": "wi-01-invalid-kind-test",
                        "work_item_id": item
                    },
                    "verification_status": "unverified",
                    "payload": {}
                }
            }
        });

        let outcome = invoke(&db, &format!("{}\n", request));
        let value = response(&outcome);

        assert_error_code(&value, "UNKNOWN_MEMORY_KIND");
        assert_eq!(value["contract_version"], "0.2");
        assert_eq!(value["request_id"], request_id);
    }

    let storage = ai_memory_adapter::storage::SqliteStorage::open(&db)
        .await
        .expect("database must be inspectable after invalid-kind requests");

    let typed_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(storage.pool())
        .await
        .expect("typed memory count must be queryable");

    assert_eq!(
        typed_count, 0,
        "invalid record kinds must not persist typed memory rows"
    );
}
