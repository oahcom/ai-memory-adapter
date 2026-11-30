use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use uuid::Uuid;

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

fn start_stdio(label: &str) -> (Removal, std::process::Child) {
    let db_path = database_path(label);
    assert!(db_path.is_absolute(), "database path must be absolute");
    let removal = Removal(db_path.clone());

    let child = Command::new(env!("CARGO_BIN_EXE_memory-stdio"))
        .arg("--db")
        .arg(&db_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start memory-stdio");

    (removal, child)
}

fn send_request(child: &mut std::process::Child, request: &Value) -> Value {
    let stdin = child.stdin.as_mut().expect("child stdin");
    serde_json::to_writer(&mut *stdin, request).expect("serialize request");
    stdin.write_all(b"\n").expect("write request");
    stdin.flush().expect("flush request");

    let stdout = child.stdout.as_mut().expect("child stdout");
    let mut line = Vec::new();

    loop {
        let mut byte = [0_u8; 1];
        let count = stdout.read(&mut byte).expect("read response");
        assert_ne!(count, 0, "stdio returned an empty response");
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
    }

    assert!(
        !line.iter().all(u8::is_ascii_whitespace),
        "stdio returned an empty response"
    );

    serde_json::from_slice(&line).expect("parse response JSON")
}

fn stop_stdio(mut child: std::process::Child) {
    drop(child.stdin.take());
    let status = child.wait().expect("wait for memory-stdio");
    assert!(status.success(), "memory-stdio exited with {status}");
}

fn storage_payload(kind: &str, content: &str) -> Value {
    let mut data = match kind {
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
            "rationale": "The fixture exercises the supported ruling path.",
            "approved_by": "coordinator",
            "effective_at": "2026-11-30T18:00:00Z",
            "status": "active"
        }),
        "OpenFinding" => json!({
            "finding_code": "FND_STDIO_V02",
            "severity": "medium",
            "related_anchors": [],
            "status": "open"
        }),
        "AttemptRecord" => json!({
            "attempt_kind": "test",
            "related_findings": [],
            "status": "started"
        }),
        "AntiPattern" => json!({
            "pattern_code": "AP_STDIO_V02",
            "occurrence_count": 1,
            "recommended_response": "Review the evidence before repeating the operation",
            "related_attempts": ["attempt-origin-001"],
            "status": "active"
        }),
        "ExactAnchor" => json!({
            "repository": "oahcom/ai-memory-adapter",
            "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "pr": null,
            "ci_state": "passed",
            "checked_at": "2026-11-30T18:00:00Z",
            "status": "current"
        }),
        _ => json!({}),
    };

    if let Some(object) = data.as_object_mut() {
        object.insert("memory_type".to_string(), json!(kind));
    }

    json!({
        "content": content,
        "data": data
    })
}

/// Supplies the role and provenance required by each storage variant's
/// validation rules. Unsupported kinds deliberately receive an ordinary
/// valid author/source pair so the request reaches kind validation.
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

fn valid_hash(seed: char) -> String {
    std::iter::repeat(seed).take(64).collect()
}

