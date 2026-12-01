//! Process-level regression tests for v0.2 stdio scope isolation,
//! receipt lookup, and capability enforcement.

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use ai_memory_adapter::{
    capability::{canonical_signing_bytes, Capability},
    storage::{
        typed_memory::{calculate_content_hash, StoreMemory, TypedScope, TypedStoreRequest},
        SqliteStorage,
    },
};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";
const REPO_ALPHA: &str = "oahcom/repo-alpha";
const REPO_BETA: &str = "oahcom/repo-beta";

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_memory-stdio")
}

fn database_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ma-v02-{label}-{}.sqlite3", Uuid::new_v4()))
}

fn work_item() -> String {
    format!("wi_{}", Uuid::new_v4())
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

fn invoke(db: &Path, request: &Value) -> Outcome {
    invoke_configured(db, request, None, false)
}

fn invoke_configured(
    db: &Path,
    request: &Value,
    key_path: Option<&Path>,
    require_capability: bool,
) -> Outcome {
    let mut command = Command::new(binary());
    command
        .arg("--db")
        .arg(db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove("MA_REQUIRE_CAPABILITY")
        .env_remove("MA_CAPABILITY_KEY_FILE");

    if let Some(path) = key_path {
        command.arg("--capability-key-file").arg(path);
    }
    if require_capability {
        command.arg("--require-capability");
    }

    let mut child = command.spawn().expect("memory-stdio must start");
    child
        .stdin
        .as_mut()
        .expect("stdin must be piped")
        .write_all(format!("{request}\n").as_bytes())
        .expect("request must be writable");
    let output = child.wait_with_output().expect("memory-stdio must exit");

    Outcome {
        stdout: String::from_utf8(output.stdout).expect("stdout must be UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr must be UTF-8"),
        code: output
            .status
            .code()
            .expect("process must have an exit code"),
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
        "expected exactly one response line: {:?}; stderr: {:?}",
        outcome.stdout,
        outcome.stderr
    );
    assert_eq!(
        outcome.code, 0,
        "protocol response must exit successfully: {:?}",
        outcome.stderr
    );
    serde_json::from_str(lines[0]).expect("response must be valid JSON")
}

fn error_code(response: &Value) -> &str {
    assert_eq!(response["ok"], Value::Bool(false), "{response}");
    response["error"]["code"]
        .as_str()
        .expect("error code must be a string")
}

fn typed_store_request(
    request_id: &str,
    item: &str,
    repository: &str,
    invariant_id: &str,
    session_id: &str,
) -> Value {
    let scope = TypedScope {
        work_item_id: item.to_owned(),
        repository: repository.to_owned(),
    };
    let memory = StoreMemory {
        kind: "invariant".into(),
        schema_version: 1,
        content_hash: "0".repeat(64),
        created_by: json!({
            "actor_id": "actor-integration-test",
            "role": "coordinator",
            "session_id": session_id
        }),
        provenance: json!({
            "source_type": "work_item",
            "source_id": item,
            "captured_at": "2026-11-21T10:00:00Z"
        }),
        verification_status: "verified".into(),
        payload: json!({
            "invariant_id": invariant_id,
            "statement": "v0.2 process integration test invariant",
            "severity": "mandatory",
            "authority": "owner",
            "status": "active",
            "supersedes": null
        }),
    };

    let mut typed_memory = memory;
    typed_memory.content_hash =
        calculate_content_hash(&scope, &typed_memory).expect("content hash must calculate");

    let typed_request = TypedStoreRequest {
        request_id: request_id.to_owned(),
        scope,
        memory: typed_memory,
    };

    let mut request = json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "operation": "store",
        "payload": {
            "scope": typed_request.scope,
            "memory": typed_request.memory
        }
    });

    // Keep the serialized request's scope and memory identical to the
    // typed fixture used to calculate its content hash.
    request["payload"]["scope"]["work_item_id"] = Value::String(item.to_owned());
    request
}

fn typed_retrieve_request(
    request_id: &str,
    item: &str,
    repository: &str,
    session_id: Option<&str>,
) -> Value {
    let mut request = json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "operation": "retrieve",
        "payload": {
            "scope": {
                "work_item_id": item,
                "repository": repository
            }
        }
    });
    if let Some(session_id) = session_id {
        request["payload"]["session_id"] = Value::String(session_id.to_owned());
    }
    request
}

