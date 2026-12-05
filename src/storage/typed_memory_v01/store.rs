use crate::provenance::ProvenanceGraph;
use crate::provenance::ProvenanceNode;
use crate::provenance::TransformationRegistry;
use crate::storage::SqliteStorage;
use chrono::Utc;
use serde_json::Value;
use sqlx::Row;
use sqlx::SqlitePool;
use std::collections::BTreeMap;
use std::collections::HashSet;
use uuid::Uuid;

use super::types_validation::*;

fn decode_memory(
    row: &sqlx::sqlite::SqliteRow,
) -> Result<EngineeringMemory, EngineeringMemoryError> {
    let memory_type: String = row.try_get("memory_type").map_err(storage_error)?;
    let type_data_json: String = row.try_get("type_data_json").map_err(storage_error)?;
    let persisted: PersistedTypeData = serde_json::from_str(&type_data_json)
        .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?;
    let data = persisted.data;

    let expected = match memory_type.as_str() {
        "blocker" => MemoryType::Blocker,
        "finding" => MemoryType::Finding,
        "invariant" => MemoryType::Invariant,
        "ruling" => MemoryType::Ruling,
        "attempt" => MemoryType::Attempt,
        "anti_pattern" => MemoryType::AntiPattern,
        "anchor" => MemoryType::Anchor,
        other => return Err(EngineeringMemoryError::InvalidMemoryType(other.into())),
    };

    if data.memory_type() != expected {
        return Err(EngineeringMemoryError::InvalidMemory(
            "memory_type does not match type_data_json".into(),
        ));
    }

    let metadata_json: String = row.try_get("metadata_json").map_err(storage_error)?;
    let metadata: Value = serde_json::from_str(&metadata_json)
        .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?;

    let memory = EngineeringMemory {
        memory_id: row.try_get("memory_id").map_err(storage_error)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        schema_version: row
            .try_get::<i64, _>("schema_version")
            .map_err(storage_error)? as u32,
        content: row.try_get("content").map_err(storage_error)?,
        status: row.try_get("status").map_err(storage_error)?,
        severity: persisted.severity,
        source_type: serde_json::from_str(&format!(
            "\"{}\"",
            row.try_get::<String, _>("source_type")
                .map_err(storage_error)?
        ))
        .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?,
        source_id: row.try_get("source_id").map_err(storage_error)?,
        author_role: serde_json::from_str(&format!(
            "\"{}\"",
            row.try_get::<String, _>("author_role")
                .map_err(storage_error)?
        ))
        .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?,
        captured_at: row.try_get("captured_at").map_err(storage_error)?,
        supersedes: row.try_get("supersedes").map_err(storage_error)?,
        metadata,
        data,
    };

    Ok(memory)
}

