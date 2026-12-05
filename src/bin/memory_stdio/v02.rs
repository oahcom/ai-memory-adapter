use super::*;

pub(super) fn is_typed_v2_request(operation: &str, payload: &Map<String, Value>) -> bool {
    match operation {
        "store" => payload.contains_key("scope") || payload.contains_key("memory"),
        "retrieve" => {
            !payload.contains_key("work_item_id")
                || payload.contains_key("scope")
                || payload.contains_key("filter")
                || payload.contains_key("receipt_request_id")
                || payload.contains_key("memory_id")
        }
        _ => false,
    }
}

pub(super) fn valid_payload_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) async fn get_store_status(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
    capability: Option<&VerifiedCapability>,
) -> Result<Value, Failure> {
    let capability = capability.ok_or_else(|| {
        Failure::new(
            "CAPABILITY_MISSING",
            "get_store_status requires a verified capability",
        )
    })?;
    let work_item_id = work_item_scope(payload)?;
    let session_id = required_str(payload, "session_id")?;
    if !capability.permits_work_item(&work_item_id)
        || !capability.permits_session(&session_id)
        || !capability.permits_operation("memory.retrieve")
    {
        return Err(Failure::new(
            "CAPABILITY_SCOPE_DENIED",
            "capability does not authorize this store-status lookup",
        ));
    }
    let idempotency_key = required_str(payload, "idempotency_key")?;
    if idempotency_key.len() > MAX_REQUEST_ID_BYTES {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "idempotency_key exceeds the 128-byte limit",
        ));
    }
    let payload_digest = required_str(payload, "payload_digest")?;
    if !valid_payload_digest(&payload_digest) {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "payload_digest must be 64 lowercase hexadecimal characters",
        ));
    }

    let storage = open_storage(db_path, slot).await?;
    match storage
        .get_flat_store_status(
            &work_item_id,
            &session_id,
            &idempotency_key,
            &payload_digest,
        )
        .await
        .map_err(storage_failure)?
    {
        FlatStoreStatus::Persisted {
            memory_id,
            operation_type,
            payload_digest,
        } => Ok(json!({
            "status": "PERSISTED",
            "memory_id": memory_id.to_string(),
            "operation_type": operation_type,
            "payload_digest": payload_digest,
        })),
        FlatStoreStatus::NotFound => Ok(json!({ "status": "NOT_FOUND" })),
        FlatStoreStatus::IdempotencyConflict => Ok(json!({ "status": "IDEMPOTENCY_CONFLICT" })),
    }
}

