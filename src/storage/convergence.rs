//! Append-only persistence for SO-submitted convergence control data.
//!
//! This module validates and stores convergence observations. It does not
//! advance the FSM, calculate defect vectors, choose fuse thresholds, or
//! release fuses automatically.

use std::collections::HashSet;

use chrono::DateTime;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};

use crate::{
    adapter::{AdapterError, AdapterResult},
    storage::SqliteStorage,
};

const FSM_STATES: [&str; 8] = [
    "INTAKE",
    "SPEC_FROZEN",
    "IMPLEMENTING",
    "CI_VERIFYING",
    "INDEPENDENT_REVIEW",
    "BOUNDED_FIX",
    "MERGE_GATED",
    "MERGED",
];

const FUSE_STATUSES: [&str; 3] = ["armed", "triggered", "released"];

const FUSE_REASONS: [&str; 4] = [
    "max_fix_rounds",
    "error_fingerprint_repeat",
    "session_rotate",
    "owner_override",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DefectVector {
    pub ci_failures: u64,
    pub blockers: u64,
    pub majors: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FuseStateSnapshot {
    pub status: String,
    pub reason: Option<String>,
    pub triggered_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConvergenceSnapshot {
    pub event_id: String,
    pub work_item_id: String,
    pub sequence: u64,
    pub state: String,
    pub recorded_at: String,
    pub source: String,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub vector: DefectVector,
    pub fix_round: u64,
    pub error_fingerprints: Vec<String>,
    pub fuse_state: FuseStateSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FixRoundRecord {
    pub record_id: String,
    pub work_item_id: String,
    pub fix_round: u64,
    pub attempt_record_id: String,
    pub head_sha: Option<String>,
    pub recorded_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FingerprintOccurrence {
    pub occurrence_id: String,
    pub work_item_id: String,
    pub fingerprint: String,
    pub attempt_record_id: Option<String>,
    pub anchor_id: Option<String>,
    pub observed_at: String,
    pub source_event_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FingerprintSummary {
    pub fingerprint: String,
    pub occurrence_count: u64,
    pub occurrences: Vec<FingerprintOccurrence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FuseEvent {
    pub fuse_event_id: String,
    pub work_item_id: String,
    pub sequence: u64,
    pub status: String,
    pub reason: Option<String>,
    pub recorded_at: String,
    pub triggered_at: Option<String>,
    pub trigger_event_id: Option<String>,
    pub related_fingerprint: Option<String>,
    pub policy_reference: Option<String>,
    pub originating_session: Option<String>,
    /// Required on a release event; points to the immutable trigger row.
    pub trigger_fuse_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnchorReference {
    pub anchor_id: String,
    pub repo: String,
    pub base_sha: String,
    pub head_sha: String,
    pub ci_state: String,
    pub checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConvergenceHistory {
    pub work_item_id: String,
    pub latest_snapshot: Option<ConvergenceSnapshot>,
    pub snapshots: Vec<ConvergenceSnapshot>,
    pub fix_round_history: Vec<FixRoundRecord>,
    pub current_fix_round: u64,
    pub fingerprints: Vec<FingerprintSummary>,
    pub current_fuse: Option<FuseEvent>,
    pub fuse_history: Vec<FuseEvent>,
    pub associated_anchors: Vec<AnchorReference>,
}

pub struct ConvergenceStore {
    pool: SqlitePool,
}

impl ConvergenceStore {
    pub fn new(storage: &SqliteStorage) -> Self {
        Self {
            pool: storage.pool().clone(),
        }
    }

    /// Append one complete SO-submitted snapshot.
    ///
    /// A duplicate or decreasing WorkItem sequence is rejected. No existing
    /// snapshot is updated or replaced, including when a vector dimension rises.
    pub async fn append_snapshot(&self, snapshot: &ConvergenceSnapshot) -> AdapterResult<()> {
        validate_snapshot(snapshot)?;

        let mut tx = self.pool.begin().await.map_err(storage_error)?;

        let latest_sequence: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(sequence) FROM convergence_events WHERE work_item_id = ?",
        )
        .bind(&snapshot.work_item_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(storage_error)?;

        if latest_sequence.is_some_and(|value| snapshot.sequence <= value as u64) {
            return Err(code_error(
                "INVALID_SEQUENCE",
                "snapshot sequence must be greater than every persisted sequence",
            ));
        }

        let vector_json = serde_json::to_string(&snapshot.vector)?;
        let fingerprints_json = serde_json::to_string(&snapshot.error_fingerprints)?;
        let fuse_state_json = serde_json::to_string(&snapshot.fuse_state)?;

        let result = sqlx::query(
            "INSERT INTO convergence_events (
                event_id, work_item_id, sequence, state, recorded_at, source,
                base_sha, head_sha, vector_json, fix_round,
                error_fingerprints_json, fuse_state_json
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&snapshot.event_id)
        .bind(&snapshot.work_item_id)
        .bind(snapshot.sequence as i64)
        .bind(&snapshot.state)
        .bind(&snapshot.recorded_at)
        .bind(&snapshot.source)
        .bind(&snapshot.base_sha)
        .bind(&snapshot.head_sha)
        .bind(vector_json)
        .bind(snapshot.fix_round as i64)
        .bind(fingerprints_json)
        .bind(fuse_state_json)
        .execute(&mut *tx)
        .await;

        if let Err(error) = result {
            if is_unique_violation(&error) {
                return Err(code_error(
                    "INVALID_SEQUENCE",
                    "snapshot event identity or WorkItem sequence already exists",
                ));
            }
            return Err(storage_error(error));
        }

        tx.commit().await.map_err(storage_error)?;
        Ok(())
    }

    /// Append an explicit positive fix-round record linked to an Attempt memory.
    ///
    /// The referenced Attempt is looked up in the same WorkItem. The round is
    /// persisted in SQLite and is therefore independent of process/session life.
    pub async fn append_fix_round(&self, record: &FixRoundRecord) -> AdapterResult<()> {
        validate_identifier(&record.record_id, "record_id")?;
        validate_work_item(&record.work_item_id)?;
        validate_identifier(&record.attempt_record_id, "attempt_record_id")?;
        validate_timestamp(&record.recorded_at)?;

        if record.fix_round == 0 || record.fix_round > i64::MAX as u64 {
            return Err(code_error(
                "INVALID_CONVERGENCE_EVENT",
                "fix_round must be a positive integer",
            ));
        }

        let head_sha = record.head_sha.as_deref().ok_or_else(|| {
            code_error(
                "INVALID_CONVERGENCE_EVENT",
                "head_sha is required for every fix-round record",
            )
        })?;
        validate_sha(head_sha)?;

        let mut tx = self.pool.begin().await.map_err(storage_error)?;
        ensure_memory_reference(
            &mut tx,
            &record.work_item_id,
            &record.attempt_record_id,
            "attempt",
        )
        .await?;

        let latest_round: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(fix_round) FROM convergence_fix_rounds WHERE work_item_id = ?",
        )
        .bind(&record.work_item_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(storage_error)?;

        if latest_round.is_some_and(|value| record.fix_round <= value as u64) {
            return Err(code_error(
                "INVALID_SEQUENCE",
                "fix_round must increase within the WorkItem",
            ));
        }

        let result = sqlx::query(
            "INSERT INTO convergence_fix_rounds (
                record_id, work_item_id, fix_round, attempt_record_id,
                head_sha, recorded_at
             ) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&record.record_id)
        .bind(&record.work_item_id)
        .bind(record.fix_round as i64)
        .bind(&record.attempt_record_id)
        .bind(head_sha)
        .bind(&record.recorded_at)
        .execute(&mut *tx)
        .await;

        if let Err(error) = result {
            if is_unique_violation(&error) {
                return Err(code_error(
                    "INVALID_SEQUENCE",
                    "fix-round identity or round already exists",
                ));
            }
            return Err(storage_error(error));
        }

        tx.commit().await.map_err(storage_error)?;
        Ok(())
    }

    /// Append one fingerprint occurrence.
    ///
    /// The logical fingerprint identity is inserted once per WorkItem, while
    /// every observation gets its own immutable occurrence row.
    pub async fn append_fingerprint_occurrence(
        &self,
        occurrence: &FingerprintOccurrence,
    ) -> AdapterResult<()> {
        validate_identifier(&occurrence.occurrence_id, "occurrence_id")?;
        validate_work_item(&occurrence.work_item_id)?;
        validate_fingerprint(&occurrence.fingerprint)?;
        validate_timestamp(&occurrence.observed_at)?;

        let mut tx = self.pool.begin().await.map_err(storage_error)?;

        if let Some(attempt_id) = occurrence.attempt_record_id.as_deref() {
            validate_identifier(attempt_id, "attempt_record_id")?;
            ensure_memory_reference(&mut tx, &occurrence.work_item_id, attempt_id, "attempt")
                .await?;
        }

        if let Some(anchor_id) = occurrence.anchor_id.as_deref() {
            validate_identifier(anchor_id, "anchor_id")?;
            ensure_memory_reference(&mut tx, &occurrence.work_item_id, anchor_id, "anchor").await?;
        }

        if let Some(event_id) = occurrence.source_event_id.as_deref() {
            validate_identifier(event_id, "source_event_id")?;
            let exists: i64 = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM convergence_events
                    WHERE work_item_id = ? AND event_id = ?
                )",
            )
            .bind(&occurrence.work_item_id)
            .bind(event_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage_error)?;

            if exists == 0 {
                return Err(code_error(
                    "POLICY_REFERENCE_INVALID",
                    "source_event_id does not identify a snapshot in this WorkItem",
                ));
            }
        }

        sqlx::query(
            "INSERT INTO convergence_fingerprints (
                work_item_id, fingerprint, created_at
             ) VALUES (?, ?, ?)
             ON CONFLICT(work_item_id, fingerprint) DO NOTHING",
        )
        .bind(&occurrence.work_item_id)
        .bind(&occurrence.fingerprint)
        .bind(&occurrence.observed_at)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;

        let result = sqlx::query(
            "INSERT INTO convergence_fingerprint_occurrences (
                occurrence_id, work_item_id, fingerprint, attempt_record_id,
                anchor_id, observed_at, source_event_id
             ) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&occurrence.occurrence_id)
        .bind(&occurrence.work_item_id)
        .bind(&occurrence.fingerprint)
        .bind(&occurrence.attempt_record_id)
        .bind(&occurrence.anchor_id)
        .bind(&occurrence.observed_at)
        .bind(&occurrence.source_event_id)
        .execute(&mut *tx)
        .await;

        if let Err(error) = result {
            if is_unique_violation(&error) {
                return Err(code_error(
                    "IMMUTABLE_RECORD",
                    "fingerprint occurrence identity already exists",
                ));
            }
            return Err(storage_error(error));
        }

        tx.commit().await.map_err(storage_error)?;
        Ok(())
    }

    /// Append a fuse event supplied by SO.
    ///
    /// This method validates the event representation and references only.
    /// It does not select thresholds, trigger fuses, or release them itself.
    pub async fn append_fuse_event(&self, event: &FuseEvent) -> AdapterResult<()> {
        validate_identifier(&event.fuse_event_id, "fuse_event_id")?;
        validate_work_item(&event.work_item_id)?;
        validate_timestamp(&event.recorded_at)?;

        if event.sequence == 0 || event.sequence > i64::MAX as u64 {
            return Err(code_error(
                "INVALID_SEQUENCE",
                "fuse event sequence must be a positive integer",
            ));
        }

        if !FUSE_STATUSES.contains(&event.status.as_str()) {
            return Err(code_error(
                "INVALID_CONVERGENCE_EVENT",
                "fuse status must be armed, triggered, or released",
            ));
        }

        if let Some(reason) = event.reason.as_deref() {
            if !FUSE_REASONS.contains(&reason) {
                return Err(code_error(
                    "INVALID_CONVERGENCE_EVENT",
                    "unsupported fuse reason",
                ));
            }
        }

        validate_optional_timestamp(event.triggered_at.as_deref())?;
        if let Some(fingerprint) = event.related_fingerprint.as_deref() {
            validate_fingerprint(fingerprint)?;
        }

        match event.status.as_str() {
            "armed" => {
                if event.reason.is_some()
                    || event.triggered_at.is_some()
                    || event.trigger_event_id.is_some()
                    || event.related_fingerprint.is_some()
                    || event.policy_reference.is_some()
                    || event.originating_session.is_some()
                    || event.trigger_fuse_id.is_some()
                {
                    return Err(code_error(
                        "INVALID_CONVERGENCE_EVENT",
                        "armed fuse event cannot contain trigger or release fields",
                    ));
                }
            }
            "triggered" => {
                if event.reason.is_none()
                    || event.triggered_at.is_none()
                    || event.trigger_event_id.is_none()
                    || event.trigger_fuse_id.is_some()
                {
                    return Err(code_error(
                        "INVALID_CONVERGENCE_EVENT",
                        "triggered fuse requires reason, triggered_at, and trigger_event_id",
                    ));
                }

                if event.reason.as_deref() == Some("error_fingerprint_repeat")
                    && event.related_fingerprint.is_none()
                {
                    return Err(code_error(
                        "INVALID_CONVERGENCE_EVENT",
                        "repeated-fingerprint fuse requires related_fingerprint",
                    ));
                }

                if event.reason.as_deref() == Some("max_fix_rounds")
                    && event.policy_reference.as_deref().is_none_or(str::is_empty)
                {
                    return Err(code_error(
                        "POLICY_REFERENCE_INVALID",
                        "max_fix_rounds fuse requires an SO policy reference",
                    ));
                }

                if event.reason.as_deref() == Some("session_rotate")
                    && event
                        .originating_session
                        .as_deref()
                        .is_none_or(str::is_empty)
                {
                    return Err(code_error(
                        "INVALID_CONVERGENCE_EVENT",
                        "session_rotate fuse requires originating_session",
                    ));
                }
            }
            "released" => {
                if event.trigger_fuse_id.is_none()
                    || event.trigger_event_id.is_none()
                    || event.reason.is_none()
                    || event.triggered_at.is_none()
                {
                    return Err(code_error(
                        "INVALID_CONVERGENCE_EVENT",
                        "released fuse must preserve its trigger reference and reason",
                    ));
                }
            }
            _ => unreachable!(),
        }

        let mut tx = self.pool.begin().await.map_err(storage_error)?;

        let latest_sequence: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(sequence) FROM convergence_fuses WHERE work_item_id = ?",
        )
        .bind(&event.work_item_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(storage_error)?;

        if latest_sequence.is_some_and(|value| event.sequence <= value as u64) {
            return Err(code_error(
                "INVALID_SEQUENCE",
                "fuse event sequence must increase within the WorkItem",
            ));
        }

        if event.status == "triggered" {
            let trigger_event_id = event.trigger_event_id.as_deref().unwrap();
            let exists: i64 = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM convergence_events
                    WHERE work_item_id = ? AND event_id = ?
                )",
            )
            .bind(&event.work_item_id)
            .bind(trigger_event_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage_error)?;

            if exists == 0 {
                return Err(code_error(
                    "POLICY_REFERENCE_INVALID",
                    "trigger_event_id does not identify a snapshot in this WorkItem",
                ));
            }
        }

        if event.status == "released" {
            let trigger = sqlx::query(
                "SELECT status, trigger_event_id, reason, triggered_at,
                        related_fingerprint, policy_reference, originating_session
                 FROM convergence_fuses
                 WHERE work_item_id = ? AND fuse_event_id = ?",
            )
            .bind(&event.work_item_id)
            .bind(event.trigger_fuse_id.as_deref().unwrap())
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?;

            let Some(trigger) = trigger else {
                return Err(code_error(
                    "POLICY_REFERENCE_INVALID",
                    "release must reference an existing trigger event in this WorkItem",
                ));
            };

            let trigger_status: String = trigger.try_get("status").map_err(storage_error)?;
            let trigger_event_id: Option<String> =
                trigger.try_get("trigger_event_id").map_err(storage_error)?;
            let trigger_reason: Option<String> =
                trigger.try_get("reason").map_err(storage_error)?;
            let triggered_at: Option<String> =
                trigger.try_get("triggered_at").map_err(storage_error)?;
            let related_fingerprint: Option<String> = trigger
                .try_get("related_fingerprint")
                .map_err(storage_error)?;
            let policy_reference: Option<String> =
                trigger.try_get("policy_reference").map_err(storage_error)?;
            let originating_session: Option<String> = trigger
                .try_get("originating_session")
                .map_err(storage_error)?;

            if trigger_status != "triggered"
                || trigger_event_id != event.trigger_event_id
                || trigger_reason != event.reason
                || triggered_at != event.triggered_at
                || related_fingerprint != event.related_fingerprint
                || policy_reference != event.policy_reference
                || originating_session != event.originating_session
            {
                return Err(code_error(
                    "POLICY_REFERENCE_INVALID",
                    "release must preserve the original trigger event fields",
                ));
            }
        }

        let result = sqlx::query(
            "INSERT INTO convergence_fuses (
                fuse_event_id, work_item_id, sequence, status, reason, recorded_at,
                triggered_at, trigger_event_id, related_fingerprint,
                policy_reference, originating_session, trigger_fuse_id
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&event.fuse_event_id)
        .bind(&event.work_item_id)
        .bind(event.sequence as i64)
        .bind(&event.status)
        .bind(&event.reason)
        .bind(&event.recorded_at)
        .bind(&event.triggered_at)
        .bind(&event.trigger_event_id)
        .bind(&event.related_fingerprint)
        .bind(&event.policy_reference)
        .bind(&event.originating_session)
        .bind(&event.trigger_fuse_id)
        .execute(&mut *tx)
        .await;

        if let Err(error) = result {
            if is_unique_violation(&error) {
                return Err(code_error(
                    "INVALID_SEQUENCE",
                    "fuse event identity or sequence already exists",
                ));
            }
            return Err(storage_error(error));
        }

        tx.commit().await.map_err(storage_error)?;
        Ok(())
    }

    /// Persist the complete FSM evaluation snapshot for recovery by a later process.
    pub async fn save_evaluation_state(
        &self,
        work_item_id: &str,
        state_json: &str,
        updated_at: &str,
    ) -> AdapterResult<()> {
        validate_work_item(work_item_id)?;
        validate_timestamp(updated_at)?;
        let _: serde_json::Value = serde_json::from_str(state_json).map_err(|_| {
            code_error(
                "INVALID_CONVERGENCE_EVENT",
                "evaluation state is invalid JSON",
            )
        })?;
        sqlx::query(
            "INSERT INTO convergence_evaluation_state (work_item_id, state_json, updated_at)
             VALUES (?, ?, ?)
             ON CONFLICT(work_item_id) DO UPDATE SET
                state_json = excluded.state_json,
                updated_at = excluded.updated_at",
        )
        .bind(work_item_id)
        .bind(state_json)
        .bind(updated_at)
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        Ok(())
    }

    pub async fn load_evaluation_state(&self, work_item_id: &str) -> AdapterResult<Option<String>> {
        validate_work_item(work_item_id)?;
        sqlx::query_scalar(
            "SELECT state_json FROM convergence_evaluation_state WHERE work_item_id = ?",
        )
        .bind(work_item_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error)
    }

    /// Retrieve the full convergence history for one WorkItem.
    ///
    /// Snapshot ordering is by sequence, not timestamp. No synthetic snapshot
    /// or merged vector is constructed.
    pub async fn retrieve(&self, work_item_id: &str) -> AdapterResult<ConvergenceHistory> {
        validate_work_item(work_item_id)?;

        let snapshot_rows = sqlx::query(
            "SELECT * FROM convergence_events
             WHERE work_item_id = ?
             ORDER BY sequence ASC",
        )
        .bind(work_item_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        let mut snapshots = Vec::with_capacity(snapshot_rows.len());
        for row in snapshot_rows {
            snapshots.push(decode_snapshot(&row)?);
        }

        let latest_snapshot = snapshots.last().cloned();

        let fix_rows = sqlx::query(
            "SELECT record_id, work_item_id, fix_round, attempt_record_id,
                    head_sha, recorded_at
             FROM convergence_fix_rounds
             WHERE work_item_id = ?
             ORDER BY fix_round ASC, recorded_at ASC, record_id ASC",
        )
        .bind(work_item_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        let mut fix_round_history = Vec::with_capacity(fix_rows.len());
        for row in fix_rows {
            fix_round_history.push(FixRoundRecord {
                record_id: row.try_get("record_id").map_err(storage_error)?,
                work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
                fix_round: row.try_get::<i64, _>("fix_round").map_err(storage_error)? as u64,
                attempt_record_id: row.try_get("attempt_record_id").map_err(storage_error)?,
                head_sha: row.try_get("head_sha").map_err(storage_error)?,
                recorded_at: row.try_get("recorded_at").map_err(storage_error)?,
            });
        }

        let current_fix_round = fix_round_history
            .last()
            .map(|record| record.fix_round)
            .or_else(|| latest_snapshot.as_ref().map(|snapshot| snapshot.fix_round))
            .unwrap_or(0);

        let fingerprint_rows = sqlx::query(
            "SELECT fingerprint FROM convergence_fingerprints
             WHERE work_item_id = ?
             ORDER BY fingerprint ASC",
        )
        .bind(work_item_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        let mut fingerprints = Vec::with_capacity(fingerprint_rows.len());
        for row in fingerprint_rows {
            let fingerprint: String = row.try_get("fingerprint").map_err(storage_error)?;

            let occurrence_rows = sqlx::query(
                "SELECT occurrence_id, work_item_id, fingerprint, attempt_record_id,
                        anchor_id, observed_at, source_event_id
                 FROM convergence_fingerprint_occurrences
                 WHERE work_item_id = ? AND fingerprint = ?
                 ORDER BY observed_at ASC, occurrence_id ASC",
            )
            .bind(work_item_id)
            .bind(&fingerprint)
            .fetch_all(&self.pool)
            .await
            .map_err(storage_error)?;

            let mut occurrences = Vec::with_capacity(occurrence_rows.len());
            for occurrence in occurrence_rows {
                occurrences.push(FingerprintOccurrence {
                    occurrence_id: occurrence.try_get("occurrence_id").map_err(storage_error)?,
                    work_item_id: occurrence.try_get("work_item_id").map_err(storage_error)?,
                    fingerprint: occurrence.try_get("fingerprint").map_err(storage_error)?,
                    attempt_record_id: occurrence
                        .try_get("attempt_record_id")
                        .map_err(storage_error)?,
                    anchor_id: occurrence.try_get("anchor_id").map_err(storage_error)?,
                    observed_at: occurrence.try_get("observed_at").map_err(storage_error)?,
                    source_event_id: occurrence
                        .try_get("source_event_id")
                        .map_err(storage_error)?,
                });
            }

            fingerprints.push(FingerprintSummary {
                fingerprint,
                occurrence_count: occurrences.len() as u64,
                occurrences,
            });
        }

        let fuse_rows = sqlx::query(
            "SELECT fuse_event_id, work_item_id, sequence, status, reason, recorded_at,
                    triggered_at, trigger_event_id, related_fingerprint,
                    policy_reference, originating_session, trigger_fuse_id
             FROM convergence_fuses
             WHERE work_item_id = ?
             ORDER BY sequence ASC, recorded_at ASC, fuse_event_id ASC",
        )
        .bind(work_item_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        let mut fuse_history = Vec::with_capacity(fuse_rows.len());
        for row in fuse_rows {
            fuse_history.push(decode_fuse(&row)?);
        }

        let current_fuse = fuse_history.last().cloned();

        let mut associated_anchors = Vec::new();
        let mut seen_anchor_ids = HashSet::new();

        for fingerprint in &fingerprints {
            for occurrence in &fingerprint.occurrences {
                if let Some(anchor_id) = occurrence.anchor_id.as_deref() {
                    if seen_anchor_ids.insert(anchor_id.to_owned()) {
                        if let Some(anchor) =
                            load_anchor(&self.pool, work_item_id, anchor_id).await?
                        {
                            associated_anchors.push(anchor);
                        }
                    }
                }
            }
        }

        let mut anchor_shas = HashSet::new();
        for snapshot in &snapshots {
            if let Some(sha) = snapshot.base_sha.as_deref() {
                anchor_shas.insert(sha.to_owned());
            }
            if let Some(sha) = snapshot.head_sha.as_deref() {
                anchor_shas.insert(sha.to_owned());
            }
        }

        if !anchor_shas.is_empty() {
            let anchor_rows = sqlx::query(
                "SELECT memory_id,
                        json_extract(type_data_json, '$.data.repo') AS repo,
                        json_extract(type_data_json, '$.data.base_sha') AS base_sha,
                        json_extract(type_data_json, '$.data.head_sha') AS head_sha,
                        json_extract(type_data_json, '$.data.ci_state') AS ci_state,
                        json_extract(type_data_json, '$.data.checked_at') AS checked_at
                 FROM engineering_memories
                 WHERE work_item_id = ? AND memory_type = 'anchor'
                 ORDER BY captured_at ASC, memory_id ASC",
            )
            .bind(work_item_id)
            .fetch_all(&self.pool)
            .await
            .map_err(storage_error)?;

            for row in anchor_rows {
                let anchor_id: String = row.try_get("memory_id").map_err(storage_error)?;
                let base_sha: String = row.try_get("base_sha").map_err(storage_error)?;
                let head_sha: String = row.try_get("head_sha").map_err(storage_error)?;

                if (anchor_shas.contains(&base_sha) || anchor_shas.contains(&head_sha))
                    && seen_anchor_ids.insert(anchor_id.clone())
                {
                    associated_anchors.push(AnchorReference {
                        anchor_id,
                        repo: row.try_get("repo").map_err(storage_error)?,
                        base_sha,
                        head_sha,
                        ci_state: row.try_get("ci_state").map_err(storage_error)?,
                        checked_at: row.try_get("checked_at").map_err(storage_error)?,
                    });
                }
            }
        }

        Ok(ConvergenceHistory {
            work_item_id: work_item_id.to_owned(),
            latest_snapshot,
            snapshots,
            fix_round_history,
            current_fix_round,
            fingerprints,
            current_fuse,
            fuse_history,
            associated_anchors,
        })
    }
}

fn validate_snapshot(snapshot: &ConvergenceSnapshot) -> AdapterResult<()> {
    validate_identifier(&snapshot.event_id, "event_id")?;
    validate_work_item(&snapshot.work_item_id)?;
    validate_timestamp(&snapshot.recorded_at)?;

    if snapshot.sequence == 0 || snapshot.sequence > i64::MAX as u64 {
        return Err(code_error(
            "INVALID_SEQUENCE",
            "snapshot sequence must be a positive integer",
        ));
    }

    if !FSM_STATES.contains(&snapshot.state.as_str()) {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "unknown convergence FSM state",
        ));
    }

    if snapshot.source.trim().is_empty() {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "snapshot source is required",
        ));
    }

    if snapshot.fix_round > i64::MAX as u64 {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "fix_round exceeds SQLite integer range",
        ));
    }

    validate_optional_sha(snapshot.base_sha.as_deref())?;
    validate_optional_sha(snapshot.head_sha.as_deref())?;

    let mut unique_fingerprints = HashSet::new();
    for fingerprint in &snapshot.error_fingerprints {
        validate_fingerprint(fingerprint)?;
        if !unique_fingerprints.insert(fingerprint) {
            return Err(code_error(
                "INVALID_CONVERGENCE_EVENT",
                "error_fingerprints must not contain duplicate digests",
            ));
        }
    }

    let fuse = &snapshot.fuse_state;
    if !FUSE_STATUSES.contains(&fuse.status.as_str()) {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "unknown fuse status",
        ));
    }

    if let Some(reason) = fuse.reason.as_deref() {
        if !FUSE_REASONS.contains(&reason) {
            return Err(code_error(
                "INVALID_CONVERGENCE_EVENT",
                "unknown fuse reason",
            ));
        }
    }

    validate_optional_timestamp(fuse.triggered_at.as_deref())?;

    if fuse.status == "armed" && (fuse.reason.is_some() || fuse.triggered_at.is_some()) {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "armed fuse snapshot cannot contain trigger fields",
        ));
    }

    if fuse.status == "triggered" && (fuse.reason.is_none() || fuse.triggered_at.is_none()) {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "triggered fuse snapshot requires reason and triggered_at",
        ));
    }

    if fuse.status == "released" && (fuse.reason.is_none() || fuse.triggered_at.is_none()) {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "released fuse snapshot must preserve reason and triggered_at",
        ));
    }

    Ok(())
}

