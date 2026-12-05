use super::*;
use crate::{adapter::AdapterResult, storage::SqliteStorage};
use std::{
    fs,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_DB: AtomicU64 = AtomicU64::new(0);

async fn setup() -> (ConvergenceStore, SqliteStorage, std::path::PathBuf) {
    let id = NEXT_DB.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "ai-memory-convergence-{}-{id}.sqlite",
        std::process::id()
    ));
    let storage = SqliteStorage::open(&path).await.unwrap();
    let store = ConvergenceStore::new(&storage);
    (store, storage, path)
}

fn snapshot(event_id: &str, sequence: u64, vector: DefectVector) -> ConvergenceSnapshot {
    ConvergenceSnapshot {
        event_id: event_id.into(),
        work_item_id: "WI-CONV-TEST".into(),
        sequence,
        state: "CI_VERIFYING".into(),
        recorded_at: format!("2026-11-30T10:{:02}:00Z", sequence),
        source: "session-ops".into(),
        base_sha: Some("a".repeat(40)),
        head_sha: Some("b".repeat(40)),
        vector,
        fix_round: sequence,
        error_fingerprints: vec![],
        fuse_state: FuseStateSnapshot {
            status: "armed".into(),
            reason: None,
            triggered_at: None,
        },
    }
}

fn vector(ci_failures: u64, blockers: u64, majors: u64) -> DefectVector {
    DefectVector {
        ci_failures,
        blockers,
        majors,
    }
}

fn assert_code(result: AdapterResult<()>, expected: &str) {
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains(expected),
        "expected error code {expected}, got {error}"
    );
}