pub(super) async fn store_v02_flat(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
) -> Result<Value, Failure> {
    let work_item_id = work_item_scope(payload)?;
    let session_id = required_str(payload, "session_id")?;
    let content = match payload.get("content") {
        Some(Value::String(value)) if !value.trim().is_empty() => value.clone(),
        Some(Value::String(_)) => {
            return Err(Failure::new("INVALID_CONTENT", "content must not be empty"))
        }
        None => return Err(Failure::new("INVALID_CONTENT", "content is required")),
        Some(_) => return Err(Failure::new("INVALID_CONTENT", "content must be a string")),
    };
    let provenance = provenance(payload)?;
    let mut metadata = match payload.get("metadata") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(value)) => value.clone(),
        Some(_) => {
            return Err(Failure::new(
                "INVALID_REQUEST",
                "metadata must be a JSON object",
            ))
        }
    };
    if metadata.len() > MAX_METADATA_PROPERTIES {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "metadata exceeds the protocol resource limit",
        ));
    }
    if metadata.contains_key(PROVENANCE_KEY) {
        return Err(Failure::new(
            "INVALID_PROVENANCE",
            format!("metadata key {PROVENANCE_KEY} is reserved by the contract"),
        ));
    }

    let idempotency_key = payload
        .get("idempotency_key")
        .filter(|value| !value.is_null());
    let caller_digest = payload
        .get("payload_digest")
        .filter(|value| !value.is_null());
    if idempotency_key.is_some() != caller_digest.is_some() {
        return Err(Failure::new(
            "INVALID_REQUEST",
            "idempotency_key and payload_digest must be supplied together",
        ));
    }

    let now = Utc::now();
    let entry = MemoryEntry {
        id: Uuid::new_v4(),
        session_id,
        work_item_id: Some(work_item_id.clone()),
        content: content.clone(),
        embedding: None,
        metadata: Value::Object(metadata.clone()),
        created_at: now,
        access_count: 0,
        last_accessed: now,
    };

    let storage = open_storage(db_path, slot).await?;
    let memory_id = if let (Some(key), Some(digest)) = (idempotency_key, caller_digest) {
        let key = key
            .as_str()
            .filter(|value| !value.trim().is_empty() && value.len() <= MAX_REQUEST_ID_BYTES)
            .ok_or_else(|| {
                Failure::new(
                    "INVALID_REQUEST",
                    "idempotency_key must be non-empty and at most 128 bytes",
                )
            })?;
        let digest = digest
            .as_str()
            .filter(|value| valid_payload_digest(value))
            .ok_or_else(|| {
                Failure::new(
                    "INVALID_REQUEST",
                    "payload_digest must be 64 lowercase hexadecimal characters",
                )
            })?;
        let expected = compute_flat_v02_payload_digest(
            &work_item_id,
            &entry.session_id,
            &content,
            &provenance,
            &metadata,
        )
        .map_err(storage_failure)?;
        if digest != expected {
            return Err(Failure::new(
                "INVALID_REQUEST",
                "payload_digest does not match canonical store payload",
            ));
        }
        metadata.insert(
            PROVENANCE_KEY.to_owned(),
            json!({ "provenance": provenance }),
        );
        let mut entry = entry;
        entry.metadata = Value::Object(metadata);
        storage
            .store_flat_v02_idempotent(entry, key, digest)
            .await
            .map_err(|error| {
                if matches!(&error, AdapterError::Validation(message)
                    if message == "IDEMPOTENCY_CONFLICT")
                {
                    Failure::new("IDEMPOTENCY_CONFLICT", error.to_string())
                } else {
                    storage_failure(error)
                }
            })?
    } else {
        metadata.insert(
            PROVENANCE_KEY.to_owned(),
            json!({ "provenance": provenance }),
        );
        let mut entry = entry;
        entry.metadata = Value::Object(metadata);
        let memory_id = entry.id;
        storage.store(entry).await.map_err(storage_failure)?;
        memory_id
    };

    Ok(json!({ "memory_id": memory_id.to_string() }))
}

pub(super) fn has_v2_only_fields(request: &Map<String, Value>) -> bool {
    let Some(payload) = request.get("payload").and_then(Value::as_object) else {
        return false;
    };

    payload.contains_key("memory")
        || payload
            .get("scope")
            .and_then(Value::as_object)
            .is_some_and(|scope| scope.contains_key("repository"))
}

/// Convert storage-layer typed-memory failures to the stable v0.2 wire codes.
/// The storage error's Display representation is retained as the message.
pub(super) fn typed_memory_failure(error: TypedMemoryError) -> Failure {
    let message = error.to_string();
    let code = match error {
        TypedMemoryError::InvalidTypedMemory(_) => "INVALID_TYPED_MEMORY",
        TypedMemoryError::InvalidWorkItemId(_) => "INVALID_TYPED_MEMORY",
        TypedMemoryError::UnknownMemoryKind(_) => "UNKNOWN_MEMORY_KIND",
        TypedMemoryError::IdentityConflict(_) => "IDENTITY_CONFLICT",
        TypedMemoryError::IdempotencyConflict(_) => "IDEMPOTENCY_CONFLICT",
        TypedMemoryError::NotFound(_) => "NOT_FOUND",
        TypedMemoryError::Storage(_) | TypedMemoryError::Serialization(_) => "STORAGE_ERROR",
    };
    Failure::new(code, message)
}

pub(super) fn typed_required_string<'a>(
    object: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a str, Failure> {
    object.get(field).and_then(Value::as_str).ok_or_else(|| {
        Failure::new(
            "INVALID_TYPED_MEMORY",
            format!("{field} is required and must be a string"),
        )
    })
}