impl SqliteStorage {
    /// Reload and cryptographically re-verify the persisted provenance graph for
    /// a v0.1 engineering memory. Every ancestor's canonical metadata digest and
    /// content bytes are checked; missing/tampered rows fail closed.
    pub(crate) async fn verify_engineering_memory_provenance(
        &self,
        memory: &EngineeringMemory,
    ) -> Result<
        (
            crate::provenance::EffectiveConfidentiality,
            crate::provenance::EffectiveProvenance,
        ),
        EngineeringMemoryError,
    > {
        let leaf_value = memory
            .metadata
            .get("provenance_node")
            .ok_or_else(|| EngineeringMemoryError::InvalidMemory("PROVENANCE_MISSING".into()))?;
        let leaf: ProvenanceNode = serde_json::from_value(leaf_value.clone())
            .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
        if leaf.object_id != memory.memory_id {
            return Err(EngineeringMemoryError::InvalidMemory(
                "PROVENANCE_OBJECT_BINDING_MISMATCH".into(),
            ));
        }
        let leaf_digest = leaf
            .canonical_digest()
            .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
        if memory
            .metadata
            .get("provenance_node_digest")
            .and_then(Value::as_str)
            != Some(leaf_digest.as_str())
        {
            return Err(EngineeringMemoryError::InvalidMemory(
                "PROVENANCE_CANONICAL_DIGEST_MISMATCH".into(),
            ));
        }

        let rows = sqlx::query(
            "SELECT provenance_node_id, object_id, content_digest,
                    canonical_digest, node_json, content
             FROM engineering_provenance_nodes",
        )
        .fetch_all(self.pool())
        .await
        .map_err(storage_error)?;
        let mut graph = ProvenanceGraph::default();
        let mut contents = BTreeMap::new();
        let mut leaf_found = false;
        for row in rows {
            let node_id: String = row.try_get("provenance_node_id").map_err(storage_error)?;
            let object_id: String = row.try_get("object_id").map_err(storage_error)?;
            let content_digest: String = row.try_get("content_digest").map_err(storage_error)?;
            let stored_canonical_digest: String =
                row.try_get("canonical_digest").map_err(storage_error)?;
            let node_json: String = row.try_get("node_json").map_err(storage_error)?;
            let content: Vec<u8> = row.try_get("content").map_err(storage_error)?;
            let node: ProvenanceNode = serde_json::from_str(&node_json)
                .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
            let computed_canonical_digest = node
                .canonical_digest()
                .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
            if node.provenance_node_id != node_id
                || node.object_id != object_id
                || node.content_digest.value != content_digest
                || computed_canonical_digest != stored_canonical_digest
            {
                return Err(EngineeringMemoryError::InvalidMemory(
                    "PROVENANCE_PERSISTED_BINDING_MISMATCH".into(),
                ));
            }
            node.verify_content(&content).map_err(|_| {
                EngineeringMemoryError::InvalidMemory("PROVENANCE_DIGEST_MISMATCH".into())
            })?;
            if node_id == leaf.provenance_node_id {
                leaf_found = node == leaf && content == memory.content.as_bytes();
                if !leaf_found {
                    return Err(EngineeringMemoryError::InvalidMemory(
                        "PROVENANCE_PERSISTED_LEAF_MISMATCH".into(),
                    ));
                }
            }
            contents.insert(node_id, content);
            graph.insert(node).map_err(|error| {
                EngineeringMemoryError::InvalidMemory(format!("PROVENANCE_GRAPH_INVALID: {error}"))
            })?;
        }
        if !leaf_found {
            return Err(EngineeringMemoryError::InvalidMemory(
                "PROVENANCE_PERSISTED_LEAF_MISSING".into(),
            ));
        }
        let registry = TransformationRegistry::standard().map_err(|error| {
            EngineeringMemoryError::InvalidMemory(format!("PROVENANCE_REGISTRY_INVALID: {error}"))
        })?;
        graph
            .verify_object_with_contents(&leaf.provenance_node_id, &contents, &registry)
            .map_err(|error| {
                EngineeringMemoryError::InvalidMemory(format!(
                    "PROVENANCE_RELOAD_VERIFICATION_FAILED: {error}"
                ))
            })
    }

