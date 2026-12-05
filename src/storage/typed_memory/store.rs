use crate::capability::VerifiedCapability;
use crate::provenance::AuthorshipEvent;
use crate::provenance::ConfidentialityLabel;
use crate::provenance::ConfidentialityLevel;
use crate::provenance::ContentDigest;
use crate::provenance::EvidenceTrustClass;
use crate::provenance::ProvenanceGraph;
use crate::provenance::ProvenanceNode;
use crate::provenance::TransformationRegistry;
use crate::storage::SqliteStorage;
use chrono::SecondsFormat;
use chrono::Utc;
use serde_json::Value;
use sqlx::Row;
use sqlx::Sqlite;
use sqlx::Transaction;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use uuid::Uuid;

use super::canonical::*;
use super::types::*;
use super::validation::*;

pub(super) fn encode(value: &Value) -> Result<String, TypedMemoryError> {
    serde_json::to_string(value).map_err(|e| TypedMemoryError::Serialization(e.to_string()))
}

fn decode_envelope(row: &sqlx::sqlite::SqliteRow) -> Result<TypedMemoryEnvelope, TypedMemoryError> {
    Ok(TypedMemoryEnvelope {
        memory_id: row.try_get("memory_id").map_err(storage)?,
        work_item_id: row.try_get("work_item_id").map_err(storage)?,
        repository: row.try_get("repository").map_err(storage)?,
        kind: row.try_get("kind").map_err(storage)?,
        schema_version: row.try_get("schema_version").map_err(storage)?,
        content_hash: row.try_get("content_hash").map_err(storage)?,
        created_at: row.try_get("created_at").map_err(storage)?,
        created_by: serde_json::from_str(
            &row.try_get::<String, _>("created_by_json")
                .map_err(storage)?,
        )
        .map_err(|e| TypedMemoryError::Serialization(e.to_string()))?,
        provenance: serde_json::from_str(
            &row.try_get::<String, _>("provenance_json")
                .map_err(storage)?,
        )
        .map_err(|e| TypedMemoryError::Serialization(e.to_string()))?,
        verification_status: row.try_get("verification_status").map_err(storage)?,
        payload: serde_json::from_str(&row.try_get::<String, _>("payload_json").map_err(storage)?)
            .map_err(|e| TypedMemoryError::Serialization(e.to_string()))?,
    })
}

fn decode_receipt(row: &sqlx::sqlite::SqliteRow) -> Result<StoreReceipt, TypedMemoryError> {
    Ok(StoreReceipt {
        request_id: row.try_get("request_id").map_err(storage)?,
        request_digest: row.try_get("request_digest").map_err(storage)?,
        scope_key: row.try_get("scope_key").map_err(storage)?,
        memory_id: row.try_get("memory_id").map_err(storage)?,
        created_at: row.try_get("created_at").map_err(storage)?,
    })
}

async fn receipt_by_request(
    connection: &mut Transaction<'_, Sqlite>,
    request_id: &str,
) -> Result<Option<StoreReceipt>, TypedMemoryError> {
    let row = sqlx::query(
        "SELECT request_id, request_digest, scope_key, memory_id, created_at
         FROM store_receipts WHERE request_id = ?",
    )
    .bind(request_id)
    .fetch_optional(&mut **connection)
    .await
    .map_err(storage)?;
    row.map(|row| decode_receipt(&row)).transpose()
}

