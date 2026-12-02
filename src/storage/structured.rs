//! WorkItem-scoped access to typed engineering memories.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Digest;
use sqlx::{sqlite::SqliteRow, Row};
use std::collections::{BTreeMap, BTreeSet};

pub use crate::context::policy::REVIEWER_POLICY_VERSION;

use crate::{
    adapter::{AdapterError, AdapterResult},
    capability::VerifiedCapability,
    provenance::{
        AuthorshipEvent, ConfidentialityLabel, ConfidentialityLevel, ContentDigest,
        EvidenceTrustClass, ProvenanceNode,
    },
    storage::{
        sqlite::SqliteStorage,
        typed_memory::{
            AuthorRole, EngineeringMemory, MemoryType, MemoryTypeData, SourceType,
            StoredEngineeringMemory,
        },
    },
};

pub type MemoryRole = AuthorRole;

pub const MAX_STRUCTURED_RECORDS: usize = 50;

#[derive(Clone, Debug)]
pub struct StructuredPrincipal {
    role: AuthorRole,
    principal_id: String,
    capability_id: String,
    expires_at: u64,
    work_item_ids: BTreeSet<String>,
    session_ids: BTreeSet<String>,
    operations: BTreeSet<String>,
}

/// Converts a cryptographically verified capability into a role-scoped principal.
/// No public constructor or deserialization implementation exists.
pub struct PrincipalAuthenticator;
impl PrincipalAuthenticator {
    pub fn from_verified_capability(
        capability: &VerifiedCapability,
    ) -> AdapterResult<StructuredPrincipal> {
        let role = match capability.role() {
            "Worker" => AuthorRole::Implementer,
            "Reviewer" => AuthorRole::Reviewer,
            "System" => AuthorRole::System,
            _ => return Err(AdapterError::Storage("ROLE_ISOLATION_VIOLATION".to_owned())),
        };
        if capability.subject().trim().is_empty()
            || capability.capability_id().trim().is_empty()
            || capability.expires_at() <= chrono::Utc::now().timestamp().max(0) as u64
        {
            return Err(AdapterError::Storage("ROLE_ISOLATION_VIOLATION".to_owned()));
        }
        Ok(StructuredPrincipal {
            role,
            principal_id: capability.subject().to_owned(),
            capability_id: capability.capability_id().to_owned(),
            expires_at: capability.expires_at(),
            work_item_ids: capability.work_item_ids().iter().cloned().collect(),
            session_ids: capability.session_ids().iter().cloned().collect(),
            operations: capability.operations().iter().cloned().collect(),
        })
    }

    pub fn from_verified_principal_assertion(
        assertion: &crate::so_mcp_authority::VerifiedPurposeEnvelope,
    ) -> AdapterResult<StructuredPrincipal> {
        if assertion.purpose() != "principal-assertion" {
            return Err(AdapterError::Storage("ROLE_ISOLATION_VIOLATION".to_owned()));
        }
        let role = match assertion.claims().get("role").and_then(Value::as_str) {
            Some("Worker") => AuthorRole::Implementer,
            Some("Reviewer") => AuthorRole::Reviewer,
            Some("System") => AuthorRole::System,
            _ => return Err(AdapterError::Storage("ROLE_ISOLATION_VIOLATION".to_owned())),
        };
        if assertion.signer_identity().trim().is_empty()
            || assertion.expires_at() <= assertion.verified_at()
        {
            return Err(AdapterError::Storage("ROLE_ISOLATION_VIOLATION".to_owned()));
        }
        let claim_strings = |key: &str| -> AdapterResult<BTreeSet<String>> {
            assertion
                .claims()
                .get(key)
                .and_then(Value::as_array)
                .filter(|values| !values.is_empty())
                .map(|values| {
                    values
                        .iter()
                        .map(|v| {
                            v.as_str().map(str::to_owned).ok_or_else(|| {
                                AdapterError::Storage("ROLE_ISOLATION_VIOLATION".to_owned())
                            })
                        })
                        .collect()
                })
                .unwrap_or_else(|| {
                    Err(AdapterError::Storage("ROLE_ISOLATION_VIOLATION".to_owned()))
                })
        };
        Ok(StructuredPrincipal {
            role,
            principal_id: assertion.signer_identity().to_owned(),
            capability_id: assertion.digest().to_owned(),
            expires_at: assertion.expires_at().max(0) as u64,
            work_item_ids: claim_strings("work_item_ids")?,
            session_ids: claim_strings("session_ids")?,
            operations: claim_strings("operations")?,
        })
    }
}

impl StructuredPrincipal {
    pub fn role(&self) -> AuthorRole {
        self.role
    }
    pub fn principal_id(&self) -> &str {
        &self.principal_id
    }
    pub fn capability_id(&self) -> &str {
        &self.capability_id
    }
    pub fn permits_work_item(&self, work_item_id: &str) -> bool {
        self.work_item_ids.contains(work_item_id)
    }
    pub fn permits_session(&self, session_id: &str) -> bool {
        self.session_ids.contains(session_id)
    }
    pub fn permits_operation(&self, operation: &str) -> bool {
        self.operations.contains(operation)
    }
    pub fn validate_scope(&self, work_item_id: &str, operation: &str) -> AdapterResult<()> {
        self.validate(self.role)?;
        if !self.permits_work_item(work_item_id) || !self.permits_operation(operation) {
            return Err(AdapterError::Storage("CAPABILITY_SCOPE_DENIED".to_owned()));
        }
        Ok(())
    }
    pub fn validate_session_scope(&self, session_id: &str, operation: &str) -> AdapterResult<()> {
        self.validate(self.role)?;
        if !self.permits_session(session_id) || !self.permits_operation(operation) {
            return Err(AdapterError::Storage("CAPABILITY_SCOPE_DENIED".to_owned()));
        }
        Ok(())
    }
    pub fn validate(&self, requested_role: AuthorRole) -> AdapterResult<()> {
        if self.expires_at <= chrono::Utc::now().timestamp().max(0) as u64
            || self.principal_id.trim().is_empty()
            || self.capability_id.trim().is_empty()
            || self.role != requested_role
        {
            return Err(AdapterError::Storage("ROLE_ISOLATION_VIOLATION".to_owned()));
        }
        Ok(())
    }
    #[cfg(test)]
    fn test_verified(role: AuthorRole) -> Self {
        Self {
            role,
            principal_id: "test-principal".into(),
            capability_id: "test-capability".into(),
            expires_at: u64::MAX,
            work_item_ids: BTreeSet::from(["WI-TEST".into()]),
            session_ids: BTreeSet::from(["test-session".into()]),
            operations: BTreeSet::from(["memory.store".into(), "memory.retrieve".into()]),
        }
    }
    #[cfg(test)]
    fn test_expired(role: AuthorRole) -> Self {
        Self {
            role,
            principal_id: "test-principal".into(),
            capability_id: "test-capability".into(),
            expires_at: 1,
            work_item_ids: BTreeSet::from(["WI-TEST".into()]),
            session_ids: BTreeSet::from(["test-session".into()]),
            operations: BTreeSet::from(["memory.store".into(), "memory.retrieve".into()]),
        }
    }
    #[cfg(test)]
    fn test_unverified(role: AuthorRole) -> Self {
        Self {
            role,
            principal_id: String::new(),
            capability_id: String::new(),
            expires_at: 0,
            work_item_ids: BTreeSet::new(),
            session_ids: BTreeSet::new(),
            operations: BTreeSet::new(),
        }
    }
}