    /// Store a typed record and its durable receipt in one SQLite transaction.
    pub async fn store_engineering_memory(
        &self,
        memory: EngineeringMemory,
    ) -> Result<StoredEngineeringMemory, EngineeringMemoryError> {
        memory.validate_for_create()?;
        let hash = memory.content_hash()?;
        let pool: &SqlitePool = self.pool();

        let mut tx = pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(storage_error)?;

        if let Some(row) = sqlx::query("SELECT * FROM engineering_memories WHERE memory_id = ?")
            .bind(&memory.memory_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?
        {
            let existing_hash: String = row.try_get("content_hash").map_err(storage_error)?;
            if existing_hash != hash {
                return Err(EngineeringMemoryError::IdempotencyConflict(
                    "memory_id already exists with a different content hash".into(),
                ));
            }

            let existing = decode_memory(&row)?;
            let receipt = get_receipt_by_memory_id_in_tx(&mut tx, &existing.memory_id).await?;
            tx.commit().await.map_err(storage_error)?;

            return Ok(StoredEngineeringMemory {
                memory: existing,
                content_hash: existing_hash,
                superseded_by: None,
                receipt,
                duplicate: true,
            });
        }

        // B07 is independent of request receipts and content-hash identity.
        // Legacy direct v0.1 writes without a provenance node remain readable;
        // authenticated StructuredMemoryStore writes always provide one.
        let provenance_node = if let Some(provenance) = memory.metadata.get("provenance_node") {
            let provenance_node: crate::provenance::ProvenanceNode =
                serde_json::from_value(provenance.clone())
                    .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
            provenance_node
                .verify_content(memory.content.as_bytes())
                .map_err(|_| {
                    EngineeringMemoryError::InvalidMemory("PROVENANCE_DIGEST_MISMATCH".into())
                })?;
            let canonical_provenance_digest = provenance_node
                .canonical_digest()
                .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?;
            if memory
                .metadata
                .get("provenance_node_digest")
                .and_then(Value::as_str)
                != Some(canonical_provenance_digest.as_str())
            {
                return Err(EngineeringMemoryError::InvalidMemory(
                    "PROVENANCE_CANONICAL_DIGEST_MISMATCH".into(),
                ));
            }
            Some((provenance_node, canonical_provenance_digest))
        } else {
            None
        };

        if let Some((provenance_node, canonical_provenance_digest)) = &provenance_node {
            if let Some(existing) = sqlx::query(
                "SELECT pn.object_id, pn.canonical_digest, em.*
             FROM engineering_provenance_nodes pn
             JOIN engineering_memories em ON em.memory_id = pn.object_id
             WHERE pn.provenance_node_id = ? AND pn.content_digest = ?",
            )
            .bind(&provenance_node.provenance_node_id)
            .bind(&provenance_node.content_digest.value)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?
            {
                let existing_object_id: String =
                    existing.try_get("object_id").map_err(storage_error)?;
                let existing_node_digest: String = existing
                    .try_get("canonical_digest")
                    .map_err(storage_error)?;
                if existing_object_id != provenance_node.object_id
                    || existing_node_digest != *canonical_provenance_digest
                {
                    return Err(EngineeringMemoryError::MemoryConflict(
                        "provenance node identity is already bound to different canonical content"
                            .into(),
                    ));
                }
                let existing_memory = decode_memory(&existing)?;
                let existing_hash: String =
                    existing.try_get("content_hash").map_err(storage_error)?;
                let receipt =
                    get_receipt_by_memory_id_in_tx(&mut tx, &existing_memory.memory_id).await?;
                tx.commit().await.map_err(storage_error)?;
                return Ok(StoredEngineeringMemory {
                    memory: existing_memory,
                    content_hash: existing_hash,
                    superseded_by: None,
                    receipt,
                    duplicate: true,
                });
            }

            // Every ancestor must already be durable and match its pinned canonical
            // digest. This prevents a leaf from persisting with dangling/tampered ancestry.
            for parent_id in &provenance_node.source_node_ids {
                let parent = sqlx::query(
                    "SELECT canonical_digest FROM engineering_provenance_nodes
                 WHERE provenance_node_id = ?",
                )
                .bind(parent_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage_error)?
                .ok_or_else(|| {
                    EngineeringMemoryError::InvalidMemory("PROVENANCE_ANCESTRY_MISSING".into())
                })?;
                let parent_digest: String =
                    parent.try_get("canonical_digest").map_err(storage_error)?;
                if provenance_node.source_node_digests.get(parent_id) != Some(&parent_digest) {
                    return Err(EngineeringMemoryError::InvalidMemory(
                        "PROVENANCE_ANCESTRY_DIGEST_MISMATCH".into(),
                    ));
                }
            }
        }

        if let Some(previous_id) = &memory.supersedes {
            let previous = sqlx::query(
                "SELECT work_item_id, memory_type, status FROM engineering_memories WHERE memory_id = ?",
            )
            .bind(previous_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?
            .ok_or_else(|| {
                EngineeringMemoryError::MemoryConflict(
                    "supersedes target does not exist".into(),
                )
            })?;

            let previous_work_item: String =
                previous.try_get("work_item_id").map_err(storage_error)?;
            if previous_work_item != memory.work_item_id {
                return Err(EngineeringMemoryError::InvalidScope(
                    "supersedes target belongs to another WorkItem".into(),
                ));
            }

            let previous_type: String = previous.try_get("memory_type").map_err(storage_error)?;
            if previous_type != memory.memory_type().as_str() {
                return Err(EngineeringMemoryError::MemoryConflict(
                    "supersedes target must have the same memory_type".into(),
                ));
            }

            let existing_successor = sqlx::query(
                "SELECT memory_id FROM engineering_memories WHERE work_item_id = ? AND supersedes = ?",
            )
            .bind(&memory.work_item_id)
            .bind(previous_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?;

            if existing_successor.is_some() {
                return Err(EngineeringMemoryError::MemoryConflict(
                    "supersedes target already has a successor".into(),
                ));
            }

            let mut cursor = Some(previous_id.clone());
            let mut visited = HashSet::new();

            while let Some(id) = cursor {
                if !visited.insert(id.clone()) || id == memory.memory_id {
                    return Err(EngineeringMemoryError::MemoryConflict(
                        "supersedes chain contains a cycle".into(),
                    ));
                }

                cursor = sqlx::query_scalar::<_, Option<String>>(
                    "SELECT supersedes FROM engineering_memories WHERE memory_id = ?",
                )
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage_error)?
                .flatten();
            }
        }

        let type_data_json = serde_json::to_string(&PersistedTypeData {
            severity: memory.severity.clone(),
            data: memory.data.clone(),
        })
        .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?;

        let metadata_json = serde_json::to_string(&memory.metadata)
            .map_err(|e| EngineeringMemoryError::Serialization(e.to_string()))?;

        let created_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let receipt = EngineeringMemoryReceipt {
            receipt_id: Uuid::new_v4().to_string(),
            work_item_id: memory.work_item_id.clone(),
            memory_id: memory.memory_id.clone(),
            content_hash: hash.clone(),
            write_status: "created".into(),
            created_at,
        };

        sqlx::query(
            "INSERT INTO engineering_memories (
                memory_id, work_item_id, memory_type, schema_version, content,
                status, source_type, source_id, author_role, captured_at,
                content_hash, supersedes, type_data_json, metadata_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&memory.memory_id)
        .bind(&memory.work_item_id)
        .bind(memory.memory_type().as_str())
        .bind(i64::from(memory.schema_version))
        .bind(&memory.content)
        .bind(&memory.status)
        .bind(memory.source_type.as_str())
        .bind(&memory.source_id)
        .bind(memory.author_role.as_str())
        .bind(&memory.captured_at)
        .bind(&hash)
        .bind(&memory.supersedes)
        .bind(type_data_json)
        .bind(metadata_json)
        .bind(&receipt.created_at)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;

        if let Some((provenance_node, canonical_provenance_digest)) = &provenance_node {
            sqlx::query(
                "INSERT INTO engineering_provenance_nodes (
                provenance_node_id, object_id, content_digest, canonical_digest,
                node_json, content
            ) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&provenance_node.provenance_node_id)
            .bind(&memory.memory_id)
            .bind(&provenance_node.content_digest.value)
            .bind(canonical_provenance_digest)
            .bind(
                serde_json::to_string(&provenance_node)
                    .map_err(|error| EngineeringMemoryError::Serialization(error.to_string()))?,
            )
            .bind(memory.content.as_bytes())
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;
        }

        if let Some(previous_id) = &memory.supersedes {
            sqlx::query(
                "UPDATE engineering_memories SET status = 'superseded' WHERE memory_id = ?",
            )
            .bind(previous_id)
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;
        }

        sqlx::query(
            "INSERT INTO engineering_memory_receipts (
                receipt_id, work_item_id, memory_id, content_hash, write_status, created_at
            ) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&receipt.receipt_id)
        .bind(&receipt.work_item_id)
        .bind(&receipt.memory_id)
        .bind(&receipt.content_hash)
        .bind(&receipt.write_status)
        .bind(&receipt.created_at)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;

        tx.commit().await.map_err(storage_error)?;

        Ok(StoredEngineeringMemory {
            memory,
            content_hash: hash,
            superseded_by: None,
            receipt: Some(receipt),
            duplicate: false,
        })
    }