fn signed_capability(role: &str, item: &str, sessions: &[&str], operations: &[&str]) -> Value {
    let mut capability = Capability {
        capability_id: format!("cap-{}", Uuid::new_v4()),
        issuer: "SO".into(),
        audience: "ma.memory-adapter".into(),
        subject: "v02-integration-test".into(),
        role: role.into(),
        work_item_ids: vec![item.to_owned()],
        session_ids: sessions.iter().map(|value| (*value).to_owned()).collect(),
        operations: operations.iter().map(|value| (*value).to_owned()).collect(),
        expires_at: 4_102_444_800,
        max_spawn_depth: 0,
        current_spawn_depth: 0,
        signature: String::new(),
    };

    let mut mac = HmacSha256::new_from_slice(KEY).expect("test key must be valid");
    mac.update(&canonical_signing_bytes(&capability));
    capability.signature = hex::encode(mac.finalize().into_bytes());

    serde_json::to_value(capability).expect("capability must serialize")
}

fn attach_capability(mut request: Value, capability: Value) -> Value {
    request["capability"] = capability;
    request
}

fn key_file(label: &str) -> (PathBuf, Removal) {
    let path = std::env::temp_dir().join(format!("ma-v02-key-{label}-{}", Uuid::new_v4()));
    std::fs::write(&path, KEY).expect("capability key must be written");
    let cleanup = Removal(path.clone());
    (path, cleanup)
}

async fn database_counts(db: &Path) -> (i64, i64, i64) {
    let storage = SqliteStorage::open(db).await.expect("database must open");
    let memories = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM memories")
        .fetch_one(storage.pool())
        .await
        .expect("legacy memory count must be readable");
    let typed_memories = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(storage.pool())
        .await
        .expect("typed memory count must be readable");
    let store_receipts = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .expect("typed receipt count must be readable");
    (memories, typed_memories, store_receipts)
}

#[test]
fn v02_multi_repository_work_item_is_isolated_in_sql() {
    let db = database_path("multi-repository");
    let _cleanup = Removal(db.clone());
    let item = work_item();

    let alpha = response(&invoke(
        &db,
        &typed_store_request(
            "multi_repo_alpha",
            &item,
            REPO_ALPHA,
            "invariant-alpha",
            "session-alpha",
        ),
    ));
    let beta = response(&invoke(
        &db,
        &typed_store_request(
            "multi_repo_beta",
            &item,
            REPO_BETA,
            "invariant-beta",
            "session-beta",
        ),
    ));

    assert_eq!(alpha["ok"], Value::Bool(true), "{alpha}");
    assert_eq!(beta["ok"], Value::Bool(true), "{beta}");

    let alpha_memory_id = alpha["result"]["memory_id"]
        .as_str()
        .expect("alpha memory_id")
        .to_owned();
    let beta_memory_id = beta["result"]["memory_id"]
        .as_str()
        .expect("beta memory_id");

    let mut list = typed_retrieve_request("multi_repo_list", &item, REPO_ALPHA, None);
    list["payload"]["filter"] = json!({
        "kind": "invariant",
        "verification_status": "verified",
        "limit": 50,
        "offset": 0
    });
    let listed = response(&invoke(&db, &list));

    assert_eq!(listed["ok"], Value::Bool(true), "{listed}");
    assert_eq!(listed["result"]["count"], 1);
    let memories = listed["result"]["memories"]
        .as_array()
        .expect("memories must be an array");
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0]["memory_id"], alpha_memory_id);
    assert_eq!(memories[0]["repository"], REPO_ALPHA);
    assert_ne!(memories[0]["memory_id"], beta_memory_id);

    let mut cross_repository_get =
        typed_retrieve_request("multi_repo_cross_get", &item, REPO_BETA, None);
    cross_repository_get["payload"]["memory_id"] = Value::String(alpha_memory_id);
    let isolated = response(&invoke(&db, &cross_repository_get));

    assert_eq!(isolated["ok"], Value::Bool(true), "{isolated}");
    assert_eq!(isolated["result"]["count"], 0);
    assert_eq!(isolated["result"]["memories"], json!([]));
}

