// --------------------------------------------------------
// Test 4: CRUD and deletion continue working under WAL
// --------------------------------------------------------

#[tokio::test]
async fn crud_operations_work_with_wal() {
    let path = temp_db_path("crud-wal");
    let storage = SqliteStorage::open(&path).await.unwrap();

    let session = "wal-crud-test";
    let entry = test_entry(session, "wal crud operation verification content");

    let id = entry.id;

    // Create.
    let stored_id = storage.store(entry).await.unwrap();

    assert_eq!(stored_id, id);

    // Read.
    let query = Query {
        text: "wal crud operation verification".into(),
        work_item_id: None,
        session_id: Some(session.into()),
        limit: 1,
        threshold: 0.0,
    };

    let results = storage.query(&query).await.unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, id);
    assert_eq!(
        results[0].content,
        "wal crud operation verification content"
    );

    // Delete (v0.1 has no pruning API; delete the row directly).
    let deleted = sqlx::query("DELETE FROM memories WHERE id = ?")
        .bind(id.to_string())
        .execute(&storage.pool)
        .await
        .unwrap()
        .rows_affected();

    assert_eq!(deleted, 1, "the stored memory must be deletable under WAL");

    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE id = ?")
        .bind(id.to_string())
        .fetch_one(&storage.pool)
        .await
        .unwrap();

    assert_eq!(remaining, 0, "deleted memory must no longer exist");

    drop(storage);
    remove_db_files(&path);
}

// --------------------------------------------------------
// Test 5: Committed transactions survive normal process exit
// --------------------------------------------------------

#[tokio::test]
async fn committed_data_survives_reopening_database() {
    let path = temp_db_path("persistence");

    let session = "wal-persistence-test";

    let expected_contents = vec![
        "persistent memory alpha".to_string(),
        "persistent memory beta".to_string(),
        "persistent memory gamma".to_string(),
    ];

    // First connection: commit several independent store operations.
    {
        let storage = SqliteStorage::open(&path).await.unwrap();

        for content in &expected_contents {
            let entry = test_entry(session, content);
            storage.store(entry).await.unwrap();
        }
    }

    // Second connection: all committed records must still exist.
    let storage = SqliteStorage::open(&path).await.unwrap();

    let query = Query {
        text: "persistent memory".into(),
        work_item_id: None,
        session_id: Some(session.into()),
        limit: expected_contents.len(),
        threshold: 0.0,
    };

    let results = storage.query(&query).await.unwrap();

    assert_eq!(
        results.len(),
        expected_contents.len(),
        "all committed records must survive reopening"
    );

    let actual: HashSet<String> = results.into_iter().map(|entry| entry.content).collect();

    let expected: HashSet<String> = expected_contents.into_iter().collect();

    assert_eq!(
        actual, expected,
        "reopened database must preserve all committed contents"
    );

    drop(storage);
    remove_db_files(&path);
}

// --------------------------------------------------------
// Test 7: Transaction rollback discards uncommitted changes
// --------------------------------------------------------

#[tokio::test]
async fn waldb_transaction_rollback_discards_changes() {
    let path = temp_db_path("wal-rollback");
    let storage = SqliteStorage::open(&path).await.unwrap();

    let session = "wal-rollback-test";
    let committed = test_entry(session, "committed before rollback");
    let committed_id = committed.id;
    storage.store(committed).await.unwrap();

    let rolled_back = test_entry(session, "must be discarded");
    let rolled_back_id = rolled_back.id;

    let mut tx = storage.pool.begin().await.unwrap();

    let timestamp = Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true);

    sqlx::query(
        "INSERT INTO memories (
                id, session_id, content, embedding_json, metadata_json,
                created_at, access_count, last_accessed
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(rolled_back_id.to_string())
    .bind(session)
    .bind("must be discarded")
    .bind(Option::<String>::None)
    .bind("{}")
    .bind(&timestamp)
    .bind(0_i64)
    .bind(&timestamp)
    .execute(&mut *tx)
    .await
    .unwrap();

    tx.rollback().await.unwrap();

    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE id = ?")
        .bind(rolled_back_id.to_string())
        .fetch_one(&storage.pool)
        .await
        .unwrap();

    assert_eq!(remaining, 0, "rolled-back insert must not persist");

    let survivors: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE id = ?")
        .bind(committed_id.to_string())
        .fetch_one(&storage.pool)
        .await
        .unwrap();

    assert_eq!(survivors, 1, "committed row must survive a later rollback");

    drop(storage);
    remove_db_files(&path);
}

// --------------------------------------------------------
// Test 8: Child-process helper for process-exit persistence
// --------------------------------------------------------

