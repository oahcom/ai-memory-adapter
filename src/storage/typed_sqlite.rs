//! SQLite persistence for v0.2 typed engineering memory.
//!
//! This module owns an independent pool. It does not access or mutate the
//! private pool or schema initialization path of v0.1 `SqliteStorage`.

use std::{path::Path, time::Duration};

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
    Row, SqlitePool,
};
use uuid::Uuid;

use crate::adapter::{
    error::{AdapterError, AdapterResult},
    typed::{
        validate_work_item_id, CiState, CompileRole, ExactAnchor, Finding, FindingCloseAction,
        FindingSeverity, FindingStatus, RecordType, TypedMemoryRecord,
    },
};

const MIGRATION_0002: &str = include_str!("../../migrations/0002_typed_memory.sql");

#[derive(Clone)]
pub struct TypedSqliteStorage {
    pool: SqlitePool,
}

impl TypedSqliteStorage {
    /// Open the independent typed-memory pool and apply migration 0002 once.
    pub async fn open(path: impl AsRef<Path>) -> AdapterResult<Self> {
        let options = SqliteConnectOptions::new()
            .filename(path.as_ref())
            .create_if_missing(true)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5))
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal);

        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await
            .map_err(storage_error)?;

        let storage = Self { pool };
        storage.migrate_0002().await?;
        Ok(storage)
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    async fn migrate_0002(&self) -> AdapterResult<()> {
        let mut tx = self.pool.begin().await.map_err(storage_error)?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version TEXT PRIMARY KEY NOT NULL,
                applied_at TEXT NOT NULL
            )",
        )
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;

        let versions: Vec<String> =
            sqlx::query_scalar("SELECT version FROM schema_migrations ORDER BY version")
                .fetch_all(&mut *tx)
                .await
                .map_err(storage_error)?;

        if versions.iter().any(|version| version != "0002") {
            return Err(AdapterError::Storage(format!(
                "unsupported typed schema migration history: {versions:?}"
            )));
        }

        if versions.iter().any(|version| version == "0002") {
            tx.commit().await.map_err(storage_error)?;
            return Ok(());
        }

        // conservative: refuse to adopt an unversioned partial schema. The
        // migration's IF NOT EXISTS clauses are not treated as version checks.
        for table in [
            "exact_anchors",
            "typed_memory_records",
            "findings",
            "finding_events",
        ] {
            let exists: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
            )
            .bind(table)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage_error)?;
            if exists != 0 {
                return Err(AdapterError::Storage(format!(
                    "unversioned partial typed schema detected: table {table}"
                )));
            }
        }

        // foreign_keys(true) is applied by SqliteConnectOptions before this
        // transaction. The PRAGMA in the SQL file is retained for standalone
        // migration use but is not relied upon inside this transaction.
        sqlx::raw_sql(MIGRATION_0002)
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;

        sqlx::query(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (?, ?)",
        )
        .bind("0002")
        .bind(Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true))
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;

        tx.commit().await.map_err(storage_error)?;
        Ok(())
    }

    pub async fn create_anchor(&self, anchor: &ExactAnchor) -> AdapterResult<()> {
        anchor.validate()?;
        sqlx::query(
            "INSERT INTO exact_anchors
             (anchor_id, work_item_id, repo, pr, base_sha, head_sha, ci_state, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(anchor.anchor_id.to_string())
        .bind(&anchor.work_item_id)
        .bind(&anchor.repo)
        .bind(anchor.pr as i64)
        .bind(&anchor.base_sha)
        .bind(&anchor.head_sha)
        .bind(ci_state_str(anchor.ci_state))
        .bind(ts(anchor.created_at))
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        Ok(())
    }

    pub async fn get_anchor(
    &self,
    work_item_id: &str,
    anchor_id: Uuid,
) -> AdapterResult<ExactAnchor> {
    let row = sqlx::query(
        "SELECT anchor_id, work_item_id, repo, pr, base_sha, head_sha, ci_state, created_at
         FROM exact_anchors WHERE anchor_id = ?",
    )
    .bind(anchor_id.to_string())
    .fetch_optional(&self.pool)
    .await
    .map_err(storage_error)?
    .ok_or_else(|| {
        AdapterError::AnchorNotFound(format!(
            "ExactAnchor {anchor_id} does not exist"
        ))
    })?;

    let anchor = decode_anchor(&row)?;

    if anchor.work_item_id != work_item_id {
        return Err(AdapterError::AnchorMismatch(format!(
            "ExactAnchor {anchor_id} belongs to WorkItem {}, not {work_item_id}",
            anchor.work_item_id
        )));
    }

    Ok(anchor)
}

    pub async fn create_record(&self, record: &TypedMemoryRecord) -> AdapterResult<()> {
    record.validate()?;

    self.get_anchor(&record.work_item_id, record.anchor_id)
        .await?;

    sqlx::query(
        "INSERT INTO typed_memory_records
         (record_id, work_item_id, session_id, record_type, anchor_id, source_ref,
          content, structured_data, provenance, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(record.record_id.to_string())
    .bind(&record.work_item_id)
    .bind(&record.session_id)
    .bind(record_type_str(record.record_type))
    .bind(record.anchor_id.to_string())
    .bind(&record.source_ref)
    .bind(&record.content)
    .bind(serde_json::to_string(&record.structured_data)?)
    .bind(serde_json::to_string(&record.provenance)?)
    .bind(ts(record.created_at))
    .execute(&self.pool)
    .await
    .map_err(storage_error)?;

    Ok(())
}

    pub async fn create_finding(&self, finding: &Finding) -> AdapterResult<()> {
    finding.validate()?;

    if finding.status != FindingStatus::Open {
        return Err(AdapterError::InvalidFindingTransition(
            "new findings must be created with status open".into(),
        ));
    }

    self.get_anchor(&finding.work_item_id, finding.anchor_id)
        .await?;

    let mut tx = self.pool.begin().await.map_err(storage_error)?;

    sqlx::query(
        "INSERT INTO findings
         (finding_id, work_item_id, anchor_id, finding_key, severity, status,
          description, source_refs, opened_at, closing_head_sha,
          close_evidence_refs, closed_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, NULL)",
    )
    .bind(finding.finding_id.to_string())
    .bind(&finding.work_item_id)
    .bind(finding.anchor_id.to_string())
    .bind(&finding.finding_key)
    .bind(severity_str(finding.severity))
    .bind(status_str(finding.status))
    .bind(&finding.description)
    .bind(serde_json::to_string(&finding.source_refs)?)
    .bind(ts(finding.opened_at))
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;

    insert_finding_event(
        &mut tx,
        finding,
        "created",
        None,
        FindingStatus::Open,
        None,
        None,
        json!({"finding_key": finding.finding_key}),
    )
    .await?;

    tx.commit().await.map_err(storage_error)?;
    Ok(())
}

    pub async fn update_finding(&self, finding: &Finding) -> AdapterResult<()> {
    finding.validate()?;

    if finding.status == FindingStatus::Closed {
        return Err(AdapterError::InvalidFindingTransition(
            "use close_finding for an evidence-bearing closure".into(),
        ));
    }

    let mut tx = self.pool.begin().await.map_err(storage_error)?;

    let row = sqlx::query(
        "SELECT finding_id, work_item_id, anchor_id, finding_key, severity, status,
                description, source_refs, opened_at, closing_head_sha,
                close_evidence_refs, closed_at
         FROM findings
         WHERE finding_id = ? AND work_item_id = ?",
    )
    .bind(finding.finding_id.to_string())
    .bind(&finding.work_item_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage_error)?
    .ok_or_else(|| {
        AdapterError::FindingNotFound(format!(
            "finding {} does not exist in WorkItem {}",
            finding.finding_id, finding.work_item_id
        ))
    })?;

    let previous = decode_finding(&row)?;

    if previous.status == FindingStatus::Closed {
        return Err(AdapterError::InvalidFindingTransition(
            "a closed finding is immutable".into(),
        ));
    }

    // The only mutable fields are description, severity, source_refs, and
    // the one permitted lifecycle transition. Identity and anchor are fixed.
    if previous.finding_id != finding.finding_id
        || previous.work_item_id != finding.work_item_id
        || previous.anchor_id != finding.anchor_id
        || previous.finding_key != finding.finding_key
        || previous.opened_at != finding.opened_at
    {
        return Err(AdapterError::InvalidFindingTransition(
            "update cannot change finding identity, WorkItem, anchor, key, or opened_at".into(),
        ));
    }

    if !previous.status.allows_transition_to(finding.status) {
        return Err(AdapterError::InvalidFindingTransition(format!(
            "transition from {:?} to {:?} is not permitted",
            previous.status, finding.status
        )));
    }

    sqlx::query(
        "UPDATE findings
         SET severity = ?, status = ?, description = ?, source_refs = ?
         WHERE finding_id = ? AND work_item_id = ?",
    )
    .bind(severity_str(finding.severity))
    .bind(status_str(finding.status))
    .bind(&finding.description)
    .bind(serde_json::to_string(&finding.source_refs)?)
    .bind(finding.finding_id.to_string())
    .bind(&finding.work_item_id)
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;

    insert_finding_event(
        &mut tx,
        finding,
        if previous.status == finding.status {
            "updated"
        } else {
            "transitioned"
        },
        Some(previous.status),
        finding.status,
        None,
        None,
        json!({"description": finding.description}),
    )
    .await?;

    tx.commit().await.map_err(storage_error)?;
    Ok(())
}

    pub async fn close_finding(&self, action: &FindingCloseAction) -> AdapterResult<()> {
    action.validate()?;

    let mut tx = self.pool.begin().await.map_err(storage_error)?;

    let row = sqlx::query(
        "SELECT finding_id, work_item_id, anchor_id, finding_key, severity, status,
                description, source_refs, opened_at, closing_head_sha,
                close_evidence_refs, closed_at
         FROM findings WHERE finding_id = ?",
    )
    .bind(action.finding_id.to_string())
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage_error)?
    .ok_or_else(|| {
        AdapterError::FindingNotFound(format!(
            "finding {} does not exist",
            action.finding_id
        ))
    })?;

    let finding = decode_finding_open(&row)?;

    if finding.status == FindingStatus::Closed {
        return Err(AdapterError::InvalidFindingTransition(
            "finding is already closed".into(),
        ));
    }

    let evidence_json = serde_json::to_string(&action.close_evidence_refs)?;

    insert_finding_event(
        &mut tx,
        &finding,
        "closed",
        Some(finding.status),
        FindingStatus::Closed,
        Some(&action.closing_head_sha),
        Some(&action.close_evidence_refs),
        json!({"closing_head_sha": action.closing_head_sha}),
    )
    .await?;

    sqlx::query(
        "UPDATE findings
         SET status = 'closed', closing_head_sha = ?, close_evidence_refs = ?,
             closed_at = ?
         WHERE finding_id = ?",
    )
    .bind(&action.closing_head_sha)
    .bind(evidence_json)
    .bind(ts(action.closed_at))
    .bind(action.finding_id.to_string())
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;

    tx.commit().await.map_err(storage_error)?;

    Ok(())
}

    pub async fn list_records_for_anchor(
    &self,
    work_item_id: &str,
    anchor_id: Uuid,
    role: CompileRole,
) -> AdapterResult<Vec<TypedMemoryRecord>> {
    validate_work_item_id(work_item_id)?;

    let rows = sqlx::query(
        "SELECT record_id, work_item_id, session_id, record_type, anchor_id,
                source_ref, content, structured_data, provenance, created_at
         FROM typed_memory_records
         WHERE work_item_id = ? AND anchor_id = ?
         ORDER BY record_id ASC",
    )
    .bind(work_item_id)
    .bind(anchor_id.to_string())
    .fetch_all(&self.pool)
    .await
    .map_err(storage_error)?;

    let mut records = Vec::new();

    for row in rows {
        // decode_record validates the record's content/provenance and returns
        // its error. Invalid eligible candidates must never be silently omitted.
        let record = decode_record(&row)?;

        // This is the only silent exclusion: a valid record whose type is
        // explicitly outside the requested role's allowlist.
        if role == CompileRole::Reviewer && !record.record_type.is_reviewer_visible() {
            continue;
        }

        // Keep this explicit even though decode_record validates today. It
        // preserves fail-closed behavior if the decoder is later refactored.
        record.validate()?;

        records.push(record);
    }

    records.sort_by_key(|record| {
        (
            crate::adapter::typed::ContextPriority::for_record(record.record_type, role)
                .unwrap_or(crate::adapter::typed::ContextPriority::OtherImplementerReference),
            record.record_id,
        )
    });

    Ok(records)
}

    pub async fn list_findings_for_anchor(
        &self,
        work_item_id: &str,
        anchor_id: Uuid,
    ) -> AdapterResult<Vec<Finding>> {
        validate_work_item_id(work_item_id)?;
        let rows = sqlx::query(
            "SELECT finding_id, work_item_id, anchor_id, finding_key, severity, status,
                    description, source_refs, opened_at, closing_head_sha,
                    close_evidence_refs, closed_at
             FROM findings
             WHERE work_item_id = ? AND anchor_id = ?
               AND status IN ('open', 'in_progress')
             ORDER BY status ASC, finding_id ASC",
        )
        .bind(work_item_id)
        .bind(anchor_id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        rows.iter().map(decode_finding).collect()
    }
}

#[allow(clippy::too_many_arguments)]
async fn insert_finding_event(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    finding: &Finding,
    event_type: &str,
    previous_status: Option<FindingStatus>,
    new_status: FindingStatus,
    closing_head_sha: Option<&str>,
    evidence_refs: Option<&Vec<String>>,
    payload: Value,
) -> AdapterResult<()> {
    sqlx::query(
        "INSERT INTO finding_events
         (event_id, finding_id, work_item_id, event_type, previous_status, new_status,
          closing_head_sha, evidence_refs, event_payload, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(finding.finding_id.to_string())
    .bind(&finding.work_item_id)
    .bind(event_type)
    .bind(previous_status.map(status_str))
    .bind(status_str(new_status))
    .bind(closing_head_sha)
    .bind(evidence_refs.map(serde_json::to_string).transpose()?)
    .bind(serde_json::to_string(&payload)?)
    .bind(ts(Utc::now()))
    .execute(&mut **tx)
    .await
    .map_err(storage_error)?;
    Ok(())
}

fn decode_anchor(row: &sqlx::sqlite::SqliteRow) -> AdapterResult<ExactAnchor> {
    Ok(ExactAnchor {
        anchor_id: parse_uuid(row.try_get("anchor_id").map_err(storage_error)?)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        repo: row.try_get("repo").map_err(storage_error)?,
        pr: row.try_get::<i64, _>("pr").map_err(storage_error)? as u64,
        base_sha: row.try_get("base_sha").map_err(storage_error)?,
        head_sha: row.try_get("head_sha").map_err(storage_error)?,
        ci_state: parse_ci(&row.try_get::<String, _>("ci_state").map_err(storage_error)?)?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at").map_err(storage_error)?)?,
    })
}

fn decode_record(row: &sqlx::sqlite::SqliteRow) -> AdapterResult<TypedMemoryRecord> {
    let record = TypedMemoryRecord {
        record_id: parse_uuid(row.try_get("record_id").map_err(storage_error)?)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        session_id: row.try_get("session_id").map_err(storage_error)?,
        record_type: parse_record_type(&row.try_get::<String, _>("record_type").map_err(storage_error)?)?,
        anchor_id: parse_uuid(row.try_get("anchor_id").map_err(storage_error)?)?,
        source_ref: row.try_get("source_ref").map_err(storage_error)?,
        content: row.try_get("content").map_err(storage_error)?,
        structured_data: serde_json::from_str(&row.try_get::<String, _>("structured_data").map_err(storage_error)?)?,
        provenance: serde_json::from_str(&row.try_get::<String, _>("provenance").map_err(storage_error)?)?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at").map_err(storage_error)?)?,
    };
    record.validate()?;
    Ok(record)
}

fn decode_finding(row: &sqlx::sqlite::SqliteRow) -> AdapterResult<Finding> {
    let finding = Finding {
        finding_id: parse_uuid(row.try_get("finding_id").map_err(storage_error)?)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        anchor_id: parse_uuid(row.try_get("anchor_id").map_err(storage_error)?)?,
        finding_key: row.try_get("finding_key").map_err(storage_error)?,
        severity: parse_severity(&row.try_get::<String, _>("severity").map_err(storage_error)?)?,
        status: parse_status(&row.try_get::<String, _>("status").map_err(storage_error)?)?,
        description: row.try_get("description").map_err(storage_error)?,
        source_refs: serde_json::from_str(&row.try_get::<String, _>("source_refs").map_err(storage_error)?)?,
        opened_at: parse_ts(&row.try_get::<String, _>("opened_at").map_err(storage_error)?)?,
        closing_head_sha: row.try_get("closing_head_sha").map_err(storage_error)?,
        close_evidence_refs: row.try_get::<Option<String>, _>("close_evidence_refs").map_err(storage_error)?
            .map(|value| serde_json::from_str(&value)).transpose()?,
        closed_at: row.try_get::<Option<String>, _>("closed_at").map_err(storage_error)?
            .map(|value| parse_ts(&value)).transpose()?,
    };
    finding.validate()?;
    Ok(finding)
}

fn decode_finding_open(row: &sqlx::sqlite::SqliteRow) -> AdapterResult<Finding> {
    decode_finding(row)
}

fn parse_uuid(value: String) -> AdapterResult<Uuid> {
    Uuid::parse_str(&value).map_err(|error| AdapterError::Storage(error.to_string()))
}

fn parse_ts(value: &str) -> AdapterResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|error| AdapterError::Storage(error.to_string()))
}

fn ts(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn storage_error(error: sqlx::Error) -> AdapterError {
    match error {
        sqlx::Error::Database(database_error)
            if database_error.is_unique_violation() =>
        {
            AdapterError::Duplicate(database_error.message().to_owned())
        }
        other => AdapterError::Storage(other.to_string()),
    }
}

fn ci_state_str(value: CiState) -> &'static str {
    match value {
        CiState::Unknown => "unknown",
        CiState::Pending => "pending",
        CiState::Pass => "pass",
        CiState::Fail => "fail",
        CiState::Neutral => "neutral",
    }
}
fn parse_ci(value: &str) -> AdapterResult<CiState> {
    match value {
        "unknown" => Ok(CiState::Unknown),
        "pending" => Ok(CiState::Pending),
        "pass" => Ok(CiState::Pass),
        "fail" => Ok(CiState::Fail),
        "neutral" => Ok(CiState::Neutral),
        _ => Err(AdapterError::Storage(format!("unknown ci_state: {value}"))),
    }
}
fn record_type_str(value: RecordType) -> &'static str {
    match value {
        RecordType::FrozenSpec => "frozen_spec",
        RecordType::Charter => "charter",
        RecordType::ImplementationNote => "implementation_note",
        RecordType::ExecutionResult => "execution_result",
        RecordType::DeterministicCheck => "deterministic_check",
        RecordType::DecisionRecord => "decision_record",
        RecordType::ReferenceMaterial => "reference_material",
    }
}
fn parse_record_type(value: &str) -> AdapterResult<RecordType> {
    match value {
        "frozen_spec" => Ok(RecordType::FrozenSpec),
        "charter" => Ok(RecordType::Charter),
        "implementation_note" => Ok(RecordType::ImplementationNote),
        "execution_result" => Ok(RecordType::ExecutionResult),
        "deterministic_check" => Ok(RecordType::DeterministicCheck),
        "decision_record" => Ok(RecordType::DecisionRecord),
        "reference_material" => Ok(RecordType::ReferenceMaterial),
        _ => Err(AdapterError::InvalidRecordType(value.to_owned())),
    }
}
fn severity_str(value: FindingSeverity) -> &'static str {
    match value {
        FindingSeverity::Critical => "critical",
        FindingSeverity::High => "high",
        FindingSeverity::Medium => "medium",
        FindingSeverity::Low => "low",
        FindingSeverity::Info => "info",
    }
}
fn parse_severity(value: &str) -> AdapterResult<FindingSeverity> {
    match value {
        "critical" => Ok(FindingSeverity::Critical),
        "high" => Ok(FindingSeverity::High),
        "medium" => Ok(FindingSeverity::Medium),
        "low" => Ok(FindingSeverity::Low),
        "info" => Ok(FindingSeverity::Info),
        _ => Err(AdapterError::Storage(format!("unknown severity: {value}"))),
    }
}
fn status_str(value: FindingStatus) -> &'static str {
    match value {
        FindingStatus::Open => "open",
        FindingStatus::InProgress => "in_progress",
        FindingStatus::Closed => "closed",
    }
}
fn parse_status(value: &str) -> AdapterResult<FindingStatus> {
    match value {
        "open" => Ok(FindingStatus::Open),
        "in_progress" => Ok(FindingStatus::InProgress),
        "closed" => Ok(FindingStatus::Closed),
        _ => Err(AdapterError::Storage(format!("unknown finding status: {value}"))),
    }
}
