//! SQLite-backed memory storage.

#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;
use std::{collections::HashSet, path::Path, time::Duration};

use chrono::{DateTime, SecondsFormat, Utc};
use sha2::Digest;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
    Row, SqlitePool,
};
use uuid::Uuid;

use super::sqlite_permissions::{prepare_database_path, secure_database_artifacts};
use crate::adapter::{AdapterError, AdapterResult, MemoryAdapter, MemoryEntry, Query};
use crate::capability::VerifiedCapability;
use crate::context::{exposure::legacy_context_metadata_is_safe, injector::escape_context_content};
use crate::storage::structured::StructuredPrincipal;

/// Result of looking up a flat v0.2 store idempotency receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlatStoreStatus {
    Persisted {
        memory_id: Uuid,
        operation_type: String,
        payload_digest: String,
    },
    NotFound,
    IdempotencyConflict,
}

/// Compute the SO-compatible canonical digest for a flat v0.2 store payload.
///
/// Object keys are recursively sorted by their UTF-8 bytes. JSON is compact,
/// contains raw UTF-8, and has no BOM or trailing newline.
pub fn compute_flat_v02_payload_digest(
    work_item_id: &str,
    session_id: &str,
    content: &str,
    provenance: &serde_json::Value,
    metadata: &serde_json::Map<String, serde_json::Value>,
) -> AdapterResult<String> {
    let canonical_metadata = metadata
        .iter()
        .filter(|(key, _)| key.as_str() != "_so_contract")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<serde_json::Map<_, _>>();

    let canonical_payload = serde_json::json!({
        "content": content,
        "metadata": canonical_metadata,
        "provenance": {
            "captured_at": provenance.get("captured_at").cloned().unwrap_or(serde_json::Value::Null),
            "source_id": provenance.get("source_id").cloned().unwrap_or(serde_json::Value::Null),
            "source_type": provenance.get("source_type").cloned().unwrap_or(serde_json::Value::Null),
        },
        "session_id": session_id,
        "work_item_id": work_item_id,
    });

    let mut canonical_bytes = Vec::new();
    write_canonical_json(&canonical_payload, &mut canonical_bytes)?;
    Ok(hex::encode(sha2::Sha256::digest(&canonical_bytes)))
}

fn write_canonical_json(
    value: &serde_json::Value,
    output: &mut Vec<u8>,
) -> Result<(), serde_json::Error> {
    match value {
        serde_json::Value::Object(object) => {
            output.push(b'{');
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
            for (index, key) in keys.into_iter().enumerate() {
                if index != 0 {
                    output.push(b',');
                }
                serde_json::to_writer(&mut *output, key)?;
                output.push(b':');
                write_canonical_json(&object[key], output)?;
            }
            output.push(b'}');
        }
        serde_json::Value::Array(items) => {
            output.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    output.push(b',');
                }
                write_canonical_json(item, output)?;
            }
            output.push(b']');
        }
        _ => serde_json::to_writer(output, value)?,
    }
    Ok(())
}

/// SQLite implementation of MemoryAdapter.
/// Maximum number of candidate records fetched from the database for scoring.
/// The query() function loads at most this many records before applying
/// relevance scoring and truncating to the caller's requested limit.
/// This bounds memory usage and the number of candidates scored in Rust.
/// Note: this bounds fetched/scored rows, not necessarily database rows examined;
/// the composite indexes ensure the database can serve the bounded query efficiently.
pub const MAX_QUERY_CANDIDATES: usize = 1000;

/// Latest MA-owned SQLite schema version supported by this binary.
pub const CURRENT_SCHEMA_VERSION: i64 = 1;