fn typed_request(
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

fn retrieve_request(work_item_id: &str, memory_id: Option<&str>) -> Value {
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

fn assert_error(response: &Value, expected: &str) {
    assert_eq!(response["ok"], false, "response: {response}");
    assert_eq!(response["error"]["code"], expected, "response: {response}");
    assert!(response["error"]["message"].is_string());
    assert!(response["error"]["retryable"].is_boolean());
}

fn assert_success(response: &Value) {
    assert_eq!(response["contract_version"], "0.2");
    assert_eq!(response["ok"], true, "response: {response}");
    assert!(response["result"].is_object());
}

fn assert_stored_content_hash(response: &Value) {
    let hash = response["result"]["content_hash"]
        .as_str()
        .expect("stored content hash");

    assert_eq!(hash.len(), 64, "content hash: {hash}");
    assert!(
        hash.bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "content hash must be 64 lowercase hexadecimal characters: {hash}"
    );
}

#[test]
fn supported_typed_kinds_store_and_validate() {
    let (_removal, mut child) = start_stdio("typed-kinds");

    let cases = [
        ("Invariant", "invariant-001"),
        ("Ruling", "ruling-001"),
        ("OpenFinding", "finding-001"),
        ("AttemptRecord", "attempt-001"),
        ("AntiPattern", "anti-pattern-001"),
        ("ExactAnchor", "anchor-001"),
    ];

    for (index, (kind, memory_id)) in cases.into_iter().enumerate() {
        let payload = storage_payload(kind, &format!("fixture for {kind}"));
        let hash = valid_hash((b'a' + index as u8) as char);
        let request = typed_request("work-item-typed-kinds", memory_id, kind, &hash, payload);

        let response = send_request(&mut child, &request);
        assert_success(&response);
        assert_stored_content_hash(&response);
        assert_eq!(response["result"]["memory_id"], memory_id);
    }

    let mut invalid = typed_request(
        "work-item-typed-kinds",
        "missing-author-001",
        "OpenFinding",
        &valid_hash('f'),
        storage_payload("OpenFinding", "missing author fixture"),
    );
    invalid["payload"]["memory"]
        .as_object_mut()
        .expect("memory object")
        .remove("created_by");

    let response = send_request(&mut child, &invalid);
    assert_error(&response, "INVALID_TYPED_MEMORY");
    assert_eq!(response["error"]["retryable"], false);

    stop_stdio(child);
}

#[test]
fn unsupported_kinds_are_rejected() {
    let (_removal, mut child) = start_stdio("unsupported-kinds");

    for (index, kind) in [
        "FrozenSpec",
        "DeterministicCheckOutput",
        "UnknownFutureKind",
    ]
    .into_iter()
    .enumerate()
    {
        let request = typed_request(
            "work-item-unsupported-kinds",
            &format!("unsupported-{}", kind.to_ascii_lowercase()),
            kind,
            &valid_hash((b'a' + index as u8) as char),
            storage_payload(kind, "unsupported fixture"),
        );

        let response = send_request(&mut child, &request);
        assert_error(&response, "UNKNOWN_MEMORY_KIND");
        assert_eq!(response["error"]["retryable"], false);
    }

    stop_stdio(child);
}

#[test]
fn v01_rejects_v02_only_fields() {
    let (_removal, mut child) = start_stdio("v01-v02-fields");

    let request = json!({
        "contract_version": "0.1",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "store",
        "payload": {
            "scope": {
                "work_item_id": "work-item-v01"
            },
            "memory": {
                "memory_id": "v01-with-v02-fields",
                "record_type": "Finding",
                "schema_version": 1,
                "content_hash": valid_hash('a'),
                "payload": {
                    "content": "v0.2 typed payload",
                    "data": {},
                    "memory_type": "Finding"
                },
                "created_by": {
                    "role": "implementer"
                },
                "provenance": {
                    "source_type": "conversation",
                    "source_id": "stdio-v02-integration",
                    "captured_at": "2026-11-30T18:00:00Z"
                },
                "verification_status": "unverified"
            }
        }
    });

    let response = send_request(&mut child, &request);
    assert_error(&response, "INVALID_REQUEST");

    stop_stdio(child);
}

#[test]
fn unknown_operation_and_version_are_rejected() {
    let (_removal, mut child) = start_stdio("unknown-operation-version");

    let unknown_operation = json!({
        "contract_version": "0.2",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "mutate",
        "payload": {}
    });
    let response = send_request(&mut child, &unknown_operation);
    assert_error(&response, "INVALID_OPERATION");

    let unknown_version = json!({
        "contract_version": "9.9",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "retrieve",
        "payload": {}
    });
    let response = send_request(&mut child, &unknown_version);
    assert_error(&response, "UNSUPPORTED_VERSION");

    stop_stdio(child);
}

#[test]
fn duplicate_identity_is_reported_and_does_not_create_second_record() {
    let (_removal, mut child) = start_stdio("duplicate-identity");

    let first = typed_request(
        "work-item-duplicate",
        "duplicate-memory-001",
        "OpenFinding",
        &valid_hash('a'),
        storage_payload("OpenFinding", "first immutable content"),
    );
    let first_response = send_request(&mut child, &first);
    assert_success(&first_response);

    let conflicting = typed_request(
        "work-item-duplicate",
        "duplicate-memory-001",
        "OpenFinding",
        &valid_hash('b'),
        storage_payload("OpenFinding", "different immutable content"),
    );
    let conflict_response = send_request(&mut child, &conflicting);
    assert_error(&conflict_response, "INVALID_DEDUP_KEY");
    assert_eq!(conflict_response["error"]["retryable"], false);

    let retrieve = retrieve_request("work-item-duplicate", Some("duplicate-memory-001"));
    let retrieve_response = send_request(&mut child, &retrieve);
    assert_success(&retrieve_response);

    let records = retrieve_response["result"]["records"]
        .as_array()
        .expect("retrieved records");
    assert_eq!(records.len(), 1, "conflict must not create a second record");

    stop_stdio(child);
}

#[test]
fn cross_work_item_retrieval_fails_closed() {
    let (_removal, mut child) = start_stdio("cross-work-item");

    let store = typed_request(
        "work-item-owner",
        "owner-finding-001",
        "OpenFinding",
        &valid_hash('a'),
        storage_payload("OpenFinding", "owned by another work item"),
    );
    let store_response = send_request(&mut child, &store);
    assert_success(&store_response);

    let retrieve = retrieve_request("work-item-other", Some("owner-finding-001"));
    let retrieve_response = send_request(&mut child, &retrieve);
    assert_error(&retrieve_response, "CONTEXT_ISOLATION_VIOLATION");
    assert_eq!(retrieve_response["error"]["retryable"], false);

    stop_stdio(child);
}

#[test]
fn error_retryability_matches_contract() {
    let (_removal, mut child) = start_stdio("error-retryability");

    let global_scope = json!({
        "contract_version": "0.2",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "retrieve",
        "payload": {
            "scope": {
                "scope": "global"
            },
            "filter": {
                "limit": 10,
                "offset": 0
            }
        }
    });
    let response = send_request(&mut child, &global_scope);
    assert_error(&response, "ROLE_FORBIDDEN");
    assert_eq!(response["error"]["retryable"], false);

    let unknown_kind = typed_request(
        "work-item-retryability",
        "unknown-kind-001",
        "UnknownFutureKind",
        &valid_hash('c'),
        json!({"content": "unknown kind", "data": {}}),
    );
    let response = send_request(&mut child, &unknown_kind);
    assert_error(&response, "UNKNOWN_MEMORY_KIND");
    assert_eq!(response["error"]["retryable"], false);

    stop_stdio(child);

    let db_path = std::env::temp_dir()
        .join(format!("ma-stdio-storage-error-{}", Uuid::new_v4()))
        .join("missing-parent.sqlite3");
    assert!(db_path.is_absolute());
    let _removal = Removal(db_path.clone());

    let mut child = Command::new(env!("CARGO_BIN_EXE_memory-stdio"))
        .arg("--db")
        .arg(&db_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start memory-stdio with an unavailable database parent");

    let request = retrieve_request("work-item-storage-error", None);
    let response = send_request(&mut child, &request);
    assert_error(&response, "STORAGE_ERROR");
    assert_eq!(response["error"]["retryable"], false);

    stop_stdio(child);
}

#[test]
fn v01_store_and_retrieve_smoke() {
    let (_removal, mut child) = start_stdio("v01-smoke");

    let store = json!({
        "contract_version": "0.1",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "store",
        "payload": {
            "work_item_id": "work-item-v01-smoke",
            "memory_id": "v01-smoke-001",
            "record_type": "Finding",
            "content": "v0.1 compatibility smoke test",
            "content_hash": "v01-smoke-hash"
        }
    });
    let store_response = send_request(&mut child, &store);
    assert_eq!(store_response["contract_version"], "0.1");
    assert_eq!(store_response["ok"], true, "response: {store_response}");

    let retrieve = json!({
        "contract_version": "0.1",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "retrieve",
        "payload": {
            "work_item_id": "work-item-v01-smoke",
            "limit": 10,
            "offset": 0
        }
    });
    let retrieve_response = send_request(&mut child, &retrieve);
    assert_eq!(retrieve_response["contract_version"], "0.1");
    assert_eq!(
        retrieve_response["ok"], true,
        "response: {retrieve_response}"
    );

    stop_stdio(child);
}
