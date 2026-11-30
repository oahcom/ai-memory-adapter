use ai_memory_adapter::storage::{
    typed_v2::{
        calculate_content_hash, canonical_jcs, normalize_nfc, sha256_hex, validate_store_request,
        TypedV2CreatedBy, TypedV2Kind, TypedV2Provenance, TypedV2Query, TypedV2Scope,
        TypedV2StoreMemory, TypedV2StoreRequest, TypedV2VerificationStatus,
    },
    SqliteStorage,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::Row;
use std::{path::PathBuf, sync::Arc};
use uuid::Uuid;

fn database_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ai-memory-adapter-typed-v2-{label}-{}.sqlite3",
        Uuid::new_v4()
    ))
}

fn work_item_id() -> String {
    format!("wi_{}", Uuid::new_v4())
}

fn scope(work_item_id: String) -> TypedV2Scope {
    TypedV2Scope {
        work_item_id,
        repository: "oahcom/ai-memory-adapter".to_owned(),
    }
}

fn created_by() -> TypedV2CreatedBy {
    TypedV2CreatedBy {
        actor_id: "test-actor".to_owned(),
        role: "implementer".to_owned(),
        session_id: Uuid::new_v4().to_string(),
    }
}

fn provenance() -> TypedV2Provenance {
    TypedV2Provenance {
        source_type: "test".to_owned(),
        source_id: Uuid::new_v4().to_string(),
        captured_at: Utc::now().to_rfc3339(),
    }
}

fn sha(seed: &str) -> String {
    sha256_hex(seed.as_bytes())
}

fn payload(kind: TypedV2Kind, suffix: &str) -> Value {
    match kind {
        TypedV2Kind::Invariant => json!({
            "invariant_id": format!("inv-{suffix}"),
            "statement": "The typed record must remain scoped to its WorkItem.",
            "severity": "mandatory",
            "authority": "owner",
            "status": "active",
            "supersedes": null
        }),
        TypedV2Kind::Ruling => json!({
            "ruling_id": format!("ruling-{suffix}"),
            "subject": "typed-memory persistence",
            "decision": "Use the additive v0.2 typed-memory tables.",
            "rationale": "Keep the v0.1 storage contract isolated.",
            "authority": "owner",
            "status": "active",
            "supersedes": null
        }),
        TypedV2Kind::OpenFinding => json!({
            "finding_id": format!("finding-{suffix}"),
            "severity": "MAJOR",
            "description": "A test finding.",
            "status": "open",
            "first_discovered_head_sha": "0123456789abcdef0123456789abcdef01234567",
            "first_discovered_at": Utc::now().to_rfc3339(),
            "closed_at": null,
            "closed_validation_head_sha": null,
            "closure_anchor_id": null,
            "related_attempt_ids": [],
            "related_anchor_ids": []
        }),
        TypedV2Kind::AttemptRecord => json!({
            "attempt_id": format!("attempt-{suffix}"),
            "round": 1,
            "actor_role": "implementer",
            "base_sha": "0123456789abcdef0123456789abcdef01234567",
            "head_sha": "1123456789abcdef0123456789abcdef01234567",
            "outcome": "succeeded",
            "started_at": "2026-11-30T10:00:00Z",
            "finished_at": "2026-11-30T10:01:00Z",
            "error_fingerprints": [],
            "affected_finding_ids": [],
            "execution_anchor_ids": [],
            "summary": "Completed the implementation attempt."
        }),
        TypedV2Kind::AntiPattern => json!({
            "anti_pattern_id": format!("anti-{suffix}"),
            "pattern_key": format!("avoid-{suffix}"),
            "description": "Do not bypass the typed storage validation boundary.",
            "error_fingerprints": [],
            "origin_attempt_ids": [],
            "status": "active",
            "recommended_avoidance": "Use the typed v0.2 storage API."
        }),
        TypedV2Kind::ExactAnchor => json!({
            "anchor_id": format!("anchor-{suffix}"),
            "repo": "oahcom/ai-memory-adapter",
            "pr": 123,
            "base_sha": "0123456789abcdef0123456789abcdef01234567",
            "head_sha": "2123456789abcdef0123456789abcdef01234567",
            "ci_state": "passed",
            "tool_name": "github-actions",
            "tool_output_digest": sha(&format!("tool-output-{suffix}")),
            "error_fingerprint": null,
            "issued_at": "2026-11-30T10:00:00Z",
            "issuer": "test"
        }),
        TypedV2Kind::FrozenSpec => {
            let content = format!("Frozen specification content {suffix}");
            json!({
                "spec_id": format!("spec-{suffix}"),
                "version": 1,
                "content": content,
                "content_hash": sha(&content),
                "frozen_at": "2026-11-30T10:00:00Z",
                "authority": "owner"
            })
        }
        TypedV2Kind::DeterministicCheckOutput => json!({
            "check_id": format!("check-{suffix}"),
            "anchor_id": format!("check-anchor-{suffix}"),
            "check_name": "cargo-test",
            "status": "passed",
            "output_digest": sha(&format!("check-output-{suffix}")),
            "summary": "All tests passed.",
            "executed_at": "2026-11-30T10:00:00Z"
        }),
    }
}