    /// Retrieve one record by WorkItem and memory ID.
    pub async fn get_engineering_memory(
        &self,
        work_item_id: &str,
        memory_id: &str,
    ) -> Result<Option<StoredEngineeringMemory>, EngineeringMemoryError> {
        validate_identifier(work_item_id, "work_item_id", MAX_WORK_ITEM_ID_BYTES)?;

        let row = sqlx::query(
            "SELECT * FROM engineering_memories WHERE work_item_id = ? AND memory_id = ?",
        )
        .bind(work_item_id)
        .bind(memory_id)
        .fetch_optional(self.pool())
        .await
        .map_err(storage_error)?;

        let Some(row) = row else {
            return Ok(None);
        };

        let memory = decode_memory(&row)?;
        let _ = self.verify_engineering_memory_provenance(&memory).await?;
        let content_hash: String = row.try_get("content_hash").map_err(storage_error)?;
        let receipt = get_receipt_by_memory_id(self.pool(), memory_id).await?;

        let superseded_by = sqlx::query_scalar::<_, String>(
            "SELECT memory_id FROM engineering_memories WHERE work_item_id = ? AND supersedes = ?",
        )
        .bind(work_item_id)
        .bind(memory_id)
        .fetch_optional(self.pool())
        .await
        .map_err(storage_error)?;

        Ok(Some(StoredEngineeringMemory {
            memory,
            content_hash,
            superseded_by,
            receipt,
            duplicate: false,
        }))
    }

