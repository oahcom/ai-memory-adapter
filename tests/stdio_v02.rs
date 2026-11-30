use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use uuid::Uuid;

struct Removal(PathBuf);

impl Drop for Removal {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", self.0.display(), suffix));
        }
    }
}

fn database_path(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("ma-stdio-{label}-{}.sqlite3", Uuid::new_v4()));
    assert!(path.is_absolute(), "database path must be absolute");
    path
}

fn work_item() -> String {
    format!("wi_{}", Uuid::new_v4())
}

struct Outcome {
    stdout: String,
    stderr: String,
    code: i32,
}

/// Each request gets a fresh process. The database path can be reused across
/// invocations when a test needs to verify persistence or isolation.
fn invoke(db: &Path, request: &Value) -> Outcome {
    assert!(db.is_absolute(), "database path must be absolute");

    let mut command = Command::new(env!("CARGO_BIN_EXE_memory-stdio"));
    command
        .arg("--db")
        .arg(db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().expect("binary must start");
    let mut input = serde_json::to_vec(request).expect("serialize request");
    input.push(b'\n');

    child
        .stdin
        .as_mut()
        .expect("stdin piped")
        .write_all(&input)
        .expect("request must be writable");

    let output: Output = child.wait_with_output().expect("binary must exit");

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
        "stdout must hold exactly one line: {:?}; stderr: {:?}",
        outcome.stdout,
        outcome.stderr
    );
    assert_eq!(
        outcome.code, 0,
        "protocol responses exit 0: {:?}",
        outcome.stderr
    );

    serde_json::from_str(lines[0]).expect("response is valid JSON")
}

fn valid_hash(seed: char) -> String {
    std::iter::repeat_n(seed, 64).collect()
}

fn storage_payload(kind: &str, content: &str) -> Value {
    let data = match kind {
        "Invariant" => json!({
            "invariant_code": "INV_STDIO_V02",
            "scope": "work_item",
            "priority": "frozen",
            "approved_by": "owner",
            "effective_at": "2026-11-30T18:00:00Z",
            "status": "active"
        }),
        "Ruling" => json!({
            "ruling_code": "RUL_STDIO_V02",
            "decision": "Use the typed-memory storage contract",
            "rationale": "The fixture exercises the supported ruling path",
            "approved_by": "coordinator",
            "effective_at": "2026-11-30T18:00:00Z",
            "status": "active"
        }),
        "OpenFinding" => json!({
            "finding_code": "FND_STDIO_V02",
            "related_anchors": []
        }),
        "AttemptRecord" => json!({
            "attempt_kind": "test",
            "related_findings": []
        }),
        "AntiPattern" => json!({
            "pattern_code": "AP_STDIO_V02",
            "occurrence_count": 1,
            "recommended_response": "Review the evidence before repeating the operation",
            "related_attempts": ["attempt-origin-001"]
        }),
        "ExactAnchor" => json!({
            "repo": "oahcom/ai-memory-adapter",
            "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "pr": null,
            "ci_state": "passed",
            "checked_at": "2026-11-30T18:00:00Z"
        }),
        _ => json!({}),
    };

    let mut payload = json!({
        "content": content,
        "data": data
    });

    if kind == "OpenFinding" {
        // store_v2 reads severity from memory.payload itself and stores it
        // separately from the Finding variant's data.
        payload["severity"] = json!("major");
    }

    payload
}

fn author_and_source(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "Invariant" => ("coordinator", "conversation"),
        "Ruling" => ("coordinator", "user_instruction"),
        "OpenFinding" => ("implementer", "conversation"),
        "AttemptRecord" => ("implementer", "conversation"),
        "AntiPattern" => ("implementer", "execution_result"),
        "ExactAnchor" => ("system", "execution_result"),
        _ => ("implementer", "conversation"),
    }
}

fn typed_store_request(
    work_item_id: &str,
    memory_id: &str,
    kind: &str,
    content_hash: &str,
    payload: Value,
) -> Value {
    let (role, source_type) = author_and_source(kind);

    json!({
        "contract_version": "0.2",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "store",
        "payload": {
            "scope": {
                "work_item_id": work_item_id
            },
            "memory": {
                "memory_id": memory_id,
                "record_type": kind,
                "schema_version": 1,
                "content_hash": content_hash,
                "payload": payload,
                "created_by": {
                    "role": role
                },
                "provenance": {
                    "source_type": source_type,
                    "source_id": "stdio-v02-integration",
                    "captured_at": "2026-11-30T18:00:00Z"
                },
                "verification_status": "unverified"
            }
        }
    })
}

