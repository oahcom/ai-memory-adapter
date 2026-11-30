//! Durable SQLite publication authorization and outbox.
//!
//! This module authorizes publication but never performs GitHub mutations.
//! An OUTCOME_UNKNOWN record is reconciled explicitly and is never retried
//! automatically by this module.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use thiserror::Error;

use crate::sandbox_broker::{
    evaluate_publish, AuthoritySnapshot, BrokerErrorCode, FencingToken, PublishDecision,
    PublishPlan, PublishRequest,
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
    #[error("fencing token counter exhausted")]
    FencingTokenExhausted,
    #[error("invalid outbox state transition")]
    InvalidOutboxTransition,
    #[error("outbox record not found")]
    OutboxNotFound,
}

impl From<sqlx::Error> for BrokerStoreError {
    fn from(error: sqlx::Error) -> Self {
        Self::Sql(error.to_string())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OutboxState {
    Authorized,
    SubmissionAttempted,
    OutcomeUnknown,
    Reconciling,
    Confirmed,
    Rejected,
}

impl OutboxState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Authorized => "AUTHORIZED",
            Self::SubmissionAttempted => "SUBMISSION_ATTEMPTED",
            Self::OutcomeUnknown => "OUTCOME_UNKNOWN",
            Self::Reconciling => "RECONCILING",
            Self::Confirmed => "CONFIRMED",
            Self::Rejected => "REJECTED",
        }
    }

    fn parse(value: &str) -> Result<Self, BrokerStoreError> {
        match value {
            "AUTHORIZED" => Ok(Self::Authorized),
            "SUBMISSION_ATTEMPTED" => Ok(Self::SubmissionAttempted),
            "OUTCOME_UNKNOWN" => Ok(Self::OutcomeUnknown),
            "RECONCILING" => Ok(Self::Reconciling),
            "CONFIRMED" => Ok(Self::Confirmed),
            "REJECTED" => Ok(Self::Rejected),
            _ => Err(BrokerStoreError::InvalidOutboxTransition),
        }
    }

    fn permits(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Authorized, Self::SubmissionAttempted)
                | (Self::SubmissionAttempted, Self::Confirmed)
                | (Self::SubmissionAttempted, Self::Rejected)
                | (Self::SubmissionAttempted, Self::OutcomeUnknown)
                | (Self::OutcomeUnknown, Self::Reconciling)
                | (Self::Reconciling, Self::Confirmed)
                | (Self::Reconciling, Self::Rejected)
                | (Self::Reconciling, Self::OutcomeUnknown)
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
            "CREATE TABLE IF NOT EXISTS publish_outbox (
                idempotency_key TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                state TEXT NOT NULL CHECK (
                    state IN (
                        'AUTHORIZED',
                        'SUBMISSION_ATTEMPTED',
                        'OUTCOME_UNKNOWN',
                        'RECONCILING',
                        'CONFIRMED',
                        'REJECTED'
                    )
                ),
                plan_json TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            )",
        )
        .execute(&mut *connection)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_publish_outbox_work_item_created
             ON publish_outbox(work_item_id, created_at)",
        )
        .execute(&mut *connection)
        .await?;

        Ok(())
    }

    /// Inserts or replaces the authoritative snapshot.
    ///
    /// This is an administrative synchronization operation, not a worker
    /// authorization operation. Versions may not move backwards.
    pub async fn put_authority_snapshot(
        &self,
        snapshot: &AuthoritySnapshot,
    ) -> Result<(), BrokerStoreError> {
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
            let existing =
                sqlx::query("SELECT state_version FROM work_item_authority WHERE work_item_id = ?")
                    .bind(&snapshot.work_item_id)
                    .fetch_optional(&mut *connection)
                    .await?;

            if let Some(row) = existing {
                let version: i64 = row.try_get("state_version")?;
                if snapshot.state_version < version as u64 {
                    return Err(BrokerStoreError::ConcurrentModification);
                }
            }

            sqlx::query(
                "INSERT INTO work_item_authority
                    (work_item_id, state_version, fencing_token, snapshot_json)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(work_item_id) DO UPDATE SET
                    state_version = excluded.state_version,
                    fencing_token = excluded.fencing_token,
                    snapshot_json = excluded.snapshot_json",
            )
            .bind(&snapshot.work_item_id)
            .bind(snapshot.state_version as i64)
            .bind(snapshot.current_fencing_token as i64)
            .bind(json)
            .execute(&mut *connection)
            .await?;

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

    /// Atomically fences and authorizes a publication request.
    ///
    /// The version increment and unique outbox insertion commit together.
    /// A duplicate idempotency key is rejected without creating a second plan.
    #[allow(clippy::too_many_arguments)] // The explicit arguments are the authorization inputs and clock boundary.
    pub async fn authorize_publish(
        &self,
        request: &PublishRequest,
        now: i64,
    ) -> Result<PublishDecision, BrokerStoreError> {
        let mut connection = self.pool.acquire().await?;
        sqlx::query("PRAGMA synchronous=FULL")
            .execute(&mut *connection)
            .await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;

        let result = async {
            let duplicate = sqlx::query("SELECT 1 FROM publish_outbox WHERE idempotency_key = ?")
                .bind(&request.idempotency_key)
                .fetch_optional(&mut *connection)
                .await?
                .is_some();

            if duplicate {
                return Ok(PublishDecision::Rejected(
                    BrokerErrorCode::IdempotencyDuplicate,
                ));
            }

            let row = sqlx::query(
                "SELECT state_version, fencing_token, snapshot_json
                 FROM work_item_authority WHERE work_item_id = ?",
            )
            .bind(&request.work_item_id)
            .fetch_optional(&mut *connection)
            .await?
            .ok_or(BrokerStoreError::NotFound)?;

            let version: i64 = row.try_get("state_version")?;
            let fencing_token: i64 = row.try_get("fencing_token")?;
            let snapshot_json: String = row.try_get("snapshot_json")?;
            let mut snapshot: AuthoritySnapshot = serde_json::from_str(&snapshot_json)
                .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;

            snapshot.state_version = version as u64;
            snapshot.current_fencing_token = fencing_token as u64;

            let decision = evaluate_publish(request, &snapshot, now);
            let PublishDecision::Approved(plan) = &decision else {
                return Ok(decision);
            };

            let updated = sqlx::query(
                "UPDATE work_item_authority
                 SET state_version = state_version + 1
                 WHERE work_item_id = ?
                   AND state_version = ?
                   AND fencing_token = ?",
            )
            .bind(&request.work_item_id)
            .bind(version)
            .bind(fencing_token)
            .execute(&mut *connection)
            .await?;

            if updated.rows_affected() != 1 {
                return Err(BrokerStoreError::ConcurrentModification);
            }

            let plan_json = serde_json::to_string(plan)
                .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;

            sqlx::query(
                "INSERT INTO publish_outbox
                    (idempotency_key, work_item_id, state, plan_json, created_at, updated_at)
                 VALUES (?, ?, 'AUTHORIZED', ?, ?, ?)",
            )
            .bind(&plan.idempotency_key)
            .bind(&plan.work_item_id)
            .bind(plan_json)
            .bind(now)
            .bind(now)
            .execute(&mut *connection)
            .await?;

            Ok(decision)
        }
        .await;

        match result {
            Ok(decision) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(decision)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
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
             WHERE state IN ('SUBMISSION_ATTEMPTED', 'OUTCOME_UNKNOWN', 'RECONCILING')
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

    pub async fn issue_fencing_token(
        &self,
        work_item_id: &str,
        worker_id: &str,
        expires_at: i64,
    ) -> Result<FencingToken, BrokerStoreError> {
        if worker_id.trim().is_empty() {
            return Err(BrokerStoreError::NotFound);
        }

        let mut connection = self.pool.acquire().await?;
        sqlx::query("PRAGMA synchronous=FULL")
            .execute(&mut *connection)
            .await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;

        let result = async {
            let row = sqlx::query(
                "SELECT state_version, fencing_token, snapshot_json
             FROM work_item_authority WHERE work_item_id = ?",
            )
            .bind(work_item_id)
            .fetch_optional(&mut *connection)
            .await?
            .ok_or(BrokerStoreError::NotFound)?;

            let version: i64 = row.try_get("state_version")?;
            let token: i64 = row.try_get("fencing_token")?;
            let snapshot_json: String = row.try_get("snapshot_json")?;

            let next_token = u64::try_from(token)
                .ok()
                .and_then(|value| value.checked_add(1))
                .ok_or(BrokerStoreError::FencingTokenExhausted)?;
            let next_version = u64::try_from(version)
                .ok()
                .and_then(|value| value.checked_add(1))
                .ok_or(BrokerStoreError::FencingTokenExhausted)?;

            let mut snapshot: AuthoritySnapshot = serde_json::from_str(&snapshot_json)
                .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;

            snapshot.state_version = next_version;
            snapshot.current_worker_id = worker_id.to_owned();
            snapshot.current_fencing_token = next_token;
            snapshot.lease_expires_at = expires_at;

            let updated_json = serde_json::to_string(&snapshot)
                .map_err(|error| BrokerStoreError::Serialization(error.to_string()))?;

            let updated = sqlx::query(
                "UPDATE work_item_authority
             SET state_version = ?, fencing_token = ?, snapshot_json = ?
             WHERE work_item_id = ?
               AND state_version = ?
               AND fencing_token = ?",
            )
            .bind(next_version as i64)
            .bind(next_token as i64)
            .bind(updated_json)
            .bind(work_item_id)
            .bind(version)
            .bind(token)
            .execute(&mut *connection)
            .await?;

            if updated.rows_affected() != 1 {
                return Err(BrokerStoreError::ConcurrentModification);
            }

            Ok::<FencingToken, BrokerStoreError>(FencingToken {
                work_item_id: work_item_id.to_owned(),
                worker_id: worker_id.to_owned(),
                value: next_token,
                expires_at,
            })
        }
        .await;

        match result {
            Ok(token) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(token)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }
}