pub struct SqliteStorage {
    pool: SqlitePool,
    #[cfg(any(test, feature = "test-support"))]
    query_observer: Mutex<QueryCandidateObservation>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct QueryCandidateObservation {
    count: usize,
    ids: Vec<Uuid>,
}

// Serialize schema creation and migration across independent processes. BEGIN IMMEDIATE
// acquires SQLite's reserved write lock before inspecting the schema, so a second
// opener re-checks the column only after the first migration has committed.
async fn initialize_schema(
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
            let Some(value) = metadata.get("provenance_node") else { continue };
            let Ok(node) = serde_json::from_value::<crate::provenance::ProvenanceNode>(value.clone()) else {
                continue;
            };
            if node.object_id != memory_id || node.verify_content(content.as_bytes()).is_err() {
                continue;
            }
            let Ok(canonical_digest) = node.canonical_digest() else { continue };
            if metadata.get("provenance_node_digest").and_then(serde_json::Value::as_str)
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

        // v0.2 typed-memory storage. This is independent of the v0.1 `memories`
        // table and its request-receipt mechanism.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS typed_memories (
                memory_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                repository TEXT NOT NULL,
                kind TEXT NOT NULL CHECK (kind IN (
                    'invariant',
                    'ruling',
                    'open_finding',
                    'attempt_record',
                    'anti_pattern',
                    'exact_anchor',
                    'frozen_spec',
                    'deterministic_check_output'
                )),
                identity_key TEXT NOT NULL,
                schema_version INTEGER NOT NULL CHECK (schema_version = 1),
                content_hash TEXT NOT NULL CHECK (
                    length(content_hash) = 64
                    AND content_hash NOT GLOB '*[^0-9a-f]*'
                ),
                created_at TEXT NOT NULL,
                created_by_json TEXT NOT NULL,
                provenance_json TEXT NOT NULL,
                verification_status TEXT NOT NULL CHECK (
                    verification_status IN ('unverified', 'verified', 'rejected')
                ),
                payload_json TEXT NOT NULL,
                provenance_node_id TEXT,
                provenance_node_digest TEXT,
                UNIQUE(work_item_id, repository, kind, identity_key)
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_typed_memories_work_item_kind_created
             ON typed_memories(work_item_id, kind, created_at DESC, memory_id)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_typed_memories_work_item_verification
             ON typed_memories(work_item_id, verification_status, created_at DESC)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS store_receipts (
                request_id TEXT PRIMARY KEY NOT NULL,
                request_digest TEXT NOT NULL CHECK (
                    length(request_digest) = 64
                    AND request_digest NOT GLOB '*[^0-9a-f]*'
                ),
                scope_key TEXT NOT NULL CHECK (
                    length(scope_key) = 64
                    AND scope_key NOT GLOB '*[^0-9a-f]*'
                ),
                memory_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(scope_key, request_id),
                FOREIGN KEY(memory_id) REFERENCES typed_memories(memory_id)
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_store_receipts_memory_id
             ON store_receipts(memory_id)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // Owner-defined migration rejection audit table. Column names and order are
        // intentionally fixed to the approved definition.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS engineering_memory_migration_rejects (
                reject_id TEXT PRIMARY KEY NOT NULL,
                legacy_memory_id TEXT NOT NULL,
                legacy_work_item_id TEXT,
                legacy_memory_type TEXT,
                legacy_status TEXT,
                reason TEXT NOT NULL CHECK (reason IN (
                    'UNMAPPABLE_KIND',
                    'INVALID_TYPED_MEMORY',
                    'INVALID_WORK_ITEM_ID',
                    'INVALID_CONTENT_HASH',
                    'IDENTITY_CONFLICT'
                )),
                detail TEXT NOT NULL,
                legacy_row_json TEXT NOT NULL,
                rejected_at TEXT NOT NULL
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // Detect the historical UNIQUE(work_item_id, content_hash) constraint by
        // inspecting the actual unique indexes and their ordered member columns.
        // Do not infer its presence from an index name: SQLite may call it
        // sqlite_autoindex_engineering_memories_N.
        let mut legacy_content_hash_unique = false;
        let legacy_table_exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table' AND name = 'engineering_memories'",
        )
        .fetch_one(&mut *connection)
        .await
        .map_err(storage_error)?;

        if legacy_table_exists != 0 {
            let indexes = sqlx::query("PRAGMA index_list('engineering_memories')")
                .fetch_all(&mut *connection)
                .await
                .map_err(storage_error)?;

            for index in indexes {
                let unique: i64 = index.try_get("unique").map_err(storage_error)?;
                if unique != 1 {
                    continue;
                }

                let index_name: String = index.try_get("name").map_err(storage_error)?;
                // PRAGMA does not accept a bound parameter for the index identifier.
                // Quote it as an SQLite identifier, escaping embedded double quotes.
                let quoted = index_name.replace('"', "\"\"");
                let pragma = format!("PRAGMA index_info(\"{quoted}\")");
                let members = sqlx::query(&pragma)
                    .fetch_all(&mut *connection)
                    .await
                    .map_err(storage_error)?;

                let columns: Vec<String> = members
                    .iter()
                    .map(|row| row.try_get::<String, _>("name").map_err(storage_error))
                    .collect::<Result<_, _>>()?;

                if columns == ["work_item_id".to_string(), "content_hash".to_string()] {
                    legacy_content_hash_unique = true;
                    break;
                }
            }

            // No old record is assumed to be equivalent to a v0.2 record. In
            // particular, legacy finding_code is not finding_id, and legacy Anchor
            // lacks the v0.2 tool_name/tool_output_digest evidence fields. Preserve
            // every legacy column/value in the audit JSON and reject these rows.
            let legacy_rows = sqlx::query(
                "SELECT
                    memory_id,
                    work_item_id,
                    memory_type,
                    status,
                    json_object(
                        'memory_id', memory_id,
                        'work_item_id', work_item_id,
                        'memory_type', memory_type,
                        'schema_version', schema_version,
                        'content', content,
                        'status', status,
                        'source_type', source_type,
                        'source_id', source_id,
                        'author_role', author_role,
                        'captured_at', captured_at,
                        'content_hash', content_hash,
                        'supersedes', supersedes,
                        'type_data_json', type_data_json,
                        'metadata_json', metadata_json,
                        'created_at', created_at
                    ) AS legacy_row_json
                 FROM engineering_memories",
            )
            .fetch_all(&mut *connection)
            .await
            .map_err(storage_error)?;

            for row in legacy_rows {
                let legacy_memory_id: String =
                    row.try_get("memory_id").map_err(storage_error)?;
                let already_rejected: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM engineering_memory_migration_rejects
                     WHERE legacy_memory_id = ? AND reason = 'UNMAPPABLE_KIND'",
                )
                .bind(&legacy_memory_id)
                .fetch_one(&mut *connection)
                .await
                .map_err(storage_error)?;

                if already_rejected != 0 {
                    continue;
                }

                let legacy_work_item_id: Option<String> =
                    row.try_get("work_item_id").map_err(storage_error)?;
                let legacy_memory_type: Option<String> =
                    row.try_get("memory_type").map_err(storage_error)?;
                let legacy_status: Option<String> =
                    row.try_get("status").map_err(storage_error)?;
                let legacy_row_json: String =
                    row.try_get("legacy_row_json").map_err(storage_error)?;

                // UUIDv4 is generated only for the first insertion. The existence
                // check above makes repeated migration runs idempotent while this
                // whole migration remains serialized by BEGIN IMMEDIATE.
                let reject_id = Uuid::new_v4().to_string();
                let rejected_at =
                    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

                sqlx::query(
                    "INSERT INTO engineering_memory_migration_rejects (
                        reject_id, legacy_memory_id, legacy_work_item_id,
                        legacy_memory_type, legacy_status, reason, detail,
                        legacy_row_json, rejected_at
                     ) VALUES (?, ?, ?, ?, ?, 'UNMAPPABLE_KIND', ?, ?, ?)",
                )
                .bind(reject_id)
                .bind(legacy_memory_id)
                .bind(legacy_work_item_id)
                .bind(legacy_memory_type)
                .bind(legacy_status)
                .bind(
                    "Legacy v0.1 payload has no proven field-for-field equivalent in the v0.2 typed-memory contract.",
                )
                .bind(legacy_row_json)
                .bind(rejected_at)
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;
            }

