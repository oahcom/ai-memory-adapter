use super::*;
use crate::adapter::MemoryEntry;
use crate::test_support::SchemaMigrationHooks;
use chrono::Utc;
use std::sync::Arc;
use uuid::Uuid;

#[test]
fn is_sqlite_busy_code_accepts_primary_and_extended_busy() {
    for code in ["5", "261", "517"] {
        assert!(
            is_sqlite_busy_code(Some(code)),
            "SQLite BUSY result code {code} must be retried"
        );
    }
}

#[test]
fn is_sqlite_busy_code_rejects_negative_garbage_and_locked() {
    // -251 masks to 5 and -250 to 6 under `& 0xff`; neither is a result code.
    for code in [
        "-1",
        "-251",
        "-250",
        "6",
        "262",
        "1",
        "11",
        "not-a-code",
        "",
    ] {
        assert!(
            !is_sqlite_busy_code(Some(code)),
            "SQLite result code {code:?} must not be retried"
        );
    }
    assert!(!is_sqlite_busy_code(None));
}

fn test_entry(session: &str, content: &str) -> MemoryEntry {
    use chrono::Utc;
    let now = Utc::now();
    MemoryEntry {
        id: uuid::Uuid::new_v4(),
        session_id: session.into(),
        work_item_id: None,
        content: content.into(),
        embedding: Some(vec![0.1, 0.2, 0.3]),
        metadata: serde_json::json!({"source": "unit-test", "confidentiality_level": "public"}),
        created_at: now,
        access_count: 0,
        last_accessed: now,
    }
}

fn canonical_test_digest() -> String {
    "a".repeat(64)
}

async fn table_count(storage: &SqliteStorage, table: &str) -> i64 {
    match table {
        "memories" => sqlx::query_scalar("SELECT COUNT(*) FROM memories")
            .fetch_one(storage.pool())
            .await
            .unwrap(),
        "memory_idempotency" => sqlx::query_scalar("SELECT COUNT(*) FROM memory_idempotency")
            .fetch_one(storage.pool())
            .await
            .unwrap(),
        _ => panic!("unexpected table"),
    }
}

#[tokio::test]
async fn idempotent_store_replays_original_memory_id() {
    let (storage, path) = open_test_db("receipt-replay").await;

    let digest = canonical_test_digest();
    let mut entry = test_entry("session-a", "durable memory");
    entry.work_item_id = Some("work-a".into());

    let original_id = storage
        .store_idempotent(entry.clone(), "stable-request", &digest)
        .await
        .unwrap();

    let replay_id = storage
        .store_idempotent(entry, "stable-request", &digest)
        .await
        .unwrap();

    assert_eq!(original_id, replay_id);
    assert_eq!(table_count(&storage, "memories").await, 1);
    assert_eq!(table_count(&storage, "memory_idempotency").await, 1);

    drop(storage);

    let reopened = SqliteStorage::open(&path).await.unwrap();
    let mut replay_entry = test_entry("session-a", "durable memory");
    replay_entry.work_item_id = Some("work-a".into());

    let reopened_id = reopened
        .store_idempotent(replay_entry, "stable-request", &digest)
        .await
        .unwrap();

    assert_eq!(original_id, reopened_id);
    assert_eq!(table_count(&reopened, "memories").await, 1);
    assert_eq!(table_count(&reopened, "memory_idempotency").await, 1);

    drop(reopened);
    remove_db_files(&path);
}

