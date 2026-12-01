use std::path::PathBuf;

use ai_memory_adapter::{
    adapter::typed::{
        CiState, CompileContextRequest, CompileRole, CompiledContextItem, ContextBudget,
        ExactAnchor, Finding, FindingCloseAction, FindingSeverity, FindingStatus,
        ProvenanceSourceType, RecordType, TypedMemoryRecord, TypedProvenance,
    },
    context::compiler::compile_context,
    storage::typed_sqlite::TypedSqliteStorage,
};
use chrono::Utc;
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;

const WORK_ITEM: &str = "wi_550e8400-e29b-41d4-a716-446655440000";
const SHA_A: &str = "0123456789abcdef0123456789abcdef01234567";
const SHA_B: &str = "abcdefabcdefabcdefabcdefabcdefabcdefabcd";

fn db_path() -> PathBuf {
    std::env::temp_dir().join(format!("ma-typed-{}.sqlite", Uuid::new_v4()))
}

async fn storage() -> (TypedSqliteStorage, PathBuf) {
    let path = db_path();
    let storage = TypedSqliteStorage::open(&path).await.unwrap();
    (storage, path)
}

fn anchor() -> ExactAnchor {
    ExactAnchor {
        anchor_id: Uuid::new_v4(),
        work_item_id: WORK_ITEM.to_owned(),
        repo: "oahcom/ai-memory-adapter".to_owned(),
        pr: 51,
        base_sha: SHA_A.to_owned(),
        head_sha: SHA_B.to_owned(),
        ci_state: CiState::Pending,
        created_at: Utc::now(),
    }
}

fn provenance() -> TypedProvenance {
    TypedProvenance {
        source_type: ProvenanceSourceType::UserInstruction,
        source_id: "session-001".to_owned(),
        captured_at: Utc::now(),
    }
}

fn record(anchor: &ExactAnchor, record_type: RecordType, content: &str) -> TypedMemoryRecord {
    TypedMemoryRecord {
        record_id: Uuid::new_v4(),
        work_item_id: WORK_ITEM.to_owned(),
        session_id: Some("session-001".to_owned()),
        record_type,
        anchor_id: anchor.anchor_id,
        source_ref: "repo://docs/spec.md#acceptance".to_owned(),
        content: content.to_owned(),
        structured_data: json!({"acceptance_id": "AC-001"}),
        provenance: provenance(),
        created_at: Utc::now(),
    }
}

fn finding(anchor: &ExactAnchor, status: FindingStatus) -> Finding {
    Finding {
        finding_id: Uuid::new_v4(),
        work_item_id: WORK_ITEM.to_owned(),
        anchor_id: anchor.anchor_id,
        finding_key: format!("F-{}", Uuid::new_v4()),
        severity: FindingSeverity::High,
        status,
        description: "A reproducible implementation finding.".to_owned(),
        source_refs: vec!["repo://src/lib.rs#L10-L20".to_owned()],
        opened_at: Utc::now(),
        closing_head_sha: None,
        close_evidence_refs: None,
        closed_at: None,
    }
}

fn request(anchor: &ExactAnchor, role: CompileRole) -> CompileContextRequest {
    CompileContextRequest {
        work_item_id: WORK_ITEM.to_owned(),
        session_id: Some("session-001".to_owned()),
        anchor_id: anchor.anchor_id,
        role,
        budget: ContextBudget {
            max_output_bytes: 8192,
            max_entries: 32,
        },
    }
}

async fn setup_anchor(storage: &TypedSqliteStorage) -> ExactAnchor {
    let anchor = anchor();
    storage.create_anchor(&anchor).await.unwrap();
    anchor
}

#[tokio::test]
async fn migration_creates_typed_tables() {
    let (storage, _) = storage().await;
    for table in ["exact_anchors", "typed_memory_records", "findings", "finding_events"] {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?",
        )
        .bind(table)
        .fetch_one(storage.pool())
        .await
        .unwrap();
        assert_eq!(count, 1, "{table}");
    }
}

#[tokio::test]
async fn migration_records_version_0002() {
    let (storage, _) = storage().await;
    let version: String =
        sqlx::query_scalar("SELECT version FROM schema_migrations WHERE version='0002'")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(version, "0002");
}

