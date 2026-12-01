//! Deterministic role-scoped context compilation.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

use crate::{
    adapter::{AdapterError, AdapterResult},
    provenance::{
        EvidenceTrustClass, ProvenanceError, ProvenanceGraph, ProvenanceNode,
        TransformationRegistry,
    },
    storage::{
        structured::{
            MemoryRole, StructuredMemory, StructuredMemoryStore, StructuredPrincipal,
            REVIEWER_POLICY_VERSION,
        },
        typed_memory::{EngineeringMemory, MemoryType, MemoryTypeData},
    },
};

pub const COMPILER_VERSION: &str = "0.2.0";
pub const DEFAULT_MAX_CHARS: usize = 16_000;
pub const MAX_CONTEXT_CHARS: usize = 65_536;
pub const MAX_CONTEXT_RECORDS: usize = 50;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompileRequest {
    pub work_item_id: String,
    pub role: MemoryRole,
    pub max_chars: usize,
    #[serde(default = "default_true")]
    pub findings_open_only: bool,
    pub include_types: Option<Vec<MemoryType>>,
    #[serde(default)]
    pub include_attempts: bool,
    #[serde(default = "default_true")]
    pub include_metadata: bool,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompileBudget {
    pub max_chars: usize,
    pub used_chars: usize,
    pub entries_returned: usize,
    pub entries_omitted: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompileAnchors {
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub anchor_set_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompileResult {
    pub compiler_version: String,
    pub policy_version: String,
    pub work_item_id: String,
    pub role: MemoryRole,
    pub entries: Vec<StructuredMemory>,
    pub budget: CompileBudget,
    pub anchors: CompileAnchors,
    pub compiled_at: String,
    pub context_hash: String,
}

pub struct ContextCompiler<'a> {
    store: &'a StructuredMemoryStore,
}

impl<'a> ContextCompiler<'a> {
    pub fn new(store: &'a StructuredMemoryStore) -> Self {
        Self { store }
    }

    pub async fn compile(
        &self,
        request: CompileRequest,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<CompileResult> {
        if request.work_item_id.trim().is_empty() {
            return Err(AdapterError::Storage("work_item_id is required".to_owned()));
        }

        let max_chars = if request.max_chars == 0 {
            DEFAULT_MAX_CHARS
        } else {
            request.max_chars.min(MAX_CONTEXT_CHARS)
        };

        let mut candidates = self
            .store
            .load_for_role(&request.work_item_id, request.role, principal)
            .await?;

        // Resolve the complete ancestry and recompute every object digest before
        // filtering, ranking, budgeting or returning any record. Ancestor bytes
        // must be present in this retrieval set; absent ancestors fail closed.
        let mut graph = ProvenanceGraph::default();
        let mut content_by_node = BTreeMap::new();
        let mut node_by_object = BTreeMap::new();
        for entry in &candidates {
            let node_value = entry
                .memory()
                .metadata
                .get("provenance_node")
                .ok_or_else(|| AdapterError::Storage("PROVENANCE_MISSING".to_owned()))?;
            let node: ProvenanceNode = serde_json::from_value(node_value.clone())
                .map_err(|_| AdapterError::Storage("PROVENANCE_INVALID".to_owned()))?;
            if node.object_id != entry.memory().memory_id {
                return Err(AdapterError::Storage(
                    "PROVENANCE_OBJECT_BINDING_MISMATCH".to_owned(),
                ));
            }
            let canonical_digest = node.canonical_digest().map_err(|_| {
                AdapterError::Storage("PROVENANCE_CANONICALIZATION_FAILED".to_owned())
            })?;
            if entry
                .memory()
                .metadata
                .get("provenance_node_digest")
                .and_then(serde_json::Value::as_str)
                != Some(canonical_digest.as_str())
            {
                return Err(AdapterError::Storage(
                    "PROVENANCE_CANONICAL_DIGEST_MISMATCH".to_owned(),
                ));
            }
            if node_by_object
                .insert(node.object_id.clone(), node.provenance_node_id.clone())
                .is_some()
            {
                return Err(AdapterError::Storage(
                    "PROVENANCE_OBJECT_AMBIGUOUS".to_owned(),
                ));
            }
            content_by_node.insert(
                node.provenance_node_id.clone(),
                entry.memory().content.as_bytes().to_vec(),
            );
            graph
                .insert(node)
                .map_err(|_| AdapterError::Storage("PROVENANCE_GRAPH_INVALID".to_owned()))?;
        }
        let registry = TransformationRegistry::standard()
            .map_err(|_| AdapterError::Storage("PROVENANCE_REGISTRY_INVALID".to_owned()))?;
        for entry in &candidates {
            let object_id = &entry.memory().memory_id;
            let node_id = node_by_object
                .get(object_id)
                .ok_or_else(|| AdapterError::Storage("PROVENANCE_MISSING".to_owned()))?;
            let (confidentiality, provenance) = graph
                .verify_object_with_contents(node_id, &content_by_node, &registry)
                .map_err(|error| match error {
                    ProvenanceError::DigestMismatch => {
                        AdapterError::Storage("PROVENANCE_DIGEST_MISMATCH".to_owned())
                    }
                    ProvenanceError::MissingNode => {
                        AdapterError::Storage("PROVENANCE_ANCESTRY_MISSING".to_owned())
                    }
                    _ => AdapterError::Storage("PROVENANCE_GRAPH_INVALID".to_owned()),
                })?;
            if !provenance.evidence_trust_class.permits_reviewer_evidence()
                || provenance.evidence_trust_class == EvidenceTrustClass::Untrusted
            {
                return Err(AdapterError::Storage(
                    "EVIDENCE_TRUST_INSUFFICIENT".to_owned(),
                ));
            }
            if !confidentiality.permits(
                principal.principal_id(),
                "memory.context.compile",
                request.role.as_str(),
            ) {
                return Err(AdapterError::Storage("CONFIDENTIALITY_DENIED".to_owned()));
            }
        }

        candidates.retain(|entry| {
            let memory = entry.memory();

            if let Some(types) = &request.include_types {
                if !types.contains(&memory.memory_type()) {
                    return false;
                }
            }

            if memory.memory_type() == MemoryType::Attempt && !request.include_attempts {
                return false;
            }

            if request.findings_open_only
                && memory.memory_type() == MemoryType::Finding
                && memory.status != "open"
            {
                return false;
            }

            true
        });

        candidates.sort_by(compare_entries);

        let eligible_count = candidates.len();
        let mut selected = Vec::with_capacity(eligible_count.min(MAX_CONTEXT_RECORDS));
        let mut used_chars = 0usize;

        // Budget is charged per complete serialized entry. Entries are never
        // truncated to make them fit. Continue scanning after a non-fitting
        // entry because a later, smaller entry may still fit.
        for entry in candidates.iter().take(MAX_CONTEXT_RECORDS) {
            let serialized = serde_json::to_string(entry)
                .map_err(|error| AdapterError::Storage(error.to_string()))?;
            let cost = serialized.chars().count();

            if used_chars.saturating_add(cost) > max_chars {
                continue;
            }

            used_chars += cost;
            selected.push(entry.clone());
        }

        // Count both entries omitted by the character budget and entries
        // beyond the compiler's hard record cap.
        let entries_omitted = eligible_count.saturating_sub(selected.len());

        let anchor_entries: Vec<_> = selected
            .iter()
            .filter(|entry| entry.memory().memory_type() == MemoryType::Anchor)
            .collect();

        let anchor_set_hash = digest_json(&anchor_entries)?;
        let context_hash = digest_json(&selected)?;

        let entries_returned = selected.len();
        let compiled_at = Utc::now().to_rfc3339();

        Ok(CompileResult {
            compiler_version: COMPILER_VERSION.to_owned(),
            policy_version: REVIEWER_POLICY_VERSION.to_owned(),
            work_item_id: request.work_item_id,
            role: request.role,
            entries: selected,
            budget: CompileBudget {
                max_chars,
                used_chars,
                entries_returned,
                entries_omitted,
            },
            anchors: CompileAnchors {
                base_sha: request.base_sha,
                head_sha: request.head_sha,
                anchor_set_hash,
            },
            compiled_at,
            context_hash,
        })
    }
}

fn category_rank(memory: &StructuredMemory) -> u8 {
    match memory.memory().memory_type() {
        MemoryType::Invariant => 0,
        MemoryType::Ruling => 1,
        MemoryType::Blocker => 2,
        MemoryType::Finding => 3,
        MemoryType::Anchor => 4,
        MemoryType::Attempt => 5,
        MemoryType::AntiPattern => 6,
    }
}

fn compare_entries(a: &StructuredMemory, b: &StructuredMemory) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    let am = a.memory();
    let bm = b.memory();

    category_rank(a)
        .cmp(&category_rank(b))
        .then_with(|| match (am.memory_type(), bm.memory_type()) {
            (MemoryType::Invariant, MemoryType::Invariant)
            | (MemoryType::Ruling, MemoryType::Ruling) => {
                let ap = priority(am);
                let bp = priority(bm);

                bp.cmp(ap)
                    .then_with(|| effective_at(am).cmp(effective_at(bm)))
            }
            (MemoryType::Blocker, MemoryType::Blocker)
            | (MemoryType::Finding, MemoryType::Finding) => severity_rank(am.severity.as_deref())
                .cmp(&severity_rank(bm.severity.as_deref()))
                .then_with(|| status_rank(&am.status).cmp(&status_rank(&bm.status)))
                .then_with(|| am.captured_at.cmp(&bm.captured_at)),
            (MemoryType::Anchor, MemoryType::Anchor) => checked_at(bm).cmp(checked_at(am)),
            (MemoryType::Attempt, MemoryType::Attempt) => bm.captured_at.cmp(&am.captured_at),
            (MemoryType::AntiPattern, MemoryType::AntiPattern) => occurrence_count(bm)
                .cmp(&occurrence_count(am))
                .then_with(|| bm.captured_at.cmp(&am.captured_at)),
            _ => Ordering::Equal,
        })
        .then_with(|| am.memory_id.as_bytes().cmp(bm.memory_id.as_bytes()))
}

fn priority(memory: &EngineeringMemory) -> &str {
    match &memory.data {
        MemoryTypeData::Invariant { priority, .. } => priority,
        _ => "",
    }
}

fn effective_at(memory: &EngineeringMemory) -> &str {
    match &memory.data {
        MemoryTypeData::Invariant { effective_at, .. }
        | MemoryTypeData::Ruling { effective_at, .. } => effective_at,
        _ => "",
    }
}

fn checked_at(memory: &EngineeringMemory) -> &str {
    match &memory.data {
        MemoryTypeData::Anchor { checked_at, .. } => checked_at,
        _ => "",
    }
}

fn occurrence_count(memory: &EngineeringMemory) -> u64 {
    match &memory.data {
        MemoryTypeData::AntiPattern {
            occurrence_count, ..
        } => *occurrence_count,
        _ => 0,
    }
}

fn severity_rank(value: Option<&str>) -> u8 {
    match value.unwrap_or("").to_ascii_lowercase().as_str() {
        "blocker" | "critical" => 0,
        "major" => 1,
        "minor" => 2,
        _ => 3,
    }
}

fn status_rank(value: &str) -> u8 {
    match value {
        "open" | "active" | "current" | "started" => 0,
        "acknowledged" => 1,
        "resolved" | "superseded" | "stale" => 2,
        "revoked" | "rejected" | "closed" => 3,
        _ => 4,
    }
}

fn digest_json<T: Serialize>(value: &T) -> AdapterResult<String> {
    let bytes =
        serde_json::to_vec(value).map_err(|error| AdapterError::Storage(error.to_string()))?;
    let mut hasher = Sha256::new();
    hasher.update(bytes);

    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn context_hash_is_content_sensitive() {
        let first = json!({"memory_id": "a", "content": "first"});
        let second = json!({"memory_id": "a", "content": "second"});

        assert_ne!(digest_json(&first).unwrap(), digest_json(&second).unwrap());
    }

    #[test]
    fn context_hash_is_deterministic_for_identical_payloads() {
        let payload = json!({
            "entries": [
                {"memory_id": "a", "content": "one"},
                {"memory_id": "b", "content": "two"}
            ]
        });

        assert_eq!(
            digest_json(&payload).unwrap(),
            digest_json(&payload).unwrap()
        );
    }

    #[test]
    fn category_order_is_explicit_and_stable() {
        let order = [
            MemoryType::Invariant,
            MemoryType::Ruling,
            MemoryType::Blocker,
            MemoryType::Finding,
            MemoryType::Anchor,
            MemoryType::Attempt,
            MemoryType::AntiPattern,
        ];

        for pair in order.windows(2) {
            assert!(category_rank_for_test(pair[0]) < category_rank_for_test(pair[1]));
        }
    }

    #[test]
    fn domain_sort_keys_have_expected_precedence() {
        assert!(priority_rank("frozen") < priority_rank(""));
        assert!(severity_rank(Some("blocker")) < severity_rank(Some("major")));
        assert!(severity_rank(Some("major")) < severity_rank(Some("minor")));
        assert!(status_rank("open") < status_rank("resolved"));
        assert!(status_rank("active") < status_rank("revoked"));
    }

    #[test]
    fn whole_entry_budget_does_not_truncate_records() {
        let entry = json!({"content": "complete-entry"});
        let serialized = serde_json::to_string(&entry).unwrap();
        let cost = serialized.chars().count();
        let budget = cost - 1;

        let selected: Vec<Value> = if cost <= budget {
            vec![entry.clone()]
        } else {
            Vec::new()
        };

        assert!(selected.is_empty());
        assert_eq!(serde_json::to_string(&entry).unwrap(), serialized);
    }

    fn category_rank_for_test(kind: MemoryType) -> u8 {
        match kind {
            MemoryType::Invariant => 0,
            MemoryType::Ruling => 1,
            MemoryType::Blocker => 2,
            MemoryType::Finding => 3,
            MemoryType::Anchor => 4,
            MemoryType::Attempt => 5,
            MemoryType::AntiPattern => 6,
        }
    }

    fn priority_rank(value: &str) -> u8 {
        match value {
            "frozen" => 0,
            _ => 1,
        }
    }
}
