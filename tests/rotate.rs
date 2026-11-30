use std::{path::PathBuf, sync::Arc};

use ai_memory_adapter::rotate::{
    handoff::render_handoff,
    policy::RotationPolicy,
    shard::{reassemble, shard_pack},
    state_pack::{
        hash_json, utc_now, BudgetState, ErrorFingerprint, FrozenSpec, PolicyReference, StatePack,
    },
    store::RotationStore,
    trigger::{evaluate, RotationObservation},
};
use serde_json::{json, Value};
use uuid::Uuid;

fn temp_db() -> PathBuf {
    std::env::temp_dir().join(format!("ma-rotate-{}.sqlite3", Uuid::new_v4()))
}

fn cleanup(path: &std::path::Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut value = path.as_os_str().to_os_string();
        value.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(value));
    }
}

fn policy() -> RotationPolicy {
    RotationPolicy {
        schema_version: "0.1".into(),
        policy_id: "test-policy".into(),
        version: "1".into(),
        context_usage_percent: 80,
        tool_calls_per_round: 24,
        repeated_fingerprint_occurrences: 3,
        output_bytes_per_round: 10 * 1024 * 1024,
        cooldown_seconds: 120,
        max_consecutive_rotations: 5,
    }
}

fn observation(chars: u64) -> RotationObservation {
    RotationObservation {
        context_chars: Some(chars),
        context_budget_chars: Some(10000),
        tool_calls: Some(0),
        repeated_fingerprint_occurrences: Some(0),
        output_bytes: Some(0),
        seconds_since_last_rotation: Some(120),
        consecutive_rotations: Some(0),
        source_session_id: "session-old".into(),
    }
}

fn make_pack(finding_count: usize) -> StatePack {
    let findings: Vec<Value> = (0..finding_count)
        .map(|index| {
            json!({
                "finding_id": format!("finding-{index}"),
                "severity": "MAJOR",
                "description": format!("Finding number {index}"),
                "status": "open",
                "first_discovered_head_sha":
                    "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "first_discovered_at": "2026-11-30T10:00:00Z",
                "closed_at": null,
                "closed_validation_head_sha": null,
                "closure_anchor_id": null,
                "related_attempt_ids": [],
                "related_anchor_ids": []
            })
        })
        .collect();

    let findings_hash = hash_json(&json!(findings)).expect("findings hash");

    let mut pack = StatePack {
        schema_version: "0.1".into(),
        state_pack_id: String::new(),
        work_item_id: "wi_12345678-1234-4234-8234-123456789abc".into(),
        repo: "oahcom/ai-memory-adapter".into(),
        pr: 279,
        base_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        head_sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        fsm_state_version: 12,
        frozen_spec: Some(FrozenSpec {
            spec_id: "spec-001".into(),
            version: 1,
            content_hash: "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".into(),
        }),
        open_findings: Some(findings),
        open_findings_hash: findings_hash,
        attempt_round: 3,
        error_fingerprints: Some(vec![ErrorFingerprint {
            digest: "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd".into(),
            occurrences: 1,
        }]),
        completed_actions: vec![json!({
            "idempotency_key": "completed-test-key",
            "action_type": "cargo_test",
            "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "result_digest": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
        })],
        pending_actions: vec![json!({
            "idempotency_key": "pending-test-key",
            "action_type": "review",
            "owner_role": "reviewer",
            "preconditions": ["head_sha_matches"]
        })],
        anchor_refs: vec![],
        budgets: BudgetState {
            tool_calls_used: 8,
            tool_calls_remaining: 16,
            exec_actions_used: 3,
            exec_actions_remaining: 7,
        },
        capability_scope: json!({"read": true, "write": false}),
        publication_fence: json!({"enabled": true}),
        policy_ref: PolicyReference {
            policy_id: "test-policy".into(),
            version: "1".into(),
            content_hash: "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into(),
        },
        content_hash: String::new(),
        created_at: utc_now(),
        supersedes: None,
    };

    pack.finalize_hash().expect("finalize pack");
    pack
}