#[tokio::test]
async fn migration_is_idempotent() {
    let path = db_path();
    let first = TypedSqliteStorage::open(&path).await.unwrap();
    drop(first);
    let second = TypedSqliteStorage::open(&path).await.unwrap();
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM schema_migrations WHERE version='0002'")
            .fetch_one(second.pool())
            .await
            .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn anchor_round_trips() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let loaded = storage
        .get_anchor(WORK_ITEM, anchor.anchor_id)
        .await
        .unwrap();
    assert_eq!(loaded, anchor);
}

#[tokio::test]
async fn anchor_is_immutable() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let result = sqlx::query("UPDATE exact_anchors SET head_sha=? WHERE anchor_id=?")
        .bind(SHA_A)
        .bind(anchor.anchor_id.to_string())
        .execute(storage.pool())
        .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn anchor_cannot_be_deleted() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let result = sqlx::query("DELETE FROM exact_anchors WHERE anchor_id=?")
        .bind(anchor.anchor_id.to_string())
        .execute(storage.pool())
        .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn record_can_be_created_for_existing_anchor() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let record = record(&anchor, RecordType::FrozenSpec, "Frozen acceptance rule.");
    storage.create_record(&record).await.unwrap();
}

#[tokio::test]
async fn record_requires_existing_anchor() {
    let (storage, _) = storage().await;
    let mut anchor = anchor();
    let record = record(&anchor, RecordType::FrozenSpec, "Frozen acceptance rule.");
    anchor.anchor_id = Uuid::new_v4();
    assert!(storage.create_record(&record).await.is_err());
}

#[tokio::test]
async fn record_anchor_work_item_scope_is_enforced() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let mut record = record(&anchor, RecordType::FrozenSpec, "Frozen acceptance rule.");
    record.work_item_id = "wi_650e8400-e29b-41d4-a716-446655440000".to_owned();
    assert!(storage.create_record(&record).await.is_err());
}

#[tokio::test]
async fn record_validation_rejects_empty_content() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let record = record(&anchor, RecordType::FrozenSpec, "  ");
    assert!(storage.create_record(&record).await.is_err());
}

#[tokio::test]
async fn record_validation_rejects_oversized_content() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let record = record(&anchor, RecordType::FrozenSpec, &"x".repeat(8193));
    assert!(storage.create_record(&record).await.is_err());
}

#[tokio::test]
async fn record_validation_rejects_duplicated_anchor_authority() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let mut record = record(&anchor, RecordType::FrozenSpec, "Frozen acceptance rule.");
    record.structured_data = json!({"head_sha": SHA_A});
    assert!(storage.create_record(&record).await.is_err());
}

#[tokio::test]
async fn finding_can_be_created_with_created_event() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM finding_events WHERE finding_id=? AND event_type='created'",
    )
    .bind(finding.finding_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn finding_cannot_be_created_as_closed() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let mut finding = finding(&anchor, FindingStatus::Closed);
    finding.closing_head_sha = Some(SHA_A.to_owned());
    finding.close_evidence_refs = Some(vec!["repo://ci/run/1".to_owned()]);
    finding.closed_at = Some(Utc::now());
    assert!(storage.create_finding(&finding).await.is_err());
}

#[tokio::test]
async fn finding_can_be_updated() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let mut finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    finding.description = "Updated reproducible finding.".to_owned();
    storage.update_finding(&finding).await.unwrap();

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM finding_events WHERE finding_id=? AND event_type='updated'",
    )
    .bind(finding.finding_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn finding_transition_is_audited() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let mut finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    finding.status = FindingStatus::InProgress;
    storage.update_finding(&finding).await.unwrap();

    let event = sqlx::query(
        "SELECT previous_status, new_status FROM finding_events
         WHERE finding_id=? AND event_type='transitioned'",
    )
    .bind(finding.finding_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(event.get::<String, _>("previous_status"), "open");
    assert_eq!(event.get::<String, _>("new_status"), "in_progress");
}

#[tokio::test]
async fn finding_close_requires_evidence() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    let action = FindingCloseAction {
        finding_id: finding.finding_id,
        closing_head_sha: SHA_A.to_owned(),
        close_evidence_refs: vec![],
        closed_at: Utc::now(),
    };
    assert!(storage.close_finding(&action).await.is_err());
}

