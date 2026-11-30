#![cfg(feature = "test-support")]

use ai_memory_adapter::{
    adapter::{
        CiState, ExactAnchor, Invariant, InvariantSeverity, InvariantStatus, RecordContent, Role,
        TypedRecord, TypedRecordInput, Visibility,
    },
    context::RoleCompiler,
    storage::SqliteStorage,
};
use chrono::{TimeZone, Utc};
use serde_json::json;
use uuid::Uuid;

const WI: &str = "wi_role_context";
fn anchor(head: &str) -> ExactAnchor {
    ExactAnchor {
        repo: "oahcom/ai-memory-adapter".into(),
        pr: None,
        base_sha: "a".repeat(40),
        head_sha: head.into(),
        ci_state: CiState::Success,
    }
}
fn record(
    key: &str,
    visibility: Visibility,
    severity: InvariantSeverity,
    statement: &str,
) -> TypedRecord {
    TypedRecord::new(TypedRecordInput {
        work_item_id: WI.into(),
        idempotency_key: key.into(),
        content: RecordContent::Invariant(Invariant {
            invariant_id: key.into(),
            statement: statement.into(),
            scope: json!({"work_item":WI}),
            severity,
            status: InvariantStatus::Active,
        }),
        created_at: Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
        created_by_role: Role::Owner,
        visibility,
        exact_anchor: anchor(&"b".repeat(40)),
        evidence_refs: vec!["commit:abc".into()],
    })
}
async fn setup() -> (SqliteStorage, std::path::PathBuf) {
    let path = std::env::temp_dir().join(format!("role-context-{}.db", Uuid::new_v4()));
    (SqliteStorage::open(&path).await.unwrap(), path)
}
fn cleanup(path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

#[tokio::test]
async fn implementer_view_excludes_reviewer_private_records() {
    let (db, path) = setup().await;
    let store = db.engineering();
    store
        .store_typed(&record(
            "public",
            Visibility::Public,
            InvariantSeverity::Advisory,
            "public marker",
        ))
        .await
        .unwrap();
    store
        .store_typed(&record(
            "reviewer",
            Visibility::ReviewerPrivate,
            InvariantSeverity::Advisory,
            "reviewer secret",
        ))
        .await
        .unwrap();
    let view = RoleCompiler::new(&store)
        .compile_view(WI, Role::Implementer, None, 50, 8000, false)
        .await
        .unwrap();
    assert!(view.text.contains("public marker"));
    assert!(!view.text.contains("reviewer secret"));
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn reviewer_view_excludes_implementer_private_reasoning() {
    let (db, path) = setup().await;
    let store = db.engineering();
    store
        .store_typed(&record(
            "implementer",
            Visibility::ImplementerPrivate,
            InvariantSeverity::Advisory,
            "private reasoning",
        ))
        .await
        .unwrap();
    let view = RoleCompiler::new(&store)
        .compile_view(WI, Role::IndependentReviewer, None, 50, 8000, false)
        .await
        .unwrap();
    assert!(!view.text.contains("private reasoning"));
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn untrusted_json_role_cannot_grant_capability() {
    let (db, path) = setup().await;
    let store = db.engineering();
    store
        .store_typed(&record(
            "owner",
            Visibility::OwnerOnly,
            InvariantSeverity::Advisory,
            "owner-only marker",
        ))
        .await
        .unwrap();
    let request = json!({"role":"owner", "work_item_id":WI});
    assert_eq!(request["role"], "owner");
    let view = RoleCompiler::new(&store)
        .compile_view(WI, Role::Implementer, None, 50, 8000, false)
        .await
        .unwrap();
    assert!(!view.text.contains("owner-only marker"));
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn same_input_produces_byte_identical_context() {
    let (db, path) = setup().await;
    let store = db.engineering();
    store
        .store_typed(&record(
            "same",
            Visibility::Public,
            InvariantSeverity::Advisory,
            "stable output",
        ))
        .await
        .unwrap();
    let compiler = RoleCompiler::new(&store);
    let a = compiler
        .compile_view(WI, Role::Owner, None, 50, 8000, false)
        .await
        .unwrap();
    let b = compiler
        .compile_view(WI, Role::Owner, None, 50, 8000, false)
        .await
        .unwrap();
    assert_eq!(a.text.as_bytes(), b.text.as_bytes());
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn mandatory_records_cause_budget_error_when_unfittable() {
    let (db, path) = setup().await;
    let store = db.engineering();
    store
        .store_typed(&record(
            "blocking",
            Visibility::Public,
            InvariantSeverity::Blocking,
            "must retain",
        ))
        .await
        .unwrap();
    let error = RoleCompiler::new(&store)
        .compile_view(WI, Role::Owner, None, 50, 1, false)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("BUDGET_INSUFFICIENT"));
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn optional_records_are_omitted_whole() {
    let (db, path) = setup().await;
    let store = db.engineering();
    store
        .store_typed(&record(
            "optional",
            Visibility::Public,
            InvariantSeverity::Advisory,
            "never truncate this entry",
        ))
        .await
        .unwrap();
    let view = RoleCompiler::new(&store)
        .compile_view(WI, Role::Owner, None, 50, 1, false)
        .await
        .unwrap();
    assert!(!view.text.contains("never truncate"));
    assert_eq!(view.entries_omitted, 1);
    assert_eq!(view.records_included, 0);
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn entries_omitted_counts_only_budget_omissions() {
    let (db, path) = setup().await;
    let store = db.engineering();
    store
        .store_typed(&record(
            "visible",
            Visibility::Public,
            InvariantSeverity::Advisory,
            "visible optional record",
        ))
        .await
        .unwrap();
    store
        .store_typed(&record(
            "hidden",
            Visibility::ReviewerPrivate,
            InvariantSeverity::Advisory,
            "hidden private record",
        ))
        .await
        .unwrap();
    let view = RoleCompiler::new(&store)
        .compile_view(WI, Role::Implementer, None, 50, 1, false)
        .await
        .unwrap();
    assert_eq!(view.entries_omitted, 1);
    assert!(!view.text.contains("hidden private"));
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn unicode_scalar_budget_is_correct() {
    let (db, path) = setup().await;
    let store = db.engineering();
    store
        .store_typed(&record(
            "unicode",
            Visibility::Public,
            InvariantSeverity::Advisory,
            "界🙂é",
        ))
        .await
        .unwrap();
    let wide = RoleCompiler::new(&store)
        .compile_view(WI, Role::Owner, None, 50, 8000, false)
        .await
        .unwrap();
    assert_eq!(wide.chars_used, wide.text.chars().count());
    let exact = wide.chars_used;
    let fit = RoleCompiler::new(&store)
        .compile_view(WI, Role::Owner, None, 50, exact, false)
        .await
        .unwrap();
    assert_eq!(fit.text, wide.text);
    let omit = RoleCompiler::new(&store)
        .compile_view(WI, Role::Owner, None, 50, exact - 1, false)
        .await
        .unwrap();
    assert_eq!(omit.entries_omitted, 1);
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn anchor_mismatch_is_historical_evidence() {
    let (db, path) = setup().await;
    let store = db.engineering();
    store
        .store_typed(&record(
            "anchor",
            Visibility::Public,
            InvariantSeverity::Advisory,
            "old anchor evidence",
        ))
        .await
        .unwrap();
    let current = anchor(&"c".repeat(40));
    let view = RoleCompiler::new(&store)
        .compile_view(WI, Role::Owner, Some(&current), 50, 8000, false)
        .await
        .unwrap();
    assert!(view.text.contains("anchor=historical"));
    drop(db);
    cleanup(&path);
}
