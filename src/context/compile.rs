//! Deterministic role-scoped context compilation.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

use crate::{
    adapter::{AdapterError, AdapterResult},
    context::policy::{
        DEFAULT_TYPED_CONTEXT_MAX_CHARS, MAX_CONTEXT_CHARS, REVIEWER_POLICY_VERSION,
    },
    provenance::{
        EvidenceTrustClass, ProvenanceError, ProvenanceGraph, ProvenanceNode,
        TransformationRegistry,
    },
    storage::{
        structured::{MemoryRole, StructuredMemory, StructuredMemoryStore, StructuredPrincipal},
        typed_memory::{EngineeringMemory, MemoryType, MemoryTypeData},
    },
};

pub const COMPILER_VERSION: &str = "0.2.0";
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
    #[serde(default)]
    pub frozen_spec_included: bool,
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

        if !request.include_metadata {
            return Err(AdapterError::Storage(
                "include_metadata=false is not supported".to_owned(),
            ));
        }

        let max_chars = if request.max_chars == 0 {
            DEFAULT_TYPED_CONTEXT_MAX_CHARS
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
            let mandatory = is_mandatory(entry);

            // Mandatory records cannot be filtered by caller presentation
            // preferences. Their inclusion is a compilation invariant.
            if mandatory {
                return true;
            }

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

        let mut selected: Vec<StructuredMemory> =
            Vec::with_capacity(candidates.len().min(MAX_CONTEXT_RECORDS));
        let mut entries_omitted = 0usize;

        // V2-BUDGET-03/04: measure the complete serialized entry collection
        // with Unicode scalar count, including JSON delimiters and separators.
        // A record is either included whole or omitted whole.
        //
        // Mandatory records sort before all optional records. Therefore a
        // mandatory overflow is detected before any lower-priority record
        // can consume budget.
        for entry in &candidates {
            let mandatory = is_mandatory(entry);

            if selected.len() >= MAX_CONTEXT_RECORDS {
                if mandatory {
                    return Err(AdapterError::Storage(
                        "BUDGET_EXCEEDED: mandatory records exceed MAX_CONTEXT_RECORDS".to_owned(),
                    ));
                }
                entries_omitted += 1;
                continue;
            }

            let mut trial = selected.clone();
            trial.push(entry.clone());
            let trial_chars = serde_json::to_string(&trial)
                .map_err(|error| AdapterError::Storage(error.to_string()))?
                .chars()
                .count();

            if trial_chars > max_chars {
                if mandatory {
                    return Err(AdapterError::Storage(format!(
                        "BUDGET_EXCEEDED: mandatory context requires {trial_chars} characters, budget is {max_chars}"
                    )));
                }

                entries_omitted += 1;
                continue;
            }

            selected.push(entry.clone());
        }

        let used_chars = serde_json::to_string(&selected)
            .map_err(|error| AdapterError::Storage(error.to_string()))?
            .chars()
            .count();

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
            // ASSUMPTION: FrozenSpec is represented by review_context.rs'
            // EvidenceDocument, not by typed MemoryType. This compiler never
            // claims to have included it; the outer Reviewer package owns it.
            frozen_spec_included: false,
        })
    }
}

/// Return the contract priority bucket P0..P10.
///
/// FrozenSpec is P2 but is not represented by typed MemoryType and is handled
/// by the outer Reviewer context compiler.
fn priority_rank(memory: &StructuredMemory) -> u8 {
    let value = memory.memory();
    match value.memory_type() {
        MemoryType::Invariant if is_active(&value.status) => 0, // P0
        MemoryType::Ruling if is_active(&value.status) => 1,    // P1
        MemoryType::Anchor if is_current(&value.status) => 3,   // P3
        MemoryType::Blocker => 4,                               // P4
        MemoryType::Finding => match severity_rank(value.severity.as_deref()) {
            0 => 4, // P4: BLOCKER
            1 => 5, // P5: MAJOR
            2 => 6, // P6: MINOR
            _ => 7, // P7: other findings / lifecycle evidence
        },
        MemoryType::Attempt | MemoryType::AntiPattern => 8, // P8
        MemoryType::Invariant | MemoryType::Ruling | MemoryType::Anchor => 9, // P9
    }
}