#[tokio::test]
async fn finding_can_be_closed_with_evidence() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    let action = FindingCloseAction {
        finding_id: finding.finding_id,
        closing_head_sha: SHA_A.to_owned(),
        close_evidence_refs: vec!["repo://ci/run/42".to_owned()],
        closed_at: Utc::now(),
    };
    storage.close_finding(&action).await.unwrap();

    let status: String = sqlx::query_scalar(
        "SELECT status FROM findings WHERE finding_id=?",
    )
    .bind(finding.finding_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(status, "closed");
}

#[tokio::test]
async fn closed_finding_cannot_be_updated() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    storage
        .close_finding(&FindingCloseAction {
            finding_id: finding.finding_id,
            closing_head_sha: SHA_A.to_owned(),
            close_evidence_refs: vec!["repo://ci/run/42".to_owned()],
            closed_at: Utc::now(),
        })
        .await
        .unwrap();

    let result = sqlx::query(
        "UPDATE findings SET description='mutated' WHERE finding_id=?",
    )
    .bind(finding.finding_id.to_string())
    .execute(storage.pool())
    .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn finding_events_are_append_only() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    let result = sqlx::query(
        "UPDATE finding_events SET event_payload='{}' WHERE finding_id=?",
    )
    .bind(finding.finding_id.to_string())
    .execute(storage.pool())
    .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn finding_is_not_written_to_typed_record_table() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM typed_memory_records WHERE record_id=?",
    )
    .bind(finding.finding_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn reviewer_record_allowlist_excludes_implementation_note() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let note = record(&anchor, RecordType::ImplementationNote, "Private implementation note.");
    storage.create_record(&note).await.unwrap();

    let records = storage
        .list_records_for_anchor(WORK_ITEM, anchor.anchor_id, CompileRole::Reviewer)
        .await
        .unwrap();
    assert!(records.is_empty());
}

#[tokio::test]
async fn reviewer_compilation_contains_zero_findings() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    let result = compile_context(&storage, &request(&anchor, CompileRole::Reviewer))
        .await
        .unwrap();
    assert!(result.entries.iter().all(|entry| {
        !matches!(entry, CompiledContextItem::Finding(_))
    }));
}

#[tokio::test]
async fn implementer_compilation_contains_open_finding() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    let result = compile_context(&storage, &request(&anchor, CompileRole::Implementer))
        .await
        .unwrap();
    assert!(result.entries.iter().any(|entry| {
        matches!(entry, CompiledContextItem::Finding(item) if item.finding_id == finding.finding_id)
    }));
}

#[tokio::test]
async fn implementer_compilation_contains_in_progress_finding() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let mut finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();
    finding.status = FindingStatus::InProgress;
    storage.update_finding(&finding).await.unwrap();

    let result = compile_context(&storage, &request(&anchor, CompileRole::Implementer))
        .await
        .unwrap();
    assert!(result.entries.iter().any(|entry| {
        matches!(entry, CompiledContextItem::Finding(item)
            if item.finding_id == finding.finding_id
                && item.status == FindingStatus::InProgress)
    }));
}

#[tokio::test]
async fn implementer_priority_places_open_finding_before_in_progress_finding() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let open = finding(&anchor, FindingStatus::Open);
    let mut in_progress = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&open).await.unwrap();
    storage.create_finding(&in_progress).await.unwrap();
    in_progress.status = FindingStatus::InProgress;
    storage.update_finding(&in_progress).await.unwrap();

    let result = compile_context(&storage, &request(&anchor, CompileRole::Implementer))
        .await
        .unwrap();
    let open_index = result.entries.iter().position(|entry| {
        matches!(entry, CompiledContextItem::Finding(item) if item.finding_id == open.finding_id)
    }).unwrap();
    let progress_index = result.entries.iter().position(|entry| {
        matches!(entry, CompiledContextItem::Finding(item)
            if item.finding_id == in_progress.finding_id)
    }).unwrap();
    assert!(open_index < progress_index);
}

#[tokio::test]
async fn compile_output_bytes_equal_serialized_result_length() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let record = record(&anchor, RecordType::FrozenSpec, "Frozen acceptance rule.");
    storage.create_record(&record).await.unwrap();

    let result = compile_context(&storage, &request(&anchor, CompileRole::Reviewer))
        .await
        .unwrap();
    assert_eq!(
        result.budget.output_bytes,
        serde_json::to_vec(&result).unwrap().len()
    );
}

