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
mod tests_a;
#[cfg(test)]
mod tests_b;