impl SqliteStorage {
    /// Store one v0.2 request atomically with its globally unique receipt.
    async fn store_typed_memory_in_transaction(
        &self,
        request: &TypedStoreRequest,
        transaction: &mut Transaction<'_, Sqlite>,
    ) -> Result<StoredTypedMemory, TypedMemoryError> {
        let (digest, scope_hash, identity) = validate_request(request)?;
        let kind = TypedMemoryKind::parse(&request.memory.kind)?;
        let result = async {
            if let Some(existing) = receipt_by_request(transaction, &request.request_id).await? {
                if existing.request_digest != digest || existing.scope_key != scope_hash {
                    return Err(TypedMemoryError::IdempotencyConflict(
                        "request_id is already bound to a different digest or scope".into(),
                    ));
                }
                let row = sqlx::query("SELECT * FROM typed_memories WHERE memory_id = ?")
                    .bind(&existing.memory_id)
                    .fetch_one(&mut **transaction)
                    .await
                    .map_err(storage)?;
                let memory = decode_envelope(&row)?;
                return Ok(StoredTypedMemory {
                    memory,
                    receipt: existing,
                    duplicate: true,
                });
            }

            let existing = sqlx::query(
                "SELECT * FROM typed_memories
             WHERE work_item_id = ? AND repository = ? AND kind = ? AND identity_key = ?",
            )
            .bind(&request.scope.work_item_id)
            .bind(&request.scope.repository)
            .bind(kind.as_str())
            .bind(&identity)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(storage)?;

            let (memory_id, memory, duplicate) = if let Some(_row) = existing {
                return Err(TypedMemoryError::IdentityConflict(
                    "logical identity already exists for a different request_id".into(),
                ));
            } else {
                let memory_id = Uuid::new_v4().to_string();
                let created_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
                let envelope = TypedMemoryEnvelope {
                    memory_id: memory_id.clone(),
                    work_item_id: request.scope.work_item_id.clone(),
                    repository: request.scope.repository.clone(),
                    kind: request.memory.kind.clone(),
                    schema_version: request.memory.schema_version,
                    content_hash: request.memory.content_hash.clone(),
                    created_at,
                    created_by: request.memory.created_by.clone(),
                    provenance: request.memory.provenance.clone(),
                    verification_status: request.memory.verification_status.clone(),
                    payload: request.memory.payload.clone(),
                };
                sqlx::query(
                    "INSERT INTO typed_memories (
                    memory_id, work_item_id, repository, kind, identity_key,
                    schema_version, content_hash, created_at, created_by_json,
                    provenance_json, verification_status, payload_json
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&envelope.memory_id)
                .bind(&envelope.work_item_id)
                .bind(&request.scope.repository)
                .bind(&envelope.kind)
                .bind(&identity)
                .bind(envelope.schema_version)
                .bind(&envelope.content_hash)
                .bind(&envelope.created_at)
                .bind(encode(&envelope.created_by)?)
                .bind(encode(&envelope.provenance)?)
                .bind(&envelope.verification_status)
                .bind(encode(&envelope.payload)?)
                .execute(&mut **transaction)
                .await
                .map_err(storage)?;
                (memory_id, envelope, false)
            };

            let receipt = StoreReceipt {
                request_id: request.request_id.clone(),
                request_digest: digest,
                scope_key: scope_hash,
                memory_id,
                created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            };
            sqlx::query(
                "INSERT INTO store_receipts
             (request_id, request_digest, scope_key, memory_id, created_at)
             VALUES (?, ?, ?, ?, ?)",
            )
            .bind(&receipt.request_id)
            .bind(&receipt.request_digest)
            .bind(&receipt.scope_key)
            .bind(&receipt.memory_id)
            .bind(&receipt.created_at)
            .execute(&mut **transaction)
            .await
            .map_err(storage)?;

            Ok(StoredTypedMemory {
                memory,
                receipt,
                duplicate,
            })
        }
        .await;
        result
    }

    /// Store one v0.2 request atomically with its globally unique receipt.
    pub async fn store_typed_memory(
        &self,
        request: TypedStoreRequest,
    ) -> Result<StoredTypedMemory, TypedMemoryError> {
        let mut transaction = self
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(storage)?;
        match self
            .store_typed_memory_in_transaction(&request, &mut transaction)
            .await
        {
            Ok(value) => {
                transaction.commit().await.map_err(storage)?;
                Ok(value)
            }
            Err(error) => {
                transaction.rollback().await.map_err(storage)?;
                Err(error)
            }
        }
    }

    /// Unauthenticated compatibility read: public, verified, non-AttemptRecord
    /// entries with a complete persisted C/P proof only.
    pub async fn get_typed_memory(
        &self,
        work_item_id: &str,
        memory_id: &str,
    ) -> Result<Option<TypedMemoryEnvelope>, TypedMemoryError> {
        let row = sqlx::query("SELECT * FROM typed_memories WHERE work_item_id = ? AND memory_id = ? AND kind != 'attempt_record' AND verification_status = 'verified' AND provenance_node_id IS NOT NULL")
            .bind(work_item_id).bind(memory_id).fetch_optional(self.pool()).await.map_err(storage)?;
        let Some(row) = row else { return Ok(None) };
        let envelope = decode_envelope(&row)?;
        if self.verify_typed_provenance(&envelope, None).await? {
            Ok(Some(envelope))
        } else {
            Ok(None)
        }
    }

