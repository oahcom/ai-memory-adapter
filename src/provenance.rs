//! Canonical, recursively verified provenance and confidentiality metadata.
//! Security-sensitive callers must resolve this graph before exposing an object.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfidentialityLevel {
    Public,
    Internal,
    Confidential,
    Restricted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfidentialityLabel {
    pub level: ConfidentialityLevel,
    pub permitted_principals: BTreeSet<String>,
    pub permitted_purposes: BTreeSet<String>,
    pub permitted_audiences: BTreeSet<String>,
}

impl ConfidentialityLabel {
    pub fn public() -> Self {
        Self {
            level: ConfidentialityLevel::Public,
            permitted_principals: BTreeSet::new(),
            permitted_purposes: BTreeSet::new(),
            permitted_audiences: BTreeSet::new(),
        }
    }
    pub fn permits(&self, principal: &str, purpose: &str, audience: &str) -> bool {
        self.level == ConfidentialityLevel::Public
            || (self.permitted_principals.contains(principal)
                && self.permitted_purposes.contains(purpose)
                && self.permitted_audiences.contains(audience))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceTrustClass {
    Untrusted,
    Observed,
    Authenticated,
    IndependentlyVerified,
    Frozen,
}

impl EvidenceTrustClass {
    fn assurance_rank(self) -> u8 {
        match self {
            Self::Untrusted => 0,
            Self::Observed => 1,
            Self::Authenticated => 2,
            Self::IndependentlyVerified => 3,
            Self::Frozen => 4,
        }
    }

    /// Derivatives can never claim a higher trust class than their least-trusted ancestor.
    pub fn inherited_with(self, ancestor: Self) -> Self {
        if self.assurance_rank() <= ancestor.assurance_rank() {
            self
        } else {
            ancestor
        }
    }

    pub fn permits_reviewer_evidence(self) -> bool {
        matches!(
            self,
            Self::Authenticated | Self::IndependentlyVerified | Self::Frozen
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentDigest {
    pub algorithm: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorshipEvent {
    pub event_id: String,
    pub principal: String,
    pub role: String,
    pub occurred_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvenanceNode {
    pub provenance_node_id: String,
    pub object_id: String,
    pub content_digest: ContentDigest,
    pub producer_identity: String,
    pub producer_role: String,
    pub created_at: String,
    pub transformation_id: String,
    pub transformation_version: String,
    pub source_node_ids: Vec<String>,
    /// Expected canonical metadata digest for every source node, keyed by source ID.
    pub source_node_digests: BTreeMap<String, String>,
    pub authorship_events: Vec<AuthorshipEvent>,
    pub signature_or_attestation_refs: Vec<String>,
    pub confidentiality_labels: Vec<ConfidentialityLabel>,
    pub evidence_trust_class: EvidenceTrustClass,
}

impl ProvenanceNode {
    pub fn canonical_digest(&self) -> Result<String, ProvenanceError> {
        let bytes = serde_jcs::to_vec(self).map_err(|_| ProvenanceError::Canonicalization)?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }
    pub fn verify_content(&self, content: &[u8]) -> Result<(), ProvenanceError> {
        if self.content_digest.algorithm != "SHA-256"
            || hex::encode(Sha256::digest(content)) != self.content_digest.value
        {
            return Err(ProvenanceError::DigestMismatch);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveProvenance {
    pub node_ids: BTreeSet<String>,
    pub canonical_node_digests: BTreeMap<String, String>,
    pub evidence_trust_class: EvidenceTrustClass,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveConfidentiality {
    pub labels: Vec<ConfidentialityLabel>,
    pub level: ConfidentialityLevel,
}
impl EffectiveConfidentiality {
    pub fn permits(&self, principal: &str, purpose: &str, audience: &str) -> bool {
        !self.labels.is_empty()
            && self
                .labels
                .iter()
                .all(|label| label.permits(principal, purpose, audience))
    }
}

#[derive(Debug, Clone, Default)]
pub struct TransformationRegistry {
    entries: BTreeSet<(String, String)>,
}
impl TransformationRegistry {
    pub fn register(
        &mut self,
        id: impl Into<String>,
        version: impl Into<String>,
    ) -> Result<(), ProvenanceError> {
        let key = (id.into(), version.into());
        if key.0.trim().is_empty() || key.1.trim().is_empty() || !self.entries.insert(key) {
            return Err(ProvenanceError::UnknownTransformation);
        }
        Ok(())
    }
    pub fn contains(&self, id: &str, version: &str) -> bool {
        self.entries.contains(&(id.to_owned(), version.to_owned()))
    }
    pub fn standard() -> Result<Self, ProvenanceError> {
        let mut registry = Self::default();
        for (id, version) in [
            ("source", "1"),
            ("summary", "1"),
            ("paraphrase", "1"),
            ("translation", "1"),
            ("embedding", "1"),
            ("chunk", "1"),
            ("index", "1"),
            ("attempt-record", "1"),
            ("candidate-artifact", "1"),
        ] {
            registry.register(id, version)?;
        }
        Ok(registry)
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ProvenanceError {
    #[error("canonical provenance serialization failed")]
    Canonicalization,
    #[error("content digest mismatch")]
    DigestMismatch,
    #[error("missing provenance node or source")]
    MissingNode,
    #[error("provenance graph contains a cycle")]
    Cycle,
    #[error("provenance node identity conflicts with existing metadata")]
    IdentityConflict,
    #[error("provenance transformation is not registered")]
    UnknownTransformation,
    #[error("provenance node is incomplete or invalid")]
    InvalidNode,
    #[error("confidentiality policy denied access")]
    ConfidentialityDenied,
}

/// Exact B07 key: distinct node IDs with equal content remain distinct assertions.
#[derive(Debug, Clone, Default)]
pub struct ProvenanceGraph {
    nodes: BTreeMap<(String, String), ProvenanceNode>,
    id_to_digest: BTreeMap<String, String>,
}
impl ProvenanceGraph {
    pub fn insert(&mut self, node: ProvenanceNode) -> Result<(), ProvenanceError> {
        if node.provenance_node_id.trim().is_empty()
            || node.object_id.trim().is_empty()
            || node.producer_identity.trim().is_empty()
            || node.producer_role.trim().is_empty()
            || node.created_at.trim().is_empty()
            || node.content_digest.algorithm != "SHA-256"
            || node.content_digest.value.len() != 64
            || node.transformation_id.trim().is_empty()
            || node.transformation_version.trim().is_empty()
        {
            return Err(ProvenanceError::InvalidNode);
        }
        if let Some(existing) = self.id_to_digest.get(&node.provenance_node_id) {
            if existing != &node.content_digest.value {
                return Err(ProvenanceError::IdentityConflict);
            }
        }
        let key = (
            node.provenance_node_id.clone(),
            node.content_digest.value.clone(),
        );
        if let Some(existing) = self.nodes.get(&key) {
            if existing != &node {
                return Err(ProvenanceError::IdentityConflict);
            }
            return Ok(());
        }
        self.id_to_digest.insert(
            node.provenance_node_id.clone(),
            node.content_digest.value.clone(),
        );
        self.nodes.insert(key, node);
        Ok(())
    }
    pub fn effective_confidentiality(
        &self,
        id: &str,
        registry: &TransformationRegistry,
    ) -> Result<EffectiveConfidentiality, ProvenanceError> {
        let mut visited = BTreeSet::new();
        let mut active = BTreeSet::new();
        let mut labels = Vec::new();
        self.walk(id, registry, &mut visited, &mut active, &mut |node| {
            labels.extend(node.confidentiality_labels.clone());
            Ok(())
        })?;
        let level = labels
            .iter()
            .map(|label| label.level)
            .max()
            .unwrap_or(ConfidentialityLevel::Restricted);
        Ok(EffectiveConfidentiality { labels, level })
    }
    pub fn effective_provenance(
        &self,
        id: &str,
        registry: &TransformationRegistry,
    ) -> Result<EffectiveProvenance, ProvenanceError> {
        let mut visited = BTreeSet::new();
        let mut active = BTreeSet::new();
        let mut digests = BTreeMap::new();
        let mut trust = EvidenceTrustClass::Frozen;
        self.walk(id, registry, &mut visited, &mut active, &mut |node| {
            digests.insert(node.provenance_node_id.clone(), node.canonical_digest()?);
            trust = trust.inherited_with(node.evidence_trust_class);
            Ok(())
        })?;
        let node_ids = digests.keys().cloned().collect();
        Ok(EffectiveProvenance {
            node_ids,
            canonical_node_digests: digests,
            evidence_trust_class: trust,
        })
    }
    fn walk<F>(
        &self,
        id: &str,
        registry: &TransformationRegistry,
        visited: &mut BTreeSet<String>,
        active: &mut BTreeSet<String>,
        f: &mut F,
    ) -> Result<(), ProvenanceError>
    where
        F: FnMut(&ProvenanceNode) -> Result<(), ProvenanceError>,
    {
        if visited.contains(id) {
            return Ok(());
        }
        if !active.insert(id.to_owned()) {
            return Err(ProvenanceError::Cycle);
        }
        let digest = self
            .id_to_digest
            .get(id)
            .ok_or(ProvenanceError::MissingNode)?;
        let node = self
            .nodes
            .get(&(id.to_owned(), digest.clone()))
            .ok_or(ProvenanceError::MissingNode)?;
        if !registry.contains(&node.transformation_id, &node.transformation_version) {
            return Err(ProvenanceError::UnknownTransformation);
        }
        let parent_ids: BTreeSet<_> = node.source_node_ids.iter().collect();
        if parent_ids.len() != node.source_node_ids.len()
            || node.source_node_digests.len() != node.source_node_ids.len()
            || node
                .source_node_digests
                .keys()
                .any(|id| !parent_ids.contains(id))
        {
            return Err(ProvenanceError::InvalidNode);
        }
        for parent in &node.source_node_ids {
            let expected_digest = node
                .source_node_digests
                .get(parent)
                .ok_or(ProvenanceError::InvalidNode)?;
            // Recurse before comparing the pin so missing parents and cycles retain
            // their precise fail-closed classifications.
            self.walk(parent, registry, visited, active, f)?;
            let parent_node = self.node(parent)?;
            if &parent_node.canonical_digest()? != expected_digest {
                return Err(ProvenanceError::DigestMismatch);
            }
        }
        active.remove(id);
        visited.insert(id.to_owned());
        f(node)
    }
    pub fn verify_object(
        &self,
        id: &str,
        content: &[u8],
        registry: &TransformationRegistry,
    ) -> Result<(EffectiveConfidentiality, EffectiveProvenance), ProvenanceError> {
        let node = self.node(id)?;
        if !node.source_node_ids.is_empty() {
            // A leaf byte slice cannot prove the bytes of its ancestors.
            return Err(ProvenanceError::MissingNode);
        }
        self.verify_object_with_contents(
            id,
            &BTreeMap::from([(id.to_owned(), content.to_vec())]),
            registry,
        )
    }

    /// Verify bytes for the leaf AND every transitive ancestor. Missing bytes fail closed.
    pub fn verify_object_with_contents(
        &self,
        id: &str,
        contents: &BTreeMap<String, Vec<u8>>,
        registry: &TransformationRegistry,
    ) -> Result<(EffectiveConfidentiality, EffectiveProvenance), ProvenanceError> {
        let mut visited = BTreeSet::new();
        let mut active = BTreeSet::new();
        self.walk(id, registry, &mut visited, &mut active, &mut |node| {
            let bytes = contents
                .get(&node.provenance_node_id)
                .ok_or(ProvenanceError::MissingNode)?;
            node.verify_content(bytes)?;
            Ok(())
        })?;
        Ok((
            self.effective_confidentiality(id, registry)?,
            self.effective_provenance(id, registry)?,
        ))
    }

    fn node(&self, id: &str) -> Result<&ProvenanceNode, ProvenanceError> {
        let digest = self
            .id_to_digest
            .get(id)
            .ok_or(ProvenanceError::MissingNode)?;
        self.nodes
            .get(&(id.to_owned(), digest.clone()))
            .ok_or(ProvenanceError::MissingNode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node(id: &str, parents: Vec<String>, level: ConfidentialityLevel) -> ProvenanceNode {
        ProvenanceNode {
            provenance_node_id: id.into(),
            object_id: id.into(),
            content_digest: ContentDigest {
                algorithm: "SHA-256".into(),
                value: hex::encode(Sha256::digest(id.as_bytes())),
            },
            producer_identity: "principal".into(),
            producer_role: "Worker".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            transformation_id: "source".into(),
            transformation_version: "1".into(),
            source_node_digests: BTreeMap::new(),
            source_node_ids: parents,
            authorship_events: vec![],
            signature_or_attestation_refs: vec![],
            confidentiality_labels: vec![ConfidentialityLabel {
                level,
                permitted_principals: BTreeSet::new(),
                permitted_purposes: BTreeSet::new(),
                permitted_audiences: BTreeSet::new(),
            }],
            evidence_trust_class: EvidenceTrustClass::Observed,
        }
    }
    #[test]
    fn recursive_confidentiality_is_inherited() {
        let mut graph = ProvenanceGraph::default();
        let parent = node("a", vec![], ConfidentialityLevel::Restricted);
        let parent_digest = parent.canonical_digest().unwrap();
        graph.insert(parent).unwrap();
        let mut child = node("b", vec!["a".into()], ConfidentialityLevel::Public);
        child.source_node_digests.insert("a".into(), parent_digest);
        graph.insert(child).unwrap();
        let mut r = TransformationRegistry::default();
        r.register("source", "1").unwrap();
        assert_eq!(
            graph.effective_confidentiality("b", &r).unwrap().level,
            ConfidentialityLevel::Restricted
        );
    }
    #[test]
    fn substituted_ancestor_metadata_is_rejected_even_when_child_is_unchanged() {
        let original = node("ancestor", vec![], ConfidentialityLevel::Restricted);
        let expected = original.canonical_digest().unwrap();
        let mut child = node(
            "child",
            vec!["ancestor".into()],
            ConfidentialityLevel::Public,
        );
        child
            .source_node_digests
            .insert("ancestor".into(), expected);
        let mut substituted = original;
        substituted.producer_identity = "attacker-substituted".into();
        // Content digest stays identical; the ancestor's stored canonical digest is recomputed.
        let mut graph = ProvenanceGraph::default();
        graph.insert(substituted).unwrap();
        graph.insert(child).unwrap();
        let mut registry = TransformationRegistry::default();
        registry.register("source", "1").unwrap();
        assert_eq!(
            graph.effective_provenance("child", &registry),
            Err(ProvenanceError::DigestMismatch)
        );
    }

    #[test]
    fn five_trust_classes_inherit_the_least_assured_ancestor() {
        let classes = [
            EvidenceTrustClass::Untrusted,
            EvidenceTrustClass::Observed,
            EvidenceTrustClass::Authenticated,
            EvidenceTrustClass::IndependentlyVerified,
            EvidenceTrustClass::Frozen,
        ];
        for (index, class) in classes.iter().enumerate() {
            assert_eq!(class.inherited_with(*class), *class);
            for ancestor in classes.iter().take(index + 1) {
                assert_eq!(class.inherited_with(*ancestor), *ancestor);
            }
        }
        assert!(!EvidenceTrustClass::Untrusted.permits_reviewer_evidence());
        assert!(!EvidenceTrustClass::Observed.permits_reviewer_evidence());
        assert!(EvidenceTrustClass::Authenticated.permits_reviewer_evidence());
        assert!(EvidenceTrustClass::IndependentlyVerified.permits_reviewer_evidence());
        assert!(EvidenceTrustClass::Frozen.permits_reviewer_evidence());
    }

    #[test]
    fn id_digest_collision_fails_closed() {
        let mut graph = ProvenanceGraph::default();
        graph
            .insert(node("a", vec![], ConfidentialityLevel::Public))
            .unwrap();
        let mut changed = node("a", vec![], ConfidentialityLevel::Public);
        changed.content_digest.value = "0".repeat(64);
        assert_eq!(
            graph.insert(changed),
            Err(ProvenanceError::IdentityConflict)
        );
    }
    #[test]
    fn ancestor_content_is_required_and_verified() {
        let mut graph = ProvenanceGraph::default();
        let parent = node("parent", vec![], ConfidentialityLevel::Public);
        let mut child = node("child", vec!["parent".into()], ConfidentialityLevel::Public);
        child.content_digest.value = hex::encode(Sha256::digest(b"child bytes"));
        child
            .source_node_digests
            .insert("parent".into(), parent.canonical_digest().unwrap());
        graph.insert(parent.clone()).unwrap();
        graph.insert(child).unwrap();
        let mut registry = TransformationRegistry::default();
        registry.register("source", "1").unwrap();
        let leaf = BTreeMap::from([("child".to_owned(), b"child bytes".to_vec())]);
        assert_eq!(
            graph.verify_object_with_contents("child", &leaf, &registry),
            Err(ProvenanceError::MissingNode)
        );
        let complete = BTreeMap::from([
            ("child".to_owned(), b"child bytes".to_vec()),
            ("parent".to_owned(), b"tampered parent".to_vec()),
        ]);
        assert_eq!(
            graph.verify_object_with_contents("child", &complete, &registry),
            Err(ProvenanceError::DigestMismatch)
        );
    }

    #[test]
    fn cycles_fail_closed() {
        let mut graph = ProvenanceGraph::default();
        let mut a = node("a", vec!["b".into()], ConfidentialityLevel::Public);
        a.source_node_digests.insert("b".into(), "0".repeat(64));
        let mut b = node("b", vec!["a".into()], ConfidentialityLevel::Public);
        b.source_node_digests.insert("a".into(), "0".repeat(64));
        graph.insert(a).unwrap();
        graph.insert(b).unwrap();
        let mut r = TransformationRegistry::default();
        r.register("source", "1").unwrap();
        assert_eq!(
            graph.effective_provenance("a", &r),
            Err(ProvenanceError::Cycle)
        );
    }

    #[test]
    fn empty_confidentiality_labels_fail_closed() {
        let effective = EffectiveConfidentiality {
            labels: Vec::new(),
            level: ConfidentialityLevel::Restricted,
        };

        assert_eq!(effective.level, ConfidentialityLevel::Restricted);
        assert!(!effective.permits("principal", "retrieve", "reviewer"));
    }

    #[test]
    fn inherited_empty_confidentiality_labels_fail_closed() {
        let mut graph = ProvenanceGraph::default();

        let mut parent = node("parent", vec![], ConfidentialityLevel::Public);
        parent.confidentiality_labels.clear();
        let parent_digest = parent.canonical_digest().unwrap();
        graph.insert(parent).unwrap();

        let mut child = node("child", vec!["parent".into()], ConfidentialityLevel::Public);
        child.confidentiality_labels.clear();
        child
            .source_node_digests
            .insert("parent".into(), parent_digest);
        graph.insert(child).unwrap();

        let mut registry = TransformationRegistry::default();
        registry.register("source", "1").unwrap();

        let effective = graph.effective_confidentiality("child", &registry).unwrap();

        assert!(effective.labels.is_empty());
        assert_eq!(effective.level, ConfidentialityLevel::Restricted);
        assert!(!effective.permits("principal", "retrieve", "reviewer"));
    }
}