    /// List records in stable captured_at/memory_id order.
    pub async fn list_engineering_memories(
        &self,
        work_item_id: &str,
        filter: EngineeringMemoryFilter,
    ) -> Result<Vec<StoredEngineeringMemory>, EngineeringMemoryError> {
        validate_identifier(work_item_id, "work_item_id", MAX_WORK_ITEM_ID_BYTES)?;

        let limit = if filter.limit == 0 {
            MAX_PAGE_SIZE
        } else {
            filter.limit
        };

        if limit > MAX_PAGE_SIZE {
            return Err(EngineeringMemoryError::InvalidMemory(
                "page size cannot exceed 50".into(),
            ));
        }

        if let Some(status) = &filter.status {
            if status.trim().is_empty() {
                return Err(EngineeringMemoryError::InvalidMemoryStatus(
                    "empty status filter".into(),
                ));
            }
        }

        let rows = sqlx::query(
            "SELECT * FROM engineering_memories
             WHERE work_item_id = ?
               AND (? IS NULL OR memory_type = ?)
               AND (? IS NULL OR status = ?)
             ORDER BY captured_at DESC, memory_id ASC
             LIMIT ? OFFSET ?",
        )
        .bind(work_item_id)
        .bind(filter.memory_type.map(MemoryType::as_str))
        .bind(filter.memory_type.map(MemoryType::as_str))
        .bind(filter.status.as_deref())
        .bind(filter.status.as_deref())
        .bind(limit as i64)
        .bind(filter.offset as i64)
        .fetch_all(self.pool())
        .await
        .map_err(storage_error)?;

        let mut result = Vec::with_capacity(rows.len());

        for row in rows {
            let memory = decode_memory(&row)?;
            let _ = self.verify_engineering_memory_provenance(&memory).await?;
            let content_hash: String = row.try_get("content_hash").map_err(storage_error)?;
            let receipt = get_receipt_by_memory_id(self.pool(), &memory.memory_id).await?;

            let superseded_by = sqlx::query_scalar::<_, String>(
                "SELECT memory_id FROM engineering_memories WHERE work_item_id = ? AND supersedes = ?",
            )
            .bind(work_item_id)
            .bind(&memory.memory_id)
            .fetch_optional(self.pool())
            .await
            .map_err(storage_error)?;

            result.push(StoredEngineeringMemory {
                memory,
                content_hash,
                superseded_by,
                receipt,
                duplicate: false,
            });
        }

        Ok(result)
    }

    /// Find the durable receipt for a WorkItem/content hash pair.
    pub async fn get_engineering_memory_receipt(
        &self,
        work_item_id: &str,
        content_hash: &str,
    ) -> Result<Option<EngineeringMemoryReceipt>, EngineeringMemoryError> {
        get_receipt(self.pool(), work_item_id, content_hash).await
    }
}

async fn get_receipt(
    pool: &SqlitePool,
    work_item_id: &str,
    content_hash: &str,
) -> Result<Option<EngineeringMemoryReceipt>, EngineeringMemoryError> {
    let row = sqlx::query(
        "SELECT receipt_id, work_item_id, memory_id, content_hash, write_status, created_at
         FROM engineering_memory_receipts WHERE work_item_id = ? AND content_hash = ?",
    )
    .bind(work_item_id)
    .bind(content_hash)
    .fetch_optional(pool)
    .await
    .map_err(storage_error)?;

    row.map(decode_receipt).transpose()
}

async fn get_receipt_by_memory_id(
    pool: &SqlitePool,
    memory_id: &str,
) -> Result<Option<EngineeringMemoryReceipt>, EngineeringMemoryError> {
    let row = sqlx::query(
        "SELECT receipt_id, work_item_id, memory_id, content_hash, write_status, created_at
         FROM engineering_memory_receipts WHERE memory_id = ?",
    )
    .bind(memory_id)
    .fetch_optional(pool)
    .await
    .map_err(storage_error)?;
    row.map(decode_receipt).transpose()
}

async fn get_receipt_by_memory_id_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    memory_id: &str,
) -> Result<Option<EngineeringMemoryReceipt>, EngineeringMemoryError> {
    let row = sqlx::query(
        "SELECT receipt_id, work_item_id, memory_id, content_hash, write_status, created_at
         FROM engineering_memory_receipts WHERE memory_id = ?",
    )
    .bind(memory_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage_error)?;
    row.map(decode_receipt).transpose()
}

fn decode_receipt(
    row: sqlx::sqlite::SqliteRow,
) -> Result<EngineeringMemoryReceipt, EngineeringMemoryError> {
    Ok(EngineeringMemoryReceipt {
        receipt_id: row.try_get("receipt_id").map_err(storage_error)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        memory_id: row.try_get("memory_id").map_err(storage_error)?,
        content_hash: row.try_get("content_hash").map_err(storage_error)?,
        write_status: row.try_get("write_status").map_err(storage_error)?,
        created_at: row.try_get("created_at").map_err(storage_error)?,
    })
}
