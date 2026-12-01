//! Process-level integration tests for the JSON-over-stdio binary (T154-18).
//!
//! Every test spawns the real compiled executable and speaks to it through
//! stdin/stdout. Nothing is mocked: the SQLite database is a real file on disk.

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde_json::Value;
use uuid::Uuid;

use ai_memory_adapter::{adapter::MemoryAdapter, storage::SqliteStorage};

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
    let mut command = Command::new(binary());
    command
        .arg("--db")
        .arg(db)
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
            "metadata": {"owner": "so"}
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
                "owner": "so"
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
    let content = format!("needle {}", "x".repeat(8_185));
    for index in 0..9 {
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
    for index in 0..128 {
        metadata.insert(format!("k{index}"), Value::String("v".into()));
    }
    request["payload"]["metadata"] = Value::Object(metadata.clone());
    let accepted = response(&invoke(&db, &request.to_string()));
    assert_eq!(accepted["ok"], Value::Bool(true));

    metadata.insert("k128".into(), Value::String("v".into()));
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
fn v01_store_and_retrieve_golden_response_shape_and_compact_json() {
    use serde_json::{json, Value};

    fn keys(value: &Value) -> Vec<String> {
        let mut result: Vec<String> = value
            .as_object()
            .expect("expected JSON object")
            .keys()
            .cloned()
            .collect();
        result.sort();
        result
    }

    let db = database_path("v01-golden");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let store_outcome = invoke(
        &db,
        &store_request(
            "golden-store",
            &item,
            "golden-session",
            "golden fixed content",
        ),
    );
    let store_response = response(&store_outcome);

    assert_eq!(
        keys(&store_response),
        vec!["contract_version", "ok", "request_id", "result"]
    );
    assert_eq!(store_response["contract_version"], "0.1");
    assert_eq!(store_response["request_id"], "golden-store");
    assert_eq!(store_response["ok"], true);

    let store_result = &store_response["result"];
    assert_eq!(keys(store_result), vec!["memory_id"]);

    let memory_id = store_result["memory_id"]
        .as_str()
        .expect("store response memory_id must be a string");

    let expected_store = json!({
        "contract_version": "0.1",
        "request_id": "golden-store",
        "ok": true,
        "result": {
            "memory_id": memory_id
        }
    });

    assert_eq!(
        store_outcome.stdout.trim_end().as_bytes(),
        serde_json::to_vec(&expected_store).unwrap().as_slice(),
        "store response must match the compact JSON golden"
    );

    let retrieve_outcome = invoke(
        &db,
        &retrieve_request(
            "golden-retrieve",
            &item,
            Some("golden-session"),
        ),
    );
    let retrieve_response = response(&retrieve_outcome);

    assert_eq!(
        keys(&retrieve_response),
        vec!["contract_version", "ok", "request_id", "result"]
    );
    assert_eq!(retrieve_response["contract_version"], "0.1");
    assert_eq!(retrieve_response["request_id"], "golden-retrieve");
    assert_eq!(retrieve_response["ok"], true);

    let result = &retrieve_response["result"];
    assert_eq!(
        keys(result),
        vec!["entries", "entries_included", "entries_omitted"]
    );
    assert_eq!(result["entries_included"], 1);
    assert_eq!(result["entries_omitted"], 0);

    let entries = result["entries"]
        .as_array()
        .expect("retrieve entries must be an array");
    assert_eq!(entries.len(), 1);

    let entry = &entries[0];
    assert_eq!(
        keys(entry),
        vec![
            "content",
            "created_at",
            "memory_id",
            "provenance",
            "score",
            "session_id",
            "work_item_id",
        ]
    );

    assert_eq!(entry["memory_id"], memory_id);
    assert_eq!(entry["work_item_id"], item);
    assert_eq!(entry["session_id"], "golden-session");
    assert_eq!(entry["content"], "golden fixed content");
    assert_eq!(
        entry["provenance"],
        json!({
            "source_type": "execution_result",
            "source_id": "golden-session",
            "captured_at": "2026-11-21T10:00:00Z"
        })
    );
    assert!(entry["created_at"].as_str().is_some_and(|value| value.ends_with('Z')));
    assert!(entry["score"].as_f64().is_some());

    // Keep dynamic fields sourced from the actual persisted row, but freeze
    // the complete envelope, every key, and every contract-defined value.
    let expected_retrieve = json!({
        "contract_version": "0.1",
        "request_id": "golden-retrieve",
        "ok": true,
        "result": {
            "entries": [{
                "memory_id": memory_id,
                "work_item_id": item,
                "session_id": "golden-session",
                "content": "golden fixed content",
                "provenance": {
                    "source_type": "execution_result",
                    "source_id": "golden-session",
                    "captured_at": "2026-11-21T10:00:00Z"
                },
                "created_at": entry["created_at"],
                "score": entry["score"]
            }],
            "entries_included": 1,
            "entries_omitted": 0
        }
    });

    assert_eq!(
        retrieve_outcome.stdout.trim_end().as_bytes(),
        serde_json::to_vec(&expected_retrieve).unwrap().as_slice(),
        "retrieve response must match the compact JSON golden"
    );
}


#[test]
fn stdio_framing_emits_one_response_and_does_not_execute_second_request() {
    let db = database_path("single-request-framing");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let first_request = store_request(
        "req_framing_first",
        &item,
        "session-framing",
        "framing marker first request",
    );
    let second_request = store_request(
        "req_framing_second",
        &item,
        "session-framing",
        "framing marker second request",
    );

    // The process accepts only the first request frame per invocation.
    let input = format!("{first_request}\n{second_request}\n");
    let outcome = invoke(&db, &input);

    assert_eq!(
        outcome.code, 0,
        "protocol response must exit successfully; stderr: {:?}",
        outcome.stderr
    );

    // Enumerate every stdout line: exactly one may be non-empty, and it
    // must be the sole protocol response rather than diagnostic output.
    let stdout_lines: Vec<&str> = outcome.stdout.lines().collect();
    let nonempty_lines: Vec<(usize, &str)> = stdout_lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            if line.trim().is_empty() {
                None
            } else {
                Some((index, *line))
            }
        })
        .collect();

    assert_eq!(
        nonempty_lines.len(),
        1,
        "stdout must contain exactly one non-empty response line: {:?}",
        outcome.stdout
    );
    assert_eq!(
        nonempty_lines[0].0,
        0,
        "the response must be the first stdout line; stdout: {:?}",
        outcome.stdout
    );

    let response_line = nonempty_lines[0].1;
    let parsed: Value =
        serde_json::from_str(response_line).expect("response line must independently parse as JSON");
    assert_eq!(parsed["ok"], Value::Bool(true));
    assert_eq!(parsed["request_id"], "req_framing_first");

    // stderr is diagnostic-only and is not part of the protocol response.
    // It may be empty; if populated, it must not contain the response line.
    assert!(
        !outcome.stderr.lines().any(|line| line == response_line),
        "protocol response must not be duplicated to stderr: {:?}",
        outcome.stderr
    );

    // Reopen the same database through the v0.1 storage API. Exactly one
    // row proves that the second store request was not executed.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime must build");

    runtime.block_on(async {
        let storage = SqliteStorage::open(&db)
            .await
            .expect("the process-created database must remain readable");

        let stored = storage
            .query(&ai_memory_adapter::adapter::Query {
                text: "framing marker".to_owned(),
                work_item_id: Some(item.clone()),
                session_id: Some("session-framing".to_owned()),
                limit: 10,
                threshold: 0.0,
            })
            .await
            .expect("the v0.1 storage query must succeed");

        assert_eq!(
            stored.len(),
            1,
            "only the first request may have been persisted; stored entries: {stored:?}"
        );
        assert!(
            stored[0].content.contains("first request"),
            "the persisted entry must belong to the first request: {:?}",
            stored[0].content
        );
    });
}