#[test]
fn v02_receipt_lookup_is_scoped_to_work_item_and_repository() {
    let db = database_path("receipt-scope");
    let _cleanup = Removal(db.clone());
    let item_a = work_item();
    let item_b = work_item();

    let stored = response(&invoke(
        &db,
        &typed_store_request(
            "receipt_origin",
            &item_a,
            REPO_ALPHA,
            "receipt-invariant",
            "receipt-session",
        ),
    ));
    assert_eq!(stored["ok"], Value::Bool(true), "{stored}");

    let mut lookup = typed_retrieve_request("receipt_lookup", &item_a, REPO_ALPHA, None);
    lookup["payload"]["receipt_request_id"] = json!("receipt_origin");
    let found = response(&invoke(&db, &lookup));

    assert_eq!(found["ok"], Value::Bool(true), "{found}");
    let receipt = &found["result"]["receipt"];
    assert_eq!(receipt["request_id"], "receipt_origin");
    assert_eq!(receipt["memory_id"], stored["result"]["memory_id"]);
    for field in ["request_digest", "scope_key"] {
        assert_eq!(
            receipt[field], stored["result"][field],
            "receipt field {field} must match the store response"
        );
    }

    let mut wrong_item = typed_retrieve_request("receipt_wrong_item", &item_b, REPO_ALPHA, None);
    wrong_item["payload"]["receipt_request_id"] = json!("receipt_origin");
    let missing_item = response(&invoke(&db, &wrong_item));
    assert_eq!(missing_item["ok"], Value::Bool(true), "{missing_item}");
    assert_eq!(missing_item["result"]["receipt"], Value::Null);

    let mut wrong_repository =
        typed_retrieve_request("receipt_wrong_repo", &item_a, REPO_BETA, None);
    wrong_repository["payload"]["receipt_request_id"] = json!("receipt_origin");
    let missing_repository = response(&invoke(&db, &wrong_repository));
    assert_eq!(
        missing_repository["ok"],
        Value::Bool(true),
        "{missing_repository}"
    );
    assert_eq!(missing_repository["result"]["receipt"], Value::Null);

    let mut combined_memory_id =
        typed_retrieve_request("receipt_with_memory_id", &item_a, REPO_ALPHA, None);
    combined_memory_id["payload"]["receipt_request_id"] = json!("receipt_origin");
    combined_memory_id["payload"]["memory_id"] = stored["result"]["memory_id"].clone();
    assert_eq!(
        error_code(&response(&invoke(&db, &combined_memory_id))),
        "INVALID_TYPED_MEMORY"
    );

    let mut combined_filter =
        typed_retrieve_request("receipt_with_filter", &item_a, REPO_ALPHA, None);
    combined_filter["payload"]["receipt_request_id"] = json!("receipt_origin");
    combined_filter["payload"]["filter"] = json!({"kind": "invariant"});
    assert_eq!(
        error_code(&response(&invoke(&db, &combined_filter))),
        "INVALID_TYPED_MEMORY"
    );
}

