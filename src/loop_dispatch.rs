//! Durable one-hop event dispatcher.
//!
//! This module performs deterministic parsing, routing, deduplication,
//! authority snapshot validation and DecisionRequest persistence.
//!
//! This binary performs no model call, no network access, and no
//! publication side effect.
//!
//! SQLite timestamps are INTEGER Unix seconds.
//! Event and decision payloads are stored as JSON TEXT.
//!
//! AuthoritySnapshot is read through BrokerStore's authoritative schema.
//! target_revision is sourced from the validated event because the
//! production AuthoritySnapshot contract does not contain that field.
//! work_item_id and prompt_digest are checked against the snapshot.

use chrono::{DateTime, Duration, Utc};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row, SqlitePool,
};
use std::path::Path;
use std::str::FromStr;
use thiserror::Error;

use crate::broker_store::{BrokerStore, BrokerStoreError};
use crate::loop_driver::{
    build_decision_request, parse_event, parse_research_gate_payload,
    research_scope_digest_with_paths, validate_research_gate, AllowedAction, DecisionRequest,
    DriverError, EventEnvelope, LoopDriver, Role, StatePacket,
};
use crate::sandbox_broker::AuthoritySnapshot;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS loop_event_outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    event_json TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'PENDING',
    rejection_reason TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_loop_event_outbox_pending
ON loop_event_outbox(state, created_at, id);