    /// Unauthenticated compatibility list: only public, verified, graph-proven records.
    pub async fn list_typed_memories(
        &self,
        work_item_id: &str,
        filter: TypedMemoryFilter,
    ) -> Result<Vec<TypedMemoryEnvelope>, TypedMemoryError> {
        if let Some(kind) = &filter.kind {
            TypedMemoryKind::parse(kind)?;
        }
        if let Some(status) = &filter.verification_status {
            if !["unverified", "verified", "rejected"].contains(&status.as_str()) {
                return Err(invalid("invalid verification_status filter"));
            }
        }
        let limit = if filter.limit == 0 { 50 } else { filter.limit };
        if limit > 100 {
            return Err(invalid("limit must not exceed 100"));
        }
        let rows = sqlx::query("SELECT * FROM typed_memories WHERE work_item_id = ? AND (? IS NULL OR kind = ?) AND (? IS NULL OR verification_status = ?) AND kind != 'attempt_record' AND verification_status = 'verified' AND provenance_node_id IS NOT NULL ORDER BY created_at DESC, memory_id ASC LIMIT ? OFFSET ?")
            .bind(work_item_id).bind(filter.kind.as_deref()).bind(filter.kind.as_deref()).bind(filter.verification_status.as_deref()).bind(filter.verification_status.as_deref()).bind(limit as i64).bind(filter.offset as i64).fetch_all(self.pool()).await.map_err(storage)?;
        let mut exposed = Vec::new();
        for row in rows {
            let envelope = decode_envelope(&row)?;
            if self.verify_typed_provenance(&envelope, None).await? {
                exposed.push(envelope);
            }
        }
        Ok(exposed)
    }

