use super::*;
use serde_json::json;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::{
    fs,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_DB: AtomicU64 = AtomicU64::new(0);

pub(super) async fn store() -> (StructuredMemoryStore, std::path::PathBuf) {
    let id = NEXT_DB.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "ai-memory-structured-{}-{id}.sqlite",
        std::process::id()
    ));
    let storage = SqliteStorage::open(&path).await.unwrap();
    (StructuredMemoryStore::new(storage), path)
}

pub(super) fn execution(id: &str, metadata: Value, kind: MemoryTypeData) -> EngineeringMemory {
    let severity = match kind.memory_type() {
        MemoryType::Blocker | MemoryType::Finding => Some("major".to_owned()),
        _ => None,
    };

    EngineeringMemory {
        memory_id: id.into(),
        work_item_id: "WI-TEST".into(),
        schema_version: 1,
        content: format!("record {id}"),
        status: match kind.memory_type() {
            MemoryType::Attempt => "started",
            MemoryType::AntiPattern | MemoryType::Invariant | MemoryType::Ruling => "active",
            MemoryType::Anchor => "current",
            MemoryType::Blocker | MemoryType::Finding => "open",
        }
        .into(),
        severity,
        source_type: SourceType::ExecutionResult,
        source_id: format!("run-{id}"),
        author_role: AuthorRole::Implementer,
        captured_at: "2026-11-30T00:00:00Z".into(),
        supersedes: None,
        metadata,
        data: kind,
    }
}

pub(super) fn finding() -> MemoryTypeData {
    MemoryTypeData::Finding {
        finding_code: "F-TEST".into(),
        related_anchors: vec![],
        resolution: None,
        resolved_by: None,
        resolved_at: None,
        rejection_evidence: None,
    }
}

pub(super) fn elevated_provenance_memory(
    id: &str,
    trust: EvidenceTrustClass,
    role: AuthorRole,
) -> EngineeringMemory {
    let mut memory = execution(id, json!({}), finding());
    let node = ProvenanceNode {
        provenance_node_id: format!("node-{id}"),
        object_id: memory.memory_id.clone(),
        content_digest: ContentDigest {
            algorithm: "SHA-256".into(),
            value: hex::encode(sha2::Sha256::digest(memory.content.as_bytes())),
        },
        producer_identity: "test-principal".into(),
        producer_role: role.as_str().into(),
        created_at: "2026-12-01T00:00:00Z".into(),
        transformation_id: "source".into(),
        transformation_version: "1".into(),
        source_node_ids: vec![],
        source_node_digests: BTreeMap::new(),
        authorship_events: vec![],
        signature_or_attestation_refs: vec!["test-capability".into()],
        confidentiality_labels: vec![ConfidentialityLabel::public()],
        evidence_trust_class: trust,
    };
    let digest = node.canonical_digest().unwrap();
    memory.metadata = json!({
        "provenance_node": node,
        "provenance_node_digest": digest
    });
    memory
}

#[tokio::test]
async fn ordinary_worker_and_system_writes_cannot_elevate_provenance_trust() {
    let (store, path) = store().await;
    for role in [AuthorRole::Implementer, AuthorRole::System] {
        for trust in [
            EvidenceTrustClass::Frozen,
            EvidenceTrustClass::IndependentlyVerified,
        ] {
            let id = format!("elevated-{role:?}-{trust:?}");
            let error = store
                .insert(
                    elevated_provenance_memory(&id, trust, role),
                    &StructuredPrincipal::test_verified(role),
                )
                .await
                .expect_err("unattested trust elevation must fail closed");
            assert!(error
                .to_string()
                .contains("PROVENANCE_TRUST_ELEVATION_UNVERIFIED"));
        }
    }
    drop(store);
    let _ = fs::remove_file(path);
}

async fn assert_no_content_hash_unique_index(pool: &sqlx::SqlitePool, table: &str) {
    assert!(
        matches!(
            table,
            "engineering_memories" | "engineering_memory_receipts"
        ),
        "unexpected table name: {table}"
    );

    let indexes = sqlx::query(&format!("PRAGMA index_list('{table}')"))
        .fetch_all(pool)
        .await
        .unwrap();

    for index in indexes {
        let unique: i64 = index.try_get("unique").unwrap();
        if unique != 1 {
            continue;
        }

        let index_name: String = index.try_get("name").unwrap();
        let quoted = index_name.replace('"', "\"\"");
        let members = sqlx::query(&format!("PRAGMA index_info(\"{quoted}\")"))
            .fetch_all(pool)
            .await
            .unwrap();

        let columns: Vec<Option<String>> = members
            .iter()
            .map(|row| row.try_get::<Option<String>, _>("name").unwrap())
            .collect();

        assert_ne!(
            columns,
            vec![
                Some("work_item_id".to_owned()),
                Some("content_hash".to_owned()),
            ],
            "{table} still has UNIQUE(work_item_id, content_hash)"
        );
    }
}