CREATE TABLE IF NOT EXISTS loop_delivery (
    delivery_key TEXT PRIMARY KEY NOT NULL,
    event_id INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS loop_work (
    work_key TEXT PRIMARY KEY NOT NULL,
    delivery_key TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS loop_decision_request (
    request_id TEXT PRIMARY KEY NOT NULL,
    delivery_key TEXT NOT NULL UNIQUE,
    work_key TEXT NOT NULL,
    event_id INTEGER NOT NULL,
    request_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_loop_decision_work
ON loop_decision_request(work_key);
";

const ALLOWED_ACTIONS: &[AllowedAction] = &[
    AllowedAction::Continue,
    AllowedAction::RequestEvidence,
    AllowedAction::Block,
    AllowedAction::NoOp,
];

#[derive(Debug, Error)]
pub enum DispatchError {
    #[error("SQLite error: {0}")]
    Sql(#[from] sqlx::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("broker store error: {0}")]
    Broker(#[from] BrokerStoreError),

    #[error("invalid dispatcher configuration: {0}")]
    Configuration(String),

    #[error("invalid event: {0}")]
    Event(String),

    #[error("authority snapshot error: {0}")]
    Authority(String),

    #[error("decision request error: {0}")]
    Decision(String),

    #[error("research readiness gate rejected dispatch: {0}")]
    Research(String),

    #[error("time arithmetic overflow")]
    TimeOverflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventState {
    Pending,
    Dispatched,
    Duplicate,
    Rejected,
}

impl EventState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Dispatched => "DISPATCHED",
            Self::Duplicate => "DUPLICATE",
            Self::Rejected => "REJECTED",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchRole {
    Explicit(Role),
    ByWorkCategory,
}

impl DispatchRole {
    pub fn parse(value: &str) -> Result<Role, DispatchError> {
        match value {
            "a_owner_arbiter" => Ok(Role::AOwnerArbiter),
            "b_architecture_authority" => Ok(Role::BArchitectureAuthority),
            "c_implementation_worker" => Ok(Role::CImplementationWorker),
            "d_verification_worker" => Ok(Role::DVerificationWorker),
            "e_security_reviewer" => Ok(Role::ESecurityReviewer),
            "f_integration_worker" => Ok(Role::FIntegrationWorker),
            "g_release_authority" => Ok(Role::GReleaseAuthority),
            "h_evidence_auditor" => Ok(Role::HEvidenceAuditor),
            "i_recovery_worker" => Ok(Role::IRecoveryWorker),
            _ => Err(DispatchError::Configuration(format!(
                "unsupported role: {value}"
            ))),
        }
    }

    pub fn resolve(self, work_category: &str) -> Role {
        match self {
            Self::Explicit(role) => role,
            Self::ByWorkCategory => match work_category {
                "implementation" => Role::CImplementationWorker,
                "verification" => Role::DVerificationWorker,
                "review" => Role::ESecurityReviewer,
                _ => Role::CImplementationWorker,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct DispatchConfig {
    pub limit: i64,
    pub now: DateTime<Utc>,
    pub role: DispatchRole,
    pub deadline_secs: i64,
    pub dry_run: bool,
}

impl Default for DispatchConfig {
    fn default() -> Self {
        Self {
            limit: 100,
            now: Utc::now(),
            role: DispatchRole::Explicit(Role::CImplementationWorker),
            deadline_secs: 900,
            dry_run: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DispatchReport {
    pub examined: usize,
    pub dispatched: usize,
    pub duplicate: usize,
    pub rejected: usize,
    pub planned: usize,
}

#[derive(Debug, Clone)]
struct PendingEvent {
    id: i64,
    event_json: String,
}

#[derive(Debug, Clone)]
struct PreparedEvent {
    event_id: i64,
    delivery_key: String,
    work_key: String,
    request: DecisionRequest,
}

/// Opens the database and initializes both broker and dispatcher schemas.
pub async fn connect_database(path: &Path) -> Result<SqlitePool, DispatchError> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?;

    initialize_schema(&pool).await?;
    Ok(pool)
}

/// Initializes the authoritative broker schema through its single owner,
/// then initializes the dispatcher's independent tables.
///
/// The broker DDL is deliberately not copied into this module.
pub async fn initialize_schema(pool: &SqlitePool) -> Result<(), DispatchError> {
    {
        let mut connection = pool.acquire().await?;
        BrokerStore::initialize_schema_in_transaction(&mut connection).await?;
    }

    for statement in SCHEMA.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query(statement).execute(pool).await?;
    }

    Ok(())
}

/// Inserts an event into the production event queue.
///
/// This is the ingestion-side API. The dispatcher only consumes PENDING
/// rows and never manufactures upstream events.
pub async fn enqueue_event(
    pool: &SqlitePool,
    envelope: &EventEnvelope,
    created_at: i64,
) -> Result<i64, DispatchError> {
    let json = serde_json::to_string(envelope)?;

    let result = sqlx::query(
        "INSERT INTO loop_event_outbox
         (event_json, state, created_at, updated_at)
         VALUES (?, 'PENDING', ?, ?)",
    )
    .bind(json)
    .bind(created_at)
    .bind(created_at)
    .execute(pool)
    .await?;

    Ok(result.last_insert_rowid())
}

async fn pending_events(pool: &SqlitePool, limit: i64) -> Result<Vec<PendingEvent>, DispatchError> {
    let rows = sqlx::query(
        "SELECT id, event_json
         FROM loop_event_outbox
         WHERE state = 'PENDING'
         ORDER BY created_at, rowid
         LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;

    rows.into_iter()
        .map(|row| {
            Ok(PendingEvent {
                id: row.try_get("id")?,
                event_json: row.try_get("event_json")?,
            })
        })
        .collect()
}

async fn reject_event(
    pool: &SqlitePool,
    event_id: i64,
    reason: &str,
    now: i64,
) -> Result<(), DispatchError> {
    sqlx::query(
        "UPDATE loop_event_outbox
         SET state = 'REJECTED',
             rejection_reason = ?,
             updated_at = ?
         WHERE id = ? AND state = 'PENDING'",
    )
    .bind(reason)
    .bind(now)
    .bind(event_id)
    .execute(pool)
    .await?;

    Ok(())
}

/// Loads the production AuthoritySnapshot.
///
/// target_revision is intentionally not read from snapshot_json:
/// AuthoritySnapshot does not declare it and BrokerStore serializes
/// exactly that typed structure. The event is its authoritative source.
async fn load_authority_snapshot(
    pool: &SqlitePool,
    work_item_id: &str,
    prompt_digest: &str,
) -> Result<AuthoritySnapshot, DispatchError> {
    let row = sqlx::query(
        "SELECT snapshot_json
         FROM work_item_authority
         WHERE work_item_id = ?",
    )
    .bind(work_item_id)
    .fetch_optional(pool)
    .await?
    .ok_or(BrokerStoreError::NotFound)?;

    let snapshot_json: String = row.try_get("snapshot_json")?;
    let snapshot: AuthoritySnapshot = serde_json::from_str(&snapshot_json).map_err(|error| {
        DispatchError::Authority(format!("invalid authority snapshot JSON: {error}"))
    })?;

    if snapshot.work_item_id != work_item_id {
        return Err(DispatchError::Authority(
            "work_item_id does not match authority snapshot".into(),
        ));
    }

    if snapshot.prompt_digest != prompt_digest {
        return Err(DispatchError::Authority(
            "prompt_digest does not match authority snapshot".into(),
        ));
    }

    Ok(snapshot)
}

fn prepare_event(
    event_id: i64,
    envelope: &EventEnvelope,
    snapshot: AuthoritySnapshot,
    config: &DispatchConfig,
) -> Result<PreparedEvent, DispatchError> {
    let validated =
        parse_event(envelope).map_err(|error| DispatchError::Event(error.to_string()))?;

    let packet = StatePacket {
        work_item_id: validated.common.work_item_id.clone(),
        state_version: snapshot.state_version,
        work_item_state: snapshot.work_item_state,
        target_revision: validated.common.target_revision.clone(),
        base_sha: snapshot.base_sha,
        head_sha: snapshot.head_sha,
        fencing_token: snapshot.current_fencing_token,
        prompt_digest: validated.common.approved_prompt_digest.clone(),
        allowed_paths: snapshot.allowed_paths,
        owner_approved: snapshot.owner_approved,
    };

    let role = config.role.resolve(&validated.common.work_category);

    let deadline = config
        .now
        .checked_add_signed(Duration::seconds(config.deadline_secs))
        .ok_or(DispatchError::TimeOverflow)?;

    let request = build_decision_request(
        role,
        &validated,
        packet,
        ALLOWED_ACTIONS.to_vec(),
        config.now,
        deadline,
    )
    .map_err(|error: DriverError| DispatchError::Decision(error.to_string()))?;

    Ok(PreparedEvent {
        event_id,
        delivery_key: validated.delivery_key,
        work_key: validated.work_key,
        request,
    })
}

async fn prepare_pending(
    pool: &SqlitePool,
    pending: &PendingEvent,
    config: &DispatchConfig,
) -> Result<PreparedEvent, DispatchError> {
    let envelope: EventEnvelope = serde_json::from_str(&pending.event_json)
        .map_err(|error| DispatchError::Event(error.to_string()))?;

    let validated =
        parse_event(&envelope).map_err(|error| DispatchError::Event(error.to_string()))?;

    let snapshot = load_authority_snapshot(
        pool,
        &validated.common.work_item_id,
        &validated.common.approved_prompt_digest,
    )
    .await?;

    let research_gate = parse_research_gate_payload(&envelope.payload)
        .map_err(|error| DispatchError::Research(error.to_string()))?;
    let repository_binding = envelope
        .payload
        .get("repository_full_name")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            DispatchError::Research("repository_full_name is required for dossier binding".into())
        })?;
    let changed_paths = envelope
        .payload
        .get("changed_paths")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            DispatchError::Research("changed_paths is required and must be an array".into())
        })?
        .iter()
        .map(|path| {
            path.as_str()
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| {
                    DispatchError::Research(
                        "changed_paths entries must be non-empty strings".into(),
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    validate_research_gate(
        research_gate.as_ref(),
        &validated.common.work_item_id,
        repository_binding,
        &snapshot.base_sha,
        &research_scope_digest_with_paths(&validated, &snapshot.allowed_paths, &changed_paths),
    )
    .map_err(|error| DispatchError::Research(error.to_string()))?;

    prepare_event(pending.id, &envelope, snapshot, config)
}

async fn persist_prepared(
    pool: &SqlitePool,
    prepared: &PreparedEvent,
    now: i64,
) -> Result<EventState, DispatchError> {
    let mut tx = pool.begin().await?;

    // Atomic delivery deduplication. No SELECT-before-INSERT race.
    let delivery_insert = sqlx::query(
        "INSERT INTO loop_delivery(delivery_key, event_id, created_at)
         VALUES (?, ?, ?)
         ON CONFLICT(delivery_key) DO NOTHING",
    )
    .bind(&prepared.delivery_key)
    .bind(prepared.event_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    if delivery_insert.rows_affected() == 0 {
        sqlx::query(
            "UPDATE loop_event_outbox
             SET state = 'DUPLICATE',
                 rejection_reason = NULL,
                 updated_at = ?
             WHERE id = ? AND state = 'PENDING'",
        )
        .bind(now)
        .bind(prepared.event_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        return Ok(EventState::Duplicate);
    }

    // Atomic work-level deduplication.
    let work_insert = sqlx::query(
        "INSERT INTO loop_work(work_key, delivery_key, created_at)
         VALUES (?, ?, ?)
         ON CONFLICT(work_key) DO NOTHING",
    )
    .bind(&prepared.work_key)
    .bind(&prepared.delivery_key)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    if work_insert.rows_affected() == 0 {
        sqlx::query(
            "UPDATE loop_event_outbox
             SET state = 'DUPLICATE',
                 rejection_reason = 'DuplicateWork',
                 updated_at = ?
             WHERE id = ? AND state = 'PENDING'",
        )
        .bind(now)
        .bind(prepared.event_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        return Ok(EventState::Duplicate);
    }

    let request_json = serde_json::to_string(&prepared.request)?;

    let request_insert = sqlx::query(
        "INSERT INTO loop_decision_request
         (request_id, delivery_key, work_key, event_id, request_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(delivery_key) DO NOTHING",
    )
    .bind(&prepared.request.request_id)
    .bind(&prepared.delivery_key)
    .bind(&prepared.work_key)
    .bind(prepared.event_id)
    .bind(request_json)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    if request_insert.rows_affected() == 0 {
        sqlx::query(
            "UPDATE loop_event_outbox
             SET state = 'DUPLICATE', updated_at = ?
             WHERE id = ? AND state = 'PENDING'",
        )
        .bind(now)
        .bind(prepared.event_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        return Ok(EventState::Duplicate);
    }

    sqlx::query(
        "UPDATE loop_event_outbox
         SET state = 'DISPATCHED',
             rejection_reason = NULL,
             updated_at = ?
         WHERE id = ? AND state = 'PENDING'",
    )
    .bind(now)
    .bind(prepared.event_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(EventState::Dispatched)
}

async fn mark_rejected(
    pool: &SqlitePool,
    event_id: i64,
    error: &DispatchError,
    now: i64,
) -> Result<(), DispatchError> {
    reject_event(pool, event_id, &error.to_string(), now).await
}

pub async fn dispatch_pending(
    pool: &SqlitePool,
    config: &DispatchConfig,
) -> Result<DispatchReport, DispatchError> {
    if config.limit <= 0 {
        return Err(DispatchError::Configuration(
            "--limit must be greater than zero".into(),
        ));
    }

    if config.deadline_secs <= 0 {
        return Err(DispatchError::Configuration(
            "--deadline-secs must be greater than zero".into(),
        ));
    }

    let pending = pending_events(pool, config.limit).await?;
    let mut report = DispatchReport {
        examined: pending.len(),
        ..DispatchReport::default()
    };

    let now = config.now.timestamp();
    let mut driver = LoopDriver::default();

    for item in pending {
        let prepared = match prepare_pending(pool, &item, config).await {
            Ok(prepared) => prepared,
            Err(error) => {
                if !config.dry_run {
                    mark_rejected(pool, item.id, &error, now).await?;
                }
                report.rejected += 1;
                continue;
            }
        };

        let envelope: EventEnvelope = serde_json::from_str(&item.event_json)?;
        let validated =
            parse_event(&envelope).map_err(|error| DispatchError::Event(error.to_string()))?;

        // LoopDriver remains part of the production acceptance path.
        // SQLite uniqueness is authoritative for durable duplicate status.
        match driver.accept(&validated) {
            Ok(()) => {}
            Err(DriverError::DuplicateDelivery | DriverError::DuplicateWork) => {}
            Err(error) => {
                if !config.dry_run {
                    reject_event(pool, item.id, &error.to_string(), now).await?;
                }
                report.rejected += 1;
                continue;
            }
        }

        if config.dry_run {
            report.planned += 1;
            continue;
        }

        match persist_prepared(pool, &prepared, now).await? {
            EventState::Dispatched => report.dispatched += 1,
            EventState::Duplicate => report.duplicate += 1,
            EventState::Rejected => report.rejected += 1,
            EventState::Pending => {}
        }
    }

    Ok(report)
}

/// Read a persisted request for diagnostics and integration tests.
pub async fn get_decision_request(
    pool: &SqlitePool,
    delivery_key: &str,
) -> Result<Option<DecisionRequest>, DispatchError> {
    let row = sqlx::query(
        "SELECT request_json
         FROM loop_decision_request
         WHERE delivery_key = ?",
    )
    .bind(delivery_key)
    .fetch_optional(pool)
    .await?;

    match row {
        Some(row) => {
            let json: String = row.try_get("request_json")?;
            Ok(Some(serde_json::from_str(&json)?))
        }
        None => Ok(None),
    }
}

/// Count persisted requests.
pub async fn decision_request_count(pool: &SqlitePool) -> Result<i64, DispatchError> {
    let row = sqlx::query("SELECT COUNT(*) AS count FROM loop_decision_request")
        .fetch_one(pool)
        .await?;

    Ok(row.try_get("count")?)
}

/// Read event state and its optional rejection reason.
pub async fn event_state(
    pool: &SqlitePool,
    event_id: i64,
) -> Result<Option<(String, Option<String>)>, DispatchError> {
    let row = sqlx::query(
        "SELECT state, rejection_reason
         FROM loop_event_outbox
         WHERE id = ?",
    )
    .bind(event_id)
    .fetch_optional(pool)
    .await?;

    match row {
        Some(row) => Ok(Some((
            row.try_get("state")?,
            row.try_get("rejection_reason")?,
        ))),
        None => Ok(None),
    }
}

/// Helper for callers that need an isolated SQLite in-memory database.
pub async fn connect_memory_database() -> Result<SqlitePool, DispatchError> {
    let options = SqliteConnectOptions::from_str("sqlite::memory:")?
        .create_if_missing(true)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;

    initialize_schema(&pool).await?;
    Ok(pool)
}
