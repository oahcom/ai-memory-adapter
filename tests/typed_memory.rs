use ai_memory_adapter::storage::{
    AuthorRole, EngineeringMemory, EngineeringMemoryFilter, EngineeringMemoryRequest, MemoryType,
    MemoryTypeData, PullRequest, SourceType, SqliteStorage,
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

fn request(id: &str, scope: &str) -> EngineeringMemoryRequest {
    EngineeringMemoryRequest {
        request_id: id.into(),
        scope_key: scope.into(),
    }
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
        .store_engineering_memory(
            finding("fnd-001", "WI-001"),
            &request("req-finding", "WI-001"),
        )
        .await
        .unwrap();
    assert!(!stored.duplicate);
    assert_eq!(stored.memory.memory_type(), MemoryType::Finding);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_blocker() {
    let (storage, path) = open_db("blocker").await;
    let stored = storage
        .store_engineering_memory(blocker(), &request("req-blocker", "WI-001"))
        .await
        .unwrap();
    assert_eq!(stored.memory.memory_type(), MemoryType::Blocker);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_invariant() {
    let (storage, path) = open_db("invariant").await;
    let stored = storage
        .store_engineering_memory(invariant(), &request("req-invariant", "WI-001"))
        .await
        .unwrap();
    assert_eq!(stored.memory.memory_type(), MemoryType::Invariant);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_ruling() {
    let (storage, path) = open_db("ruling").await;
    let stored = storage
        .store_engineering_memory(ruling(), &request("req-ruling", "WI-001"))
        .await
        .unwrap();
    assert_eq!(stored.memory.memory_type(), MemoryType::Ruling);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_attempt() {
    let (storage, path) = open_db("attempt").await;
    let stored = storage
        .store_engineering_memory(attempt(), &request("req-attempt", "WI-001"))
        .await
        .unwrap();
    assert_eq!(stored.memory.memory_type(), MemoryType::Attempt);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_anti_pattern() {
    let (storage, path) = open_db("anti-pattern").await;
    let stored = storage
        .store_engineering_memory(anti_pattern(), &request("req-anti-pattern", "WI-001"))
        .await
        .unwrap();
    assert_eq!(stored.memory.memory_type(), MemoryType::AntiPattern);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_engineering_memory_accepts_valid_anchor() {
    let (storage, path) = open_db("anchor").await;
    let stored = storage
        .store_engineering_memory(anchor(), &request("req-anchor", "WI-001"))
        .await
        .unwrap();
    assert_eq!(stored.memory.memory_type(), MemoryType::Anchor);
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
    assert!(storage
        .store_engineering_memory(memory, &request("req-invalid-status", "WI-001"))
        .await
        .is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn cross_work_item_supersedes_is_rejected() {
    let (storage, path) = open_db("cross-scope").await;
    storage
        .store_engineering_memory(finding("fnd-a", "WI-A"), &request("req-cross-a", "WI-A"))
        .await
        .unwrap();

    let mut replacement = finding("fnd-b", "WI-B");
    replacement.content = "Replacement finding".into();
    replacement.supersedes = Some("fnd-a".into());

    let error = storage
        .store_engineering_memory(replacement, &request("req-cross-b", "WI-B"))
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
        .store_engineering_memory(self_reference, &request("req-cycle", "WI-001"))
        .await
        .is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn resolved_finding_requires_resolution_evidence() {
    let (storage, path) = open_db("resolved").await;
    let mut memory = finding("fnd-resolved", "WI-001");
    memory.status = "resolved".into();
    assert!(storage
        .store_engineering_memory(memory, &request("req-resolved", "WI-001"))
        .await
        .is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn implementer_cannot_modify_frozen_invariant() {
    let (storage, path) = open_db("frozen-invariant").await;
    let mut memory = invariant();
    memory.author_role = AuthorRole::Implementer;
    assert!(storage
        .store_engineering_memory(memory, &request("req-frozen-invariant", "WI-001"))
        .await
        .is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn owner_approval_is_required_for_active_ruling() {
    let (storage, path) = open_db("ruling-approval").await;
    let mut memory = ruling();
    memory.author_role = AuthorRole::Implementer;
    assert!(storage
        .store_engineering_memory(memory, &request("req-ruling-approval", "WI-001"))
        .await
        .is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn store_receipt_replay_is_request_idempotent() {
    let (storage, path) = open_db("request-idempotency").await;
    let first_memory = finding("fnd-first", "WI-001");
    let first_request = request("req-first", "WI-001");

    let original = storage
        .store_engineering_memory(first_memory.clone(), &first_request)
        .await
        .unwrap();

    let replay = storage
        .store_engineering_memory(first_memory, &first_request)
        .await
        .unwrap();

    assert!(replay.duplicate);
    assert_eq!(replay.memory.memory_id, original.memory.memory_id);
    assert_eq!(replay.receipt, original.receipt);

    let mut same_content = finding("fnd-second", "WI-001");
    same_content.captured_at = original.memory.captured_at.clone();

    let distinct_request = storage
        .store_engineering_memory(same_content, &request("req-second", "WI-001"))
        .await
        .unwrap();

    assert!(!distinct_request.duplicate);
    assert_ne!(distinct_request.memory.memory_id, original.memory.memory_id);
    assert_eq!(distinct_request.content_hash, original.content_hash);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_deduplication_is_work_item_scoped() {
    let (storage, path) = open_db("work-item-scope").await;

    let first_memory = finding("fnd-wi-one", "WI-001");
    let first = storage
        .store_engineering_memory(first_memory.clone(), &request("req-wi-one", "WI-001"))
        .await
        .unwrap();

    let mut other_work_item = first_memory.clone();
    other_work_item.memory_id = "fnd-wi-two".into();
    other_work_item.work_item_id = "WI-002".into();

    let second = storage
        .store_engineering_memory(other_work_item, &request("req-wi-two", "WI-002"))
        .await
        .unwrap();

    assert!(!first.duplicate);
    assert!(!second.duplicate);
    assert_ne!(first.memory.memory_id, second.memory.memory_id);

    // Work-item scope is part of the stored content, so these hashes need
    // not match. Content hashes are not uniqueness keys.
    assert_ne!(first.content_hash, second.content_hash);

    let replay = storage
        .store_engineering_memory(first_memory, &request("req-wi-one", "WI-001"))
        .await
        .unwrap();
    assert!(replay.duplicate);
    assert_eq!(replay.memory.memory_id, first.memory.memory_id);

    let mut new_request_memory = finding("fnd-wi-one-new-request", "WI-001");
    new_request_memory.captured_at = first.memory.captured_at.clone();

    let third = storage
        .store_engineering_memory(new_request_memory, &request("req-wi-one-new", "WI-001"))
        .await
        .unwrap();

    // A different request ID must create an independent record even when
    // its content hash matches an existing record.
    assert!(!third.duplicate);
    assert_ne!(third.memory.memory_id, first.memory.memory_id);
    assert_eq!(third.content_hash, first.content_hash);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_records_have_unique_constraints() {
    let (storage, path) = open_db("typed-unique-constraints").await;

    let first = storage
        .store_engineering_memory(
            finding("fnd-unique-one", "WI-001"),
            &request("req-unique-one", "WI-001"),
        )
        .await
        .unwrap();

    let mut second_memory = finding("fnd-unique-two", "WI-001");
    second_memory.captured_at = first.memory.captured_at.clone();
    let second = storage
        .store_engineering_memory(second_memory, &request("req-unique-two", "WI-001"))
        .await
        .unwrap();

    let mut third_memory = finding("fnd-unique-three", "WI-001");
    third_memory.captured_at = first.memory.captured_at.clone();
    let third = storage
        .store_engineering_memory(third_memory, &request("req-unique-three", "WI-001"))
        .await
        .unwrap();

    assert_eq!(first.content_hash, second.content_hash);
    assert_eq!(first.content_hash, third.content_hash);

    let duplicate_memory_id = sqlx::query(
        "INSERT INTO engineering_memories (
            memory_id, work_item_id, memory_type, schema_version, content,
            status, source_type, source_id, author_role, captured_at,
            content_hash, supersedes, type_data_json, metadata_json, created_at
         )
         SELECT
            memory_id, work_item_id, memory_type, schema_version, content,
            status, source_type, source_id, author_role, captured_at,
            content_hash, supersedes, type_data_json, metadata_json, created_at
         FROM engineering_memories
         WHERE memory_id = ?",
    )
    .bind(&first.memory.memory_id)
    .execute(storage.pool())
    .await;
    assert!(duplicate_memory_id.is_err());

    let duplicate_scope_request = sqlx::query(
        "INSERT INTO engineering_memory_receipts (
            receipt_id, scope_key, request_id, request_digest,
            memory_id, work_item_id, content_hash, write_status, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind("receipt-duplicate-scope-request")
    .bind("WI-001")
    .bind("req-unique-one")
    .bind("digest-duplicate-scope-request")
    .bind(&third.memory.memory_id)
    .bind(&third.memory.work_item_id)
    .bind(&third.content_hash)
    .bind("created")
    .bind(timestamp())
    .execute(storage.pool())
    .await;
    assert!(duplicate_scope_request.is_err());

    let duplicate_memory_receipt = sqlx::query(
        "INSERT INTO engineering_memory_receipts (
            receipt_id, scope_key, request_id, request_digest,
            memory_id, work_item_id, content_hash, write_status, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind("receipt-duplicate-memory")
    .bind("WI-OTHER")
    .bind("req-duplicate-memory")
    .bind("digest-duplicate-memory")
    .bind(&first.memory.memory_id)
    .bind(&first.memory.work_item_id)
    .bind(&first.content_hash)
    .bind("created")
    .bind(timestamp())
    .execute(storage.pool())
    .await;
    assert!(duplicate_memory_receipt.is_err());

    cleanup(storage, path).await;
}

#[tokio::test]
async fn same_memory_id_different_hash_returns_conflict() {
    let (storage, path) = open_db("id-conflict").await;
    storage
        .store_engineering_memory(
            finding("fnd-same", "WI-001"),
            &request("req-same-original", "WI-001"),
        )
        .await
        .unwrap();

    let mut changed = finding("fnd-same", "WI-001");
    changed.content = "Different content".into();
    let error = storage
        .store_engineering_memory(changed, &request("req-same-changed", "WI-001"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("IDEMPOTENCY_CONFLICT"));
    cleanup(storage, path).await;
}

#[tokio::test]
async fn duplicate_write_returns_original_receipt() {
    let (storage, path) = open_db("receipt-dedup").await;
    let memory = finding("fnd-original", "WI-001");
    let identity = request("req-original", "WI-001");

    let first = storage
        .store_engineering_memory(memory.clone(), &identity)
        .await
        .unwrap();

    let second = storage
        .store_engineering_memory(memory, &identity)
        .await
        .unwrap();

    assert!(second.duplicate);
    assert_eq!(first.receipt, second.receipt);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn memory_and_receipt_commit_atomically() {
    let (storage, path) = open_db("atomic").await;

    sqlx::query(
        "CREATE TRIGGER fail_receipt_insert
         BEFORE INSERT ON engineering_memory_receipts
         BEGIN SELECT RAISE(ABORT, 'injected receipt failure'); END",
    )
    .execute(storage.pool())
    .await
    .unwrap();

    assert!(storage
        .store_engineering_memory(
            finding("fnd-atomic", "WI-001"),
            &request("req-atomic", "WI-001"),
        )
        .await
        .is_err());

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM engineering_memories WHERE memory_id = 'fnd-atomic'",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(count, 0);
    cleanup(storage, path).await;
}

#[tokio::test]
async fn committed_receipt_survives_process_restart() {
    let (storage, path) = open_db("restart").await;

    let store_request = request("req-restart", "WI-001");
    let stored = storage
        .store_engineering_memory(finding("fnd-restart", "WI-001"), &store_request)
        .await
        .unwrap();

    let original_receipt = stored.receipt.clone().unwrap();
    let scope_key = original_receipt.scope_key.clone();

    storage.pool().close().await;

    let reopened = SqliteStorage::open(&path).await.unwrap();
    let recovered = reopened
        .get_engineering_memory_receipt(&scope_key, "req-restart")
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
        "CREATE TRIGGER fail_receipt_insert
         BEFORE INSERT ON engineering_memory_receipts
         BEGIN SELECT RAISE(ABORT, 'injected receipt failure'); END",
    )
    .execute(storage.pool())
    .await
    .unwrap();

    let result = storage
        .store_engineering_memory(
            finding("fnd-no-receipt", "WI-001"),
            &request("req-no-receipt", "WI-001"),
        )
        .await;
    assert!(result.is_err());

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM engineering_memory_receipts WHERE memory_id = 'fnd-no-receipt'",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(count, 0);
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
    assert!(storage
        .store_engineering_memory(memory, &request("req-bad-sha", "WI-001"))
        .await
        .is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn anchor_requires_trusted_source() {
    let (storage, path) = open_db("anchor-source").await;
    let mut memory = anchor();
    memory.source_type = SourceType::Conversation;
    assert!(storage
        .store_engineering_memory(memory, &request("req-anchor-source", "WI-001"))
        .await
        .is_err());
    cleanup(storage, path).await;
}

#[tokio::test]
async fn stale_anchor_is_not_current_fact() {
    let (storage, path) = open_db("stale-anchor").await;
    let mut memory = anchor();
    memory.status = "stale".into();
    let stored = storage
        .store_engineering_memory(memory, &request("req-stale-anchor", "WI-001"))
        .await
        .unwrap();
    assert_eq!(stored.memory.status, "stale");
    cleanup(storage, path).await;
}

#[tokio::test]
async fn list_engineering_memories_is_scoped_and_filtered() {
    let (storage, path) = open_db("list-filter").await;
    storage
        .store_engineering_memory(
            finding("fnd-list", "WI-001"),
            &request("req-list", "WI-001"),
        )
        .await
        .unwrap();
    storage
        .store_engineering_memory(
            finding("fnd-other", "WI-002"),
            &request("req-other", "WI-002"),
        )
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
    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_memory_round_trip() {
    let (storage, path) = open_db("round-trip").await;
    let mut expected = finding("fnd-round-trip", "WI-001");
    expected.severity = Some("critical".into());
    expected.source_id = "review-round-trip".into();
    expected.metadata = json!({
        "reviewer": "independent",
        "evidence": ["anchor-a", "anchor-b"],
        "attempt": 3
    });
    expected.data = MemoryTypeData::Finding {
        finding_code: "ROUND_TRIP".into(),
        related_anchors: vec!["anchor-a".into(), "anchor-b".into()],
        resolution: None,
        resolved_by: None,
        resolved_at: None,
        rejection_evidence: None,
    };

    storage
        .store_engineering_memory(expected.clone(), &request("req-round-trip", "WI-001"))
        .await
        .unwrap();

    let retrieved = storage
        .get_engineering_memory("WI-001", "fnd-round-trip")
        .await
        .unwrap()
        .unwrap();

    assert_eq!(retrieved.memory.memory_id, expected.memory_id);
    assert_eq!(retrieved.memory.work_item_id, expected.work_item_id);
    assert_eq!(retrieved.memory.schema_version, expected.schema_version);
    assert_eq!(retrieved.memory.content, expected.content);
    assert_eq!(retrieved.memory.status, expected.status);
    assert_eq!(retrieved.memory.severity, expected.severity);
    assert_eq!(retrieved.memory.source_type, expected.source_type);
    assert_eq!(retrieved.memory.source_id, expected.source_id);
    assert_eq!(retrieved.memory.author_role, expected.author_role);
    assert_eq!(retrieved.memory.captured_at, expected.captured_at);
    assert_eq!(retrieved.memory.supersedes, expected.supersedes);
    assert_eq!(retrieved.memory.metadata, expected.metadata);
    assert_eq!(retrieved.memory.data, expected.data);

    let listed = storage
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

    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].memory.memory_id, expected.memory_id);
    assert_eq!(listed[0].memory.content, expected.content);
    assert_eq!(listed[0].memory.metadata, expected.metadata);
    assert_eq!(listed[0].memory.data, expected.data);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_memory_schema_rejects_invalid_kind() {
    let (storage, path) = open_db("invalid-kind").await;

    let result = sqlx::query(
        "INSERT INTO engineering_memories (
            memory_id, work_item_id, memory_type, schema_version, content,
            status, source_type, source_id, author_role, captured_at,
            content_hash, supersedes, type_data_json, metadata_json, created_at
        ) VALUES (
            'fnd-invalid-kind', 'WI-001', 'unknown_kind', 1, 'content',
            'open', 'external_reference', 'source', 'reviewer',
            '2026-11-30T06:00:00Z', 'sha256:invalid-kind', NULL,
            '{}', '{}', '2026-11-30T06:00:00Z'
        )",
    )
    .execute(storage.pool())
    .await;

    assert!(result.is_err());

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM engineering_memories WHERE memory_id = 'fnd-invalid-kind'",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(count, 0);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn typed_memory_requires_work_item() {
    let (storage, path) = open_db("empty-work-item").await;
    let mut memory = finding("fnd-empty-work-item", "WI-001");
    memory.work_item_id.clear();

    assert!(storage
        .store_engineering_memory(memory, &request("req-empty-work-item", "WI-001"))
        .await
        .is_err());

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM engineering_memories WHERE memory_id = 'fnd-empty-work-item'",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(count, 0);

    cleanup(storage, path).await;
}

#[tokio::test]
async fn legacy_memory_is_not_auto_verified() {
    let (storage, path) = open_db("legacy-not-verified").await;

    sqlx::query(
        "INSERT INTO memories (
            id, session_id, work_item_id, content, embedding_json,
            metadata_json, created_at, access_count, last_accessed
        ) VALUES (
            'legacy-memory-001', 'legacy-session', 'WI-001',
            'Legacy memory remains readable', NULL, '{}',
            '2026-11-30T06:00:00Z', 0, '2026-11-30T06:00:00Z'
        )",
    )
    .execute(storage.pool())
    .await
    .unwrap();

    let legacy = sqlx::query(
        "SELECT id, session_id, work_item_id, content
         FROM memories WHERE id = ?",
    )
    .bind("legacy-memory-001")
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert_eq!(legacy.get::<String, _>("id"), "legacy-memory-001");
    assert_eq!(
        legacy.get::<String, _>("content"),
        "Legacy memory remains readable"
    );

    let typed = storage
        .list_engineering_memories(
            "WI-001",
            EngineeringMemoryFilter {
                memory_type: None,
                status: None,
                limit: 10,
                offset: 0,
            },
        )
        .await
        .unwrap();

    assert!(typed.is_empty());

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