#[test]
fn compile_context_minimum_budget_returns_context_budget_exceeded_reason() {
    let db = database_path("compile-budget-too-small");
    let _cleanup = Removal(db.clone());

    let anchor_id = Uuid::from_u128(0x200);
    let record_id = Uuid::from_u128(0x201);
    let item = "wi_550e8400-e29b-41d4-a716-446655440000";

    let anchor_request = serde_json::json!({
        "contract_version": "0.2",
        "request_id": "budget-anchor",
        "operation": "exact_anchor",
        "payload": {
            "anchor": {
                "anchor_id": anchor_id,
                "work_item_id": item,
                "repo": "oahcom/ai-memory-adapter",
                "pr": 51,
                "base_sha": "0123456789abcdef0123456789abcdef01234567",
                "head_sha": "abcdefabcdefabcdefabcdefabcdefabcdefabcd",
                "ci_state": "pending"
            }
        }
    });

    let anchor_response = response(&invoke(&db, &anchor_request.to_string()));
    assert_eq!(anchor_response["ok"], true);
    assert_eq!(anchor_response["result"]["anchor_id"], anchor_id.to_string());

    let record_request = serde_json::json!({
        "contract_version": "0.2",
        "request_id": "budget-record",
        "operation": "typed_record",
        "payload": {
            "record": {
                "record_id": record_id,
                "work_item_id": item,
                "session_id": "budget-session",
                "record_type": "frozen_spec",
                "anchor_id": anchor_id,
                "source_ref": "repo://docs/spec.md",
                "content": "A record that cannot fit in a one-byte compiled result.",
                "structured_data": {},
                "provenance": {
                    "source_type": "user_instruction",
                    "source_id": "budget-session",
                    "captured_at": "2026-11-21T10:00:00Z"
                }
            }
        }
    });

    let record_response = response(&invoke(&db, &record_request.to_string()));
    assert_eq!(record_response["ok"], true);
    assert_eq!(record_response["result"]["record_id"], record_id.to_string());
    assert_eq!(record_response["result"]["anchor_id"], anchor_id.to_string());

    let compile_request = serde_json::json!({
        "contract_version": "0.2",
        "request_id": "budget-compile",
        "operation": "compile_context",
        "payload": {
            "work_item_id": item,
            "anchor_id": anchor_id,
            "role": "reviewer",
            "budget": {
                "max_output_bytes": 1,
                "max_entries": 1
            }
        }
    });

    let compile_response = response(&invoke(&db, &compile_request.to_string()));

    assert_eq!(compile_response["ok"], false);
    assert_eq!(compile_response["error"]["code"], "INVALID_CONTENT");
    assert_eq!(compile_response["error"]["retryable"], false);
    assert_eq!(
        compile_response["error"]["details"]["reason"],
        "context_budget_exceeded"
    );
}