    /// Atomically store the v0.2 record, receipt, and authenticated C/P graph.
    /// No typed-memory row becomes visible before the complete graph verifies.
    pub async fn store_typed_memory_authorized(
        &self,
        request: TypedStoreRequest,
        principal: &VerifiedCapability,
    ) -> Result<StoredTypedMemory, TypedMemoryError> {
        if !principal.permits_work_item(&request.scope.work_item_id)
            || !principal.permits_operation("memory.store")
        {
            return Err(invalid("CAPABILITY_SCOPE_DENIED"));
        }
        let session_id = request
            .memory
            .created_by
            .get("session_id")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("CAPABILITY_SESSION_DENIED"))?;
        if !principal.permits_session(session_id) {
            return Err(invalid("CAPABILITY_SESSION_DENIED"));
        }
        let capability_role = match principal.role() {
            "Worker" => "implementer",
            "Reviewer" => "reviewer",
            "System" => "system",
            _ => return Err(invalid("CAPABILITY_ROLE_DENIED")),
        };
        let supplied_node = request.memory.provenance.get("provenance_node").cloned();
        let supplied_nodes = request.memory.provenance.get("provenance_nodes").cloned();
        let supplied_digest = request
            .memory
            .provenance
            .get("provenance_node_digest")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut tx = self
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(storage)?;
        let stored = self
            .store_typed_memory_in_transaction(&request, &mut tx)
            .await?;
        if request
            .memory
            .created_by
            .get("actor_id")
            .and_then(Value::as_str)
            != Some(principal.subject())
            || request
                .memory
                .created_by
                .get("role")
                .and_then(Value::as_str)
                != Some(capability_role)
        {
            return Err(invalid("CAPABILITY_ACTOR_BINDING_MISMATCH"));
        }
        let existing_root: Option<String> =
            sqlx::query_scalar("SELECT provenance_node_id FROM typed_memories WHERE memory_id = ?")
                .bind(&stored.memory.memory_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(storage)?;
        if existing_root.is_some() {
            if self
                .verify_typed_provenance_in_transaction(&stored.memory, Some(principal), &mut tx)
                .await?
            {
                tx.commit().await.map_err(storage)?;
                return Ok(stored);
            }
            return Err(invalid("PROVENANCE_EXISTING_BINDING_INVALID"));
        }
        let content = encode(&stored.memory.payload)?.into_bytes();
        let role = capability_role;
        let node = if let Some(value) = supplied_node {
            let node: ProvenanceNode = serde_json::from_value(value)
                .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?;
            if node.producer_identity != principal.subject()
                || node.producer_role != role
                || matches!(
                    node.evidence_trust_class,
                    EvidenceTrustClass::IndependentlyVerified | EvidenceTrustClass::Frozen
                )
                || !node
                    .signature_or_attestation_refs
                    .iter()
                    .any(|reference| reference == principal.capability_id())
                || node.object_id != sha256(&content)
                || supplied_digest.as_deref()
                    != Some(
                        node.canonical_digest()
                            .map_err(|e| invalid(e.to_string()))?
                            .as_str(),
                    )
            {
                return Err(invalid("PROVENANCE_CAPABILITY_BINDING_MISMATCH"));
            }
            node.verify_content(&content)
                .map_err(|error| invalid(format!("PROVENANCE_CONTENT_MISMATCH: {error}")))?;
            node
        } else {
            ProvenanceNode {
                provenance_node_id: Uuid::new_v4().to_string(),
                object_id: sha256(&content),
                content_digest: ContentDigest {
                    algorithm: "SHA-256".into(),
                    value: sha256(&content),
                },
                producer_identity: principal.subject().to_owned(),
                producer_role: role.into(),
                created_at: Utc::now().to_rfc3339(),
                transformation_id: "source".into(),
                transformation_version: "1".into(),
                source_node_ids: Vec::new(),
                source_node_digests: BTreeMap::new(),
                authorship_events: vec![AuthorshipEvent {
                    event_id: Uuid::new_v4().to_string(),
                    principal: principal.subject().to_owned(),
                    role: role.into(),
                    occurred_at: Utc::now().to_rfc3339(),
                }],
                signature_or_attestation_refs: vec![principal.capability_id().to_owned()],
                confidentiality_labels: vec![ConfidentialityLabel {
                    level: ConfidentialityLevel::Restricted,
                    permitted_principals: BTreeSet::from([principal.subject().to_owned()]),
                    permitted_purposes: BTreeSet::from(["memory.context.retrieve".into()]),
                    permitted_audiences: BTreeSet::from([role.into(), "reviewer".into()]),
                }],
                evidence_trust_class: EvidenceTrustClass::Authenticated,
            }
        };
        let digest = node
            .canonical_digest()
            .map_err(|e| TypedMemoryError::Serialization(e.to_string()))?;
        if let Some(nodes) = supplied_nodes.and_then(|value| value.as_array().cloned()) {
            for entry in nodes {
                let ancestor: ProvenanceNode =
                    serde_json::from_value(entry["provenance_node"].clone())
                        .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?;
                let ancestor_content = encode(&entry["content"])?.into_bytes();
                ancestor
                    .verify_content(&ancestor_content)
                    .map_err(|error| {
                        invalid(format!("PROVENANCE_ANCESTOR_CONTENT_MISMATCH: {error}"))
                    })?;
                if matches!(
                    ancestor.evidence_trust_class,
                    EvidenceTrustClass::IndependentlyVerified | EvidenceTrustClass::Frozen
                ) || (ancestor.evidence_trust_class == EvidenceTrustClass::Authenticated
                    && (ancestor.producer_identity != principal.subject()
                        || !ancestor
                            .signature_or_attestation_refs
                            .iter()
                            .any(|reference| reference == principal.capability_id())))
                {
                    return Err(invalid("PROVENANCE_ANCESTOR_TRUST_NOT_AUTHENTICATED"));
                }
                let ancestor_digest = ancestor
                    .canonical_digest()
                    .map_err(|error| invalid(error.to_string()))?;
                let ancestor_json = encode(
                    &serde_json::to_value(&ancestor)
                        .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?,
                )?;
                sqlx::query("INSERT INTO typed_provenance_nodes (provenance_node_id, canonical_digest, node_json, content) VALUES (?, ?, ?, ?) ON CONFLICT(provenance_node_id) DO NOTHING")
                    .bind(&ancestor.provenance_node_id).bind(&ancestor_digest).bind(&ancestor_json).bind(&ancestor_content)
                    .execute(&mut *tx).await.map_err(storage)?;
                let persisted: (String, String, Vec<u8>) = sqlx::query_as("SELECT canonical_digest, node_json, content FROM typed_provenance_nodes WHERE provenance_node_id = ?")
                    .bind(&ancestor.provenance_node_id).fetch_one(&mut *tx).await.map_err(storage)?;
                if persisted.0 != ancestor_digest
                    || persisted.1 != ancestor_json
                    || persisted.2 != ancestor_content
                {
                    return Err(invalid("PROVENANCE_NODE_ID_REBINDING"));
                }
            }
        }

        sqlx::query("INSERT INTO typed_provenance_nodes (provenance_node_id, canonical_digest, node_json, content) VALUES (?, ?, ?, ?) ON CONFLICT(provenance_node_id) DO NOTHING")
            .bind(&node.provenance_node_id).bind(&digest).bind(encode(&serde_json::to_value(&node).map_err(|e| TypedMemoryError::Serialization(e.to_string()))?)?).bind(&content).execute(&mut *tx).await.map_err(storage)?;
        let persisted: (String, String) = sqlx::query_as("SELECT canonical_digest, node_json FROM typed_provenance_nodes WHERE provenance_node_id = ?")
            .bind(&node.provenance_node_id).fetch_one(&mut *tx).await.map_err(storage)?;
        if persisted.0 != digest
            || persisted.1
                != encode(
                    &serde_json::to_value(&node)
                        .map_err(|e| TypedMemoryError::Serialization(e.to_string()))?,
                )?
        {
            return Err(invalid("PROVENANCE_NODE_ID_REBINDING"));
        }
        let updated = sqlx::query("UPDATE typed_memories SET provenance_node_id = ?, provenance_node_digest = ? WHERE memory_id = ? AND provenance_node_id IS NULL")
            .bind(&node.provenance_node_id).bind(&digest).bind(&stored.memory.memory_id).execute(&mut *tx).await.map_err(storage)?;
        if updated.rows_affected() != 1 {
            return Err(invalid("PROVENANCE_LEAF_BINDING_CONFLICT"));
        }
        if !self
            .verify_typed_provenance_in_transaction(&stored.memory, Some(principal), &mut tx)
            .await?
        {
            return Err(invalid("PROVENANCE_GRAPH_VERIFICATION_FAILED"));
        }
        tx.commit().await.map_err(storage)?;
        Ok(stored)
    }

