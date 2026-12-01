//! SO-MCP authority consumer. MA stores only locally verified receipts and
//! never creates leases, fencing tokens, reservations, or publication grants.
use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PublicationIntent {
    pub operation_id: String,
    pub idempotency_key: String,
    pub work_item_id: String,
    pub repository: String,
    pub base_sha: String,
    pub head_sha: String,
    pub tree_sha: String,
    pub candidate_id: String,
    pub lease_id: String,
    pub fencing_token: u64,
    pub principal_id: String,
    pub requested_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DualLeaseEvidence {
    pub primary_lease_id: String,
    pub primary_fencing_token: u64,
    pub secondary_lease_id: String,
    pub secondary_fencing_token: u64,
    pub satisfied_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuthorityClaims {
    pub schema_version: String,
    pub receipt_id: String,
    pub operation_id: String,
    pub work_item_id: String,
    pub repository: String,
    pub base_sha: String,
    pub head_sha: String,
    pub tree_sha: String,
    pub candidate_id: String,
    pub lease_id: String,
    pub fencing_token: u64,
    pub principal_id: String,
    pub grant_id: String,
    pub grant_epoch: u64,
    pub grant_receipt_digest: String,
    pub policy_version: String,
    pub reservation_id: String,
    pub reservation_version: u64,
    pub reservation_state: String,
    pub reservation_committed_at: i64,
    pub dispatch_started_at: Option<i64>,
    pub publication_status: String,
    pub operation_attribution_verified: bool,
    pub remote_ref_verified: bool,
    pub expected_old_sha_verified: bool,
    pub grant_state: String,
    pub pending_effective_at: Option<i64>,
    pub expires_at: i64,
    pub dual_lease: DualLeaseEvidence,
    pub issuer: String,
    pub issuer_key_id: String,
    pub trust_root_version: u64,
    pub audience: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SignatureEnvelope {
    pub schema_version: String,
    pub signature_domain: String,
    pub issuer: String,
    pub key_id: String,
    pub trust_root_version: u64,
    pub signature_algorithm: String,
    pub payload_digest: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SignedAuthorityReceipt {
    pub claims: AuthorityClaims,
    pub envelope: SignatureEnvelope,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TrustedKey {
    pub issuer: String,
    pub key_id: String,
    pub public_key: String,
    pub purposes: Vec<String>,
    pub valid_from: i64,
    pub valid_until: Option<i64>,
    pub revoked_at: Option<i64>,
    pub compromised_from: Option<i64>,
}

/// Latest TrustRoot checkpoint supplied by an independently authenticated source.
/// It must not be reconstructed from the SQLite database being checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustRootCheckpoint {
    pub root_version: u64,
    pub registry_digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RevocationRecord {
    pub revoked_identity: String,
    pub identity_type: String,
    pub revocation_event_id: String,
    pub revocation_authority: String,
    pub effective_time: i64,
    pub scope: Vec<String>,
    pub registry_version: u64,
    pub historical_signature_rule: String,
    pub reevaluation_requirements: Vec<String>,
    pub receipt_reference: String,
    pub compromise_effective_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TrustRoot {
    pub schema_version: String,
    pub root_version: u64,
    pub previous_root_digest: Option<String>,
    pub digest_algorithm: String,
    pub digest: String,
    pub issuers: Vec<String>,
    pub keys: Vec<TrustedKey>,
    pub revoked_receipts: BTreeSet<String>,
    pub revocations: Vec<RevocationRecord>,
    pub eligible_signers: Vec<String>,
    pub quorum_threshold: u8,
    pub total_eligible_signers: u8,
    pub policy_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub enum TrustRootProof {
    Bootstrap {
        pinned_key_id: String,
        pinned_public_key: String,
        signature: BootstrapSignature,
    },
    QuorumUpdate {
        authenticated_at: i64,
        signatures: Vec<TrustRootUpdateSignature>,
    },
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuthenticatedTrustRoot {
    root: TrustRoot,
    proof: TrustRootProof,
}

impl AuthenticatedTrustRoot {
    pub fn root(&self) -> &TrustRoot {
        &self.root
    }
    pub fn version(&self) -> u64 {
        self.root.root_version
    }
    pub fn digest(&self) -> &str {
        &self.root.digest
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BootstrapSignature {
    pub key_id: String,
    pub signature: String,
}

fn trust_root_payload(root: &TrustRoot) -> Result<serde_json::Value, AuthorityError> {
    let mut value = serde_json::to_value(root).map_err(|_| AuthorityError::InvalidReceipt)?;
    value
        .as_object_mut()
        .ok_or(AuthorityError::InvalidReceipt)?
        .remove("digest");
    Ok(value)
}

/// Installs version 1 only when authenticated by the independently pinned bootstrap key.
pub fn bootstrap_trust_root(
    root: TrustRoot,
    pinned_key_id: &str,
    pinned_public_key: &[u8; 32],
    bootstrap: &BootstrapSignature,
) -> Result<AuthenticatedTrustRoot, AuthorityError> {
    if root.schema_version != "trust-root-registry/v1"
        || root.root_version != 1
        || root.previous_root_digest.is_some()
        || root.digest_algorithm != "SHA-256"
        || root.policy_id != "trust-root-policy/v1"
        || root.issuers.is_empty()
        || root
            .keys
            .iter()
            .any(|key| !root.issuers.contains(&key.issuer))
        || root.quorum_threshold != 2
        || root.total_eligible_signers != 3
        || root.eligible_signers.len() != 3
        || root.eligible_signers.iter().collect::<HashSet<_>>().len() != 3
        || root.issuers.iter().collect::<HashSet<_>>().len() != root.issuers.len()
        || bootstrap.key_id != pinned_key_id
    {
        return Err(AuthorityError::InvalidReceipt);
    }
    let payload = serde_jcs::to_vec(&trust_root_payload(&root)?)
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    let expected_digest = URL_SAFE_NO_PAD.encode(Sha256::digest(&payload));
    if expected_digest != root.digest {
        return Err(AuthorityError::InvalidReceipt);
    }
    let key =
        VerifyingKey::from_bytes(pinned_public_key).map_err(|_| AuthorityError::InvalidReceipt)?;
    let signature_bytes = URL_SAFE_NO_PAD
        .decode(&bootstrap.signature)
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    let signature =
        Signature::from_slice(&signature_bytes).map_err(|_| AuthorityError::InvalidReceipt)?;
    key.verify(&payload, &signature)
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    Ok(AuthenticatedTrustRoot {
        root,
        proof: TrustRootProof::Bootstrap {
            pinned_key_id: pinned_key_id.to_owned(),
            pinned_public_key: URL_SAFE_NO_PAD.encode(pinned_public_key),
            signature: bootstrap.clone(),
        },
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TrustRootUpdateSignature {
    pub schema_version: String,
    pub signature_domain: String,
    pub root_version: u64,
    pub previous_root_digest: String,
    pub registry_digest: String,
    pub digest_algorithm: String,
    pub signature_algorithm: String,
    pub signer_identity: String,
    pub key_id: String,
    pub signing_authority: String,
    pub signature_purpose: String,
    pub signature: String,
}

fn trust_root_update_bytes(envelope: &TrustRootUpdateSignature) -> Result<Vec<u8>, AuthorityError> {
    let mut value = serde_json::to_value(envelope).map_err(|_| AuthorityError::InvalidReceipt)?;
    value
        .as_object_mut()
        .ok_or(AuthorityError::InvalidReceipt)?
        .remove("signature");
    serde_jcs::to_vec(&value).map_err(|_| AuthorityError::InvalidReceipt)
}

/// Applies a strictly chained registry update under the preceding root's 2-of-3 quorum.
pub fn apply_trust_root_update(
    current: &AuthenticatedTrustRoot,
    next: TrustRoot,
    signatures: &[TrustRootUpdateSignature],
    now: i64,
) -> Result<AuthenticatedTrustRoot, AuthorityError> {
    let previous = &current.root;
    if next.schema_version != "trust-root-registry/v1"
        || next.digest_algorithm != "SHA-256"
        || next.policy_id != "trust-root-policy/v1"
        || next.issuers.is_empty()
        || next
            .keys
            .iter()
            .any(|key| !next.issuers.contains(&key.issuer))
        || next.previous_root_digest.as_deref() != Some(previous.digest.as_str())
        || next.root_version
            != previous
                .root_version
                .checked_add(1)
                .ok_or(AuthorityError::InvalidReceipt)?
        || next.eligible_signers.len() != usize::from(next.total_eligible_signers)
        || next.quorum_threshold != 2
        || next.total_eligible_signers != 3
        || previous.quorum_threshold != 2
        || previous.total_eligible_signers != 3
        || signatures.len() < usize::from(previous.quorum_threshold)
        || next.eligible_signers.iter().collect::<HashSet<_>>().len() != next.eligible_signers.len()
        || next.issuers.iter().collect::<HashSet<_>>().len() != next.issuers.len()
    {
        return Err(AuthorityError::InvalidReceipt);
    }
    if !previous
        .revocations
        .iter()
        .all(|record| next.revocations.contains(record))
        || next.revocations.iter().any(|record| {
            !previous.revocations.contains(record) && record.registry_version != next.root_version
        })
        || !previous.revoked_receipts.is_subset(&next.revoked_receipts)
        || next
            .revocations
            .iter()
            .map(|record| &record.revocation_event_id)
            .collect::<HashSet<_>>()
            .len()
            != next.revocations.len()
        || next.revocations.iter().any(|record| {
            record.revoked_identity.trim().is_empty()
                || !matches!(record.identity_type.as_str(), "KEY" | "PRINCIPAL")
                || record.revocation_event_id.trim().is_empty()
                || record.revocation_authority.trim().is_empty()
                || record.scope.is_empty()
                || record.registry_version > next.root_version
                || !matches!(
                    record.historical_signature_rule.as_str(),
                    "ORDINARY" | "COMPROMISE"
                )
                || (record.historical_signature_rule == "COMPROMISE"
                    && record.compromise_effective_at.is_none())
                || (record.historical_signature_rule == "ORDINARY"
                    && record.compromise_effective_at.is_some())
                || record.receipt_reference.trim().is_empty()
        })
    {
        return Err(AuthorityError::InvalidReceipt);
    }
    let payload = serde_jcs::to_vec(&trust_root_payload(&next)?)
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(&payload));
    if digest != next.digest {
        return Err(AuthorityError::InvalidReceipt);
    }
    let mut signers = HashSet::new();
    let mut key_ids = HashSet::new();
    for envelope in signatures {
        if envelope.schema_version != "trust-root-registry-signature/v1"
            || envelope.signature_domain != "trust-root-registry/v1"
            || envelope.root_version != next.root_version
            || envelope.previous_root_digest != previous.digest
            || envelope.registry_digest != digest
            || envelope.digest_algorithm != "SHA-256"
            || envelope.signature_algorithm != "Ed25519"
            || envelope.signature_purpose != "TRUST_ROOT_REGISTRY_UPDATE"
            || envelope.signing_authority.trim().is_empty()
            || !previous
                .eligible_signers
                .contains(&envelope.signer_identity)
            || !signers.insert(envelope.signer_identity.clone())
            || !key_ids.insert(envelope.key_id.clone())
        {
            return Err(AuthorityError::InvalidReceipt);
        }
        let key = previous
            .keys
            .iter()
            .find(|key| key.issuer == envelope.signer_identity && key.key_id == envelope.key_id)
            .ok_or(AuthorityError::InvalidReceipt)?;
        if !key
            .purposes
            .iter()
            .any(|purpose| purpose == "TRUST_ROOT_REGISTRY_UPDATE")
            || now < key.valid_from
            || key.valid_until.is_some_and(|until| now >= until)
            || key.revoked_at.is_some_and(|at| now >= at)
            || key.compromised_from.is_some_and(|at| now >= at)
        {
            return Err(AuthorityError::InvalidReceipt);
        }
        let raw: [u8; 32] = URL_SAFE_NO_PAD
            .decode(&key.public_key)
            .map_err(|_| AuthorityError::InvalidReceipt)?
            .try_into()
            .map_err(|_| AuthorityError::InvalidReceipt)?;
        let verifying_key =
            VerifyingKey::from_bytes(&raw).map_err(|_| AuthorityError::InvalidReceipt)?;
        let sig: [u8; 64] = URL_SAFE_NO_PAD
            .decode(&envelope.signature)
            .map_err(|_| AuthorityError::InvalidReceipt)?
            .try_into()
            .map_err(|_| AuthorityError::InvalidReceipt)?;
        verifying_key
            .verify(
                &trust_root_update_bytes(envelope)?,
                &Signature::from_bytes(&sig),
            )
            .map_err(|_| AuthorityError::InvalidReceipt)?;
    }
    if signers.len() < usize::from(previous.quorum_threshold) {
        return Err(AuthorityError::InvalidReceipt);
    }
    Ok(AuthenticatedTrustRoot {
        root: next,
        proof: TrustRootProof::QuorumUpdate {
            authenticated_at: now,
            signatures: signatures.to_vec(),
        },
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedTrustRootEntry {
    root: TrustRoot,
    proof: TrustRootProof,
}

/// Parses untrusted SQLite history and returns authenticated entries only after
/// replaying the bootstrap signature, every quorum transition, and E14 history.
pub fn verify_serialized_trust_root_history(
    serialized_entries: &[String],
    pinned_key_id: &str,
    pinned_public_key: &[u8; 32],
) -> Result<Vec<AuthenticatedTrustRoot>, AuthorityError> {
    let history = serialized_entries
        .iter()
        .map(|serialized| {
            let entry: PersistedTrustRootEntry =
                serde_json::from_str(serialized).map_err(|_| AuthorityError::InvalidReceipt)?;
            Ok(AuthenticatedTrustRoot {
                root: entry.root,
                proof: entry.proof,
            })
        })
        .collect::<Result<Vec<_>, AuthorityError>>()?;
    verify_trust_root_history(&history, pinned_key_id, pinned_public_key)?;
    Ok(history)
}

/// Revalidates a persisted registry history from the externally pinned bootstrap anchor.
/// SQLite contents never supply or replace the pin.
pub fn verify_trust_root_history(
    history: &[AuthenticatedTrustRoot],
    pinned_key_id: &str,
    pinned_public_key: &[u8; 32],
) -> Result<AuthenticatedTrustRoot, AuthorityError> {
    let first = history.first().ok_or(AuthorityError::InvalidReceipt)?;
    let bootstrap = match &first.proof {
        TrustRootProof::Bootstrap {
            pinned_key_id: stored_id,
            pinned_public_key: stored_key,
            signature,
        } if stored_id == pinned_key_id
            && URL_SAFE_NO_PAD
                .decode(stored_key)
                .map_err(|_| AuthorityError::InvalidReceipt)?
                .as_slice()
                == pinned_public_key =>
        {
            signature
        }
        _ => return Err(AuthorityError::InvalidReceipt),
    };
    let mut current = bootstrap_trust_root(
        first.root.clone(),
        pinned_key_id,
        pinned_public_key,
        bootstrap,
    )?;
    if current != *first {
        return Err(AuthorityError::InvalidReceipt);
    }
    for item in history.iter().skip(1) {
        let (authenticated_at, signatures) = match &item.proof {
            TrustRootProof::QuorumUpdate {
                authenticated_at,
                signatures,
            } => (*authenticated_at, signatures),
            _ => return Err(AuthorityError::InvalidReceipt),
        };
        let next =
            apply_trust_root_update(&current, item.root.clone(), signatures, authenticated_at)?;
        if next != *item {
            return Err(AuthorityError::InvalidReceipt);
        }
        current = next;
    }
    // Re-evaluate every historical quorum signature against later immutable
    // revocation records. A compromise effective before signing invalidates it.
    for (index, item) in history.iter().enumerate().skip(1) {
        let (signed_at, signatures) = match &item.proof {
            TrustRootProof::QuorumUpdate {
                authenticated_at,
                signatures,
            } => (*authenticated_at, signatures),
            _ => return Err(AuthorityError::InvalidReceipt),
        };
        for later in history.iter().skip(index) {
            for revocation in &later.root.revocations {
                if !revocation
                    .scope
                    .iter()
                    .any(|scope| scope == "*" || scope == "TRUST_ROOT_REGISTRY_UPDATE")
                {
                    continue;
                }
                let effective = revocation
                    .compromise_effective_at
                    .unwrap_or(revocation.effective_time);
                if effective <= signed_at
                    && signatures.iter().any(|signature| {
                        (revocation.identity_type == "KEY"
                            && revocation.revoked_identity == signature.key_id)
                            || (revocation.identity_type == "PRINCIPAL"
                                && revocation.revoked_identity == signature.signer_identity)
                    })
                {
                    return Err(AuthorityError::InvalidReceipt);
                }
            }
        }
    }
    Ok(current)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAuthorityReceipt {
    receipt: SignedAuthorityReceipt,
    digest: String,
    verified_at: i64,
    trust_root_version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDispatchReceipt {
    authority: VerifiedAuthorityReceipt,
}

impl VerifiedDispatchReceipt {
    pub fn claims(&self) -> &AuthorityClaims {
        self.authority.claims()
    }
    pub fn digest(&self) -> &str {
        self.authority.digest()
    }
    pub fn verified_at(&self) -> i64 {
        self.authority.verified_at()
    }
    pub fn serialized_receipt(&self) -> Result<String, AuthorityError> {
        self.authority.serialized_receipt()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPublicationReceipt {
    authority: VerifiedAuthorityReceipt,
}

impl VerifiedPublicationReceipt {
    pub fn claims(&self) -> &AuthorityClaims {
        self.authority.claims()
    }
    pub fn digest(&self) -> &str {
        self.authority.digest()
    }
    pub fn verified_at(&self) -> i64 {
        self.authority.verified_at()
    }
    pub fn trust_root_version(&self) -> u64 {
        self.authority.trust_root_version()
    }
    pub fn serialized_receipt(&self) -> Result<String, AuthorityError> {
        self.authority.serialized_receipt()
    }
}

impl VerifiedAuthorityReceipt {
    pub fn claims(&self) -> &AuthorityClaims {
        &self.receipt.claims
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
    pub fn verified_at(&self) -> i64 {
        self.verified_at
    }
    pub fn trust_root_version(&self) -> u64 {
        self.trust_root_version
    }
    pub fn serialized_receipt(&self) -> Result<String, AuthorityError> {
        serde_json::to_string(&self.receipt).map_err(|_| AuthorityError::InvalidReceipt)
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AuthorityError {
    #[error("SO-MCP authority unavailable")]
    Unavailable,
    #[error("invalid or unverifiable SO-MCP receipt")]
    InvalidReceipt,
    #[error("receipt binding mismatch")]
    BindingMismatch,
    #[error("authority expired, revoked, or fenced")]
    Denied,
    #[error("ambiguous authority outcome; reconciliation required")]
    ReconciliationBlocked,
}

#[async_trait]
pub trait SoMcpAuthorityPort: Send + Sync {
    async fn request_publication_authority(
        &self,
        intent: &PublicationIntent,
    ) -> Result<SignedAuthorityReceipt, AuthorityError>;

    async fn start_publication_dispatch(
        &self,
        operation_id: &str,
        verified_grant_digest: &str,
    ) -> Result<SignedAuthorityReceipt, AuthorityError>;

    async fn reconcile_publication(
        &self,
        operation_id: &str,
    ) -> Result<SignedAuthorityReceipt, AuthorityError>;
}

fn signing_bytes(
    claims: &AuthorityClaims,
    envelope: &SignatureEnvelope,
) -> Result<Vec<u8>, AuthorityError> {
    let payload = serde_jcs::to_vec(claims).map_err(|_| AuthorityError::InvalidReceipt)?;
    let expected_digest = URL_SAFE_NO_PAD.encode(Sha256::digest(payload));
    if envelope.payload_digest != expected_digest {
        return Err(AuthorityError::InvalidReceipt);
    }
    let mut value = serde_json::to_value(envelope).map_err(|_| AuthorityError::InvalidReceipt)?;
    value
        .as_object_mut()
        .ok_or(AuthorityError::InvalidReceipt)?
        .remove("signature");
    serde_jcs::to_vec(&value).map_err(|_| AuthorityError::InvalidReceipt)
}

/// Parses a receipt with closed schemas; duplicate struct keys and unknown fields fail.
pub fn parse_signed_receipt(raw: &[u8]) -> Result<SignedAuthorityReceipt, AuthorityError> {
    serde_json::from_slice(raw).map_err(|_| AuthorityError::InvalidReceipt)
}

pub fn verify_receipt(
    receipt: SignedAuthorityReceipt,
    trust_root: &AuthenticatedTrustRoot,
    intent: &PublicationIntent,
    now: i64,
) -> Result<VerifiedAuthorityReceipt, AuthorityError> {
    let trust_root = &trust_root.root;
    let c = &receipt.claims;
    let e = &receipt.envelope;
    if c.schema_version != "so-mcp-publication-receipt/v1"
        || e.schema_version != "so-mcp-signature-envelope/v1"
        || e.signature_domain != "so-mcp-publication-receipt/v1"
        || e.signature_algorithm != "Ed25519"
        || c.issuer != e.issuer
        || c.issuer_key_id != e.key_id
        || c.trust_root_version != e.trust_root_version
        || c.trust_root_version != trust_root.root_version
        || trust_root.revoked_receipts.contains(&c.receipt_id)
    {
        return Err(AuthorityError::InvalidReceipt);
    }
    if c.operation_id != intent.operation_id
        || c.work_item_id != intent.work_item_id
        || c.repository != intent.repository
        || c.base_sha != intent.base_sha
        || c.head_sha != intent.head_sha
        || c.tree_sha != intent.tree_sha
        || c.candidate_id != intent.candidate_id
        || c.lease_id != intent.lease_id
        || c.fencing_token != intent.fencing_token
        || c.principal_id != intent.principal_id
        || c.audience != "ai-memory-adapter"
    {
        return Err(AuthorityError::BindingMismatch);
    }
    let key = trust_root
        .keys
        .iter()
        .find(|k| k.issuer == c.issuer && k.key_id == e.key_id)
        .ok_or(AuthorityError::InvalidReceipt)?;
    if trust_root.revocations.iter().any(|record| {
        let identity_match = (record.identity_type == "KEY"
            && record.revoked_identity == key.key_id)
            || (record.identity_type == "PRINCIPAL" && record.revoked_identity == key.issuer);
        identity_match
            && (record
                .scope
                .iter()
                .any(|scope| scope == "*" || scope == "PUBLICATION_AUTHORITY"))
            && record
                .compromise_effective_at
                .unwrap_or(record.effective_time)
                <= c.created_at
    }) || !key.purposes.iter().any(|p| p == "PUBLICATION_AUTHORITY")
        || c.created_at < key.valid_from
        || key.valid_until.is_some_and(|until| c.created_at >= until)
        || key.revoked_at.is_some_and(|at| c.created_at >= at)
        || key.compromised_from.is_some_and(|at| c.created_at >= at)
    {
        return Err(AuthorityError::InvalidReceipt);
    }
    let raw_key = URL_SAFE_NO_PAD
        .decode(&key.public_key)
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    let raw_key: [u8; 32] = raw_key
        .try_into()
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    let verifying_key =
        VerifyingKey::from_bytes(&raw_key).map_err(|_| AuthorityError::InvalidReceipt)?;
    let sig_bytes = URL_SAFE_NO_PAD
        .decode(&e.signature)
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    let signature =
        Signature::from_slice(&sig_bytes).map_err(|_| AuthorityError::InvalidReceipt)?;
    verifying_key
        .verify(&signing_bytes(c, e)?, &signature)
        .map_err(|_| AuthorityError::InvalidReceipt)?;

    let authorization_receipt =
        c.reservation_state == "ACQUIRED" && c.publication_status == "AUTHORIZED";
    let dispatch_receipt = c.reservation_state == "DISPATCH_STARTED"
        && c.publication_status == "DISPATCH_STARTED"
        && c.dispatch_started_at.is_some();
    let published_receipt =
        c.reservation_state == "RECONCILED_PUBLISHED" && c.publication_status == "PUBLISHED";
    let decision_time = c.dispatch_started_at.unwrap_or(now);
    if (!authorization_receipt && !dispatch_receipt && !published_receipt)
        || (authorization_receipt && now >= c.expires_at)
        || c.expires_at <= c.created_at
        || ((authorization_receipt || dispatch_receipt)
            && matches!(
                c.grant_state.as_str(),
                "REVOCATION_COMPLETED" | "REVOKED_COMPROMISED" | "EXPIRED"
            ))
        || c.dual_lease.primary_lease_id != c.lease_id
        || c.dual_lease.primary_fencing_token != c.fencing_token
        || c.dual_lease.secondary_lease_id.is_empty()
        || c.dual_lease.primary_lease_id == c.dual_lease.secondary_lease_id
        || c.dual_lease.primary_fencing_token == 0
        || c.dual_lease.secondary_fencing_token == 0
        || c.dual_lease.satisfied_at > decision_time
    {
        return Err(AuthorityError::Denied);
    }
    if (authorization_receipt || dispatch_receipt)
        && c.grant_state == "REVOCATION_PENDING"
        && c.pending_effective_at
            .is_none_or(|at| c.reservation_committed_at >= at)
    {
        return Err(AuthorityError::Denied);
    }
    if dispatch_receipt {
        let started_at = c.dispatch_started_at.ok_or(AuthorityError::Denied)?;
        if started_at >= c.expires_at
            || c.pending_effective_at
                .is_some_and(|at| at <= started_at && c.reservation_committed_at >= at)
        {
            return Err(AuthorityError::Denied);
        }
    }
    if authorization_receipt
        && c.pending_effective_at
            .is_some_and(|at| at <= now && c.reservation_committed_at >= at)
    {
        return Err(AuthorityError::Denied);
    }
    let canonical = serde_jcs::to_vec(&receipt).map_err(|_| AuthorityError::InvalidReceipt)?;
    let digest = hex::encode(Sha256::digest(canonical));
    Ok(VerifiedAuthorityReceipt {
        receipt,
        digest,
        verified_at: now,
        trust_root_version: trust_root.root_version,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReservationLifecycle {
    Acquired,
    AbortedNoDispatch,
    DispatchStarted,
    OutcomeUnknown,
    ReconciliationBlocked,
    Accepted,
    Rejected,
    ReconciledPublished,
    ReconciledNotPublished,
}

#[allow(clippy::too_many_arguments)] // Mirrors the complete E13 atomic preflight predicate.
pub fn dispatch_start_allowed(
    reservation: ReservationLifecycle,
    grant_state: &str,
    reservation_committed_at: i64,
    pending_effective_at: Option<i64>,
    expires_at: i64,
    now: i64,
    lease_current: bool,
    grant_epoch_current: bool,
    execution_identity_valid: bool,
) -> Result<(), AuthorityError> {
    if reservation != ReservationLifecycle::Acquired
        || now >= expires_at
        || !lease_current
        || !grant_epoch_current
        || !execution_identity_valid
        || matches!(
            grant_state,
            "REVOCATION_COMPLETED" | "REVOKED_COMPROMISED" | "EXPIRED"
        )
    {
        return Err(AuthorityError::Denied);
    }
    if grant_state == "REVOCATION_PENDING"
        && pending_effective_at.is_none_or(|at| reservation_committed_at >= at)
    {
        return Err(AuthorityError::Denied);
    }
    if !matches!(grant_state, "ACTIVE" | "REVOCATION_PENDING") {
        return Err(AuthorityError::Denied);
    }
    Ok(())
}

/// Verifies the SO-MCP atomic dispatch-start commit receipt. A local call or
/// queue event cannot construct this type.
pub fn verify_dispatch_receipt(
    receipt: SignedAuthorityReceipt,
    trust_root: &AuthenticatedTrustRoot,
    intent: &PublicationIntent,
    grant: &VerifiedAuthorityReceipt,
    now: i64,
) -> Result<VerifiedDispatchReceipt, AuthorityError> {
    if receipt.claims.reservation_state != "DISPATCH_STARTED"
        || receipt.claims.publication_status != "DISPATCH_STARTED"
        || receipt.claims.dispatch_started_at.is_none()
    {
        return Err(AuthorityError::Denied);
    }
    // Re-evaluate the cached grant against the latest root immediately before
    // accepting the dispatch commit. This makes compromise/revocation effective
    // against outstanding grants, not just newly issued ones.
    let current_grant = verify_receipt(grant.receipt.clone(), trust_root, intent, now)?;
    if current_grant.digest() != grant.digest()
        || receipt.claims.grant_receipt_digest != current_grant.digest()
        || receipt.claims.grant_id != current_grant.claims().grant_id
        || receipt.claims.grant_epoch != current_grant.claims().grant_epoch
    {
        return Err(AuthorityError::BindingMismatch);
    }
    let authority = verify_receipt(receipt, trust_root, intent, now)?;
    Ok(VerifiedDispatchReceipt { authority })
}

/// A grant receipt is not publication confirmation; only an authoritative
/// RECONCILED_PUBLISHED receipt can construct this type.
pub fn verify_publication_receipt(
    receipt: SignedAuthorityReceipt,
    trust_root: &AuthenticatedTrustRoot,
    intent: &PublicationIntent,
    now: i64,
) -> Result<VerifiedPublicationReceipt, AuthorityError> {
    if receipt.claims.reservation_state != "RECONCILED_PUBLISHED"
        || receipt.claims.publication_status != "PUBLISHED"
        || !receipt.claims.operation_attribution_verified
        || !receipt.claims.remote_ref_verified
        || !receipt.claims.expected_old_sha_verified
    {
        return Err(AuthorityError::Denied);
    }
    let authority = verify_receipt(receipt, trust_root, intent, now)?;
    Ok(VerifiedPublicationReceipt { authority })
}

pub fn receipt_digest(receipt: &SignedAuthorityReceipt) -> Result<String, AuthorityError> {
    let bytes = serde_jcs::to_vec(receipt).map_err(|_| AuthorityError::InvalidReceipt)?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn fixture() -> (
        SigningKey,
        AuthenticatedTrustRoot,
        PublicationIntent,
        SignedAuthorityReceipt,
    ) {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let intent = PublicationIntent {
            operation_id: "op-1".into(),
            idempotency_key: "id-1".into(),
            work_item_id: "wi-1".into(),
            repository: "oahcom/repo".into(),
            base_sha: "a".repeat(40),
            head_sha: "b".repeat(40),
            tree_sha: "c".repeat(40),
            candidate_id: "candidate-1".into(),
            lease_id: "lease-1".into(),
            fencing_token: 8,
            principal_id: "worker-1".into(),
            requested_at: 100,
        };
        let claims = AuthorityClaims {
            schema_version: "so-mcp-publication-receipt/v1".into(),
            receipt_id: "receipt-1".into(),
            operation_id: intent.operation_id.clone(),
            work_item_id: intent.work_item_id.clone(),
            repository: intent.repository.clone(),
            base_sha: intent.base_sha.clone(),
            head_sha: intent.head_sha.clone(),
            tree_sha: intent.tree_sha.clone(),
            candidate_id: intent.candidate_id.clone(),
            lease_id: intent.lease_id.clone(),
            fencing_token: intent.fencing_token,
            principal_id: intent.principal_id.clone(),
            grant_id: "grant-1".into(),
            grant_epoch: 3,
            grant_receipt_digest: String::new(),
            policy_version: "p1".into(),
            reservation_id: "res-1".into(),
            reservation_version: 1,
            reservation_state: "ACQUIRED".into(),
            reservation_committed_at: 110,
            dispatch_started_at: None,
            publication_status: "AUTHORIZED".into(),
            operation_attribution_verified: false,
            remote_ref_verified: false,
            expected_old_sha_verified: false,
            grant_state: "ACTIVE".into(),
            pending_effective_at: None,
            expires_at: 300,
            dual_lease: DualLeaseEvidence {
                primary_lease_id: "lease-1".into(),
                primary_fencing_token: 8,
                secondary_lease_id: "lease-2".into(),
                secondary_fencing_token: 9,
                satisfied_at: 110,
            },
            issuer: "so-mcp".into(),
            issuer_key_id: "key-1".into(),
            trust_root_version: 1,
            audience: "ai-memory-adapter".into(),
            created_at: 120,
        };
        let mut envelope = SignatureEnvelope {
            schema_version: "so-mcp-signature-envelope/v1".into(),
            signature_domain: "so-mcp-publication-receipt/v1".into(),
            issuer: "so-mcp".into(),
            key_id: "key-1".into(),
            trust_root_version: 1,
            signature_algorithm: "Ed25519".into(),
            payload_digest: URL_SAFE_NO_PAD
                .encode(Sha256::digest(serde_jcs::to_vec(&claims).unwrap())),
            signature: String::new(),
        };
        let sig = sk.sign(&signing_bytes(&claims, &envelope).unwrap());
        envelope.signature = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        let mut root = TrustRoot {
            schema_version: "trust-root-registry/v1".into(),
            root_version: 1,
            previous_root_digest: None,
            digest_algorithm: "SHA-256".into(),
            digest: String::new(),
            issuers: vec!["so-mcp".into()],
            keys: vec![TrustedKey {
                issuer: "so-mcp".into(),
                key_id: "key-1".into(),
                public_key: URL_SAFE_NO_PAD.encode(sk.verifying_key().to_bytes()),
                purposes: vec!["PUBLICATION_AUTHORITY".into()],
                valid_from: 1,
                valid_until: None,
                revoked_at: None,
                compromised_from: None,
            }],
            revoked_receipts: BTreeSet::new(),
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
        let bootstrap_key = SigningKey::from_bytes(&[9u8; 32]);
        let payload = serde_jcs::to_vec(&trust_root_payload(&root).unwrap()).unwrap();
        root.digest = URL_SAFE_NO_PAD.encode(Sha256::digest(&payload));
        let bootstrap = BootstrapSignature {
            key_id: "bootstrap-1".into(),
            signature: URL_SAFE_NO_PAD.encode(bootstrap_key.sign(&payload).to_bytes()),
        };
        let authenticated_root = bootstrap_trust_root(
            root,
            "bootstrap-1",
            &bootstrap_key.verifying_key().to_bytes(),
            &bootstrap,
        )
        .unwrap();
        (
            sk,
            authenticated_root,
            intent,
            SignedAuthorityReceipt { claims, envelope },
        )
    }

    #[test]
    fn valid_ed25519_jcs_receipt_verifies_and_is_bound() {
        let (_, root, intent, receipt) = fixture();
        assert!(verify_receipt(receipt, &root, &intent, 130).is_ok());
    }

    #[test]
    fn forged_signature_is_rejected() {
        let (_, root, intent, mut receipt) = fixture();
        receipt.envelope.signature = URL_SAFE_NO_PAD.encode([0u8; 64]);
        assert_eq!(
            verify_receipt(receipt, &root, &intent, 130),
            Err(AuthorityError::InvalidReceipt)
        );
    }

    #[test]
    fn expired_or_revoked_grants_are_denied() {
        let (_, root, intent, mut receipt) = fixture();
        receipt.claims.grant_state = "REVOCATION_COMPLETED".into();
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        receipt.envelope.payload_digest =
            URL_SAFE_NO_PAD.encode(Sha256::digest(serde_jcs::to_vec(&receipt.claims).unwrap()));
        receipt.envelope.signature = URL_SAFE_NO_PAD.encode(
            sk.sign(&signing_bytes(&receipt.claims, &receipt.envelope).unwrap())
                .to_bytes(),
        );
        assert_eq!(
            verify_receipt(receipt, &root, &intent, 130),
            Err(AuthorityError::Denied)
        );
    }

    #[tokio::test]
    async fn trust_root_updates_persist_and_reload_across_sqlite_restart() {
        let bootstrap_key = SigningKey::from_bytes(&[21u8; 32]);
        let custodians = [
            SigningKey::from_bytes(&[31u8; 32]),
            SigningKey::from_bytes(&[32u8; 32]),
            SigningKey::from_bytes(&[33u8; 32]),
        ];
        let mut current = TrustRoot {
            schema_version: "trust-root-registry/v1".into(),
            root_version: 1,
            previous_root_digest: None,
            digest_algorithm: "SHA-256".into(),
            digest: String::new(),
            issuers: vec![
                "custodian-0".into(),
                "custodian-1".into(),
                "custodian-2".into(),
            ],
            keys: custodians
                .iter()
                .enumerate()
                .map(|(i, key)| TrustedKey {
                    issuer: format!("custodian-{i}"),
                    key_id: format!("custodian-key-{i}"),
                    public_key: URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes()),
                    purposes: vec!["TRUST_ROOT_REGISTRY_UPDATE".into()],
                    valid_from: 1,
                    valid_until: None,
                    revoked_at: None,
                    compromised_from: None,
                })
                .collect(),
            revoked_receipts: BTreeSet::new(),
            revocations: Vec::new(),
            eligible_signers: vec![
                "custodian-0".into(),
                "custodian-1".into(),
                "custodian-2".into(),
            ],
            quorum_threshold: 2,
            total_eligible_signers: 3,
            policy_id: "trust-root-policy/v1".into(),
        };
        let payload = serde_jcs::to_vec(&trust_root_payload(&current).unwrap()).unwrap();
        current.digest = URL_SAFE_NO_PAD.encode(Sha256::digest(&payload));
        let bootstrap = BootstrapSignature {
            key_id: "bootstrap".into(),
            signature: URL_SAFE_NO_PAD.encode(bootstrap_key.sign(&payload).to_bytes()),
        };
        let authenticated = bootstrap_trust_root(
            current.clone(),
            "bootstrap",
            &bootstrap_key.verifying_key().to_bytes(),
            &bootstrap,
        )
        .unwrap();
        let mut next = current.clone();
        next.revocations.push(RevocationRecord {
            revoked_identity: "key-compromised-7".into(),
            identity_type: "KEY".into(),
            revocation_event_id: "revoke-event-0007".into(),
            revocation_authority: "independent-security-authority".into(),
            effective_time: 9,
            scope: vec!["PUBLICATION_AUTHORITY".into()],
            registry_version: 2,
            historical_signature_rule: "COMPROMISE".into(),
            reevaluation_requirements: vec!["reevaluate-outstanding-grants".into()],
            receipt_reference: "immutable-revocation-receipt-7".into(),
            compromise_effective_at: Some(8),
        });
        next.root_version = 2;
        next.previous_root_digest = Some(current.digest.clone());
        next.digest.clear();
        let next_payload = serde_jcs::to_vec(&trust_root_payload(&next).unwrap()).unwrap();
        next.digest = URL_SAFE_NO_PAD.encode(Sha256::digest(&next_payload));
        let signatures: Vec<_> = custodians
            .iter()
            .take(2)
            .enumerate()
            .map(|(i, key)| {
                let mut envelope = TrustRootUpdateSignature {
                    schema_version: "trust-root-registry-signature/v1".into(),
                    signature_domain: "trust-root-registry/v1".into(),
                    root_version: 2,
                    previous_root_digest: current.digest.clone(),
                    registry_digest: next.digest.clone(),
                    digest_algorithm: "SHA-256".into(),
                    signature_algorithm: "Ed25519".into(),
                    signer_identity: format!("custodian-{i}"),
                    key_id: format!("custodian-key-{i}"),
                    signing_authority: "independent-trust-root-custodians".into(),
                    signature_purpose: "TRUST_ROOT_REGISTRY_UPDATE".into(),
                    signature: String::new(),
                };
                envelope.signature = URL_SAFE_NO_PAD.encode(
                    key.sign(&trust_root_update_bytes(&envelope).unwrap())
                        .to_bytes(),
                );
                envelope
            })
            .collect();
        let updated =
            apply_trust_root_update(&authenticated, next.clone(), &signatures, 10).unwrap();
        assert_eq!(updated.root.root_version, 2);
        assert!(matches!(
            apply_trust_root_update(&authenticated, next.clone(), &signatures[..1], 10),
            Err(AuthorityError::InvalidReceipt)
        ));
        assert_eq!(
            verify_trust_root_history(
                &[authenticated.clone(), updated.clone()],
                "bootstrap",
                &bootstrap_key.verifying_key().to_bytes()
            )
            .unwrap(),
            updated
        );

        use crate::broker_store::{BrokerStore, BrokerStoreError};
        use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
        let db_path = std::env::temp_dir().join(format!(
            "ma-trust-root-restart-{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_file(&db_path);
        let options = SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await
            .unwrap();
        BrokerStore::initialize_schema_in_transaction(&mut connection)
            .await
            .unwrap();
        sqlx::query("COMMIT")
            .execute(&mut *connection)
            .await
            .unwrap();
        drop(connection);
        let store = BrokerStore::new(pool.clone());
        store
            .persist_authenticated_trust_root(
                &authenticated,
                "bootstrap",
                &bootstrap_key.verifying_key().to_bytes(),
                5,
            )
            .await
            .unwrap();
        store
            .persist_authenticated_trust_root(
                &updated,
                "bootstrap",
                &bootstrap_key.verifying_key().to_bytes(),
                10,
            )
            .await
            .unwrap();
        pool.close().await;

        let restarted_pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        let mut connection = restarted_pool.acquire().await.unwrap();
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await
            .unwrap();
        BrokerStore::initialize_schema_in_transaction(&mut connection)
            .await
            .unwrap();
        sqlx::query("COMMIT")
            .execute(&mut *connection)
            .await
            .unwrap();
        drop(connection);
        let restarted = BrokerStore::new(restarted_pool.clone());
        let checkpoint = TrustRootCheckpoint {
            root_version: updated.version(),
            registry_digest: updated.digest().to_owned(),
        };
        let recovered = restarted
            .load_authenticated_trust_root(
                "bootstrap",
                &bootstrap_key.verifying_key().to_bytes(),
                &checkpoint,
            )
            .await
            .unwrap();
        assert_eq!(recovered, updated);
        let stale_checkpoint = TrustRootCheckpoint {
            root_version: authenticated.version(),
            registry_digest: authenticated.digest().to_owned(),
        };
        assert!(matches!(
            restarted
                .load_authenticated_trust_root(
                    "bootstrap",
                    &bootstrap_key.verifying_key().to_bytes(),
                    &stale_checkpoint
                )
                .await,
            Err(BrokerStoreError::InvalidTrustRootHistory)
        ));
        assert_eq!(
            recovered.root.revocations[0].revocation_event_id,
            "revoke-event-0007"
        );
        sqlx::query("UPDATE trust_root_registry_versions SET previous_root_digest = 'forked-chain' WHERE root_version = 2")
            .execute(&restarted_pool).await.unwrap();
        assert!(matches!(
            restarted
                .load_authenticated_trust_root(
                    "bootstrap",
                    &bootstrap_key.verifying_key().to_bytes(),
                    &checkpoint
                )
                .await,
            Err(BrokerStoreError::InvalidTrustRootHistory)
        ));
        sqlx::query("UPDATE trust_root_registry_versions SET previous_root_digest = ? WHERE root_version = 2")
            .bind(&updated.root.previous_root_digest)
            .execute(&restarted_pool).await.unwrap();
        sqlx::query("DELETE FROM trust_root_registry_versions WHERE root_version = 2")
            .execute(&restarted_pool)
            .await
            .unwrap();
        assert!(matches!(
            restarted
                .load_authenticated_trust_root(
                    "bootstrap",
                    &bootstrap_key.verifying_key().to_bytes(),
                    &checkpoint
                )
                .await,
            Err(BrokerStoreError::InvalidTrustRootHistory)
        ));
        restarted_pool.close().await;
        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn dispatch_started_requires_signed_so_mcp_commit_and_bound_grant() {
        let (_, root, intent, mut grant_signed) = fixture();
        let grant = verify_receipt(grant_signed.clone(), &root, &intent, 130).unwrap();
        grant_signed.claims.reservation_state = "DISPATCH_STARTED".into();
        grant_signed.claims.publication_status = "DISPATCH_STARTED".into();
        grant_signed.claims.dispatch_started_at = Some(130);
        grant_signed.claims.grant_receipt_digest = grant.digest().to_owned();
        grant_signed.envelope.payload_digest = URL_SAFE_NO_PAD.encode(Sha256::digest(
            serde_jcs::to_vec(&grant_signed.claims).unwrap(),
        ));
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        grant_signed.envelope.signature = URL_SAFE_NO_PAD.encode(
            sk.sign(&signing_bytes(&grant_signed.claims, &grant_signed.envelope).unwrap())
                .to_bytes(),
        );
        assert!(verify_dispatch_receipt(grant_signed.clone(), &root, &intent, &grant, 140).is_ok());

        grant_signed.claims.dispatch_started_at = Some(300);
        grant_signed.envelope.payload_digest = URL_SAFE_NO_PAD.encode(Sha256::digest(
            serde_jcs::to_vec(&grant_signed.claims).unwrap(),
        ));
        grant_signed.envelope.signature = URL_SAFE_NO_PAD.encode(
            sk.sign(&signing_bytes(&grant_signed.claims, &grant_signed.envelope).unwrap())
                .to_bytes(),
        );
        assert_eq!(
            verify_dispatch_receipt(grant_signed, &root, &intent, &grant, 301),
            Err(AuthorityError::Denied)
        );
    }

    #[test]
    fn receipt_scope_mismatch_is_rejected() {
        let (_, root, mut intent, receipt) = fixture();
        intent.tree_sha = "d".repeat(40);
        assert_eq!(
            verify_receipt(receipt, &root, &intent, 130),
            Err(AuthorityError::BindingMismatch)
        );
    }

    #[test]
    fn compromise_revocation_invalidates_previously_cached_grant_before_dispatch() {
        let (_, root, intent, mut grant_signed) = fixture();
        let cached_grant = verify_receipt(grant_signed.clone(), &root, &intent, 130).unwrap();
        let mut dispatch_signed = grant_signed.clone();
        dispatch_signed.claims.reservation_state = "DISPATCH_STARTED".into();
        dispatch_signed.claims.publication_status = "DISPATCH_STARTED".into();
        dispatch_signed.claims.dispatch_started_at = Some(140);
        dispatch_signed.claims.grant_receipt_digest = cached_grant.digest().to_owned();
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        resign(&mut dispatch_signed, &sk);
        grant_signed.claims.created_at = 120;
        let mut compromised_root = root.clone();
        compromised_root.root.keys[0].compromised_from = Some(115);
        assert_eq!(
            verify_dispatch_receipt(
                dispatch_signed,
                &compromised_root,
                &intent,
                &cached_grant,
                140
            ),
            Err(AuthorityError::InvalidReceipt)
        );
    }

    #[test]
    fn compromise_effective_time_invalidates_signature() {
        let (_, mut root, intent, receipt) = fixture();
        root.root.keys[0].compromised_from = Some(115);
        assert_eq!(
            verify_receipt(receipt, &root, &intent, 130),
            Err(AuthorityError::InvalidReceipt)
        );
    }

    #[test]
    fn ordinary_key_revocation_preserves_pre_effective_historical_signature() {
        let (_, mut root, intent, mut receipt) = fixture();
        root.root.keys[0].revoked_at = Some(125);
        assert!(verify_receipt(receipt.clone(), &root, &intent, 130).is_ok());
        receipt.claims.created_at = 130;
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        resign(&mut receipt, &sk);
        assert_eq!(
            verify_receipt(receipt, &root, &intent, 140),
            Err(AuthorityError::InvalidReceipt)
        );
    }

    #[test]
    fn registry_revoked_receipt_is_rejected() {
        let (_, mut root, intent, receipt) = fixture();
        root.root.revoked_receipts.insert("receipt-1".into());
        assert_eq!(
            verify_receipt(receipt, &root, &intent, 130),
            Err(AuthorityError::InvalidReceipt)
        );
    }

    #[test]
    fn publication_confirmation_requires_reconciliation_evidence() {
        let (_, root, intent, mut receipt) = fixture();
        receipt.claims.reservation_state = "RECONCILED_PUBLISHED".into();
        receipt.claims.publication_status = "PUBLISHED".into();
        receipt.claims.operation_attribution_verified = true;
        receipt.claims.remote_ref_verified = true;
        // expected-old-SHA verification is intentionally absent.
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        resign(&mut receipt, &sk);
        assert_eq!(
            verify_publication_receipt(receipt, &root, &intent, 130),
            Err(AuthorityError::Denied)
        );
    }

    #[test]
    fn expired_receipt_is_rejected() {
        let (_, root, intent, receipt) = fixture();
        assert_eq!(
            verify_receipt(receipt, &root, &intent, 300),
            Err(AuthorityError::Denied)
        );
    }

    #[test]
    fn duplicate_and_unknown_receipt_properties_are_rejected() {
        assert_eq!(
            parse_signed_receipt(br#"{"claims":{},"claims":{},"envelope":{}}"#),
            Err(AuthorityError::InvalidReceipt)
        );
        assert_eq!(
            parse_signed_receipt(br#"{"claims":{},"envelope":{},"extra":true}"#),
            Err(AuthorityError::InvalidReceipt)
        );
    }

    struct TestAuthorityPort {
        grant: SignedAuthorityReceipt,
        dispatch: SignedAuthorityReceipt,
        publication: SignedAuthorityReceipt,
    }

    #[async_trait]
    impl SoMcpAuthorityPort for TestAuthorityPort {
        async fn request_publication_authority(
            &self,
            _intent: &PublicationIntent,
        ) -> Result<SignedAuthorityReceipt, AuthorityError> {
            Ok(self.grant.clone())
        }

        async fn start_publication_dispatch(
            &self,
            _operation_id: &str,
            verified_grant_digest: &str,
        ) -> Result<SignedAuthorityReceipt, AuthorityError> {
            if self.dispatch.claims.grant_receipt_digest != verified_grant_digest {
                return Err(AuthorityError::BindingMismatch);
            }
            Ok(self.dispatch.clone())
        }

        async fn reconcile_publication(
            &self,
            _operation_id: &str,
        ) -> Result<SignedAuthorityReceipt, AuthorityError> {
            Ok(self.publication.clone())
        }
    }

    fn resign(receipt: &mut SignedAuthorityReceipt, signing_key: &SigningKey) {
        receipt.envelope.payload_digest =
            URL_SAFE_NO_PAD.encode(Sha256::digest(serde_jcs::to_vec(&receipt.claims).unwrap()));
        receipt.envelope.signature = URL_SAFE_NO_PAD.encode(
            signing_key
                .sign(&signing_bytes(&receipt.claims, &receipt.envelope).unwrap())
                .to_bytes(),
        );
    }

    #[tokio::test]
    async fn outbox_requires_verified_grant_dispatch_and_publication_receipts() {
        use crate::broker_store::{BrokerStore, OutboxState};
        use crate::sandbox_broker::{PublishAction, PublishPlan};
        use sqlx::sqlite::SqlitePoolOptions;

        let (signing_key, root, intent, grant_signed) = fixture();
        let grant_verified = verify_receipt(grant_signed.clone(), &root, &intent, 130).unwrap();
        let mut dispatch_signed = grant_signed.clone();
        dispatch_signed.claims.reservation_state = "DISPATCH_STARTED".into();
        dispatch_signed.claims.publication_status = "DISPATCH_STARTED".into();
        dispatch_signed.claims.dispatch_started_at = Some(130);
        dispatch_signed.claims.grant_receipt_digest = grant_verified.digest().to_owned();
        resign(&mut dispatch_signed, &signing_key);
        let mut publication_signed = dispatch_signed.clone();
        publication_signed.claims.reservation_state = "RECONCILED_PUBLISHED".into();
        publication_signed.claims.publication_status = "PUBLISHED".into();
        publication_signed.claims.operation_attribution_verified = true;
        publication_signed.claims.remote_ref_verified = true;
        publication_signed.claims.expected_old_sha_verified = true;
        resign(&mut publication_signed, &signing_key);
        let port = TestAuthorityPort {
            grant: grant_signed,
            dispatch: dispatch_signed,
            publication: publication_signed,
        };

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await
            .unwrap();
        BrokerStore::initialize_schema_in_transaction(&mut connection)
            .await
            .unwrap();
        sqlx::query("COMMIT")
            .execute(&mut *connection)
            .await
            .unwrap();
        drop(connection);
        let store = BrokerStore::new(pool.clone());
        let plan = PublishPlan {
            idempotency_key: intent.idempotency_key.clone(),
            work_item_id: intent.work_item_id.clone(),
            action: PublishAction::Push,
            fencing_token: intent.fencing_token,
            expected_state_version: 1,
            expected_base_sha: intent.base_sha.clone(),
            expected_head_sha: intent.head_sha.clone(),
            changed_paths: vec!["src/lib.rs".into()],
        };
        let grant = store
            .request_and_persist_authority(&port, &root, &intent, &plan, 130)
            .await
            .unwrap();
        assert_eq!(grant.digest(), grant_verified.digest());
        let dispatch = store
            .start_and_persist_dispatch(&port, &root, &intent, &grant, 140)
            .await
            .unwrap();
        assert_eq!(dispatch.claims().reservation_state, "DISPATCH_STARTED");
        let publication_signed = port
            .reconcile_publication(&intent.operation_id)
            .await
            .unwrap();
        let publication =
            verify_publication_receipt(publication_signed, &root, &intent, 150).unwrap();

        assert!(matches!(
            store
                .transition_outbox(
                    &intent.idempotency_key,
                    OutboxState::IntentRecorded,
                    OutboxState::Confirmed
                )
                .await,
            Err(crate::broker_store::BrokerStoreError::InvalidOutboxTransition)
        ));
        store
            .confirm_outbox_with_receipt(
                &intent.idempotency_key,
                OutboxState::IntentRecorded,
                &publication,
            )
            .await
            .unwrap();
        let state: String =
            sqlx::query_scalar("SELECT state FROM publish_outbox WHERE idempotency_key = ?")
                .bind(&intent.idempotency_key)
                .fetch_one(&pool)
                .await
                .unwrap();
        let receipt_digest: String = sqlx::query_scalar(
            "SELECT authority_receipt_digest FROM publish_outbox WHERE idempotency_key = ?",
        )
        .bind(&intent.idempotency_key)
        .fetch_one(&pool)
        .await
        .unwrap();
        let grant_digest: String = sqlx::query_scalar(
            "SELECT authority_grant_digest FROM publish_outbox WHERE idempotency_key = ?",
        )
        .bind(&intent.idempotency_key)
        .fetch_one(&pool)
        .await
        .unwrap();
        let dispatch_digest: String = sqlx::query_scalar(
            "SELECT dispatch_receipt_digest FROM publish_outbox WHERE idempotency_key = ?",
        )
        .bind(&intent.idempotency_key)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, "CONFIRMED");
        assert_eq!(receipt_digest, publication.digest());
        assert_eq!(grant_digest, grant.digest());
        assert_eq!(dispatch_digest, dispatch.digest());
    }

    #[test]
    fn revocation_pending_only_allows_pre_effective_reservation() {
        assert!(dispatch_start_allowed(
            ReservationLifecycle::Acquired,
            "REVOCATION_PENDING",
            10,
            Some(20),
            100,
            30,
            true,
            true,
            true
        )
        .is_ok());
        assert_eq!(
            dispatch_start_allowed(
                ReservationLifecycle::Acquired,
                "REVOCATION_PENDING",
                21,
                Some(20),
                100,
                30,
                true,
                true,
                true
            ),
            Err(AuthorityError::Denied)
        );
        assert_eq!(
            dispatch_start_allowed(
                ReservationLifecycle::Acquired,
                "REVOCATION_COMPLETED",
                10,
                Some(20),
                100,
                30,
                true,
                true,
                true
            ),
            Err(AuthorityError::Denied)
        );
    }

    #[test]
    fn aborted_or_partial_dual_lease_fails_closed() {
        assert_eq!(
            dispatch_start_allowed(
                ReservationLifecycle::AbortedNoDispatch,
                "ACTIVE",
                10,
                None,
                100,
                30,
                true,
                true,
                true
            ),
            Err(AuthorityError::Denied)
        );
        let (_, root, intent, mut receipt) = fixture();
        receipt.claims.dual_lease.secondary_lease_id =
            receipt.claims.dual_lease.primary_lease_id.clone();
        // Re-sign to isolate the dual-lease predicate.
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        receipt.envelope.payload_digest =
            URL_SAFE_NO_PAD.encode(Sha256::digest(serde_jcs::to_vec(&receipt.claims).unwrap()));
        let bytes = signing_bytes(&receipt.claims, &receipt.envelope).unwrap();
        receipt.envelope.signature = URL_SAFE_NO_PAD.encode(sk.sign(&bytes).to_bytes());
        assert_eq!(
            verify_receipt(receipt, &root, &intent, 130),
            Err(AuthorityError::Denied)
        );
    }
}

/// Signed non-publication evidence. The purpose is part of the JCS-signed payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PurposeEnvelope {
    pub schema_version: String,
    pub signature_domain: String,
    pub issuer: String,
    pub signer_identity: String,
    pub key_id: String,
    pub trust_root_version: u64,
    pub signature_algorithm: String,
    pub signature_purpose: String,
    pub issued_at: i64,
    pub expires_at: i64,
    pub audience: String,
    pub claims: serde_json::Value,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPurposeEnvelope {
    envelope: PurposeEnvelope,
    digest: String,
    verified_at: i64,
}
impl VerifiedPurposeEnvelope {
    pub fn purpose(&self) -> &str {
        &self.envelope.signature_purpose
    }
    pub fn issuer(&self) -> &str {
        &self.envelope.issuer
    }
    pub fn signer_identity(&self) -> &str {
        &self.envelope.signer_identity
    }
    pub fn audience(&self) -> &str {
        &self.envelope.audience
    }
    pub fn claims(&self) -> &serde_json::Value {
        &self.envelope.claims
    }
    pub fn expires_at(&self) -> i64 {
        self.envelope.expires_at
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
    pub fn verified_at(&self) -> i64 {
        self.verified_at
    }
    pub fn key_id(&self) -> &str {
        &self.envelope.key_id
    }
}

/// Verify an Ed25519 envelope for one exact purpose against an authenticated trust root.
/// Publication receipt signatures cannot be replayed as principal or reviewer evidence.
pub fn verify_purpose_envelope(
    trust_root: &AuthenticatedTrustRoot,
    envelope: PurposeEnvelope,
    expected_purpose: &str,
    expected_audience: &str,
) -> Result<VerifiedPurposeEnvelope, AuthorityError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| AuthorityError::InvalidReceipt)?
        .as_secs()
        .try_into()
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    verify_purpose_envelope_at(
        trust_root,
        envelope,
        expected_purpose,
        expected_audience,
        now,
    )
}

/// Deterministic verification seam for crate-internal tests and trusted internal callers.
/// External callers must use `verify_purpose_envelope`, which reads the system clock.
pub(crate) fn verify_purpose_envelope_at(
    trust_root: &AuthenticatedTrustRoot,
    envelope: PurposeEnvelope,
    expected_purpose: &str,
    expected_audience: &str,
    now: i64,
) -> Result<VerifiedPurposeEnvelope, AuthorityError> {
    if !matches!(
        expected_purpose,
        "principal-assertion"
            | "isolation-attestation"
            | "reviewer-authorization"
            | "provenance-attestation"
    ) || envelope.signature_purpose != expected_purpose
        || envelope.schema_version != "ma-purpose-envelope/v1"
        || envelope.signature_domain != "MA-PURPOSE-ENVELOPE-V1"
        || envelope.signature_algorithm != "Ed25519"
        || envelope.trust_root_version != trust_root.version()
        || envelope.audience != expected_audience
        || envelope.issuer.trim().is_empty()
        || envelope.signer_identity.trim().is_empty()
        || envelope.issued_at > now
        || envelope.expires_at <= now
        || envelope.expires_at <= envelope.issued_at
    {
        return Err(AuthorityError::InvalidReceipt);
    }
    let root = trust_root.root();
    let key = root
        .keys
        .iter()
        .find(|key| {
            key.issuer == envelope.issuer
                && key.key_id == envelope.key_id
                && key
                    .purposes
                    .iter()
                    .any(|purpose| purpose == expected_purpose)
        })
        .ok_or(AuthorityError::InvalidReceipt)?;
    if !root.issuers.contains(&envelope.issuer)
        || envelope.issued_at < key.valid_from
        || key
            .valid_until
            .is_some_and(|until| envelope.issued_at > until)
        || key.revoked_at.is_some_and(|revoked| revoked <= now)
        || key
            .compromised_from
            .is_some_and(|compromised| compromised <= envelope.issued_at)
        || root.revocations.iter().any(|revocation| {
            let effective = revocation
                .compromise_effective_at
                .unwrap_or(revocation.effective_time);
            effective <= now
                && ((revocation.identity_type == "KEY"
                    && revocation.revoked_identity == envelope.key_id)
                    || (revocation.identity_type == "PRINCIPAL"
                        && revocation.revoked_identity == envelope.signer_identity))
        })
    {
        return Err(AuthorityError::Denied);
    }
    let public_bytes = URL_SAFE_NO_PAD
        .decode(&key.public_key)
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    let public_array: [u8; 32] = public_bytes
        .try_into()
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    let verifying_key =
        VerifyingKey::from_bytes(&public_array).map_err(|_| AuthorityError::InvalidReceipt)?;
    let mut unsigned =
        serde_json::to_value(&envelope).map_err(|_| AuthorityError::InvalidReceipt)?;
    unsigned
        .as_object_mut()
        .ok_or(AuthorityError::InvalidReceipt)?
        .remove("signature");
    let bytes = serde_jcs::to_vec(&unsigned).map_err(|_| AuthorityError::InvalidReceipt)?;
    let signature_bytes = URL_SAFE_NO_PAD
        .decode(&envelope.signature)
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    let signature =
        Signature::from_slice(&signature_bytes).map_err(|_| AuthorityError::InvalidReceipt)?;
    verifying_key
        .verify(&bytes, &signature)
        .map_err(|_| AuthorityError::InvalidReceipt)?;
    let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(&bytes));
    Ok(VerifiedPurposeEnvelope {
        envelope,
        digest,
        verified_at: now,
    })
}