fn assert_v02_reason(response: &Value, expected_code: &str, expected_reason: &str) {
    assert_eq!(error_code(response), expected_code, "{response}");
    assert_eq!(
        response["error"]["details"]["reason"],
        expected_reason,
        "{response}"
    );
}

fn v02_anchor_request(request_id: &str, anchor_id: Uuid, work_item_id: &str) -> String {
    serde_json::json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "operation": "exact_anchor",
        "payload": {
            "anchor": {
                "anchor_id": anchor_id,
                "work_item_id": work_item_id,
                "repo": "oahcom/ai-memory-adapter",
                "pr": 51,
                "base_sha": "0123456789abcdef0123456789abcdef01234567",
                "head_sha": "abcdefabcdefabcdefabcdefabcdefabcdefabcd",
                "ci_state": "pending",
                "created_at": "2026-11-21T10:00:00Z"
            }
        }
    })
    .to_string()
}

fn v02_typed_record_request(
    request_id: &str,
    record_id: Uuid,
    anchor_id: Uuid,
    work_item_id: &str,
) -> String {
    serde_json::json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "operation": "typed_record",
        "payload": {
            "record": {
                "record_id": record_id,
                "work_item_id": work_item_id,
                "session_id": "reason-test-session",
                "record_type": "frozen_spec",
                "anchor_id": anchor_id,
                "source_ref": "repo://docs/spec.md",
                "content": "A valid typed record for reason testing.",
                "structured_data": {},
                "provenance": {
                    "source_type": "user_instruction",
                    "source_id": "reason-test-session",
                    "captured_at": "2026-11-21T10:00:00Z"
                },
                "created_at": "2026-11-21T10:00:00Z"
            }
        }
    })
    .to_string()
}

fn v02_finding_request(
    request_id: &str,
    action: &str,
    finding_id: Uuid,
    anchor_id: Uuid,
    work_item_id: &str,
    status: &str,
) -> String {
    serde_json::json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "operation": "finding",
        "payload": {
            "action": action,
            "finding": {
                "finding_id": finding_id,
                "work_item_id": work_item_id,
                "anchor_id": anchor_id,
                "finding_key": format!("F-{finding_id}"),
                "severity": "high",
                "status": status,
                "description": "A reproducible finding used by the stdio reason test.",
                "source_refs": ["repo://src/lib.rs#L10-L20"],
                "opened_at": "2026-11-21T10:00:00Z"
            }
        }
    })
    .to_string()
}

