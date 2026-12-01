//! Durable SQLite publication-intent and reconciliation outbox.
//!
//! This module never authorizes publication or performs GitHub mutations.
//! An OUTCOME_UNKNOWN record is reconciled explicitly and is never retried
//! automatically by this module.
//!
//! Advisory prechecks are not atomic publication authorization. The local
//! authority snapshot is only a cache and cannot establish current SO-MCP
//! lease or fencing validity. SO-MCP authority is obtained asynchronously
//! and becomes usable only after its signed receipt is verified and
//! conditionally persisted. Never combine local snapshot evaluation and
//! outbox insertion into an API named or documented as granting authority.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use thiserror::Error;

use crate::sandbox_broker::{AuthoritySnapshot, PublishPlan};
use crate::so_mcp_authority::{
    verify_dispatch_receipt, verify_receipt, verify_serialized_trust_root_history,
    verify_trust_root_history, AuthenticatedTrustRoot, AuthorityError, PublicationIntent,
    SoMcpAuthorityPort, TrustRootCheckpoint, VerifiedAuthorityReceipt, VerifiedDispatchReceipt,
    VerifiedPublicationReceipt,
};

#[derive(Debug, Error)]
pub enum BrokerStoreError {
    #[error("SQLite broker store error: {0}")]
    Sql(String),
    #[error("authority snapshot serialization error: {0}")]
    Serialization(String),
    #[error("authority snapshot not found")]
    NotFound,
    #[error("authority snapshot compare-and-set failed")]
    ConcurrentModification,
    #[error("fencing token must be non-zero and strictly increase")]
    FencingTokenNotMonotonic,
    #[error("fencing token counter exhausted")]
    FencingTokenExhausted,
    #[error("invalid outbox state transition")]
    InvalidOutboxTransition,
    #[error("outbox record not found")]
    OutboxNotFound,
    #[error("TrustRoot history is invalid or conflicts with the installed chain")]
    InvalidTrustRootHistory,
}