fn validate_identifier(value: &str, field: &str) -> AdapterResult<()> {
    if value.trim().is_empty() || value.len() > 128 {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            format!("{field} must be non-empty and at most 128 bytes"),
        ));
    }
    Ok(())
}

fn validate_work_item(value: &str) -> AdapterResult<()> {
    validate_identifier(value, "work_item_id")
}

fn validate_timestamp(value: &str) -> AdapterResult<()> {
    if DateTime::parse_from_rfc3339(value).is_err() {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "timestamp must be RFC3339",
        ));
    }
    Ok(())
}

fn validate_optional_timestamp(value: Option<&str>) -> AdapterResult<()> {
    if let Some(value) = value {
        validate_timestamp(value)?;
    }
    Ok(())
}

fn validate_sha(value: &str) -> AdapterResult<()> {
    let valid_length = value.len() == 40 || value.len() == 64;
    if !valid_length
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(code_error(
            "INVALID_ANCHOR",
            "SHA must be a full lowercase 40- or 64-character hexadecimal value",
        ));
    }
    Ok(())
}

fn validate_optional_sha(value: Option<&str>) -> AdapterResult<()> {
    if let Some(value) = value {
        validate_sha(value)?;
    }
    Ok(())
}

fn validate_fingerprint(value: &str) -> AdapterResult<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(code_error(
            "INVALID_CONVERGENCE_EVENT",
            "fingerprint must be exactly 64 lowercase hexadecimal characters",
        ));
    }
    Ok(())
}