    fn authorize_typed_read(
        capability: &VerifiedCapability,
        work_item_id: &str,
        session_id: &str,
    ) -> Result<(), TypedMemoryError> {
        if !capability.permits_work_item(work_item_id)
            || !capability.permits_session(session_id)
            || !capability.permits_operation("memory.retrieve")
        {
            return Err(TypedMemoryError::InvalidTypedMemory(
                "CAPABILITY_SCOPE_DENIED".into(),
            ));
        }
        Ok(())
    }

    async fn verify_typed_provenance(
        &self,
        envelope: &TypedMemoryEnvelope,
        principal: Option<&VerifiedCapability>,
    ) -> Result<bool, TypedMemoryError> {
        let leaf_row = sqlx::query("SELECT provenance_node_id, provenance_node_digest FROM typed_memories WHERE memory_id = ?")
            .bind(&envelope.memory_id).fetch_one(self.pool()).await.map_err(storage)?;
        let leaf_id: Option<String> = leaf_row.try_get("provenance_node_id").map_err(storage)?;
        let leaf_digest: Option<String> = leaf_row
            .try_get("provenance_node_digest")
            .map_err(storage)?;
        let (Some(leaf_id), Some(leaf_digest)) = (leaf_id, leaf_digest) else {
            return Ok(false);
        };
        let mut pending = vec![leaf_id.clone()];
        let mut visited = BTreeSet::new();
        let mut graph = ProvenanceGraph::default();
        let mut contents = BTreeMap::new();
        let mut found_leaf = false;
        while let Some(id) = pending.pop() {
            if !visited.insert(id.clone()) {
                continue;
            }
            let row = sqlx::query("SELECT provenance_node_id, canonical_digest, node_json, content FROM typed_provenance_nodes WHERE provenance_node_id = ?")
                .bind(&id).fetch_optional(self.pool()).await.map_err(storage)?;
            let Some(row) = row else {
                return Err(invalid("PROVENANCE_SOURCE_NODE_MISSING"));
            };
            let persisted_id: String = row.try_get("provenance_node_id").map_err(storage)?;
            let digest: String = row.try_get("canonical_digest").map_err(storage)?;
            let json: String = row.try_get("node_json").map_err(storage)?;
            let content: Vec<u8> = row.try_get("content").map_err(storage)?;
            let node: ProvenanceNode = serde_json::from_str(&json)
                .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?;
            if node.provenance_node_id != persisted_id
                || node.provenance_node_id != id
                || node
                    .canonical_digest()
                    .map_err(|error| invalid(error.to_string()))?
                    != digest
            {
                return Err(invalid("PROVENANCE_PERSISTED_BINDING_MISMATCH"));
            }
            node.verify_content(&content)
                .map_err(|error| invalid(format!("PROVENANCE_CONTENT_MISMATCH: {error}")))?;
            if id == leaf_id {
                if digest != leaf_digest
                    || node.object_id != sha256(&encode(&envelope.payload)?.into_bytes())
                    || content != encode(&envelope.payload)?.into_bytes()
                {
                    return Err(invalid("PROVENANCE_PERSISTED_LEAF_MISMATCH"));
                }
                found_leaf = true;
            }
            pending.extend(node.source_node_ids.iter().cloned());
            contents.insert(id, content);
            graph
                .insert(node)
                .map_err(|error| invalid(format!("PROVENANCE_GRAPH_INVALID: {error}")))?;
        }
        if !found_leaf {
            return Ok(false);
        }
        let registry =
            TransformationRegistry::standard().map_err(|error| invalid(error.to_string()))?;
        let (confidentiality, provenance) = graph
            .verify_object_with_contents(&leaf_id, &contents, &registry)
            .map_err(|error| invalid(format!("PROVENANCE_RELOAD_VERIFICATION_FAILED: {error}")))?;
        if provenance.evidence_trust_class == EvidenceTrustClass::Untrusted {
            return Ok(false);
        }
        if let Some(cap) = principal {
            let audience = match cap.role() {
                "Worker" => "implementer",
                "Reviewer" => "reviewer",
                "System" => "system",
                _ => return Ok(false),
            };
            if !confidentiality.permits(cap.subject(), "memory.context.retrieve", audience) {
                return Ok(false);
            }
            if audience == "reviewer"
                && !provenance.evidence_trust_class.permits_reviewer_evidence()
            {
                return Ok(false);
            }
        } else if confidentiality.level != ConfidentialityLevel::Public {
            return Ok(false);
        }
        Ok(true)
    }

