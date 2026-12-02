use ai_memory_adapter::storage::{
    calculate_content_hash, SqliteStorage, StoreMemory, TypedMemoryError, TypedMemoryFilter,
    TypedScope, TypedStoreRequest,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use uuid::Uuid;

fn database_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ai-memory-adapter-v02-typed-{label}-{}.sqlite3",
        Uuid::new_v4()
    ))
}

fn scope() -> TypedScope {
    TypedScope {
        work_item_id: "wi_550e8400-e29b-41d4-a716-446655440000".into(),
        repository: "oahcom/ai-memory-adapter".into(),
    }
}

fn metadata() -> (Value, Value) {
    (
        json!({
            "actor_id": "owner-001",
            "role": "coordinator",
            "session_id": "session-001"
        }),
        json!({
            "source_type": "user_instruction",
            "source_id": "issue-001",
            "captured_at": "2026-11-30T10:00:00Z"
        }),
    )
}

fn payload(kind: &str, id: &str) -> Value {
    match kind {
        "invariant" => json!({
            "invariant_id": id,
            "statement": "All typed reads must be WorkItem scoped.",
            "severity": "mandatory",
            "authority": "owner",
            "status": "active",
            "supersedes": null
        }),
        "ruling" => json!({
            "ruling_id": id,
            "subject": "storage",
            "decision": "Use SQLite for typed storage.",
            "rationale": "The adapter already uses SQLite.",
            "authority": "owner",
            "status": "active",
            "supersedes": null
        }),
        "open_finding" => json!({
            "finding_id": id,
            "severity": "MAJOR",
            "description": "A stale retrieval path is not scoped.",
            "status": "open",
            "first_discovered_head_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "first_discovered_at": "2026-11-30T10:00:00Z",
            "closed_at": null,
            "closed_validation_head_sha": null,
            "closure_anchor_id": null,
            "related_attempt_ids": [],
            "related_anchor_ids": []
        }),
        "attempt_record" => json!({
            "attempt_id": id,
            "round": 1,
            "actor_role": "implementer",
            "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "outcome": "failed",
            "started_at": "2026-11-30T10:00:00Z",
            "finished_at": "2026-11-30T10:10:00Z",
            "error_fingerprints": [],
            "affected_finding_ids": [],
            "execution_anchor_ids": [],
            "summary": "The focused test run failed."
        }),
        "anti_pattern" => json!({
            "anti_pattern_id": id,
            "pattern_key": "retry-stale-base",
            "description": "Retrying a patch on a changed base.",
            "error_fingerprints": [],
            "origin_attempt_ids": ["attempt-001"],
            "status": "active",
            "recommended_avoidance": "Rebase and rerun validation."
        }),
        "frozen_spec" => json!({
            "spec_id": id,
            "version": 1,
            "content": "The typed storage contract.",
            "content_hash": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            "frozen_at": "2026-11-30T10:00:00Z",
            "authority": "coordinator"
        }),
        "deterministic_check_output" => json!({
            "check_id": id,
            "anchor_id": "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
            "check_name": "cargo-test",
            "status": "passed",
            "output_digest": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
            "summary": "The focused tests passed.",
            "executed_at": "2026-11-30T10:00:00Z"
        }),
        _ => panic!("unknown fixture kind"),
    }
}

fn request(request_id: &str, kind: &str, id: &str) -> TypedStoreRequest {
    let (created_by, provenance) = metadata();
    let scope = scope();
    let mut memory = StoreMemory {
        kind: kind.into(),
        schema_version: 1,
        content_hash: String::new(),
        created_by,
        provenance,
        verification_status: "unverified".into(),
        payload: payload(kind, id),
    };
    memory.content_hash = calculate_content_hash(&scope, &memory).unwrap();
    TypedStoreRequest {
        request_id: request_id.into(),
        scope,
        memory,
    }
}

async fn open_db(label: &str) -> (SqliteStorage, PathBuf) {
    let path = database_path(label);
    let storage = SqliteStorage::open(&path).await.unwrap();
    (storage, path)
}

async fn cleanup(storage: SqliteStorage, path: PathBuf) {
    storage.pool().close().await;
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("sqlite3-shm"));
    let _ = std::fs::remove_file(path.with_extension("sqlite3-wal"));
}