#[tokio::test]
async fn compile_entry_limit_is_enforced() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    for _ in 0..3 {
        let record = record(&anchor, RecordType::FrozenSpec, "Frozen acceptance rule.");
        storage.create_record(&record).await.unwrap();
    }

    let mut request = request(&anchor, CompileRole::Reviewer);
    request.budget.max_entries = 1;
    let result = compile_context(&storage, &request).await.unwrap();
    assert_eq!(result.entries.len(), 1);
    assert_eq!(result.budget.entries_omitted, 2);
}

#[tokio::test]
async fn compile_byte_budget_omits_whole_entries() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let record = record(&anchor, RecordType::FrozenSpec, &"large".repeat(1000));
    storage.create_record(&record).await.unwrap();

    let mut request = request(&anchor, CompileRole::Reviewer);
    request.budget.max_output_bytes = 512;
    let result = compile_context(&storage, &request).await.unwrap();
    assert!(result.entries.is_empty());
    assert_eq!(result.budget.entries_omitted, 1);
    assert!(result.truncated);
}

#[tokio::test]
async fn compile_rejects_unknown_work_item_anchor_pair() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let mut request = request(&anchor, CompileRole::Reviewer);
    request.work_item_id = "wi_650e8400-e29b-41d4-a716-446655440000".to_owned();
    assert!(compile_context(&storage, &request).await.is_err());
}

#[tokio::test]
async fn compile_rejects_invalid_budget() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let mut request = request(&anchor, CompileRole::Reviewer);
    request.budget.max_output_bytes = 0;
    assert!(compile_context(&storage, &request).await.is_err());
}

#[tokio::test]
async fn reviewer_context_includes_frozen_spec_from_another_session() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let record = record(&anchor, RecordType::FrozenSpec, "Frozen acceptance rule.");
    storage.create_record(&record).await.unwrap();

    let mut request = request(&anchor, CompileRole::Reviewer);
    request.session_id = Some("session-999".to_owned());
    let result = compile_context(&storage, &request).await.unwrap();

    assert_eq!(result.entries.len(), 1);
    assert!(matches!(
        result.entries[0],
        CompiledContextItem::Record(ref entry) if entry.record_id == record.record_id
    ));
}

#[tokio::test]
async fn reviewer_result_validation_rejects_finding_variant() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    let mut result = compile_context(&storage, &request(&anchor, CompileRole::Implementer))
        .await
        .unwrap();
    result.role = CompileRole::Reviewer;
    assert!(result.validate(&request(&anchor, CompileRole::Reviewer).budget).is_err());
}

#[tokio::test]
async fn reviewer_compilation_filters_implementation_note_without_error() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;

    let private_note = record(
        &anchor,
        RecordType::ImplementationNote,
        "Private implementer-only note.",
    );
    let public_record = record(
        &anchor,
        RecordType::FrozenSpec,
        "Reviewer-visible frozen specification.",
    );

    storage.create_record(&private_note).await.unwrap();
    storage.create_record(&public_record).await.unwrap();

    let result = compile_context(
        &storage,
        &request(&anchor, CompileRole::Reviewer),
    )
    .await
    .expect("private record must be filtered, not treated as an error");

    assert!(result.entries.iter().all(|entry| {
        !matches!(
            entry,
            CompiledContextItem::Record(item)
                if item.record_id == private_note.record_id
        )
    }));

    assert!(result.entries.iter().any(|entry| {
        matches!(
            entry,
            CompiledContextItem::Record(item)
                if item.record_id == public_record.record_id
        )
    }));
}

#[tokio::test]
async fn reviewer_compilation_cannot_cross_work_item_scope() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;

    let public_record = record(
        &anchor,
        RecordType::FrozenSpec,
        "Record belonging to the original WorkItem.",
    );
    storage.create_record(&public_record).await.unwrap();

    let mut cross_scope_request = request(&anchor, CompileRole::Reviewer);
    cross_scope_request.work_item_id =
        "wi_650e8400-e29b-41d4-a716-446655440000".to_owned();

    let result = compile_context(&storage, &cross_scope_request).await;

    assert!(
        result.is_err(),
        "a request using another WorkItem must not retrieve the original WorkItem's records",
    );
}