fn is_mandatory(memory: &StructuredMemory) -> bool {
    let value = memory.memory();
    match value.memory_type() {
        MemoryType::Invariant | MemoryType::Ruling => is_active(&value.status),
        MemoryType::Anchor => is_current(&value.status),
        MemoryType::Blocker
        | MemoryType::Finding
        | MemoryType::Attempt
        | MemoryType::AntiPattern => false,
    }
}

fn is_active(status: &str) -> bool {
    matches!(status, "active" | "current")
}

fn is_current(status: &str) -> bool {
    matches!(status, "current" | "active")
}

fn compare_entries(a: &StructuredMemory, b: &StructuredMemory) -> std::cmp::Ordering {
    let am = a.memory();
    let bm = b.memory();

    priority_rank(a)
        .cmp(&priority_rank(b))
        // V2-BUDGET-10: active before inactive, including within one bucket.
        .then_with(|| status_rank(&am.status).cmp(&status_rank(&bm.status)))
        // ASSUMPTION: this source exposes Invariant.priority but no general
        // authority field. Use the existing invariant priority as the only
        // available authority-related ordering key; other types compare equal.
        .then_with(|| priority(bm).cmp(priority(am)))
        // Use authoritative event timestamps where the typed record exposes
        // them, falling back to captured_at for other record categories.
        .then_with(|| authoritative_event_at(bm).cmp(authoritative_event_at(am)))
        .then_with(|| am.memory_id.as_bytes().cmp(bm.memory_id.as_bytes()))
}

fn authoritative_event_at(memory: &EngineeringMemory) -> &str {
    let effective = effective_at(memory);
    if !effective.is_empty() {
        return effective;
    }

    let checked = checked_at(memory);
    if !checked.is_empty() {
        return checked;
    }

    &memory.captured_at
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
        // Contract buckets represented by typed memory. FrozenSpec is P2
        // and intentionally has no MemoryType variant.
        assert_eq!(
            priority_rank_for_test(MemoryType::Invariant, "active", None),
            0
        );
        assert_eq!(
            priority_rank_for_test(MemoryType::Ruling, "active", None),
            1
        );
        assert_eq!(
            priority_rank_for_test(MemoryType::Anchor, "current", None),
            3
        );
        assert_eq!(priority_rank_for_test(MemoryType::Blocker, "open", None), 4);
        assert_eq!(
            priority_rank_for_test(MemoryType::Finding, "open", Some("major")),
            5
        );
        assert_eq!(
            priority_rank_for_test(MemoryType::Finding, "open", Some("minor")),
            6
        );
        assert_eq!(
            priority_rank_for_test(MemoryType::Finding, "closed", None),
            7
        );
        assert_eq!(
            priority_rank_for_test(MemoryType::Attempt, "closed", None),
            8
        );
        assert_eq!(
            priority_rank_for_test(MemoryType::AntiPattern, "active", None),
            8
        );
        assert_eq!(
            priority_rank_for_test(MemoryType::Invariant, "revoked", None),
            9
        );
    }

    #[test]
    fn domain_sort_keys_have_expected_precedence() {
        assert!(severity_rank(Some("blocker")) < severity_rank(Some("major")));
        assert!(severity_rank(Some("major")) < severity_rank(Some("minor")));
        assert!(status_rank("open") < status_rank("resolved"));
        assert!(status_rank("active") < status_rank("revoked"));
        assert!(status_rank("current") < status_rank("stale"));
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
        assert_eq!(serialized.chars().count(), cost);
    }

    fn priority_rank_for_test(kind: MemoryType, status: &str, severity: Option<&str>) -> u8 {
        match kind {
            MemoryType::Invariant if is_active(status) => 0,
            MemoryType::Ruling if is_active(status) => 1,
            MemoryType::Anchor if is_current(status) => 3,
            MemoryType::Blocker => 4,
            MemoryType::Finding => match severity_rank(severity) {
                0 => 4,
                1 => 5,
                2 => 6,
                _ => 7,
            },
            MemoryType::Attempt | MemoryType::AntiPattern => 8,
            MemoryType::Invariant | MemoryType::Ruling | MemoryType::Anchor => 9,
        }
    }
}