#[tokio::test]
async fn accepts_all_eight_contract_kinds() {
    let (storage, path) = open_db("eight-kinds").await;
    for (kind, id) in [
        ("invariant", "inv-001"),
        ("ruling", "rul-001"),
        ("open_finding", "finding-001"),
        ("attempt_record", "attempt-001"),
        ("anti_pattern", "anti-001"),
        ("frozen_spec", "spec-001"),
        ("deterministic_check_output", "check-001"),
    ] {
        storage
            .store_typed_memory(request(&format!("req-{id}"), kind, id))
            .await
            .unwrap();
    }

    // ExactAnchor is generated from its six-field canonical identity input.
    let mut anchor = json!({
        "anchor_id": "",
        "repo": "oahcom/ai-memory-adapter",
        "pr": 300,
        "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "ci_state": "passed",
        "tool_name": "sandbox-executor",
        "tool_output_digest": "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        "error_fingerprint": null,
        "issued_at": "2026-11-30T10:00:00Z",
        "issuer": "execution-plane"
    });
    let mut anchor_memory = StoreMemory {
        kind: "exact_anchor".into(),
        schema_version: 1,
        content_hash: String::new(),
        created_by: metadata().0,
        provenance: metadata().1,
        verification_status: "unverified".into(),
        payload: anchor.clone(),
    };
    let anchor_id = {
        // The public helper validates and computes the full content digest;
        // the anchor ID itself is calculated by the module's canonical rule.
        use sha2::{Digest, Sha256};
        let input = json!({
            "repo": "oahcom/ai-memory-adapter",
            "pr": 300,
            "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "tool_name": "sandbox-executor",
            "tool_output_digest": "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
        });
        let bytes = serde_jcs::to_vec(&input).unwrap();
        hex::encode(Sha256::digest(bytes))
    };
    anchor["anchor_id"] = json!(anchor_id);
    anchor_memory.payload = anchor;
    anchor_memory.content_hash = calculate_content_hash(&scope(), &anchor_memory).unwrap();
    storage
        .store_typed_memory(TypedStoreRequest {
            request_id: "req-anchor-001".into(),
            scope: scope(),
            memory: anchor_memory,
        })
        .await
        .unwrap();

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(count, 8);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn same_request_id_replays_original_receipt_and_memory_id() {
    let (storage, path) = open_db("request-replay").await;
    let first = request("request-001", "invariant", "inv-001");
    let stored = storage.store_typed_memory(first.clone()).await.unwrap();
    let replay = storage.store_typed_memory(first).await.unwrap();

    assert_eq!(stored.receipt, replay.receipt);
    assert_eq!(stored.memory.memory_id, replay.memory.memory_id);
    assert!(replay.duplicate);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn request_id_reuse_with_different_request_digest_conflicts_without_writes() {
    let (storage, path) = open_db("request-conflict").await;
    storage
        .store_typed_memory(request("request-001", "invariant", "inv-001"))
        .await
        .unwrap();

    let mut changed = request("request-001", "invariant", "inv-001");
    changed.memory.payload["statement"] = json!("Changed statement.");
    changed.memory.content_hash = calculate_content_hash(&changed.scope, &changed.memory).unwrap();

    let error = storage.store_typed_memory(changed).await.unwrap_err();
    assert!(error.to_string().contains("IDEMPOTENCY_CONFLICT"));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn different_request_ids_for_same_logical_record_conflict_without_writes() {
    let (storage, path) = open_db("logical-dedup").await;
    storage
        .store_typed_memory(request("request-001", "invariant", "inv-001"))
        .await
        .unwrap();

    let error = storage
        .store_typed_memory(request("request-002", "invariant", "inv-001"))
        .await
        .unwrap_err();

    assert!(error.to_string().contains("IDENTITY_CONFLICT"));

    let memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert_eq!(memories, 1);
    assert_eq!(receipts, 1);
    assert!(storage
        .get_store_receipt("request-002")
        .await
        .unwrap()
        .is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn concurrent_different_request_ids_for_same_logical_identity_conflict() {
    let (storage, path) = open_db("logical-dedup-concurrent").await;

    let (first, second) = tokio::join!(
        storage.store_typed_memory(request(
            "request-concurrent-001",
            "invariant",
            "inv-concurrent-001",
        )),
        storage.store_typed_memory(request(
            "request-concurrent-002",
            "invariant",
            "inv-concurrent-001",
        )),
    );

    let successes = usize::from(first.is_ok()) + usize::from(second.is_ok());
    assert_eq!(successes, 1, "exactly one concurrent write must succeed");

    let errors = [first.err(), second.err()];
    let conflicts = errors
        .iter()
        .filter(|error| matches!(error, Some(TypedMemoryError::IdentityConflict(_))))
        .count();
    assert_eq!(conflicts, 1, "losing write must return IDENTITY_CONFLICT");

    let memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert_eq!(memories, 1);
    assert_eq!(receipts, 1);

    let first_receipt = storage
        .get_store_receipt("request-concurrent-001")
        .await
        .unwrap();
    let second_receipt = storage
        .get_store_receipt("request-concurrent-002")
        .await
        .unwrap();

    assert_ne!(first_receipt.is_some(), second_receipt.is_some());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn same_logical_identity_with_changed_immutable_content_conflicts() {
    let (storage, path) = open_db("identity-conflict").await;
    storage
        .store_typed_memory(request("request-001", "invariant", "inv-001"))
        .await
        .unwrap();

    let mut changed = request("request-002", "invariant", "inv-001");
    changed.memory.payload["statement"] = json!("Different immutable statement.");
    changed.memory.content_hash = calculate_content_hash(&changed.scope, &changed.memory).unwrap();

    let error = storage.store_typed_memory(changed).await.unwrap_err();
    assert!(error.to_string().contains("IDENTITY_CONFLICT"));
    let receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(receipts, 1);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn distinct_logical_ids_are_not_deduplicated_by_content_hash() {
    let (storage, path) = open_db("distinct-ids").await;
    let first = request("request-001", "invariant", "inv-001");
    let mut second = request("request-002", "invariant", "inv-002");
    second.memory.payload["statement"] = first.memory.payload["statement"].clone();
    second.memory.content_hash = calculate_content_hash(&second.scope, &second.memory).unwrap();

    let a = storage.store_typed_memory(first).await.unwrap();
    let b = storage.store_typed_memory(second).await.unwrap();
    assert_ne!(a.memory.memory_id, b.memory.memory_id);

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(count, 2);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn invalid_work_item_id_is_rejected() {
    let (storage, path) = open_db("bad-work-item").await;
    let mut value = request("request-001", "invariant", "inv-001");
    value.scope.work_item_id = "WI-001".into();
    let error = storage.store_typed_memory(value).await.unwrap_err();
    assert!(error.to_string().contains("INVALID_WORK_ITEM_ID"));
    cleanup(storage, path).await;
}

#[tokio::test]
async fn submitted_content_hash_must_match_flat_preimage() {
    let (storage, path) = open_db("bad-content-hash").await;
    let mut value = request("request-001", "invariant", "inv-001");
    value.memory.content_hash = "0".repeat(64);
    let error = storage.store_typed_memory(value).await.unwrap_err();
    assert!(error.to_string().contains("INVALID_TYPED_MEMORY"));
    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_memory_and_receipt_commit_atomically() {
    let (storage, path) = open_db("atomic").await;
    sqlx::query(
        "CREATE TRIGGER fail_store_receipt
         BEFORE INSERT ON store_receipts
         BEGIN SELECT RAISE(ABORT, 'injected receipt failure'); END",
    )
    .execute(storage.pool())
    .await
    .unwrap();

    assert!(storage
        .store_typed_memory(request("request-001", "invariant", "inv-001"))
        .await
        .is_err());
    let memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(memories, 0);
    assert_eq!(receipts, 0);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn receipt_is_retrievable_by_request_id_after_reopen() {
    let (storage, path) = open_db("receipt-reopen").await;
    let stored = storage
        .store_typed_memory(request("request-001", "invariant", "inv-001"))
        .await
        .unwrap();
    storage.pool().close().await;

    let reopened = SqliteStorage::open(&path).await.unwrap();
    let receipt = reopened
        .get_store_receipt("request-001")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt, stored.receipt);
    cleanup(reopened, path).await;
}

#[tokio::test]
async fn typed_listing_is_work_item_scoped_and_filtered() {
    let (storage, path) = open_db("list").await;
    storage
        .store_typed_memory(request("request-001", "invariant", "inv-001"))
        .await
        .unwrap();
    let rows = storage
        .list_typed_memories(
            &scope().work_item_id,
            TypedMemoryFilter {
                kind: Some("invariant".into()),
                verification_status: Some("unverified".into()),
                limit: 10,
                offset: 0,
            },
        )
        .await
        .unwrap();
    assert!(
        rows.is_empty(),
        "records without a persisted C/P proof must not be exposed by unauthenticated listing"
    );
    cleanup(storage, path).await;
}

#[tokio::test]
async fn unknown_kind_returns_unknown_memory_kind() {
    let (storage, path) = open_db("unknown-kind").await;
    let mut value = request("request-001", "invariant", "inv-001");
    value.memory.kind = "unknown".into();
    let error = storage.store_typed_memory(value).await.unwrap_err();
    assert!(error.to_string().contains("UNKNOWN_MEMORY_KIND"));
    cleanup(storage, path).await;
}

#[tokio::test]
async fn payload_scope_member_is_rejected() {
    let value = request("request-001", "invariant", "inv-001");
    let mut memory = value.memory;
    memory.payload["scope"] = json!({
        "work_item_id": value.scope.work_item_id,
        "repository": value.scope.repository
    });

    let error = calculate_content_hash(&value.scope, &memory).unwrap_err();
    assert!(error.to_string().contains("INVALID_TYPED_MEMORY"));
}

#[tokio::test]
async fn arbitrary_nonempty_source_type_is_accepted() {
    let (storage, path) = open_db("arbitrary-source-type").await;
    let mut value = request("request-001", "invariant", "inv-001");
    value.memory.provenance["source_type"] = json!("owner_defined_future_source");
    value.memory.content_hash = calculate_content_hash(&value.scope, &value.memory).unwrap();

    storage.store_typed_memory(value).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn duplicate_string_array_values_are_rejected() {
    let (storage, path) = open_db("duplicate-array").await;
    let mut value = request("request-001", "attempt_record", "attempt-001");
    value.memory.payload["affected_finding_ids"] = json!(["finding-1", "finding-1"]);
    let error = calculate_content_hash(&value.scope, &value.memory).unwrap_err();
    assert!(error.to_string().contains("INVALID_TYPED_MEMORY"));
    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_provenance_node_id_rebinding_fails_closed() {
    let (storage, path) = open_db("typed-provenance-node-rebinding").await;
    sqlx::query("INSERT INTO typed_provenance_nodes (provenance_node_id, canonical_digest, node_json, content) VALUES (?, ?, ?, ?)")
        .bind("shared-v02-node-id").bind("a".repeat(64)).bind("{}").bind(b"first-content".as_slice())
        .execute(storage.pool()).await.unwrap();
    let conflict = sqlx::query("INSERT INTO typed_provenance_nodes (provenance_node_id, canonical_digest, node_json, content) VALUES (?, ?, ?, ?)")
        .bind("shared-v02-node-id").bind("b".repeat(64)).bind("{\"rebound\":true}").bind(b"different-content".as_slice())
        .execute(storage.pool()).await;
    assert!(
        conflict.is_err(),
        "a provenance_node_id must never be rebound to another digest/content"
    );
    let persisted: String = sqlx::query_scalar(
        "SELECT canonical_digest FROM typed_provenance_nodes WHERE provenance_node_id = ?",
    )
    .bind("shared-v02-node-id")
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(persisted, "a".repeat(64));
    cleanup(storage, path).await;
}

#[tokio::test]
async fn old_v01_memories_table_remains_independent() {
    let (storage, path) = open_db("v01-independent").await;
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'memories'",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(exists, 1);

    let typed_fk: Vec<sqlx::sqlite::SqliteRow> =
        sqlx::query("PRAGMA foreign_key_list(typed_memories)")
            .fetch_all(storage.pool())
            .await
            .unwrap();
    assert!(typed_fk.is_empty());
    cleanup(storage, path).await;
}

#[test]
fn content_hash_matches_exact_flat_preimage() {
    use sha2::{Digest, Sha256};

    let value = request("request-flat-preimage", "invariant", "inv-flat-001");

    let expected_preimage = json!({
        "schema_version": 1,
        "kind": "invariant",
        "work_item_id": value.scope.work_item_id,
        "repository": value.scope.repository,
        "payload.invariant_id": "inv-flat-001",
        "payload.statement": "All typed reads must be WorkItem scoped.",
        "payload.severity": "mandatory",
        "payload.authority": "owner",
        "payload.status": "active",
        "payload.supersedes": null
    });

    let expected_bytes = serde_jcs::to_vec(&expected_preimage).unwrap();
    let expected_hash = hex::encode(Sha256::digest(expected_bytes));

    assert_eq!(value.memory.content_hash, expected_hash);
    assert_eq!(
        calculate_content_hash(&value.scope, &value.memory).unwrap(),
        expected_hash
    );
}

#[test]
fn content_hash_excludes_created_by_provenance_and_verification_status() {
    let value = request("request-excluded-fields", "invariant", "inv-excluded-001");
    let original_hash = calculate_content_hash(&value.scope, &value.memory).unwrap();

    let mut changed_metadata = value.memory.clone();
    changed_metadata.created_by["actor_id"] = json!("different-actor");
    changed_metadata.provenance["source_id"] = json!("different-source");
    changed_metadata.verification_status = "verified".into();

    assert_eq!(
        calculate_content_hash(&value.scope, &changed_metadata).unwrap(),
        original_hash
    );
}
