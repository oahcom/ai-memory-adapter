use ai_memory_adapter::{
    engineering_memory::{
        AuthenticatedPrincipal, AuthenticatedSource, CompileRequest, EngineeringMemoryQuery,
        EngineeringMemoryWriteOptions, IdentityProvider, MemoryError, MemoryType, Role,
    },
    storage::SqliteStorage,
};
use serde_json::json;
use std::collections::BTreeSet;
use uuid::Uuid;

fn principal() -> AuthenticatedPrincipal {
    AuthenticatedPrincipal {
        principal_id: "test-reviewer".into(),
        role: Role::Reviewer,
        capabilities: BTreeSet::from([
            "retrieve_engineering_memory".into(),
            "compile_context".into(),
            "store_engineering_memory".into(),
        ]),
        confidentiality_clearance: BTreeSet::new(),
        authenticated_source: Some(AuthenticatedSource {
            source_type: "external_reference".into(),
            source_id: "review-1".into(),
            source_digest: "a".repeat(64),
            confidentiality_labels: BTreeSet::new(),
        }),
    }
}

struct StaticIdentity(AuthenticatedPrincipal);
impl IdentityProvider for StaticIdentity {
    fn authenticate(&self) -> Result<AuthenticatedPrincipal, MemoryError> {
        Ok(self.0.clone())
    }
}

fn finding(id: &str) -> serde_json::Value {
    json!({
        "memory_id": id,
        "work_item_id": "WI-123",
        "memory_type": "finding",
        "schema_version": 1,
        "content": "The deterministic integration path is not yet authenticated.",
        "status": "open",
        "severity": "major",
        "source_type": "external_reference",
        "source_id": "review-1",
        "captured_at": "2026-11-30T00:00:00Z",
        "author_role": "reviewer",
        "supersedes": null,
        "finding_code": "AUTH_BRIDGE_MISSING",
        "related_anchors": [],
        "resolution": null,
        "resolved_by": null,
        "resolved_at": null,
        "metadata": {}
    })
}

fn db_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("ma-engineering-memory-{}.db", Uuid::new_v4()))
}

#[tokio::test]
async fn e001_engineering_memory_and_receipt_commit_atomically_and_survive_restart() {
    let path = db_path();
    let identity = StaticIdentity(principal());
    let first = SqliteStorage::open(&path).await.unwrap();
    let options = EngineeringMemoryWriteOptions::default();
    let created = first
        .store_engineering_memory(finding("fnd-1"), &options, &identity)
        .await
        .unwrap();
    assert_eq!(created["write_status"], "created");
    assert_eq!(created["memory_id"], "fnd-1");
    let receipt_id = created["receipt_id"].as_str().unwrap().to_owned();

    let duplicate = first
        .store_engineering_memory(finding("fnd-2"), &options, &identity)
        .await
        .unwrap();
    assert_eq!(duplicate["write_status"], "duplicate");
    assert_eq!(duplicate["memory_id"], "fnd-1");
    assert_eq!(duplicate["receipt_id"], receipt_id);

    let rows = first
        .retrieve_engineering_memory("WI-123", &identity)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["author_role"], "reviewer");
    assert_eq!(rows[0]["security"]["evidence_class"], "MEMORY_ASSERTION");
    assert_eq!(
        rows[0]["security"]["confidentiality"]["taint_status"],
        "known"
    );

    let compile_request = CompileRequest {
        work_item_id: "WI-123".into(),
        target_role: Role::Reviewer,
        max_chars: 12000,
        findings_open_only: true,
        include_types: None,
        include_attempts: false,
        include_metadata: true,
        base_sha: None,
        head_sha: None,
    };
    let compiled_a = first
        .compile_engineering_context(&compile_request, &identity)
        .await
        .unwrap();
    let compiled_b = first
        .compile_engineering_context(&compile_request, &identity)
        .await
        .unwrap();
    assert_eq!(compiled_a["budget"]["entries_returned"], 1);
    assert_eq!(compiled_a["context_hash"], compiled_b["context_hash"]);

    drop(first);
    let reopened = SqliteStorage::open(&path).await.unwrap();
    let rows_after_restart = reopened
        .retrieve_engineering_memory("WI-123", &identity)
        .await
        .unwrap();
    assert_eq!(rows_after_restart, rows);
    let receipt_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
        .fetch_one(reopened.pool())
        .await
        .unwrap();
    assert_eq!(receipt_count, 1);
    let migration_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM ma_schema_migrations WHERE version = 2")
            .fetch_one(reopened.pool())
            .await
            .unwrap();
    assert_eq!(migration_count, 1);
    drop(reopened);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[tokio::test]
