use super::trust_root::TrustRootUpdateSignature;
use async_trait::async_trait;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeSet;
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
    pub(super) root: TrustRoot,
    pub(super) proof: TrustRootProof,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAuthorityReceipt {
    pub(super) receipt: SignedAuthorityReceipt,
    pub(super) digest: String,
    pub(super) verified_at: i64,
    pub(super) trust_root_version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDispatchReceipt {
    pub(super) authority: VerifiedAuthorityReceipt,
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
    pub(super) authority: VerifiedAuthorityReceipt,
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