async fn insert_test_memory(storage: &SqliteStorage, memory_id: &str, memory_type: &str) {
    let data = match memory_type {
        "attempt" => {
            serde_json::json!({"severity": null, "data": {
                "memory_type": "attempt",
                "attempt_kind": "test",
                "base_sha": null,
                "head_sha": null,
                "result": null,
                "error_fingerprint": null,
                "related_findings": []
            }})
        }
        "anchor" => {
            serde_json::json!({"severity": null, "data": {
                "memory_type": "anchor",
                "repo": "owner/repo",
                "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "pr": null,
                "ci_state": "passed",
                "checked_at": "2026-11-30T10:00:00Z"
            }})
        }
        _ => unreachable!(),
    };

    sqlx::query(
        "INSERT INTO engineering_memories (
            memory_id, work_item_id, memory_type, schema_version, content,
            status, source_type, source_id, author_role, captured_at,
            content_hash, supersedes, type_data_json, metadata_json, created_at
         ) VALUES (?, 'WI-CONV-TEST', ?, 1, 'test', 'started',
                   'execution_result', 'test-run', 'implementer',
                   '2026-11-30T10:00:00Z', ?, NULL, ?, '{}',
                   '2026-11-30T10:00:00Z')",
    )
    .bind(memory_id)
    .bind(memory_type)
    .bind(format!("test-hash-{memory_id}"))
    .bind(data.to_string())
    .execute(storage.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn snapshot_round_trip_and_sequence_are_append_only() {
    let (store, _storage, path) = setup().await;

    let first = snapshot("event-1", 1, vector(2, 1, 3));
    store.append_snapshot(&first).await.unwrap();

    let duplicate = store.append_snapshot(&first).await;
    assert_code(duplicate, "INVALID_SEQUENCE");

    let second = snapshot("event-2", 2, vector(4, 1, 3));
    store.append_snapshot(&second).await.unwrap();

    let history = store.retrieve("WI-CONV-TEST").await.unwrap();
    assert_eq!(history.snapshots.len(), 2);
    assert_eq!(history.latest_snapshot, Some(second));
    assert_eq!(history.snapshots[0], first);
    assert_eq!(history.snapshots[0].vector, vector(2, 1, 3));

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn snapshot_rejects_invalid_vector_state_and_scope() {
    let (store, _storage, path) = setup().await;

    let mut invalid = snapshot("event-invalid", 1, vector(0, 0, 0));
    invalid.state = "NOT_A_STATE".into();
    assert_code(
        store.append_snapshot(&invalid).await,
        "INVALID_CONVERGENCE_EVENT",
    );

    invalid.state = "CI_VERIFYING".into();
    invalid.base_sha = Some("short".into());
    assert_code(store.append_snapshot(&invalid).await, "INVALID_ANCHOR");

    assert!(store.retrieve("").await.is_err());

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn fix_round_requires_attempt_and_persists_across_retrieval() {
    let (store, storage, path) = setup().await;

    let missing = FixRoundRecord {
        record_id: "fix-1".into(),
        work_item_id: "WI-CONV-TEST".into(),
        fix_round: 1,
        attempt_record_id: "missing-attempt".into(),
        head_sha: Some("b".repeat(40)),
        recorded_at: "2026-11-30T10:00:00Z".into(),
    };
    assert_code(
        store.append_fix_round(&missing).await,
        "POLICY_REFERENCE_INVALID",
    );

    insert_test_memory(&storage, "attempt-1", "attempt").await;

    let missing_sha = FixRoundRecord {
        record_id: "fix-no-sha".into(),
        work_item_id: "WI-CONV-TEST".into(),
        fix_round: 1,
        attempt_record_id: "attempt-1".into(),
        head_sha: None,
        recorded_at: "2026-11-30T10:00:00Z".into(),
    };
    assert_code(
        store.append_fix_round(&missing_sha).await,
        "INVALID_CONVERGENCE_EVENT",
    );

    let valid = FixRoundRecord {
        record_id: "fix-1".into(),
        work_item_id: "WI-CONV-TEST".into(),
        fix_round: 1,
        attempt_record_id: "attempt-1".into(),
        head_sha: Some("b".repeat(40)),
        recorded_at: "2026-11-30T10:00:00Z".into(),
    };
    store.append_fix_round(&valid).await.unwrap();

    let duplicate = FixRoundRecord {
        record_id: "fix-2".into(),
        work_item_id: "WI-CONV-TEST".into(),
        fix_round: 1,
        attempt_record_id: "attempt-1".into(),
        head_sha: Some("b".repeat(40)),
        recorded_at: "2026-11-30T10:01:00Z".into(),
    };
    assert_code(store.append_fix_round(&duplicate).await, "INVALID_SEQUENCE");

    let history = store.retrieve("WI-CONV-TEST").await.unwrap();
    assert_eq!(history.current_fix_round, 1);
    assert_eq!(history.fix_round_history, vec![valid]);

    drop(store);
    drop(storage);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn fingerprint_occurrences_are_not_deduplicated() {
    let (store, storage, path) = setup().await;
    insert_test_memory(&storage, "attempt-fp", "attempt").await;
    insert_test_memory(&storage, "anchor-fp", "anchor").await;

    let first = FingerprintOccurrence {
        occurrence_id: "occurrence-1".into(),
        work_item_id: "WI-CONV-TEST".into(),
        fingerprint: "c".repeat(64),
        attempt_record_id: Some("attempt-fp".into()),
        anchor_id: Some("anchor-fp".into()),
        observed_at: "2026-11-30T10:00:00Z".into(),
        source_event_id: None,
    };
    store.append_fingerprint_occurrence(&first).await.unwrap();

    let mut second = first.clone();
    second.occurrence_id = "occurrence-2".into();
    second.observed_at = "2026-11-30T10:01:00Z".into();
    store.append_fingerprint_occurrence(&second).await.unwrap();

    let mut invalid = first.clone();
    invalid.occurrence_id = "occurrence-invalid".into();
    invalid.fingerprint = "C".repeat(64);
    assert_code(
        store.append_fingerprint_occurrence(&invalid).await,
        "INVALID_CONVERGENCE_EVENT",
    );

    let history = store.retrieve("WI-CONV-TEST").await.unwrap();
    assert_eq!(history.fingerprints.len(), 1);
    assert_eq!(history.fingerprints[0].occurrence_count, 2);
    assert_eq!(history.fingerprints[0].occurrences, vec![first, second]);
    assert_eq!(history.associated_anchors.len(), 1);
    assert_eq!(history.associated_anchors[0].anchor_id, "anchor-fp");

    drop(store);
    drop(storage);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn fuse_trigger_remains_after_release() {
    let (store, _storage, path) = setup().await;

    let snapshot = snapshot("event-trigger", 1, vector(1, 0, 0));
    store.append_snapshot(&snapshot).await.unwrap();

    let triggered = FuseEvent {
        fuse_event_id: "fuse-trigger".into(),
        work_item_id: "WI-CONV-TEST".into(),
        sequence: 1,
        status: "triggered".into(),
        reason: Some("owner_override".into()),
        recorded_at: "2026-11-30T10:01:00Z".into(),
        triggered_at: Some("2026-11-30T10:00:00Z".into()),
        trigger_event_id: Some("event-trigger".into()),
        related_fingerprint: None,
        policy_reference: None,
        originating_session: None,
        trigger_fuse_id: None,
    };
    store.append_fuse_event(&triggered).await.unwrap();

    let mut released = triggered.clone();
    released.fuse_event_id = "fuse-release".into();
    released.sequence = 2;
    released.status = "released".into();
    released.recorded_at = "2026-11-30T10:02:00Z".into();
    released.trigger_fuse_id = Some("fuse-trigger".into());
    store.append_fuse_event(&released).await.unwrap();

    let history = store.retrieve("WI-CONV-TEST").await.unwrap();
    assert_eq!(history.fuse_history, vec![triggered, released.clone()]);
    assert_eq!(history.current_fuse, Some(released));
    assert_eq!(history.fuse_history[0].status, "triggered");

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn fuse_rejects_unknown_reason_and_missing_trigger_reference() {
    let (store, _storage, path) = setup().await;

    let invalid = FuseEvent {
        fuse_event_id: "fuse-invalid".into(),
        work_item_id: "WI-CONV-TEST".into(),
        sequence: 1,
        status: "triggered".into(),
        reason: Some("unknown_reason".into()),
        recorded_at: "2026-11-30T10:01:00Z".into(),
        triggered_at: Some("2026-11-30T10:00:00Z".into()),
        trigger_event_id: Some("missing-event".into()),
        related_fingerprint: None,
        policy_reference: None,
        originating_session: None,
        trigger_fuse_id: None,
    };

    assert_code(
        store.append_fuse_event(&invalid).await,
        "INVALID_CONVERGENCE_EVENT",
    );

    let mut valid_shape = invalid;
    valid_shape.fuse_event_id = "fuse-missing-event".into();
    valid_shape.reason = Some("owner_override".into());
    assert_code(
        store.append_fuse_event(&valid_shape).await,
        "POLICY_REFERENCE_INVALID",
    );

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn snapshot_sequence_cannot_be_reused_or_decreased() {
    let (store, _storage, path) = setup().await;

    store
        .append_snapshot(&snapshot("event-2", 2, vector(0, 0, 0)))
        .await
        .unwrap();

    assert_code(
        store
            .append_snapshot(&snapshot("event-1", 1, vector(1, 0, 0)))
            .await,
        "INVALID_SEQUENCE",
    );

    assert_code(
        store
            .append_snapshot(&snapshot("event-2b", 2, vector(1, 0, 0)))
            .await,
        "INVALID_SEQUENCE",
    );

    drop(store);
    let _ = fs::remove_file(path);
}