#[tokio::test]
async fn idempotent_store_rejects_binding_conflicts_without_writes() {
    let (storage, path) = open_test_db("receipt-conflict").await;

    let digest = canonical_test_digest();

    let mut original = test_entry("session-a", "original");
    original.work_item_id = Some("work-a".into());

    let original_id = storage
        .store_idempotent(original, "stable-request", &digest)
        .await
        .unwrap();

    let mut conflicting = test_entry("session-a", "different");
    conflicting.work_item_id = Some("work-a".into());

    let result = storage
        .store_idempotent(conflicting, "stable-request", &"b".repeat(64))
        .await;

    assert!(matches!(
        result,
        Err(AdapterError::Validation(message))
            if message == "IDEMPOTENCY_CONFLICT"
    ));

    let mut different_scope = test_entry("session-b", "original");
    different_scope.work_item_id = Some("work-a".into());

    let scope_result = storage
        .store_idempotent(different_scope, "stable-request", &digest)
        .await;

    assert!(matches!(
        scope_result,
        Err(AdapterError::Validation(message))
            if message == "IDEMPOTENCY_CONFLICT"
    ));

    assert_eq!(table_count(&storage, "memories").await, 1);
    assert_eq!(table_count(&storage, "memory_idempotency").await, 1);

    let original_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE id = ?")
        .bind(original_id.to_string())
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert_eq!(original_exists, 1);

    drop(storage);
    remove_db_files(&path);
}

#[tokio::test]
async fn receipt_insert_failure_rolls_back_memory_insert() {
    let (storage, path) = open_test_db("receipt-atomicity").await;

    sqlx::query(
        "CREATE TRIGGER reject_receipt_insert
             BEFORE INSERT ON memory_idempotency
             BEGIN
                 SELECT RAISE(ABORT, 'injected receipt failure');
             END",
    )
    .execute(storage.pool())
    .await
    .unwrap();

    let mut entry = test_entry("session-a", "atomicity probe");
    entry.work_item_id = Some("work-a".into());

    let result = storage
        .store_idempotent(entry, "atomic-request", &canonical_test_digest())
        .await;

    assert!(result.is_err());

    assert_eq!(table_count(&storage, "memories").await, 0);
    assert_eq!(table_count(&storage, "memory_idempotency").await, 0);

    drop(storage);
    remove_db_files(&path);
}

#[tokio::test]
async fn historical_noncanonical_digest_fails_closed() {
    let (storage, path) = open_test_db("receipt-legacy-digest").await;

    let mut entry = test_entry("session-a", "legacy receipt");
    entry.work_item_id = Some("work-a".into());

    let digest = canonical_test_digest();

    let original_id = storage
        .store_idempotent(entry.clone(), "legacy-request", &digest)
        .await
        .unwrap();

    sqlx::query(
        "UPDATE memory_idempotency
             SET payload_digest = ?
             WHERE request_id = ?",
    )
    .bind("sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    .bind("legacy-request")
    .execute(storage.pool())
    .await
    .unwrap();

    let result = storage
        .store_idempotent(entry, "legacy-request", &digest)
        .await;

    assert!(matches!(
        result,
        Err(AdapterError::Validation(message))
            if message == "IDEMPOTENCY_CONFLICT"
    ));

    assert_eq!(table_count(&storage, "memories").await, 1);
    assert_eq!(table_count(&storage, "memory_idempotency").await, 1);

    let persisted_id: String = sqlx::query_scalar(
        "SELECT memory_id FROM memory_idempotency
             WHERE request_id = ?",
    )
    .bind("legacy-request")
    .fetch_one(storage.pool())
    .await
    .unwrap();

    assert_eq!(Uuid::parse_str(&persisted_id).unwrap(), original_id);

    drop(storage);
    remove_db_files(&path);
}

#[tokio::test]
async fn noncanonical_new_digest_is_rejected() {
    let (storage, path) = open_test_db("receipt-invalid-digest").await;

    let mut entry = test_entry("session-a", "invalid digest");
    entry.work_item_id = Some("work-a".into());

    for invalid in [
        "",
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "aaaaaaaa",
    ] {
        let result = storage
            .store_idempotent(entry.clone(), "invalid-digest-request", invalid)
            .await;

        assert!(result.is_err(), "digest must be rejected: {invalid}");
    }

    assert_eq!(table_count(&storage, "memories").await, 0);
    assert_eq!(table_count(&storage, "memory_idempotency").await, 0);

    drop(storage);
    remove_db_files(&path);
}

async fn open_test_db(name: &str) -> (SqliteStorage, std::path::PathBuf) {
    let path = std::env::temp_dir().join(format!("unit-test-{}-{}.db", name, Uuid::new_v4()));
    let storage = SqliteStorage::open(&path).await.unwrap();
    (storage, path)
}

/// B2-STAGE-2: every adapter write persists the hash of the stored bytes.
#[tokio::test]
async fn store_fills_content_hash_from_persisted_content() {
    let (storage, path) = open_test_db("store-hash").await;
    let mut entry = test_entry("hash-session", "  中文 content \n second line  ");
    entry.work_item_id = Some("wi-hash".into());
    let id = entry.id.to_string();
    let content = entry.content.clone();
    storage.store(entry).await.unwrap();

    let stored: (String, String) =
        sqlx::query_as("SELECT content, content_hash FROM memories WHERE id = ?")
            .bind(&id)
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(stored.0, content, "content must be persisted verbatim");
    assert_eq!(
        stored.1,
        crate::storage::content_hash::content_hash(&content)
    );

    // Content equality is not record identity: the same content in the same
    // work item is stored as its own record with its own id, and the audit
    // reports the pair as one duplicate group without failing.
    let mut twin = test_entry("hash-session", &content);
    twin.work_item_id = Some("wi-hash".into());
    let twin_id = storage.store(twin).await.unwrap();
    assert_ne!(
        twin_id.to_string(),
        id,
        "a distinct record id must be returned, not the existing one"
    );

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(rows, 2, "both records must be stored");

    let report = crate::storage::content_hash::audit(storage.pool())
        .await
        .unwrap();
    assert_eq!(report.duplicate_groups, 1);
    assert!(
        report.is_clean(),
        "duplicate hash groups are not an integrity failure: {report:?}"
    );

    drop(storage);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", path.display(), suffix));
    }
}

