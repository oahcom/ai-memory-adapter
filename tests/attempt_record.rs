#![cfg(feature = "test-support")]

use ai_memory_adapter::{
    adapter::{
        error_fingerprint_v1, next_failure_streak, AntiPattern, AntiPatternStatus, AttemptOutcome,
        AttemptRecord, AttemptResult, CiState, ExactAnchor, FailureGroup, RecordContent, Role,
        TypedRecord, TypedRecordInput, Visibility,
    },
    storage::SqliteStorage,
};
use chrono::{TimeZone, Utc};
use serde_json::json;
use uuid::Uuid;

fn anchor() -> ExactAnchor {
    ExactAnchor {
        repo: "oahcom/ai-memory-adapter".into(),
        pr: None,
        base_sha: "a".repeat(40),
        head_sha: "b".repeat(40),
        ci_state: CiState::Failure,
    }
}
fn attempt(
    key: &str,
    attempt_id: &str,
    result: AttemptResult,
    error: Option<String>,
) -> TypedRecord {
    TypedRecord::new(TypedRecordInput {
        work_item_id: "wi_attempts".into(),
        idempotency_key: key.into(),
        content: RecordContent::Attempt(AttemptRecord {
            attempt_id: attempt_id.into(),
            action: "cargo_test".into(),
            command: "cargo test".into(),
            result,
            error_fingerprint: error,
            started_at: Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
            completed_at: Utc.timestamp_opt(1_700_000_010, 0).unwrap(),
            actor_role: Role::Implementer,
        }),
        created_at: Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
        created_by_role: Role::Implementer,
        visibility: Visibility::Public,
        exact_anchor: anchor(),
        evidence_refs: vec!["run:1".into()],
    })
}
async fn db() -> (SqliteStorage, std::path::PathBuf) {
    let path = std::env::temp_dir().join(format!("attempt-record-{}.db", Uuid::new_v4()));
    (SqliteStorage::open(&path).await.unwrap(), path)
}
fn cleanup(path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

#[tokio::test]
async fn normalization_ignores_timestamp_and_runner_id() {
    let (db, path) = db().await;
    let store = db.engineering();
    let left = error_fingerprint_v1("2026-11-29T10:00:00Z ERROR runner-123 cargo failed");
    let right = error_fingerprint_v1("2026-11-30T22:15:00Z ERROR runner-987 cargo failed");
    assert_eq!(left, right);
    let a = store
        .store_typed(&attempt(
            "attempt-a",
            "A-1",
            AttemptResult::Failed,
            Some(left.clone()),
        ))
        .await
        .unwrap();
    let b = store
        .store_typed(&attempt(
            "attempt-b",
            "A-2",
            AttemptResult::Failed,
            Some(right.clone()),
        ))
        .await
        .unwrap();
    let loaded_a = store
        .get_typed("wi_attempts", &a.record.record_id, Role::Owner)
        .await
        .unwrap()
        .unwrap();
    let loaded_b = store
        .get_typed("wi_attempts", &b.record.record_id, Role::Owner)
        .await
        .unwrap()
        .unwrap();
    let (RecordContent::Attempt(a), RecordContent::Attempt(b)) =
        (loaded_a.content, loaded_b.content)
    else {
        panic!("wrong record type")
    };
    assert_eq!(a.error_fingerprint, b.error_fingerprint);
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn normalization_preserves_distinct_error_causes() {
    let (db, path) = db().await;
    let store = db.engineering();
    let missing = error_fingerprint_v1("error: missing crate");
    let denied = error_fingerprint_v1("error: permission denied");
    assert_ne!(missing, denied);
    let a = store
        .store_typed(&attempt(
            "missing",
            "A-1",
            AttemptResult::Failed,
            Some(missing.clone()),
        ))
        .await
        .unwrap();
    let b = store
        .store_typed(&attempt(
            "denied",
            "A-2",
            AttemptResult::Failed,
            Some(denied.clone()),
        ))
        .await
        .unwrap();
    let a = store
        .get_typed("wi_attempts", &a.record.record_id, Role::Owner)
        .await
        .unwrap()
        .unwrap();
    let b = store
        .get_typed("wi_attempts", &b.record.record_id, Role::Owner)
        .await
        .unwrap()
        .unwrap();
    let (RecordContent::Attempt(a), RecordContent::Attempt(b)) = (a.content, b.content) else {
        panic!("wrong record type")
    };
    assert_ne!(a.error_fingerprint, b.error_fingerprint);
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn successful_attempt_resets_failure_streak() {
    let (db, path) = db().await;
    let store = db.engineering();
    let group = FailureGroup {
        work_item_id: "wi".into(),
        repository: "oahcom/ai-memory-adapter".into(),
        action_class: "test".into(),
        error_fingerprint: "v1:abc".into(),
    };
    let result = next_failure_streak(Some(&group), 4, &group, AttemptOutcome::Succeeded);
    assert_eq!(result.count, 0);
    assert!(!result.review_required);
    assert!(!result.breaker_recommended);
    assert!(!result.stop_auto_retries);
    let saved = store
        .store_typed(&attempt(
            "success",
            "A-success",
            AttemptResult::Succeeded,
            None,
        ))
        .await
        .unwrap();
    let loaded = store
        .get_typed("wi_attempts", &saved.record.record_id, Role::Owner)
        .await
        .unwrap()
        .unwrap();
    let RecordContent::Attempt(value) = loaded.content else {
        panic!("wrong record type")
    };
    assert_eq!(value.result, AttemptResult::Succeeded);
    assert!(value.error_fingerprint.is_none());
    drop(db);
    cleanup(&path);
}

#[tokio::test]
async fn anti_pattern_requires_supporting_attempts() {
    let (db, path) = db().await;
    let store = db.engineering();
    let supporting = store
        .store_typed(&attempt(
            "supporting",
            "A-1",
            AttemptResult::Failed,
            Some("v1:abc".into()),
        ))
        .await
        .unwrap();
    let mut anti = TypedRecord::new(TypedRecordInput {
        work_item_id: "wi_attempts".into(),
        idempotency_key: "anti-1".into(),
        content: RecordContent::AntiPattern(AntiPattern {
            anti_pattern_id: "AP-1".into(),
            title: "retry storm".into(),
            description: "repeated retry".into(),
            error_fingerprint: "v1:abc".into(),
            supporting_attempt_ids: Vec::new(),
            applicability: json!({"action":"test"}),
            created_by_role: Role::Owner,
            status: AntiPatternStatus::Active,
            invalidation_reason: None,
        }),
        created_at: Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
        created_by_role: Role::Owner,
        visibility: Visibility::Public,
        exact_anchor: anchor(),
        evidence_refs: vec!["run:1".into()],
    });
    assert!(anti.validate().is_err());
    let RecordContent::AntiPattern(ref mut value) = anti.content else {
        panic!("wrong record type")
    };
    value.supporting_attempt_ids.push("A-1".into());
    anti.validate().unwrap();
    let saved = store.store_typed(&anti).await.unwrap();
    let loaded = store
        .get_typed("wi_attempts", &saved.record.record_id, Role::Owner)
        .await
        .unwrap()
        .unwrap();
    let RecordContent::AntiPattern(value) = loaded.content else {
        panic!("wrong record type")
    };
    assert_eq!(value.supporting_attempt_ids, vec!["A-1"]);
    assert!(store
        .get_typed("wi_attempts", &supporting.record.record_id, Role::Owner)
        .await
        .unwrap()
        .is_some());
    drop(db);
    cleanup(&path);
}