async fn ensure_memory_reference(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    work_item_id: &str,
    memory_id: &str,
    expected_type: &str,
) -> AdapterResult<()> {
    let memory_type: Option<String> = sqlx::query_scalar(
        "SELECT memory_type FROM engineering_memories
         WHERE work_item_id = ? AND memory_id = ?",
    )
    .bind(work_item_id)
    .bind(memory_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage_error)?;

    if memory_type.as_deref() != Some(expected_type) {
        return Err(code_error(
            "POLICY_REFERENCE_INVALID",
            format!("referenced {expected_type} record does not exist in this WorkItem"),
        ));
    }

    Ok(())
}

fn decode_snapshot(row: &sqlx::sqlite::SqliteRow) -> AdapterResult<ConvergenceSnapshot> {
    let vector_json: String = row.try_get("vector_json").map_err(storage_error)?;
    let fingerprints_json: String = row
        .try_get("error_fingerprints_json")
        .map_err(storage_error)?;
    let fuse_state_json: String = row.try_get("fuse_state_json").map_err(storage_error)?;

    Ok(ConvergenceSnapshot {
        event_id: row.try_get("event_id").map_err(storage_error)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        sequence: row.try_get::<i64, _>("sequence").map_err(storage_error)? as u64,
        state: row.try_get("state").map_err(storage_error)?,
        recorded_at: row.try_get("recorded_at").map_err(storage_error)?,
        source: row.try_get("source").map_err(storage_error)?,
        base_sha: row.try_get("base_sha").map_err(storage_error)?,
        head_sha: row.try_get("head_sha").map_err(storage_error)?,
        vector: serde_json::from_str(&vector_json)?,
        fix_round: row.try_get::<i64, _>("fix_round").map_err(storage_error)? as u64,
        error_fingerprints: serde_json::from_str(&fingerprints_json)?,
        fuse_state: serde_json::from_str(&fuse_state_json)?,
    })
}

