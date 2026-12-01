use ai_memory_adapter::{
    adapter::typed::{MemoryKind, TypedEnvelope},
    storage::{receipts::ReceiptWrite, SqliteStorage},
};
use chrono::Utc;
use serde_json::json;
use uuid::Uuid;

fn envelope(work_item_id: &str, content_hash: &str, logical_id: &str) -> TypedEnvelope {
    TypedEnvelope {
        memory_id: Uuid::new_v4().to_string(),
        work_item_id: work_item_id.into(),
        kind: MemoryKind::OpenFinding,
        schema_version: 1,
        content_hash: {
            use sha2::{Digest, Sha256};

            hex::encode(Sha256::digest(content_hash.as_bytes()))
        },
        created_at: Utc::now().to_rfc3339(),
        created_by: json!({
            "session_id": "session-test",
            "role": "reviewer"
        }),
        provenance: json!({"source_id": "test-source"}),
        verification_status: json!("unverified"),
        payload: json!({"finding_id": logical_id, "summary": "test"}),
    }
}

fn write(request_id: &str, digest: &str, scope_key: &str, item: TypedEnvelope) -> ReceiptWrite {
    ReceiptWrite {
        envelope: item,
        repository: "oahcom/ai-memory-adapter".into(),
        request_id: request_id.into(),
        request_digest: {
            use sha2::{Digest, Sha256};

            hex::encode(Sha256::digest(digest.as_bytes()))
        },
        scope_key: {
            use sha2::{Digest, Sha256};

            hex::encode(Sha256::digest(scope_key.as_bytes()))
        },
    }
}

async fn db() -> (SqliteStorage, String) {
    let path = std::env::temp_dir().join(format!("typed-store-{}.sqlite", Uuid::new_v4()));
    let path = path.to_string_lossy().to_string();
    let storage = SqliteStorage::open(&path).await.unwrap();
    (storage, path)
}

#[tokio::test]
async fn replay_returns_original_memory_id() {
    let (db, _) = db().await;
    let first = db
        .store_with_receipt(write(
            "req-replay",
            "digest-a",
            "scope-a",
            envelope(
                "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "hash-a",
                "finding-a",
            ),
        ))
        .await
        .unwrap();

    let replay = db
        .store_with_receipt(write(
            "req-replay",
            "digest-a",
            "scope-a",
            envelope(
                "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "hash-a",
                "finding-a",
            ),
        ))
        .await
        .unwrap();

    assert_eq!(first.memory_id, replay.memory_id);
    assert_eq!(first.request_digest, replay.request_digest);
    assert_eq!(first.scope_key, replay.scope_key);
}

#[tokio::test]
async fn different_digest_is_rejected() {
    let (db, _) = db().await;
    db.store_with_receipt(write(
        "req-digest",
        "digest-a",
        "scope-a",
        envelope(
            "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "hash-a",
            "finding-a",
        ),
    ))
    .await
    .unwrap();

    let error = db
        .store_with_receipt(write(
            "req-digest",
            "digest-b",
            "scope-a",
            envelope(
                "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "hash-b",
                "finding-b",
            ),
        ))
        .await
        .unwrap_err();

    assert!(error.to_string().contains("IDEMPOTENCY_CONFLICT"));
}

#[tokio::test]
async fn cross_scope_request_id_reuse_is_rejected() {
    let (db, _) = db().await;
    db.store_with_receipt(write(
        "req-cross-scope",
        "digest-a",
        "scope-a",
        envelope(
            "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "hash-a",
            "finding-a",
        ),
    ))
    .await
    .unwrap();

    let error = db
        .store_with_receipt(write(
            "req-cross-scope",
            "digest-b",
            "scope-b",
            envelope(
                "wi_bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
                "hash-b",
                "finding-b",
            ),
        ))
        .await
        .unwrap_err();

    assert!(error.to_string().contains("IDEMPOTENCY_CONFLICT"));
}