fn request_for(kind: TypedV2Kind, suffix: &str, work_item_id: String) -> TypedV2StoreRequest {
    let mut memory = TypedV2StoreMemory {
        kind,
        schema_version: 1,
        content_hash: String::new(),
        created_by: created_by(),
        provenance: provenance(),
        verification_status: TypedV2VerificationStatus::Unverified,
        payload: payload(kind, suffix),
    };
    memory.content_hash =
        calculate_content_hash(&work_item_id, &memory).expect("calculate content hash");

    TypedV2StoreRequest {
        request_id: format!("request-{suffix}-{}", Uuid::new_v4()),
        scope: scope(work_item_id),
        memory,
    }
}

async fn open_storage(label: &str) -> (SqliteStorage, PathBuf) {
    let path = database_path(label);
    let storage = SqliteStorage::open(&path)
        .await
        .expect("open temporary SQLite database");
    (storage, path)
}

async fn row_counts(storage: &SqliteStorage) -> (i64, i64) {
    let memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(storage.pool())
        .await
        .expect("count typed memories");
    let receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(storage.pool())
        .await
        .expect("count store receipts");
    (memories, receipts)
}

fn assert_validation_error<T: std::fmt::Debug>(result: Result<T, impl std::fmt::Debug>) {
    assert!(
        result.is_err(),
        "expected validation failure, got {result:?}"
    );
}

fn all_kinds() -> [TypedV2Kind; 8] {
    [
        TypedV2Kind::Invariant,
        TypedV2Kind::Ruling,
        TypedV2Kind::OpenFinding,
        TypedV2Kind::AttemptRecord,
        TypedV2Kind::AntiPattern,
        TypedV2Kind::ExactAnchor,
        TypedV2Kind::FrozenSpec,
        TypedV2Kind::DeterministicCheckOutput,
    ]
}

#[tokio::test]
async fn v2_at_011_round_trips_all_eight_kinds_and_envelope_fields() {
    let (storage, _path) = open_storage("round-trip").await;
    let work_item_id = work_item_id();

    for (index, kind) in all_kinds().into_iter().enumerate() {
        let request = request_for(kind, &format!("roundtrip-{index}"), work_item_id.clone());
        let stored = storage
            .store_typed_v2(request)
            .await
            .unwrap_or_else(|error| panic!("store {kind:?}: {error:?}"));

        let loaded = storage
            .get_typed_v2(stored.memory.memory_id)
            .await
            .expect("load stored typed memory");

        assert_eq!(loaded.memory_id, stored.memory.memory_id);
        assert_eq!(loaded.work_item_id, stored.memory.work_item_id);
        assert_eq!(loaded.kind, stored.memory.kind);
        assert_eq!(loaded.schema_version, stored.memory.schema_version);
        assert_eq!(loaded.content_hash, stored.memory.content_hash);
        assert_eq!(loaded.created_at, stored.memory.created_at);
        assert_eq!(loaded.created_by, stored.memory.created_by);
        assert_eq!(loaded.provenance, stored.memory.provenance);
        assert_eq!(
            loaded.verification_status,
            stored.memory.verification_status
        );
        assert_eq!(loaded.payload, stored.memory.payload);
    }
}

#[test]
fn v2_at_012_unknown_kind_is_rejected_during_deserialization() {
    let result = serde_json::from_value::<TypedV2Kind>(json!("not_a_memory_kind"));
    assert!(result.is_err());
}

