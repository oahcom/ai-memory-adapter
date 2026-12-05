//! Process-level regression tests for v0.2 stdio scope isolation,
//! receipt lookup, and capability enforcement.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use ai_memory_adapter::{
    capability::{canonical_signing_bytes, verify_and_authenticate, Capability},
    provenance::{
        AuthorshipEvent, ConfidentialityLabel, ConfidentialityLevel, ContentDigest,
        EvidenceTrustClass, ProvenanceNode,
    },
    storage::{
        typed_memory::{
            calculate_content_hash, StoreMemory, TypedMemoryFilter, TypedScope, TypedStoreRequest,
        },
        SqliteStorage,
    },
};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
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
            "actor_id": "v02-integration-test",
            "role": "implementer",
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

fn store_status_request(item: &str, session: &str) -> Value {
    json!({
        "contract_version": "0.2",
        "request_id": "status-request",
        "operation": "get_store_status",
        "payload": {
            "work_item_id": item,
            "session_id": session,
            "idempotency_key": "status-key",
            "payload_digest": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        }
    })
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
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
    let (key_path, _key_cleanup) = key_file("multi-repository");
    let item = work_item();
    let sessions = ["session-alpha", "session-beta"];
    let operations = ["memory.store", "memory.retrieve"];

    let alpha_request = attach_capability(
        typed_store_request(
            "multi_repo_alpha",
            &item,
            REPO_ALPHA,
            "invariant-alpha",
            "session-alpha",
        ),
        signed_capability("Worker", &item, &sessions, &operations),
    );
    let beta_request = attach_capability(
        typed_store_request(
            "multi_repo_beta",
            &item,
            REPO_BETA,
            "invariant-beta",
            "session-beta",
        ),
        signed_capability("Worker", &item, &sessions, &operations),
    );
    let alpha = response(&invoke_configured(
        &db,
        &alpha_request,
        Some(&key_path),
        true,
    ));
    let beta = response(&invoke_configured(
        &db,
        &beta_request,
        Some(&key_path),
        true,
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

    let mut list =
        typed_retrieve_request("multi_repo_list", &item, REPO_ALPHA, Some("session-alpha"));
    list["payload"]["filter"] =
        json!({"kind":"invariant","verification_status":"verified","limit":50,"offset":0});
    let list = attach_capability(
        list,
        signed_capability("Worker", &item, &sessions, &operations),
    );
    let listed = response(&invoke_configured(&db, &list, Some(&key_path), true));
    assert_eq!(listed["ok"], Value::Bool(true), "{listed}");
    assert_eq!(listed["result"]["count"], 1);
    let memories = listed["result"]["memories"]
        .as_array()
        .expect("memories must be an array");
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0]["memory_id"], alpha_memory_id);
    assert_eq!(memories[0]["repository"], REPO_ALPHA);
    assert_ne!(memories[0]["memory_id"], beta_memory_id);

    let mut cross_repository_get = typed_retrieve_request(
        "multi_repo_cross_get",
        &item,
        REPO_BETA,
        Some("session-alpha"),
    );
    cross_repository_get["payload"]["memory_id"] = Value::String(alpha_memory_id);
    let cross_repository_get = attach_capability(
        cross_repository_get,
        signed_capability("Worker", &item, &sessions, &operations),
    );
    let isolated = response(&invoke_configured(
        &db,
        &cross_repository_get,
        Some(&key_path),
        true,
    ));
    assert_eq!(isolated["ok"], Value::Bool(true), "{isolated}");
    assert_eq!(isolated["result"]["count"], 0);
    assert_eq!(isolated["result"]["memories"], json!([]));
}