async fn e002_engineering_retrieval_fails_closed_without_scope_or_capability() {
    let path = db_path();
    let storage = SqliteStorage::open(&path).await.unwrap();
    let identity = StaticIdentity(principal());
    let mut no_capability = principal();
    no_capability.capabilities.clear();
    let denied = StaticIdentity(no_capability);
    assert!(storage
        .retrieve_engineering_memory("", &identity)
        .await
        .is_err());
    assert!(storage
        .retrieve_engineering_memory("WI-123", &denied)
        .await
        .is_err());
    drop(storage);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[tokio::test]
async fn e003_supersession_updates_previous_record_in_same_transaction() {
    let path = db_path();
    let storage = SqliteStorage::open(&path).await.unwrap();
    let identity = StaticIdentity(principal());
    let default_options = EngineeringMemoryWriteOptions::default();
    storage
        .store_engineering_memory(finding("fnd-old"), &default_options, &identity)
        .await
        .unwrap();

    let mut replacement = finding("fnd-new");
    replacement["content"] =
        json!("The authenticated identity bridge is now provided by the host.");
    replacement["supersedes"] = json!("fnd-old");
    let options = EngineeringMemoryWriteOptions {
        expected_previous_id: Some("fnd-old".into()),
        client_content_hash: None,
    };
    storage
        .store_engineering_memory(replacement, &options, &identity)
        .await
        .unwrap();
    let records = storage
        .retrieve_engineering_memory("WI-123", &identity)
        .await
        .unwrap();
    assert_eq!(records.len(), 2);
    let old = records
        .iter()
        .find(|r| r["memory_id"] == "fnd-old")
        .unwrap();
    let new = records
        .iter()
        .find(|r| r["memory_id"] == "fnd-new")
        .unwrap();
    assert_eq!(old["status"], "superseded");
    assert_eq!(new["supersedes"], "fnd-old");
    drop(storage);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn e004_retrieval_filters_and_character_budget_are_deterministic() {
    let path = db_path();
    let storage = SqliteStorage::open(&path).await.unwrap();
    let identity = StaticIdentity(principal());
    storage
        .store_engineering_memory(
            finding("fnd-1"),
            &EngineeringMemoryWriteOptions::default(),
            &identity,
        )
        .await
        .unwrap();
    let query = EngineeringMemoryQuery {
        work_item_id: "WI-123".into(),
        memory_types: Some(BTreeSet::from([MemoryType::Finding])),
        statuses: Some(BTreeSet::from(["open".into()])),
        findings_open_only: true,
        limit: 10,
        max_chars: Some(0),
    };
    let result = storage
        .retrieve_engineering_memory_filtered(&query, &identity)
        .await
        .unwrap();
    assert_eq!(result.entries_returned, 0);
    assert_eq!(result.entries_omitted, 1);
    let mut wrong_type = query;
    wrong_type.memory_types = Some(BTreeSet::from([MemoryType::Anchor]));
    wrong_type.max_chars = None;
    let empty = storage
        .retrieve_engineering_memory_filtered(&wrong_type, &identity)
        .await
        .unwrap();
    assert!(empty.entries.is_empty());
    drop(storage);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn e005_state_transition_requires_supersession_and_updates_atomically() {
    let path = db_path();
    let storage = SqliteStorage::open(&path).await.unwrap();
    let identity = StaticIdentity(principal());
    storage
        .store_engineering_memory(
            finding("fnd-open"),
            &EngineeringMemoryWriteOptions::default(),
            &identity,
        )
        .await
        .unwrap();

    let mut resolved = finding("fnd-resolved");
    resolved["content"] = json!("The issue was resolved by the follow-up fix.");
    resolved["status"] = json!("resolved");
    resolved["supersedes"] = json!("fnd-open");
    resolved["resolved_by"] = json!("fnd-open");
    resolved["resolved_at"] = json!("2026-11-30T01:00:00Z");
    resolved["resolution"] = json!("The required authenticated adapter was added.");
    let options = EngineeringMemoryWriteOptions {
        expected_previous_id: Some("fnd-open".into()),
        client_content_hash: None,
    };
    storage
        .store_engineering_memory(resolved, &options, &identity)
        .await
        .unwrap();
    let records = storage
        .retrieve_engineering_memory("WI-123", &identity)
        .await
        .unwrap();
    assert_eq!(
        records
            .iter()
            .find(|r| r["memory_id"] == "fnd-open")
            .unwrap()["status"],
        "superseded"
    );
    assert_eq!(
        records
            .iter()
            .find(|r| r["memory_id"] == "fnd-resolved")
            .unwrap()["status"],
        "resolved"
    );
    drop(storage);
    let _ = std::fs::remove_file(&path);
}