    async fn verify_typed_provenance_in_transaction(
        &self,
        envelope: &TypedMemoryEnvelope,
        principal: Option<&VerifiedCapability>,
        transaction: &mut Transaction<'_, Sqlite>,
    ) -> Result<bool, TypedMemoryError> {
        let leaf_row = sqlx::query("SELECT provenance_node_id, provenance_node_digest FROM typed_memories WHERE memory_id = ?")
            .bind(&envelope.memory_id).fetch_one(&mut **transaction).await.map_err(storage)?;
        let leaf_id: Option<String> = leaf_row.try_get("provenance_node_id").map_err(storage)?;
        let leaf_digest: Option<String> = leaf_row
            .try_get("provenance_node_digest")
            .map_err(storage)?;
        let (Some(leaf_id), Some(leaf_digest)) = (leaf_id, leaf_digest) else {
            return Ok(false);
        };
        let mut pending = vec![leaf_id.clone()];
        let mut visited = BTreeSet::new();
        let mut graph = ProvenanceGraph::default();
        let mut contents = BTreeMap::new();
        let mut found_leaf = false;
        while let Some(id) = pending.pop() {
            if !visited.insert(id.clone()) {
                continue;
            }
            let row = sqlx::query("SELECT provenance_node_id, canonical_digest, node_json, content FROM typed_provenance_nodes WHERE provenance_node_id = ?")
                .bind(&id).fetch_optional(&mut **transaction).await.map_err(storage)?;
            let Some(row) = row else {
                return Err(invalid("PROVENANCE_SOURCE_NODE_MISSING"));
            };
            let persisted_id: String = row.try_get("provenance_node_id").map_err(storage)?;
            let digest: String = row.try_get("canonical_digest").map_err(storage)?;
            let json: String = row.try_get("node_json").map_err(storage)?;
            let content: Vec<u8> = row.try_get("content").map_err(storage)?;
            let node: ProvenanceNode = serde_json::from_str(&json)
                .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?;
            if node.provenance_node_id != persisted_id
                || node.provenance_node_id != id
                || node
                    .canonical_digest()
                    .map_err(|error| invalid(error.to_string()))?
                    != digest
            {
                return Err(invalid("PROVENANCE_PERSISTED_BINDING_MISMATCH"));
            }
            node.verify_content(&content)
                .map_err(|error| invalid(format!("PROVENANCE_CONTENT_MISMATCH: {error}")))?;
            if id == leaf_id {
                if digest != leaf_digest
                    || node.object_id != sha256(&encode(&envelope.payload)?.into_bytes())
                    || content != encode(&envelope.payload)?.into_bytes()
                {
                    return Err(invalid("PROVENANCE_PERSISTED_LEAF_MISMATCH"));
                }
                found_leaf = true;
            }
            pending.extend(node.source_node_ids.iter().cloned());
            contents.insert(id, content);
            graph
                .insert(node)
                .map_err(|error| invalid(format!("PROVENANCE_GRAPH_INVALID: {error}")))?;
        }
        if !found_leaf {
            return Ok(false);
        }
        let registry =
            TransformationRegistry::standard().map_err(|error| invalid(error.to_string()))?;
        let (confidentiality, provenance) = graph
            .verify_object_with_contents(&leaf_id, &contents, &registry)
            .map_err(|error| invalid(format!("PROVENANCE_RELOAD_VERIFICATION_FAILED: {error}")))?;
        if provenance.evidence_trust_class == EvidenceTrustClass::Untrusted {
            return Ok(false);
        }
        if let Some(cap) = principal {
            let audience = match cap.role() {
                "Worker" => "implementer",
                "Reviewer" => "reviewer",
                "System" => "system",
                _ => return Ok(false),
            };
            if !confidentiality.permits(cap.subject(), "memory.context.retrieve", audience) {
                return Ok(false);
            }
            if audience == "reviewer"
                && !provenance.evidence_trust_class.permits_reviewer_evidence()
            {
                return Ok(false);
            }
        } else if confidentiality.level != ConfidentialityLevel::Public {
            return Ok(false);
        }
        Ok(true)
    }