#[test]
fn v02_capability_worker_and_reviewer_enforcement() {
    let db = database_path("capability-enforcement");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("capability-enforcement");
    let item_a = work_item();
    let item_b = work_item();
    let worker_session = "worker-session";
    let reviewer_session = "reviewer-session";
    let sessions = [worker_session, reviewer_session];
    let operations = ["memory.store", "memory.retrieve"];

    let worker_store = attach_capability(
        typed_store_request(
            "cap_worker_store",
            &item_a,
            REPO_ALPHA,
            "capability-worker-invariant",
            worker_session,
        ),
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    let stored = response(&invoke_configured(
        &db,
        &worker_store,
        Some(&key_path),
        true,
    ));
    assert_eq!(stored["ok"], Value::Bool(true), "{stored}");

    let memory_id = stored["result"]["memory_id"]
        .as_str()
        .expect("Worker store must return memory_id")
        .to_owned();

    let worker_retrieve = attach_capability(
        typed_retrieve_request(
            "cap_worker_retrieve",
            &item_a,
            REPO_ALPHA,
            Some(worker_session),
        ),
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    let retrieved = response(&invoke_configured(
        &db,
        &worker_retrieve,
        Some(&key_path),
        true,
    ));
    assert_eq!(retrieved["ok"], Value::Bool(true), "{retrieved}");
    assert_eq!(retrieved["result"]["count"], 1);
    assert_eq!(retrieved["result"]["memories"][0]["memory_id"], memory_id);

    let counts = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime must build")
        .block_on(database_counts(&db));
    assert_eq!(counts, (0, 1, 1));

    let reviewer_retrieve = attach_capability(
        typed_retrieve_request(
            "cap_reviewer_retrieve",
            &item_a,
            REPO_ALPHA,
            Some(reviewer_session),
        ),
        signed_capability("Reviewer", &item_a, &sessions, &["memory.retrieve"]),
    );
    let reviewer_result = response(&invoke_configured(
        &db,
        &reviewer_retrieve,
        Some(&key_path),
        true,
    ));
    assert_eq!(
        reviewer_result["ok"],
        Value::Bool(true),
        "{reviewer_result}"
    );
    assert_eq!(reviewer_result["result"]["count"], 1);
    assert_eq!(
        reviewer_result["result"]["memories"][0]["memory_id"],
        memory_id
    );

    let reviewer_store = attach_capability(
        typed_store_request(
            "cap_reviewer_store",
            &item_a,
            REPO_ALPHA,
            "capability-reviewer-forbidden-store",
            reviewer_session,
        ),
        signed_capability("Reviewer", &item_a, &sessions, &["memory.store"]),
    );
    let denied_store = response(&invoke_configured(
        &db,
        &reviewer_store,
        Some(&key_path),
        true,
    ));
    assert_eq!(error_code(&denied_store), "CAPABILITY_OPERATION_DENIED");

    let counts_after_reviewer_store = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime must build")
        .block_on(database_counts(&db));
    assert_eq!(counts_after_reviewer_store, counts);

    let cross_item_retrieve = attach_capability(
        typed_retrieve_request(
            "cap_cross_item_retrieve",
            &item_b,
            REPO_ALPHA,
            Some(worker_session),
        ),
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    assert_eq!(
        error_code(&response(&invoke_configured(
            &db,
            &cross_item_retrieve,
            Some(&key_path),
            true,
        ))),
        "CAPABILITY_SCOPE_DENIED"
    );

    let cross_item_store = attach_capability(
        typed_store_request(
            "cap_cross_item_store",
            &item_b,
            REPO_ALPHA,
            "capability-cross-item-store",
            worker_session,
        ),
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    assert_eq!(
        error_code(&response(&invoke_configured(
            &db,
            &cross_item_store,
            Some(&key_path),
            true,
        ))),
        "CAPABILITY_SCOPE_DENIED"
    );

    let cross_session_store = attach_capability(
        typed_store_request(
            "cap_cross_session_store",
            &item_a,
            REPO_ALPHA,
            "capability-cross-session-store",
            "unauthorized-session",
        ),
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    assert_eq!(
        error_code(&response(&invoke_configured(
            &db,
            &cross_session_store,
            Some(&key_path),
            true,
        ))),
        "CAPABILITY_SESSION_DENIED"
    );

    let cross_session_retrieve = attach_capability(
        typed_retrieve_request(
            "cap_cross_session_retrieve",
            &item_a,
            REPO_ALPHA,
            Some("unauthorized-session"),
        ),
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    assert_eq!(
        error_code(&response(&invoke_configured(
            &db,
            &cross_session_retrieve,
            Some(&key_path),
            true,
        ))),
        "CAPABILITY_SESSION_DENIED"
    );

    let missing_capability =
        typed_retrieve_request("cap_missing", &item_a, REPO_ALPHA, Some(worker_session));
    assert_eq!(
        error_code(&response(&invoke_configured(
            &db,
            &missing_capability,
            Some(&key_path),
            true,
        ))),
        "CAPABILITY_MISSING"
    );

    let final_counts = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime must build")
        .block_on(database_counts(&db));
    assert_eq!(final_counts, counts);
}