/// The severity field is persisted inside type_data_json, not as a SQL column.
/// This wrapper matches the existing typed-memory persistence representation.
#[derive(Serialize, Deserialize)]
struct PersistedTypeData {
    severity: Option<String>,
    data: MemoryTypeData,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StructuredMemory {
    pub stored: StoredEngineeringMemory,
    /// Read from metadata_json; missing values are represented as "unverified".
    pub verification_state: String,
}

impl StructuredMemory {
    pub fn memory(&self) -> &EngineeringMemory {
        &self.stored.memory
    }
}

pub struct StructuredMemoryStore {
    storage: SqliteStorage,
}

impl StructuredMemoryStore {
    pub fn new(storage: SqliteStorage) -> Self {
        Self { storage }
    }

    pub async fn insert(
        &self,
        memory: EngineeringMemory,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<bool> {
        self.insert_inner(memory, principal, None).await
    }

    /// Stores elevated trust only with an opaque, independently verified provenance-attestation.
    pub async fn insert_with_provenance_attestation(
        &self,
        memory: EngineeringMemory,
        principal: &StructuredPrincipal,
        attestation: &crate::so_mcp_authority::VerifiedPurposeEnvelope,
    ) -> AdapterResult<bool> {
        self.insert_inner(memory, principal, Some(attestation))
            .await
    }

    async fn insert_inner(
        &self,
        memory: EngineeringMemory,
        principal: &StructuredPrincipal,
        attestation: Option<&crate::so_mcp_authority::VerifiedPurposeEnvelope>,
    ) -> AdapterResult<bool> {
        self.insert_inner_at(
            memory,
            principal,
            attestation,
            chrono::Utc::now().timestamp(),
        )
        .await
    }

    pub(crate) async fn insert_inner_at(
        &self,
        mut memory: EngineeringMemory,
        principal: &StructuredPrincipal,
        attestation: Option<&crate::so_mcp_authority::VerifiedPurposeEnvelope>,
        now: i64,
    ) -> AdapterResult<bool> {
        principal.validate(principal.role())?;

        // The authenticated principal, rather than caller-supplied data,
        // determines the persisted author role.
        memory.author_role = principal.role();

        // Every newly persisted structured object receives independent C/P metadata.
        // Unspecified confidentiality is conservatively restricted to its authenticated producer.
        if memory.metadata.get("provenance_node").is_none() {
            let label = ConfidentialityLabel {
                level: ConfidentialityLevel::Restricted,
                permitted_principals: BTreeSet::from([principal.principal_id().to_owned()]),
                permitted_purposes: BTreeSet::from(["memory.context.compile".to_owned()]),
                permitted_audiences: BTreeSet::from([
                    principal.role().as_str().to_owned(),
                    AuthorRole::Implementer.as_str().to_owned(),
                    AuthorRole::Coordinator.as_str().to_owned(),
                    AuthorRole::Reviewer.as_str().to_owned(),
                ]),
            };
            let node = ProvenanceNode {
                provenance_node_id: uuid::Uuid::new_v4().to_string(),
                object_id: memory.memory_id.clone(),
                content_digest: ContentDigest {
                    algorithm: "SHA-256".to_owned(),
                    value: hex::encode(sha2::Sha256::digest(memory.content.as_bytes())),
                },
                producer_identity: principal.principal_id().to_owned(),
                producer_role: principal.role().as_str().to_owned(),
                created_at: chrono::Utc::now().to_rfc3339(),
                transformation_id: "source".to_owned(),
                transformation_version: "1".to_owned(),
                source_node_ids: Vec::new(),
                source_node_digests: BTreeMap::new(),
                authorship_events: vec![AuthorshipEvent {
                    event_id: uuid::Uuid::new_v4().to_string(),
                    principal: principal.principal_id().to_owned(),
                    role: principal.role().as_str().to_owned(),
                    occurred_at: chrono::Utc::now().to_rfc3339(),
                }],
                signature_or_attestation_refs: vec![principal.capability_id().to_owned()],
                confidentiality_labels: vec![label],
                evidence_trust_class: EvidenceTrustClass::Authenticated,
            };
            let metadata = memory.metadata.as_object_mut().ok_or_else(|| {
                AdapterError::Storage("metadata must be a JSON object".to_owned())
            })?;
            let node_digest = node.canonical_digest().map_err(|_| {
                AdapterError::Storage("PROVENANCE_CANONICALIZATION_FAILED".to_owned())
            })?;
            metadata.insert(
                "provenance_node".to_owned(),
                serde_json::to_value(node).map_err(db_error)?,
            );
            metadata.insert(
                "provenance_node_digest".to_owned(),
                Value::String(node_digest),
            );
        }

        let provenance_value = memory
            .metadata
            .get("provenance_node")
            .ok_or_else(|| AdapterError::Storage("PROVENANCE_MISSING".to_owned()))?;
        let mut provenance_node: ProvenanceNode = serde_json::from_value(provenance_value.clone())
            .map_err(|_| AdapterError::Storage("PROVENANCE_INVALID".to_owned()))?;
        provenance_node
            .verify_content(memory.content.as_bytes())
            .map_err(|_| AdapterError::Storage("PROVENANCE_DIGEST_MISMATCH".to_owned()))?;
        let canonical_node_digest = provenance_node
            .canonical_digest()
            .map_err(|_| AdapterError::Storage("PROVENANCE_CANONICALIZATION_FAILED".to_owned()))?;
        if memory
            .metadata
            .get("provenance_node_digest")
            .and_then(Value::as_str)
            != Some(canonical_node_digest.as_str())
        {
            return Err(AdapterError::Storage(
                "PROVENANCE_CANONICAL_DIGEST_MISMATCH".to_owned(),
            ));
        }
        if provenance_node.object_id != memory.memory_id
            || provenance_node.producer_identity != principal.principal_id()
            || provenance_node.producer_role != principal.role().as_str()
            || !provenance_node
                .signature_or_attestation_refs
                .iter()
                .any(|reference| reference == principal.capability_id())
        {
            return Err(AdapterError::Storage(
                "PROVENANCE_AUTHORITY_BINDING_MISMATCH".to_owned(),
            ));
        }
        if matches!(
            provenance_node.evidence_trust_class,
            EvidenceTrustClass::IndependentlyVerified | EvidenceTrustClass::Frozen
        ) {
            let verified = attestation
                .filter(|value| value.purpose() == "provenance-attestation")
                .ok_or_else(|| {
                    AdapterError::Storage("PROVENANCE_TRUST_ELEVATION_UNVERIFIED".to_owned())
                })?;
            if verified.expires_at() <= now || verified.expires_at() <= verified.verified_at() {
                return Err(AdapterError::Storage(
                    "PROVENANCE_TRUST_ATTESTATION_EXPIRED".to_owned(),
                ));
            }
            let claims = verified.claims();
            let attested_node_digest = provenance_node.canonical_digest().map_err(|_| {
                AdapterError::Storage("PROVENANCE_CANONICALIZATION_FAILED".to_owned())
            })?;
            let trust_class = match provenance_node.evidence_trust_class {
                EvidenceTrustClass::IndependentlyVerified => "independently_verified",
                EvidenceTrustClass::Frozen => "frozen",
                _ => unreachable!(),
            };
            if verified.signer_identity() == provenance_node.producer_identity
                || claims.get("provenance_node_id").and_then(Value::as_str)
                    != Some(&provenance_node.provenance_node_id)
                || claims.get("object_id").and_then(Value::as_str)
                    != Some(&provenance_node.object_id)
                || claims.get("content_digest").and_then(Value::as_str)
                    != Some(&provenance_node.content_digest.value)
                || claims.get("provenance_node_digest").and_then(Value::as_str)
                    != Some(attested_node_digest.as_str())
                || claims.get("evidence_trust_class").and_then(Value::as_str) != Some(trust_class)
                || claims.get("producer_identity").and_then(Value::as_str)
                    != Some(&provenance_node.producer_identity)
                || claims.get("producer_role").and_then(Value::as_str)
                    != Some(&provenance_node.producer_role)
            {
                return Err(AdapterError::Storage(
                    "PROVENANCE_TRUST_ATTESTATION_MISMATCH".to_owned(),
                ));
            }
            if !provenance_node
                .signature_or_attestation_refs
                .iter()
                .any(|value| value == verified.digest())
            {
                provenance_node
                    .signature_or_attestation_refs
                    .push(verified.digest().to_owned());
            }
            let digest = provenance_node.canonical_digest().map_err(|_| {
                AdapterError::Storage("PROVENANCE_CANONICALIZATION_FAILED".to_owned())
            })?;
            memory.metadata["provenance_node"] =
                serde_json::to_value(&provenance_node).map_err(|_| {
                    AdapterError::Storage("PROVENANCE_CANONICALIZATION_FAILED".to_owned())
                })?;
            memory.metadata["provenance_node_digest"] = Value::String(digest);
        } else if attestation.is_some() {
            return Err(AdapterError::Storage(
                "PROVENANCE_UNNECESSARY_TRUST_ATTESTATION".to_owned(),
            ));
        }

        memory
            .validate_for_create()
            .map_err(|error| AdapterError::Storage(error.to_string()))?;

        // Delegate persistence to the authoritative typed-engineering store.
        // This path owns the SQLite transaction, durable receipt, identity
        // conflict checks, and supersession chain validation/update.
        let stored = self
            .storage
            .store_engineering_memory(memory)
            .await
            .map_err(|error| AdapterError::Storage(error.to_string()))?;
        Ok(!stored.duplicate)
    }

    pub async fn load_for_role(
        &self,
        work_item_id: &str,
        role: MemoryRole,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<Vec<StructuredMemory>> {
        if work_item_id.trim().is_empty() {
            return Err(AdapterError::Storage("work_item_id is required".to_owned()));
        }
        principal.validate_scope(work_item_id, "memory.retrieve")?;
        if principal.role() != role {
            return Err(AdapterError::Storage("ROLE_ISOLATION_VIOLATION".to_owned()));
        }

        // Implementer and Coordinator are scoped only by WorkItem.
        // Reviewer receives the additional contractual visibility predicate.
        let sql = match role {
            AuthorRole::Implementer | AuthorRole::Coordinator => {
                "SELECT * FROM engineering_memories WHERE work_item_id = ?"
            }
            AuthorRole::Reviewer => {
                "SELECT * FROM engineering_memories
                 WHERE work_item_id = ?
                   AND source_type != 'conversation'
                   AND author_role != 'implementer'
                   AND memory_type NOT IN ('attempt', 'anti_pattern')
                   AND NOT (
                     author_role = 'reviewer'
                     AND source_type = 'execution_result'
                     AND COALESCE(
                       json_extract(metadata_json, '$.verification_state'),
                       'unverified'
                     ) != 'verified'
                   )
                   AND NOT (
                     author_role = 'implementer'
                     AND source_type = 'execution_result'
                     AND COALESCE(
                       json_extract(metadata_json, '$.verification_state'),
                       'unverified'
                     ) != 'verified'
                   )
                   AND json_valid(metadata_json)
                   AND COALESCE(
                     json_extract(metadata_json, '$.composite_summary'),
                     0
                   ) != 1"
            }
            _ => {
                return Err(AdapterError::Storage("unsupported role".to_owned()));
            }
        };

        let rows = sqlx::query(sql)
            .bind(work_item_id)
            .fetch_all(self.storage.pool())
            .await
            .map_err(db_error)?;

        let mut result = Vec::with_capacity(rows.len().min(MAX_STRUCTURED_RECORDS));

        for row in rows {
            let entry = decode_structured_row(&row)?;
            let session_id = entry
                .memory()
                .metadata
                .get("session_id")
                .and_then(Value::as_str)
                .filter(|session_id| !session_id.trim().is_empty())
                .ok_or_else(|| AdapterError::Storage("CAPABILITY_SESSION_DENIED".to_owned()))?;
            if !principal.permits_session(session_id) {
                continue;
            }
            let (confidentiality, provenance) = self
                .storage
                .verify_engineering_memory_provenance(entry.memory())
                .await
                .map_err(|error| AdapterError::Storage(error.to_string()))?;
            if !confidentiality.permits(
                principal.principal_id(),
                "memory.context.compile",
                role.as_str(),
            ) || provenance.evidence_trust_class == EvidenceTrustClass::Untrusted
                || (role == AuthorRole::Reviewer
                    && !provenance.evidence_trust_class.permits_reviewer_evidence())
            {
                continue;
            }

            // Defense in depth for the Reviewer predicate. The SQL predicate
            // remains authoritative for row selection; this check prevents a
            // malformed or unexpected decoded record from entering context.
            if role == AuthorRole::Reviewer {
                let memory = entry.memory();

                if memory.source_type == SourceType::Conversation
                    || memory.author_role == AuthorRole::Implementer
                    || matches!(
                        memory.memory_type(),
                        MemoryType::Attempt | MemoryType::AntiPattern
                    )
                    || (memory.author_role == AuthorRole::Implementer
                        && memory.source_type == SourceType::ExecutionResult
                        && entry.verification_state != "verified")
                    || (memory.author_role == AuthorRole::Reviewer
                        && memory.source_type == SourceType::ExecutionResult
                        && entry.verification_state != "verified")
                    || memory.metadata.get("composite_summary") == Some(&Value::Bool(true))
                {
                    continue;
                }
            }

            result.push(entry);
        }

        result.sort_by(|a, b| {
            a.memory()
                .memory_id
                .as_bytes()
                .cmp(b.memory().memory_id.as_bytes())
        });
        result.truncate(MAX_STRUCTURED_RECORDS);

        Ok(result)
    }
}

fn decode_structured_row(row: &SqliteRow) -> AdapterResult<StructuredMemory> {
    let memory_type: String = row.try_get("memory_type").map_err(db_error)?;
    let type_data_json: String = row.try_get("type_data_json").map_err(db_error)?;

    let persisted: PersistedTypeData = serde_json::from_str(&type_data_json).map_err(db_error)?;

    let data = persisted.data;
    if data.memory_type().as_str() != memory_type {
        return Err(AdapterError::Storage(
            "memory_type does not match type_data_json".to_owned(),
        ));
    }

    let source_type_text: String = row.try_get("source_type").map_err(db_error)?;
    let author_role_text: String = row.try_get("author_role").map_err(db_error)?;

    let source_type: SourceType =
        serde_json::from_str(&format!("\"{source_type_text}\"")).map_err(db_error)?;
    let author_role: AuthorRole =
        serde_json::from_str(&format!("\"{author_role_text}\"")).map_err(db_error)?;

    let metadata_json: String = row.try_get("metadata_json").map_err(db_error)?;
    let metadata: Value = serde_json::from_str(&metadata_json).map_err(db_error)?;

    let verification_state = match metadata.get("verification_state") {
        None => "unverified".to_owned(),
        Some(Value::String(value)) => value.clone(),
        Some(_) => {
            return Err(AdapterError::Storage(
                "verification_state must be a string".to_owned(),
            ));
        }
    };

    let memory = EngineeringMemory {
        memory_id: row.try_get("memory_id").map_err(db_error)?,
        work_item_id: row.try_get("work_item_id").map_err(db_error)?,
        schema_version: row.try_get::<i64, _>("schema_version").map_err(db_error)? as u32,
        content: row.try_get("content").map_err(db_error)?,
        status: row.try_get("status").map_err(db_error)?,
        severity: persisted.severity,
        source_type,
        source_id: row.try_get("source_id").map_err(db_error)?,
        author_role,
        captured_at: row.try_get("captured_at").map_err(db_error)?,
        supersedes: row.try_get("supersedes").map_err(db_error)?,
        metadata,
        data,
    };

    let content_hash: String = row.try_get("content_hash").map_err(db_error)?;

    Ok(StructuredMemory {
        stored: StoredEngineeringMemory {
            memory,
            content_hash,
            superseded_by: None,
            receipt: None,
            duplicate: false,
        },
        verification_state,
    })
}

fn db_error(error: impl std::fmt::Display) -> AdapterError {
    AdapterError::Storage(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;
    use sha2::Sha256;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_DB: AtomicU64 = AtomicU64::new(0);

    async fn store() -> (StructuredMemoryStore, std::path::PathBuf) {
        let id = NEXT_DB.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ai-memory-structured-{}-{id}.sqlite",
            std::process::id()
        ));
        let storage = SqliteStorage::open(&path).await.unwrap();
        (StructuredMemoryStore::new(storage), path)
    }

    fn execution(id: &str, metadata: Value, kind: MemoryTypeData) -> EngineeringMemory {
        let severity = match kind.memory_type() {
            MemoryType::Blocker | MemoryType::Finding => Some("major".to_owned()),
            _ => None,
        };

        EngineeringMemory {
            memory_id: id.into(),
            work_item_id: "WI-TEST".into(),
            schema_version: 1,
            content: format!("record {id}"),
            status: match kind.memory_type() {
                MemoryType::Attempt => "started",
                MemoryType::AntiPattern | MemoryType::Invariant | MemoryType::Ruling => "active",
                MemoryType::Anchor => "current",
                MemoryType::Blocker | MemoryType::Finding => "open",
            }
            .into(),
            severity,
            source_type: SourceType::ExecutionResult,
            source_id: format!("run-{id}"),
            author_role: AuthorRole::Implementer,
            captured_at: "2026-11-30T00:00:00Z".into(),
            supersedes: None,
            metadata,
            data: kind,
        }
    }

    fn finding() -> MemoryTypeData {
        MemoryTypeData::Finding {
            finding_code: "F-TEST".into(),
            related_anchors: vec![],
            resolution: None,
            resolved_by: None,
            resolved_at: None,
            rejection_evidence: None,
        }
    }

    fn elevated_provenance_memory(
        id: &str,
        trust: EvidenceTrustClass,
        role: AuthorRole,
    ) -> EngineeringMemory {
        let mut memory = execution(id, json!({}), finding());
        let node = ProvenanceNode {
            provenance_node_id: format!("node-{id}"),
            object_id: memory.memory_id.clone(),
            content_digest: ContentDigest {
                algorithm: "SHA-256".into(),
                value: hex::encode(sha2::Sha256::digest(memory.content.as_bytes())),
            },
            producer_identity: "test-principal".into(),
            producer_role: role.as_str().into(),
            created_at: "2026-12-01T00:00:00Z".into(),
            transformation_id: "source".into(),
            transformation_version: "1".into(),
            source_node_ids: vec![],
            source_node_digests: BTreeMap::new(),
            authorship_events: vec![],
            signature_or_attestation_refs: vec!["test-capability".into()],
            confidentiality_labels: vec![ConfidentialityLabel::public()],
            evidence_trust_class: trust,
        };
        let digest = node.canonical_digest().unwrap();
        memory.metadata = json!({
            "provenance_node": node,
            "provenance_node_digest": digest
        });
        memory
    }

    #[tokio::test]
    async fn ordinary_worker_and_system_writes_cannot_elevate_provenance_trust() {
        let (store, path) = store().await;
        for role in [AuthorRole::Implementer, AuthorRole::System] {
            for trust in [
                EvidenceTrustClass::Frozen,
                EvidenceTrustClass::IndependentlyVerified,
            ] {
                let id = format!("elevated-{role:?}-{trust:?}");
                let error = store
                    .insert(
                        elevated_provenance_memory(&id, trust, role),
                        &StructuredPrincipal::test_verified(role),
                    )
                    .await
                    .expect_err("unattested trust elevation must fail closed");
                assert!(error
                    .to_string()
                    .contains("PROVENANCE_TRUST_ELEVATION_UNVERIFIED"));
            }
        }
        drop(store);
        let _ = fs::remove_file(path);
    }

    async fn assert_no_content_hash_unique_index(pool: &sqlx::SqlitePool, table: &str) {
        assert!(
            matches!(
                table,
                "engineering_memories" | "engineering_memory_receipts"
            ),
            "unexpected table name: {table}"
        );

        let indexes = sqlx::query(&format!("PRAGMA index_list('{table}')"))
            .fetch_all(pool)
            .await
            .unwrap();

        for index in indexes {
            let unique: i64 = index.try_get("unique").unwrap();
            if unique != 1 {
                continue;
            }

            let index_name: String = index.try_get("name").unwrap();
            let quoted = index_name.replace('"', "\"\"");
            let members = sqlx::query(&format!("PRAGMA index_info(\"{quoted}\")"))
                .fetch_all(pool)
                .await
                .unwrap();

            let columns: Vec<Option<String>> = members
                .iter()
                .map(|row| row.try_get::<Option<String>, _>("name").unwrap())
                .collect();

            assert_ne!(
                columns,
                vec![
                    Some("work_item_id".to_owned()),
                    Some("content_hash".to_owned()),
                ],
                "{table} still has UNIQUE(work_item_id, content_hash)"
            );
        }
    }

    #[tokio::test]
    async fn v2_dedup_05_same_work_item_same_content_hash_distinct_memory_ids_are_retained() {
        let (store, path) = store().await;
        let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);

        let first = execution(
            "same-business-record",
            json!({"session_id": "test-session"}),
            finding(),
        );
        let mut second = first.clone();

        // memory_id and captured_at are excluded from content_hash.
        // Change only memory_id so both records have the same canonical hash.
        second.memory_id = "different-memory-id".into();

        let first_hash = first.content_hash().unwrap();
        let second_hash = second.content_hash().unwrap();

        assert_eq!(first.work_item_id, second.work_item_id);
        assert_ne!(first.memory_id, second.memory_id);
        assert_eq!(first_hash, second_hash);

        assert!(
            store.insert(first, &principal).await.unwrap(),
            "the first memory must be inserted"
        );
        assert!(
            store.insert(second, &principal).await.unwrap(),
            "a different memory_id must be inserted even when the content hash matches"
        );

        let rows = store
            .load_for_role("WI-TEST", AuthorRole::Implementer, &principal)
            .await
            .unwrap();

        assert_eq!(rows.len(), 2);

        let first_row = rows
            .iter()
            .find(|row| row.stored.memory.memory_id == "same-business-record")
            .expect("first memory must be retrievable");

        let second_row = rows
            .iter()
            .find(|row| row.stored.memory.memory_id == "different-memory-id")
            .expect("second memory must be retrievable");

        assert_eq!(
            first_row.stored.content_hash,
            second_row.stored.content_hash
        );
        assert_eq!(first_row.stored.content_hash, first_hash);

        // B07 must not collapse the same content hash when provenance identity differs.
        let provenance_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM engineering_provenance_nodes
             WHERE object_id IN ('same-business-record', 'different-memory-id')",
        )
        .fetch_one(store.storage.pool())
        .await
        .unwrap();
        assert_eq!(provenance_rows, 2);
        let distinct_provenance_ids: i64 = sqlx::query_scalar(
            "SELECT COUNT(DISTINCT provenance_node_id) FROM engineering_provenance_nodes
             WHERE object_id IN ('same-business-record', 'different-memory-id')",
        )
        .fetch_one(store.storage.pool())
        .await
        .unwrap();
        assert_eq!(distinct_provenance_ids, 2);

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn v2_dedup_01_legacy_tables_have_no_content_hash_unique_index() {
        let (store, path) = store().await;

        assert_no_content_hash_unique_index(store.storage.pool(), "engineering_memories").await;

        assert_no_content_hash_unique_index(store.storage.pool(), "engineering_memory_receipts")
            .await;

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn v2_dedup_01_migration_preserves_legacy_rows() {
        let id = NEXT_DB.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ai-memory-structured-legacy-dedup-{}-{id}.sqlite",
            std::process::id()
        ));