    pub async fn get_typed_memory_in_scope_authorized(
        &self,
        work_item_id: &str,
        repository: Option<&str>,
        memory_id: &str,
        capability: &VerifiedCapability,
        session_id: &str,
    ) -> Result<Option<TypedMemoryEnvelope>, TypedMemoryError> {
        Self::authorize_typed_read(capability, work_item_id, session_id)?;
        let row = sqlx::query("SELECT * FROM typed_memories WHERE work_item_id = ? AND (? IS NULL OR repository = ?) AND memory_id = ? AND json_extract(created_by_json, '$.session_id') = ? AND kind != 'attempt_record' AND verification_status = 'verified' AND provenance_node_id IS NOT NULL")
            .bind(work_item_id).bind(repository).bind(repository).bind(memory_id).bind(session_id).fetch_optional(self.pool()).await.map_err(storage)?;
        let memory = row.map(|row| decode_envelope(&row)).transpose()?;
        if let Some(envelope) = memory {
            if envelope
                .created_by
                .get("session_id")
                .and_then(Value::as_str)
                != Some(session_id)
            {
                return Ok(None);
            }
            if self
                .verify_typed_provenance(&envelope, Some(capability))
                .await?
            {
                Ok(Some(envelope))
            } else {
                Ok(None)
            }
        } else {
            Ok(None)
        }
    }