#[tokio::test]
#[ignore = "invoked only by committed_data_survives_process_exit"]
async fn write_committed_data_for_process_exit_test() {
    let Ok(db_path) = std::env::var("AI_MEMORY_PROCESS_EXIT_DB") else {
        return;
    };

    let storage = SqliteStorage::open(std::path::PathBuf::from(db_path))
        .await
        .unwrap();

    for content in ["first", "second", "third"] {
        storage
            .store(test_entry("process-exit-session", content))
            .await
            .unwrap();
    }

    // Explicitly close the pool before the child process exits.
    storage.pool.close().await;
    drop(storage);
}

// --------------------------------------------------------
// Test 9: Committed transactions survive actual process exit
// --------------------------------------------------------

#[tokio::test]
async fn committed_data_survives_process_exit() {
    let path = temp_db_path("process-exit");

    let exe = std::env::current_exe().unwrap();

    let output = std::process::Command::new(exe)
        .args([
            "--exact",
            "storage::sqlite::tests::write_committed_data_for_process_exit_test",
            "--ignored",
        ])
        .env("AI_MEMORY_PROCESS_EXIT_DB", &path)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "child process must exit successfully: {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    // The child process has terminated. Reopen the same database
    // from the parent process and verify the committed records.
    let storage = SqliteStorage::open(&path).await.unwrap();

    let contents: Vec<String> = sqlx::query_scalar(
        "SELECT content FROM memories
             WHERE session_id = ?
             ORDER BY content",
    )
    .bind("process-exit-session")
    .fetch_all(&storage.pool)
    .await
    .unwrap();

    assert_eq!(
        contents,
        vec![
            "first".to_string(),
            "second".to_string(),
            "third".to_string(),
        ],
        "all committed rows must survive child-process termination"
    );

    drop(storage);
    remove_db_files(&path);
}

// --------------------------------------------------------
// Test 6: Ignored performance benchmark
//
// 488 memories, one session.
// Independent database for each write-back row count.
// 3 warmups + 30 measured iterations.
// Nearest-rank p50.
// --------------------------------------------------------

#[tokio::test]
#[ignore = "manual P1-08 WAL/NORMAL performance benchmark"]
async fn bench_query_write_back_latency() {
    use std::time::Instant;

    const MEMORY_COUNT: usize = 488;
    const WARMUP_COUNT: usize = 3;
    const SAMPLE_COUNT: usize = 30;

    const MATCHING_QUERY: &str = "benchmark wal memory shared query keyword absent";

    let session = "wal-benchmark-session";

    // All tiers use identical query text and identical corpus.
    //
    // Query tokens:
    // benchmark, wal, memory, shared, query, keyword, absent
    //
    // Each seeded memory contains the first six tokens, producing
    // a lexical score of 6/7 = 0.857.
    //
    // threshold=0.9 rejects all results.
    // threshold=0.8 accepts all results.
    //
    // Only limit and threshold differ between tiers.
    // Query tokenization and candidate scoring therefore operate
    // on the same query and corpus in all three tiers.
    //
    // (query limit, threshold, expected rows written back)
    let tiers = [(10usize, 0.9f32, 0usize), (1, 0.8, 1), (10, 0.8, 10)];

    for (query_limit, threshold, expected_rows) in tiers {
        let path = temp_db_path(&format!("benchmark-{}", expected_rows));

        // Each measurement tier receives a fresh independent database.
        let storage = SqliteStorage::open(&path).await.unwrap();

        // Seed 488 records in the same session.
        for i in 0..MEMORY_COUNT {
            let entry = test_entry(
                session,
                &format!("benchmark wal memory shared query keyword item {}", i),
            );

            storage.store(entry).await.unwrap();
        }

        let query = Query {
            text: MATCHING_QUERY.into(),
            work_item_id: None,
            session_id: Some(session.into()),
            limit: query_limit,
            threshold,
        };

        // Warmup: excluded from measured samples.
        for _ in 0..WARMUP_COUNT {
            let results = storage.query(&query).await.unwrap();

            assert_eq!(
                results.len(),
                expected_rows,
                "query must return the expected number of rows"
            );
        }

        let mut samples: Vec<u128> = Vec::with_capacity(SAMPLE_COUNT);

        for _ in 0..SAMPLE_COUNT {
            let started = Instant::now();

            let results = storage.query(&query).await.unwrap();

            let elapsed = started.elapsed().as_micros();

            assert_eq!(
                results.len(),
                expected_rows,
                "query must return the expected number of rows"
            );

            samples.push(elapsed);
        }

        // Nearest-rank p50:
        // rank = ceil(0.50 * SAMPLE_COUNT).
        samples.sort_unstable();

        let rank = (SAMPLE_COUNT * 50).div_ceil(100);
        let p50 = samples[rank - 1];

        println!("rows={} p50={}us", expected_rows, p50);

        drop(storage);
        remove_db_files(&path);
    }
}