fn decode_fuse(row: &sqlx::sqlite::SqliteRow) -> AdapterResult<FuseEvent> {
    Ok(FuseEvent {
        fuse_event_id: row.try_get("fuse_event_id").map_err(storage_error)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        sequence: row.try_get::<i64, _>("sequence").map_err(storage_error)? as u64,
        status: row.try_get("status").map_err(storage_error)?,
        reason: row.try_get("reason").map_err(storage_error)?,
        recorded_at: row.try_get("recorded_at").map_err(storage_error)?,
        triggered_at: row.try_get("triggered_at").map_err(storage_error)?,
        trigger_event_id: row.try_get("trigger_event_id").map_err(storage_error)?,
        related_fingerprint: row.try_get("related_fingerprint").map_err(storage_error)?,
        policy_reference: row.try_get("policy_reference").map_err(storage_error)?,
        originating_session: row.try_get("originating_session").map_err(storage_error)?,
        trigger_fuse_id: row.try_get("trigger_fuse_id").map_err(storage_error)?,
    })
}

async fn load_anchor(
    pool: &SqlitePool,
    work_item_id: &str,
    anchor_id: &str,
) -> AdapterResult<Option<AnchorReference>> {
    let row = sqlx::query(
        "SELECT memory_id,
                json_extract(type_data_json, '$.data.repo') AS repo,
                json_extract(type_data_json, '$.data.base_sha') AS base_sha,
                json_extract(type_data_json, '$.data.head_sha') AS head_sha,
                json_extract(type_data_json, '$.data.ci_state') AS ci_state,
                json_extract(type_data_json, '$.data.checked_at') AS checked_at
         FROM engineering_memories
         WHERE work_item_id = ? AND memory_id = ? AND memory_type = 'anchor'",
    )
    .bind(work_item_id)
    .bind(anchor_id)
    .fetch_optional(pool)
    .await
    .map_err(storage_error)?;

    row.map(|row| {
        Ok(AnchorReference {
            anchor_id: row.try_get("memory_id").map_err(storage_error)?,
            repo: row.try_get("repo").map_err(storage_error)?,
            base_sha: row.try_get("base_sha").map_err(storage_error)?,
            head_sha: row.try_get("head_sha").map_err(storage_error)?,
            ci_state: row.try_get("ci_state").map_err(storage_error)?,
            checked_at: row.try_get("checked_at").map_err(storage_error)?,
        })
    })
    .transpose()
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(
        error,
        sqlx::Error::Database(database_error)
            if database_error.is_unique_violation()
    )
}

