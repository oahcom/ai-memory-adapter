use sqlx::{Row, SqlitePool};

use crate::adapter::{
    AdapterError, AdapterResult, AntiPatternStatus, AttemptRecord, RecordContent, RecordState,
    Role, TrustedActor, TypedRecord, Visibility,
};

#[derive(Debug, Clone)]
pub struct StoreOutcome {
    pub record: TypedRecord,
    pub deduplicated: bool,
}

#[derive(Clone)]
pub struct EngineeringStore {
    pool: SqlitePool,
}

impl EngineeringStore {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// The INSERT's unique constraint is the serialization point. No
    /// check-then-insert SELECT occurs outside the write transaction.
    pub async fn store_typed(&self, record: &TypedRecord) -> AdapterResult<StoreOutcome> {
        record.validate()?;
        let canonical = record.canonical_payload()?;
        let payload = serde_json::to_string(record)?;
        let mut tx = self.pool.begin().await.map_err(storage_error)?;

        let inserted = sqlx::query(
            "INSERT INTO engineering_memories
             (record_id, work_item_id, record_type, schema_version, idempotency_key,
              canonical_payload, payload_json, visibility, state, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(work_item_id, record_type, idempotency_key) DO NOTHING",
        )
        .bind(&record.record_id)
        .bind(&record.work_item_id)
        .bind(record.record_type.as_str())
        .bind(&record.schema_version)
        .bind(&record.idempotency_key)
        .bind(&canonical)
        .bind(&payload)
        .bind(visibility_str(record.visibility))
        .bind(state_str(record.state))
        .bind(record.created_at.to_rfc3339())
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;

        let row = sqlx::query(
            "SELECT record_id, canonical_payload, payload_json
             FROM engineering_memories
             WHERE work_item_id = ? AND record_type = ? AND idempotency_key = ?",
        )
        .bind(&record.work_item_id)
        .bind(record.record_type.as_str())
        .bind(&record.idempotency_key)
        .fetch_one(&mut *tx)
        .await
        .map_err(storage_error)?;

        let stored_canonical: String = row.try_get("canonical_payload").map_err(storage_error)?;
        let stored_payload: String = row.try_get("payload_json").map_err(storage_error)?;
        let stored: TypedRecord = serde_json::from_str(&stored_payload)?;

        if stored_canonical != canonical {
            tx.rollback().await.map_err(storage_error)?;
            return Err(AdapterError::Storage(
                "IDEMPOTENCY_CONFLICT: business key already exists with different canonical content"
                    .into(),
            ));
        }

        tx.commit().await.map_err(storage_error)?;
        Ok(StoreOutcome {
            record: stored,
            deduplicated: inserted.rows_affected() == 0,
        })
    }

    /// Role is supplied by trusted in-process code, never deserialized from
    /// the JSON request. A process with direct DB access remains outside this
    /// API's isolation boundary (see contract §14.3).
    pub async fn get_typed(
        &self,
        work_item_id: &str,
        record_id: &str,
        role: Role,
    ) -> AdapterResult<Option<TypedRecord>> {
        let allowed = allowed_visibility(role);
        let row = sqlx::query(
            "SELECT payload_json FROM engineering_memories
             WHERE work_item_id = ? AND record_id = ? AND visibility IN (?, ?, ?, ?)",
        )
        .bind(work_item_id)
        .bind(record_id)
        .bind(allowed[0])
        .bind(allowed[1])
        .bind(allowed[2])
        .bind(allowed[3])
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error)?;

        row.map(|row| {
            let payload: String = row.try_get("payload_json").map_err(storage_error)?;
            serde_json::from_str(&payload).map_err(AdapterError::from)
        })
        .transpose()
    }

    pub async fn list_typed(
        &self,
        work_item_id: &str,
        role: Role,
        limit: u32,
    ) -> AdapterResult<Vec<TypedRecord>> {
        if work_item_id.trim().is_empty() || limit == 0 || limit > 500 {
            return Err(AdapterError::Validation(
                "list_typed requires one work_item_id and limit 1..=500".into(),
            ));
        }
        let allowed = allowed_visibility(role);
        let rows = sqlx::query(
            "SELECT payload_json FROM engineering_memories
             WHERE work_item_id = ? AND visibility IN (?, ?, ?, ?)
             ORDER BY created_at ASC, record_id ASC LIMIT ?",
        )
        .bind(work_item_id)
        .bind(allowed[0])
        .bind(allowed[1])
        .bind(allowed[2])
        .bind(allowed[3])
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        rows.into_iter()
            .map(|row| {
                let payload: String = row.try_get("payload_json").map_err(storage_error)?;
                serde_json::from_str(&payload).map_err(AdapterError::from)
            })
            .collect()
    }