        let options = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true);

        let legacy_pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();

        // Construct the historical schema, including both forbidden UNIQUE
        // constraints and the original receipt-to-memory foreign key.
        sqlx::query(
            "CREATE TABLE engineering_memories (
                memory_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                memory_type TEXT NOT NULL,
                schema_version INTEGER NOT NULL,
                content TEXT NOT NULL,
                status TEXT NOT NULL,
                source_type TEXT NOT NULL,
                source_id TEXT NOT NULL,
                author_role TEXT NOT NULL,
                captured_at TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                supersedes TEXT,
                type_data_json TEXT NOT NULL,
                metadata_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                CHECK (
                    memory_type IN (
                        'blocker',
                        'finding',
                        'invariant',
                        'ruling',
                        'attempt',
                        'anti_pattern',
                        'anchor'
                    )
                ),
                UNIQUE(work_item_id, content_hash)
            )",
        )
        .execute(&legacy_pool)
        .await
        .unwrap();

        sqlx::query(
            "CREATE TABLE engineering_memory_receipts (
                receipt_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                memory_id TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                write_status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(work_item_id, content_hash),
                FOREIGN KEY(memory_id)
                    REFERENCES engineering_memories(memory_id)
            )",
        )
        .execute(&legacy_pool)
        .await
        .unwrap();

        for n in 1..=2 {
            let memory_id = format!("legacy-memory-{n}");
            let work_item_id = "WI-LEGACY";
            let content_hash = format!("legacy-hash-{n}");

            sqlx::query(
                "INSERT INTO engineering_memories (
                    memory_id,
                    work_item_id,
                    memory_type,
                    schema_version,
                    content,
                    status,
                    source_type,
                    source_id,
                    author_role,
                    captured_at,
                    content_hash,
                    supersedes,
                    type_data_json,
                    metadata_json,
                    created_at
                 ) VALUES (?, ?, 'finding', 1, ?, 'open',
                           'execution_result', ?, 'implementer',
                           '2026-11-30T00:00:00Z', ?, NULL, '{}', '{}',
                           '2026-11-30T00:00:00Z')",
            )
            .bind(&memory_id)
            .bind(work_item_id)
            .bind(format!("legacy content {n}"))
            .bind(format!("legacy-source-{n}"))
            .bind(&content_hash)
            .execute(&legacy_pool)
            .await
            .unwrap();

            sqlx::query(
                "INSERT INTO engineering_memory_receipts (
                    receipt_id,
                    work_item_id,
                    memory_id,
                    content_hash,
                    write_status,
                    created_at
                 ) VALUES (?, ?, ?, ?, 'stored', '2026-11-30T00:00:00Z')",
            )
            .bind(format!("legacy-receipt-{n}"))
            .bind(work_item_id)
            .bind(&memory_id)
            .bind(&content_hash)
            .execute(&legacy_pool)
            .await
            .unwrap();
        }

        let memories_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
            .fetch_one(&legacy_pool)
            .await
            .unwrap();

        let receipts_before: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
                .fetch_one(&legacy_pool)
                .await
                .unwrap();

        assert_eq!(memories_before, 2);
        assert_eq!(receipts_before, 2);

        legacy_pool.close().await;

        // Opening the old database invokes initialize_schema and runs the
        // in-transaction rebuild.
        let storage = SqliteStorage::open(&path).await.unwrap();

        let memories_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
            .fetch_one(storage.pool())
            .await
            .unwrap();

        let receipts_after: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
                .fetch_one(storage.pool())
                .await
                .unwrap();

        assert_eq!(memories_after, memories_before);
        assert_eq!(receipts_after, receipts_before);

        assert_no_content_hash_unique_index(storage.pool(), "engineering_memories").await;

        assert_no_content_hash_unique_index(storage.pool(), "engineering_memory_receipts").await;

        let foreign_key_violations = sqlx::query("PRAGMA foreign_key_check")
            .fetch_all(storage.pool())
            .await
            .unwrap();

        assert!(
            foreign_key_violations.is_empty(),
            "migration must preserve receipt foreign keys"
        );

        // Check the migrated rows are still addressable by their original IDs.
        let retained_parent_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM engineering_memories
             WHERE memory_id IN ('legacy-memory-1', 'legacy-memory-2')",
        )
        .fetch_one(storage.pool())
        .await
        .unwrap();

        let retained_receipt_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM engineering_memory_receipts
             WHERE receipt_id IN ('legacy-receipt-1', 'legacy-receipt-2')",
        )
        .fetch_one(storage.pool())
        .await
        .unwrap();

        assert_eq!(retained_parent_rows, 2);
        assert_eq!(retained_receipt_rows, 2);

        drop(storage);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn reviewer_excludes_unverified_execution_but_other_roles_see_it() {
        let (store, path) = store().await;
        let memory = execution(
            "unverified",
            json!({"session_id": "test-session"}),
            finding(),
        );

        assert!(store
            .insert(
                memory,
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap());

        for role in [AuthorRole::Implementer, AuthorRole::Coordinator] {
            let rows = store
                .load_for_role("WI-TEST", role, &StructuredPrincipal::test_verified(role))
                .await
                .unwrap();

            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].verification_state, "unverified");
        }

        let reviewer = store
            .load_for_role(
                "WI-TEST",
                AuthorRole::Reviewer,
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .unwrap();

        assert!(reviewer.is_empty());
        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn reviewer_authored_unverified_execution_result_is_hidden_from_reviewer_only() {
        let (store, path) = store().await;

        let mut public_memory = elevated_provenance_memory(
            "reviewer-unverified",
            EvidenceTrustClass::Observed,
            AuthorRole::Reviewer,
        );
        public_memory.metadata["session_id"] = json!("test-session");
        public_memory.metadata["verification_state"] = json!("unverified");
        assert!(store
            .insert(
                public_memory,
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .unwrap());

        for role in [AuthorRole::Implementer, AuthorRole::Coordinator] {
            let rows = store
                .load_for_role("WI-TEST", role, &StructuredPrincipal::test_verified(role))
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].memory().author_role, AuthorRole::Reviewer);
            assert_eq!(rows[0].verification_state, "unverified");
        }

        let reviewer = store
            .load_for_role(
                "WI-TEST",
                AuthorRole::Reviewer,
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .unwrap();
        assert!(reviewer.is_empty());

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn reviewer_authored_verified_execution_result_is_visible_to_reviewer() {
        let (store, path) = store().await;

        assert!(store
            .insert(
                execution(
                    "reviewer-verified",
                    json!({"session_id": "test-session", "verification_state": "verified"}),
                    finding(),
                ),
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .unwrap());

        let reviewer = store
            .load_for_role(
                "WI-TEST",
                AuthorRole::Reviewer,
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .unwrap();

        assert_eq!(reviewer.len(), 1);
        assert_eq!(reviewer[0].memory().author_role, AuthorRole::Reviewer);
        assert_eq!(reviewer[0].verification_state, "verified");

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn reviewer_excludes_composite_summary_only() {
        let (store, path) = store().await;

        assert!(store
            .insert(
                execution(
                    "composite",
                    json!({
                        "session_id": "test-session",
                        "composite_summary": true,
                        "verification_state": "verified"
                    }),
                    finding(),
                ),
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap());

        for role in [AuthorRole::Implementer, AuthorRole::Coordinator] {
            assert_eq!(
                store
                    .load_for_role("WI-TEST", role, &StructuredPrincipal::test_verified(role),)
                    .await
                    .unwrap()
                    .len(),
                1
            );
        }

        assert!(store
            .load_for_role(
                "WI-TEST",
                AuthorRole::Reviewer,
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .unwrap()
            .is_empty());

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn reviewer_excludes_attempt_and_antipattern_types() {
        let (store, path) = store().await;

        let attempt = MemoryTypeData::Attempt {
            attempt_kind: "test".into(),
            base_sha: None,
            head_sha: None,
            result: Some("failed".into()),
            error_fingerprint: None,
            related_findings: vec![],
        };
        let anti_pattern = MemoryTypeData::AntiPattern {
            pattern_code: "AP-TEST".into(),
            error_fingerprint: None,
            occurrence_count: 1,
            recommended_response: "avoid recurrence".into(),
            related_attempts: vec!["attempt-1".into()],
        };

        for (id, data) in [("attempt", attempt), ("anti-pattern", anti_pattern)] {
            assert!(store
                .insert(
                    execution(
                        id,
                        json!({"session_id": "test-session", "verification_state": "verified"}),
                        data,
                    ),
                    &StructuredPrincipal::test_verified(AuthorRole::Implementer),
                )
                .await
                .unwrap());
        }

        for role in [AuthorRole::Implementer, AuthorRole::Coordinator] {
            assert_eq!(
                store
                    .load_for_role("WI-TEST", role, &StructuredPrincipal::test_verified(role),)
                    .await
                    .unwrap()
                    .len(),
                2
            );
        }

        let reviewer = store
            .load_for_role(
                "WI-TEST",
                AuthorRole::Reviewer,
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .unwrap();

        assert!(reviewer.is_empty());
        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn persisted_provenance_content_tampering_fails_closed_on_reload() {
        let (store, path) = store().await;
        let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);
        assert!(store
            .insert(
                execution(
                    "tampered-provenance",
                    json!({"session_id": "test-session"}),
                    finding(),
                ),
                &principal
            )
            .await
            .unwrap());

        sqlx::query("UPDATE engineering_provenance_nodes SET content = ? WHERE object_id = ?")
            .bind(b"tampered bytes".as_slice())
            .bind("tampered-provenance")
            .execute(store.storage.pool())
            .await
            .unwrap();

        let result = store
            .load_for_role("WI-TEST", AuthorRole::Implementer, &principal)
            .await;
        assert!(result.is_err(), "tampered provenance must never reload");
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("PROVENANCE_DIGEST_MISMATCH"));

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn supersession_and_reverse_link_commit_atomically() {
        let (store, path) = store().await;
        let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);
        assert!(store
            .insert(
                execution("supersession-old", json!({}), finding()),
                &principal
            )
            .await
            .unwrap());

        let mut successor = execution("supersession-new", json!({}), finding());
        successor.supersedes = Some("supersession-old".into());
        assert!(store.insert(successor, &principal).await.unwrap());

        let old_status: String = sqlx::query_scalar(
            "SELECT status FROM engineering_memories WHERE memory_id = 'supersession-old'",
        )
        .fetch_one(store.storage.pool())
        .await
        .unwrap();
        let successor_link: String = sqlx::query_scalar(
            "SELECT memory_id FROM engineering_memories
             WHERE work_item_id = 'WI-TEST' AND supersedes = 'supersession-old'",
        )
        .fetch_one(store.storage.pool())
        .await
        .unwrap();
        assert_eq!(old_status, "superseded");
        assert_eq!(successor_link, "supersession-new");

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn b07_provenance_node_id_rebinding_conflicts_without_partial_write() {
        let (store, path) = store().await;
        let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);

        let mut first = elevated_provenance_memory(
            "b07-rebind-first",
            EvidenceTrustClass::Authenticated,
            AuthorRole::Implementer,
        );
        let mut first_node: ProvenanceNode =
            serde_json::from_value(first.metadata.get("provenance_node").unwrap().clone()).unwrap();
        first_node.provenance_node_id = "b07-shared-node-id".into();
        let first_digest = first_node.canonical_digest().unwrap();
        first.metadata["provenance_node"] = serde_json::to_value(&first_node).unwrap();
        first.metadata["provenance_node_digest"] = Value::String(first_digest);
        assert!(store.insert(first, &principal).await.unwrap());

        let mut second = elevated_provenance_memory(
            "b07-rebind-second",
            EvidenceTrustClass::Authenticated,
            AuthorRole::Implementer,
        );
        let mut second_node: ProvenanceNode =
            serde_json::from_value(second.metadata.get("provenance_node").unwrap().clone())
                .unwrap();
        second_node.provenance_node_id = "b07-shared-node-id".into();
        let second_digest = second_node.canonical_digest().unwrap();
        second.metadata["provenance_node"] = serde_json::to_value(&second_node).unwrap();
        second.metadata["provenance_node_digest"] = Value::String(second_digest);

        let result = store.insert(second, &principal).await;
        assert!(result.is_err(), "one provenance node ID cannot be rebound");
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM engineering_memories WHERE memory_id LIKE 'b07-rebind-%'",
        )
        .fetch_one(store.storage.pool())
        .await
        .unwrap();
        assert_eq!(
            count, 1,
            "conflicting provenance write must roll back atomically"
        );

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn duplicate_hash_is_scoped_to_work_item() {
        let (store, path) = store().await;

        let mut first = execution("one", json!({}), finding());
        first.work_item_id = "WI-A".into();

        let mut second = first.clone();
        second.memory_id = "two".into();
        second.work_item_id = "WI-B".into();

        assert!(store
            .insert(
                first,
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap());
        assert!(store
            .insert(
                second,
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap());

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn load_for_role_rejects_records_from_sessions_outside_verified_scope() {
        let (store, path) = store().await;
        let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);
        let memory = execution(
            "out-of-scope-session",
            json!({"session_id": "unauthorized-session"}),
            finding(),
        );
        assert!(store.insert(memory, &principal).await.unwrap());
        let loaded = store
            .load_for_role("WI-TEST", AuthorRole::Implementer, &principal)
            .await
            .unwrap();
        assert!(
            loaded.is_empty(),
            "session-scoped records must not escape the verified session set"
        );
        drop(store);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn load_for_role_rejects_missing_null_empty_and_non_string_sessions() {
        for (index, metadata) in [
            json!({}),
            json!({"session_id": null}),
            json!({"session_id": ""}),
            json!({"session_id": 42}),
        ]
        .into_iter()
        .enumerate()
        {
            let (store, path) = store().await;
            let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);
            let memory = execution(&format!("malformed-session-{index}"), metadata, finding());
            store.insert(memory, &principal).await.unwrap();

            let error = store
                .load_for_role("WI-TEST", AuthorRole::Implementer, &principal)
                .await
                .expect_err("malformed session metadata must fail closed");
            assert!(matches!(
                error,
                AdapterError::Storage(message) if message == "CAPABILITY_SESSION_DENIED"
            ));
            drop(store);
            let _ = fs::remove_file(path);
        }
    }

    #[tokio::test]
    async fn missing_or_unverified_principal_fails_closed_and_scope_is_required() {
        let (store, path) = store().await;

        let principal = StructuredPrincipal::test_unverified(AuthorRole::Reviewer);
        assert!(store
            .load_for_role("WI-TEST", AuthorRole::Reviewer, &principal)
            .await
            .is_err());

        assert!(store
            .load_for_role(
                "",
                AuthorRole::Reviewer,
                &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
            )
            .await
            .is_err());

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn structured_read_rejects_work_item_outside_verified_capability_scope() {
        let (store, path) = store().await;
        let error = store
            .load_for_role(
                "WI-OTHER",
                AuthorRole::Implementer,
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .expect_err("mismatched work-item scope must fail closed");
        assert!(error.to_string().contains("CAPABILITY_SCOPE_DENIED"));
        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn expired_structured_principal_is_rejected_at_insert() {
        let (store, path) = store().await;
        let error = store
            .insert(
                execution("expired-principal", json!({}), finding()),
                &StructuredPrincipal::test_expired(AuthorRole::Implementer),
            )
            .await
            .expect_err("expired principal must fail closed");
        assert!(error.to_string().contains("ROLE_ISOLATION_VIOLATION"));
        drop(store);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn expired_provenance_attestation_is_rejected_at_insert() {
        let (store, path) = store().await;
        let memory = elevated_provenance_memory(
            "expired-provenance-attestation",
            EvidenceTrustClass::IndependentlyVerified,
            AuthorRole::Implementer,
        );
        let node: ProvenanceNode =
            serde_json::from_value(memory.metadata["provenance_node"].clone()).unwrap();
        let node_digest = node.canonical_digest().unwrap();

        let attestor_signer = SigningKey::from_bytes(&[51u8; 32]);
        let bootstrap = SigningKey::from_bytes(&[52u8; 32]);
        let mut root = crate::so_mcp_authority::TrustRoot {
            schema_version: "trust-root-registry/v1".into(),
            root_version: 1,
            previous_root_digest: None,
            digest_algorithm: "SHA-256".into(),
            digest: String::new(),
            issuers: vec!["ma-test-issuer".into()],
            keys: vec![crate::so_mcp_authority::TrustedKey {
                issuer: "ma-test-issuer".into(),
                key_id: "attestor-key".into(),
                public_key: URL_SAFE_NO_PAD.encode(attestor_signer.verifying_key().to_bytes()),
                purposes: vec!["provenance-attestation".into()],
                valid_from: 1,
                valid_until: None,
                revoked_at: None,
                compromised_from: None,
            }],
            revoked_receipts: std::collections::BTreeSet::new(),
            revocations: Vec::new(),
            eligible_signers: vec![
                "custodian-a".into(),
                "custodian-b".into(),
                "custodian-c".into(),
            ],
            quorum_threshold: 2,
            total_eligible_signers: 3,
            policy_id: "trust-root-policy/v1".into(),
        };
        let mut root_payload = serde_json::to_value(&root).unwrap();
        root_payload.as_object_mut().unwrap().remove("digest");
        let root_bytes = serde_jcs::to_vec(&root_payload).unwrap();
        root.digest = URL_SAFE_NO_PAD.encode(Sha256::digest(&root_bytes));
        let bootstrap_signature = crate::so_mcp_authority::BootstrapSignature {
            key_id: "test-bootstrap".into(),
            signature: URL_SAFE_NO_PAD.encode(bootstrap.sign(&root_bytes).to_bytes()),
        };
        let root = crate::so_mcp_authority::bootstrap_trust_root(
            root,
            "test-bootstrap",
            &bootstrap.verifying_key().to_bytes(),
            &bootstrap_signature,
        )
        .unwrap();

        let claims = json!({
            "provenance_node_id": node.provenance_node_id,
            "object_id": node.object_id,
            "content_digest": node.content_digest.value,
            "provenance_node_digest": node_digest,
            "evidence_trust_class": "independently_verified",
            "producer_identity": node.producer_identity,
            "producer_role": node.producer_role
        });
        let verified_at = chrono::Utc::now().timestamp();
        let expires_at = verified_at + 60;
        let mut envelope = crate::so_mcp_authority::PurposeEnvelope {
            schema_version: "ma-purpose-envelope/v1".into(),
            signature_domain: "MA-PURPOSE-ENVELOPE-V1".into(),
            issuer: "ma-test-issuer".into(),
            signer_identity: "independent-attestor".into(),
            key_id: "attestor-key".into(),
            trust_root_version: 1,
            signature_algorithm: "Ed25519".into(),
            signature_purpose: "provenance-attestation".into(),
            issued_at: verified_at - 10,
            expires_at,
            audience: "ma.memory-adapter".into(),
            claims,
            signature: String::new(),
        };
        let mut unsigned = serde_json::to_value(&envelope).unwrap();
        unsigned.as_object_mut().unwrap().remove("signature");
        envelope.signature = URL_SAFE_NO_PAD.encode(
            attestor_signer
                .sign(&serde_jcs::to_vec(&unsigned).unwrap())
                .to_bytes(),
        );
        let verified = crate::so_mcp_authority::verify_purpose_envelope_at(
            &root,
            envelope,
            "provenance-attestation",
            "ma.memory-adapter",
            verified_at,
        )
        .unwrap();
        assert!(verified.verified_at() < verified.expires_at());

        let error = store
            .insert_inner_at(
                memory,
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
                Some(&verified),
                expires_at,
            )
            .await
            .expect_err("expired attestation must fail closed");
        assert!(error
            .to_string()
            .contains("PROVENANCE_TRUST_ATTESTATION_EXPIRED"));
        drop(store);
        let _ = fs::remove_file(path);
    }
}