#[test]
fn typed_record_with_unknown_anchor_returns_anchor_not_found_reason() {
    let db = database_path("reason-anchor-not-found");
    let _cleanup = Removal(db.clone());

    let item = work_item();
    let missing_anchor_id = Uuid::new_v4();

    // This anchor_id is valid UUID syntax, but no ExactAnchor is created.
    let rejected = response(&invoke(
        &db,
        &v02_typed_record_request(
            "reason-anchor-not-found",
            Uuid::new_v4(),
            missing_anchor_id,
            &item,
        ),
    ));

    assert_v02_reason(&rejected, "INVALID_CONTENT", "anchor_not_found");
}

#[test]
fn typed_record_with_another_work_items_anchor_returns_anchor_mismatch_reason() {
    let db = database_path("reason-anchor-mismatch");
    let _cleanup = Removal(db.clone());

    let anchor_owner = work_item();
    let record_owner = work_item();
    assert_ne!(anchor_owner, record_owner);

    let anchor_id = Uuid::new_v4();
    let created = response(&invoke(
        &db,
        &v02_anchor_request("reason-anchor-mismatch-create", anchor_id, &anchor_owner),
    ));
    assert_eq!(created["ok"], Value::Bool(true), "{created}");

    // The anchor exists, but belongs to anchor_owner rather than record_owner.
    let rejected = response(&invoke(
        &db,
        &v02_typed_record_request(
            "reason-anchor-mismatch-record",
            Uuid::new_v4(),
            anchor_id,
            &record_owner,
        ),
    ));

    assert_v02_reason(&rejected, "INVALID_CONTENT", "anchor_mismatch");
}

#[test]
fn finding_transition_back_to_open_returns_invalid_finding_transition_reason() {
    let db = database_path("reason-invalid-finding-transition");
    let _cleanup = Removal(db.clone());

    let item = work_item();
    let anchor_id = Uuid::new_v4();
    let finding_id = Uuid::new_v4();

    let created_anchor = response(&invoke(
        &db,
        &v02_anchor_request("reason-finding-anchor", anchor_id, &item),
    ));
    assert_eq!(created_anchor["ok"], Value::Bool(true), "{created_anchor}");

    let created_finding = response(&invoke(
        &db,
        &v02_finding_request(
            "reason-finding-create",
            "create",
            finding_id,
            anchor_id,
            &item,
            "open",
        ),
    ));
    assert_eq!(created_finding["ok"], Value::Bool(true), "{created_finding}");

    let moved_in_progress = response(&invoke(
        &db,
        &v02_finding_request(
            "reason-finding-in-progress",
            "update",
            finding_id,
            anchor_id,
            &item,
            "in_progress",
        ),
    ));
    assert_eq!(
        moved_in_progress["ok"],
        Value::Bool(true),
        "{moved_in_progress}"
    );

    let rejected = response(&invoke(
        &db,
        &v02_finding_request(
            "reason-finding-reopen",
            "update",
            finding_id,
            anchor_id,
            &item,
            "open",
        ),
    ));

    assert_v02_reason(
        &rejected,
        "INVALID_CONTENT",
        "invalid_finding_transition",
    );
}

#[test]
fn finding_close_without_evidence_returns_finding_close_evidence_required_reason() {
    let db = database_path("reason-finding-close-evidence");
    let _cleanup = Removal(db.clone());

    let item = work_item();
    let anchor_id = Uuid::new_v4();
    let finding_id = Uuid::new_v4();

    let created_anchor = response(&invoke(
        &db,
        &v02_anchor_request("reason-close-anchor", anchor_id, &item),
    ));
    assert_eq!(created_anchor["ok"], Value::Bool(true), "{created_anchor}");

    let created_finding = response(&invoke(
        &db,
        &v02_finding_request(
            "reason-close-finding-create",
            "create",
            finding_id,
            anchor_id,
            &item,
            "open",
        ),
    ));
    assert_eq!(created_finding["ok"], Value::Bool(true), "{created_finding}");

    let close_request = serde_json::json!({
        "contract_version": "0.2",
        "request_id": "reason-close-without-evidence",
        "operation": "finding",
        "payload": {
            "action": "close",
            "close_action": {
                "finding_id": finding_id,
                "closing_head_sha": "abcdefabcdefabcdefabcdefabcdefabcdefabcd",
                "close_evidence_refs": [],
                "closed_at": "2026-11-21T10:00:00Z"
            }
        }
    });

    let rejected = response(&invoke(&db, &close_request.to_string()));

    assert_v02_reason(
        &rejected,
        "INVALID_CONTENT",
        "finding_close_evidence_required",
    );
}