#[tokio::test]
async fn reviewer_compilation_cannot_cross_anchor_scope() {
    let (storage, _) = storage().await;
    let original_anchor = setup_anchor(&storage).await;

    let original_record = record(
        &original_anchor,
        RecordType::FrozenSpec,
        "Record belonging to the original anchor.",
    );
    storage.create_record(&original_record).await.unwrap();

    let other_anchor = anchor();
    storage.create_anchor(&other_anchor).await.unwrap();

    let result = compile_context(
        &storage,
        &request(&other_anchor, CompileRole::Reviewer),
    )
    .await
    .unwrap();

    assert!(
        result.entries.iter().all(|entry| {
            !matches!(
                entry,
                CompiledContextItem::Record(item)
                    if item.record_id == original_record.record_id
            )
        }),
        "records belonging to another anchor must not appear",
    );
}

#[test]
fn compiled_context_item_rejects_forbidden_reviewer_record_type() {
    let anchor_id = Uuid::new_v4();

    let item = CompiledContextItem::Record(
        ai_memory_adapter::adapter::typed::CompiledContextEntry {
            record_id: Uuid::new_v4(),
            record_type: RecordType::ImplementationNote,
            source_ref: "repo://src/private.rs".to_owned(),
            content: "Private implementation detail.".to_owned(),
            structured_data: json!({}),
            provenance: provenance(),
        },
    );

    let result = item.validate_for_role(CompileRole::Reviewer);

    assert!(
        matches!(
            result,
            Err(ai_memory_adapter::adapter::AdapterError::ReviewerScopeViolation(_))
        ),
        "forbidden reviewer record must produce ReviewerScopeViolation",
    );

    let _ = anchor_id;
}