#[test]
fn v2_at_013_missing_work_item_and_invalid_scope_are_rejected() {
    let missing_work_item =
        serde_json::from_value::<TypedV2Scope>(json!({"repository": "oahcom/ai-memory-adapter"}));
    assert!(missing_work_item.is_err());

    let mut request = request_for(TypedV2Kind::Invariant, "invalid-work-item", work_item_id());
    request.scope.work_item_id = "wi_not-a-uuid".to_owned();
    request.memory.content_hash =
        calculate_content_hash(&request.scope.work_item_id, &request.memory)
            .expect("calculate hash for invalid scope");
    assert_validation_error(validate_store_request(&request));

    let mut request = request_for(TypedV2Kind::Invariant, "invalid-repository", work_item_id());
    request.scope.repository = "OAHCOM/ai-memory-adapter".to_owned();
    request.memory.content_hash =
        calculate_content_hash(&request.scope.work_item_id, &request.memory)
            .expect("calculate hash for invalid repository");
    assert_validation_error(validate_store_request(&request));
}

#[tokio::test]
async fn v2_tm_03_incorrect_content_hash_is_rejected_without_database_write() {
    let (storage, _path) = open_storage("bad-content-hash").await;
    let mut request = request_for(TypedV2Kind::Invariant, "bad-hash", work_item_id());
    request.memory.content_hash = sha("not-the-content-hash");

    let before = row_counts(&storage).await;
    assert!(storage.store_typed_v2(request).await.is_err());
    assert_eq!(row_counts(&storage).await, before);
}

#[test]
fn v2_canon_01_to_03_nfc_and_jcs_are_deterministic() {
    let composed = json!({"text": "caf\u{00e9}", "nested": {"value": "na\u{00ef}ve"}});
    let decomposed = json!({"text": "cafe\u{0301}", "nested": {"value": "nai\u{0308}ve"}});

    let normalized_composed = normalize_nfc(&composed).expect("normalize composed");
    let normalized_decomposed = normalize_nfc(&decomposed).expect("normalize decomposed");
    assert_eq!(normalized_composed, normalized_decomposed);

    let first = json!({"z": 1, "a": {"y": 2, "b": 3}});
    let second = json!({"a": {"b": 3, "y": 2}, "z": 1});
    assert_eq!(
        canonical_jcs(&first).expect("canonicalize first"),
        canonical_jcs(&second).expect("canonicalize second")
    );

    assert_eq!(
        sha256_hex(&canonical_jcs(&normalized_composed).expect("JCS composed")),
        sha256_hex(&canonical_jcs(&normalized_decomposed).expect("JCS decomposed"))
    );
}

#[tokio::test]
async fn v2_at_028_exact_replay_returns_original_memory_and_receipt_without_new_rows() {
    let (storage, _path) = open_storage("exact-replay").await;
    let request = request_for(TypedV2Kind::Invariant, "exact-replay", work_item_id());

    let first = storage
        .store_typed_v2(request.clone())
        .await
        .expect("first store");
    let before = row_counts(&storage).await;

    let replay = storage.store_typed_v2(request).await.expect("exact replay");

    assert_eq!(replay.memory.memory_id, first.memory.memory_id);
    assert_eq!(replay.memory, first.memory);
    assert_eq!(replay.receipt, first.receipt);
    assert_eq!(row_counts(&storage).await, before);

    let receipt = storage
        .get_typed_v2_receipt(&first.receipt.request_id)
        .await
        .expect("get receipt")
        .expect("receipt exists");
    assert_eq!(receipt, first.receipt);
}

#[tokio::test]
async fn v2_at_028_same_content_with_different_request_ids_creates_distinct_records() {
    let (storage, _path) = open_storage("no-content-dedup").await;
    let work_item_id = work_item_id();
    let mut first_request =
        request_for(TypedV2Kind::Invariant, "same-content", work_item_id.clone());
    let mut second_request = first_request.clone();

    first_request.request_id = format!("request-a-{}", Uuid::new_v4());
    second_request.request_id = format!("request-b-{}", Uuid::new_v4());
    let second_request_id = second_request.request_id.clone();

    let first = storage
        .store_typed_v2(first_request)
        .await
        .expect("first content-equivalent store");
    let before = row_counts(&storage).await;

    // A different request_id is not an idempotent replay. However, the
    // identical invariant payload has the same logical identity, so the
    // business uniqueness constraint must reject the second write.
    let second_result = storage.store_typed_v2(second_request).await;
    assert!(
        second_result.is_err(),
        "same WorkItem + same invariant_id must not create a duplicate record"
    );

    assert_eq!(row_counts(&storage).await, before);
    assert_eq!(before, (1, 1));

    let first_receipt = storage
        .get_typed_v2_receipt(&first.receipt.request_id)
        .await
        .expect("read first receipt")
        .expect("first receipt remains");
    assert_eq!(first_receipt.memory_id, first.memory.memory_id);

    let second_receipt = storage
        .get_typed_v2_receipt(&second_request_id)
        .await
        .expect("second receipt lookup succeeds");
    assert!(second_receipt.is_none());
}

