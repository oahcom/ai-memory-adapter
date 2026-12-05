use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::Signature;
use ed25519_dalek::Verifier;
use ed25519_dalek::VerifyingKey;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use sha2::Sha256;
use std::collections::HashSet;

use super::types::*;

pub(super) fn trust_root_payload(root: &TrustRoot) -> Result<serde_json::Value, AuthorityError> {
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

pub(super) fn trust_root_update_bytes(
    envelope: &TrustRootUpdateSignature,
) -> Result<Vec<u8>, AuthorityError> {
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