/// Verify MAX_QUERY_CANDIDATES=1000 hard cap at the SQL fetch boundary.
/// Uses the storage-scoped query candidate count observation.
#[tokio::test]
async fn query_max_candidate_limit_1000_is_enforced() {
    let (storage, _path) = open_test_db("max-cand").await;
    let session = "max-candidate";

    for i in 0..1500 {
        let e = test_entry(
            session,
            &format!("unique special keyword item number {}", i),
        );
        storage.store(e).await.unwrap();
    }

    // limit=200 -> candidate_limit = clamp(2000, 100, 1000) = 1000
    let q = Query {
        text: "special keyword".into(),
        session_id: Some(session.into()),
        work_item_id: None,
        limit: 200,
        threshold: 0.0,
    };
    let results = storage.query(&q).await.unwrap();
    assert!(results.len() <= 200, "must respect limit=200");

    // Directly verify the SQL candidate fetch count
    let observed = storage.last_query_candidate_count();
    assert_eq!(
        observed, 1000,
        "SQL must fetch exactly MAX_QUERY_CANDIDATES=1000, got {}",
        observed
    );
}

#[test]
fn lexical_score_rejects_single_character_cjk_queries() {
    let query_tokens = tokenize("天");

    for content in &["今天天气很好", "天气晴朗", "无关内容"] {
        let score = lexical_score(&query_tokens, content);
        assert_eq!(score, 0.0, "content: {content}");

        for threshold in [0.10_f32, 0.20, 0.25] {
            assert!(
                score < threshold,
                "single-character CJK query must be rejected at threshold {threshold}"
            );
        }
    }
}

#[test]
fn lexical_score_preserves_multi_character_cjk_matches() {
    let cases = [("天气", "今天天气很好"), ("机器学", "机器学习是人工智能")];

    for (query, content) in cases {
        let score = lexical_score(&tokenize(query), content);
        assert!(
            score > 0.34,
            "expected effective CJK matching span: {query} -> {content}, score={score}"
        );
    }
}