    pub async fn list_typed_memories_in_scope_authorized(
        &self,
        work_item_id: &str,
        repository: Option<&str>,
        filter: TypedMemoryFilter,
        capability: &VerifiedCapability,
        session_id: &str,
    ) -> Result<Vec<TypedMemoryEnvelope>, TypedMemoryError> {
        Self::authorize_typed_read(capability, work_item_id, session_id)?;
        let limit = if filter.limit == 0 { 50 } else { filter.limit };
        if limit > 100 {
            return Err(invalid("limit must not exceed 100"));
        }
        let rows = sqlx::query("SELECT * FROM typed_memories WHERE work_item_id = ? AND (? IS NULL OR repository = ?) AND (? IS NULL OR kind = ?) AND json_extract(created_by_json, '$.session_id') = ? AND (? IS NULL OR verification_status = ?) AND kind != 'attempt_record' AND verification_status = 'verified' AND provenance_node_id IS NOT NULL ORDER BY created_at DESC, memory_id ASC LIMIT ? OFFSET ?")
            .bind(work_item_id).bind(repository).bind(repository).bind(filter.kind.as_deref()).bind(filter.kind.as_deref()).bind(session_id).bind(filter.verification_status.as_deref()).bind(filter.verification_status.as_deref()).bind(limit as i64).bind(filter.offset as i64).fetch_all(self.pool()).await.map_err(storage)?;
        let candidates = rows
            .iter()
            .map(decode_envelope)
            .collect::<Result<Vec<_>, _>>()?;
        let mut exposed = Vec::with_capacity(candidates.len());
        for envelope in candidates {
            if envelope
                .created_by
                .get("session_id")
                .and_then(Value::as_str)
                != Some(session_id)
            {
                continue;
            }
            if self
                .verify_typed_provenance(&envelope, Some(capability))
                .await?
            {
                exposed.push(envelope);
            }
        }
        Ok(exposed)
    }

    /// Read-only idempotency receipt lookup; does not expose memory content.
    pub async fn get_store_receipt(
        &self,
        request_id: &str,
    ) -> Result<Option<StoreReceipt>, TypedMemoryError> {
        let row = sqlx::query("SELECT request_id, request_digest, scope_key, memory_id, created_at FROM store_receipts WHERE request_id = ?")
            .bind(request_id).fetch_optional(self.pool()).await.map_err(storage)?;
        row.map(|row| decode_receipt(&row)).transpose()
    }

    pub async fn get_store_receipt_in_scope_authorized(
        &self,
        work_item_id: &str,
        repository: Option<&str>,
        request_id: &str,
        capability: &VerifiedCapability,
        session_id: &str,
    ) -> Result<Option<StoreReceipt>, TypedMemoryError> {
        Self::authorize_typed_read(capability, work_item_id, session_id)?;
        self.get_store_receipt_in_scope(work_item_id, repository, request_id, session_id)
            .await
    }

    async fn get_store_receipt_in_scope(
        &self,
        work_item_id: &str,
        repository: Option<&str>,
        request_id: &str,
        session_id: &str,
    ) -> Result<Option<StoreReceipt>, TypedMemoryError> {
        let row = sqlx::query(
            "SELECT sr.request_id, sr.request_digest, sr.scope_key,
                    sr.memory_id, sr.created_at, tm.created_by_json
             FROM store_receipts AS sr
             INNER JOIN typed_memories AS tm ON tm.memory_id = sr.memory_id
             WHERE tm.work_item_id = ?
               AND (? IS NULL OR tm.repository = ?)
               AND json_extract(tm.created_by_json, '$.session_id') = ?
               AND sr.request_id = ?",
        )
        .bind(work_item_id)
        .bind(repository)
        .bind(repository)
        .bind(session_id)
        .bind(request_id)
        .fetch_optional(self.pool())
        .await
        .map_err(storage)?;
        if let Some(row) = row {
            let created_by_json: String = row.try_get("created_by_json").map_err(storage)?;
            let created_by: Value = serde_json::from_str(&created_by_json)
                .map_err(|error| TypedMemoryError::Serialization(error.to_string()))?;
            if created_by.get("session_id").and_then(Value::as_str) != Some(session_id) {
                return Ok(None);
            }
            Ok(Some(decode_receipt(&row)?))
        } else {
            Ok(None)
        }
    }
}