#[tokio::test]
async fn v01_memories_schema_indexes_and_rows_are_unchanged_by_v02_migration() {
    use ai_memory_adapter::{
        adapter::{MemoryAdapter, MemoryEntry, Query},
        storage::SqliteStorage,
    };
    use chrono::Utc;
    use serde_json::json;

    type MemoryRow = (
        String,
        String,
        Option<String>,
        String,
        Option<String>,
        String,
        String,
        i64,
        String,
    );

    async fn snapshot_rows(pool: &sqlx::SqlitePool) -> Vec<MemoryRow> {
        sqlx::query(
            "SELECT id, session_id, work_item_id, content, embedding_json,
                    metadata_json, created_at, access_count, last_accessed
             FROM memories ORDER BY id",
        )
        .fetch_all(pool)
        .await
        .unwrap()
        .iter()
        .map(|row| {
            (
                row.get("id"),
                row.get("session_id"),
                row.get("work_item_id"),
                row.get("content"),
                row.get("embedding_json"),
                row.get("metadata_json"),
                row.get("created_at"),
                row.get("access_count"),
                row.get("last_accessed"),
            )
        })
        .collect()
    }

    let path = db_path();
    let work_item = WORK_ITEM.to_owned();
    let original_id = Uuid::from_u128(0x100);
    let now = Utc::now();

    // Establish the legacy schema and insert a deterministic legacy row.
    let legacy = SqliteStorage::open(&path).await.unwrap();
    legacy
        .store(MemoryEntry {
            id: original_id,
            session_id: "legacy-session".to_owned(),
            work_item_id: Some(work_item.clone()),
            content: "legacy-row-token original content".to_owned(),
            embedding: None,
            metadata: json!({"legacy": true, "owner": "so"}),
            created_at: now,
            access_count: 0,
            last_accessed: now,
        })
        .await
        .unwrap();

    let before_ddl: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type='table' AND name='memories'",
    )
    .fetch_one(legacy.pool())
    .await
    .unwrap();

    let before_columns: Vec<(i64, String, String, i64, Option<String>, i64)> =
        sqlx::query("PRAGMA table_info('memories')")
            .fetch_all(legacy.pool())
            .await
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row.get("cid"),
                    row.get("name"),
                    row.get("type"),
                    row.get("notnull"),
                    row.get("dflt_value"),
                    row.get("pk"),
                )
            })
            .collect();

    let before_indexes: Vec<(String, Option<String>)> = sqlx::query(
        "SELECT name, sql FROM sqlite_master
         WHERE type='index' AND tbl_name='memories'
         ORDER BY name",
    )
    .fetch_all(legacy.pool())
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get("name"), row.get("sql")))
    .collect();

    let before_rows = snapshot_rows(legacy.pool()).await;
    assert_eq!(before_rows.len(), 1);
    assert_eq!(before_rows[0].0, original_id.to_string());
    assert_eq!(before_rows[0].3, "legacy-row-token original content");

    drop(legacy);

    // Apply typed migration against the same SQLite file.
    let typed = TypedSqliteStorage::open(&path).await.unwrap();

    let after_ddl: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type='table' AND name='memories'",
    )
    .fetch_one(typed.pool())
    .await
    .unwrap();

    let after_columns: Vec<(i64, String, String, i64, Option<String>, i64)> =
        sqlx::query("PRAGMA table_info('memories')")
            .fetch_all(typed.pool())
            .await
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row.get("cid"),
                    row.get("name"),
                    row.get("type"),
                    row.get("notnull"),
                    row.get("dflt_value"),
                    row.get("pk"),
                )
            })
            .collect();

    let after_indexes: Vec<(String, Option<String>)> = sqlx::query(
        "SELECT name, sql FROM sqlite_master
         WHERE type='index' AND tbl_name='memories'
         ORDER BY name",
    )
    .fetch_all(typed.pool())
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get("name"), row.get("sql")))
    .collect();

    let after_rows = snapshot_rows(typed.pool()).await;

    assert_eq!(after_ddl, before_ddl, "memories table DDL changed");
    assert_eq!(after_columns, before_columns, "memories columns changed");
    assert_eq!(after_indexes, before_indexes, "memories indexes changed");
    assert_eq!(after_rows, before_rows, "legacy memories rows changed");

    drop(typed);

    // Reopen through the v0.1 API and prove the old row is readable.
    let legacy_again = SqliteStorage::open(&path).await.unwrap();

    let query = Query {
        text: "legacy-row-token".to_owned(),
        session_id: Some("legacy-session".to_owned()),
        work_item_id: Some(work_item.clone()),
        limit: 10,
        threshold: 0.0,
    };

    let original = legacy_again.query(&query).await.unwrap();
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].id, original_id);
    assert_eq!(original[0].content, "legacy-row-token original content");

    // Prove v0.1 writes still work after the typed migration.
    let second_id = Uuid::from_u128(0x101);
    let second_now = Utc::now();

    legacy_again
        .store(MemoryEntry {
            id: second_id,
            session_id: "legacy-session".to_owned(),
            work_item_id: Some(work_item),
            content: "legacy-row-token second content".to_owned(),
            embedding: None,
            metadata: json!({"legacy": true, "round_trip": 2}),
            created_at: second_now,
            access_count: 0,
            last_accessed: second_now,
        })
        .await
        .unwrap();

    let round_trip = legacy_again.query(&query).await.unwrap();
    assert_eq!(round_trip.len(), 2);
    assert!(round_trip.iter().any(|entry| entry.id == original_id));
    assert!(round_trip.iter().any(|entry| entry.id == second_id));

    drop(legacy_again);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

#[tokio::test]
async fn failed_finding_close_keeps_open_state_and_writes_no_closed_event() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let finding = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&finding).await.unwrap();

    let action = FindingCloseAction {
        finding_id: finding.finding_id,
        closing_head_sha: SHA_A.to_owned(),
        close_evidence_refs: vec![],
        closed_at: Utc::now(),
    };

    let error = storage.close_finding(&action).await.unwrap_err();
    assert!(matches!(
        error,
        ai_memory_adapter::adapter::AdapterError::FindingCloseEvidenceRequired(_)
    ));

    let status: String = sqlx::query_scalar(
        "SELECT status FROM findings WHERE finding_id = ?",
    )
    .bind(finding.finding_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();

    let closed_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM finding_events
         WHERE finding_id = ? AND event_type = 'closed'",
    )
    .bind(finding.finding_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert_eq!(status, "open");
    assert_eq!(closed_events, 0);
}