            // The v0.1 table is left in place, still backing `typed_memory_v01`.
            // Its historical UNIQUE(work_item_id, content_hash) constraint is not
            // copied into `typed_memories`, whose only logical uniqueness rule is
            // the four-column identity constraint above.
            let _legacy_had_content_hash_unique = legacy_content_hash_unique;
        }

        // Remove the historical UNIQUE(work_item_id, content_hash) constraint
        // from both v0.1 tables. The legacy-row audit above deliberately runs
        // before this rebuild so it observes the original table and its rows.
        //
        // Detect the constraint by its exact ordered columns, never by the
        // SQLite-generated autoindex name.
        let mut engineering_memories_has_hash_unique = false;
        let mut engineering_memory_receipts_has_hash_unique = false;

        for (table, found) in [
            (
                "engineering_memories",
                &mut engineering_memories_has_hash_unique,
            ),
            (
                "engineering_memory_receipts",
                &mut engineering_memory_receipts_has_hash_unique,
            ),
        ] {
            let indexes = sqlx::query(&format!("PRAGMA index_list('{table}')"))
                .fetch_all(&mut *connection)
                .await
                .map_err(storage_error)?;

            for index in indexes {
                let unique: i64 = index.try_get("unique").map_err(storage_error)?;
                if unique != 1 {
                    continue;
                }

                let index_name: String = index.try_get("name").map_err(storage_error)?;
                let quoted = index_name.replace('"', "\"\"");
                let pragma = format!("PRAGMA index_info(\"{quoted}\")");

                let members = sqlx::query(&pragma)
                    .fetch_all(&mut *connection)
                    .await
                    .map_err(storage_error)?;

                let columns: Vec<Option<String>> = members
                    .iter()
                    .map(|row| {
                        row.try_get::<Option<String>, _>("name")
                            .map_err(storage_error)
                    })
                    .collect::<Result<_, _>>()?;

                if columns
                    == vec![
                        Some("work_item_id".to_owned()),
                        Some("content_hash".to_owned()),
                    ]
                {
                    *found = true;
                    break;
                }
            }
        }

        if engineering_memories_has_hash_unique || engineering_memory_receipts_has_hash_unique {
            // Record row counts before changing either table. These checks are
            // intentionally inside the same BEGIN IMMEDIATE transaction.
            let memories_before: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
                    .fetch_one(&mut *connection)
                    .await
                    .map_err(storage_error)?;

            let receipts_before: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
                    .fetch_one(&mut *connection)
                    .await
                    .map_err(storage_error)?;

            // Build the replacement parent table without the historical
            // content-hash uniqueness rule.
            sqlx::query(
                "CREATE TABLE engineering_memories__dedup_new (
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
                "INSERT INTO engineering_memories__dedup_new (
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
                 )
                 SELECT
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
                 FROM engineering_memories",
            )
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

            // Back up receipts into a temporary table without a foreign key.
            // The old child table must be dropped before its referenced parent.
            sqlx::query(
                "CREATE TEMP TABLE engineering_memory_receipts__dedup_backup AS
                 SELECT
                    receipt_id,
                    work_item_id,
                    memory_id,
                    content_hash,
                    write_status,
                    created_at
                 FROM engineering_memory_receipts",
            )
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

            // Drop child first, then parent. The replacement parent is renamed
            // back to the original name before the replacement child is created.
            sqlx::query("DROP TABLE engineering_memory_receipts")
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;

            sqlx::query("DROP TABLE engineering_memories")
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;

            sqlx::query(
                "ALTER TABLE engineering_memories__dedup_new
                 RENAME TO engineering_memories",
            )
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

            // Recreate the child table without the old hash uniqueness rule.
            // Deliberately do not add UNIQUE(memory_id): that would introduce
            // a new one-receipt-per-memory restriction.
            sqlx::query(
                "CREATE TABLE engineering_memory_receipts (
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

            sqlx::query(
                "INSERT INTO engineering_memory_receipts (
                    receipt_id,
                    work_item_id,
                    memory_id,
                    content_hash,
                    write_status,
                    created_at
                 )
                 SELECT
                    receipt_id,
                    work_item_id,
                    memory_id,
                    content_hash,
                    write_status,
                    created_at
                 FROM engineering_memory_receipts__dedup_backup",
            )
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

            sqlx::query("DROP TABLE engineering_memory_receipts__dedup_backup")
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;

            // DROP TABLE also drops the old table's ordinary indexes. Restore
            // all three indexes that were defined for engineering_memories.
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

            // Verify that neither table lost or gained rows.
            let memories_after: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
                    .fetch_one(&mut *connection)
                    .await
                    .map_err(storage_error)?;

            let receipts_after: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
                    .fetch_one(&mut *connection)
                    .await
                    .map_err(storage_error)?;

            if memories_before != memories_after {
                return Err(AdapterError::Storage(format!(
                    "engineering_memories row count changed during dedup migration: before={memories_before}, after={memories_after}"
                )));
            }

            if receipts_before != receipts_after {
                return Err(AdapterError::Storage(format!(
                    "engineering_memory_receipts row count changed during dedup migration: before={receipts_before}, after={receipts_after}"
                )));
            }
        }

        // Verify referential integrity after the optional rebuild. This is
        // intentionally unconditional, so a previously migrated database is
        // checked too.
        let foreign_key_violations = sqlx::query("PRAGMA foreign_key_check")
            .fetch_all(&mut *connection)
            .await
            .map_err(storage_error)?;

        if !foreign_key_violations.is_empty() {
            return Err(AdapterError::Storage(format!(
                "foreign_key_check failed after engineering-memory dedup migration: {} violation(s)",
                foreign_key_violations.len()
            )));
        }

        // Final schema verification for both tables. A unique index is
        // forbidden only when its ordered columns are exactly
        // (work_item_id, content_hash).
        for table in ["engineering_memories", "engineering_memory_receipts"] {
            let indexes = sqlx::query(&format!("PRAGMA index_list('{table}')"))
                .fetch_all(&mut *connection)
                .await
                .map_err(storage_error)?;

            for index in indexes {
                let unique: i64 = index.try_get("unique").map_err(storage_error)?;
                if unique != 1 {
                    continue;
                }

                let index_name: String = index.try_get("name").map_err(storage_error)?;
                let quoted = index_name.replace('"', "\"\"");
                let pragma = format!("PRAGMA index_info(\"{quoted}\")");

                let members = sqlx::query(&pragma)
                    .fetch_all(&mut *connection)
                    .await
                    .map_err(storage_error)?;

                let columns: Vec<Option<String>> = members
                    .iter()
                    .map(|row| {
                        row.try_get::<Option<String>, _>("name")
                            .map_err(storage_error)
                    })
                    .collect::<Result<_, _>>()?;

                if columns
                    == vec![
                        Some("work_item_id".to_owned()),
                        Some("content_hash".to_owned()),
                    ]
                {
                    return Err(AdapterError::Storage(format!(
                        "{table} still has forbidden UNIQUE(work_item_id, content_hash) index"
                    )));
                }
            }
        }

        // Rotation state is authoritative and independent of memories.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS rotation_state_packs (
                state_pack_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                idempotency_key TEXT NOT NULL,
                head_sha TEXT NOT NULL,
                open_findings_hash TEXT NOT NULL,
                attempt_round INTEGER NOT NULL CHECK(attempt_round >= 0),
                content_hash TEXT NOT NULL,
                total_parts INTEGER NOT NULL CHECK(total_parts > 0),
                completed_parts INTEGER NOT NULL DEFAULT 0
                    CHECK(completed_parts >= 0),
                status TEXT NOT NULL
                    CHECK(status IN ('pending', 'complete')),
                created_at TEXT NOT NULL,
                UNIQUE(work_item_id, idempotency_key)
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS rotation_state_pack_parts (
                state_pack_id TEXT NOT NULL,
                part INTEGER NOT NULL CHECK(part > 0),
                total INTEGER NOT NULL CHECK(total > 0),
                content_hash TEXT NOT NULL,
                content TEXT NOT NULL,
                PRIMARY KEY(state_pack_id, part),
                FOREIGN KEY(state_pack_id)
                    REFERENCES rotation_state_packs(state_pack_id)
                    ON DELETE CASCADE
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_rotation_packs_work_item_status
             ON rotation_state_packs(work_item_id, status, created_at)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // WI-07 convergence control data is additive. These tables are
        // created inside the existing BEGIN IMMEDIATE migration transaction.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS convergence_events (
                event_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                sequence INTEGER NOT NULL CHECK(sequence > 0),
                state TEXT NOT NULL CHECK(state IN (
                    'INTAKE', 'SPEC_FROZEN', 'IMPLEMENTING', 'CI_VERIFYING',
                    'INDEPENDENT_REVIEW', 'BOUNDED_FIX', 'MERGE_GATED', 'MERGED'
                )),
                recorded_at TEXT NOT NULL,
                source TEXT NOT NULL,
                base_sha TEXT,
                head_sha TEXT,
                vector_json TEXT NOT NULL,
                fix_round INTEGER NOT NULL CHECK(fix_round >= 0),
                error_fingerprints_json TEXT NOT NULL,
                fuse_state_json TEXT NOT NULL,
                UNIQUE(work_item_id, sequence)
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_convergence_events_work_item_sequence
             ON convergence_events(work_item_id, sequence)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS convergence_evaluation_state (
                work_item_id TEXT PRIMARY KEY NOT NULL,
                state_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS convergence_fix_rounds (
                record_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                fix_round INTEGER NOT NULL CHECK(fix_round > 0),
                attempt_record_id TEXT NOT NULL,
                head_sha TEXT,
                recorded_at TEXT NOT NULL,
                UNIQUE(work_item_id, fix_round)
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_convergence_fix_rounds_work_item
             ON convergence_fix_rounds(work_item_id, fix_round)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS convergence_fingerprints (
                work_item_id TEXT NOT NULL,
                fingerprint TEXT NOT NULL
                    CHECK(length(fingerprint) = 64
                      AND fingerprint NOT GLOB '*[^0-9a-f]*'),
                created_at TEXT NOT NULL,
                PRIMARY KEY(work_item_id, fingerprint)
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS convergence_fingerprint_occurrences (
                occurrence_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                fingerprint TEXT NOT NULL,
                attempt_record_id TEXT,
                anchor_id TEXT,
                observed_at TEXT NOT NULL,
                source_event_id TEXT,
                FOREIGN KEY(work_item_id, fingerprint)
                    REFERENCES convergence_fingerprints(work_item_id, fingerprint)
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_convergence_fingerprint_occurrences_lookup
             ON convergence_fingerprint_occurrences(
                 work_item_id, fingerprint, observed_at, occurrence_id
             )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS convergence_fuses (
                fuse_event_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                sequence INTEGER NOT NULL CHECK(sequence > 0),
                status TEXT NOT NULL CHECK(status IN ('armed', 'triggered', 'released')),
                reason TEXT CHECK(reason IS NULL OR reason IN (
                    'max_fix_rounds', 'error_fingerprint_repeat',
                    'session_rotate', 'owner_override'
                )),
                recorded_at TEXT NOT NULL,
                triggered_at TEXT,
                trigger_event_id TEXT,
                related_fingerprint TEXT,
                policy_reference TEXT,
                originating_session TEXT,
                trigger_fuse_id TEXT,
                UNIQUE(work_item_id, sequence),
                FOREIGN KEY(trigger_fuse_id)
                    REFERENCES convergence_fuses(fuse_event_id)
            )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_convergence_fuses_work_item_sequence
             ON convergence_fuses(work_item_id, sequence)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // Every convergence record is immutable, including logical fingerprint
        // identities. Corrections are represented by additional records.
        for table in [
            "convergence_events",
            "convergence_fix_rounds",
            "convergence_fingerprints",
            "convergence_fingerprint_occurrences",
            "convergence_fuses",
        ] {
            for operation in ["UPDATE", "DELETE"] {
                let trigger_name =
                    format!("trg_{}_{}_immutable", table, operation.to_ascii_lowercase());
                let trigger_sql = format!(
                    "CREATE TRIGGER IF NOT EXISTS {trigger_name}
                     BEFORE {operation} ON {table}
                     BEGIN
                         SELECT RAISE(ABORT, 'IMMUTABLE_RECORD');
                     END"
                );
                sqlx::query(&trigger_sql)
                    .execute(&mut *connection)
                    .await
                    .map_err(storage_error)?;
            }
        }

        // Broker DDL deliberately follows both existing test hooks. It remains
        // inside this transaction so either hook can roll back all schema work.
        crate::broker_store::BrokerStore::initialize_schema_in_transaction(&mut connection)
            .await
            .map_err(|error| AdapterError::Storage(error.to_string()))?;

        // Additive v0.2 C/P graph migration follows the established DDL hooks.
        // Existing rows stay unproven until an authenticated write attaches a root.
        let typed_columns = sqlx::query("PRAGMA table_info(typed_memories)")
            .fetch_all(&mut *connection).await.map_err(storage_error)?;
        let has_column = |name: &str| typed_columns.iter().any(|row| row.try_get::<String, _>("name").ok().as_deref() == Some(name));
        if !has_column("provenance_node_id") {
            sqlx::query("ALTER TABLE typed_memories ADD COLUMN provenance_node_id TEXT")
                .execute(&mut *connection).await.map_err(storage_error)?;
        }
        if !has_column("provenance_node_digest") {
            sqlx::query("ALTER TABLE typed_memories ADD COLUMN provenance_node_digest TEXT")
                .execute(&mut *connection).await.map_err(storage_error)?;
        }
        sqlx::query("CREATE TABLE IF NOT EXISTS typed_provenance_nodes (provenance_node_id TEXT PRIMARY KEY NOT NULL, canonical_digest TEXT NOT NULL, node_json TEXT NOT NULL, content BLOB NOT NULL)")
            .execute(&mut *connection).await.map_err(storage_error)?;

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

impl SqliteStorage {
    /// Opens a SQLite-backed memory store.
    ///
    /// WAL journal mode and NORMAL synchronous mode are explicitly configured
    /// to avoid depending on sqlx defaults.
    ///
    /// Persistence contract:
    ///
    /// - `access_count` and `last_accessed` are non-critical access statistics,
    ///   rather than authoritative business data. Losing recent updates is
    ///   acceptable.
    /// - WAL with NORMAL synchronous mode preserves committed transactions
    ///   across application/process crashes.
    /// - An operating-system crash or sudden power loss may discard recently
    ///   committed transactions that have not yet reached durable storage.
    /// - This reduced durability guarantee does not mean SQLite may leave
    ///   the database corrupted. SQLite maintains database consistency.
    /// - These settings must not be applied to business data that requires
    ///   FULL synchronous durability.
    ///
    /// Deployment requirement:
    ///
    /// WAL relies on shared-memory coordination and is intended for local
    /// filesystems. Network filesystems must be independently validated
    /// for WAL compatibility before deployment.
    ///
    /// Explicit configuration is intentional: the previous implementation
    /// relied on sqlx defaults, which left journal_mode at DELETE and
    /// synchronous at FULL. Each retrieval therefore incurred a rollback-
    /// journal full synchronization during its access-statistics transaction.
    /// Explicit settings prevent future third-party default changes from
    /// silently restoring that performance behavior.
    pub async fn open(path: impl AsRef<Path>) -> AdapterResult<Self> {
        let (pool, database_path) = connect_pool(path).await?;
        initialize_schema(
            &pool,
            #[cfg(any(test, feature = "test-support"))]
            None,
        )
        .await?;
        // Schema creation is the first write and may create WAL/SHM after the
        // initial connection; tighten all live SQLite artifacts again.
        secure_database_artifacts(&database_path)?;

        Ok(Self {
            pool,
            #[cfg(any(test, feature = "test-support"))]
            query_observer: Mutex::new(QueryCandidateObservation::default()),
        })
    }

    #[cfg(test)]
    async fn open_with_schema_hooks(
        path: impl AsRef<Path>,
        hooks: &crate::test_support::SchemaMigrationHooks,
    ) -> AdapterResult<Self> {
        let (pool, database_path) = connect_pool(path).await?;
        initialize_schema(&pool, Some(hooks)).await?;
        secure_database_artifacts(&database_path)?;

        Ok(Self {
            pool,
            query_observer: Mutex::new(QueryCandidateObservation::default()),
        })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Persist a flat v0.2 memory and its scope-scoped idempotency receipt.
    ///
    /// The scope is the unambiguous JSON encoding of
    /// `(work_item_id, session_id)`. This receipt mechanism is independent of
    /// the v0.1 `memory_idempotency` table.
    pub async fn store_flat_v02_idempotent(
        &self,
        entry: MemoryEntry,
        idempotency_key: &str,
        payload_digest: &str,
    ) -> AdapterResult<Uuid> {
        entry.validate()?;
        let work_item_id = entry.work_item_id.as_deref().ok_or_else(|| {
            AdapterError::Validation("idempotent store requires work_item_id".into())
        })?;

        if idempotency_key.trim().is_empty() || idempotency_key.len() > 128 {
            return Err(AdapterError::Validation(
                "idempotency_key must be non-empty and at most 128 bytes".into(),
            ));
        }
        if !is_canonical_sha256_digest(payload_digest) {
            return Err(AdapterError::Validation(
                "payload_digest must be exactly 64 lowercase hexadecimal characters".into(),
            ));
        }

        let scope = serde_json::to_string(&(work_item_id, entry.session_id.as_str()))?;
        let mut connection = self.pool.acquire().await.map_err(storage_error)?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

        let operation = async {
            let prior = sqlx::query(
                "SELECT payload_digest, memory_id
                 FROM flat_store_idempotency
                 WHERE scope = ? AND idempotency_key = ?",
            )
            .bind(&scope)
            .bind(idempotency_key)
            .fetch_optional(&mut *connection)
            .await
            .map_err(storage_error)?;

            if let Some(row) = prior {
                let prior_digest: String = row.try_get("payload_digest").map_err(storage_error)?;
                if !is_canonical_sha256_digest(&prior_digest) || prior_digest != payload_digest {
                    return Err(AdapterError::Validation("IDEMPOTENCY_CONFLICT".into()));
                }
                let memory_id: String = row.try_get("memory_id").map_err(storage_error)?;
                return Uuid::parse_str(&memory_id).map_err(|error| {
                    AdapterError::Storage(format!("invalid flat receipt UUID: {error}"))
                });
            }

            let embedding_json = entry
                .embedding
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            let metadata_json = serde_json::to_string(&entry.metadata)?;
            let content_hash = crate::storage::content_hash::content_hash(&entry.content);

            sqlx::query(
                "INSERT INTO memories
                    (id, session_id, work_item_id, content, content_hash,
                     embedding_json, metadata_json, created_at, access_count,
                     last_accessed)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(entry.id.to_string())
            .bind(&entry.session_id)
            .bind(&entry.work_item_id)
            .bind(&entry.content)
            .bind(content_hash)
            .bind(embedding_json)
            .bind(metadata_json)
            .bind(entry.created_at.to_rfc3339_opts(SecondsFormat::Nanos, true))
            .bind(entry.access_count)
            .bind(
                entry
                    .last_accessed
                    .to_rfc3339_opts(SecondsFormat::Nanos, true),
            )
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

            sqlx::query(
                "INSERT INTO flat_store_idempotency
                    (scope, idempotency_key, payload_digest, operation_type,
                     memory_id, created_at)
                 VALUES (?, ?, ?, 'store', ?, ?)",
            )
            .bind(&scope)
            .bind(idempotency_key)
            .bind(payload_digest)
            .bind(entry.id.to_string())
            .bind(Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true))
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

            Ok(entry.id)
        }
        .await;

        match operation {
            Ok(memory_id) => {
                sqlx::query("COMMIT")
                    .execute(&mut *connection)
                    .await
                    .map_err(storage_error)?;
                Ok(memory_id)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Look up a flat v0.2 store receipt without exposing a memory ID on
    /// conflicts.
    pub async fn get_flat_store_status(
        &self,
        work_item_id: &str,
        session_id: &str,
        idempotency_key: &str,
        payload_digest: &str,
    ) -> AdapterResult<FlatStoreStatus> {
        if work_item_id.trim().is_empty()
            || session_id.trim().is_empty()
            || idempotency_key.trim().is_empty()
        {
            return Err(AdapterError::Validation(
                "work_item_id, session_id, and idempotency_key must be non-empty".into(),
            ));
        }

        let scope = serde_json::to_string(&(work_item_id, session_id))?;
        let row = sqlx::query(
            "SELECT payload_digest, operation_type, memory_id
             FROM flat_store_idempotency
             WHERE scope = ? AND idempotency_key = ?",
        )
        .bind(scope)
        .bind(idempotency_key)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error)?;

        let Some(row) = row else {
            return Ok(FlatStoreStatus::NotFound);
        };

        let stored_digest: String = row.try_get("payload_digest").map_err(storage_error)?;
        if !is_canonical_sha256_digest(payload_digest) || stored_digest != payload_digest {
            return Ok(FlatStoreStatus::IdempotencyConflict);
        }

        let operation_type: String = row.try_get("operation_type").map_err(storage_error)?;
        let memory_id: String = row.try_get("memory_id").map_err(storage_error)?;
        let memory_id = Uuid::parse_str(&memory_id).map_err(|error| {
            AdapterError::Storage(format!("invalid flat receipt UUID: {error}"))
        })?;

        Ok(FlatStoreStatus::Persisted {
            memory_id,
            operation_type,
            payload_digest: stored_digest,
        })
    }

    /// Persist a v0.1 memory and its request receipt atomically.
    ///
    /// The v0.1 binding is:
    ///   request_id + work_item_id + session_id + payload_digest
    ///
    /// work_item_id and session_id are the complete scope available to this
    /// v0.1 request path. This is not the v0.2 canonical scope_key algorithm.
    ///
    /// payload_digest must be exactly 64 lowercase hexadecimal characters.
    /// Historical receipts without canonical digest bytes are never replayed.
    ///
    /// BEGIN IMMEDIATE serializes competing writers before the receipt lookup.
    /// Consequently a concurrent identical request observes the committed
    /// original receipt instead of attempting a second memory insertion.
    pub async fn store_idempotent(
        &self,
        entry: MemoryEntry,
        request_id: &str,
        payload_digest: &str,
    ) -> AdapterResult<Uuid> {
        entry.validate()?;

        let work_item_id = entry.work_item_id.as_deref().ok_or_else(|| {
            AdapterError::Validation("idempotent store requires work_item_id".into())
        })?;

        if request_id.trim().is_empty() {
            return Err(AdapterError::Validation("request_id is required".into()));
        }

        if !is_canonical_sha256_digest(payload_digest) {
            return Err(AdapterError::Validation(
                "payload_digest must be exactly 64 lowercase hexadecimal characters".into(),
            ));
        }

        let mut connection = self.pool.acquire().await.map_err(storage_error)?;

        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

        let operation = async {
            let prior = sqlx::query(
                "SELECT work_item_id, session_id, payload_digest, memory_id
                 FROM memory_idempotency
                 WHERE request_id = ?",
            )
            .bind(request_id)
            .fetch_optional(&mut *connection)
            .await
            .map_err(storage_error)?;

            if let Some(row) = prior {
                let prior_work_item_id: String =
                    row.try_get("work_item_id").map_err(storage_error)?;
                let prior_session_id: String = row.try_get("session_id").map_err(storage_error)?;
                let prior_digest: String = row.try_get("payload_digest").map_err(storage_error)?;

                // Fail closed for historical receipts without canonical digest
                // bytes, even if their other binding fields appear identical.
                if !is_canonical_sha256_digest(&prior_digest)
                    || prior_work_item_id != work_item_id
                    || prior_session_id != entry.session_id
                    || prior_digest != payload_digest
                {
                    return Err(AdapterError::Validation("IDEMPOTENCY_CONFLICT".into()));
                }

                let memory_id: String = row.try_get("memory_id").map_err(storage_error)?;

                let original_id = Uuid::parse_str(&memory_id).map_err(|error| {
                    AdapterError::Storage(format!("invalid receipt UUID: {error}"))
                })?;

                return Ok(original_id);
            }

            // content_hash is deliberately not used for write uniqueness.
            // Different request IDs represent independent logical writes.
            let embedding_json = entry
                .embedding
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;

            let metadata_json = serde_json::to_string(&entry.metadata)?;

            sqlx::query(
                "INSERT INTO memories
                    (id, session_id, work_item_id, content, embedding_json,
                     metadata_json, created_at, access_count, last_accessed)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(entry.id.to_string())
            .bind(&entry.session_id)
            .bind(&entry.work_item_id)
            .bind(&entry.content)
            .bind(embedding_json)
            .bind(metadata_json)
            .bind(entry.created_at.to_rfc3339_opts(SecondsFormat::Nanos, true))
            .bind(entry.access_count)
            .bind(
                entry
                    .last_accessed
                    .to_rfc3339_opts(SecondsFormat::Nanos, true),
            )
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

            let created_at = Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true);

            sqlx::query(
                "INSERT INTO memory_idempotency
                    (request_id, work_item_id, session_id,
                     payload_digest, memory_id, created_at)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(request_id)
            .bind(work_item_id)
            .bind(&entry.session_id)
            .bind(payload_digest)
            .bind(entry.id.to_string())
            .bind(created_at)
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

            Ok(entry.id)
        }
        .await;

        match operation {
            Ok(memory_id) => {
                if let Err(error) = sqlx::query("COMMIT").execute(&mut *connection).await {
                    let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                    return Err(storage_error(error));
                }

                Ok(memory_id)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn record_query_candidates(&self, count: usize, ids: Vec<Uuid>) {
        let mut observation = self
            .query_observer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        observation.count = count;
        observation.ids = ids;
    }

    #[cfg(test)]
    fn last_query_candidate_count(&self) -> usize {
        self.query_observer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .count
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn last_query_candidate_ids(&self) -> Vec<Uuid> {
        self.query_observer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .ids
            .clone()
    }
}

/// Validate the canonical SHA-256 wire representation required by V2-CANON-04.
fn is_canonical_sha256_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
}

/// Creates a SQLite pool with the production connection settings.
///
/// Kept separate from schema initialization so the test-only hook path uses
/// exactly the same SQLite options and busy-retry behavior as production.
async fn connect_pool(path: impl AsRef<Path>) -> AdapterResult<(SqlitePool, std::path::PathBuf)> {
    let database_path = prepare_database_path(path.as_ref())?;
    let options = SqliteConnectOptions::new()
        .filename(&database_path)
        .create_if_missing(true)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5))
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal);

    // Journal-mode migration from DELETE to WAL takes an exclusive lock that
    // SQLite cannot wait on with `busy_timeout()`. When two processes open a
    // non-WAL database at the same time, the loser gets SQLITE_BUSY before
    // `initialize_schema()` runs. Retry only that transient case.
    let mut busy_retries = 0_u32;
    loop {
        let result = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options.clone())
            .await;

        match result {
            Ok(pool) => {
                secure_database_artifacts(&database_path)?;
                return Ok((pool, database_path));
            }
            Err(error) => {
                // SQLite extended result codes keep the primary code in the
                // low byte, so this also covers SQLITE_BUSY_RECOVERY and
                // SQLITE_BUSY_SNAPSHOT. Negative values are not result codes
                // and must not be masked into a match.
                let is_sqlite_busy = match &error {
                    sqlx::Error::Database(db_error) => {
                        is_sqlite_busy_code(db_error.code().as_deref())
                    }
                    _ => false,
                };

                if !is_sqlite_busy || busy_retries >= 7 {
                    return Err(storage_error(error));
                }

                // Bounded backoff: 50, 100, 200, 400, then 800 ms.
                let backoff_ms = 50_u64 * (1_u64 << busy_retries.min(4));
                busy_retries += 1;
                tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
            }
        }
    }
}

#[async_trait::async_trait]
impl MemoryAdapter for SqliteStorage {
    async fn store(&self, entry: MemoryEntry) -> AdapterResult<Uuid> {
        entry.validate()?;

        let embedding_json = entry
            .embedding
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let metadata_json = serde_json::to_string(&entry.metadata)?;
        // B2-STAGE-2: the hash covers exactly the UTF-8 bytes bound below, so a
        // recomputation from the stored content always matches.
        let content_hash = crate::storage::content_hash::content_hash(&entry.content);

        // Content equality is not record identity: a second record with the same
        // (work_item_id, content_hash) is inserted under its own id. Duplicates
        // are legal; the audit reports them and never rejects a write.
        sqlx::query(
            "INSERT INTO memories (id, session_id, work_item_id, content, content_hash, embedding_json, metadata_json, created_at, access_count, last_accessed)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(entry.id.to_string())
        .bind(&entry.session_id)
        .bind(&entry.work_item_id)
        .bind(&entry.content)
        .bind(&content_hash)
        .bind(embedding_json)
        .bind(metadata_json)
        .bind(entry.created_at.to_rfc3339_opts(SecondsFormat::Nanos, true))
        .bind(entry.access_count)
        .bind(entry.last_accessed.to_rfc3339_opts(SecondsFormat::Nanos, true))
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;

        Ok(entry.id)
    }

    async fn query(&self, query: &Query) -> AdapterResult<Vec<MemoryEntry>> {
        self.query_flat_impl(query, None, false).await
    }

    async fn query_authorized(
        &self,
        query: &Query,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<Vec<MemoryEntry>> {
        let work_item_id = query
            .work_item_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| AdapterError::Storage("CAPABILITY_SCOPE_DENIED".to_owned()))?;
        principal.validate_scope(work_item_id, "memory.retrieve")?;
        let session_id = query
            .session_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| AdapterError::Storage("CAPABILITY_SESSION_DENIED".to_owned()))?;
        if !principal.permits_session(session_id) {
            return Err(AdapterError::Storage(
                "CAPABILITY_SESSION_DENIED".to_owned(),
            ));
        }
        // Legacy MemoryEntry has no independently persisted provenance graph.
        // Therefore even an authenticated caller receives only explicitly public
        // records through this API; additionally constrain every row to a session
        // explicitly carried by the verified capability.
        let mut entries = self.query(query).await?;
        entries.retain(|entry| principal.permits_session(&entry.session_id));
        Ok(entries)
    }

    async fn inject_context_authorized(
        &self,
        session_id: &str,
        work_item_id: &str,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<String> {
        principal.validate_scope(work_item_id, "memory.retrieve")?;
        if !principal.permits_session(session_id) {
            return Err(AdapterError::Storage(
                "CAPABILITY_SESSION_DENIED".to_owned(),
            ));
        }
        let query = Query {
            text: String::new(),
            session_id: Some(session_id.to_owned()),
            work_item_id: Some(work_item_id.to_owned()),
            limit: 10,
            threshold: 0.0,
        };
        let entries = self.query_authorized(&query, principal).await?;
        Ok(entries
            .iter()
            .map(|entry| {
                format!(
                    "[{}] {}",
                    entry.created_at.to_rfc3339(),
                    escape_context_content(&entry.content)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    async fn inject_work_item_authorized(
        &self,
        work_item_id: &str,
        query_text: &str,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<String> {
        if work_item_id.trim().is_empty() || query_text.trim().is_empty() {
            return Err(AdapterError::Validation(
                "work_item_id and query_text must not be empty".into(),
            ));
        }
        principal.validate_scope(work_item_id, "memory.retrieve")?;
        let query = Query {
            text: query_text.to_owned(),
            session_id: None,
            work_item_id: Some(work_item_id.to_owned()),
            limit: 10,
            threshold: 0.0,
        };
        let entries = self.query_authorized(&query, principal).await?;
        Ok(entries
            .iter()
            .map(|entry| {
                format!(
                    "[{}] {}",
                    entry.created_at.to_rfc3339(),
                    escape_context_content(&entry.content)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    async fn inject_context(&self, session_id: &str) -> AdapterResult<String> {
        if session_id.trim().is_empty() {
            return Err(AdapterError::Validation(
                "session_id must not be empty".into(),
            ));
        }

        let mut tx = self.pool.begin().await.map_err(storage_error)?;

        let rows = sqlx::query("SELECT id, session_id, work_item_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed FROM memories WHERE session_id = ? AND length(CAST(content AS BLOB)) <= 8192 AND length(CAST(metadata_json AS BLOB)) <= 65536 AND (embedding_json IS NULL OR length(CAST(embedding_json AS BLOB)) <= 65536) ORDER BY last_accessed DESC, created_at DESC LIMIT 10")
            .bind(session_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(storage_error)?;

        let now = Utc::now();
        let mut entries = Vec::with_capacity(rows.len());

        for row in rows {
            let mut entry = decode_entry(&row)?;
            if !legacy_context_metadata_is_safe(&entry.metadata) {
                continue;
            }
            record_access(&mut entry, now)?;
            sqlx::query("UPDATE memories SET access_count = ?, last_accessed = ? WHERE id = ?")
                .bind(entry.access_count)
                .bind(
                    entry
                        .last_accessed
                        .to_rfc3339_opts(SecondsFormat::Nanos, true),
                )
                .bind(entry.id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(storage_error)?;
            entries.push(entry);
        }

        tx.commit().await.map_err(storage_error)?;

        let context = entries
            .iter()
            .map(|e| {
                format!(
                    "[{}] {}",
                    e.created_at.to_rfc3339(),
                    escape_context_content(&e.content)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        Ok(context)
    }
}

fn storage_error(error: impl std::fmt::Display) -> AdapterError {
    AdapterError::Storage(error.to_string())
}

/// Increment access metadata without violating MemoryEntry invariants.
fn record_access(entry: &mut MemoryEntry, accessed_at: DateTime<Utc>) -> AdapterResult<()> {
    entry.access_count = entry
        .access_count
        .checked_add(1)
        .ok_or_else(|| AdapterError::Storage("access_count overflow".into()))?;

    entry.last_accessed = if accessed_at < entry.created_at {
        entry.created_at
    } else {
        accessed_at
    };

    Ok(())
}

fn parse_timestamp(value: String) -> AdapterResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&value)
        .map(|t| t.with_timezone(&Utc))
        .map_err(storage_error)
}

fn decode_entry(row: &sqlx::sqlite::SqliteRow) -> AdapterResult<MemoryEntry> {
    let id_text: String = row.try_get("id").map_err(storage_error)?;
    let id = Uuid::parse_str(&id_text).map_err(storage_error)?;

    let embedding_text: Option<String> = row.try_get("embedding_json").map_err(storage_error)?;
    let embedding = embedding_text
        .map(|v| serde_json::from_str::<Vec<f32>>(&v))
        .transpose()?;

    let metadata_text: String = row.try_get("metadata_json").map_err(storage_error)?;
    let metadata = serde_json::from_str(&metadata_text)?;

    let created_at = parse_timestamp(row.try_get("created_at").map_err(storage_error)?)?;
    let last_accessed = parse_timestamp(row.try_get("last_accessed").map_err(storage_error)?)?;

    Ok(MemoryEntry {
        id,
        session_id: row.try_get("session_id").map_err(storage_error)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        content: row.try_get("content").map_err(storage_error)?,
        embedding,
        metadata,
        created_at,
        access_count: row.try_get("access_count").map_err(storage_error)?,
        last_accessed,
    })
}

/// Returns whether a character belongs to one of the supported CJK
/// Unified Ideographs or Compatibility Ideographs Unicode blocks.
fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

/// Tokenizes text while preserving the original alphanumeric segments.
///
/// Every segment is emitted as a complete lowercase token, preserving
/// the previous behavior for English-only text.
///
/// Additionally, each contiguous CJK run emits:
/// - Character unigrams, allowing single-character partial matches.
/// - Character bigrams, allowing multi-character partial matches.
///
/// Punctuation separates segments and CJK runs. No external dependencies
/// are required.
pub fn tokenize(text: &str) -> HashSet<String> {
    let mut tokens = HashSet::new();

    for segment in text.split(|c: char| !c.is_alphanumeric()) {
        if segment.is_empty() {
            continue;
        }

        // Preserve the complete segment token.
        tokens.insert(segment.to_lowercase());

        let chars: Vec<char> = segment.chars().collect();
        let mut index = 0;

        while index < chars.len() {
            if !is_cjk(chars[index]) {
                index += 1;
                continue;
            }

            // Find the end of this contiguous CJK run.
            let start = index;
            while index < chars.len() && is_cjk(chars[index]) {
                index += 1;
            }

            let run = &chars[start..index];

            // Emit character unigrams.
            for ch in run {
                tokens.insert(ch.to_string());
            }

            // Emit character bigrams.
            for pair in run.windows(2) {
                tokens.insert(pair.iter().collect());
            }
        }
    }

    tokens
}

/// Classification used only by [`lexical_score`] when deciding whether a token
/// carries enough matching span to count as evidence.
///
/// Deliberately separate from [`is_cjk`], which drives `tokenize()` n-gram
/// expansion. That function is a tokenizer contract and is intentionally left
/// unchanged here: widening it would alter how supplementary-plane runs are
/// expanded into unigrams and bigrams. Keeping the two classifications apart is
/// a recorded trade-off, not an oversight.
fn is_cjk_unigram_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EE5F
            | 0x2F800..=0x2FA1F
            | 0x30000..=0x3134F
            | 0x31350..=0x323AF
    )
}

/// Scores the fraction of effective query tokens found in the content.
///
/// Single-character CJK tokens are excluded because they are unigrams,
/// not sufficient evidence of lexical relevance. Multi-character tokens
/// and non-CJK tokens, including single-character English words, remain
/// eligible to contribute to the score.
pub fn lexical_score(query_tokens: &HashSet<String>, content: &str) -> f32 {
    if query_tokens.is_empty() {
        return 0.0;
    }

    // Single-character CJK tokens are unigrams, not sufficient evidence
    // of lexical relevance. Keep multi-character tokens and all non-CJK
    // tokens, including single-character English words.
    let effective_tokens: Vec<&String> = query_tokens
        .iter()
        .filter(|token| {
            let mut chars = token.chars();
            !matches!(
                (chars.next(), chars.next()),
                (Some(ch), None) if is_cjk_unigram_char(ch)
            )
        })
        .collect();

    // A query containing only single-character CJK unigrams has no
    // effective matching span.
    if effective_tokens.is_empty() {
        return 0.0;
    }

    let content_tokens = tokenize(content);
    let matched = effective_tokens
        .iter()
        .copied()
        .filter(|t| content_tokens.contains(*t))
        .count();
    matched as f32 / effective_tokens.len() as f32
}

/// Returns whether a SQLite result code means the primary `SQLITE_BUSY` error,
/// including its extended variants.
///
/// Only the primary code in the low byte is inspected, so
/// `SQLITE_BUSY_RECOVERY` (261) and `SQLITE_BUSY_SNAPSHOT` (517) match while
/// `SQLITE_LOCKED` and its variants do not. Negative values are not result
/// codes: masking them would turn `-251` into `5` and retry a non-BUSY error.
fn is_sqlite_busy_code(code: Option<&str>) -> bool {
    code.and_then(|code| code.parse::<i32>().ok())
        .is_some_and(|code| code >= 0 && code & 0xff == 5)
}

impl SqliteStorage {
    /// Flat v0.2 retrieval authorized by a verified capability.
    pub async fn query_flat_authorized(
        &self,
        query: &Query,
        capability: &VerifiedCapability,
        cross_session: bool,
    ) -> AdapterResult<Vec<MemoryEntry>> {
        let work_item_id = query
            .work_item_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| AdapterError::Storage("CAPABILITY_SCOPE_DENIED".to_owned()))?;

        if !capability.permits_work_item(work_item_id) {
            return Err(AdapterError::Storage("CAPABILITY_SCOPE_DENIED".to_owned()));
        }

        if !capability.permits_operation(crate::capability::OP_MEMORY_RETRIEVE) {
            return Err(AdapterError::Storage(
                "CAPABILITY_OPERATION_DENIED".to_owned(),
            ));
        }

        if cross_session
            && !capability.permits_operation(crate::capability::OP_MEMORY_RETRIEVE_CROSS_SESSION)
        {
            return Err(AdapterError::Storage(
                "CAPABILITY_OPERATION_DENIED".to_owned(),
            ));
        }

        if !cross_session {
            let session_id = query
                .session_id
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| AdapterError::Storage("CAPABILITY_SESSION_DENIED".to_owned()))?;

            if !capability.permits_session(session_id) {
                return Err(AdapterError::Storage(
                    "CAPABILITY_SESSION_DENIED".to_owned(),
                ));
            }
        } else if query.session_id.is_some() {
            return Err(AdapterError::Storage(
                "INVALID_CROSS_SESSION_QUERY".to_owned(),
            ));
        }

        self.query_flat_impl(query, Some(capability), cross_session)
            .await
    }

    async fn query_flat_impl(
        &self,
        query: &Query,
        capability: Option<&VerifiedCapability>,
        cross_session: bool,
    ) -> AdapterResult<Vec<MemoryEntry>> {
        query.validate()?;

        // P0-1: Bound the candidate set at the SQL level.
        // candidate_limit = clamp(result_limit * 10, 100, MAX_QUERY_CANDIDATES).
        let candidate_limit = query
            .limit
            .saturating_mul(10)
            .clamp(100, MAX_QUERY_CANDIDATES);

        // Allocate 20% to older candidates; integer remainder goes to recent.
        let older_slots = ((candidate_limit * 20) / 100).max(1);
        let recent_slots = candidate_limit - older_slots;

        let mut tx = self.pool.begin().await.map_err(storage_error)?;

        // Candidate selection keeps the 80/20 recent/older split and applies the
        // same work-item/session scope predicate to both layers.
        let filter_clause = match (&query.work_item_id, &query.session_id) {
            (Some(_), Some(_)) => " WHERE work_item_id = ? AND session_id = ?",
            (Some(_), None) => " WHERE work_item_id = ?",
            (None, Some(_)) => " WHERE session_id = ?",
            (None, None) => "",
        };

        let bounded_filter_clause = if filter_clause.is_empty() {
            " WHERE length(CAST(content AS BLOB)) <= 8192 AND length(CAST(metadata_json AS BLOB)) <= 65536 AND (embedding_json IS NULL OR length(CAST(embedding_json AS BLOB)) <= 65536)".to_owned()
        } else {
            format!("{filter_clause} AND length(CAST(content AS BLOB)) <= 8192 AND length(CAST(metadata_json AS BLOB)) <= 65536 AND (embedding_json IS NULL OR length(CAST(embedding_json AS BLOB)) <= 65536)")
        };
        let recent_sql = format!(
            "SELECT id, session_id, work_item_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed FROM memories{} ORDER BY last_accessed DESC, id DESC LIMIT ?",
            bounded_filter_clause
        );
        let older_sql = format!(
            "SELECT id, session_id, work_item_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed FROM memories{} ORDER BY last_accessed ASC, id ASC LIMIT ?",
            bounded_filter_clause
        );

        let mut recent_query = sqlx::query(&recent_sql);
        if let Some(work_item_id) = &query.work_item_id {
            recent_query = recent_query.bind(work_item_id);
        }
        if let Some(session_id) = &query.session_id {
            recent_query = recent_query.bind(session_id);
        }
        let recent_rows = recent_query
            .bind(recent_slots as i64)
            .fetch_all(&mut *tx)
            .await
            .map_err(storage_error)?;

        let mut older_query = sqlx::query(&older_sql);
        if let Some(work_item_id) = &query.work_item_id {
            older_query = older_query.bind(work_item_id);
        }
        if let Some(session_id) = &query.session_id {
            older_query = older_query.bind(session_id);
        }
        let older_rows = older_query
            .bind(older_slots as i64)
            .fetch_all(&mut *tx)
            .await
            .map_err(storage_error)?;

        // Deduplicate by TEXT id. Recent-layer rows take priority.
        let mut seen_ids = std::collections::HashSet::<String>::new();
        let mut rows = Vec::with_capacity(candidate_limit);

        for row in recent_rows.into_iter().chain(older_rows) {
            let id: String = row.try_get("id").map_err(storage_error)?;

            if seen_ids.insert(id) {
                rows.push(row);
            }
        }

        #[cfg(any(test, feature = "test-support"))]
        {
            let ids: Vec<Uuid> = rows
                .iter()
                .filter_map(|row| row.try_get::<String, _>("id").ok())
                .filter_map(|text| Uuid::parse_str(&text).ok())
                .collect();
            self.record_query_candidates(rows.len(), ids);
        }

        let query_tokens = tokenize(&query.text);
        let mut matches: Vec<(f32, MemoryEntry)> = Vec::new();

        for row in rows {
            let entry = decode_entry(&row)?;
            let is_public = legacy_context_metadata_is_safe(&entry.metadata);

            let is_private_authorized = capability.is_some_and(|verified| {
                verified.permits_work_item(entry.work_item_id.as_deref().unwrap_or_default())
                    && verified.permits_operation(crate::capability::OP_MEMORY_RETRIEVE)
                    && if cross_session {
                        verified
                            .permits_operation(crate::capability::OP_MEMORY_RETRIEVE_CROSS_SESSION)
                    } else {
                        verified.permits_session(&entry.session_id)
                    }
            });

            if !is_public && !is_private_authorized {
                continue;
            }
            let score = lexical_score(&query_tokens, &entry.content);
            if score >= query.threshold {
                matches.push((score, entry));
            }
        }

        matches.sort_by(|(sa, ea), (sb, eb)| {
            sb.total_cmp(sa)
                .then_with(|| eb.created_at.cmp(&ea.created_at))
        });
        matches.truncate(query.limit);

        let now = Utc::now();
        let mut results = Vec::with_capacity(matches.len());

        for (_, mut entry) in matches {
            record_access(&mut entry, now)?;
            sqlx::query("UPDATE memories SET access_count = ?, last_accessed = ? WHERE id = ?")
                .bind(entry.access_count)
                .bind(
                    entry
                        .last_accessed
                        .to_rfc3339_opts(SecondsFormat::Nanos, true),
                )
                .bind(entry.id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(storage_error)?;
            results.push(entry);
        }

        tx.commit().await.map_err(storage_error)?;
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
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
        let path =
            std::env::temp_dir().join(format!("unit-test-index-rollback-{}.db", Uuid::new_v4()));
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
}