/// Failure injection after ALTER TABLE verifies transactional DDL rollback,
/// legacy-row preservation, and successful retry of the migration.
#[tokio::test]
async fn initialize_schema_rolls_back_ddl_failure_after_alter() {
    let path =
        std::env::temp_dir().join(format!("unit-test-schema-rollback-{}.db", Uuid::new_v4()));
    let legacy_rows = vec![
        (
            Uuid::from_u128(0x1001).to_string(),
            "legacy-session-a".to_string(),
            "legacy migration row alpha".to_string(),
            None,
            r#"{"source":"legacy-a","confidentiality_level":"public"}"#.to_string(),
            "2024-01-01T00:00:00.000000000Z".to_string(),
            3_i32,
            "2024-03-03T00:00:00.000000000Z".to_string(),
        ),
        (
            Uuid::from_u128(0x1002).to_string(),
            "legacy-session-b".to_string(),
            "legacy migration row beta".to_string(),
            Some("[0.125,-0.5,0.75]".to_string()),
            r#"{"source":"legacy-b","rev":2,"confidentiality_level":"public"}"#.to_string(),
            "2024-02-02T00:00:00.000000000Z".to_string(),
            7_i32,
            "2024-04-04T00:00:00.000000000Z".to_string(),
        ),
    ];

    let legacy_pool = SqlitePoolOptions::new()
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
    .execute(&legacy_pool)
    .await
    .unwrap();
    for (id, session, content, embedding, metadata, created_at, access_count, last_accessed) in
        &legacy_rows
    {
        sqlx::query(
                "INSERT INTO memories
                 (id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind(session)
            .bind(content)
            .bind(embedding)
            .bind(metadata)
            .bind(created_at)
            .bind(access_count)
            .bind(last_accessed)
            .execute(&legacy_pool)
            .await
            .unwrap();
    }
    legacy_pool.close().await;

    const FAILURE: &str = "F07_SCHEMA_FAILURE_AFTER_ALTER";
    let hooks = SchemaMigrationHooks {
        after_alter_work_item_id: Some(Arc::new(|stage| {
            if stage == "after_alter_work_item_id" {
                Err(FAILURE.to_string())
            } else {
                Ok(())
            }
        })),
        ..SchemaMigrationHooks::default()
    };
    let open_error = match SqliteStorage::open_with_schema_hooks(&path, &hooks).await {
        Ok(_) => panic!("open must fail after the injected schema change"),
        Err(error) => error,
    };
    assert!(
        open_error.to_string().contains(FAILURE),
        "open error must preserve injected failure identifier: {open_error}"
    );
    let inspect_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(SqliteConnectOptions::new().filename(&path))
        .await
        .unwrap();
    let rolled_back_columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(&inspect_pool)
        .await
        .unwrap();
    let rolled_back_names = rolled_back_columns
        .iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    assert_eq!(
        rolled_back_names,
        vec![
            "id",
            "session_id",
            "content",
            "embedding_json",
            "metadata_json",
            "created_at",
            "access_count",
            "last_accessed"
        ],
        "ALTER must be rolled back without duplicate or partial columns"
    );
    let rolled_back_indexes = sqlx::query("PRAGMA index_list(memories)")
        .fetch_all(&inspect_pool)
        .await
        .unwrap();
    let expected_indexes = [
        "idx_memories_work_item_last_accessed_id",
        "idx_memories_session_created",
        "idx_memories_created",
        "idx_memories_session_last_accessed_id",
        "idx_memories_last_accessed_id",
    ];
    for expected in expected_indexes {
        assert!(
            !rolled_back_indexes
                .iter()
                .any(|row| row.get::<String, _>("name") == expected),
            "failed migration must not leave index {expected}"
        );
    }

    let read_legacy_rows = |rows: Vec<sqlx::sqlite::SqliteRow>| {
        rows.iter()
            .map(|row| {
                (
                    row.get::<String, _>("id"),
                    row.get::<String, _>("session_id"),
                    row.get::<String, _>("content"),
                    row.get::<Option<String>, _>("embedding_json"),
                    row.get::<String, _>("metadata_json"),
                    row.get::<String, _>("created_at"),
                    row.get::<i32, _>("access_count"),
                    row.get::<String, _>("last_accessed"),
                )
            })
            .collect::<Vec<_>>()
    };
    let before_retry =
            sqlx::query("SELECT id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed FROM memories ORDER BY id")
                .fetch_all(&inspect_pool)
                .await
                .unwrap();
    assert_eq!(
        read_legacy_rows(before_retry),
        legacy_rows,
        "all legacy rows and values must survive failed migration"
    );
    inspect_pool.close().await;

    let storage = SqliteStorage::open(&path)
        .await
        .expect("second open must complete migration");
    let migrated_columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(storage.pool())
        .await
        .unwrap();
    let migrated_names = migrated_columns
        .iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    let unique_names = migrated_names
        .iter()
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(
        migrated_names.len(),
        unique_names.len(),
        "column names must be unique"
    );
    assert_eq!(
        migrated_names.len(),
        10,
        "legacy schema must contain its eight original columns plus work_item_id and content_hash"
    );
    assert_eq!(
        migrated_names
            .iter()
            .filter(|name| name.as_str() == "work_item_id")
            .count(),
        1
    );

    let migrated_indexes = sqlx::query("PRAGMA index_list(memories)")
        .fetch_all(storage.pool())
        .await
        .unwrap();
    for expected in expected_indexes {
        assert!(
            migrated_indexes
                .iter()
                .any(|row| row.get::<String, _>("name") == expected),
            "successful retry must create index {expected}"
        );
    }

    let migrated_rows =
            sqlx::query("SELECT id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed FROM memories ORDER BY id")
                .fetch_all(storage.pool())
                .await
                .unwrap();
    assert_eq!(
        read_legacy_rows(migrated_rows),
        legacy_rows,
        "all legacy rows must remain intact after retry"
    );

    let new_entry = test_entry("legacy-session-a", "store after migration rollback probe");
    storage.store(new_entry.clone()).await.unwrap();
    let query_results = storage
        .query(&Query {
            text: "migration rollback probe".into(),
            session_id: Some("legacy-session-a".into()),
            work_item_id: None,
            limit: 5,
            threshold: 1.0,
        })
        .await
        .unwrap();
    assert_eq!(query_results.len(), 1);
    assert_eq!(query_results[0].id, new_entry.id);

    let context = storage.inject_context("legacy-session-a").await.unwrap();
    assert!(context.contains("legacy migration row alpha"));
    assert!(context.contains("store after migration rollback probe"));

    drop(storage);
    let _ = std::fs::remove_file(path);
}

/// Failure injection after the first migration index exists in the active DDL transaction.
/// The hook receives an in-transaction PRAGMA observation proving the index was created.
#[tokio::test]
async fn initialize_schema_rolls_back_index_failure_after_first_index() {
    let path = std::env::temp_dir().join(format!("unit-test-index-rollback-{}.db", Uuid::new_v4()));
    let legacy_rows = vec![
        (
            Uuid::from_u128(0x2001).to_string(),
            "index-session-a".to_string(),
            "legacy index row alpha".to_string(),
            None,
            r#"{"source":"legacy-a","confidentiality_level":"public"}"#.to_string(),
            "2024-05-05T00:00:00.000000000Z".to_string(),
            3_i32,
            "2024-07-07T00:00:00.000000000Z".to_string(),
        ),
        (
            Uuid::from_u128(0x2002).to_string(),
            "index-session-b".to_string(),
            "legacy index row beta".to_string(),
            Some("[0.125,-0.5,0.75]".to_string()),
            r#"{"source":"legacy-b","rev":2,"confidentiality_level":"public"}"#.to_string(),
            "2024-06-06T00:00:00.000000000Z".to_string(),
            7_i32,
            "2024-08-08T00:00:00.000000000Z".to_string(),
        ),
    ];

    let legacy_pool = SqlitePoolOptions::new()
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
    .execute(&legacy_pool)
    .await
    .unwrap();
    for (id, session, content, embedding, metadata, created_at, access_count, last_accessed) in
        &legacy_rows
    {
        sqlx::query(
                "INSERT INTO memories
                 (id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind(session)
            .bind(content)
            .bind(embedding)
            .bind(metadata)
            .bind(created_at)
            .bind(access_count)
            .bind(last_accessed)
            .execute(&legacy_pool)
            .await
            .unwrap();
    }
    legacy_pool.close().await;

    const FAILURE: &str = "F08_SCHEMA_FAILURE_AFTER_FIRST_INDEX";
    let hooks = SchemaMigrationHooks {
        after_first_index_created: Some(Arc::new(|stage, first_index_exists| {
            assert_eq!(stage, "after_first_index_created");
            assert!(
                    first_index_exists,
                    "first migration index must be visible on the same transaction connection before injection"
                );
            Err(FAILURE.to_string())
        })),
        ..SchemaMigrationHooks::default()
    };
    let open_error = match SqliteStorage::open_with_schema_hooks(&path, &hooks).await {
        Ok(_) => panic!("open must fail after the first migration index is created"),
        Err(error) => error,
    };
    assert!(
        open_error.to_string().contains(FAILURE),
        "open error must preserve injected failure identifier: {open_error}"
    );
    let expected_indexes = [
        "idx_memories_work_item_last_accessed_id",
        "idx_memories_session_created",
        "idx_memories_created",
        "idx_memories_session_last_accessed_id",
        "idx_memories_last_accessed_id",
    ];
    let inspect_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(SqliteConnectOptions::new().filename(&path))
        .await
        .unwrap();
    let rolled_back_indexes = sqlx::query("PRAGMA index_list(memories)")
        .fetch_all(&inspect_pool)
        .await
        .unwrap();
    for expected in expected_indexes {
        assert!(
            !rolled_back_indexes
                .iter()
                .any(|row| row.get::<String, _>("name") == expected),
            "failed migration must roll back index {expected}"
        );
    }
    let rolled_back_columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(&inspect_pool)
        .await
        .unwrap();
    assert!(
        !rolled_back_columns
            .iter()
            .any(|row| row.get::<String, _>("name") == "work_item_id"),
        "ALTER must roll back together with index creation"
    );

    let read_legacy_rows = |rows: Vec<sqlx::sqlite::SqliteRow>| {
        rows.iter()
            .map(|row| {
                (
                    row.get::<String, _>("id"),
                    row.get::<String, _>("session_id"),
                    row.get::<String, _>("content"),
                    row.get::<Option<String>, _>("embedding_json"),
                    row.get::<String, _>("metadata_json"),
                    row.get::<String, _>("created_at"),
                    row.get::<i32, _>("access_count"),
                    row.get::<String, _>("last_accessed"),
                )
            })
            .collect::<Vec<_>>()
    };
    let expected_legacy_rows = legacy_rows.clone();
    let before_retry =
            sqlx::query("SELECT id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed FROM memories ORDER BY id")
                .fetch_all(&inspect_pool)
                .await
                .unwrap();
    assert_eq!(
        read_legacy_rows(before_retry),
        expected_legacy_rows,
        "legacy rows and all requested values must survive failed migration"
    );
    inspect_pool.close().await;

    let storage = SqliteStorage::open(&path)
        .await
        .expect("reopening without the hook must complete migration");
    let migrated_columns = sqlx::query("PRAGMA table_info(memories)")
        .fetch_all(storage.pool())
        .await
        .unwrap();
    assert!(
        migrated_columns
            .iter()
            .any(|row| row.get::<String, _>("name") == "work_item_id"),
        "successful retry must add work_item_id"
    );
    let migrated_indexes = sqlx::query("PRAGMA index_list(memories)")
        .fetch_all(storage.pool())
        .await
        .unwrap();
    for expected in expected_indexes {
        assert!(
            migrated_indexes
                .iter()
                .any(|row| row.get::<String, _>("name") == expected),
            "successful retry must create index {expected}"
        );
    }
    let after_retry =
            sqlx::query("SELECT id, session_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed FROM memories ORDER BY id")
                .fetch_all(storage.pool())
                .await
                .unwrap();
    assert_eq!(
        read_legacy_rows(after_retry),
        expected_legacy_rows,
        "legacy rows must remain intact after successful retry"
    );

    let mut new_entry = test_entry("index-session-a", "scoped index migration probe");
    new_entry.work_item_id = Some("work-item-f08".into());
    storage.store(new_entry.clone()).await.unwrap();
    let scoped_results = storage
        .query(&Query {
            text: "scoped index migration probe".into(),
            session_id: Some("index-session-a".into()),
            work_item_id: Some("work-item-f08".into()),
            limit: 5,
            threshold: 1.0,
        })
        .await
        .unwrap();
    assert_eq!(scoped_results.len(), 1);
    assert_eq!(scoped_results[0].id, new_entry.id);
    assert_eq!(
        scoped_results[0].work_item_id.as_deref(),
        Some("work-item-f08")
    );

    let context = storage.inject_context("index-session-a").await.unwrap();
    assert!(context.contains("legacy index row alpha"));
    assert!(context.contains("scoped index migration probe"));

    drop(storage);
    let _ = std::fs::remove_file(path);
}
