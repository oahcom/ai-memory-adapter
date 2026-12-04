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
        metadata: json!({"source": "integration-test", "confidentiality": "public", "tainted": false}),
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
        .bind(r#"{"confidentiality":"public","tainted":false}"#)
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
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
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
            let _ = worker_a.wait();
            let _ = worker_b.wait();
            panic!("migration workers did not reach the start barrier");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    std::fs::write(&go, "go").unwrap();

    let output_a = worker_a.wait_with_output().unwrap();
    let output_b = worker_b.wait_with_output().unwrap();
    assert!(
        output_a.status.success(),
        "first migration worker failed: {}\nstdout:\n{}\nstderr:\n{}",
        output_a.status,
        String::from_utf8_lossy(&output_a.stdout),
        String::from_utf8_lossy(&output_a.stderr)
    );
    assert!(
        output_b.status.success(),
        "second migration worker failed: {}\nstdout:\n{}\nstderr:\n{}",
        output_b.status,
        String::from_utf8_lossy(&output_b.stdout),
        String::from_utf8_lossy(&output_b.stderr)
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
            r##"INSERT INTO memories
             (id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed)
             VALUES (?, ?, ?, '[0.1,0.2]', '{"confidentiality":"public","tainted":false}', ?, 0, ?)"##,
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

#[cfg(test)]
mod request_id_receipt_tests {
    use super::*;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    const DIGEST_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    async fn store_scoped(
        storage: &SqliteStorage,
        request_id: &str,
        digest: &str,
        work_item_id: &str,
        session_id: &str,
        content: &str,
    ) -> Result<Uuid, AdapterError> {
        let mut memory = entry(session_id, content);
        memory.work_item_id = Some(work_item_id.to_string());

        storage.store_idempotent(memory, request_id, digest).await
    }

    async fn counts(path: &PathBuf) -> (i64, i64) {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(path)
                    .create_if_missing(false),
            )
            .await
            .unwrap();

        let memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
            .fetch_one(&pool)
            .await
            .unwrap();

        let receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memory_idempotency")
            .fetch_one(&pool)
            .await
            .unwrap();

        pool.close().await;

        (memories, receipts)
    }

    #[tokio::test]
    async fn same_request_id_replays_original_id_without_new_rows() {
        let (storage, path) = open_db("receipt-replay").await;

        let first = store_scoped(
            &storage,
            "request-001",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "identical content",
        )
        .await
        .unwrap();

        let second = store_scoped(
            &storage,
            "request-001",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "identical content",
        )
        .await
        .unwrap();

        assert_eq!(first, second);
        assert_eq!(counts(&path).await, (1, 1));

        drop(storage);
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn different_digest_conflicts_before_persistent_writes() {
        let (storage, path) = open_db("receipt-conflict").await;

        let first = store_scoped(
            &storage,
            "request-002",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "original content",
        )
        .await
        .unwrap();

        let result = store_scoped(
            &storage,
            "request-002",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "WI-001",
            "SESSION-001",
            "different content",
        )
        .await;

        assert!(matches!(
            result,
            Err(AdapterError::Validation(message))
                if message == "IDEMPOTENCY_CONFLICT"
        ));

        assert_eq!(counts(&path).await, (1, 1));

        let original: String = sqlx::query_scalar(
            "SELECT memory_id FROM memory_idempotency
             WHERE request_id = ?",
        )
        .bind("request-002")
        .fetch_one(storage.pool())
        .await
        .unwrap();

        assert_eq!(Uuid::parse_str(&original).unwrap(), first);

        drop(storage);
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn different_scopes_conflict_globally_by_request_id() {
        let (storage, path) = open_db("receipt-global-scope").await;

        store_scoped(
            &storage,
            "request-003",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "original",
        )
        .await
        .unwrap();

        let result = store_scoped(
            &storage,
            "request-003",
            DIGEST_A,
            "WI-002",
            "SESSION-001",
            "different scope",
        )
        .await;

        assert!(matches!(
            result,
            Err(AdapterError::Validation(message))
                if message == "IDEMPOTENCY_CONFLICT"
        ));

        assert_eq!(counts(&path).await, (1, 1));

        drop(storage);
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn receipt_insert_failure_rolls_back_memory_row() {
        let (storage, path) = open_db("receipt-atomic").await;

        sqlx::query(
            "CREATE TRIGGER reject_receipt_insert
             BEFORE INSERT ON memory_idempotency
             BEGIN
                 SELECT RAISE(ABORT, 'injected failure');
             END",
        )
        .execute(storage.pool())
        .await
        .unwrap();

        let result = store_scoped(
            &storage,
            "request-004",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "atomicity probe",
        )
        .await;

        assert!(result.is_err());
        assert_eq!(counts(&path).await, (0, 0));

        drop(storage);
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn historical_noncanonical_receipt_is_not_replayed() {
        let (storage, path) = open_db("receipt-legacy").await;

        let original = store_scoped(
            &storage,
            "request-005",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "legacy memory",
        )
        .await
        .unwrap();

        sqlx::query(
            "UPDATE memory_idempotency
             SET payload_digest = ''
             WHERE request_id = ?",
        )
        .bind("request-005")
        .execute(storage.pool())
        .await
        .unwrap();

        let result = store_scoped(
            &storage,
            "request-005",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "legacy memory",
        )
        .await;

        assert!(matches!(
            result,
            Err(AdapterError::Validation(message))
                if message == "IDEMPOTENCY_CONFLICT"
        ));

        assert_eq!(counts(&path).await, (1, 1));

        let persisted: String = sqlx::query_scalar(
            "SELECT memory_id FROM memory_idempotency
             WHERE request_id = ?",
        )
        .bind("request-005")
        .fetch_one(storage.pool())
        .await
        .unwrap();

        assert_eq!(Uuid::parse_str(&persisted).unwrap(), original);

        drop(storage);
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn concurrent_identical_requests_return_one_original_id() {
        let (storage, path) = open_db("receipt-concurrent").await;

        let first = store_scoped(
            &storage,
            "request-006",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "concurrent content",
        );

        let second = store_scoped(
            &storage,
            "request-006",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "concurrent content",
        );

        let (first, second) = tokio::join!(first, second);

        let first = first.unwrap();
        let second = second.unwrap();

        assert_eq!(first, second);
        assert_eq!(counts(&path).await, (1, 1));

        drop(storage);
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn distinct_request_ids_allow_identical_content() {
        let (storage, path) = open_db("receipt-distinct-ids").await;

        let first = store_scoped(
            &storage,
            "request-007",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "same content",
        )
        .await
        .unwrap();

        let second = store_scoped(
            &storage,
            "request-008",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "same content",
        )
        .await
        .unwrap();

        assert_ne!(first, second);
        assert_eq!(counts(&path).await, (2, 2));

        drop(storage);
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn legacy_idempotency_key_migration_preserves_noncanonical_digest() {
        let (storage, path) = open_db("receipt-legacy-migration").await;
        drop(storage);

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&path)
                    .create_if_missing(false),
            )
            .await
            .unwrap();

        sqlx::query("DROP TABLE memory_idempotency")
            .execute(&pool)
            .await
            .unwrap();

        sqlx::query(
            "CREATE TABLE memory_idempotency (
                idempotency_key TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                payload_digest TEXT NOT NULL,
                memory_id TEXT NOT NULL UNIQUE,
                created_at TEXT NOT NULL,
                FOREIGN KEY(memory_id) REFERENCES memories(id) ON DELETE CASCADE
            )",
        )
        .execute(&pool)
        .await
        .unwrap();

        let memory_id = Uuid::new_v4();
        let now = Utc::now();

        sqlx::query(
            "INSERT INTO memories
                (id, session_id, work_item_id, content, embedding_json,
                 metadata_json, created_at, access_count, last_accessed)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(memory_id.to_string())
        .bind("SESSION-001")
        .bind("WI-001")
        .bind("legacy memory")
        .bind(Option::<String>::None)
        .bind(json!({}).to_string())
        .bind(now.to_rfc3339())
        .bind(0_i64)
        .bind(now.to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO memory_idempotency
                (idempotency_key, work_item_id, session_id,
                 payload_digest, memory_id, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind("legacy-request")
        .bind("WI-001")
        .bind("SESSION-001")
        .bind("sha256:legacy")
        .bind(memory_id.to_string())
        .bind(now.to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();

        pool.close().await;

        let migrated = SqliteStorage::open(&path).await.unwrap();

        let result = store_scoped(
            &migrated,
            "legacy-request",
            DIGEST_A,
            "WI-001",
            "SESSION-001",
            "legacy memory",
        )
        .await;

        assert!(matches!(
            result,
            Err(AdapterError::Validation(message))
                if message == "IDEMPOTENCY_CONFLICT"
        ));

        assert_eq!(counts(&path).await, (1, 1));

        let preserved: String = sqlx::query_scalar(
            "SELECT payload_digest FROM memory_idempotency
             WHERE request_id = ?",
        )
        .bind("legacy-request")
        .fetch_one(migrated.pool())
        .await
        .unwrap();

        assert_eq!(preserved, "sha256:legacy");

        let preserved_id: String = sqlx::query_scalar(
            "SELECT memory_id FROM memory_idempotency
             WHERE request_id = ?",
        )
        .bind("legacy-request")
        .fetch_one(migrated.pool())
        .await
        .unwrap();

        assert_eq!(Uuid::parse_str(&preserved_id).unwrap(), memory_id);

        drop(migrated);
        std::fs::remove_file(&path).ok();
    }
}

/// v0.2 V2-DEDUP-01/V2-DEDUP-05: a content hash is not record identity, so two
/// records may share `(work_item_id, content_hash)` and both must be stored.
#[tokio::test]
async fn store_allows_distinct_ids_with_identical_content_hash() {
    let (storage, path) = open_db("distinct-ids-same-hash").await;

    let mut first = entry("s", "相同内容的两条记录");
    first.work_item_id = Some("wi_same".into());
    let first_id = storage.store(first).await.unwrap();

    let mut second = entry("s", "相同内容的两条记录");
    second.work_item_id = Some("wi_same".into());
    let second_id = storage.store(second).await.unwrap();

    assert_ne!(first_id, second_id, "each record keeps its own id");
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE work_item_id = 'wi_same'")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(rows, 2, "both records must be stored");

    drop(storage);
    std::fs::remove_file(&path).ok();
}

/// A matching content hash must never turn a new record into a replay of an
/// existing one.
#[tokio::test]
async fn store_does_not_return_existing_id_for_matching_content_hash() {
    let (storage, path) = open_db("no-hash-fallback").await;

    let mut first = entry("s", "同内容不同记录");
    first.work_item_id = Some("wi_fallback".into());
    let first_id = storage.store(first).await.unwrap();

    let mut second = entry("s", "同内容不同记录");
    second.work_item_id = Some("wi_fallback".into());
    let second_id = storage.store(second.clone()).await.unwrap();

    assert_ne!(
        second_id, first_id,
        "the second write must return its own id, not the existing one"
    );
    let stored: (String, String) = sqlx::query_as("SELECT id, content FROM memories WHERE id = ?")
        .bind(second_id.to_string())
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(stored.0, second_id.to_string());
    assert_eq!(stored.1, second.content);

    drop(storage);
    std::fs::remove_file(&path).ok();
}

/// Retrieval keeps every distinct logical record: identical hashes are not
/// folded into a single result.
#[tokio::test]
async fn retrieve_preserves_distinct_ids_with_identical_content_hash() {
    let (storage, path) = open_db("retrieve-distinct-ids").await;

    for _ in 0..2 {
        let mut item = entry("s", "可检索的重复内容");
        item.work_item_id = Some("wi_retrieve".into());
        storage.store(item).await.unwrap();
    }

    let results = storage
        .query(&Query {
            text: "可检索的重复内容".into(),
            session_id: None,
            work_item_id: Some("wi_retrieve".into()),
            limit: 10,
            threshold: 0.0,
        })
        .await
        .unwrap();

    assert_eq!(results.len(), 2, "both records must be retrievable");
    let ids: std::collections::HashSet<String> =
        results.iter().map(|item| item.id.to_string()).collect();
    assert_eq!(ids.len(), 2, "distinct ids must survive retrieval");

    drop(storage);
    std::fs::remove_file(&path).ok();
}

/// A legacy build may have installed the content-hash unique index. Schema
/// initialization must remove it rather than keep relying on it.
#[tokio::test]
async fn schema_initialization_drops_legacy_content_hash_unique_index() {
    let (storage, path) = open_db("legacy-unique-index").await;
    sqlx::query(
        "CREATE UNIQUE INDEX ux_memories_work_item_content_hash
         ON memories(work_item_id, content_hash)
         WHERE content_hash IS NOT NULL",
    )
    .execute(storage.pool())
    .await
    .unwrap();
    drop(storage);

    let reopened = SqliteStorage::open(&path).await.unwrap();
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master
         WHERE type = 'index' AND name = 'ux_memories_work_item_content_hash'",
    )
    .fetch_one(reopened.pool())
    .await
    .unwrap();
    assert_eq!(remaining, 0, "the forbidden unique index must be dropped");

    drop(reopened);
    std::fs::remove_file(&path).ok();
}

/// Removing the unique index must not delete or merge existing rows.
#[tokio::test]
async fn schema_initialization_preserves_duplicate_hash_rows() {
    let (storage, path) = open_db("preserve-duplicates").await;
    let mut first = entry("s", "已有重复内容");
    first.work_item_id = Some("wi_keep".into());
    storage.store(first).await.unwrap();
    let mut second = entry("s", "已有重复内容");
    second.work_item_id = Some("wi_keep".into());
    storage.store(second).await.unwrap();
    drop(storage);

    let reopened = SqliteStorage::open(&path).await.unwrap();
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE work_item_id = 'wi_keep'")
            .fetch_one(reopened.pool())
            .await
            .unwrap();
    assert_eq!(rows, 2, "migration must not merge duplicate hash rows");

    drop(reopened);
    std::fs::remove_file(&path).ok();
}

/// After migration the table still accepts another record with the same
/// `(work_item_id, content_hash)`.
#[tokio::test]
async fn schema_initialization_allows_duplicate_hash_rows_after_migration() {
    let (storage, path) = open_db("allow-duplicates-after-migration").await;
    let mut first = entry("s", "迁移后重复内容");
    first.work_item_id = Some("wi_after".into());
    storage.store(first).await.unwrap();
    drop(storage);

    let reopened = SqliteStorage::open(&path).await.unwrap();
    let mut second = entry("s", "迁移后重复内容");
    second.work_item_id = Some("wi_after".into());
    reopened.store(second).await.unwrap();

    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE work_item_id = 'wi_after'")
            .fetch_one(reopened.pool())
            .await
            .unwrap();
    assert_eq!(rows, 2, "duplicate hash rows stay writable after migration");

    drop(reopened);
    std::fs::remove_file(&path).ok();
}

/// Any content-hash lookup index must be non-unique.
#[tokio::test]
async fn schema_initialization_uses_only_non_unique_hash_index() {
    let (storage, path) = open_db("non-unique-hash-index").await;
    let indexes = sqlx::query("PRAGMA index_list(memories)")
        .fetch_all(storage.pool())
        .await
        .unwrap();
    let hash_index = indexes
        .iter()
        .find(|row| row.get::<String, _>("name") == "idx_memories_work_item_content_hash");
    let hash_index = hash_index.expect("the lookup index must exist");
    assert_eq!(
        hash_index.get::<i64, _>("unique"),
        0,
        "the hash index must not be unique"
    );

    drop(storage);
    std::fs::remove_file(&path).ok();
}

/// B2-FOLLOWUP: duplicate content under a NULL work item is storable and must be
/// counted by the audit. Nothing here is index-protected, and duplicate groups
/// are reported without being treated as an integrity failure.
#[tokio::test]
async fn null_work_item_duplicates_are_reported_as_unprotected() {
    use ai_memory_adapter::storage::content_hash;

    let (storage, path) = open_db("followup-null-work-item").await;
    let pool = storage.pool();

    // 1. duplicate content under a NULL work item is stored twice, not deduped.
    let first = entry("s", "没有工作项的重复内容");
    assert_eq!(first.work_item_id, None);
    let first_id = storage.store(first).await.unwrap();
    let second_id = storage
        .store(entry("s", "没有工作项的重复内容"))
        .await
        .unwrap();
    assert_ne!(
        second_id, first_id,
        "a NULL work item is outside the unique index"
    );
    let null_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE work_item_id IS NULL")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(null_rows, 2);

    // 2. a scoped row joins the same table, so both ranges are populated.
    let mut scoped = entry("s", "受保护的内容");
    scoped.work_item_id = Some("wi_x".into());
    storage.store(scoped).await.unwrap();

    let report = content_hash::audit(pool).await.unwrap();
    assert!(
        !report.index_protection.forbidden_index_present,
        "the forbidden unique index must not be installed"
    );
    assert_eq!(
        report.index_protection.forbidden_index_name,
        "ux_memories_work_item_content_hash"
    );
    assert_eq!(report.rows_scanned, 3);
    assert_eq!(report.null_work_item_rows, 2);
    assert_eq!(report.duplicate_groups_null_work_item, 1);
    assert_eq!(report.duplicate_groups_work_item_scoped, 0);
    assert_eq!(report.duplicate_groups, 1, "total semantics unchanged");
    assert_eq!(report.missing_hash_rows, 0);
    assert!(
        report.is_clean(),
        "duplicate hash groups are reported, not treated as an integrity failure"
    );

    // 3. the audit wrote nothing: still two NULL rows, one duplicate group.
    let null_rows_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE work_item_id IS NULL")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(null_rows_after, 2, "audit must not clean or rewrite rows");

    drop(storage);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", path.display(), suffix));
    }
}