#[tokio::test]
async fn v2_dedup_05_same_work_item_same_content_hash_distinct_memory_ids_are_retained() {
    let (store, path) = store().await;
    let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);

    let first = execution(
        "same-business-record",
        json!({"session_id": "test-session"}),
        finding(),
    );
    let mut second = first.clone();

    // memory_id and captured_at are excluded from content_hash.
    // Change only memory_id so both records have the same canonical hash.
    second.memory_id = "different-memory-id".into();

    let first_hash = first.content_hash().unwrap();
    let second_hash = second.content_hash().unwrap();

    assert_eq!(first.work_item_id, second.work_item_id);
    assert_ne!(first.memory_id, second.memory_id);
    assert_eq!(first_hash, second_hash);

    assert!(
        store.insert(first, &principal).await.unwrap(),
        "the first memory must be inserted"
    );
    assert!(
        store.insert(second, &principal).await.unwrap(),
        "a different memory_id must be inserted even when the content hash matches"
    );

    let rows = store
        .load_for_role("WI-TEST", AuthorRole::Implementer, &principal)
        .await
        .unwrap();

    assert_eq!(rows.len(), 2);

    let first_row = rows
        .iter()
        .find(|row| row.stored.memory.memory_id == "same-business-record")
        .expect("first memory must be retrievable");

    let second_row = rows
        .iter()
        .find(|row| row.stored.memory.memory_id == "different-memory-id")
        .expect("second memory must be retrievable");

    assert_eq!(
        first_row.stored.content_hash,
        second_row.stored.content_hash
    );
    assert_eq!(first_row.stored.content_hash, first_hash);

    // B07 must not collapse the same content hash when provenance identity differs.
    let provenance_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM engineering_provenance_nodes
         WHERE object_id IN ('same-business-record', 'different-memory-id')",
    )
    .fetch_one(store.storage.pool())
    .await
    .unwrap();
    assert_eq!(provenance_rows, 2);
    let distinct_provenance_ids: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT provenance_node_id) FROM engineering_provenance_nodes
         WHERE object_id IN ('same-business-record', 'different-memory-id')",
    )
    .fetch_one(store.storage.pool())
    .await
    .unwrap();
    assert_eq!(distinct_provenance_ids, 2);

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn v2_dedup_01_legacy_tables_have_no_content_hash_unique_index() {
    let (store, path) = store().await;

    assert_no_content_hash_unique_index(store.storage.pool(), "engineering_memories").await;

    assert_no_content_hash_unique_index(store.storage.pool(), "engineering_memory_receipts").await;

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn v2_dedup_01_migration_preserves_legacy_rows() {
    let id = NEXT_DB.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "ai-memory-structured-legacy-dedup-{}-{id}.sqlite",
        std::process::id()
    ));

    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);

    let legacy_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();

    // Construct the historical schema, including both forbidden UNIQUE
    // constraints and the original receipt-to-memory foreign key.
    sqlx::query(
        "CREATE TABLE engineering_memories (
            memory_id TEXT PRIMARY KEY NOT NULL,
            work_item_id TEXT NOT NULL,
            memory_type TEXT NOT NULL,
            schema_version INTEGER NOT NULL,
            content TEXT NOT NULL,
            status TEXT NOT NULL,
            source_type TEXT NOT NULL,
            source_id TEXT NOT NULL,
            author_role TEXT NOT NULL,
            captured_at TEXT NOT NULL,
            content_hash TEXT NOT NULL,
            supersedes TEXT,
            type_data_json TEXT NOT NULL,
            metadata_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            CHECK (
                memory_type IN (
                    'blocker',
                    'finding',
                    'invariant',
                    'ruling',
                    'attempt',
                    'anti_pattern',
                    'anchor'
                )
            ),
            UNIQUE(work_item_id, content_hash)
        )",
    )
    .execute(&legacy_pool)
    .await
    .unwrap();

    sqlx::query(
        "CREATE TABLE engineering_memory_receipts (
            receipt_id TEXT PRIMARY KEY NOT NULL,
            work_item_id TEXT NOT NULL,
            memory_id TEXT NOT NULL,
            content_hash TEXT NOT NULL,
            write_status TEXT NOT NULL,
            created_at TEXT NOT NULL,
            UNIQUE(work_item_id, content_hash),
            FOREIGN KEY(memory_id)
                REFERENCES engineering_memories(memory_id)
        )",
    )
    .execute(&legacy_pool)
    .await
    .unwrap();

    for n in 1..=2 {
        let memory_id = format!("legacy-memory-{n}");
        let work_item_id = "WI-LEGACY";
        let content_hash = format!("legacy-hash-{n}");

        sqlx::query(
            "INSERT INTO engineering_memories (
                memory_id,
                work_item_id,
                memory_type,
                schema_version,
                content,
                status,
                source_type,
                source_id,
                author_role,
                captured_at,
                content_hash,
                supersedes,
                type_data_json,
                metadata_json,
                created_at
             ) VALUES (?, ?, 'finding', 1, ?, 'open',
                       'execution_result', ?, 'implementer',
                       '2026-11-30T00:00:00Z', ?, NULL, '{}', '{}',
                       '2026-11-30T00:00:00Z')",
        )
        .bind(&memory_id)
        .bind(work_item_id)
        .bind(format!("legacy content {n}"))
        .bind(format!("legacy-source-{n}"))
        .bind(&content_hash)
        .execute(&legacy_pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO engineering_memory_receipts (
                receipt_id,
                work_item_id,
                memory_id,
                content_hash,
                write_status,
                created_at
             ) VALUES (?, ?, ?, ?, 'stored', '2026-11-30T00:00:00Z')",
        )
        .bind(format!("legacy-receipt-{n}"))
        .bind(work_item_id)
        .bind(&memory_id)
        .bind(&content_hash)
        .execute(&legacy_pool)
        .await
        .unwrap();
    }

    let memories_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(&legacy_pool)
        .await
        .unwrap();

    let receipts_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
            .fetch_one(&legacy_pool)
            .await
            .unwrap();

    assert_eq!(memories_before, 2);
    assert_eq!(receipts_before, 2);

    legacy_pool.close().await;

    // Opening the old database invokes initialize_schema and runs the
    // in-transaction rebuild.
    let storage = SqliteStorage::open(&path).await.unwrap();

    let memories_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();

    let receipts_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
            .fetch_one(storage.pool())
            .await
            .unwrap();

    assert_eq!(memories_after, memories_before);
    assert_eq!(receipts_after, receipts_before);

    assert_no_content_hash_unique_index(storage.pool(), "engineering_memories").await;

    assert_no_content_hash_unique_index(storage.pool(), "engineering_memory_receipts").await;

    let foreign_key_violations = sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(storage.pool())
        .await
        .unwrap();

    assert!(
        foreign_key_violations.is_empty(),
        "migration must preserve receipt foreign keys"
    );

    // Check the migrated rows are still addressable by their original IDs.
    let retained_parent_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM engineering_memories
         WHERE memory_id IN ('legacy-memory-1', 'legacy-memory-2')",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();

    let retained_receipt_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM engineering_memory_receipts
         WHERE receipt_id IN ('legacy-receipt-1', 'legacy-receipt-2')",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert_eq!(retained_parent_rows, 2);
    assert_eq!(retained_receipt_rows, 2);

    drop(storage);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn reviewer_excludes_unverified_execution_but_other_roles_see_it() {
    let (store, path) = store().await;
    let memory = execution(
        "unverified",
        json!({"session_id": "test-session"}),
        finding(),
    );

    assert!(store
        .insert(
            memory,
            &StructuredPrincipal::test_verified(AuthorRole::Implementer),
        )
        .await
        .unwrap());

    for role in [AuthorRole::Implementer, AuthorRole::Coordinator] {
        let rows = store
            .load_for_role("WI-TEST", role, &StructuredPrincipal::test_verified(role))
            .await
            .unwrap();

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].verification_state, "unverified");
    }

    let reviewer = store
        .load_for_role(
            "WI-TEST",
            AuthorRole::Reviewer,
            &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
        )
        .await
        .unwrap();

    assert!(reviewer.is_empty());
    drop(store);
    let _ = fs::remove_file(path);
}