fn typed_retrieve_request(work_item_id: &str, memory_id: Option<&str>) -> Value {
    let mut filter = json!({
        "limit": 50,
        "offset": 0
    });

    if let Some(memory_id) = memory_id {
        filter["memory_id"] = json!(memory_id);
    }

    json!({
        "contract_version": "0.2",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "retrieve",
        "payload": {
            "scope": {
                "scope": "work_item",
                "work_item_id": work_item_id
            },
            "filter": filter
        }
    })
}

fn assert_error(value: &Value, expected: &str) {
    assert_eq!(value["ok"], false, "response: {value}");
    assert_eq!(value["error"]["code"], expected, "response: {value}");
    assert!(value["error"]["message"].is_string());
    assert_eq!(
        value["error"]["retryable"], false,
        "expected non-retryable error: {value}"
    );
}

fn assert_v02_success(value: &Value) {
    assert_eq!(value["contract_version"], "0.2");
    assert_eq!(value["ok"], true, "response: {value}");
    assert!(value["result"].is_object());
}

fn assert_stored_content_hash(value: &Value) {
    let hash = value["result"]["content_hash"]
        .as_str()
        .expect("stored content hash");

    // The storage receipt may render the digest with the conventional prefix.
    let digest = hash.strip_prefix("sha256:").unwrap_or(hash);

    assert_eq!(digest.len(), 64, "content hash: {hash}");
    assert!(
        digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "content hash must contain 64 lowercase hexadecimal characters: {hash}"
    );
}

#[test]
fn supported_typed_kinds_store_and_validate() {
    let db = database_path("typed-kinds");
    let _removal = Removal(db.clone());
    let wi = work_item();

    let cases = [
        ("Invariant", "invariant-001"),
        ("Ruling", "ruling-001"),
        ("OpenFinding", "finding-001"),
        ("AttemptRecord", "attempt-001"),
        ("AntiPattern", "anti-pattern-001"),
        ("ExactAnchor", "anchor-001"),
    ];

    for (index, (kind, memory_id)) in cases.into_iter().enumerate() {
        let request = typed_store_request(
            &wi,
            memory_id,
            kind,
            &valid_hash((b'a' + index as u8) as char),
            storage_payload(kind, &format!("fixture for {kind}")),
        );

        let result = response(&invoke(&db, &request));
        assert_v02_success(&result);
        assert_eq!(result["result"]["memory_id"], memory_id);
        assert_stored_content_hash(&result);
    }

    let mut invalid = typed_store_request(
        &wi,
        "missing-author-001",
        "OpenFinding",
        &valid_hash('f'),
        storage_payload("OpenFinding", "missing author fixture"),
    );

    invalid["payload"]["memory"]
        .as_object_mut()
        .expect("memory object")
        .remove("created_by");

    let result = response(&invoke(&db, &invalid));
    assert_error(&result, "INVALID_TYPED_MEMORY");
}

#[test]
fn unsupported_typed_kinds_are_rejected() {
    let db = database_path("unsupported-kinds");
    let _removal = Removal(db.clone());
    let wi = work_item();

    for (index, kind) in [
        "FrozenSpec",
        "DeterministicCheckOutput",
        "UnknownFutureKind",
    ]
    .into_iter()
    .enumerate()
    {
        let request = typed_store_request(
            &wi,
            &format!("unsupported-{}", kind.to_ascii_lowercase()),
            kind,
            &valid_hash((b'a' + index as u8) as char),
            storage_payload(kind, "unsupported fixture"),
        );

        let result = response(&invoke(&db, &request));
        assert_error(&result, "UNKNOWN_MEMORY_KIND");
    }
}

#[test]
fn v01_rejects_v02_only_fields() {
    let db = database_path("v01-v02-fields");
    let _removal = Removal(db.clone());

    let request = json!({
        "contract_version": "0.1",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "store",
        "payload": {
            "scope": {
                "work_item_id": work_item()
            },
            "content": "v0.2-only envelope must be rejected"
        }
    });

    let result = response(&invoke(&db, &request));
    assert_eq!(result["contract_version"], "0.1");
    assert_eq!(result["ok"], false, "response: {result}");
    assert_eq!(result["error"]["code"], "INVALID_REQUEST");
}