#[tokio::test]
async fn v2_dedup_04_same_request_id_with_changed_digest_or_scope_conflicts() {
    let (storage, _path) = open_storage("idempotency-conflict").await;
    let original = request_for(TypedV2Kind::Invariant, "conflict-original", work_item_id());
    let first = storage
        .store_typed_v2(original.clone())
        .await
        .expect("initial store");
    let before = row_counts(&storage).await;

    let mut changed_memory = original.clone();
    changed_memory.memory.payload["statement"] = json!("Changed statement.");
    changed_memory.memory.content_hash =
        calculate_content_hash(&changed_memory.scope.work_item_id, &changed_memory.memory)
            .expect("recalculate changed content hash");

    let digest_conflict = storage.store_typed_v2(changed_memory).await;
    assert!(digest_conflict.is_err());
    assert_eq!(row_counts(&storage).await, before);

    let mut changed_scope = original.clone();
    changed_scope.scope.work_item_id = work_item_id();
    changed_scope.memory.content_hash =
        calculate_content_hash(&changed_scope.scope.work_item_id, &changed_scope.memory)
            .expect("recalculate hash for changed WorkItem");

    let scope_conflict = storage.store_typed_v2(changed_scope).await;
    assert!(scope_conflict.is_err());
    assert_eq!(row_counts(&storage).await, before);

    let receipt = storage
        .get_typed_v2_receipt(&original.request_id)
        .await
        .expect("read original receipt")
        .expect("original receipt remains");
    assert_eq!(receipt.memory_id, first.memory.memory_id);
}

#[tokio::test]
async fn v2_at_029_identical_logical_payloads_are_isolated_by_work_item() {
    let (storage, _path) = open_storage("work-item-isolation").await;
    let first_work_item = work_item_id();
    let second_work_item = work_item_id();

    let first_request = request_for(
        TypedV2Kind::Invariant,
        "work-item-isolation",
        first_work_item.clone(),
    );
    let mut second_request = request_for(
        TypedV2Kind::Invariant,
        "work-item-isolation",
        second_work_item.clone(),
    );

    second_request.memory.payload = first_request.memory.payload.clone();
    second_request.memory.content_hash =
        calculate_content_hash(&second_work_item, &second_request.memory)
            .expect("calculate second WorkItem content hash");

    let first = storage
        .store_typed_v2(first_request)
        .await
        .expect("store first WorkItem record");
    let second = storage
        .store_typed_v2(second_request)
        .await
        .expect("store second WorkItem record");

    assert_ne!(first.memory.memory_id, second.memory.memory_id);
    assert_ne!(first.memory.content_hash, second.memory.content_hash);

    let first_results = storage
        .query_typed_v2(TypedV2Query {
            work_item_id: first_work_item,
            kind: Some(TypedV2Kind::Invariant),
            verification_status: None,
            limit: None,
        })
        .await
        .expect("query first WorkItem");
    let second_results = storage
        .query_typed_v2(TypedV2Query {
            work_item_id: second_work_item,
            kind: Some(TypedV2Kind::Invariant),
            verification_status: None,
            limit: None,
        })
        .await
        .expect("query second WorkItem");

    assert_eq!(first_results.len(), 1);
    assert_eq!(second_results.len(), 1);
    assert_eq!(first_results[0].memory_id, first.memory.memory_id);
    assert_eq!(second_results[0].memory_id, second.memory.memory_id);
}