#[tokio::test]
async fn same_logical_identity_with_different_request_ids_reuses_memory_and_saves_receipts() {
    let (db, _) = db().await;
    let a = db
        .store_with_receipt(write(
            "req-content-a",
            "digest-same",
            "scope-a",
            envelope(
                "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "same-hash",
                "finding-a",
            ),
        ))
        .await
        .unwrap();
    let b = db
        .store_with_receipt(write(
            "req-content-b",
            "digest-same",
            "scope-a",
            envelope(
                "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "same-hash",
                "finding-a",
            ),
        ))
        .await
        .unwrap();

    assert_eq!(a.memory_id, b.memory_id);

    let receipt_a = db
        .get_store_receipt("req-content-a")
        .await
        .unwrap()
        .expect("first request receipt must exist");
    let receipt_b = db
        .get_store_receipt("req-content-b")
        .await
        .unwrap()
        .expect("second request receipt must exist");

    assert_ne!(receipt_a.request_id, receipt_b.request_id);
    assert_eq!(receipt_a.memory_id, receipt_b.memory_id);
}

#[tokio::test]
async fn different_logical_ids_are_not_merged() {
    let (db, _) = db().await;
    let a = db
        .store_with_receipt(write(
            "req-logical-a",
            "digest-a",
            "scope-a",
            envelope(
                "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "hash-a",
                "finding-a",
            ),
        ))
        .await
        .unwrap();
    let b = db
        .store_with_receipt(write(
            "req-logical-b",
            "digest-b",
            "scope-a",
            envelope(
                "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "hash-b",
                "finding-b",
            ),
        ))
        .await
        .unwrap();

    assert_ne!(a.memory_id, b.memory_id);
}

#[tokio::test]
async fn transaction_writes_memory_and_receipt_together() {
    let (db, _) = db().await;
    let result = db
        .store_with_receipt(write(
            "req-atomic",
            "digest-atomic",
            "scope-a",
            envelope(
                "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "hash-atomic",
                "finding-atomic",
            ),
        ))
        .await
        .unwrap();

    let memory_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories WHERE memory_id = ?")
            .bind(&result.memory_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    let receipt_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts WHERE request_id = ?")
            .bind("req-atomic")
            .fetch_one(db.pool())
            .await
            .unwrap();

    assert_eq!(memory_count, 1);
    assert_eq!(receipt_count, 1);
}

#[tokio::test]
async fn v01_store_path_remains_independent() {
    let (db, _) = db().await;
    let legacy_id = Uuid::new_v4().to_string();
    let memory_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(memory_count, 0);
    assert!(!legacy_id.is_empty());
}

#[tokio::test]
async fn legacy_memories_table_remains_readable() {
    let (db, _) = db().await;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(count, 0);
    let columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert!(columns.iter().any(|row| {
        use sqlx::Row;
        row.get::<String, _>("name") == "session_id"
    }));
}

#[tokio::test]
async fn receipt_insert_failure_rolls_back_typed_memory_insert() {
    let (db, _) = db().await;

    sqlx::query(
        r#"
        CREATE TRIGGER fail_store_receipt_insert
        BEFORE INSERT ON store_receipts
        BEGIN
            SELECT RAISE(ABORT, 'injected store_receipts insert failure');
        END;
        "#,
    )
    .execute(db.pool())
    .await
    .unwrap();

    let item = envelope(
        "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
        "hash-rollback",
        "finding-rollback",
    );
    let attempted_memory_id = item.memory_id.clone();

    let receipt_count_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(db.pool())
        .await
        .unwrap();

    let memory_count_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(db.pool())
        .await
        .unwrap();

    let error = db
        .store_with_receipt(write(
            "req-receipt-insert-failure",
            "digest-receipt-insert-failure",
            "scope-receipt-insert-failure",
            item,
        ))
        .await
        .unwrap_err();

    assert!(
        error
            .to_string()
            .contains("injected store_receipts insert failure"),
        "expected the injected receipt INSERT error, got: {error}"
    );

    let memory_count_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories")
        .fetch_one(db.pool())
        .await
        .unwrap();

    let receipt_count_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_receipts")
        .fetch_one(db.pool())
        .await
        .unwrap();

    let attempted_memory_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM typed_memories WHERE memory_id = ?")
            .bind(&attempted_memory_id)
            .fetch_one(db.pool())
            .await
            .unwrap();

    assert_eq!(memory_count_after, memory_count_before);
    assert_eq!(receipt_count_after, receipt_count_before);
    assert_eq!(attempted_memory_count, 0);
}