#[test]
fn unknown_operation_and_version_are_rejected() {
    let db = database_path("unknown-operation-version");
    let _removal = Removal(db.clone());

    let unknown_operation = json!({
        "contract_version": "0.2",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "mutate",
        "payload": {}
    });

    let result = response(&invoke(&db, &unknown_operation));
    assert_error(&result, "INVALID_OPERATION");

    let unknown_version = json!({
        "contract_version": "9.9",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "retrieve",
        "payload": {}
    });

    let result = response(&invoke(&db, &unknown_version));
    assert_eq!(result["ok"], false, "response: {result}");
    assert_eq!(result["error"]["code"], "UNSUPPORTED_VERSION");
}

#[test]
fn duplicate_identity_is_reported_without_creating_second_record() {
    let db = database_path("duplicate-identity");
    let _removal = Removal(db.clone());
    let wi = work_item();

    let first = typed_store_request(
        &wi,
        "duplicate-memory-001",
        "OpenFinding",
        &valid_hash('a'),
        storage_payload("OpenFinding", "first immutable content"),
    );

    let first_result = response(&invoke(&db, &first));
    assert_v02_success(&first_result);

    let conflicting = typed_store_request(
        &wi,
        "duplicate-memory-001",
        "OpenFinding",
        &valid_hash('b'),
        storage_payload("OpenFinding", "different immutable content"),
    );

    let conflict_result = response(&invoke(&db, &conflicting));
    assert_error(&conflict_result, "INVALID_DEDUP_KEY");

    let retrieve = typed_retrieve_request(&wi, Some("duplicate-memory-001"));
    let retrieve_result = response(&invoke(&db, &retrieve));
    assert_v02_success(&retrieve_result);

    let records = retrieve_result["result"]["records"]
        .as_array()
        .expect("retrieved records");

    assert_eq!(
        records.len(),
        1,
        "conflicting duplicate must not create a second record"
    );
}

#[test]
fn cross_work_item_retrieval_fails_closed() {
    let db = database_path("cross-work-item");
    let _removal = Removal(db.clone());
    let owner = work_item();
    let other = work_item();

    let store = typed_store_request(
        &owner,
        "owner-finding-001",
        "OpenFinding",
        &valid_hash('a'),
        storage_payload("OpenFinding", "owned by another work item"),
    );

    let store_result = response(&invoke(&db, &store));
    assert_v02_success(&store_result);

    let retrieve = typed_retrieve_request(&other, Some("owner-finding-001"));
    let retrieve_result = response(&invoke(&db, &retrieve));

    assert_error(&retrieve_result, "CONTEXT_ISOLATION_VIOLATION");
}

#[test]
fn v01_store_and_retrieve_smoke() {
    let db = database_path("v01-smoke");
    let _removal = Removal(db.clone());
    let wi = work_item();

    let store = json!({
        "contract_version": "0.1",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "store",
        "payload": {
            "work_item_id": wi.clone(),
            "session_id": "v01-smoke-session",
            "content": "v0.1 compatibility smoke test",
            "provenance": {
                "source_type": "execution_result",
                "source_id": "stdio-v02-smoke",
                "captured_at": "2026-11-30T18:00:00Z"
            }
        }
    });

    let store_result = response(&invoke(&db, &store));
    assert_eq!(store_result["contract_version"], "0.1");
    assert_eq!(store_result["ok"], true, "response: {store_result}");

    let retrieve = json!({
        "contract_version": "0.1",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "retrieve",
        "payload": {
            "work_item_id": wi,
            "query": "v0.1 compatibility smoke test",
            "limit": 10
        }
    });

    let retrieve_result = response(&invoke(&db, &retrieve));
    assert_eq!(retrieve_result["contract_version"], "0.1");
    assert_eq!(retrieve_result["ok"], true, "response: {retrieve_result}");
}

#[test]
fn storage_error_is_non_retryable() {
    let parent = std::env::temp_dir().join(format!("ma-stdio-storage-error-{}", Uuid::new_v4()));
    let db = parent.join("missing-parent.sqlite3");
    assert!(db.is_absolute());

    // Deliberately do not create the parent directory: SQLite cannot open
    // this database, so the v0.2 retrieval reaches the STORAGE_ERROR path.
    let request = typed_retrieve_request(&work_item(), None);
    let result = response(&invoke(&db, &request));

    assert_error(&result, "STORAGE_ERROR");
}