pub(super) fn typed_required_u32(object: &Map<String, Value>, field: &str) -> Result<u32, Failure> {
    object
        .get(field)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| {
            Failure::new(
                "INVALID_TYPED_MEMORY",
                format!("{field} is required and must be an unsigned 32-bit integer"),
            )
        })
}

/// Parse the v0.2 scope envelope. Semantic validation of both fields belongs
/// exclusively to the typed-memory storage layer.
pub(super) fn typed_scope(payload: &Map<String, Value>) -> Result<TypedScope, Failure> {
    let Some(Value::Object(scope)) = payload.get("scope") else {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "payload.scope is required and must be a JSON object",
        ));
    };

    if scope.len() != 2 || !scope.contains_key("work_item_id") || !scope.contains_key("repository")
    {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "payload.scope must contain exactly work_item_id and repository",
        ));
    }

    Ok(TypedScope {
        work_item_id: typed_required_string(scope, "work_item_id")?.to_owned(),
        repository: typed_required_string(scope, "repository")?.to_owned(),
    })
}

/// Parse the wire memory object without duplicating storage-layer semantic
/// validation. Server-owned identity and timestamp fields are never accepted.
pub(super) fn typed_store_memory(payload: &Map<String, Value>) -> Result<StoreMemory, Failure> {
    let Some(Value::Object(memory)) = payload.get("memory") else {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "payload.memory is required and must be a JSON object",
        ));
    };

    for field in [
        "memory_id",
        "work_item_id",
        "created_at",
        "record_type",
        "record_id",
    ] {
        if memory.contains_key(field) {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                format!("memory.{field} is storage-managed and must not be supplied"),
            ));
        }
    }

    let kind = typed_required_string(memory, "kind")?.to_owned();
    let schema_version = typed_required_u32(memory, "schema_version")?;
    let content_hash = typed_required_string(memory, "content_hash")?.to_owned();

    let created_by = memory
        .get("created_by")
        .cloned()
        .ok_or_else(|| Failure::new("INVALID_TYPED_MEMORY", "memory.created_by is required"))?;
    let provenance = memory
        .get("provenance")
        .cloned()
        .ok_or_else(|| Failure::new("INVALID_TYPED_MEMORY", "memory.provenance is required"))?;
    let verification_status = typed_required_string(memory, "verification_status")?.to_owned();
    let memory_payload = memory
        .get("payload")
        .cloned()
        .ok_or_else(|| Failure::new("INVALID_TYPED_MEMORY", "memory.payload is required"))?;

    Ok(StoreMemory {
        kind,
        schema_version: schema_version.into(),
        content_hash,
        created_by,
        provenance,
        verification_status,
        payload: memory_payload,
    })
}

pub(super) async fn store_typed(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
    request_id: &str,
    capability: &VerifiedCapability,
) -> Result<Value, Failure> {
    let scope = typed_scope(payload)?;
    let memory = typed_store_memory(payload)?;

    let request = TypedStoreRequest {
        request_id: request_id.to_owned(),
        scope,
        memory,
    };

    let storage = open_storage(db_path, slot).await?;
    let stored = storage
        .store_typed_memory_authorized(request, capability)
        .await
        .map_err(typed_memory_failure)?;

    let receipt = stored.receipt.clone();

    // The receipt is authoritative for idempotent replays. The returned
    // envelope is also checked against it before constructing the wire result.
    if stored.memory.memory_id != receipt.memory_id || receipt.request_id != request_id {
        return Err(Failure::new(
            "STORAGE_ERROR",
            "typed Store receipt does not match the stored memory",
        ));
    }

    Ok(json!({
        "memory_id": receipt.memory_id,
        "request_id": receipt.request_id,
        "request_digest": receipt.request_digest,
        "scope_key": receipt.scope_key,
        "content_hash": stored.memory.content_hash,
    }))
}