#[tokio::test]
async fn concurrent_duplicate_record_id_has_exactly_one_winner() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;
    let record = record(&anchor, RecordType::FrozenSpec, "Concurrent duplicate fixture.");

    let first_storage = storage.clone();
    let second_storage = storage.clone();
    let first_record = record.clone();
    let second_record = record.clone();

    let (first, second) = tokio::join!(
        first_storage.create_record(&first_record),
        second_storage.create_record(&second_record),
    );

    let results = [first, second];
    let successes = results.iter().filter(|result| result.is_ok()).count();
    let duplicates = results
        .iter()
        .filter(|result| matches!(
            result,
            Err(ai_memory_adapter::adapter::AdapterError::Duplicate(_))
        ))
        .count();

    assert_eq!(successes, 1, "exactly one concurrent insert must succeed");
    assert_eq!(duplicates, 1, "the losing insert must be Duplicate");

    let persisted: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM typed_memory_records WHERE record_id = ?",
    )
    .bind(record.record_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert_eq!(persisted, 1);
}

#[tokio::test]
async fn finding_must_start_open_and_cannot_transition_back_to_open() {
    let (storage, _) = storage().await;
    let anchor = setup_anchor(&storage).await;

    let in_progress = finding(&anchor, FindingStatus::InProgress);
    let create_error = storage.create_finding(&in_progress).await.unwrap_err();

    assert!(matches!(
        create_error,
        ai_memory_adapter::adapter::AdapterError::InvalidFindingTransition(_)
    ));

    let persisted_after_rejected_create: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM findings WHERE finding_id = ?",
    )
    .bind(in_progress.finding_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();

    let events_after_rejected_create: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM finding_events WHERE finding_id = ?",
    )
    .bind(in_progress.finding_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert_eq!(persisted_after_rejected_create, 0);
    assert_eq!(events_after_rejected_create, 0);

    let mut valid = finding(&anchor, FindingStatus::Open);
    storage.create_finding(&valid).await.unwrap();

    valid.status = FindingStatus::InProgress;
    storage.update_finding(&valid).await.unwrap();

    valid.status = FindingStatus::Open;
    let rollback_error = storage.update_finding(&valid).await.unwrap_err();

    assert!(matches!(
        rollback_error,
        ai_memory_adapter::adapter::AdapterError::InvalidFindingTransition(_)
    ));

    let persisted_status: String = sqlx::query_scalar(
        "SELECT status FROM findings WHERE finding_id = ?",
    )
    .bind(valid.finding_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();

    let transition_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM finding_events
         WHERE finding_id = ? AND event_type = 'transitioned'",
    )
    .bind(valid.finding_id.to_string())
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert_eq!(persisted_status, "in_progress");
    assert_eq!(transition_events, 1);
}

struct ReviewerScopeViolationSource {
    anchor: ExactAnchor,
    record: TypedMemoryRecord,
}

#[async_trait::async_trait]
impl ai_memory_adapter::context::compiler::TypedContextSource
    for ReviewerScopeViolationSource
{
    async fn get_anchor(
        &self,
        _work_item_id: &str,
        _anchor_id: Uuid,
    ) -> Result<ExactAnchor, ai_memory_adapter::adapter::AdapterError> {
        Ok(self.anchor.clone())
    }

    async fn list_records_for_anchor(
        &self,
        _work_item_id: &str,
        _anchor_id: Uuid,
        _role: CompileRole,
    ) -> Result<Vec<TypedMemoryRecord>, ai_memory_adapter::adapter::AdapterError> {
        // Deliberately return an implementation_note to a reviewer request.
        // SQLite's normal reviewer allowlist would exclude this record.
        Ok(vec![self.record.clone()])
    }

    async fn list_findings_for_anchor(
        &self,
        _work_item_id: &str,
        _anchor_id: Uuid,
    ) -> Result<Vec<Finding>, ai_memory_adapter::adapter::AdapterError> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn compile_context_rejects_reviewer_scope_violation_from_source_substitute() {
    let anchor = anchor();
    let prohibited_record = record(
        &anchor,
        RecordType::ImplementationNote,
        "This implementation note must not enter reviewer context.",
    );

    let source = ReviewerScopeViolationSource {
        anchor: anchor.clone(),
        record: prohibited_record,
    };

    let reviewer_request = request(&anchor, CompileRole::Reviewer);
    let result = compile_context(&source, &reviewer_request).await;

    assert!(
        matches!(
            result,
            Err(ai_memory_adapter::adapter::AdapterError::ReviewerScopeViolation(_))
        ),
        "compile_context must reject a prohibited reviewer candidate: {result:?}",
    );
}
