use ai_memory_adapter::storage::{
    AuthorRole, EngineeringMemory, EngineeringMemoryFilter, MemoryType, MemoryTypeData,
    PullRequest, SourceType, SqliteStorage,
};
use chrono::Utc;
use serde_json::json;
use sqlx::{sqlite::SqliteConnectOptions, Row};
use std::{path::PathBuf, str::FromStr};
use uuid::Uuid;

fn database_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ai-memory-adapter-typed-{label}-{}.sqlite3",
        Uuid::new_v4()
    ))
}

fn timestamp() -> String {
    Utc::now().to_rfc3339()
}

fn finding(id: &str, work_item: &str) -> EngineeringMemory {
    EngineeringMemory {
        memory_id: id.into(),
        work_item_id: work_item.into(),
        schema_version: 1,
        content: "The retrieval path has a stale-anchor issue".into(),
        status: "open".into(),
        severity: Some("major".into()),
        source_type: SourceType::ExternalReference,
        source_id: "review-001".into(),
        author_role: AuthorRole::Reviewer,
        captured_at: timestamp(),
        supersedes: None,
        metadata: json!({}),
        data: MemoryTypeData::Finding {
            finding_code: "STALE_ANCHOR".into(),
            related_anchors: vec![],
            resolution: None,
            resolved_by: None,
            resolved_at: None,
            rejection_evidence: None,
        },
    }
}

fn blocker() -> EngineeringMemory {
    let mut memory = finding("blk-001", "WI-001");
    memory.content = "The tested PR head does not match the current head".into();
    memory.severity = Some("blocker".into());
    memory.status = "open".into();
    memory.source_type = SourceType::ExecutionResult;
    memory.author_role = AuthorRole::System;
    memory.data = MemoryTypeData::Blocker {
        finding_code: "TESTED_HEAD_MISMATCH".into(),
        related_anchors: vec![],
        resolved_by: None,
        resolved_at: None,
        rejection_evidence: None,
    };
    memory
}

fn invariant() -> EngineeringMemory {
    let mut memory = finding("inv-001", "WI-001");
    memory.content = "Reviewer context must remain isolated".into();
    memory.status = "active".into();
    memory.severity = None;
    memory.source_type = SourceType::UserInstruction;
    memory.author_role = AuthorRole::Coordinator;
    memory.data = MemoryTypeData::Invariant {
        invariant_code: "REVIEWER_ISOLATION".into(),
        scope: "work_item".into(),
        priority: "frozen".into(),
        approved_by: "owner-decision-001".into(),
        effective_at: "2026-11-30T06:00:00Z".into(),
        revocation_reason: None,
    };
    memory
}

fn ruling() -> EngineeringMemory {
    let mut memory = finding("rul-001", "WI-001");
    memory.content = "Retain SQLite as the default backend".into();
    memory.status = "active".into();
    memory.severity = None;
    memory.source_type = SourceType::UserInstruction;
    memory.author_role = AuthorRole::Coordinator;
    memory.data = MemoryTypeData::Ruling {
        ruling_code: "DEFAULT_BACKEND".into(),
        decision: "retain_sqlite".into(),
        rationale: "No new runtime dependency in this phase".into(),
        approved_by: "owner-decision-002".into(),
        effective_at: "2026-11-30T06:00:00Z".into(),
        revocation_reason: None,
    };
    memory
}

fn attempt() -> EngineeringMemory {
    let mut memory = finding("att-001", "WI-001");
    memory.content = "Ran the focused storage tests".into();
    memory.status = "started".into();
    memory.severity = None;
    memory.source_type = SourceType::ExecutionResult;
    memory.author_role = AuthorRole::Implementer;
    memory.data = MemoryTypeData::Attempt {
        attempt_kind: "test".into(),
        base_sha: Some("a".repeat(40)),
        head_sha: Some("b".repeat(40)),
        result: None,
        error_fingerprint: None,
        related_findings: vec![],
    };
    memory
}

fn anti_pattern() -> EngineeringMemory {
    let mut memory = finding("ap-001", "WI-001");
    memory.content = "Do not retry an old patch against a changed base".into();
    memory.status = "active".into();
    memory.severity = None;
    memory.source_type = SourceType::ExecutionResult;
    memory.author_role = AuthorRole::System;
    memory.data = MemoryTypeData::AntiPattern {
        pattern_code: "STALE_BASE_RETRY".into(),
        error_fingerprint: None,
        occurrence_count: 2,
        recommended_response: "Rebuild and revalidate from the current base".into(),
        related_attempts: vec!["att-001".into()],
    };
    memory
}