impl From<sqlx::Error> for BrokerStoreError {
    fn from(error: sqlx::Error) -> Self {
        Self::Sql(error.to_string())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OutboxState {
    IntentRecorded,
    SubmissionAttempted,
    OutcomeUnknown,
    Reconciling,
    Confirmed,
    Rejected,
    ReconciliationBlocked,
}

impl OutboxState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IntentRecorded => "INTENT_RECORDED",
            Self::SubmissionAttempted => "SUBMISSION_ATTEMPTED",
            Self::OutcomeUnknown => "OUTCOME_UNKNOWN",
            Self::Reconciling => "RECONCILING",
            Self::Confirmed => "CONFIRMED",
            Self::Rejected => "REJECTED",
            Self::ReconciliationBlocked => "RECONCILIATION_BLOCKED",
        }
    }

    fn parse(value: &str) -> Result<Self, BrokerStoreError> {
        match value {
            "INTENT_RECORDED" => Ok(Self::IntentRecorded),
            "SUBMISSION_ATTEMPTED" => Ok(Self::SubmissionAttempted),
            "OUTCOME_UNKNOWN" => Ok(Self::OutcomeUnknown),
            "RECONCILING" => Ok(Self::Reconciling),
            "CONFIRMED" => Ok(Self::Confirmed),
            "REJECTED" => Ok(Self::Rejected),
            "RECONCILIATION_BLOCKED" => Ok(Self::ReconciliationBlocked),
            _ => Err(BrokerStoreError::InvalidOutboxTransition),
        }
    }

    fn permits(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::SubmissionAttempted, Self::OutcomeUnknown)
                | (Self::OutcomeUnknown, Self::Reconciling)
                | (Self::Reconciling, Self::OutcomeUnknown)
                | (Self::OutcomeUnknown, Self::ReconciliationBlocked)
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutboxRecord {
    pub idempotency_key: String,
    pub work_item_id: String,
    pub state: OutboxState,
    pub plan: PublishPlan,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct BrokerStore {
    pool: SqlitePool,
}

impl BrokerStore {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Append an already authenticated TrustRoot version. The whole history is
    /// revalidated from the externally pinned bootstrap key before commit.
    pub async fn persist_authenticated_trust_root(
        &self,
        root: &AuthenticatedTrustRoot,
        pinned_key_id: &str,
        pinned_public_key: &[u8; 32],
        installed_at: i64,
    ) -> Result<(), BrokerStoreError> {
        let mut connection = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;
        let result = async {
            let rows = sqlx::query(
                "SELECT root_version, previous_root_digest, registry_digest, authenticated_root_json
                 FROM trust_root_registry_versions ORDER BY root_version ASC",
            ).fetch_all(&mut *connection).await?;
            let mut metadata = Vec::with_capacity(rows.len());
            let mut serialized = Vec::with_capacity(rows.len());
            for row in rows {
                metadata.push((
                    row.try_get::<i64, _>("root_version")?,
                    row.try_get::<Option<String>, _>("previous_root_digest")?,
                    row.try_get::<String, _>("registry_digest")?,
                ));
                serialized.push(row.try_get::<String, _>("authenticated_root_json")?);
            }
            let mut history = if serialized.is_empty() {
                Vec::new()
            } else {
                verify_serialized_trust_root_history(&serialized, pinned_key_id, pinned_public_key)
                    .map_err(|_| BrokerStoreError::InvalidTrustRootHistory)?
            };
            for ((version, previous, digest), item) in metadata.iter().zip(&history) {
                if i64::try_from(item.version()).ok() != Some(*version)
                    || item.digest() != digest
                    || item.root().previous_root_digest != *previous
                { return Err(BrokerStoreError::InvalidTrustRootHistory); }
            }
            let stored_head: Option<(i64, String)> = sqlx::query_as(
                "SELECT root_version, registry_digest FROM trust_root_registry_head WHERE singleton = 1",
            )
            .fetch_optional(&mut *connection)
            .await?;
            let expected_head = metadata.last().map(|(version, _, digest)| (*version, digest.clone()));
            if stored_head != expected_head {
                return Err(BrokerStoreError::InvalidTrustRootHistory);
            }
            let expected_version = u64::try_from(history.len())
                .map_err(|_| BrokerStoreError::InvalidTrustRootHistory)?
                .checked_add(1).ok_or(BrokerStoreError::InvalidTrustRootHistory)?;
            if root.version() != expected_version
                || (history.is_empty() && root.root().previous_root_digest.is_some())
                || history.last().is_some_and(|previous| {
                    root.root().previous_root_digest.as_deref() != Some(previous.digest())
                })
            { return Err(BrokerStoreError::InvalidTrustRootHistory); }
            history.push(root.clone());
            verify_trust_root_history(&history, pinned_key_id, pinned_public_key)
                .map_err(|_| BrokerStoreError::InvalidTrustRootHistory)?;
            let version = i64::try_from(root.version())
                .map_err(|_| BrokerStoreError::InvalidTrustRootHistory)?;
            let json = serde_json::to_string(root)
                .map_err(|_| BrokerStoreError::Serialization("TrustRoot serialization failed".into()))?;
            sqlx::query(
                "INSERT INTO trust_root_registry_versions
                 (root_version, previous_root_digest, registry_digest, authenticated_root_json, installed_at)
                 VALUES (?, ?, ?, ?, ?)",
            ).bind(version).bind(&root.root().previous_root_digest).bind(root.digest())
             .bind(json).bind(installed_at).execute(&mut *connection).await?;
            sqlx::query(
                "INSERT INTO trust_root_registry_head (singleton, root_version, registry_digest)
                 VALUES (1, ?, ?)
                 ON CONFLICT(singleton) DO UPDATE SET root_version = excluded.root_version,
                     registry_digest = excluded.registry_digest",
            )
            .bind(version)
            .bind(root.digest())
            .execute(&mut *connection)
            .await?;
            Ok::<(), BrokerStoreError>(())
        }.await;
        match result {
            Ok(()) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(())
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Reloads and cryptographically replays every historical registry version.
    /// The bootstrap pin must come from trusted configuration, never from SQLite.
    pub async fn load_authenticated_trust_root(
        &self,
        pinned_key_id: &str,
        pinned_public_key: &[u8; 32],
        expected_checkpoint: &TrustRootCheckpoint,
    ) -> Result<AuthenticatedTrustRoot, BrokerStoreError> {
        let rows = sqlx::query(
            "SELECT root_version, previous_root_digest, registry_digest, authenticated_root_json
             FROM trust_root_registry_versions ORDER BY root_version ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut metadata = Vec::with_capacity(rows.len());
        let mut serialized = Vec::with_capacity(rows.len());
        for row in rows {
            metadata.push((
                row.try_get::<i64, _>("root_version")?,
                row.try_get::<Option<String>, _>("previous_root_digest")?,
                row.try_get::<String, _>("registry_digest")?,
            ));
            serialized.push(row.try_get::<String, _>("authenticated_root_json")?);
        }
        let history =
            verify_serialized_trust_root_history(&serialized, pinned_key_id, pinned_public_key)
                .map_err(|_| BrokerStoreError::InvalidTrustRootHistory)?;
        for ((version, previous, digest), item) in metadata.iter().zip(&history) {
            if i64::try_from(item.version()).ok() != Some(*version)
                || item.digest() != digest
                || item.root().previous_root_digest != *previous
            {
                return Err(BrokerStoreError::InvalidTrustRootHistory);
            }
        }
        let stored_head: Option<(i64, String)> = sqlx::query_as(
            "SELECT root_version, registry_digest FROM trust_root_registry_head WHERE singleton = 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        let expected_head = metadata
            .last()
            .map(|(version, _, digest)| (*version, digest.clone()));
        if stored_head != expected_head {
            return Err(BrokerStoreError::InvalidTrustRootHistory);
        }
        let latest = history
            .last()
            .ok_or(BrokerStoreError::InvalidTrustRootHistory)?;
        if latest.version() != expected_checkpoint.root_version
            || latest.digest() != expected_checkpoint.registry_digest
        {
            return Err(BrokerStoreError::InvalidTrustRootHistory);
        }
        Ok(latest.clone())
    }

    /// Installs broker tables. Call from the same schema initialization
    /// transaction used by SqliteStorage::open.
    pub async fn initialize_schema_in_transaction(
        connection: &mut sqlx::SqliteConnection,
    ) -> Result<(), BrokerStoreError> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS work_item_authority (
                work_item_id TEXT PRIMARY KEY NOT NULL,
                state_version INTEGER NOT NULL CHECK (state_version >= 0),
                fencing_token INTEGER NOT NULL CHECK (fencing_token >= 0),
                snapshot_json TEXT NOT NULL
            )",
        )
        .execute(&mut *connection)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS trust_root_registry_head (
                singleton INTEGER PRIMARY KEY NOT NULL CHECK (singleton = 1),
                root_version INTEGER NOT NULL CHECK (root_version > 0),
                registry_digest TEXT NOT NULL
            )",
        )
        .execute(&mut *connection)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS trust_root_registry_versions (
                root_version INTEGER PRIMARY KEY NOT NULL CHECK (root_version > 0),
                previous_root_digest TEXT,
                registry_digest TEXT NOT NULL UNIQUE,
                authenticated_root_json TEXT NOT NULL,
                installed_at INTEGER NOT NULL
            )",
        )
        .execute(&mut *connection)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS publish_outbox (
                idempotency_key TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                state TEXT NOT NULL CHECK (
                    state IN (
                        'INTENT_RECORDED',
                        'SUBMISSION_ATTEMPTED',
                        'OUTCOME_UNKNOWN',
                        'RECONCILING',
                        'CONFIRMED',
                        'REJECTED',
                        'RECONCILIATION_BLOCKED'
                    )
                ),
                plan_json TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                authority_receipt_digest TEXT,
                authority_receipt_json TEXT,
                authority_grant_digest TEXT,
                authority_grant_json TEXT,
                dispatch_receipt_digest TEXT,
                dispatch_receipt_json TEXT,
                authority_intent_json TEXT,
                trust_root_version INTEGER,
                verified_at INTEGER
            )",
        )
        .execute(&mut *connection)
        .await?;

        // Rebuild the pre-authority outbox schema. Legacy local authorization,
        // dispatch, and confirmation claims are not SO-MCP evidence; unresolved
        // operations are quarantined instead of being promoted into trusted states.
        let table_sql: Option<String> = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'publish_outbox'",
        )
        .fetch_optional(&mut *connection)
        .await?;
        if table_sql.is_some_and(|sql| !sql.contains("INTENT_RECORDED")) {
            sqlx::query("ALTER TABLE publish_outbox RENAME TO publish_outbox_legacy_v1")
                .execute(&mut *connection)
                .await?;
            sqlx::query(
                "CREATE TABLE publish_outbox (
                    idempotency_key TEXT PRIMARY KEY NOT NULL,
                    work_item_id TEXT NOT NULL,
                    state TEXT NOT NULL CHECK (state IN (
                        'INTENT_RECORDED', 'SUBMISSION_ATTEMPTED', 'OUTCOME_UNKNOWN',
                        'RECONCILING', 'CONFIRMED', 'REJECTED', 'RECONCILIATION_BLOCKED'
                    )),
                    plan_json TEXT NOT NULL,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    authority_receipt_digest TEXT,
                    authority_receipt_json TEXT,
                    authority_grant_digest TEXT,
                    authority_grant_json TEXT,
                    dispatch_receipt_digest TEXT,
                    dispatch_receipt_json TEXT,
                    authority_intent_json TEXT,
                    trust_root_version INTEGER,
                    verified_at INTEGER
                )",
            )
            .execute(&mut *connection)
            .await?;
            sqlx::query(
                "INSERT INTO publish_outbox
                 (idempotency_key, work_item_id, state, plan_json, created_at, updated_at)
                 SELECT idempotency_key, work_item_id,
                    CASE WHEN state = 'AUTHORIZED' THEN 'INTENT_RECORDED'
                         ELSE 'RECONCILIATION_BLOCKED' END,
                    plan_json, created_at, updated_at
                 FROM publish_outbox_legacy_v1",
            )
            .execute(&mut *connection)
            .await?;
            sqlx::query("DROP TABLE publish_outbox_legacy_v1")
                .execute(&mut *connection)
                .await?;
        }

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_publish_outbox_work_item_created
             ON publish_outbox(work_item_id, created_at)",
        )
        .execute(&mut *connection)
        .await?;

        Ok(())
    }

    /// Stores a local cache of SO-MCP authority evidence.
    ///
    /// This SQLite snapshot is never an authorization source. Versions are
    /// monotonic only for local optimistic concurrency control. Fencing tokens
    /// may remain equal across cache refreshes, but may never be zero or regress.
    pub async fn put_authority_cache_snapshot(
        &self,
        snapshot: &AuthoritySnapshot,
    ) -> Result<(), BrokerStoreError> {
        if snapshot.current_fencing_token == 0 {
            return Err(BrokerStoreError::FencingTokenNotMonotonic);
        }
        let json = serde_json::to_string(snapshot)
            .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;
        let mut connection = self.pool.acquire().await?;
        sqlx::query("PRAGMA synchronous=FULL")
            .execute(&mut *connection)
            .await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;

        let result = async {
            let existing = sqlx::query(
                "SELECT state_version, fencing_token FROM work_item_authority WHERE work_item_id = ?",
            )
            .bind(&snapshot.work_item_id)
            .fetch_optional(&mut *connection)
            .await?;

            if let Some(row) = existing {
                let version: i64 = row.try_get("state_version")?;
                let current_version =
                    u64::try_from(version).map_err(|_| BrokerStoreError::ConcurrentModification)?;
                let current_fencing_token: i64 = row.try_get("fencing_token")?;
                let current_fencing_token = u64::try_from(current_fencing_token)
                    .map_err(|_| BrokerStoreError::ConcurrentModification)?;
                if snapshot.state_version <= current_version {
                    return Err(BrokerStoreError::ConcurrentModification);
                }
                if snapshot.current_fencing_token < current_fencing_token {
                    return Err(BrokerStoreError::FencingTokenNotMonotonic);
                }
            }

            let state_version = i64::try_from(snapshot.state_version)
                .map_err(|_| BrokerStoreError::FencingTokenExhausted)?;
            let fencing_token = i64::try_from(snapshot.current_fencing_token)
                .map_err(|_| BrokerStoreError::FencingTokenExhausted)?;
            let updated = sqlx::query(
                "INSERT INTO work_item_authority
                    (work_item_id, state_version, fencing_token, snapshot_json)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(work_item_id) DO UPDATE SET
                    state_version = excluded.state_version,
                    fencing_token = excluded.fencing_token,
                    snapshot_json = excluded.snapshot_json
                 WHERE work_item_authority.state_version < excluded.state_version
                   AND work_item_authority.fencing_token <= excluded.fencing_token",
            )
            .bind(&snapshot.work_item_id)
            .bind(state_version)
            .bind(fencing_token)
            .bind(json)
            .execute(&mut *connection)
            .await?;
            if updated.rows_affected() != 1 {
                return Err(BrokerStoreError::ConcurrentModification);
            }

            Ok::<(), BrokerStoreError>(())
        }
        .await;

        match result {
            Ok(()) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(())
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Atomically advances and persists the local fencing generation for one
    /// work item. The candidate state version and fencing token must both be
    /// strictly greater than their currently stored values; token zero is
    /// rejected. The returned token is the committed local value.
    ///
    /// This method only advances a locally persisted fencing generation. It
    /// is not an SO-MCP lease, is not publication authorization, and does not
    /// replace a verified SO-MCP signed receipt.
    pub async fn issue_fencing_token_and_snapshot(
        &self,
        snapshot: &AuthoritySnapshot,
    ) -> Result<u64, BrokerStoreError> {
        if snapshot.current_fencing_token == 0 {
            return Err(BrokerStoreError::FencingTokenNotMonotonic);
        }

        let state_version = i64::try_from(snapshot.state_version)
            .map_err(|_| BrokerStoreError::FencingTokenExhausted)?;
        let fencing_token = i64::try_from(snapshot.current_fencing_token)
            .map_err(|_| BrokerStoreError::FencingTokenExhausted)?;
        let json = serde_json::to_string(snapshot)
            .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;

        let mut connection = self.pool.acquire().await?;
        sqlx::query("PRAGMA synchronous=FULL")
            .execute(&mut *connection)
            .await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;

        let result = async {
            let existing = sqlx::query(
                "SELECT state_version, fencing_token FROM work_item_authority WHERE work_item_id = ?",
            )
            .bind(&snapshot.work_item_id)
            .fetch_optional(&mut *connection)
            .await?;

            if let Some(row) = existing {
                let current_state_version: i64 = row.try_get("state_version")?;
                let current_fencing_token: i64 = row.try_get("fencing_token")?;
                if state_version <= current_state_version
                    || fencing_token <= current_fencing_token
                {
                    return Err(BrokerStoreError::FencingTokenNotMonotonic);
                }
            }

            let updated = sqlx::query(
                "INSERT INTO work_item_authority
                    (work_item_id, state_version, fencing_token, snapshot_json)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(work_item_id) DO UPDATE SET
                    state_version = excluded.state_version,
                    fencing_token = excluded.fencing_token,
                    snapshot_json = excluded.snapshot_json
                 WHERE work_item_authority.state_version < excluded.state_version
                   AND work_item_authority.fencing_token < excluded.fencing_token",
            )
            .bind(&snapshot.work_item_id)
            .bind(state_version)
            .bind(fencing_token)
            .bind(json)
            .execute(&mut *connection)
            .await?;

            if updated.rows_affected() != 1 {
                return Err(BrokerStoreError::ConcurrentModification);
            }

            Ok::<u64, BrokerStoreError>(snapshot.current_fencing_token)
        }
        .await;

        match result {
            Ok(issued_token) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(issued_token)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Persists a local intent only; this does not authorize publication.
    pub async fn record_publication_intent(
        &self,
        idempotency_key: &str,
        work_item_id: &str,
        plan: &PublishPlan,
        now: i64,
    ) -> Result<(), BrokerStoreError> {
        if idempotency_key.trim().is_empty()
            || work_item_id.trim().is_empty()
            || plan.idempotency_key != idempotency_key
            || plan.work_item_id != work_item_id
        {
            return Err(BrokerStoreError::InvalidOutboxTransition);
        }
        let plan_json = serde_json::to_string(plan)
            .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;
        sqlx::query(
            "INSERT INTO publish_outbox
             (idempotency_key, work_item_id, state, plan_json, created_at, updated_at)
             VALUES (?, ?, 'INTENT_RECORDED', ?, ?, ?)",
        )
        .bind(idempotency_key)
        .bind(work_item_id)
        .bind(plan_json)
        .bind(now)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Stores the complete MA-side publication intent without granting authority.
    pub async fn record_so_mcp_intent(
        &self,
        intent: &PublicationIntent,
        plan: &PublishPlan,
    ) -> Result<(), BrokerStoreError> {
        if intent.idempotency_key != plan.idempotency_key
            || intent.work_item_id != plan.work_item_id
            || intent.base_sha != plan.expected_base_sha
            || intent.head_sha != plan.expected_head_sha
            || intent.fencing_token != plan.fencing_token
        {
            return Err(BrokerStoreError::InvalidOutboxTransition);
        }
        let intent_json = serde_json::to_string(intent)
            .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;
        let updated = sqlx::query(
            "UPDATE publish_outbox SET authority_intent_json = ?
             WHERE idempotency_key = ? AND state = 'INTENT_RECORDED'
               AND authority_intent_json IS NULL",
        )
        .bind(intent_json)
        .bind(&intent.idempotency_key)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(BrokerStoreError::ConcurrentModification);
        }
        Ok(())
    }

    /// Requests SO-MCP authority, verifies its signature and full scope, then
    /// persists only the verified grant receipt. No dispatch is initiated here.
    pub async fn request_and_persist_authority<P: SoMcpAuthorityPort>(
        &self,
        port: &P,
        trust_root: &AuthenticatedTrustRoot,
        intent: &PublicationIntent,
        plan: &PublishPlan,
        now: i64,
    ) -> Result<VerifiedAuthorityReceipt, AuthorityError> {
        self.record_publication_intent(&intent.idempotency_key, &intent.work_item_id, plan, now)
            .await
            .map_err(|_| AuthorityError::Unavailable)?;
        self.record_so_mcp_intent(intent, plan)
            .await
            .map_err(|_| AuthorityError::Unavailable)?;
        let signed = port.request_publication_authority(intent).await?;
        let verified = verify_receipt(signed, trust_root, intent, now)?;
        self.persist_verified_authority_grant(intent, plan, &verified)
            .await
            .map_err(|_| AuthorityError::Unavailable)?;
        Ok(verified)
    }

    pub async fn persist_verified_authority_grant(
        &self,
        intent: &PublicationIntent,
        plan: &PublishPlan,
        receipt: &VerifiedAuthorityReceipt,
    ) -> Result<(), BrokerStoreError> {
        let claims = receipt.claims();
        if claims.publication_status != "AUTHORIZED"
            || claims.reservation_state != "ACQUIRED"
            || claims.operation_id != intent.operation_id
            || claims.work_item_id != intent.work_item_id
            || claims.repository != intent.repository
            || claims.base_sha != intent.base_sha
            || claims.head_sha != intent.head_sha
            || claims.tree_sha != intent.tree_sha
            || claims.candidate_id != intent.candidate_id
            || claims.lease_id != intent.lease_id
            || claims.fencing_token != intent.fencing_token
            || claims.principal_id != intent.principal_id
            || plan.work_item_id != intent.work_item_id
            || plan.expected_base_sha != intent.base_sha
            || plan.expected_head_sha != intent.head_sha
            || plan.fencing_token != intent.fencing_token
        {
            return Err(BrokerStoreError::InvalidOutboxTransition);
        }
        let json = receipt
            .serialized_receipt()
            .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;
        let root_version = i64::try_from(receipt.trust_root_version())
            .map_err(|_| BrokerStoreError::FencingTokenExhausted)?;
        let updated = sqlx::query(
            "UPDATE publish_outbox SET authority_grant_digest = ?, authority_grant_json = ?,
             trust_root_version = ?, verified_at = ?
             WHERE idempotency_key = ? AND state = 'INTENT_RECORDED'
               AND authority_intent_json IS NOT NULL AND authority_grant_digest IS NULL",
        )
        .bind(receipt.digest())
        .bind(json)
        .bind(root_version)
        .bind(receipt.verified_at())
        .bind(&intent.idempotency_key)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(BrokerStoreError::ConcurrentModification);
        }
        Ok(())
    }

    /// Asks SO-MCP to atomically commit DISPATCH_STARTED. MA never infers
    /// dispatch from a local call; it persists only the signed commit receipt.
    pub async fn start_and_persist_dispatch<P: SoMcpAuthorityPort>(
        &self,
        port: &P,
        trust_root: &AuthenticatedTrustRoot,
        intent: &PublicationIntent,
        grant: &VerifiedAuthorityReceipt,
        now: i64,
    ) -> Result<VerifiedDispatchReceipt, AuthorityError> {
        let signed = port
            .start_publication_dispatch(&intent.operation_id, grant.digest())
            .await?;
        let verified = verify_dispatch_receipt(signed, trust_root, intent, grant, now)?;
        let json = verified
            .serialized_receipt()
            .map_err(|_| AuthorityError::InvalidReceipt)?;
        let updated = sqlx::query(
            "UPDATE publish_outbox SET dispatch_receipt_digest = ?, dispatch_receipt_json = ?
             WHERE idempotency_key = ? AND state = 'INTENT_RECORDED'
               AND authority_grant_digest = ? AND dispatch_receipt_digest IS NULL",
        )
        .bind(verified.digest())
        .bind(json)
        .bind(&intent.idempotency_key)
        .bind(grant.digest())
        .execute(&self.pool)
        .await
        .map_err(|_| AuthorityError::Unavailable)?;
        if updated.rows_affected() != 1 {
            return Err(AuthorityError::ReconciliationBlocked);
        }
        Ok(verified)
    }

    /// CONFIRMED is reachable only with a cryptographically verified
    /// RECONCILED_PUBLISHED receipt; local calls cannot assert dispatch or success.
    pub async fn confirm_outbox_with_receipt(
        &self,
        idempotency_key: &str,
        expected: OutboxState,
        receipt: &VerifiedPublicationReceipt,
    ) -> Result<(), BrokerStoreError> {
        if expected != OutboxState::IntentRecorded {
            return Err(BrokerStoreError::InvalidOutboxTransition);
        }
        let row = sqlx::query(
            "SELECT work_item_id, plan_json, authority_intent_json,
                    authority_grant_digest, dispatch_receipt_digest
             FROM publish_outbox WHERE idempotency_key = ? AND state = ?",
        )
        .bind(idempotency_key)
        .bind(expected.as_str())
        .fetch_optional(&self.pool)
        .await?
        .ok_or(BrokerStoreError::OutboxNotFound)?;
        let work_item_id: String = row.try_get("work_item_id")?;
        let plan_json: String = row.try_get("plan_json")?;
        let plan: PublishPlan = serde_json::from_str(&plan_json)
            .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;
        let intent_json: Option<String> = row.try_get("authority_intent_json")?;
        let intent_json = intent_json.ok_or(BrokerStoreError::InvalidOutboxTransition)?;
        let intent: PublicationIntent = serde_json::from_str(&intent_json)
            .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;
        let grant_digest: Option<String> = row.try_get("authority_grant_digest")?;
        let dispatch_digest: Option<String> = row.try_get("dispatch_receipt_digest")?;
        let grant_digest = grant_digest.ok_or(BrokerStoreError::InvalidOutboxTransition)?;
        let _dispatch_digest = dispatch_digest.ok_or(BrokerStoreError::InvalidOutboxTransition)?;
        let claims = receipt.claims();
        if claims.grant_receipt_digest != grant_digest
            || claims.publication_status != "PUBLISHED"
            || claims.reservation_state != "RECONCILED_PUBLISHED"
            || claims.work_item_id != work_item_id
            || claims.work_item_id != plan.work_item_id
            || claims.operation_id != intent.operation_id
            || claims.repository != intent.repository
            || claims.base_sha != intent.base_sha
            || claims.base_sha != plan.expected_base_sha
            || claims.head_sha != intent.head_sha
            || claims.head_sha != plan.expected_head_sha
            || claims.tree_sha != intent.tree_sha
            || claims.candidate_id != intent.candidate_id
            || claims.lease_id != intent.lease_id
            || claims.fencing_token != intent.fencing_token
            || claims.fencing_token != plan.fencing_token
            || claims.principal_id != intent.principal_id
        {
            return Err(BrokerStoreError::InvalidOutboxTransition);
        }
        let receipt_json = receipt
            .serialized_receipt()
            .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;
        let root_version = i64::try_from(receipt.trust_root_version())
            .map_err(|_| BrokerStoreError::FencingTokenExhausted)?;
        let mut connection = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;
        let updated = sqlx::query(
            "UPDATE publish_outbox SET state = 'CONFIRMED', updated_at = ?,
             authority_receipt_digest = ?, authority_receipt_json = ?,
             trust_root_version = ?, verified_at = ?
             WHERE idempotency_key = ? AND state = ? AND authority_receipt_digest IS NULL",
        )
        .bind(receipt.verified_at())
        .bind(receipt.digest())
        .bind(receipt_json)
        .bind(root_version)
        .bind(receipt.verified_at())
        .bind(idempotency_key)
        .bind(expected.as_str())
        .execute(&mut *connection)
        .await?;
        if updated.rows_affected() != 1 {
            let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
            return Err(BrokerStoreError::ConcurrentModification);
        }
        sqlx::query("COMMIT").execute(&mut *connection).await?;
        Ok(())
    }

    pub async fn get_outbox(
        &self,
        idempotency_key: &str,
    ) -> Result<OutboxRecord, BrokerStoreError> {
        let row = sqlx::query(
            "SELECT idempotency_key, work_item_id, state, plan_json, created_at, updated_at
             FROM publish_outbox WHERE idempotency_key = ?",
        )
        .bind(idempotency_key)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(BrokerStoreError::OutboxNotFound)?;

        let state_text: String = row.try_get("state")?;
        let plan_json: String = row.try_get("plan_json")?;
        Ok(OutboxRecord {
            idempotency_key: row.try_get("idempotency_key")?,
            work_item_id: row.try_get("work_item_id")?,
            state: OutboxState::parse(&state_text)?,
            plan: serde_json::from_str(&plan_json)
                .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }

    pub async fn transition_outbox(
        &self,
        idempotency_key: &str,
        expected: OutboxState,
        next: OutboxState,
    ) -> Result<(), BrokerStoreError> {
        if !expected.permits(next) {
            return Err(BrokerStoreError::InvalidOutboxTransition);
        }

        let mut connection = self.pool.acquire().await?;
        sqlx::query("PRAGMA synchronous=FULL")
            .execute(&mut *connection)
            .await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;

        let result = sqlx::query(
            "UPDATE publish_outbox SET state = ?, updated_at = ?
             WHERE idempotency_key = ? AND state = ?",
        )
        .bind(next.as_str())
        .bind(Utc::now().timestamp())
        .bind(idempotency_key)
        .bind(expected.as_str())
        .execute(&mut *connection)
        .await;

        match result {
            Ok(updated) if updated.rows_affected() == 1 => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(())
            }
            Ok(_) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(BrokerStoreError::InvalidOutboxTransition)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(BrokerStoreError::from(error))
            }
        }
    }

    /// Returns unresolved records for explicit reconciliation.
    /// This function never submits or resubmits a publication.
    pub async fn unresolved_outbox(&self) -> Result<Vec<OutboxRecord>, BrokerStoreError> {
        let rows = sqlx::query(
            "SELECT idempotency_key, work_item_id, state, plan_json, created_at, updated_at
             FROM publish_outbox
             WHERE state IN ('SUBMISSION_ATTEMPTED', 'OUTCOME_UNKNOWN', 'RECONCILING', 'RECONCILIATION_BLOCKED')
             ORDER BY created_at, idempotency_key",
        )
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|row| {
                let state_text: String = row.try_get("state")?;
                let plan_json: String = row.try_get("plan_json")?;
                Ok(OutboxRecord {
                    idempotency_key: row.try_get("idempotency_key")?,
                    work_item_id: row.try_get("work_item_id")?,
                    state: OutboxState::parse(&state_text)?,
                    plan: serde_json::from_str(&plan_json)
                        .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?,
                    created_at: row.try_get("created_at")?,
                    updated_at: row.try_get("updated_at")?,
                })
            })
            .collect()
    }
}