pub(super) async fn retrieve_typed(
    payload: &Map<String, Value>,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
    capability: &VerifiedCapability,
) -> Result<Value, Failure> {
    let scope = typed_scope(payload)?;
    let session_id = payload
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            Failure::new(
                "CAPABILITY_SESSION_DENIED",
                "typed Retrieve requires session_id",
            )
        })?;
    if !capability.permits_work_item(&scope.work_item_id)
        || !capability.permits_session(session_id)
        || !capability.permits_operation("memory.retrieve")
    {
        return Err(Failure::new(
            "CAPABILITY_SCOPE_DENIED",
            "capability does not authorize this typed retrieval",
        ));
    }
    let storage = open_storage(db_path, slot).await?;

    if let Some(receipt_request_id) = payload.get("receipt_request_id") {
        let receipt_request_id = receipt_request_id
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Failure::new(
                    "INVALID_TYPED_MEMORY",
                    "receipt_request_id must be a non-empty string when provided",
                )
            })?;
        if payload.contains_key("memory_id") || payload.contains_key("filter") {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                "receipt_request_id cannot be combined with memory_id or filter",
            ));
        }
        let receipt = storage
            .get_store_receipt_in_scope_authorized(
                &scope.work_item_id,
                Some(&scope.repository),
                receipt_request_id,
                capability,
                session_id,
            )
            .await
            .map_err(typed_memory_failure)?;
        return Ok(json!({ "receipt": receipt }));
    }

    if let Some(memory_id) = payload.get("memory_id") {
        let memory_id = memory_id
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Failure::new(
                    "INVALID_TYPED_MEMORY",
                    "memory_id must be a non-empty string when provided",
                )
            })?;

        let memory = storage
            .get_typed_memory_in_scope_authorized(
                &scope.work_item_id,
                Some(&scope.repository),
                memory_id,
                capability,
                session_id,
            )
            .await
            .map_err(typed_memory_failure)?;

        let memories = match memory {
            Some(memory) => vec![memory],
            None => Vec::new(),
        };

        let count = memories.len();
        return Ok(json!({
            "memories": memories,
            "count": count,
        }));
    }

    let filter_object = match payload.get("filter") {
        None | Some(Value::Null) => None,
        Some(Value::Object(object)) => Some(object),
        Some(_) => {
            return Err(Failure::new(
                "INVALID_TYPED_MEMORY",
                "filter must be a JSON object when provided",
            ))
        }
    };

    let mut kind = None;
    let mut verification_status = None;
    let mut limit = 0usize;
    let mut offset = 0usize;

    if let Some(filter) = filter_object {
        for key in filter.keys() {
            if !["kind", "verification_status", "limit", "offset"].contains(&key.as_str()) {
                return Err(Failure::new(
                    "INVALID_TYPED_MEMORY",
                    format!("filter contains unsupported field: {key}"),
                ));
            }
        }

        if let Some(value) = filter.get("kind") {
            kind = Some(
                value
                    .as_str()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        Failure::new(
                            "INVALID_TYPED_MEMORY",
                            "filter.kind must be a non-empty string",
                        )
                    })?
                    .to_owned(),
            );
        }

        if let Some(value) = filter.get("verification_status") {
            verification_status = Some(
                value
                    .as_str()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        Failure::new(
                            "INVALID_TYPED_MEMORY",
                            "filter.verification_status must be a non-empty string",
                        )
                    })?
                    .to_owned(),
            );
        }

        if let Some(value) = filter.get("limit") {
            limit = value
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(|| {
                    Failure::new(
                        "INVALID_TYPED_MEMORY",
                        "filter.limit must be a non-negative integer",
                    )
                })?;
        }

        if let Some(value) = filter.get("offset") {
            offset = value
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(|| {
                    Failure::new(
                        "INVALID_TYPED_MEMORY",
                        "filter.offset must be a non-negative integer",
                    )
                })?;
        }
    }

    if limit > MAX_TYPED_RESULTS {
        return Err(Failure::new(
            "INVALID_TYPED_MEMORY",
            "filter.limit exceeds the 50-result protocol limit",
        ));
    }

    let filter = TypedMemoryFilter {
        kind,
        verification_status,
        limit,
        offset,
    };

    let memories = storage
        .list_typed_memories_in_scope_authorized(
            &scope.work_item_id,
            Some(&scope.repository),
            filter,
            capability,
            session_id,
        )
        .await
        .map_err(typed_memory_failure)?;

    let count = memories.len();
    Ok(json!({
        "memories": memories,
        "count": count,
    }))
}
