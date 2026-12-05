use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::Signature;
use ed25519_dalek::Verifier;
use ed25519_dalek::VerifyingKey;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use sha2::Sha256;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use super::types::*;

pub(super) fn signing_bytes(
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