fn code_error(code: &str, message: impl std::fmt::Display) -> AdapterError {
    AdapterError::Validation(format!("{code}: {message}"))
}

fn storage_error(error: impl std::fmt::Display) -> AdapterError {
    AdapterError::Storage(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_DB: AtomicU64 = AtomicU64::new(0);

    async fn setup() -> (ConvergenceStore, SqliteStorage, std::path::PathBuf) {
        let id = NEXT_DB.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ai-memory-convergence-{}-{id}.sqlite",
            std::process::id()
        ));
        let storage = SqliteStorage::open(&path).await.unwrap();
        let store = ConvergenceStore::new(&storage);
        (store, storage, path)
    }

    fn snapshot(event_id: &str, sequence: u64, vector: DefectVector) -> ConvergenceSnapshot {
        ConvergenceSnapshot {
            event_id: event_id.into(),
            work_item_id: "WI-CONV-TEST".into(),
            sequence,
            state: "CI_VERIFYING".into(),
            recorded_at: format!("2026-11-30T10:{:02}:00Z", sequence),
            source: "session-ops".into(),
            base_sha: Some("a".repeat(40)),
            head_sha: Some("b".repeat(40)),
            vector,
            fix_round: sequence,
            error_fingerprints: vec![],
            fuse_state: FuseStateSnapshot {
                status: "armed".into(),
                reason: None,
                triggered_at: None,
            },
        }
    }

    fn vector(ci_failures: u64, blockers: u64, majors: u64) -> DefectVector {
        DefectVector {
            ci_failures,
            blockers,
            majors,
        }
    }

    fn assert_code(result: AdapterResult<()>, expected: &str) {
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains(expected),
            "expected error code {expected}, got {error}"
        );
    }

    async fn insert_test_memory(storage: &SqliteStorage, memory_id: &str, memory_type: &str) {
        let data = match memory_type {
            "attempt" => {
                serde_json::json!({"severity": null, "data": {
                    "memory_type": "attempt",
                    "attempt_kind": "test",
                    "base_sha": null,
                    "head_sha": null,
                    "result": null,
                    "error_fingerprint": null,
                    "related_findings": []
                }})
            }
            "anchor" => {
                serde_json::json!({"severity": null, "data": {
                    "memory_type": "anchor",
                    "repo": "owner/repo",
                    "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "pr": null,
                    "ci_state": "passed",
                    "checked_at": "2026-11-30T10:00:00Z"
                }})
            }
            _ => unreachable!(),
        };

        sqlx::query(
            "INSERT INTO engineering_memories (
                memory_id, work_item_id, memory_type, schema_version, content,
                status, source_type, source_id, author_role, captured_at,
                content_hash, supersedes, type_data_json, metadata_json, created_at
             ) VALUES (?, 'WI-CONV-TEST', ?, 1, 'test', 'started',
                       'execution_result', 'test-run', 'implementer',
                       '2026-11-30T10:00:00Z', ?, NULL, ?, '{}',
                       '2026-11-30T10:00:00Z')",
        )
        .bind(memory_id)
        .bind(memory_type)
        .bind(format!("test-hash-{memory_id}"))
        .bind(data.to_string())
        .execute(storage.pool())
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn snapshot_round_trip_and_sequence_are_append_only() {
        let (store, _storage, path) = setup().await;

        let first = snapshot("event-1", 1, vector(2, 1, 3));
        store.append_snapshot(&first).await.unwrap();

        let duplicate = store.append_snapshot(&first).await;
        assert_code(duplicate, "INVALID_SEQUENCE");

        let second = snapshot("event-2", 2, vector(4, 1, 3));
        store.append_snapshot(&second).await.unwrap();

        let history = store.retrieve("WI-CONV-TEST").await.unwrap();
        assert_eq!(history.snapshots.len(), 2);
        assert_eq!(history.latest_snapshot, Some(second));
        assert_eq!(history.snapshots[0], first);
        assert_eq!(history.snapshots[0].vector, vector(2, 1, 3));

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn snapshot_rejects_invalid_vector_state_and_scope() {
        let (store, _storage, path) = setup().await;

        let mut invalid = snapshot("event-invalid", 1, vector(0, 0, 0));
        invalid.state = "NOT_A_STATE".into();
        assert_code(
            store.append_snapshot(&invalid).await,
            "INVALID_CONVERGENCE_EVENT",
        );

        invalid.state = "CI_VERIFYING".into();
        invalid.base_sha = Some("short".into());
        assert_code(store.append_snapshot(&invalid).await, "INVALID_ANCHOR");

        assert!(store.retrieve("").await.is_err());

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn fix_round_requires_attempt_and_persists_across_retrieval() {
        let (store, storage, path) = setup().await;

        let missing = FixRoundRecord {
            record_id: "fix-1".into(),
            work_item_id: "WI-CONV-TEST".into(),
            fix_round: 1,
            attempt_record_id: "missing-attempt".into(),
            head_sha: Some("b".repeat(40)),
            recorded_at: "2026-11-30T10:00:00Z".into(),
        };
        assert_code(
            store.append_fix_round(&missing).await,
            "POLICY_REFERENCE_INVALID",
        );

        insert_test_memory(&storage, "attempt-1", "attempt").await;

        let missing_sha = FixRoundRecord {
            record_id: "fix-no-sha".into(),
            work_item_id: "WI-CONV-TEST".into(),
            fix_round: 1,
            attempt_record_id: "attempt-1".into(),
            head_sha: None,
            recorded_at: "2026-11-30T10:00:00Z".into(),
        };
        assert_code(
            store.append_fix_round(&missing_sha).await,
            "INVALID_CONVERGENCE_EVENT",
        );

        let valid = FixRoundRecord {
            record_id: "fix-1".into(),
            work_item_id: "WI-CONV-TEST".into(),
            fix_round: 1,
            attempt_record_id: "attempt-1".into(),
            head_sha: Some("b".repeat(40)),
            recorded_at: "2026-11-30T10:00:00Z".into(),
        };
        store.append_fix_round(&valid).await.unwrap();

        let duplicate = FixRoundRecord {
            record_id: "fix-2".into(),
            work_item_id: "WI-CONV-TEST".into(),
            fix_round: 1,
            attempt_record_id: "attempt-1".into(),
            head_sha: Some("b".repeat(40)),
            recorded_at: "2026-11-30T10:01:00Z".into(),
        };
        assert_code(store.append_fix_round(&duplicate).await, "INVALID_SEQUENCE");

        let history = store.retrieve("WI-CONV-TEST").await.unwrap();
        assert_eq!(history.current_fix_round, 1);
        assert_eq!(history.fix_round_history, vec![valid]);

        drop(store);
        drop(storage);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn fingerprint_occurrences_are_not_deduplicated() {
        let (store, storage, path) = setup().await;
        insert_test_memory(&storage, "attempt-fp", "attempt").await;
        insert_test_memory(&storage, "anchor-fp", "anchor").await;

        let first = FingerprintOccurrence {
            occurrence_id: "occurrence-1".into(),
            work_item_id: "WI-CONV-TEST".into(),
            fingerprint: "c".repeat(64),
            attempt_record_id: Some("attempt-fp".into()),
            anchor_id: Some("anchor-fp".into()),
            observed_at: "2026-11-30T10:00:00Z".into(),
            source_event_id: None,
        };
        store.append_fingerprint_occurrence(&first).await.unwrap();

        let mut second = first.clone();
        second.occurrence_id = "occurrence-2".into();
        second.observed_at = "2026-11-30T10:01:00Z".into();
        store.append_fingerprint_occurrence(&second).await.unwrap();

        let mut invalid = first.clone();
        invalid.occurrence_id = "occurrence-invalid".into();
        invalid.fingerprint = "C".repeat(64);
        assert_code(
            store.append_fingerprint_occurrence(&invalid).await,
            "INVALID_CONVERGENCE_EVENT",
        );

        let history = store.retrieve("WI-CONV-TEST").await.unwrap();
        assert_eq!(history.fingerprints.len(), 1);
        assert_eq!(history.fingerprints[0].occurrence_count, 2);
        assert_eq!(history.fingerprints[0].occurrences, vec![first, second]);
        assert_eq!(history.associated_anchors.len(), 1);
        assert_eq!(history.associated_anchors[0].anchor_id, "anchor-fp");

        drop(store);
        drop(storage);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn fuse_trigger_remains_after_release() {
        let (store, _storage, path) = setup().await;

        let snapshot = snapshot("event-trigger", 1, vector(1, 0, 0));
        store.append_snapshot(&snapshot).await.unwrap();

        let triggered = FuseEvent {
            fuse_event_id: "fuse-trigger".into(),
            work_item_id: "WI-CONV-TEST".into(),
            sequence: 1,
            status: "triggered".into(),
            reason: Some("owner_override".into()),
            recorded_at: "2026-11-30T10:01:00Z".into(),
            triggered_at: Some("2026-11-30T10:00:00Z".into()),
            trigger_event_id: Some("event-trigger".into()),
            related_fingerprint: None,
            policy_reference: None,
            originating_session: None,
            trigger_fuse_id: None,
        };
        store.append_fuse_event(&triggered).await.unwrap();

        let mut released = triggered.clone();
        released.fuse_event_id = "fuse-release".into();
        released.sequence = 2;
        released.status = "released".into();
        released.recorded_at = "2026-11-30T10:02:00Z".into();
        released.trigger_fuse_id = Some("fuse-trigger".into());
        store.append_fuse_event(&released).await.unwrap();

        let history = store.retrieve("WI-CONV-TEST").await.unwrap();
        assert_eq!(history.fuse_history, vec![triggered, released.clone()]);
        assert_eq!(history.current_fuse, Some(released));
        assert_eq!(history.fuse_history[0].status, "triggered");

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn fuse_rejects_unknown_reason_and_missing_trigger_reference() {
        let (store, _storage, path) = setup().await;

        let invalid = FuseEvent {
            fuse_event_id: "fuse-invalid".into(),
            work_item_id: "WI-CONV-TEST".into(),
            sequence: 1,
            status: "triggered".into(),
            reason: Some("unknown_reason".into()),
            recorded_at: "2026-11-30T10:01:00Z".into(),
            triggered_at: Some("2026-11-30T10:00:00Z".into()),
            trigger_event_id: Some("missing-event".into()),
            related_fingerprint: None,
            policy_reference: None,
            originating_session: None,
            trigger_fuse_id: None,
        };

        assert_code(
            store.append_fuse_event(&invalid).await,
            "INVALID_CONVERGENCE_EVENT",
        );

        let mut valid_shape = invalid;
        valid_shape.fuse_event_id = "fuse-missing-event".into();
        valid_shape.reason = Some("owner_override".into());
        assert_code(
            store.append_fuse_event(&valid_shape).await,
            "POLICY_REFERENCE_INVALID",
        );

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn snapshot_sequence_cannot_be_reused_or_decreased() {
        let (store, _storage, path) = setup().await;

        store
            .append_snapshot(&snapshot("event-2", 2, vector(0, 0, 0)))
            .await
            .unwrap();

        assert_code(
            store
                .append_snapshot(&snapshot("event-1", 1, vector(1, 0, 0)))
                .await,
            "INVALID_SEQUENCE",
        );

        assert_code(
            store
                .append_snapshot(&snapshot("event-2b", 2, vector(1, 0, 0)))
                .await,
            "INVALID_SEQUENCE",
        );

        drop(store);
        let _ = fs::remove_file(path);
    }
}
