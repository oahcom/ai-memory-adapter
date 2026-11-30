#![cfg(feature = "test-support")]

use ai_memory_adapter::adapter::{
    open_finding_idempotency_key, CiState, ExactAnchor, FindingClosure, FindingStatus, OpenFinding,
    RecordContent, Role, TrustedActor, TypedRecord, TypedRecordInput, Visibility,
};
use ai_memory_adapter::storage::SqliteStorage;
use chrono::{TimeZone, Utc};
use uuid::Uuid;

const WI: &str = "wi_00000000-0000-4000-8000-000000000001";
const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn anchor() -> ExactAnchor {
    ExactAnchor {
        repo: "oahcom/ai-memory-adapter".into(),
        pr: Some(1),
        base_sha: SHA.into(),
        head_sha: "b".repeat(40),
        ci_state: CiState::Failure,
    }
}

fn finding(role: Role) -> TypedRecord {
    let repository = "oahcom/ai-memory-adapter";
    let fingerprint = "v1:failure-a";
    let key = open_finding_idempotency_key(WI, repository, SHA, fingerprint).unwrap();
    TypedRecord::new(TypedRecordInput {
        work_item_id: WI.into(),
        idempotency_key: key,
        content: RecordContent::OpenFinding(OpenFinding {
            finding_id: "F-1".into(),
            repository: repository.into(),
            fingerprint: fingerprint.into(),
            summary: "reproducible failure".into(),
            first_seen_sha: SHA.into(),
            first_seen_at: Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
            discovered_by_role: role,
            evidence_refs: vec!["run:123".into()],
            status: FindingStatus::Open,
            closure: None,
        }),
        created_at: Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
        created_by_role: role,
        visibility: Visibility::Public,
        exact_anchor: anchor(),
        evidence_refs: vec!["run:123".into()],
    })
}

fn closure() -> FindingClosure {
    FindingClosure {
        closed_at: Utc.timestamp_opt(1_700_000_100, 0).unwrap(),
        closed_by_role: Role::IndependentReviewer,
        close_verification_sha: "c".repeat(40),
        close_evidence_refs: vec!["ci:green".into()],
        result: "verified fixed".into(),
    }
}

async fn db() -> (SqliteStorage, std::path::PathBuf) {
    let path = std::env::temp_dir().join(format!("open-finding-{}.db", Uuid::new_v4()));
    (SqliteStorage::open(&path).await.unwrap(), path)
}

fn cleanup(path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

#[tokio::test]
async fn finding_preserves_first_seen_sha() {
    let (db, path) = db().await;
    let store = db.engineering();
    let record = finding(Role::Implementer);
    record.validate().unwrap();
    let stored = store.store_typed(&record).await.unwrap();
    let loaded = store
        .get_typed(WI, &stored.record.record_id, Role::Implementer)
        .await
        .unwrap()
        .unwrap();
    let RecordContent::OpenFinding(value) = loaded.content else {
        panic!("wrong record type")
    };
    assert_eq!(value.first_seen_sha, SHA);
    assert_eq!(
        loaded.idempotency_key,
        open_finding_idempotency_key(WI, &value.repository, SHA, &value.fingerprint).unwrap()
    );
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn finding_deduplication_uses_canonical_business_key() {
    let (db, path) = db().await;
    let store = db.engineering();
    let first = finding(Role::Implementer);
    let mut retry = first.clone();
    retry.record_id = Uuid::new_v4().to_string();
    let (left, right) = tokio::join!(store.store_typed(&first), store.store_typed(&retry));
    let left = left.unwrap();
    let right = right.unwrap();
    assert_eq!(left.record.record_id, right.record.record_id);
    assert_ne!(left.deduplicated, right.deduplicated);
    let mut conflict = first.clone();
    conflict.record_id = Uuid::new_v4().to_string();
    let RecordContent::OpenFinding(ref mut value) = conflict.content else {
        panic!("wrong record type")
    };
    value.summary = "different canonical payload".into();
    let error = store.store_typed(&conflict).await.unwrap_err();
    assert!(error.to_string().contains("IDEMPOTENCY_CONFLICT"));
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn implementer_cannot_close_own_finding() {
    let mut record = finding(Role::Implementer);
    let actor = TrustedActor::test_only_for_role(Role::Implementer);
    let error = record.close_finding(actor, closure()).unwrap_err();
    assert!(error.to_string().contains("FINDING_CLOSE_DENIED"));
}

#[tokio::test]
async fn independent_reviewer_can_close_with_verification_sha() {
    let (db, path) = db().await;
    let store = db.engineering();
    let stored = store
        .store_typed(&finding(Role::Implementer))
        .await
        .unwrap();
    let closed = store
        .close_finding(
            WI,
            &stored.record.record_id,
            TrustedActor::test_only_for_role(Role::IndependentReviewer),
            closure(),
        )
        .await
        .unwrap();
    let RecordContent::OpenFinding(value) = closed.content else {
        panic!("wrong record type")
    };
    assert_eq!(value.status, FindingStatus::Closed);
    assert_eq!(
        value.closure.unwrap().close_verification_sha,
        "c".repeat(40)
    );
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn closed_finding_cannot_be_reopened() {
    let (db, path) = db().await;
    let store = db.engineering();
    let stored = store
        .store_typed(&finding(Role::Implementer))
        .await
        .unwrap();
    store
        .close_finding(
            WI,
            &stored.record.record_id,
            TrustedActor::test_only_for_role(Role::IndependentReviewer),
            closure(),
        )
        .await
        .unwrap();
    let error = store
        .close_finding(
            WI,
            &stored.record.record_id,
            TrustedActor::test_only_for_role(Role::IndependentReviewer),
            closure(),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("monotonic"));
    drop(db);
    cleanup(&path);
}
