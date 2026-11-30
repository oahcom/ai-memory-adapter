use ai_memory_adapter::{
    adapter::{AdapterError, MemoryAdapter, MemoryEntry, Query},
    context::{ContextConfig, ContextInjector},
    storage::SqliteStorage,
};
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::json;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row,
};
use std::{path::PathBuf, time::Duration};
use uuid::Uuid;

fn database_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ai-memory-adapter-{label}-{}.sqlite3",
        Uuid::new_v4()
    ))
}

fn entry(session_id: &str, content: &str) -> MemoryEntry {
    let now = Utc::now();
    MemoryEntry {
        id: Uuid::new_v4(),
        session_id: session_id.into(),
        work_item_id: None,
        content: content.into(),
        embedding: Some(vec![0.1, 0.2, 0.3]),
        metadata: json!({"source": "integration-test"}),
        created_at: now,
        access_count: 0,
        last_accessed: now,
    }
}

async fn open_db(label: &str) -> (SqliteStorage, PathBuf) {
    let path = database_path(label);
    let storage = SqliteStorage::open(&path).await.unwrap();
    (storage, path)
}

#[tokio::test]
async fn store_and_query_round_trip() {
    let (storage, path) = open_db("round-trip").await;
    let original = entry("session-a", "Rust memory adapter persistence");
    let id = original.id;
    assert_eq!(storage.store(original.clone()).await.unwrap(), id);

    let results = storage
        .query(&Query {
            text: "Rust memory".into(),
            session_id: Some("session-a".into()),
            work_item_id: None,
            limit: 10,
            threshold: 1.0,
        })
        .await
        .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, id);
    assert_eq!(results[0].content, original.content);
    assert_eq!(results[0].embedding, original.embedding);
    assert_eq!(results[0].metadata, original.metadata);
    assert_eq!(results[0].access_count, 1);
    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn query_isolates_sessions() {
    let (storage, path) = open_db("session-isolation").await;
    storage
        .store(entry("session-a", "shared Rust memory topic"))
        .await
        .unwrap();
    storage
        .store(entry("session-b", "shared Rust memory topic"))
        .await
        .unwrap();

    let results = storage
        .query(&Query {
            text: "Rust memory".into(),
            session_id: Some("session-a".into()),
            work_item_id: None,
            limit: 10,
            threshold: 1.0,
        })
        .await
        .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].session_id, "session-a");
    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn query_applies_threshold_and_limit() {
    let (storage, path) = open_db("threshold").await;
    storage
        .store(entry("s", "Rust memory adapter"))
        .await
        .unwrap();
    storage.store(entry("s", "Rust database")).await.unwrap();
    storage.store(entry("s", "Python database")).await.unwrap();

    let results = storage
        .query(&Query {
            text: "Rust memory".into(),
            session_id: Some("s".into()),
            work_item_id: None,
            limit: 1,
            threshold: 0.5,
        })
        .await
        .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].content, "Rust memory adapter");
    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn inject_context_returns_only_requested_session() {
    let (storage, path) = open_db("inject-context").await;
    storage
        .store(entry("session-a", "context for session A"))
        .await
        .unwrap();
    storage
        .store(entry("session-b", "context for session B"))
        .await
        .unwrap();

    let context = storage.inject_context("session-a").await.unwrap();
    assert!(context.contains("context for session A"));
    assert!(!context.contains("context for session B"));
    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn invalid_entry_is_rejected_before_storage() {
    let (storage, path) = open_db("invalid-entry").await;
    let mut invalid = entry("s", "valid content");
    invalid.session_id = "  ".into();
    let result = storage.store(invalid).await;
    assert!(matches!(result, Err(AdapterError::Validation(_))));
    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn duplicate_id_returns_storage_error() {
    let (storage, path) = open_db("duplicate-id").await;
    let record = entry("s", "duplicate record");
    storage.store(record.clone()).await.unwrap();
    let result = storage.store(record).await;
    assert!(matches!(result, Err(AdapterError::Storage(_))));
    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn empty_session_context_is_rejected() {
    let (storage, path) = open_db("empty-session").await;
    let result = storage.inject_context(" ").await;
    assert!(matches!(result, Err(AdapterError::Validation(_))));
    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn database_can_be_reopened() {
    let path = database_path("reopen");
    {
        let storage = SqliteStorage::open(&path).await.unwrap();
        storage
            .store(entry("s", "persistent across reopen"))
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    {
        let storage = SqliteStorage::open(&path).await.unwrap();
        let results = storage
            .query(&Query {
                text: "persistent reopen".into(),
                session_id: Some("s".into()),
                work_item_id: None,
                limit: 5,
                threshold: 1.0,
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].content, "persistent across reopen");
    }
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn access_count_overflow_returns_error_without_wrapping() {
    let (storage, path) = open_db("access-overflow").await;
    let mut record = entry("s", "overflow guard memory");
    record.access_count = i32::MAX;
    let id = record.id;

    storage.store(record).await.unwrap();

    let result = storage
        .query(&Query {
            text: "overflow guard".into(),
            session_id: Some("s".into()),
            work_item_id: None,
            limit: 5,
            threshold: 1.0,
        })
        .await;

    assert!(matches!(result, Err(AdapterError::Storage(_))));

    let stored_count: i32 = sqlx::query_scalar("SELECT access_count FROM memories WHERE id = ?")
        .bind(id.to_string())
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert_eq!(stored_count, i32::MAX);

    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn query_preserves_future_created_at_invariant() {
    let (storage, path) = open_db("future-created-query").await;
    let mut record = entry("s", "future timestamp memory");
    let future = Utc::now() + ChronoDuration::days(2);
    record.created_at = future;
    record.last_accessed = future;
    let id = record.id;

    storage.store(record).await.unwrap();

    let results = storage
        .query(&Query {
            text: "future timestamp".into(),
            session_id: Some("s".into()),
            work_item_id: None,
            limit: 5,
            threshold: 1.0,
        })
        .await
        .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, id);
    assert!(results[0].last_accessed >= results[0].created_at);
    assert!(results[0].validate().is_ok());

    // Verify DB persisted values
    let row: (String, String) =
        sqlx::query_as("SELECT created_at, last_accessed FROM memories WHERE id = ?")
            .bind(id.to_string())
            .fetch_one(storage.pool())
            .await
            .unwrap();
    let persisted_created: chrono::DateTime<Utc> = chrono::DateTime::parse_from_rfc3339(&row.0)
        .unwrap()
        .with_timezone(&Utc);
    let persisted_accessed: chrono::DateTime<Utc> = chrono::DateTime::parse_from_rfc3339(&row.1)
        .unwrap()
        .with_timezone(&Utc);
    assert!(
        persisted_accessed >= persisted_created,
        "DB invariant violated: last_accessed < created_at"
    );

    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn inject_context_preserves_future_created_at_invariant() {
    let (storage, path) = open_db("future-created-inject").await;
    let mut record = entry("s", "future context memory");
    let future = Utc::now() + ChronoDuration::days(2);
    record.created_at = future;
    record.last_accessed = future;
    let id = record.id;

    storage.store(record).await.unwrap();

    let context = storage.inject_context("s").await.unwrap();
    assert!(context.contains("future context memory"));

    let results = storage
        .query(&Query {
            text: "future context".into(),
            session_id: Some("s".into()),
            work_item_id: None,
            limit: 5,
            threshold: 1.0,
        })
        .await
        .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, id);
    assert!(results[0].last_accessed >= results[0].created_at);
    assert!(results[0].validate().is_ok());

    // Verify DB persisted values
    let row: (String, String) =
        sqlx::query_as("SELECT created_at, last_accessed FROM memories WHERE id = ?")
            .bind(id.to_string())
            .fetch_one(storage.pool())
            .await
            .unwrap();
    let persisted_created: chrono::DateTime<Utc> = chrono::DateTime::parse_from_rfc3339(&row.0)
        .unwrap()
        .with_timezone(&Utc);
    let persisted_accessed: chrono::DateTime<Utc> = chrono::DateTime::parse_from_rfc3339(&row.1)
        .unwrap()
        .with_timezone(&Utc);
    assert!(
        persisted_accessed >= persisted_created,
        "DB invariant violated: last_accessed < created_at"
    );

    drop(storage);
    let _ = std::fs::remove_file(path);
}

// === P0-1 Regression Tests: Bounded Query Candidates ===

#[tokio::test]
async fn query_candidate_limit_is_respected() {
    let (storage, _path) = open_db("p0-test").await;
    let session = "candidate-limit-test";

    // Insert 50 entries (well under MAX_QUERY_CANDIDATES but enough to verify LIMIT works)
    for i in 0..50 {
        let entry = entry(session, &format!("memory number {} about rust", i));
        storage.store(entry).await.unwrap();
    }

    // Query with limit=5 — should only get 5 results despite 50 candidates
    let q = Query {
        text: "rust".into(),
        session_id: Some(session.into()),
        work_item_id: None,
        limit: 5,
        threshold: 0.0,
    };
    let results = storage.query(&q).await.unwrap();
    assert!(
        results.len() <= 5,
        "results must not exceed limit: got {}",
        results.len()
    );
}

#[tokio::test]
async fn query_deterministic_ordering() {
    let (storage, _path) = open_db("p0-test").await;
    let session = "deterministic-test";

    // Insert entries with same content but different creation times
    for i in 0..10 {
        let mut entry = entry(session, "deterministic content");
        entry.created_at = chrono::Utc::now() - chrono::Duration::seconds(100 - i);
        entry.last_accessed = entry.created_at;
        storage.store(entry).await.unwrap();
    }

    let q = Query {
        text: "deterministic".into(),
        session_id: Some(session.into()),
        work_item_id: None,
        limit: 5,
        threshold: 0.0,
    };

    // Query twice — results must be identical
    let r1 = storage.query(&q).await.unwrap();
    let r2 = storage.query(&q).await.unwrap();

    assert_eq!(r1.len(), r2.len(), "same query should return same count");
    for (a, b) in r1.iter().zip(r2.iter()) {
        assert_eq!(a.id, b.id, "deterministic ordering: same IDs in same order");
    }
}

#[tokio::test]
async fn query_with_many_entries_stays_bounded() {
    let (storage, _path) = open_db("p0-test").await;
    let session = "bounded-test";

    // Insert 200 entries
    for i in 0..200 {
        let entry = entry(session, &format!("entry {} with searchable keyword", i));
        storage.store(entry).await.unwrap();
    }

    let q = Query {
        text: "searchable".into(),
        session_id: Some(session.into()),
        work_item_id: None,
        limit: 10,
        threshold: 0.0,
    };
    let results = storage.query(&q).await.unwrap();
    assert!(
        results.len() <= 10,
        "must respect limit even with 200 entries: got {}",
        results.len()
    );
}

#[tokio::test]
async fn query_session_isolation_with_candidates() {
    let (storage, _path) = open_db("p0-test").await;

    // Session A: 20 entries
    for i in 0..20 {
        let entry = entry("session-a", &format!("alpha entry {}", i));
        storage.store(entry).await.unwrap();
    }
    // Session B: 20 entries
    for i in 0..20 {
        let entry = entry("session-b", &format!("beta entry {}", i));
        storage.store(entry).await.unwrap();
    }

    let q = Query {
        text: "entry".into(),
        session_id: Some("session-a".into()),
        work_item_id: None,
        limit: 50,
        threshold: 0.0,
    };
    let results = storage.query(&q).await.unwrap();
    for r in &results {
        assert_eq!(r.session_id, "session-a", "session isolation must hold");
    }
}

#[tokio::test]
async fn query_scopes_to_work_item_across_sessions_without_cross_item_leakage() {
    let (storage, path) = open_db("work-item-isolation").await;
    let mut a1 = entry("session-a1", "shared retrieval topic for item alpha");
    a1.work_item_id = Some("WI-A".into());
    let mut a2 = entry(
        "session-a2",
        "shared retrieval topic for item alpha second session",
    );
    a2.work_item_id = Some("WI-A".into());
    let mut b1 = entry("session-b1", "shared retrieval topic for item beta");
    b1.work_item_id = Some("WI-B".into());
    storage.store(a1).await.unwrap();
    storage.store(a2).await.unwrap();
    storage.store(b1).await.unwrap();
    let results = storage
        .query(&Query {
            text: "shared retrieval topic".into(),
            session_id: None,
            work_item_id: Some("WI-A".into()),
            limit: 20,
            threshold: 1.0,
        })
        .await
        .unwrap();
    assert_eq!(results.len(), 2);
    assert!(results
        .iter()
        .all(|e| e.work_item_id.as_deref() == Some("WI-A")));
    assert_eq!(
        results
            .iter()
            .map(|e| e.session_id.as_str())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        2
    );
    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn opening_legacy_database_adds_nullable_work_item_scope_without_losing_rows() {
    let path = database_path("legacy-migration");
    let now = Utc::now();
    let legacy_id = Uuid::new_v4();
    {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&path)
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE memories (
                id TEXT PRIMARY KEY NOT NULL,
                session_id TEXT NOT NULL,
                content TEXT NOT NULL,
                embedding_json TEXT,
                metadata_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                access_count INTEGER NOT NULL CHECK (access_count >= 0),
                last_accessed TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO memories
             (id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(legacy_id.to_string())
        .bind("legacy-session")
        .bind("legacy memory remains readable")
        .bind(Option::<String>::None)
        .bind("{}")
        .bind(now.to_rfc3339())
        .bind(0_i32)
        .bind(now.to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
    }

    let storage = SqliteStorage::open(&path).await.unwrap();
    let legacy = storage
        .query(&Query {
            text: "legacy memory remains readable".into(),
            session_id: Some("legacy-session".into()),
            work_item_id: None,
            limit: 5,
            threshold: 1.0,
        })
        .await
        .unwrap();
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].id, legacy_id);
    assert_eq!(legacy[0].work_item_id, None);

    let scoped = storage
        .query(&Query {
            text: "legacy memory remains readable".into(),
            session_id: None,
            work_item_id: Some("WI-A".into()),
            limit: 5,
            threshold: 1.0,
        })
        .await
        .unwrap();
    assert!(
        scoped.is_empty(),
        "legacy unscoped records must not enter a named Work Item"
    );

    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn work_item_scope_persists_across_database_reopen() {
    let path = database_path("work-item-reopen");
    let mut record = entry("session-before-reopen", "persistent work item memory");
    record.work_item_id = Some("WI-PERSIST".into());
    let record_id = record.id;
    {
        let storage = SqliteStorage::open(&path).await.unwrap();
        storage.store(record).await.unwrap();
    }
    {
        let storage = SqliteStorage::open(&path).await.unwrap();
        let results = storage
            .query(&Query {
                text: "persistent work item".into(),
                session_id: None,
                work_item_id: Some("WI-PERSIST".into()),
                limit: 5,
                threshold: 1.0,
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, record_id);
        assert_eq!(results[0].work_item_id.as_deref(), Some("WI-PERSIST"));
        assert_eq!(results[0].session_id, "session-before-reopen");
    }
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn work_item_scope_is_applied_before_candidate_limit() {
    let (storage, path) = open_db("work-item-candidate-filter").await;
    let mut relevant = entry("session-a", "distinctive retrieval phrase");
    relevant.work_item_id = Some("WI-A".into());
    relevant.created_at = Utc::now() - ChronoDuration::days(2);
    relevant.last_accessed = relevant.created_at;
    storage.store(relevant).await.unwrap();

    for index in 0..120 {
        let mut unrelated = entry("session-b", &format!("unrelated recent record {index}"));
        unrelated.work_item_id = Some("WI-B".into());
        storage.store(unrelated).await.unwrap();
    }

    let results = storage
        .query(&Query {
            text: "distinctive retrieval phrase".into(),
            session_id: None,
            work_item_id: Some("WI-A".into()),
            limit: 1,
            threshold: 1.0,
        })
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].work_item_id.as_deref(), Some("WI-A"));
    assert!(results[0].content.contains("distinctive retrieval phrase"));
    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn query_supports_chinese_and_mixed_language_content() {
    let (storage, path) = open_db("chinese-mixed-language").await;
    let mut chinese = entry(
        "session-zh",
        "跨会话检索需要 explicit work item retrieval scope",
    );
    chinese.work_item_id = Some("WI-LANG".into());
    storage.store(chinese).await.unwrap();

    let chinese_results = storage
        .query(&Query {
            text: "跨会话检索".into(),
            session_id: None,
            work_item_id: Some("WI-LANG".into()),
            limit: 5,
            threshold: 0.7,
        })
        .await
        .unwrap();
    assert_eq!(chinese_results.len(), 1);

    let mixed_results = storage
        .query(&Query {
            text: "跨会话 retrieval".into(),
            session_id: None,
            work_item_id: Some("WI-LANG".into()),
            limit: 5,
            threshold: 0.7,
        })
        .await
        .unwrap();
    assert_eq!(mixed_results.len(), 1);

    let single_character_results = storage
        .query(&Query {
            text: "会".into(),
            session_id: None,
            work_item_id: Some("WI-LANG".into()),
            limit: 5,
            threshold: 1.0,
        })
        .await
        .unwrap();
    assert!(single_character_results.is_empty());

    drop(storage);
    let _ = std::fs::remove_file(path);
}

// === Additional P0 Evidence Tests: Concurrency, Failure Injection, Scale ===

// Invoked by the parent test in separate OS processes to exercise the first-open
// migration race against the same legacy SQLite database.
#[tokio::test]
async fn concurrent_legacy_migration_worker() {
    let Ok(database) = std::env::var("AI_MEMORY_MIGRATION_WORKER_DB") else {
        return;
    };
    let ready = std::env::var("AI_MEMORY_MIGRATION_WORKER_READY").unwrap();
    let go = std::env::var("AI_MEMORY_MIGRATION_WORKER_GO").unwrap();
    std::fs::write(&ready, "ready").unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while !PathBuf::from(&go).exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "parent did not release migration workers"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let storage = SqliteStorage::open(database).await.unwrap();
    let columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(storage.pool())
        .await
        .unwrap();
    assert_eq!(
        columns
            .iter()
            .filter(|row| row.get::<String, _>("name") == "work_item_id")
            .count(),
        1
    );
}

#[tokio::test]
async fn concurrent_processes_migrate_legacy_database_once() {
    let path = database_path("concurrent-legacy-migration");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .busy_timeout(Duration::from_secs(15));
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE memories (
            id TEXT PRIMARY KEY NOT NULL,
            session_id TEXT NOT NULL,
            content TEXT NOT NULL,
            embedding_json TEXT,
            metadata_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            access_count INTEGER NOT NULL CHECK (access_count >= 0),
            last_accessed TEXT NOT NULL
        )",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memories
         (id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed)
         VALUES ('legacy-id', 'legacy-session', 'legacy content', NULL, '{}',
                 '2020-01-01T00:00:00Z', 0, '2020-01-01T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();
    drop(pool);

    let executable = std::env::current_exe().unwrap();
    let ready_a = format!("{}.worker-a.ready", path.display());
    let ready_b = format!("{}.worker-b.ready", path.display());
    let go = format!("{}.go", path.display());
    let spawn_worker = |ready: &str| {
        std::process::Command::new(&executable)
            .arg("--exact")
            .arg("concurrent_legacy_migration_worker")
            .arg("--nocapture")
            .env("AI_MEMORY_MIGRATION_WORKER_DB", &path)
            .env("AI_MEMORY_MIGRATION_WORKER_READY", ready)
            .env("AI_MEMORY_MIGRATION_WORKER_GO", &go)
            .spawn()
            .unwrap()
    };
    let mut worker_a = spawn_worker(&ready_a);
    let mut worker_b = spawn_worker(&ready_b);

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while !(PathBuf::from(&ready_a).exists() && PathBuf::from(&ready_b).exists()) {
        if std::time::Instant::now() >= deadline {
            let _ = worker_a.kill();
            let _ = worker_b.kill();
            panic!("migration workers did not reach the start barrier");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    std::fs::write(&go, "go").unwrap();

    let status_a = worker_a.wait().unwrap();
    let status_b = worker_b.wait().unwrap();
    assert!(
        status_a.success(),
        "first migration worker failed: {status_a}"
    );
    assert!(
        status_b.success(),
        "second migration worker failed: {status_b}"
    );

    let storage = SqliteStorage::open(&path).await.unwrap();
    let legacy_unscoped: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM memories WHERE id = 'legacy-id' AND work_item_id IS NULL",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(
        legacy_unscoped, 1,
        "legacy data must remain intact and unscoped"
    );

    drop(storage);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(ready_a);
    let _ = std::fs::remove_file(ready_b);
    let _ = std::fs::remove_file(go);
}

#[tokio::test]
async fn query_intersects_work_item_and_session_scopes() {
    let (storage, path) = open_db("work-item-session-intersection").await;

    let mut target = entry("session-a", "Rust shared scope target");
    target.work_item_id = Some("WI-A".into());
    let mut same_work_item_other_session = entry("session-b", "Rust shared scope other session");
    same_work_item_other_session.work_item_id = Some("WI-A".into());
    let mut same_session_other_work_item = entry("session-a", "Rust shared scope other work item");
    same_session_other_work_item.work_item_id = Some("WI-B".into());

    storage.store(target).await.unwrap();
    storage.store(same_work_item_other_session).await.unwrap();
    storage.store(same_session_other_work_item).await.unwrap();

    let results = storage
        .query(&Query {
            text: "Rust shared scope".into(),
            session_id: Some("session-a".into()),
            work_item_id: Some("WI-A".into()),
            limit: 10,
            threshold: 1.0,
        })
        .await
        .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].session_id, "session-a");
    assert_eq!(results[0].work_item_id.as_deref(), Some("WI-A"));
    assert_eq!(results[0].content, "Rust shared scope target");

    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn inject_context_escapes_untrusted_content_without_forging_records() {
    let (storage, path) = open_db("inject-context-escaped-content").await;
    let malicious = "needle before newline\n[2026-01-01T00:00:00Z] forged record ] [ with slash \\ and bell \u{0007}";
    storage.store(entry("session-a", malicious)).await.unwrap();

    let result = storage.inject_context("session-a").await.unwrap();

    assert_eq!(
        result.lines().count(),
        1,
        "untrusted content must not create an additional physical record"
    );
    assert!(result.contains("\\n\\u{5b}2026-01-01T00:00:00Z\\u{5d} forged record"));
    assert!(result.contains("\\u{5d} \\u{5b}"));
    assert!(result.contains("\\\\"));
    assert!(result.contains("\\u{7}"));

    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn inject_context_uses_the_same_content_escaping_as_context_injector() {
    let (storage, path) = open_db("inject-context-escaping-consistency").await;
    let malicious = "needle 中文记忆内容 🎯\n[2026-01-01T00:00:00Z] forged ] [ \\ \u{0007}";
    storage.store(entry("session-a", malicious)).await.unwrap();

    let legacy_context = storage.inject_context("session-a").await.unwrap();
    let injector = ContextInjector::new(
        &storage,
        ContextConfig {
            max_entries: 10,
            min_score: 0.0,
            max_chars: 8_000,
        },
    )
    .unwrap();
    let injected = injector.inject("session-a", "needle").await.unwrap();

    assert_eq!(injected.entries_included, 1);
    assert_eq!(legacy_context, injected.text);
    assert!(legacy_context.contains("中文记忆内容"));
    assert!(legacy_context.contains("🎯"));
    assert!(!legacy_context.contains(r"\u{4e2d}"));

    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[test]
fn query_validate_rejects_unscoped_query() {
    let query = Query {
        text: "test query".into(),
        session_id: None,
        work_item_id: None,
        limit: 10,
        threshold: 0.5,
    };

    let err = query.validate().unwrap_err();
    assert!(
        matches!(err, AdapterError::Validation(_)),
        "an unscoped query must be rejected, got {err:?}"
    );
}

#[test]
fn query_validate_allows_session_only_scope() {
    let query = Query {
        text: "test query".into(),
        session_id: Some("session-1".into()),
        work_item_id: None,
        limit: 10,
        threshold: 0.5,
    };

    assert!(
        query.validate().is_ok(),
        "session-scoped retrieval must stay legal"
    );
}

#[test]
fn query_validate_allows_work_item_only_scope() {
    let query = Query {
        text: "test query".into(),
        session_id: None,
        work_item_id: Some("WI-A".into()),
        limit: 10,
        threshold: 0.5,
    };

    assert!(
        query.validate().is_ok(),
        "work-item-scoped retrieval must stay legal"
    );
}

#[tokio::test]
async fn sqlite_query_rejects_unscoped_query() {
    let (storage, path) = open_db("unscoped-query-rejected").await;

    let result = storage
        .query(&Query {
            text: "unscoped retrieval must be rejected".into(),
            session_id: None,
            work_item_id: None,
            limit: 10,
            threshold: 0.5,
        })
        .await;

    assert!(
        matches!(result, Err(AdapterError::Validation(_))),
        "SQLite query API must reject an unscoped query, got {result:?}"
    );

    drop(storage);
    let _ = std::fs::remove_file(path);
}
#[tokio::test]
async fn query_and_context_skip_oversized_legacy_content_before_materializing_it() {
    let (storage, path) = open_db("oversized-legacy-content").await;
    let oversized = format!("needle {}", "x".repeat(8_192));
    storage
        .store(entry("legacy-session", &oversized))
        .await
        .unwrap();

    let results = storage
        .query(&Query {
            text: "needle".into(),
            session_id: Some("legacy-session".into()),
            work_item_id: None,
            limit: 10,
            threshold: 0.0,
        })
        .await
        .unwrap();
    assert!(
        results.is_empty(),
        "oversized historical content must be excluded by SQL"
    );

    let context = storage.inject_context("legacy-session").await.unwrap();
    assert!(
        context.is_empty(),
        "oversized historical content must not enter context"
    );
    drop(storage);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn query_and_context_skip_oversized_legacy_metadata_and_embedding_without_mutating_them() {
    let path = database_path("oversized-legacy-json");
    let now = Utc::now().to_rfc3339();
    let metadata_id = Uuid::new_v4().to_string();
    let embedding_id = Uuid::new_v4().to_string();
    let valid_id = Uuid::new_v4().to_string();
    let oversized_metadata = vec![b'm'; 65_537];
    let oversized_embedding = vec![b'e'; 65_537];

    // Create the pre-work_item_id schema and insert rows directly, bypassing
    // MemoryEntry validation to model historical/corrupt persisted values.
    {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&path)
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE memories (
                id TEXT PRIMARY KEY NOT NULL,
                session_id TEXT NOT NULL,
                content TEXT NOT NULL,
                embedding_json TEXT,
                metadata_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                access_count INTEGER NOT NULL CHECK (access_count >= 0),
                last_accessed TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO memories
             (id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed)
             VALUES (?, ?, ?, ?, ?, ?, 0, ?)",
        )
        .bind(&metadata_id)
        .bind("legacy-json-bounds")
        .bind("needle normal content")
        .bind(Option::<String>::None)
        .bind(oversized_metadata.clone())
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO memories
             (id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed)
             VALUES (?, ?, ?, ?, '{}', ?, 0, ?)",
        )
        .bind(&embedding_id)
        .bind("legacy-json-bounds")
        .bind("needle normal content")
        .bind(oversized_embedding.clone())
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO memories
             (id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed)
             VALUES (?, ?, ?, '[0.1,0.2]', '{}', ?, 0, ?)",
        )
        .bind(&valid_id)
        .bind("legacy-json-bounds")
        .bind("needle normal content")
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
    }

    let storage = SqliteStorage::open(&path).await.unwrap();
    let query_results = storage
        .query(&Query {
            text: "needle".into(),
            session_id: Some("legacy-json-bounds".into()),
            work_item_id: None,
            limit: 10,
            threshold: 0.0,
        })
        .await
        .unwrap();
    assert_eq!(query_results.len(), 1);
    assert_eq!(query_results[0].id.to_string(), valid_id);

    let context = storage.inject_context("legacy-json-bounds").await.unwrap();
    assert!(context.contains("needle normal content"));
    assert_eq!(context.lines().count(), 1);

    let metadata_bytes: Vec<u8> =
        sqlx::query_scalar("SELECT CAST(metadata_json AS BLOB) FROM memories WHERE id = ?")
            .bind(&metadata_id)
            .fetch_one(storage.pool())
            .await
            .unwrap();
    let embedding_bytes: Vec<u8> =
        sqlx::query_scalar("SELECT CAST(embedding_json AS BLOB) FROM memories WHERE id = ?")
            .bind(&embedding_id)
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(metadata_bytes, oversized_metadata);
    assert_eq!(embedding_bytes, oversized_embedding);
    assert_eq!(metadata_bytes.len(), 65_537);
    assert_eq!(embedding_bytes.len(), 65_537);

    let retained: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE id IN (?, ?)")
        .bind(&metadata_id)
        .bind(&embedding_id)
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(retained, 2, "oversized historical rows must remain stored");

    drop(storage);
    let _ = std::fs::remove_file(path);
}

async fn wi02_create_v01_fixture(label: &str, rows: &[(&str, &str, &str, &str, &str)]) -> PathBuf {
    let path = database_path(label);
    wi02_remove_database_files(&path).await;

    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();

    sqlx::query(
        r#"
        CREATE TABLE memories (
            id TEXT PRIMARY KEY NOT NULL,
            session_id TEXT NOT NULL,
            content TEXT NOT NULL,
            embedding_json TEXT,
            metadata_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            access_count INTEGER NOT NULL CHECK (access_count >= 0),
            last_accessed TEXT NOT NULL
        )
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    for (id, session_id, content, metadata_json, created_at) in rows {
        sqlx::query(
            r#"
            INSERT INTO memories (
                id,
                session_id,
                content,
                embedding_json,
                metadata_json,
                created_at,
                access_count,
                last_accessed
            )
            VALUES (?, ?, ?, NULL, ?, ?, 0, ?)
            "#,
        )
        .bind(id)
        .bind(session_id)
        .bind(content)
        .bind(metadata_json)
        .bind(created_at)
        .bind(created_at)
        .execute(&pool)
        .await
        .unwrap();
    }

    pool.close().await;
    path
}

async fn wi02_remove_database_files(path: &PathBuf) {
    let _ = std::fs::remove_file(path);

    let mut wal_path = path.as_os_str().to_os_string();
    wal_path.push("-wal");
    let _ = std::fs::remove_file(PathBuf::from(wal_path));

    let mut shm_path = path.as_os_str().to_os_string();
    shm_path.push("-shm");
    let _ = std::fs::remove_file(PathBuf::from(shm_path));

    let mut journal_path = path.as_os_str().to_os_string();
    journal_path.push("-journal");
    let _ = std::fs::remove_file(PathBuf::from(journal_path));
}

async fn wi02_raw_pool(path: &PathBuf) -> sqlx::SqlitePool {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(false);
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap()
}

#[tokio::test]
async fn migration_preserves_v01_memories() {
    let id = Uuid::new_v4().to_string();
    let created_at = "2026-01-02T03:04:05Z";
    let path = wi02_create_v01_fixture(
        "migration_preserves_v01_memories",
        &[(
            id.as_str(),
            "session-v01-preserve",
            "legacy memory survives migration",
            r#"{"source":"v0.1","kind":"legacy"}"#,
            created_at,
        )],
    )
    .await;

    let storage = SqliteStorage::open(&path).await.unwrap();
    let entries = storage
        .query(&Query {
            text: "legacy memory survives migration".into(),
            session_id: Some("session-v01-preserve".into()),
            work_item_id: None,
            limit: 10,
            threshold: 0.0,
        })
        .await
        .unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id.to_string(), id);
    assert_eq!(entries[0].content, "legacy memory survives migration");
    assert_eq!(
        entries[0].metadata,
        json!({"source": "v0.1", "kind": "legacy"})
    );
    assert_eq!(
        entries[0].created_at,
        created_at.parse::<chrono::DateTime<Utc>>().unwrap()
    );

    storage.pool().close().await;
    wi02_remove_database_files(&path).await;
}

#[tokio::test]
async fn migration_preserves_provenance() {
    let id = Uuid::new_v4().to_string();
    let metadata = json!({
        "source": "engineering_memory",
        "provenance": {
            "work_item_id": "WI-02",
            "source_id": "legacy-source-001",
            "source_kind": "conversation",
            "recorded_by": "legacy-import"
        }
    });
    let path = wi02_create_v01_fixture(
        "migration_preserves_provenance",
        &[(
            id.as_str(),
            "session-v01-provenance",
            "legacy provenance must survive",
            r#"{"source":"engineering_memory","provenance":{"work_item_id":"WI-02","source_id":"legacy-source-001","source_kind":"conversation","recorded_by":"legacy-import"}}"#,
            "2026-02-03T04:05:06Z",
        )],
    )
    .await;

    let storage = SqliteStorage::open(&path).await.unwrap();
    let entries = storage
        .query(&Query {
            text: "legacy provenance must survive".into(),
            session_id: Some("session-v01-provenance".into()),
            work_item_id: None,
            limit: 10,
            threshold: 0.0,
        })
        .await
        .unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id.to_string(), id);
    assert_eq!(entries[0].metadata, metadata);
    assert_eq!(entries[0].metadata["provenance"]["work_item_id"], "WI-02");
    assert_eq!(
        entries[0].metadata["provenance"]["source_id"],
        "legacy-source-001"
    );
    assert_eq!(
        entries[0].metadata["provenance"]["source_kind"],
        "conversation"
    );
    assert_eq!(
        entries[0].metadata["provenance"]["recorded_by"],
        "legacy-import"
    );

    storage.pool().close().await;
    wi02_remove_database_files(&path).await;
}

#[tokio::test]
async fn migration_is_idempotent() {
    let id_one = Uuid::new_v4().to_string();
    let id_two = Uuid::new_v4().to_string();
    let path = wi02_create_v01_fixture(
        "migration_is_idempotent",
        &[
            (
                id_one.as_str(),
                "session-idempotent",
                "first legacy row",
                r#"{"row":1}"#,
                "2026-03-04T05:06:07Z",
            ),
            (
                id_two.as_str(),
                "session-idempotent",
                "second legacy row",
                r#"{"row":2}"#,
                "2026-03-05T05:06:07Z",
            ),
        ],
    )
    .await;

    let storage = SqliteStorage::open(&path).await.unwrap();
    let first_memory_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let first_migration_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM schema_migrations")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let first_engineering_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
            .fetch_one(storage.pool())
            .await
            .unwrap();

    storage.pool().close().await;

    let storage = SqliteStorage::open(&path).await.unwrap();
    let second_memory_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let second_migration_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM schema_migrations")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let second_engineering_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
            .fetch_one(storage.pool())
            .await
            .unwrap();

    assert_eq!(first_memory_count, 2);
    assert_eq!(second_memory_count, first_memory_count);
    assert_eq!(second_migration_count, first_migration_count);
    assert_eq!(second_engineering_count, first_engineering_count);

    storage.pool().close().await;
    wi02_remove_database_files(&path).await;
}

#[tokio::test]
async fn migration_failure_is_non_destructive() {
    let id = Uuid::new_v4().to_string();
    let path = wi02_create_v01_fixture(
        "migration_failure_is_non_destructive",
        &[(
            id.as_str(),
            "session-failure",
            "legacy row must remain after failed migration",
            r#"{"preserve":true}"#,
            "2026-04-05T06:07:08Z",
        )],
    )
    .await;

    let pool = wi02_raw_pool(&path).await;
    sqlx::query(
        r#"
        CREATE TABLE engineering_memories (
            incompatible_column TEXT NOT NULL
        )
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let result = SqliteStorage::open(&path).await;
    assert!(result.is_err());

    let pool = wi02_raw_pool(&path).await;
    let legacy_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(legacy_count, 1);

    let legacy_id: String = sqlx::query_scalar("SELECT id FROM memories")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(legacy_id, id);

    let work_item_column_count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM pragma_table_info('memories')
        WHERE name = 'work_item_id'
        "#,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(work_item_column_count, 0);

    pool.close().await;
    wi02_remove_database_files(&path).await;
}

#[tokio::test]
async fn migration_does_not_verify_legacy_data() {
    let id = Uuid::new_v4().to_string();
    let path = wi02_create_v01_fixture(
        "migration_does_not_verify_legacy_data",
        &[(
            id.as_str(),
            "session-no-verification",
            "legacy data is not reclassified as typed data",
            r#"{"kind":"legacy-only","untrusted_payload":{"arbitrary":true}}"#,
            "2026-05-06T07:08:09Z",
        )],
    )
    .await;

    let storage = SqliteStorage::open(&path).await.unwrap();

    let legacy_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();
    let typed_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert_eq!(legacy_count, 1);
    assert_eq!(typed_count, 0);

    let entries = storage
        .query(&Query {
            text: "legacy data is not reclassified as typed data".into(),
            session_id: Some("session-no-verification".into()),
            work_item_id: None,
            limit: 10,
            threshold: 0.0,
        })
        .await
        .unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id.to_string(), id);
    assert_eq!(entries[0].metadata["kind"], "legacy-only");

    storage.pool().close().await;
    wi02_remove_database_files(&path).await;
}

#[tokio::test]
async fn legacy_unscoped_records_remain_unscoped() {
    let id = Uuid::new_v4().to_string();
    let path = wi02_create_v01_fixture(
        "legacy_unscoped_records_remain_unscoped",
        &[(
            id.as_str(),
            "session-legacy-unscoped",
            "legacy row has no work item scope",
            r#"{"scope":"legacy-unscoped"}"#,
            "2026-06-07T08:09:10Z",
        )],
    )
    .await;

    let storage = SqliteStorage::open(&path).await.unwrap();

    let entries = storage
        .query(&Query {
            text: "legacy row has no work item scope".into(),
            session_id: Some("session-legacy-unscoped".into()),
            work_item_id: None,
            limit: 10,
            threshold: 0.0,
        })
        .await
        .unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id.to_string(), id);

    let work_item_entries = storage
        .query(&Query {
            text: "legacy row has no work item scope".into(),
            session_id: None,
            work_item_id: Some("WI-02".into()),
            limit: 10,
            threshold: 0.0,
        })
        .await
        .unwrap();

    assert!(work_item_entries.is_empty());

    let work_item_id: Option<String> =
        sqlx::query_scalar("SELECT work_item_id FROM memories WHERE id = ?")
            .bind(&id)
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(work_item_id, None);

    storage.pool().close().await;
    wi02_remove_database_files(&path).await;
}

#[tokio::test]
async fn schema_version_is_recorded_independently() {
    let path = database_path("schema_version_is_recorded_independently");
    wi02_remove_database_files(&path).await;

    let (storage, _) = open_db("schema_version_is_recorded_independently").await;

    let recorded_version: i64 = sqlx::query_scalar("SELECT MAX(version) FROM schema_migrations")
        .fetch_one(storage.pool())
        .await
        .unwrap();

    assert_eq!(
        recorded_version,
        ai_memory_adapter::storage::sqlite::SCHEMA_VERSION
    );
    assert_ne!(recorded_version.to_string(), "0.1");

    storage.pool().close().await;
    wi02_remove_database_files(&path).await;
}

#[tokio::test]
async fn newer_schema_version_is_rejected() {
    let path = database_path("newer_schema_version_is_rejected");
    wi02_remove_database_files(&path).await;

    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();

    sqlx::query(
        r#"
        CREATE TABLE schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        )
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    let newer_version = ai_memory_adapter::storage::sqlite::SCHEMA_VERSION + 1;
    sqlx::query("INSERT INTO schema_migrations (version, applied_at) VALUES (?, ?)")
        .bind(newer_version)
        .bind("2026-07-08T09:10:11Z")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let result = SqliteStorage::open(&path).await;
    match result {
        Err(AdapterError::Storage(message)) => {
            assert!(message.contains("unsupported newer schema version"));
        }
        other => panic!(
            "expected unsupported newer schema version error, got {}",
            match other {
                Ok(_) => "Ok(SqliteStorage)".to_string(),
                Err(error) => format!("Err({error})"),
            }
        ),
    }

    let pool = wi02_raw_pool(&path).await;
    let recorded_version: i64 = sqlx::query_scalar("SELECT MAX(version) FROM schema_migrations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(recorded_version, newer_version);

    pool.close().await;
    wi02_remove_database_files(&path).await;
}
