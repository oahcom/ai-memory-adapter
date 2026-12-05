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

mod queries;
mod records;
mod schema;
mod schema_v2;

use queries::is_sqlite_busy_code;
pub use queries::{lexical_score, tokenize};

fn storage_error(error: impl std::fmt::Display) -> AdapterError {
    AdapterError::Storage(error.to_string())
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
        schema::initialize_schema(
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
        schema::initialize_schema(&pool, Some(hooks)).await?;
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

#[cfg(test)]
mod tests {
    include!("sqlite/tests_a.rs");
    include!("sqlite/tests_b.rs");
}