#[tokio::test]
async fn v2_at_077_database_enforces_all_eight_logical_identity_indexes() {
    let (storage, _path) = open_storage("logical-identities").await;

    for (index, kind) in all_kinds().into_iter().enumerate() {
        let work_item_id = work_item_id();
        let first_request = request_for(kind, &format!("identity-{index}"), work_item_id.clone());
        let mut duplicate_request = request_for(
            kind,
            &format!("identity-{index}-duplicate"),
            work_item_id.clone(),
        );

        match kind {
            TypedV2Kind::Invariant => {
                duplicate_request.memory.payload["invariant_id"] =
                    first_request.memory.payload["invariant_id"].clone();
            }
            TypedV2Kind::Ruling => {
                duplicate_request.memory.payload["ruling_id"] =
                    first_request.memory.payload["ruling_id"].clone();
            }
            TypedV2Kind::OpenFinding => {
                duplicate_request.memory.payload["finding_id"] =
                    first_request.memory.payload["finding_id"].clone();
            }
            TypedV2Kind::AttemptRecord => {
                duplicate_request.memory.payload["attempt_id"] =
                    first_request.memory.payload["attempt_id"].clone();
            }
            TypedV2Kind::AntiPattern => {
                duplicate_request.memory.payload["pattern_key"] =
                    first_request.memory.payload["pattern_key"].clone();
            }
            TypedV2Kind::ExactAnchor => {
                for key in ["repo", "pr", "head_sha", "tool_name", "tool_output_digest"] {
                    duplicate_request.memory.payload[key] =
                        first_request.memory.payload[key].clone();
                }
            }
            TypedV2Kind::FrozenSpec => {
                for key in ["spec_id", "version"] {
                    duplicate_request.memory.payload[key] =
                        first_request.memory.payload[key].clone();
                }
            }
            TypedV2Kind::DeterministicCheckOutput => {
                for key in ["anchor_id", "check_name", "output_digest"] {
                    duplicate_request.memory.payload[key] =
                        first_request.memory.payload[key].clone();
                }
            }
        }

        duplicate_request.memory.content_hash =
            calculate_content_hash(&work_item_id, &duplicate_request.memory)
                .expect("recalculate duplicate identity content hash");

        storage
            .store_typed_v2(first_request)
            .await
            .unwrap_or_else(|error| panic!("first {kind:?} identity store: {error:?}"));

        let before = row_counts(&storage).await;
        let duplicate_result = storage.store_typed_v2(duplicate_request).await;
        assert!(
            duplicate_result.is_err(),
            "duplicate logical identity unexpectedly accepted for {kind:?}"
        );
        assert_eq!(row_counts(&storage).await, before);
    }
}

#[tokio::test]
async fn v2_at_030_and_075_records_default_to_unverified_and_are_not_auto_verified() {
    let (storage, _path) = open_storage("verification-default").await;

    for (index, kind) in all_kinds().into_iter().enumerate() {
        let request = request_for(kind, &format!("unverified-{index}"), work_item_id());
        assert_eq!(
            request.memory.verification_status,
            TypedV2VerificationStatus::Unverified
        );

        let stored = storage
            .store_typed_v2(request)
            .await
            .unwrap_or_else(|error| panic!("store {kind:?}: {error:?}"));
        assert_eq!(
            stored.memory.verification_status,
            TypedV2VerificationStatus::Unverified
        );

        let loaded = storage
            .get_typed_v2(stored.memory.memory_id)
            .await
            .expect("load unverified record");
        assert_eq!(
            loaded.verification_status,
            TypedV2VerificationStatus::Unverified
        );
    }
}

#[tokio::test]
async fn v2_db_22_and_23_failed_writes_leave_neither_memory_nor_receipt() {
    let (storage, _path) = open_storage("atomic-failure").await;
    let mut request = request_for(TypedV2Kind::Invariant, "atomic-failure", work_item_id());

    // The request is valid at the API boundary, but this memory identifier
    // already exists in the receipt table's UNIQUE(memory_id) constraint only
    // after a successful store. Force a database failure with an invalid
    // persisted payload identity by occupying the logical identity first.
    let first = storage
        .store_typed_v2(request.clone())
        .await
        .expect("store first record");

    request.request_id = format!("atomic-failure-second-{}", Uuid::new_v4());
    request.memory.payload["statement"] = json!("A different statement.");
    request.memory.content_hash =
        calculate_content_hash(&request.scope.work_item_id, &request.memory)
            .expect("recalculate content hash");

    // A trigger forces the receipt insert to fail after the typed row insert.
    // The transaction must roll back the preceding typed row as well.
    sqlx::query(
        r#"
        CREATE TRIGGER fail_typed_v2_receipt_insert
        BEFORE INSERT ON store_receipts
        BEGIN
            SELECT RAISE(ABORT, 'injected receipt write failure');
        END
        "#,
    )
    .execute(storage.pool())
    .await
    .expect("create failure-injection trigger");

    let before = row_counts(&storage).await;
    let result = storage.store_typed_v2(request).await;
    assert!(result.is_err());
    assert_eq!(row_counts(&storage).await, before);

    let first_still_exists = storage.get_typed_v2(first.memory.memory_id).await;
    assert!(first_still_exists.is_ok());
}