#[test]
fn v02_receipt_lookup_is_scoped_to_work_item_and_repository() {
    let db = database_path("receipt-scope");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("receipt-scope");
    let item_a = work_item();
    let item_b = work_item();
    let session = "receipt-session";
    let sessions = [session];
    let operations = ["memory.store", "memory.retrieve"];

    let store = attach_capability(
        typed_store_request(
            "receipt_origin",
            &item_a,
            REPO_ALPHA,
            "receipt-invariant",
            session,
        ),
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    let stored = response(&invoke_configured(&db, &store, Some(&key_path), true));
    assert_eq!(stored["ok"], Value::Bool(true), "{stored}");

    let mut lookup = typed_retrieve_request("receipt_lookup", &item_a, REPO_ALPHA, Some(session));
    lookup["payload"]["receipt_request_id"] = json!("receipt_origin");
    let lookup = attach_capability(
        lookup,
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    let found = response(&invoke_configured(&db, &lookup, Some(&key_path), true));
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

    let mut wrong_item =
        typed_retrieve_request("receipt_wrong_item", &item_b, REPO_ALPHA, Some(session));
    wrong_item["payload"]["receipt_request_id"] = json!("receipt_origin");
    let wrong_item = attach_capability(
        wrong_item,
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    assert_eq!(
        error_code(&response(&invoke_configured(
            &db,
            &wrong_item,
            Some(&key_path),
            true
        ))),
        "CAPABILITY_SCOPE_DENIED"
    );

    let mut wrong_repository =
        typed_retrieve_request("receipt_wrong_repo", &item_a, REPO_BETA, Some(session));
    wrong_repository["payload"]["receipt_request_id"] = json!("receipt_origin");
    let wrong_repository = attach_capability(
        wrong_repository,
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    let missing_repository = response(&invoke_configured(
        &db,
        &wrong_repository,
        Some(&key_path),
        true,
    ));
    assert_eq!(
        missing_repository["ok"],
        Value::Bool(true),
        "{missing_repository}"
    );
    assert_eq!(missing_repository["result"]["receipt"], Value::Null);

    let mut combined_memory_id =
        typed_retrieve_request("receipt_with_memory_id", &item_a, REPO_ALPHA, Some(session));
    combined_memory_id["payload"]["receipt_request_id"] = json!("receipt_origin");
    combined_memory_id["payload"]["memory_id"] = stored["result"]["memory_id"].clone();
    let combined_memory_id = attach_capability(
        combined_memory_id,
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    assert_eq!(
        error_code(&response(&invoke_configured(
            &db,
            &combined_memory_id,
            Some(&key_path),
            true
        ))),
        "INVALID_TYPED_MEMORY"
    );

    let mut combined_filter =
        typed_retrieve_request("receipt_with_filter", &item_a, REPO_ALPHA, Some(session));
    combined_filter["payload"]["receipt_request_id"] = json!("receipt_origin");
    combined_filter["payload"]["filter"] = json!({"kind":"invariant"});
    let combined_filter = attach_capability(
        combined_filter,
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    assert_eq!(
        error_code(&response(&invoke_configured(
            &db,
            &combined_filter,
            Some(&key_path),
            true
        ))),
        "INVALID_TYPED_MEMORY"
    );
}

#[test]
fn v02_attempt_records_are_never_returned_by_authorized_retrieval() {
    let db = database_path("attempt-record-isolation");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("attempt-record-isolation");
    let item = work_item();
    let session = "attempt-session";
    let sessions = [session];
    let operations = ["memory.store", "memory.retrieve"];
    let scope = TypedScope {
        work_item_id: item.clone(),
        repository: REPO_ALPHA.into(),
    };
    let mut memory = StoreMemory {
        kind: "attempt_record".into(),
        schema_version: 1,
        content_hash: "0".repeat(64),
        created_by: json!({"actor_id":"v02-integration-test","role":"implementer","session_id":session}),
        provenance: json!({"source_type":"work_item","source_id":item,"captured_at":"2026-11-21T10:00:00Z"}),
        verification_status: "verified".into(),
        payload: json!({
            "attempt_id":"attempt-isolated-001", "round":1, "actor_role":"implementer",
            "base_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "head_sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "outcome":"failed", "started_at":"2026-11-21T10:00:00Z",
            "finished_at":"2026-11-21T10:10:00Z", "error_fingerprints":[],
            "affected_finding_ids":[], "execution_anchor_ids":[], "summary":"isolated attempt"
        }),
    };
    memory.content_hash = calculate_content_hash(&scope, &memory).expect("attempt content hash");
    let request_id = "attempt-isolated-store";
    let request = json!({"contract_version":"0.2","request_id":request_id,"operation":"store","payload":{"scope":scope,"memory":memory}});
    let request = attach_capability(
        request,
        signed_capability("Worker", &item, &sessions, &operations),
    );
    let stored = response(&invoke_configured(&db, &request, Some(&key_path), true));
    assert_eq!(stored["ok"], Value::Bool(true), "{stored}");
    let memory_id = stored["result"]["memory_id"].as_str().expect("memory id");

    let mut retrieve = typed_retrieve_request(
        "attempt-isolated-retrieve",
        &item,
        REPO_ALPHA,
        Some(session),
    );
    retrieve["payload"]["memory_id"] = Value::String(memory_id.to_owned());
    let retrieve = attach_capability(
        retrieve,
        signed_capability("Worker", &item, &sessions, &operations),
    );
    let result = response(&invoke_configured(&db, &retrieve, Some(&key_path), true));
    assert_eq!(result["ok"], Value::Bool(true), "{result}");
    assert_eq!(result["result"]["count"], 0);
    assert_eq!(result["result"]["memories"], json!([]));
}

#[tokio::test]
async fn v02_provenance_ancestor_graph_is_persisted_and_verified() {
    let db = database_path("provenance-ancestor-graph");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("provenance-ancestor-graph");
    let item = work_item();
    let session = "provenance-session";
    let sessions = [session];
    let operations = ["memory.store", "memory.retrieve"];
    let capability = signed_capability("Worker", &item, &sessions, &operations);
    let capability_id = capability["capability_id"].as_str().unwrap().to_owned();
    let mut request = typed_store_request(
        "provenance-graph-store",
        &item,
        REPO_ALPHA,
        "provenance-graph-invariant",
        session,
    );
    let mut memory: StoreMemory =
        serde_json::from_value(request["payload"]["memory"].clone()).unwrap();
    let payload_bytes = serde_json::to_string(&memory.payload).unwrap().into_bytes();
    let source_content = json!({"source":"verified ancestor bytes"});
    let source_bytes = serde_json::to_string(&source_content).unwrap().into_bytes();
    let digest = |bytes: &[u8]| hex::encode(sha2::Sha256::digest(bytes));
    let label = || ConfidentialityLabel {
        level: ConfidentialityLevel::Restricted,
        permitted_principals: BTreeSet::from(["v02-integration-test".into()]),
        permitted_purposes: BTreeSet::from(["memory.context.retrieve".into()]),
        permitted_audiences: BTreeSet::from(["implementer".into(), "reviewer".into()]),
    };
    let source_id = "typed-source-node-1".to_owned();
    let source_node = ProvenanceNode {
        provenance_node_id: source_id.clone(),
        object_id: digest(&source_bytes),
        content_digest: ContentDigest {
            algorithm: "SHA-256".into(),
            value: digest(&source_bytes),
        },
        producer_identity: "v02-integration-test".into(),
        producer_role: "implementer".into(),
        created_at: "2026-12-01T00:00:00Z".into(),
        transformation_id: "source".into(),
        transformation_version: "1".into(),
        source_node_ids: vec![],
        source_node_digests: BTreeMap::new(),
        authorship_events: vec![AuthorshipEvent {
            event_id: "source-event-1".into(),
            principal: "v02-integration-test".into(),
            role: "implementer".into(),
            occurred_at: "2026-12-01T00:00:00Z".into(),
        }],
        signature_or_attestation_refs: vec![capability_id.clone()],
        confidentiality_labels: vec![label()],
        evidence_trust_class: EvidenceTrustClass::Authenticated,
    };
    let source_digest = source_node.canonical_digest().unwrap();
    let root_node = ProvenanceNode {
        provenance_node_id: "typed-root-node-1".into(),
        object_id: digest(&payload_bytes),
        content_digest: ContentDigest {
            algorithm: "SHA-256".into(),
            value: digest(&payload_bytes),
        },
        producer_identity: "v02-integration-test".into(),
        producer_role: "implementer".into(),
        created_at: "2026-12-01T00:00:01Z".into(),
        transformation_id: "source".into(),
        transformation_version: "1".into(),
        source_node_ids: vec![source_id.clone()],
        source_node_digests: BTreeMap::from([(source_id.clone(), source_digest)]),
        authorship_events: vec![AuthorshipEvent {
            event_id: "root-event-1".into(),
            principal: "v02-integration-test".into(),
            role: "implementer".into(),
            occurred_at: "2026-12-01T00:00:01Z".into(),
        }],
        signature_or_attestation_refs: vec![capability_id],
        confidentiality_labels: vec![label()],
        evidence_trust_class: EvidenceTrustClass::Authenticated,
    };
    memory.provenance["provenance_node"] = serde_json::to_value(&root_node).unwrap();
    memory.provenance["provenance_node_digest"] = json!(root_node.canonical_digest().unwrap());
    memory.provenance["provenance_nodes"] =
        json!([{"provenance_node":source_node,"content":source_content}]);
    memory.content_hash = calculate_content_hash(
        &TypedScope {
            work_item_id: item.clone(),
            repository: REPO_ALPHA.into(),
        },
        &memory,
    )
    .unwrap();
    request["payload"]["memory"] = serde_json::to_value(memory).unwrap();
    request = attach_capability(request, capability);
    let stored = response(&invoke_configured(&db, &request, Some(&key_path), true));
    assert_eq!(stored["ok"], Value::Bool(true), "{stored}");
    let memory_id = stored["result"]["memory_id"].as_str().unwrap();
    let storage = SqliteStorage::open(&db).await.unwrap();
    let node_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_provenance_nodes")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(node_count, 2, "root and ancestor nodes must both persist");
    sqlx::query("UPDATE typed_provenance_nodes SET content = ? WHERE provenance_node_id = ?")
        .bind(b"tampered ancestor".as_slice())
        .bind(&source_id)
        .execute(storage.pool())
        .await
        .unwrap();
    drop(storage);
    let mut retrieve = typed_retrieve_request(
        "provenance-graph-retrieve",
        &item,
        REPO_ALPHA,
        Some(session),
    );
    retrieve["payload"]["memory_id"] = json!(memory_id);
    retrieve = attach_capability(
        retrieve,
        signed_capability("Worker", &item, &sessions, &operations),
    );
    let rejected = response(&invoke_configured(&db, &retrieve, Some(&key_path), true));
    assert_eq!(
        rejected["ok"],
        Value::Bool(false),
        "tampered ancestor graph must fail closed: {rejected}"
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

    // A caller may have several authorized sessions, but each request is
    // constrained to the explicitly selected session.
    let other_session_store = attach_capability(
        typed_store_request(
            "cap_worker_store_other_session",
            &item_a,
            REPO_ALPHA,
            "capability-worker-other-session-invariant",
            reviewer_session,
        ),
        signed_capability("Worker", &item_a, &sessions, &operations),
    );
    let other_session_stored = response(&invoke_configured(
        &db,
        &other_session_store,
        Some(&key_path),
        true,
    ));
    assert_eq!(
        other_session_stored["ok"],
        Value::Bool(true),
        "{other_session_stored}"
    );
    let other_session_memory_id = other_session_stored["result"]["memory_id"]
        .as_str()
        .expect("second session store must return memory_id");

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
    assert_ne!(
        retrieved["result"]["memories"][0]["memory_id"],
        other_session_memory_id
    );

    let counts = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime must build")
        .block_on(database_counts(&db));
    assert_eq!(counts, (0, 2, 2));

    let reviewer_retrieve = attach_capability(
        typed_retrieve_request(
            "cap_reviewer_retrieve",
            &item_a,
            REPO_ALPHA,
            Some(worker_session),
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

#[tokio::test]
async fn typed_authorized_reads_and_receipts_are_bound_to_the_requested_session() {
    let db = database_path("typed-session-binding");
    let _cleanup = Removal(db.clone());
    let item = work_item();
    let session_a = "typed-session-a";
    let session_b = "typed-session-b";
    let sessions = [session_a, session_b];
    let operations = ["memory.store", "memory.retrieve"];
    let request_a = typed_store_request(
        "typed-session-request-a",
        &item,
        REPO_ALPHA,
        "typed-session-invariant-a",
        session_a,
    );
    let request_b = typed_store_request(
        "typed-session-request-b",
        &item,
        REPO_ALPHA,
        "typed-session-invariant-b",
        session_b,
    );
    let capability = signed_capability("Worker", &item, &sessions, &operations);
    let verified = verify_and_authenticate(&attach_capability(request_a.clone(), capability), KEY)
        .expect("capability authorizing both sessions must verify");
    let parse_store = |wire: &Value| -> TypedStoreRequest {
        serde_json::from_value(json!({
            "request_id": wire["request_id"],
            "scope": wire["payload"]["scope"],
            "memory": wire["payload"]["memory"]
        }))
        .expect("typed store request must decode")
    };

    let storage = SqliteStorage::open(&db).await.unwrap();

    let mut wrong_actor = request_a.clone();
    wrong_actor["payload"]["memory"]["created_by"]["actor_id"] =
        Value::String("spoofed-actor".into());
    let actor_error = storage
        .store_typed_memory_authorized(parse_store(&wrong_actor), &verified)
        .await
        .expect_err("actor identity mismatch must be rejected");
    assert!(actor_error
        .to_string()
        .contains("CAPABILITY_ACTOR_BINDING_MISMATCH"));

    let mut wrong_role = request_a.clone();
    wrong_role["payload"]["memory"]["created_by"]["role"] = Value::String("reviewer".into());
    let role_error = storage
        .store_typed_memory_authorized(parse_store(&wrong_role), &verified)
        .await
        .expect_err("actor role mismatch must be rejected");
    assert!(role_error
        .to_string()
        .contains("CAPABILITY_ACTOR_BINDING_MISMATCH"));

    let mut invalid_graph = request_a.clone();
    invalid_graph["request_id"] = Value::String("typed-invalid-graph-request".into());
    invalid_graph["payload"]["memory"]["payload"]["invariant_id"] =
        Value::String("typed-invalid-graph-invariant".into());
    let mut invalid_memory: StoreMemory =
        serde_json::from_value(invalid_graph["payload"]["memory"].clone()).unwrap();
    let invalid_scope: TypedScope =
        serde_json::from_value(invalid_graph["payload"]["scope"].clone()).unwrap();
    invalid_memory.content_hash = calculate_content_hash(&invalid_scope, &invalid_memory).unwrap();
    invalid_graph["payload"]["memory"] = serde_json::to_value(invalid_memory).unwrap();
    invalid_graph["payload"]["memory"]["provenance"]["provenance_node"] =
        json!({"malformed": true});
    invalid_graph["payload"]["memory"]["provenance"]["provenance_node_digest"] =
        Value::String("invalid-digest".into());
    let graph_error = storage
        .store_typed_memory_authorized(parse_store(&invalid_graph), &verified)
        .await
        .expect_err("invalid provenance graph must abort the complete store transaction");
    assert!(
        graph_error.to_string().contains("invalid provenance_node"),
        "unexpected graph failure: {graph_error}"
    );
    let memory_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM typed_memories WHERE work_item_id = ? AND kind = 'invariant'",
    )
    .bind(&item)
    .fetch_one(storage.pool())
    .await
    .unwrap();
    let receipt_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM store_receipts WHERE request_id = 'typed-invalid-graph-request'",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(
        memory_count, 0,
        "failed graph validation must roll back memory rows"
    );
    assert_eq!(
        receipt_count, 0,
        "failed graph validation must roll back receipt rows"
    );

    let stored_a = storage
        .store_typed_memory_authorized(parse_store(&request_a), &verified)
        .await
        .unwrap();
    let stored_b = storage
        .store_typed_memory_authorized(parse_store(&request_b), &verified)
        .await
        .unwrap();

    assert!(storage
        .get_typed_memory_in_scope_authorized(
            &item,
            Some(REPO_ALPHA),
            &stored_b.memory.memory_id,
            &verified,
            session_a,
        )
        .await
        .unwrap()
        .is_none());
    let listed = storage
        .list_typed_memories_in_scope_authorized(
            &item,
            Some(REPO_ALPHA),
            TypedMemoryFilter::default(),
            &verified,
            session_a,
        )
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].memory_id, stored_a.memory.memory_id);
    assert!(storage
        .get_store_receipt_in_scope_authorized(
            &item,
            Some(REPO_ALPHA),
            &stored_b.receipt.request_id,
            &verified,
            session_a,
        )
        .await
        .unwrap()
        .is_none());
}

#[test]
fn get_store_status_enforces_signed_capability_work_item_and_session_scope() {
    let db = database_path("store-status-capability");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("store-status-capability");
    let item = work_item();
    let other_item = work_item();
    let session = "status-authorized-session";
    let operations = ["memory.retrieve"];
    let capability = signed_capability("Worker", &item, &[session], &operations);

    let authorized = attach_capability(store_status_request(&item, session), capability.clone());
    let authorized_response = response(&invoke_configured(&db, &authorized, Some(&key_path), true));
    assert_eq!(
        authorized_response["ok"],
        Value::Bool(true),
        "{authorized_response}"
    );
    assert_eq!(authorized_response["result"]["status"], "NOT_FOUND");

    let unauthorized_work_item = attach_capability(
        store_status_request(&other_item, session),
        capability.clone(),
    );
    let denied_work_item = response(&invoke_configured(
        &db,
        &unauthorized_work_item,
        Some(&key_path),
        true,
    ));
    assert_eq!(error_code(&denied_work_item), "CAPABILITY_SCOPE_DENIED");
    let denied_work_item_without_enforcement = response(&invoke_configured(
        &db,
        &unauthorized_work_item,
        Some(&key_path),
        false,
    ));
    assert_eq!(
        error_code(&denied_work_item_without_enforcement),
        "CAPABILITY_SCOPE_DENIED"
    );

    let unauthorized_session = attach_capability(
        store_status_request(&item, "status-unauthorized-session"),
        capability.clone(),
    );
    let denied_session = response(&invoke_configured(
        &db,
        &unauthorized_session,
        Some(&key_path),
        true,
    ));
    assert_eq!(error_code(&denied_session), "CAPABILITY_SESSION_DENIED");
    let denied_session_without_enforcement = response(&invoke_configured(
        &db,
        &unauthorized_session,
        Some(&key_path),
        false,
    ));
    assert_eq!(
        error_code(&denied_session_without_enforcement),
        "CAPABILITY_SESSION_DENIED"
    );

    let missing = response(&invoke_configured(
        &db,
        &store_status_request(&item, session),
        Some(&key_path),
        true,
    ));
    assert_eq!(error_code(&missing), "CAPABILITY_MISSING");
    assert_eq!(
        missing["error"]["message"],
        "get_store_status requires a verified capability"
    );
    let missing_without_enforcement = response(&invoke_configured(
        &db,
        &store_status_request(&item, session),
        Some(&key_path),
        false,
    ));
    assert_eq!(
        error_code(&missing_without_enforcement),
        "CAPABILITY_MISSING"
    );
    assert_eq!(
        missing_without_enforcement["error"]["message"],
        "get_store_status requires a verified capability"
    );
}

// ---------------------------------------------------------------------------
// Flat v0.2 capability-authorized retrieval regressions.
// ---------------------------------------------------------------------------

fn flat_store_request(
    contract_version: &str,
    item: &str,
    session: &str,
    content: &str,
    confidentiality: &str,
) -> Value {
    json!({
        "contract_version": contract_version,
        "request_id": Uuid::new_v4().to_string(),
        "operation": "store",
        "payload": {
            "work_item_id": item,
            "session_id": session,
            "content": content,
            "provenance": {
                "source_type": "execution_result",
                "source_id": format!("flat-test-{}", Uuid::new_v4()),
                "captured_at": "2026-11-30T12:00:00Z"
            },
            "metadata": {
                "confidentiality_level": confidentiality
            }
        }
    })
}

fn flat_retrieve_request(
    item: &str,
    caller_session: &str,
    query: &str,
    cross_session: bool,
) -> Value {
    json!({
        "contract_version": "0.2",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "retrieve",
        "payload": {
            "work_item_id": item,
            "session_id": caller_session,
            "query": query,
            "limit": 50,
            "threshold": 0.0,
            "cross_session": cross_session
        }
    })
}

fn store_flat_entry(
    db: &Path,
    item: &str,
    session: &str,
    content: &str,
    confidentiality: &str,
    contract_version: &str,
) {
    let request = flat_store_request(contract_version, item, session, content, confidentiality);

    let outcome = invoke_configured(db, &request, None, false);
    let result = response(&outcome);

    assert_eq!(
        result["ok"],
        Value::Bool(true),
        "flat store failed: {result}; stderr: {}",
        outcome.stderr
    );

    assert!(
        result["result"]["memory_id"].as_str().is_some(),
        "flat store must return memory_id: {result}"
    );
}

fn assert_flat_entry(response: &Value, expected_content: &str, expected_session: &str) {
    assert_eq!(response["ok"], Value::Bool(true), "{response}");

    let entries = response["result"]["entries"]
        .as_array()
        .expect("flat retrieve entries must be an array");

    let entry = entries
        .iter()
        .find(|entry| entry["content"] == expected_content)
        .unwrap_or_else(|| {
            panic!("expected content {expected_content:?} not found in entries: {entries:?}")
        });

    assert_eq!(entry["session_id"], expected_session);
}

fn assert_flat_entry_absent(response: &Value, forbidden_content: &str) {
    assert_eq!(response["ok"], Value::Bool(true), "{response}");

    let entries = response["result"]["entries"]
        .as_array()
        .expect("flat retrieve entries must be an array");

    assert!(
        entries
            .iter()
            .all(|entry| entry["content"] != forbidden_content),
        "forbidden entry {forbidden_content:?} leaked: {entries:?}"
    );
}

#[test]
fn flat_v02_same_session_private_entry_is_readable_with_retrieve_capability() {
    let db = database_path("flat-same-session-private");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("flat-same-session-private");

    let item = work_item();
    let session = format!("session-{}", Uuid::new_v4());
    let content = format!("same-session-private-marker-{}", Uuid::new_v4());

    store_flat_entry(&db, &item, &session, &content, "private", "0.2");

    let request = attach_capability(
        flat_retrieve_request(&item, &session, &content, false),
        signed_capability("Worker", &item, &[&session], &["memory.retrieve"]),
    );

    let result = response(&invoke_configured(&db, &request, Some(&key_path), true));

    assert_flat_entry(&result, &content, &session);
}

#[test]
fn flat_v02_same_session_private_retrieval_without_retrieve_operation_is_denied() {
    let db = database_path("flat-same-session-no-retrieve");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("flat-same-session-no-retrieve");

    let item = work_item();
    let session = format!("session-{}", Uuid::new_v4());

    let request = attach_capability(
        flat_retrieve_request(&item, &session, "same-session-no-retrieve-marker", false),
        signed_capability("Worker", &item, &[&session], &["memory.store"]),
    );

    let result = response(&invoke_configured(&db, &request, Some(&key_path), true));

    assert_eq!(error_code(&result), "CAPABILITY_OPERATION_DENIED");
}

#[test]
fn flat_v02_cross_session_private_entry_is_readable_with_cross_session_capability() {
    let db = database_path("flat-cross-session-private");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("flat-cross-session-private");

    let item = work_item();
    let caller_session = format!("caller-{}", Uuid::new_v4());
    let writer_session = format!("writer-{}", Uuid::new_v4());
    let content = format!("cross-session-private-marker-{}", Uuid::new_v4());

    assert_ne!(caller_session, writer_session);

    store_flat_entry(&db, &item, &writer_session, &content, "private", "0.2");

    // Deliberately authorize only the caller's session. Cross-session access
    // is granted by the explicit operation, not by listing the writer session.
    let request = attach_capability(
        flat_retrieve_request(&item, &caller_session, &content, true),
        signed_capability(
            "Worker",
            &item,
            &[&caller_session],
            &["memory.retrieve", "memory.retrieve_cross_session"],
        ),
    );

    let result = response(&invoke_configured(&db, &request, Some(&key_path), true));

    assert_flat_entry(&result, &content, &writer_session);
}

#[test]
fn flat_v02_cross_session_private_retrieval_without_cross_session_operation_is_denied() {
    let db = database_path("flat-cross-session-no-operation");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("flat-cross-session-no-operation");

    let item = work_item();
    let caller_session = format!("caller-{}", Uuid::new_v4());
    let writer_session = format!("writer-{}", Uuid::new_v4());
    let content = format!("cross-session-denied-marker-{}", Uuid::new_v4());

    store_flat_entry(&db, &item, &writer_session, &content, "private", "0.2");

    let request = attach_capability(
        flat_retrieve_request(&item, &caller_session, &content, true),
        signed_capability("Worker", &item, &[&caller_session], &["memory.retrieve"]),
    );

    let result = response(&invoke_configured(&db, &request, Some(&key_path), true));

    assert_eq!(error_code(&result), "CAPABILITY_OPERATION_DENIED");
}

#[test]
fn flat_v02_cross_session_request_outside_capability_work_item_is_denied() {
    let db = database_path("flat-cross-session-wrong-work-item");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("flat-cross-session-wrong-work-item");

    let authorized_item = work_item();
    let requested_item = work_item();
    let caller_session = format!("caller-{}", Uuid::new_v4());

    let request = attach_capability(
        flat_retrieve_request(
            &requested_item,
            &caller_session,
            "wrong-work-item-marker",
            true,
        ),
        signed_capability(
            "Worker",
            &authorized_item,
            &[&caller_session],
            &["memory.retrieve", "memory.retrieve_cross_session"],
        ),
    );

    let result = response(&invoke_configured(&db, &request, Some(&key_path), true));

    assert_eq!(error_code(&result), "CAPABILITY_SCOPE_DENIED");
}

#[test]
fn flat_v02_cross_session_private_entry_from_another_work_item_is_not_exposed() {
    let db = database_path("flat-cross-session-no-cross-item-leak");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("flat-cross-session-no-cross-item-leak");

    let authorized_item = work_item();
    let other_item = work_item();
    let caller_session = format!("caller-{}", Uuid::new_v4());
    let writer_session = format!("writer-{}", Uuid::new_v4());

    let authorized_content = format!("authorized-work-item-marker-{}", Uuid::new_v4());
    let forbidden_content = format!("other-work-item-private-marker-{}", Uuid::new_v4());

    store_flat_entry(
        &db,
        &authorized_item,
        &writer_session,
        &authorized_content,
        "private",
        "0.2",
    );

    store_flat_entry(
        &db,
        &other_item,
        &writer_session,
        &forbidden_content,
        "private",
        "0.2",
    );

    let request = attach_capability(
        flat_retrieve_request(&authorized_item, &caller_session, &authorized_content, true),
        signed_capability(
            "Worker",
            &authorized_item,
            &[&caller_session],
            &["memory.retrieve", "memory.retrieve_cross_session"],
        ),
    );

    let result = response(&invoke_configured(&db, &request, Some(&key_path), true));

    assert_flat_entry(&result, &authorized_content, &writer_session);
    assert_flat_entry_absent(&result, &forbidden_content);
}

#[test]
fn flat_v02_retrieval_without_capability_exposes_public_but_not_private_entries() {
    let db = database_path("flat-legacy-public-only");
    let _cleanup = Removal(db.clone());

    let item = work_item();
    let session = format!("session-{}", Uuid::new_v4());

    let public_content = format!("legacy-public-marker-{}", Uuid::new_v4());
    let private_content = format!("legacy-private-marker-{}", Uuid::new_v4());

    store_flat_entry(&db, &item, &session, &public_content, "public", "0.2");

    store_flat_entry(&db, &item, &session, &private_content, "private", "0.2");

    let request = flat_retrieve_request(
        &item,
        &session,
        &format!("{public_content} {private_content}"),
        false,
    );

    let result = response(&invoke_configured(&db, &request, None, false));

    assert_flat_entry(&result, &public_content, &session);
    assert_flat_entry_absent(&result, &private_content);
}

#[test]
fn flat_v01_retrieval_remains_public_only() {
    let db = database_path("flat-v01-public-only");
    let _cleanup = Removal(db.clone());

    let item = work_item();
    let session = format!("session-{}", Uuid::new_v4());

    let public_content = format!("v01-public-marker-{}", Uuid::new_v4());
    let private_content = format!("v01-private-marker-{}", Uuid::new_v4());

    store_flat_entry(&db, &item, &session, &public_content, "public", "0.1");

    store_flat_entry(&db, &item, &session, &private_content, "private", "0.1");

    let request = json!({
        "contract_version": "0.1",
        "request_id": Uuid::new_v4().to_string(),
        "operation": "retrieve",
        "payload": {
            "work_item_id": item,
            "session_id": session,
            "query": format!("{public_content} {private_content}"),
            "limit": 50,
            "threshold": 0.0
        }
    });

    let result = response(&invoke_configured(&db, &request, None, false));

    assert_flat_entry(&result, &public_content, &session);
    assert_flat_entry_absent(&result, &private_content);
}

#[test]
fn flat_v02_cross_session_retrieval_returns_only_entries_from_requested_work_item() {
    let db = database_path("flat-cross-session-work-item-filter");
    let _cleanup = Removal(db.clone());
    let (key_path, _key_cleanup) = key_file("flat-cross-session-work-item-filter");

    let item = work_item();
    let other_item = work_item();
    let caller_session = format!("caller-{}", Uuid::new_v4());
    let writer_session_a = format!("writer-a-{}", Uuid::new_v4());
    let writer_session_b = format!("writer-b-{}", Uuid::new_v4());

    let item_content_a = format!("work-item-a-marker-{}", Uuid::new_v4());
    let item_content_b = format!("work-item-b-marker-{}", Uuid::new_v4());
    let other_item_content = format!("other-work-item-marker-{}", Uuid::new_v4());

    store_flat_entry(
        &db,
        &item,
        &writer_session_a,
        &item_content_a,
        "private",
        "0.2",
    );

    store_flat_entry(
        &db,
        &item,
        &writer_session_b,
        &item_content_b,
        "private",
        "0.2",
    );

    store_flat_entry(
        &db,
        &other_item,
        &writer_session_a,
        &other_item_content,
        "private",
        "0.2",
    );

    let query = format!("{item_content_a} {item_content_b} {other_item_content}");

    let request = attach_capability(
        flat_retrieve_request(&item, &caller_session, &query, true),
        signed_capability(
            "Worker",
            &item,
            &[&caller_session],
            &["memory.retrieve", "memory.retrieve_cross_session"],
        ),
    );

    let result = response(&invoke_configured(&db, &request, Some(&key_path), true));

    assert_flat_entry(&result, &item_content_a, &writer_session_a);
    assert_flat_entry(&result, &item_content_b, &writer_session_b);
    assert_flat_entry_absent(&result, &other_item_content);

    let entries = result["result"]["entries"]
        .as_array()
        .expect("entries must be an array");

    assert!(
        entries.iter().all(|entry| entry["work_item_id"] == item),
        "cross-session retrieval returned an entry outside the requested WorkItem: {entries:?}"
    );
}

#[test]
fn flat_v02_cross_session_without_capability_is_rejected_even_when_capability_is_optional() {
    let db = database_path("flat-cross-session-missing-capability");
    let _cleanup = Removal(db.clone());

    let item = work_item();
    let caller_session = format!("caller-{}", Uuid::new_v4());

    let request = flat_retrieve_request(
        &item,
        &caller_session,
        "cross-session-without-capability-marker",
        true,
    );

    let result = response(&invoke_configured(&db, &request, None, false));

    assert_eq!(error_code(&result), "CAPABILITY_MISSING");
}