#[test]
fn lexical_score_preserves_english_and_mixed_queries() {
    // A one-character English token remains valid.
    assert_eq!(lexical_score(&tokenize("a"), "a useful example"), 1.0);

    // English and multi-character CJK tokens both contribute.
    assert!(lexical_score(&tokenize("Rust 天气"), "Rust 天气很好") > 0.34);
}

#[test]
fn lexical_score_documents_repeated_cjk_bigram_boundary() {
    // "天天" produces { "天", "天天" }.
    // The unigram is excluded, but the bigram remains valid.
    // This behavior is explicitly outside the single-character fix.
    let score = lexical_score(&tokenize("天天"), "今天天气很好");
    assert_eq!(score, 1.0);
}
#[test]
fn lexical_score_rejects_supplementary_plane_cjk_unigrams() {
    // Extension B and Extension G, so a fix that only widens one plane fails.
    let cases = [
        ("\u{20000}", "\u{20000}"),         // Ext B
        ("\u{30000}", "\u{30000}"),         // Ext G
        ("\u{2A700}", "\u{2A700}\u{4E00}"), // Ext C vs mixed content
    ];

    for (query, content) in cases {
        let score = lexical_score(&tokenize(query), content);
        assert_eq!(
            score, 0.0,
            "supplementary-plane CJK unigram must not match: {query:?} -> {content:?}"
        );
    }
}

#[test]
fn lexical_score_keeps_ascii_single_character_tokens() {
    // Widening the CJK range must not sweep in ASCII.
    assert_eq!(lexical_score(&tokenize("a"), "a useful example"), 1.0);
    assert_eq!(lexical_score(&tokenize("1"), "item 1 of 3"), 1.0);
}

#[test]
fn lexical_score_keeps_multi_character_cjk_after_range_widening() {
    assert!(lexical_score(&tokenize("天气"), "今天天气很好") > 0.34);
    assert!(lexical_score(&tokenize("机器学"), "机器学习是人工智能") > 0.34);
}
// --------------------------------------------------------
// Test helpers
// --------------------------------------------------------

fn temp_db_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("ai-memory-{}-{}.sqlite3", tag, Uuid::new_v4()))
}

fn remove_db_files(path: &std::path::Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut p = path.as_os_str().to_os_string();
        p.push(suffix);
        let _ = std::fs::remove_file(std::path::PathBuf::from(p));
    }
}

// --------------------------------------------------------
// Test 1: New connections explicitly use WAL + NORMAL
// --------------------------------------------------------

#[tokio::test]
async fn open_sets_wal_and_normal_synchronous() {
    let path = temp_db_path("pragma-new");
    let storage = SqliteStorage::open(&path).await.unwrap();

    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&storage.pool)
        .await
        .unwrap();

    assert_eq!(mode.to_lowercase(), "wal", "journal_mode must be WAL");

    let sync: i64 = sqlx::query_scalar("PRAGMA synchronous")
        .fetch_one(&storage.pool)
        .await
        .unwrap();

    assert_eq!(sync, 1, "synchronous must be NORMAL (1)");

    drop(storage);
    remove_db_files(&path);
}

// --------------------------------------------------------
// Test 2: Reopening an existing database retains WAL
// --------------------------------------------------------

#[tokio::test]
async fn reopening_existing_database_keeps_wal() {
    let path = temp_db_path("pragma-reopen");

    {
        let _storage = SqliteStorage::open(&path).await.unwrap();
    }

    let storage = SqliteStorage::open(&path).await.unwrap();

    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&storage.pool)
        .await
        .unwrap();

    assert_eq!(
        mode.to_lowercase(),
        "wal",
        "reopened database must retain WAL journal mode"
    );

    let sync: i64 = sqlx::query_scalar("PRAGMA synchronous")
        .fetch_one(&storage.pool)
        .await
        .unwrap();

    assert_eq!(
        sync, 1,
        "new connections must explicitly use NORMAL synchronous mode"
    );

    drop(storage);
    remove_db_files(&path);
}