fn v02_close_request(
    request_id: &str,
    finding_id: Uuid,
    closing_head_sha: Option<&str>,
) -> String {
    let mut close_action = serde_json::json!({
        "finding_id": finding_id,
        "close_evidence_refs": ["repo://src/lib.rs#L10-L20"],
        "closed_at": "2026-11-21T10:00:00Z"
    });

    if let Some(closing_head_sha) = closing_head_sha {
        close_action["closing_head_sha"] = Value::String(closing_head_sha.to_owned());
    }

    serde_json::json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "operation": "finding",
        "payload": {
            "action": "close",
            "close_action": close_action
        }
    })
    .to_string()
}

fn create_open_finding_for_close_reason_test(
    db: &std::path::Path,
    request_prefix: &str,
) -> (String, Uuid, Uuid) {
    let item = work_item();
    let anchor_id = Uuid::new_v4();
    let finding_id = Uuid::new_v4();

    let created_anchor = response(&invoke(
        db,
        &v02_anchor_request(
            &format!("{request_prefix}-anchor"),
            anchor_id,
            &item,
        ),
    ));
    assert_eq!(created_anchor["ok"], Value::Bool(true), "{created_anchor}");

    let created_finding = response(&invoke(
        db,
        &v02_finding_request(
            &format!("{request_prefix}-finding"),
            "create",
            finding_id,
            anchor_id,
            &item,
            "open",
        ),
    ));
    assert_eq!(
        created_finding["ok"],
        Value::Bool(true),
        "{created_finding}"
    );

    (item, anchor_id, finding_id)
}

#[test]
fn finding_close_with_malformed_closing_head_sha_returns_evidence_required_reason() {
    let db = database_path("reason-close-malformed-sha");
    let _cleanup = Removal(db.clone());

    let (_item, _anchor_id, finding_id) =
        create_open_finding_for_close_reason_test(&db, "malformed-sha");

    let rejected = response(&invoke(
        &db,
        &v02_close_request(
            "reason-close-malformed-sha",
            finding_id,
            Some("not-a-sha"),
        ),
    ));

    assert_v02_reason(
        &rejected,
        "INVALID_CONTENT",
        "finding_close_evidence_required",
    );
}

#[test]
fn finding_close_without_closing_head_sha_returns_evidence_required_reason() {
    let db = database_path("reason-close-missing-sha");
    let _cleanup = Removal(db.clone());

    let (_item, _anchor_id, finding_id) =
        create_open_finding_for_close_reason_test(&db, "missing-sha");

    let rejected = response(&invoke(
        &db,
        &v02_close_request(
            "reason-close-missing-sha",
            finding_id,
            None,
        ),
    ));

    assert_v02_reason(
        &rejected,
        "INVALID_CONTENT",
        "finding_close_evidence_required",
    );
}

#[test]
fn typed_record_with_unknown_record_type_returns_invalid_record_type_without_reason() {
    let db = database_path("reason-invalid-record-type");
    let _cleanup = Removal(db.clone());

    let item = work_item();
    let anchor_id = Uuid::new_v4();

    let created_anchor = response(&invoke(
        &db,
        &v02_anchor_request("reason-invalid-record-type-anchor", anchor_id, &item),
    ));
    assert_eq!(
        created_anchor["ok"],
        Value::Bool(true),
        "{created_anchor}"
    );

    let mut request: Value = serde_json::from_str(&v02_typed_record_request(
        "reason-invalid-record-type",
        Uuid::new_v4(),
        anchor_id,
        &item,
    ))
    .expect("typed_record request helper must produce valid JSON");

    request["payload"]["record"]["record_type"] =
        Value::String("unknown_type".to_owned());

    let rejected = response(&invoke(&db, &request.to_string()));

    assert_eq!(
        error_code(&rejected),
        "INVALID_RECORD_TYPE",
        "{rejected}"
    );
    assert!(
        rejected["error"].get("details").is_none(),
        "INVALID_RECORD_TYPE is a top-level code and must not carry a reason: {rejected}"
    );
}
