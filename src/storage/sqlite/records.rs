use super::*;

impl SqliteStorage {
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
}

/// Validate the canonical SHA-256 wire representation required by V2-CANON-04.
fn is_canonical_sha256_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
}