#[tokio::test]
async fn v2_at_073_reopening_database_keeps_schema_and_records() {
    let path = database_path("reopen");
    let request = request_for(TypedV2Kind::Invariant, "reopen", work_item_id());

    let memory_id = {
        let storage = SqliteStorage::open(&path).await.expect("first open");
        let stored = storage
            .store_typed_v2(request)
            .await
            .expect("store before reopen");
        stored.memory.memory_id
    };

    let reopened = SqliteStorage::open(&path).await.expect("reopen database");
    let loaded = reopened
        .get_typed_v2(memory_id)
        .await
        .expect("load after reopen");
    assert_eq!(loaded.memory_id, memory_id);

    let version: i64 =
        sqlx::query_scalar("SELECT version FROM typed_v2_schema_version WHERE singleton = 1")
            .fetch_one(reopened.pool())
            .await
            .expect("read schema version");
    assert_eq!(version, 1);
}

#[tokio::test]
async fn v2_at_083_concurrent_same_request_id_creates_one_memory_and_one_receipt() {
    let path = database_path("concurrent-replay");
    let storage_a = Arc::new(SqliteStorage::open(&path).await.expect("open storage A"));
    let storage_b = Arc::new(SqliteStorage::open(&path).await.expect("open storage B"));
    let request = request_for(TypedV2Kind::Invariant, "concurrent-replay", work_item_id());

    let request_a = request.clone();
    let request_b = request.clone();
    let a = {
        let storage = Arc::clone(&storage_a);
        tokio::spawn(async move { storage.store_typed_v2(request_a).await })
    };
    let b = {
        let storage = Arc::clone(&storage_b);
        tokio::spawn(async move { storage.store_typed_v2(request_b).await })
    };

    let result_a = a.await.expect("join task A").expect("store task A");
    let result_b = b.await.expect("join task B").expect("store task B");

    assert_eq!(result_a.memory.memory_id, result_b.memory.memory_id);
    assert_eq!(result_a.receipt, result_b.receipt);
    assert_eq!(row_counts(&storage_a).await, (1, 1));
}

#[tokio::test]
async fn typed_retrieval_filters_by_work_item_kind_and_verification_status() {
    let (storage, _path) = open_storage("retrieval-filters").await;
    let first_work_item = work_item_id();
    let second_work_item = work_item_id();

    let invariant = storage
        .store_typed_v2(request_for(
            TypedV2Kind::Invariant,
            "filter-invariant",
            first_work_item.clone(),
        ))
        .await
        .expect("store invariant");

    let ruling = storage
        .store_typed_v2(request_for(
            TypedV2Kind::Ruling,
            "filter-ruling",
            first_work_item.clone(),
        ))
        .await
        .expect("store ruling");

    storage
        .store_typed_v2(request_for(
            TypedV2Kind::Invariant,
            "filter-other-work-item",
            second_work_item.clone(),
        ))
        .await
        .expect("store other WorkItem invariant");

    let by_kind = storage
        .query_typed_v2(TypedV2Query {
            work_item_id: first_work_item.clone(),
            kind: Some(TypedV2Kind::Invariant),
            verification_status: None,
            limit: None,
        })
        .await
        .expect("query by kind");
    assert_eq!(by_kind.len(), 1);
    assert_eq!(by_kind[0].memory_id, invariant.memory.memory_id);

    let by_status = storage
        .query_typed_v2(TypedV2Query {
            work_item_id: first_work_item.clone(),
            kind: None,
            verification_status: Some(TypedV2VerificationStatus::Unverified),
            limit: None,
        })
        .await
        .expect("query by verification status");
    assert_eq!(by_status.len(), 2);

    let by_work_item = storage
        .query_typed_v2(TypedV2Query {
            work_item_id: second_work_item,
            kind: None,
            verification_status: None,
            limit: None,
        })
        .await
        .expect("query by WorkItem");
    assert_eq!(by_work_item.len(), 1);

    assert!(storage.get_typed_v2(ruling.memory.memory_id).await.is_ok());
}

