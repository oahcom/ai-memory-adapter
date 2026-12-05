use crate::adapter::AdapterResult;
use crate::storage::SqliteStorage;
use sqlx::Row;
use sqlx::SqlitePool;
use std::collections::HashSet;

use super::types_validation::*;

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