fn anchor() -> EngineeringMemory {
    let mut memory = finding("anc-001", "WI-001");
    memory.content = "Validated PR head and CI state".into();
    memory.status = "current".into();
    memory.severity = None;
    memory.source_type = SourceType::ExecutionResult;
    memory.author_role = AuthorRole::System;
    memory.data = MemoryTypeData::Anchor {
        repo: "oahcom/ai-memory-adapter".into(),
        base_sha: "a".repeat(40),
        head_sha: "b".repeat(40),
        pr: Some(PullRequest {
            number: 300,
            url: "https://github.com/oahcom/ai-memory-adapter/pull/300".into(),
        }),
        ci_state: "passed".into(),
        checked_at: "2026-11-30T06:05:00Z".into(),
    };
    memory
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
async fn store_engineering_memory_accepts_valid_finding() {
    let (storage, path) = open_db("finding").await;
    let stored = storage
        .store_engineering_memory(finding("fnd-001", "WI-001"))
        .await
        .unwrap();

    assert!(!stored.duplicate);
    assert_eq!(stored.memory.memory_type(), MemoryType::Finding);
    assert!(stored.receipt.is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_blocker() {
    let (storage, path) = open_db("blocker").await;
    let stored = storage.store_engineering_memory(blocker()).await.unwrap();

    assert_eq!(stored.memory.memory_type(), MemoryType::Blocker);
    assert!(stored.receipt.is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_invariant() {
    let (storage, path) = open_db("invariant").await;
    let stored = storage.store_engineering_memory(invariant()).await.unwrap();

    assert_eq!(stored.memory.memory_type(), MemoryType::Invariant);
    assert!(stored.receipt.is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_ruling() {
    let (storage, path) = open_db("ruling").await;
    let stored = storage.store_engineering_memory(ruling()).await.unwrap();

    assert_eq!(stored.memory.memory_type(), MemoryType::Ruling);
    assert!(stored.receipt.is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_attempt() {
    let (storage, path) = open_db("attempt").await;
    let stored = storage.store_engineering_memory(attempt()).await.unwrap();

    assert_eq!(stored.memory.memory_type(), MemoryType::Attempt);
    assert!(stored.receipt.is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_anti_pattern() {
    let (storage, path) = open_db("anti-pattern").await;
    let stored = storage
        .store_engineering_memory(anti_pattern())
        .await
        .unwrap();

    assert_eq!(stored.memory.memory_type(), MemoryType::AntiPattern);
    assert!(stored.receipt.is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_anchor() {
    let (storage, path) = open_db("anchor").await;
    let stored = storage.store_engineering_memory(anchor()).await.unwrap();

    assert_eq!(stored.memory.memory_type(), MemoryType::Anchor);
    assert!(stored.receipt.is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn unknown_memory_type_is_rejected() {
    let value = serde_json::json!({
        "memory_type": "unknown"
    });
    assert!(serde_json::from_value::<MemoryType>(value).is_err());
}

#[tokio::test]
async fn invalid_memory_status_transition_is_rejected() {
    let (storage, path) = open_db("invalid-status").await;
    let mut memory = finding("fnd-invalid", "WI-001");
    memory.status = "active".into();
    assert!(storage.store_engineering_memory(memory).await.is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn cross_work_item_supersedes_is_rejected() {
    let (storage, path) = open_db("cross-scope").await;

    storage
        .store_engineering_memory(finding("fnd-a", "WI-A"))
        .await
        .unwrap();

    let mut replacement = finding("fnd-b", "WI-B");
    replacement.content = "Replacement finding".into();
    replacement.supersedes = Some("fnd-a".into());

    let error = storage
        .store_engineering_memory(replacement)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("INVALID_SCOPE"));

    cleanup(storage, path).await;
}

#[tokio::test]
async fn supersedes_cycle_is_rejected() {
    let (storage, path) = open_db("cycle").await;
    let mut self_reference = finding("fnd-cycle", "WI-001");
    self_reference.supersedes = Some("fnd-cycle".into());
    assert!(storage
        .store_engineering_memory(self_reference)
        .await
        .is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn resolved_finding_requires_resolution_evidence() {
    let (storage, path) = open_db("resolved").await;
    let mut memory = finding("fnd-resolved", "WI-001");
    memory.status = "resolved".into();
    assert!(storage.store_engineering_memory(memory).await.is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn implementer_cannot_modify_frozen_invariant() {
    let (storage, path) = open_db("frozen-invariant").await;
    let mut memory = invariant();
    memory.author_role = AuthorRole::Implementer;
    assert!(storage.store_engineering_memory(memory).await.is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn owner_approval_is_required_for_active_ruling() {
    let (storage, path) = open_db("ruling-approval").await;
    let mut memory = ruling();
    memory.author_role = AuthorRole::Implementer;
    assert!(storage.store_engineering_memory(memory).await.is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn same_work_item_content_hash_is_deduplicated() {
    let (storage, path) = open_db("dedup").await;

    let first = finding("fnd-first", "WI-001");
    let mut second = first.clone();
    second.memory_id = "fnd-second".into();
    second.captured_at = "2026-11-30T07:00:00Z".into();

    let original = storage.store_engineering_memory(first).await.unwrap();
    let distinct = storage.store_engineering_memory(second).await.unwrap();

    assert!(!original.duplicate);
    assert!(!distinct.duplicate);
    assert_ne!(distinct.memory.memory_id, original.memory.memory_id);
    assert_eq!(distinct.content_hash, original.content_hash);
    assert!(original.receipt.is_none());
    assert!(distinct.receipt.is_none());

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM engineering_memories WHERE work_item_id = 'WI-001'",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(count, 2);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn different_work_items_do_not_share_deduplication() {
    let (storage, path) = open_db("scope-dedup").await;

    let first = finding("fnd-one", "WI-001");
    let mut second = first.clone();
    second.memory_id = "fnd-two".into();
    second.work_item_id = "WI-002".into();

    let first_stored = storage.store_engineering_memory(first).await.unwrap();
    let second_stored = storage.store_engineering_memory(second).await.unwrap();

    assert!(!first_stored.duplicate);
    assert!(!second_stored.duplicate);
    assert_ne!(
        first_stored.memory.memory_id,
        second_stored.memory.memory_id
    );
    assert!(first_stored.receipt.is_none());
    assert!(second_stored.receipt.is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn same_memory_id_different_hash_returns_conflict() {
    let (storage, path) = open_db("id-conflict").await;

    storage
        .store_engineering_memory(finding("fnd-same", "WI-001"))
        .await
        .unwrap();

    let mut changed = finding("fnd-same", "WI-001");
    changed.content = "Different content".into();

    let error = storage.store_engineering_memory(changed).await.unwrap_err();

    assert!(error.to_string().contains("IDEMPOTENCY_CONFLICT"));

    cleanup(storage, path).await;
}

#[tokio::test]
async fn duplicate_write_returns_original_receipt() {
    let (storage, path) = open_db("receipt-dedup").await;

    let first = storage
        .store_engineering_memory(finding("fnd-original", "WI-001"))
        .await
        .unwrap();

    let mut second_memory = finding("fnd-another-id", "WI-001");
    second_memory.captured_at = "2026-11-30T07:00:00Z".into();

    let second = storage
        .store_engineering_memory(second_memory)
        .await
        .unwrap();

    assert!(!first.duplicate);
    assert!(!second.duplicate);
    assert_eq!(first.content_hash, second.content_hash);
    assert_ne!(first.memory.memory_id, second.memory.memory_id);
    assert!(first.receipt.is_none());
    assert!(second.receipt.is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn memory_and_receipt_commit_atomically() {
    let (storage, path) = open_db("atomic").await;
    let request_id = typed_request_id();

    let (memory, receipt, replayed) = storage
        .store_typed_record(
            &request_id,
            &typed_digest('a'),
            &typed_digest('b'),
            typed_memory("fnd-atomic"),
        )
        .await
        .unwrap();

    assert!(!replayed);
    assert_eq!(receipt.request_id, request_id);
    assert_eq!(receipt.memory_id, memory.memory_id);

    let memory_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories WHERE memory_id = ?")
            .bind(&memory.memory_id)
            .fetch_one(storage.pool())
            .await
            .unwrap();

    let receipt_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts WHERE request_id = ?")
            .bind(&request_id)
            .fetch_one(storage.pool())
            .await
            .unwrap();

    assert_eq!(memory_count, 1);
    assert_eq!(receipt_count, 1);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn committed_receipt_survives_process_restart() {
    let (storage, path) = open_db("restart").await;
    let request_id = typed_request_id();

    let (_memory, original_receipt, replayed) = storage
        .store_typed_record(
            &request_id,
            &typed_digest('a'),
            &typed_digest('b'),
            typed_memory("fnd-restart"),
        )
        .await
        .unwrap();

    assert!(!replayed);

    storage.pool().close().await;

    let reopened = SqliteStorage::open(&path).await.unwrap();
    let recovered = reopened
        .get_store_receipt(&request_id, &typed_digest('a'), &typed_digest('b'))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(recovered, original_receipt);

    cleanup(reopened, path).await;
}

#[tokio::test]
async fn failed_transaction_does_not_return_success_receipt() {
    let (storage, path) = open_db("failed-receipt").await;

    sqlx::query(
        "CREATE TRIGGER fail_store_receipt_insert
         BEFORE INSERT ON store_receipts
         BEGIN SELECT RAISE(ABORT, 'injected store receipt failure'); END",
    )
    .execute(storage.pool())
    .await
    .unwrap();

    let request_id = typed_request_id();
    let result = storage
        .store_typed_record(
            &request_id,
            &typed_digest('a'),
            &typed_digest('b'),
            typed_memory("fnd-no-receipt"),
        )
        .await;

    assert!(result.is_err());

    let memory_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM engineering_memories WHERE memory_id = 'fnd-no-receipt'",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();

    let receipt_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts WHERE request_id = ?")
            .bind(&request_id)
            .fetch_one(storage.pool())
            .await
            .unwrap();

    assert_eq!(memory_count, 0);
    assert_eq!(receipt_count, 0);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn null_work_item_is_not_a_global_deduplication_scope() {
    let (storage, path) = open_db("null-work-item").await;
    let result = sqlx::query(
        "INSERT INTO engineering_memories (
            memory_id, work_item_id, memory_type, schema_version, content,
            status, source_type, source_id, author_role, captured_at,
            content_hash, supersedes, type_data_json, metadata_json, created_at
        ) VALUES (
            'null-id', NULL, 'finding', 1, 'content', 'open',
            'conversation', 'source', 'reviewer', '2026-11-30T06:00:00Z',
            'sha256:null', NULL, '{}', '{}', '2026-11-30T06:00:00Z'
        )",
    )
    .execute(storage.pool())
    .await;
    assert!(result.is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn invalid_git_sha_is_rejected() {
    let (storage, path) = open_db("bad-sha").await;
    let mut memory = anchor();
    if let MemoryTypeData::Anchor { base_sha, .. } = &mut memory.data {
        *base_sha = "invalid".into();
    }
    assert!(storage.store_engineering_memory(memory).await.is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn anchor_requires_trusted_source() {
    let (storage, path) = open_db("anchor-source").await;
    let mut memory = anchor();
    memory.source_type = SourceType::Conversation;
    assert!(storage.store_engineering_memory(memory).await.is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn stale_anchor_is_not_current_fact() {
    let (storage, path) = open_db("stale-anchor").await;
    let mut memory = anchor();
    memory.status = "stale".into();

    let stored = storage.store_engineering_memory(memory).await.unwrap();

    assert_eq!(stored.memory.status, "stale");
    assert!(stored.receipt.is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn list_engineering_memories_is_scoped_and_filtered() {
    let (storage, path) = open_db("list-filter").await;

    storage
        .store_engineering_memory(finding("fnd-list", "WI-001"))
        .await
        .unwrap();

    storage
        .store_engineering_memory(finding("fnd-other", "WI-002"))
        .await
        .unwrap();

    let rows = storage
        .list_engineering_memories(
            "WI-001",
            EngineeringMemoryFilter {
                memory_type: Some(MemoryType::Finding),
                status: Some("open".into()),
                limit: 10,
                offset: 0,
            },
        )
        .await
        .unwrap();

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].memory.memory_id, "fnd-list");
    assert!(rows[0].receipt.is_none());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn old_database_without_work_item_column_opens_and_migrates() {
    let path = database_path("legacy-no-work-item");
    let options = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))
        .unwrap()
        .create_if_missing(true);
    let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();

    sqlx::query(
        "CREATE TABLE memories (
            id TEXT PRIMARY KEY NOT NULL,
            session_id TEXT NOT NULL,
            content TEXT NOT NULL,
            embedding_json TEXT,
            metadata_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            access_count INTEGER NOT NULL CHECK (access_count >= 0),
            last_accessed TEXT NOT NULL
        )",
    )
    .execute(&pool)
    .await
    .unwrap();

    pool.close().await;

    let storage = SqliteStorage::open(&path).await.unwrap();
    let columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(storage.pool())
        .await
        .unwrap();
    assert!(columns
        .iter()
        .any(|row| row.get::<String, _>("name") == "work_item_id"));

    let table: Option<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'engineering_memories'",
    )
    .fetch_optional(storage.pool())
    .await
    .unwrap();
    assert_eq!(table.as_deref(), Some("engineering_memories"));

    cleanup(storage, path).await;
}

fn typed_request_id() -> String {
    Uuid::new_v4().to_string()
}

fn typed_digest(byte: char) -> String {
    std::iter::repeat_n(byte, 64).collect()
}

fn typed_memory(id: &str) -> EngineeringMemory {
    finding(id, "WI-001")
}

fn assert_ma_generated_uuid(memory_id: &str, caller_id: &str) {
    let parsed = Uuid::parse_str(memory_id).expect("MA memory_id must be a UUID");
    assert_eq!(parsed.get_version_num(), 4);
    assert_ne!(memory_id, caller_id);
}

#[tokio::test]
async fn typed_store_same_request_replay_returns_original_memory_id_without_new_rows() {
    let (storage, path) = open_db("typed-replay").await;
    let request_id = typed_request_id();
    let request_digest = typed_digest('a');
    let scope_key = typed_digest('b');
    let caller_id = "caller-selected-replay-id";
    let memory = typed_memory(caller_id);

    let (first_memory, first_receipt, first_replayed) = storage
        .store_typed_record(&request_id, &request_digest, &scope_key, memory.clone())
        .await
        .unwrap();

    assert!(!first_replayed);
    assert_ma_generated_uuid(&first_memory.memory_id, caller_id);
    assert_eq!(first_receipt.memory_id, first_memory.memory_id);

    let before_memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let before_receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .unwrap();

    let (replayed_memory, replayed_receipt, was_replayed) = storage
        .store_typed_record(&request_id, &request_digest, &scope_key, memory)
        .await
        .unwrap();

    assert!(was_replayed);
    assert_eq!(replayed_memory.memory_id, first_memory.memory_id);
    assert_eq!(replayed_receipt.memory_id, first_receipt.memory_id);

    let after_memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let after_receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert_eq!(after_memories, before_memories);
    assert_eq!(after_receipts, before_receipts);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_store_same_request_different_digest_returns_idempotency_conflict() {
    let (storage, path) = open_db("typed-digest-conflict").await;
    let request_id = typed_request_id();
    let scope_key = typed_digest('b');

    storage
        .store_typed_record(
            &request_id,
            &typed_digest('a'),
            &scope_key,
            typed_memory("caller-id-one"),
        )
        .await
        .unwrap();

    let error = storage
        .store_typed_record(
            &request_id,
            &typed_digest('c'),
            &scope_key,
            typed_memory("caller-id-two"),
        )
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        ai_memory_adapter::storage::EngineeringMemoryError::IdempotencyConflict(_)
    ));

    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_store_same_request_different_scope_returns_idempotency_conflict() {
    let (storage, path) = open_db("typed-scope-conflict").await;
    let request_id = typed_request_id();
    let request_digest = typed_digest('a');

    storage
        .store_typed_record(
            &request_id,
            &request_digest,
            &typed_digest('b'),
            typed_memory("caller-id-one"),
        )
        .await
        .unwrap();

    let error = storage
        .store_typed_record(
            &request_id,
            &request_digest,
            &typed_digest('c'),
            typed_memory("caller-id-two"),
        )
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        ai_memory_adapter::storage::EngineeringMemoryError::IdempotencyConflict(_)
    ));

    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_store_different_request_ids_allow_same_content() {
    let (storage, path) = open_db("typed-distinct-requests").await;
    let first_request_id = typed_request_id();
    let second_request_id = typed_request_id();
    let request_digest = typed_digest('a');
    let scope_key = typed_digest('b');

    let caller_id_one = "caller-id-one";
    let caller_id_two = "caller-id-two";

    let (first, _, first_replayed) = storage
        .store_typed_record(
            &first_request_id,
            &request_digest,
            &scope_key,
            typed_memory(caller_id_one),
        )
        .await
        .unwrap();

    let (second, _, second_replayed) = storage
        .store_typed_record(
            &second_request_id,
            &request_digest,
            &scope_key,
            typed_memory(caller_id_two),
        )
        .await
        .unwrap();

    assert!(!first_replayed);
    assert!(!second_replayed);
    assert_ma_generated_uuid(&first.memory_id, caller_id_one);
    assert_ma_generated_uuid(&second.memory_id, caller_id_two);
    assert_ne!(first.memory_id, second.memory_id);

    let memory_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let receipt_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert_eq!(memory_count, 2);
    assert_eq!(receipt_count, 2);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn get_store_receipt_requires_complete_identity_and_is_read_only() {
    let (storage, path) = open_db("typed-receipt-read").await;
    let request_id = typed_request_id();
    let request_digest = typed_digest('a');
    let scope_key = typed_digest('b');

    storage
        .store_typed_record(
            &request_id,
            &request_digest,
            &scope_key,
            typed_memory("caller-receipt-id"),
        )
        .await
        .unwrap();

    let before_memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let before_receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert!(storage
        .get_store_receipt(&request_id, &request_digest, &scope_key)
        .await
        .unwrap()
        .is_some());

    assert!(matches!(
        storage
            .get_store_receipt(&request_id, &typed_digest('c'), &scope_key)
            .await,
        Err(ai_memory_adapter::storage::EngineeringMemoryError::ReceiptIdentityMismatch(_))
    ));

    assert!(matches!(
        storage
            .get_store_receipt(&request_id, &request_digest, &typed_digest('d'))
            .await,
        Err(ai_memory_adapter::storage::EngineeringMemoryError::ReceiptIdentityMismatch(_))
    ));

    assert!(storage
        .get_store_receipt("different-request-id", &request_digest, &scope_key)
        .await
        .unwrap()
        .is_none());

    let after_memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let after_receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert_eq!(after_memories, before_memories);
    assert_eq!(after_receipts, before_receipts);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_store_rejects_caller_supplied_memory_id() {
    let (storage, path) = open_db("typed-caller-memory-id").await;
    let caller_id = "caller-selected-memory-id";

    let (stored, _, replayed) = storage
        .store_typed_record(
            &typed_request_id(),
            &typed_digest('a'),
            &typed_digest('b'),
            typed_memory(caller_id),
        )
        .await
        .unwrap();

    assert!(!replayed);
    assert_ma_generated_uuid(&stored.memory_id, caller_id);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_store_distinct_request_ids_generate_distinct_memory_ids() {
    let (storage, path) = open_db("typed-distinct-generated-ids").await;

    let (first, _, _) = storage
        .store_typed_record(
            &typed_request_id(),
            &typed_digest('a'),
            &typed_digest('b'),
            typed_memory("caller-id-a"),
        )
        .await
        .unwrap();

    let (second, _, _) = storage
        .store_typed_record(
            &typed_request_id(),
            &typed_digest('a'),
            &typed_digest('b'),
            typed_memory("caller-id-b"),
        )
        .await
        .unwrap();

    assert_ne!(first.memory_id, second.memory_id);
    assert_eq!(
        Uuid::parse_str(&first.memory_id).unwrap().get_version_num(),
        4
    );
    assert_eq!(
        Uuid::parse_str(&second.memory_id)
            .unwrap()
            .get_version_num(),
        4
    );

    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_store_replay_does_not_mutate_existing_memory() {
    let (storage, path) = open_db("typed-replay-immutable").await;
    let request_id = typed_request_id();
    let request_digest = typed_digest('a');
    let scope_key = typed_digest('b');

    let (first, _, _) = storage
        .store_typed_record(
            &request_id,
            &request_digest,
            &scope_key,
            typed_memory("caller-first-id"),
        )
        .await
        .unwrap();

    let before: (String, String, String) = sqlx::query_as(
        "SELECT memory_id, content, status
         FROM engineering_memories WHERE memory_id = ?",
    )
    .bind(&first.memory_id)
    .fetch_one(storage.pool())
    .await
    .unwrap();

    let mut replay_input = typed_memory("caller-second-id");
    replay_input.content = "This replay payload must not overwrite the original".into();

    let (replayed, _, was_replayed) = storage
        .store_typed_record(&request_id, &request_digest, &scope_key, replay_input)
        .await
        .unwrap();

    let after: (String, String, String) = sqlx::query_as(
        "SELECT memory_id, content, status
         FROM engineering_memories WHERE memory_id = ?",
    )
    .bind(&first.memory_id)
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert!(was_replayed);
    assert_eq!(replayed.memory_id, first.memory_id);
    assert_eq!(before, after);

    cleanup(storage, path).await;
}
