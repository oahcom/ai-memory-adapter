use super::*;

// Serialize schema creation and migration across independent processes. BEGIN IMMEDIATE
// acquires SQLite's reserved write lock before inspecting the schema, so a second
// opener re-checks the column only after the first migration has committed.
pub(super) async fn initialize_schema(
    pool: &SqlitePool,
    #[cfg(any(test, feature = "test-support"))] hooks: Option<
        &crate::test_support::SchemaMigrationHooks,
    >,
) -> AdapterResult<()> {
    let mut connection = pool.acquire().await.map_err(storage_error)?;
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

    let migration = async {
        // V2-DB-17: the MA database schema version is independent of the
        // protocol version and is stored in SQLite's application-owned
        // user_version field.
        //
        // This check MUST precede every schema DDL statement. BEGIN IMMEDIATE
        // already holds the reserved write lock, so the inspected version
        // cannot be concurrently advanced by another writer before commit.
        let schema_version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut *connection)
            .await
            .map_err(storage_error)?;

        if schema_version > CURRENT_SCHEMA_VERSION {
            return Err(AdapterError::Storage(format!(
                "unsupported database schema version: found {schema_version}, \
                 maximum supported version is {CURRENT_SCHEMA_VERSION}"
            )));
        }

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS memories (
                id TEXT PRIMARY KEY NOT NULL,
                session_id TEXT NOT NULL,
                work_item_id TEXT,
                content TEXT NOT NULL,
                embedding_json TEXT,
                metadata_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                access_count INTEGER NOT NULL CHECK (access_count >= 0),
                last_accessed TEXT NOT NULL
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // This table is exclusively the v0.1 store-path request receipt.
        // Its memory_id references memories(id), not typed_memories(memory_id).
        // The contract §11.2 typed store_receipts table is owned by WI-02;
        // the two receipt mechanisms MUST NOT be merged.
        //
        // v0.1 scope binding consists of work_item_id + session_id. These are
        // deliberately retained as separate columns rather than pretending
        // they are the v0.2 canonical {work_item_id, repository} scope_key.
        // No content-hash-based uniqueness constraint is introduced here.
        let receipt_table_exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table' AND name = 'memory_idempotency'",
        )
        .fetch_one(&mut *connection)
        .await
        .map_err(storage_error)?;

        if receipt_table_exists == 0 {
            sqlx::query(
                "CREATE TABLE memory_idempotency (
                    request_id TEXT PRIMARY KEY NOT NULL,
                    work_item_id TEXT NOT NULL,
                    session_id TEXT NOT NULL,
                    payload_digest TEXT NOT NULL,
                    memory_id TEXT NOT NULL UNIQUE,
                    created_at TEXT NOT NULL,
                    FOREIGN KEY(memory_id) REFERENCES memories(id) ON DELETE CASCADE
                )",
            )
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;
        } else {
            let receipt_columns = sqlx::query("PRAGMA table_info(memory_idempotency)")
                .fetch_all(&mut *connection)
                .await
                .map_err(storage_error)?;

            let has_request_id = receipt_columns
                .iter()
                .any(|row| row.get::<String, _>("name") == "request_id");

            let has_legacy_key = receipt_columns
                .iter()
                .any(|row| row.get::<String, _>("name") == "idempotency_key");

            if !has_request_id && has_legacy_key {
                // Preserve every historical receipt, including receipts whose
                // digest is not canonical. Such receipts remain present but
                // are fail-closed by store_idempotent during replay.
                sqlx::query(
                    "ALTER TABLE memory_idempotency
                     RENAME TO memory_idempotency_legacy",
                )
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;

                sqlx::query(
                    "CREATE TABLE memory_idempotency (
                        request_id TEXT PRIMARY KEY NOT NULL,
                        work_item_id TEXT NOT NULL,
                        session_id TEXT NOT NULL,
                        payload_digest TEXT NOT NULL,
                        memory_id TEXT NOT NULL UNIQUE,
                        created_at TEXT NOT NULL,
                        FOREIGN KEY(memory_id) REFERENCES memories(id) ON DELETE CASCADE
                    )",
                )
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;

                sqlx::query(
                    "INSERT INTO memory_idempotency
                        (request_id, work_item_id, session_id,
                         payload_digest, memory_id, created_at)
                     SELECT idempotency_key, work_item_id, session_id,
                            payload_digest, memory_id, created_at
                     FROM memory_idempotency_legacy",
                )
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;

                let old_count: i64 =
                    sqlx::query_scalar("SELECT COUNT(*) FROM memory_idempotency_legacy")
                        .fetch_one(&mut *connection)
                        .await
                        .map_err(storage_error)?;

                let new_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memory_idempotency")
                    .fetch_one(&mut *connection)
                    .await
                    .map_err(storage_error)?;

                if old_count != new_count {
                    return Err(AdapterError::Storage(format!(
                        "receipt migration row count mismatch: old={old_count}, new={new_count}"
                    )));
                }
            } else if !has_request_id {
                return Err(AdapterError::Storage(
                    "memory_idempotency has neither request_id nor idempotency_key".into(),
                ));
            }
        }

        // This check intentionally happens after BEGIN IMMEDIATE. Another process
        // may have migrated while this connection was waiting for the write lock.
        let columns = sqlx::query("PRAGMA table_info(memories)")
            .fetch_all(&mut *connection)
            .await
            .map_err(storage_error)?;
        let has_work_item_id = columns
            .iter()
            .any(|row| row.get::<String, _>("name") == "work_item_id");
        if !has_work_item_id {
            sqlx::query("ALTER TABLE memories ADD COLUMN work_item_id TEXT")
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;
            #[cfg(any(test, feature = "test-support"))]
            if let Some(hook) = hooks.and_then(|hooks| hooks.after_alter_work_item_id.as_ref()) {
                hook("after_alter_work_item_id").map_err(|error| {
                    AdapterError::Storage(format!("test schema hook injected failure: {error}"))
                })?;
            }
        }

        // B2-STAGE-1 added the nullable column; B2-STAGE-2 fills it on write.
        // Still no unique index and no NOT NULL: duplicates remain storable.
        let has_content_hash = columns
            .iter()
            .any(|row| row.get::<String, _>("name") == "content_hash");
        if !has_content_hash {
            sqlx::query("ALTER TABLE memories ADD COLUMN content_hash TEXT")
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;
        }

        // Content hashes are not record identity: two records may share
        // (work_item_id, content_hash) (v0.2 V2-DEDUP-01/V2-DEDUP-05). Drop the
        // legacy unique index a previous build may have installed, and keep only
        // a non-unique index for lookups and the audit.
        sqlx::query("DROP INDEX IF EXISTS ux_memories_work_item_content_hash")
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_memories_work_item_content_hash
             ON memories(work_item_id, content_hash)
             WHERE content_hash IS NOT NULL",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_memories_work_item_last_accessed_id
             ON memories(work_item_id, last_accessed DESC, id DESC)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = hooks.and_then(|hooks| hooks.after_first_index_created.as_ref()) {
            let indexes = sqlx::query("PRAGMA index_list(memories)")
                .fetch_all(&mut *connection)
                .await
                .map_err(storage_error)?;
            let first_index_exists = indexes.iter().any(|row| {
                row.get::<String, _>("name") == "idx_memories_work_item_last_accessed_id"
            });
            hook("after_first_index_created", first_index_exists).map_err(|error| {
                AdapterError::Storage(format!("test schema hook injected failure: {error}"))
            })?;
        }

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_memories_session_created
             ON memories(session_id, created_at DESC)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_memories_created ON memories(created_at)")
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_memories_session_last_accessed_id
             ON memories(session_id, last_accessed DESC, id DESC)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_memories_last_accessed_id
             ON memories(last_accessed DESC, id DESC)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // Flat v0.2 receipts are deliberately independent of the v0.1
        // memory_idempotency request-receipt table.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS flat_store_idempotency (
                scope TEXT NOT NULL,
                idempotency_key TEXT NOT NULL,
                payload_digest TEXT NOT NULL,
                operation_type TEXT NOT NULL DEFAULT 'store',
                memory_id TEXT NOT NULL UNIQUE,
                created_at TEXT NOT NULL,
                PRIMARY KEY (scope, idempotency_key, payload_digest),
                UNIQUE (scope, idempotency_key),
                FOREIGN KEY(memory_id) REFERENCES memories(id) ON DELETE CASCADE
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // v0.1 typed-engineering storage. It remains the backing store for
        // `storage::typed_memory_v01` (still used by `storage::structured` and
        // `context::compile`) until those callers move to `typed_memories`.
        // Keep this DDL inside the same BEGIN IMMEDIATE transaction as the
        // legacy schema migration so a failure rolls back both changes.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS engineering_memories (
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
                )
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_eng_memory_work_item_type_status
             ON engineering_memories(
                 work_item_id, memory_type, status, memory_id
             )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_eng_memory_work_item_captured
             ON engineering_memories(
                 work_item_id, captured_at DESC, memory_id
             )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_eng_memory_supersedes
             ON engineering_memories(work_item_id, supersedes)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS engineering_memory_receipts (
                receipt_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                memory_id TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                write_status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                FOREIGN KEY(memory_id)
                    REFERENCES engineering_memories(memory_id)
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // Provenance is normalized independently of metadata_json so B07
        // identity/content dedup and ancestry reload verification survive
        // storage-boundary round trips. This is not request idempotency.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS engineering_provenance_nodes (
                provenance_node_id TEXT PRIMARY KEY NOT NULL,
                object_id TEXT NOT NULL UNIQUE,
                content_digest TEXT NOT NULL CHECK (
                    length(content_digest) = 64
                    AND content_digest NOT GLOB '*[^0-9a-f]*'
                ),
                canonical_digest TEXT NOT NULL CHECK (
                    length(canonical_digest) = 64
                    AND canonical_digest NOT GLOB '*[^0-9a-f]*'
                ),
                node_json TEXT NOT NULL,
                content BLOB NOT NULL,
                UNIQUE(provenance_node_id, content_digest)
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_engineering_provenance_content
             ON engineering_provenance_nodes(content_digest)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // Backfill the normalized provenance ledger for databases created
        // before Phase 2B. Invalid or incomplete legacy nodes are deliberately
        // not blessed; subsequent structured reads fail closed for them.
        let legacy_provenance_rows = sqlx::query(
            "SELECT memory_id, content, metadata_json FROM engineering_memories
             WHERE json_valid(metadata_json)",
        )
        .fetch_all(&mut *connection)
        .await
        .map_err(storage_error)?;
        for row in legacy_provenance_rows {
            let memory_id: String = row.try_get("memory_id").map_err(storage_error)?;
            let content: String = row.try_get("content").map_err(storage_error)?;
            let metadata_json: String = row.try_get("metadata_json").map_err(storage_error)?;
            let Ok(metadata) = serde_json::from_str::<serde_json::Value>(&metadata_json) else {
                continue;
            };
            let Some(value) = metadata.get("provenance_node") else {
                continue;
            };
            let Ok(node) =
                serde_json::from_value::<crate::provenance::ProvenanceNode>(value.clone())
            else {
                continue;
            };
            if node.object_id != memory_id || node.verify_content(content.as_bytes()).is_err() {
                continue;
            }
            let Ok(canonical_digest) = node.canonical_digest() else {
                continue;
            };
            if metadata
                .get("provenance_node_digest")
                .and_then(serde_json::Value::as_str)
                != Some(canonical_digest.as_str())
            {
                continue;
            }
            sqlx::query(
                "INSERT OR IGNORE INTO engineering_provenance_nodes (
                    provenance_node_id, object_id, content_digest, canonical_digest,
                    node_json, content
                 ) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&node.provenance_node_id)
            .bind(&node.object_id)
            .bind(&node.content_digest.value)
            .bind(&canonical_digest)
            .bind(serde_json::to_string(&node).map_err(storage_error)?)
            .bind(content.as_bytes())
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;
        }

        // Continue the v0.2 schema and migration work in its own module.
        super::schema_v2::apply_v2_schema_and_migrations(&mut connection).await?;
        // Publish the MA schema version only after every schema component,
        // including BrokerStore, has been initialized successfully.
        // This statement participates in the same transaction as all DDL.
        // Reopening a version-1 database writes the same value and is
        // therefore idempotent (V2-DB-18).
        let version_update = format!("PRAGMA user_version = {CURRENT_SCHEMA_VERSION}");
        sqlx::query(&version_update)
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

        Ok::<(), AdapterError>(())
    }
    .await;

    match migration {
        Ok(()) => {
            sqlx::query("COMMIT")
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;
            Ok(())
        }
        Err(error) => {
            let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
            Err(error)
        }
    }
}