    pub async fn close_finding(
        &self,
        work_item_id: &str,
        record_id: &str,
        actor: TrustedActor,
        closure: crate::adapter::FindingClosure,
    ) -> AdapterResult<TypedRecord> {
        let mut tx = self.pool.begin().await.map_err(storage_error)?;
        let row = sqlx::query(
            "SELECT payload_json FROM engineering_memories
             WHERE work_item_id = ? AND record_id = ? AND record_type = 'open_finding'",
        )
        .bind(work_item_id)
        .bind(record_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(storage_error)?;

        let payload: String = row.try_get("payload_json").map_err(storage_error)?;
        let mut record: TypedRecord = serde_json::from_str(&payload)?;
        record.close_finding(actor, closure)?;
        let updated_payload = serde_json::to_string(&record)?;

        let result = sqlx::query(
            "UPDATE engineering_memories
             SET payload_json = ?, state = 'closed'
             WHERE work_item_id = ? AND record_id = ? AND state = 'active'",
        )
        .bind(updated_payload)
        .bind(work_item_id)
        .bind(record_id)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;

        if result.rows_affected() != 1 {
            tx.rollback().await.map_err(storage_error)?;
            return Err(AdapterError::Storage(
                "FINDING_CLOSE_INVALID: finding was concurrently transitioned".into(),
            ));
        }
        tx.commit().await.map_err(storage_error)?;
        Ok(record)
    }

    pub async fn record_attempt(
        &self,
        record: TypedRecord,
    ) -> AdapterResult<crate::storage::engineering::StoreOutcome> {
        if !matches!(
            &record.content,
            RecordContent::Attempt(AttemptRecord { .. })
        ) {
            return Err(AdapterError::Validation(
                "record_attempt requires an AttemptRecord".into(),
            ));
        }
        self.store_typed(&record).await
    }

    pub async fn invalidate_anti_pattern(
        &self,
        work_item_id: &str,
        record_id: &str,
        actor: TrustedActor,
        reason: &str,
        evidence_refs: &[String],
    ) -> AdapterResult<TypedRecord> {
        if actor.role() != Role::Owner && actor.role() != Role::IndependentReviewer {
            return Err(AdapterError::Validation("AUTHORIZATION_DENIED".into()));
        }
        if reason.trim().is_empty() || evidence_refs.is_empty() {
            return Err(AdapterError::Validation(
                "anti-pattern invalidation requires reason and evidence".into(),
            ));
        }

        let mut tx = self.pool.begin().await.map_err(storage_error)?;
        let row = sqlx::query(
            "SELECT payload_json FROM engineering_memories
             WHERE work_item_id = ? AND record_id = ? AND record_type = 'anti_pattern'",
        )
        .bind(work_item_id)
        .bind(record_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(storage_error)?;
        let payload: String = row.try_get("payload_json").map_err(storage_error)?;
        let mut record: TypedRecord = serde_json::from_str(&payload)?;

        let RecordContent::AntiPattern(ref mut anti) = record.content else {
            return Err(AdapterError::Validation("record is not AntiPattern".into()));
        };
        if anti.status != AntiPatternStatus::Active {
            return Err(AdapterError::Validation(
                "anti-pattern transition is not monotonic".into(),
            ));
        }
        anti.status = AntiPatternStatus::Invalidated;
        anti.invalidation_reason = Some(reason.to_owned());
        record.state = RecordState::Invalidated;
        record.evidence_refs.extend_from_slice(evidence_refs);
        let updated = serde_json::to_string(&record)?;

        let result = sqlx::query(
            "UPDATE engineering_memories
             SET payload_json = ?, state = 'invalidated'
             WHERE work_item_id = ? AND record_id = ? AND state = 'active'",
        )
        .bind(updated)
        .bind(work_item_id)
        .bind(record_id)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
        if result.rows_affected() != 1 {
            tx.rollback().await.map_err(storage_error)?;
            return Err(AdapterError::Storage(
                "concurrent anti-pattern transition".into(),
            ));
        }
        tx.commit().await.map_err(storage_error)?;
        Ok(record)
    }
}

fn allowed_visibility(role: Role) -> [&'static str; 4] {
    match role {
        Role::Implementer => [
            "public",
            "implementer_private",
            "__not_visible__",
            "__not_visible__",
        ],
        Role::IndependentReviewer => [
            "public",
            "reviewer_private",
            "__not_visible__",
            "__not_visible__",
        ],
        Role::Owner => [
            "public",
            "implementer_private",
            "reviewer_private",
            "owner_only",
        ],
    }
}

fn visibility_str(value: Visibility) -> &'static str {
    match value {
        Visibility::Public => "public",
        Visibility::ImplementerPrivate => "implementer_private",
        Visibility::ReviewerPrivate => "reviewer_private",
        Visibility::OwnerOnly => "owner_only",
    }
}

fn state_str(value: RecordState) -> &'static str {
    match value {
        RecordState::Active => "active",
        RecordState::Superseded => "superseded",
        RecordState::Closed => "closed",
        RecordState::Invalidated => "invalidated",
    }
}

fn storage_error(error: impl std::fmt::Display) -> AdapterError {
    AdapterError::Storage(error.to_string())
}