#[test]
fn context_threshold_equal_to_threshold_triggers() {
    let p = policy();
    let decision = evaluate(Some(&p), &observation(8000));

    assert!(decision.triggered);
    assert_eq!(decision.reason.as_deref(), Some("context_budget"));
}

#[test]
fn context_below_threshold_does_not_trigger() {
    let p = policy();
    let decision = evaluate(Some(&p), &observation(7999));

    assert!(!decision.triggered);
    assert!(decision.reason.is_none());
}

#[test]
fn missing_required_state_fields_are_rejected() {
    let mut pack = make_pack(1);

    pack.head_sha.clear();
    assert!(pack.validate().is_err());

    let mut pack = make_pack(1);
    pack.open_findings = None;
    assert!(pack.validate().is_err());

    let mut pack = make_pack(1);
    pack.frozen_spec = None;
    assert!(pack.validate().is_err());

    let mut pack = make_pack(1);
    pack.error_fingerprints = None;
    assert!(pack.validate().is_err());
}

#[tokio::test]
async fn repeated_persistence_is_idempotent() {
    let path = temp_db();
    let store = RotationStore::open(&path).await.expect("open store");
    let pack = make_pack(1);

    let first = store.insert_if_absent(&pack).await.expect("first insert");

    let second = store.insert_if_absent(&pack).await.expect("second insert");

    assert!(first.complete);
    assert!(second.complete);
    assert_eq!(first.state_pack_id, second.state_pack_id);

    let count = store
        .logical_count(&pack.work_item_id)
        .await
        .expect("logical count");

    assert_eq!(count, 1);
    cleanup(&path);
}

#[test]
fn completed_actions_cannot_be_repeated() {
    let pack = make_pack(1);

    assert!(pack.completed_action("completed-test-key"));
    assert!(pack
        .assert_action_not_completed("completed-test-key")
        .is_err());
    assert!(pack.assert_action_not_completed("pending-test-key").is_ok());
}

#[test]
fn sharding_detects_missing_parts_and_reassembles() {
    let pack = make_pack(150);
    let shards = shard_pack(&pack, 8192).expect("shard pack");

    assert!(shards.len() > 1);

    let rebuilt = reassemble(&shards).expect("reassemble");
    assert_eq!(rebuilt.content_hash, pack.content_hash);

    let missing: Vec<_> = shards
        .iter()
        .filter(|shard| shard.part != 1)
        .cloned()
        .collect();

    assert!(reassemble(&missing).is_err());
}

#[test]
fn missing_policy_fails_closed() {
    let observation = observation(10000);
    let decision = evaluate(None, &observation);

    assert!(!decision.triggered);
    assert!(decision.policy_missing);
    assert!(decision
        .observations_missing
        .iter()
        .any(|value| value == "policy_missing"));
}

#[tokio::test]
async fn two_independent_connections_have_one_logical_winner() {
    let path = temp_db();

    let first_store = RotationStore::open(&path).await.expect("first connection");
    let second_store = RotationStore::open(&path).await.expect("second connection");

    let pack = Arc::new(make_pack(20));

    let first_pack = Arc::clone(&pack);
    let second_pack = Arc::clone(&pack);

    let (first, second) = tokio::join!(
        first_store.insert_if_absent(&first_pack),
        second_store.insert_if_absent(&second_pack)
    );

    let first = first.expect("first writer");
    let second = second.expect("second writer");

    assert_eq!(first.state_pack_id, second.state_pack_id);

    let count = first_store
        .logical_count(&pack.work_item_id)
        .await
        .expect("count");

    assert_eq!(count, 1);

    let restored = second_store
        .load_parts(&first.state_pack_id)
        .await
        .expect("load winner");

    assert_eq!(restored.content_hash, pack.content_hash);
    cleanup(&path);
}

#[test]
fn handoff_is_bounded_and_contains_completed_action_keys() {
    let pack = make_pack(1);
    let prompt = render_handoff(&pack).expect("handoff");

    assert!(prompt.len() <= 2048);
    assert!(prompt.contains("completed-test-key"));
    assert!(prompt.contains("Never repeat"));
}