// --------------------------------------------------------
// Test 3: query() and inject_context() still update
// access statistics
// --------------------------------------------------------

#[tokio::test]
async fn unauthenticated_legacy_query_exposes_only_explicitly_public_records() {
    let path = temp_db_path("legacy-public-only");
    let storage = SqliteStorage::open(&path).await.unwrap();
    let session = "legacy-public-only-session";
    let mut restricted = test_entry(session, "shared needle restricted secret");
    restricted.metadata = serde_json::json!({"confidentiality_level":"restricted"});
    let mut unlabeled = test_entry(session, "shared needle unlabeled secret");
    unlabeled.metadata = serde_json::json!({"source":"legacy-import"});
    let public = test_entry(session, "shared needle explicitly public");
    storage.store(restricted).await.unwrap();
    storage.store(unlabeled).await.unwrap();
    let public_id = public.id;
    storage.store(public).await.unwrap();
    let results = storage
        .query(&Query {
            text: "shared needle".into(),
            work_item_id: None,
            session_id: Some(session.into()),
            limit: 10,
            threshold: 0.0,
        })
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, public_id);
    let injected = storage.inject_context(session).await.unwrap();
    assert!(injected.contains("explicitly public"));
    assert!(!injected.contains("restricted secret"));
    assert!(!injected.contains("unlabeled secret"));
    drop(storage);
    remove_db_files(&path);
}

#[tokio::test]
async fn query_and_inject_context_update_access_statistics() {
    let path = temp_db_path("access-stats");
    let storage = SqliteStorage::open(&path).await.unwrap();

    let session = "wal-access-test";
    let entry = test_entry(session, "unique wal access statistics verification content");

    let id = entry.id;
    storage.store(entry).await.unwrap();

    let (initial_count, initial_last_accessed): (i64, String) = sqlx::query_as(
        "SELECT access_count, last_accessed
                 FROM memories WHERE id = ?",
    )
    .bind(id.to_string())
    .fetch_one(&storage.pool)
    .await
    .unwrap();

    assert_eq!(initial_count, 0);

    // Ensure the timestamp comparison is not affected by clock
    // resolution or two operations occurring in the same instant.
    tokio::time::sleep(Duration::from_millis(5)).await;

    let query = Query {
        text: "unique wal access statistics verification".into(),
        work_item_id: None,
        session_id: Some(session.into()),
        limit: 1,
        threshold: 0.0,
    };

    let results = storage.query(&query).await.unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, id);

    let (query_count, query_last_accessed): (i64, String) = sqlx::query_as(
        "SELECT access_count, last_accessed
                 FROM memories WHERE id = ?",
    )
    .bind(id.to_string())
    .fetch_one(&storage.pool)
    .await
    .unwrap();

    assert_eq!(
        query_count,
        initial_count + 1,
        "query() must increment access_count"
    );

    assert_ne!(
        query_last_accessed, initial_last_accessed,
        "query() must update last_accessed"
    );

    tokio::time::sleep(Duration::from_millis(5)).await;

    let context = storage.inject_context(session).await.unwrap();

    assert!(
        context.contains("unique wal access statistics"),
        "inject_context() must return the stored memory"
    );

    let (inject_count, inject_last_accessed): (i64, String) = sqlx::query_as(
        "SELECT access_count, last_accessed
                 FROM memories WHERE id = ?",
    )
    .bind(id.to_string())
    .fetch_one(&storage.pool)
    .await
    .unwrap();

    assert_eq!(
        inject_count,
        query_count + 1,
        "inject_context() must increment access_count"
    );

    assert_ne!(
        inject_last_accessed, query_last_accessed,
        "inject_context() must update last_accessed"
    );

    drop(storage);
    remove_db_files(&path);
}