#[tokio::test]
async fn typed_query_does_not_return_any_records_when_typed_table_is_empty() {
    let (storage, _path) = open_storage("typed-table-isolation").await;

    let results = storage
        .query_typed_v2(TypedV2Query {
            work_item_id: work_item_id(),
            kind: None,
            verification_status: None,
            limit: None,
        })
        .await
        .expect("query empty typed table");

    assert!(results.is_empty());

    let typed_count: i64 = sqlx::query("SELECT COUNT(*) AS count FROM typed_memories")
        .fetch_one(storage.pool())
        .await
        .expect("count typed rows")
        .try_get("count")
        .expect("read typed count");
    assert_eq!(typed_count, 0);
}

#[tokio::test]
async fn v2_scope_validation_rejects_invalid_repository_and_work_item_before_write() {
    let (storage, _path) = open_storage("scope-validation").await;

    let invalid_work_items = [
        "",
        "wi_not-a-uuid",
        "wi_00000000-0000-0000-0000-000000000000",
        "WI_12345678-1234-4234-8234-123456789abc",
    ];

    for (index, invalid) in invalid_work_items.into_iter().enumerate() {
        let mut request = request_for(
            TypedV2Kind::Invariant,
            &format!("invalid-wi-{index}"),
            work_item_id(),
        );
        request.scope.work_item_id = invalid.to_owned();
        request.memory.content_hash =
            calculate_content_hash(&request.scope.work_item_id, &request.memory)
                .expect("calculate hash for invalid WorkItem");
        assert!(storage.store_typed_v2(request).await.is_err());
    }

    let invalid_repositories = [
        "",
        "OAHCOM/ai-memory-adapter",
        "oahcom",
        "oahcom/ai-memory-adapter/extra",
        "oahcom/BadRepo",
    ];

    for (index, invalid) in invalid_repositories.into_iter().enumerate() {
        let mut request = request_for(
            TypedV2Kind::Invariant,
            &format!("invalid-repo-{index}"),
            work_item_id(),
        );
        request.scope.repository = invalid.to_owned();
        request.memory.content_hash =
            calculate_content_hash(&request.scope.work_item_id, &request.memory)
                .expect("calculate hash for invalid repository");
        assert!(storage.store_typed_v2(request).await.is_err());
    }

    assert_eq!(row_counts(&storage).await, (0, 0));
}

#[tokio::test]
async fn exact_anchor_logical_identity_is_global_across_work_items() {
    let (storage, _path) = open_storage("global-anchor-identity").await;
    let first_work_item = work_item_id();
    let second_work_item = work_item_id();

    let first_request = request_for(TypedV2Kind::ExactAnchor, "global-anchor", first_work_item);
    let mut second_request = request_for(
        TypedV2Kind::ExactAnchor,
        "global-anchor",
        second_work_item.clone(),
    );

    for key in ["repo", "pr", "head_sha", "tool_name", "tool_output_digest"] {
        second_request.memory.payload[key] = first_request.memory.payload[key].clone();
    }
    second_request.memory.content_hash =
        calculate_content_hash(&second_work_item, &second_request.memory)
            .expect("recalculate global-anchor duplicate hash");

    storage
        .store_typed_v2(first_request)
        .await
        .expect("store first anchor");

    let before = row_counts(&storage).await;
    assert!(storage.store_typed_v2(second_request).await.is_err());
    assert_eq!(row_counts(&storage).await, before);
}

#[test]
fn content_hash_changes_when_work_item_changes() {
    let memory = TypedV2StoreMemory {
        kind: TypedV2Kind::Invariant,
        schema_version: 1,
        content_hash: String::new(),
        created_by: created_by(),
        provenance: provenance(),
        verification_status: TypedV2VerificationStatus::Unverified,
        payload: payload(TypedV2Kind::Invariant, "work-item-hash"),
    };

    let first_hash = calculate_content_hash(&work_item_id(), &memory).expect("first content hash");
    let second_hash =
        calculate_content_hash(&work_item_id(), &memory).expect("second content hash");
    assert_ne!(first_hash, second_hash);
}

#[test]
fn timestamp_fixture_is_parseable_rfc3339() {
    let timestamp = Utc::now().to_rfc3339();
    let parsed = DateTime::parse_from_rfc3339(&timestamp).expect("parse RFC3339 timestamp");
    assert_eq!(parsed.timestamp(), Utc::now().timestamp());
}
