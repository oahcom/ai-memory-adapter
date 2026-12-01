use ai_memory_adapter::{
    review_context::{
        CandidateReviewBinding, ReviewContextInput, NR_001_DISCLOSURE, REVIEWER_POLICY_VERSION,
    },
    so_mcp_authority::{
        bootstrap_trust_root, AuthenticatedTrustRoot, BootstrapSignature, PurposeEnvelope,
        TrustRoot, TrustedKey,
    },
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[allow(dead_code)]
pub struct ReviewerFixture {
    pub root: AuthenticatedTrustRoot,
    pub isolation: PurposeEnvelope,
    pub authorization: PurposeEnvelope,
    pub binding: CandidateReviewBinding,
    pub now: i64,
    pub isolation_signer: SigningKey,
    pub authorization_signer: SigningKey,
}

fn signed_envelope(
    signing_key: &SigningKey,
    signer: &str,
    purpose: &str,
    key_id: &str,
    claims: Value,
    now: i64,
) -> PurposeEnvelope {
    let mut envelope = PurposeEnvelope {
        schema_version: "ma-purpose-envelope/v1".into(),
        signature_domain: "MA-PURPOSE-ENVELOPE-V1".into(),
        issuer: "ma-test-issuer".into(),
        signer_identity: signer.into(),
        key_id: key_id.into(),
        trust_root_version: 1,
        signature_algorithm: "Ed25519".into(),
        signature_purpose: purpose.into(),
        issued_at: now - 10,
        expires_at: now + 3600,
        audience: "ma.reviewer-context".into(),
        claims,
        signature: String::new(),
    };
    let mut unsigned = serde_json::to_value(&envelope).expect("envelope serializes");
    unsigned
        .as_object_mut()
        .expect("object")
        .remove("signature");
    let bytes = serde_jcs::to_vec(&unsigned).expect("JCS envelope");
    envelope.signature = URL_SAFE_NO_PAD.encode(signing_key.sign(&bytes).to_bytes());
    envelope
}

#[allow(dead_code)]
pub fn resign_envelope(envelope: &mut PurposeEnvelope, key: &SigningKey) {
    let mut unsigned = serde_json::to_value(&*envelope).expect("envelope serializes");
    unsigned
        .as_object_mut()
        .expect("object")
        .remove("signature");
    let bytes = serde_jcs::to_vec(&unsigned).expect("JCS envelope");
    envelope.signature = URL_SAFE_NO_PAD.encode(key.sign(&bytes).to_bytes());
}

pub fn fixture(input: &ReviewContextInput) -> ReviewerFixture {
    fixture_with_revoked_key(input, false)
}

pub fn fixture_with_revoked_key(input: &ReviewContextInput, revoked: bool) -> ReviewerFixture {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after UNIX epoch")
        .as_secs() as i64;
    let isolation_signer = SigningKey::from_bytes(&[41u8; 32]);
    let authorization_signer = SigningKey::from_bytes(&[43u8; 32]);
    let bootstrap = SigningKey::from_bytes(&[42u8; 32]);
    let mut root = TrustRoot {
        schema_version: "trust-root-registry/v1".into(),
        root_version: 1,
        previous_root_digest: None,
        digest_algorithm: "SHA-256".into(),
        digest: String::new(),
        issuers: vec!["ma-test-issuer".into()],
        keys: vec![
            TrustedKey {
                issuer: "ma-test-issuer".into(),
                key_id: "isolation-key".into(),
                public_key: URL_SAFE_NO_PAD.encode(isolation_signer.verifying_key().to_bytes()),
                purposes: vec!["isolation-attestation".into()],
                valid_from: 1,
                valid_until: None,
                revoked_at: None,
                compromised_from: None,
            },
            TrustedKey {
                issuer: "ma-test-issuer".into(),
                key_id: "reviewer-key".into(),
                public_key: URL_SAFE_NO_PAD.encode(authorization_signer.verifying_key().to_bytes()),
                purposes: vec![
                    "reviewer-authorization".into(),
                    "isolation-attestation".into(),
                ],
                valid_from: 1,
                valid_until: None,
                revoked_at: revoked.then_some(now),
                compromised_from: None,
            },
        ],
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
    let mut root_payload = serde_json::to_value(&root).expect("root serializes");
    root_payload
        .as_object_mut()
        .expect("object")
        .remove("digest");
    let root_bytes = serde_jcs::to_vec(&root_payload).expect("root JCS");
    root.digest = URL_SAFE_NO_PAD.encode(Sha256::digest(&root_bytes));
    let bootstrap_signature = BootstrapSignature {
        key_id: "test-bootstrap".into(),
        signature: URL_SAFE_NO_PAD.encode(bootstrap.sign(&root_bytes).to_bytes()),
    };
    let authenticated_root = bootstrap_trust_root(
        root,
        "test-bootstrap",
        &bootstrap.verifying_key().to_bytes(),
        &bootstrap_signature,
    )
    .expect("deterministic test trust root authenticates");

    let isolation = input.isolation.clone();
    let isolation_envelope = signed_envelope(
        &isolation_signer,
        "independent-isolation-attestor",
        "isolation-attestation",
        "isolation-key",
        json!({
            "policy_version": REVIEWER_POLICY_VERSION,
            "nr_001_disclosure": NR_001_DISCLOSURE,
            "isolation_proof_present": isolation.isolation_proof_present,
            "precompiled": isolation.precompiled,
            "precompiled_mixed_context": isolation.precompiled_mixed_context,
            "source_provenance_complete": isolation.source_provenance_complete,
            "filter_completed": isolation.filter_completed,
            "result_complete": isolation.result_complete
        }),
        now,
    );
    let binding = CandidateReviewBinding {
        work_item_id: input.work_item_id.clone(),
        candidate_id: input.candidate_id.clone(),
        repository: input.repository_id.clone(),
        base_sha: input.base_sha.clone(),
        head_sha: input.head_sha.clone(),
        tree_sha: input.tree_sha.clone(),
        reviewer_session_id: input.identity.reviewer_session_id.clone(),
        expires_at: now + 3600,
    };
    let authorization_envelope = signed_envelope(
        &authorization_signer,
        &input.identity.reviewer_account_id,
        "reviewer-authorization",
        "reviewer-key",
        json!({
            "work_item_id": binding.work_item_id,
            "candidate_id": binding.candidate_id,
            "repo": binding.repository,
            "base_sha": binding.base_sha,
            "head_sha": binding.head_sha,
            "tree_sha": binding.tree_sha,
            "reviewer_session_id": binding.reviewer_session_id,
            "expires_at": binding.expires_at,
            "artifact_types": ["CANDIDATE_REPO_CONTEXT_SNAPSHOT", "CANDIDATE_UNIFIED_DIFF"],
            "source_tree_digest": input.repo_context.as_ref()
                .map(|document| ai_memory_adapter::convergence::sha256(
                    document.content.as_bytes()
                ))
                .unwrap_or_default(),
            "unified_diff_digest": ai_memory_adapter::convergence::sha256(
                input.diff.content.as_bytes()
            ),
            "artifacts": [
                {
                    "artifact_type": "CANDIDATE_REPO_CONTEXT_SNAPSHOT",
                    "artifact_id": input.repo_context.as_ref()
                        .map(|document| document.source_ref.as_str())
                        .unwrap_or(""),
                    "digest_algorithm": "SHA-256",
                    "tree_sha": binding.tree_sha,
                    "content_digest": input.repo_context.as_ref()
                        .map(|document| ai_memory_adapter::convergence::sha256(
                            document.content.as_bytes()
                        ))
                        .unwrap_or_default()
                },
                {
                    "artifact_type": "CANDIDATE_UNIFIED_DIFF",
                    "artifact_id": input.diff.source_ref,
                    "digest_algorithm": "SHA-256",
                    "content_digest": ai_memory_adapter::convergence::sha256(
                        input.diff.content.as_bytes()
                    )
                }
            ]
        }),
        now,
    );
    ReviewerFixture {
        root: authenticated_root,
        isolation: isolation_envelope,
        authorization: authorization_envelope,
        binding,
        now,
        isolation_signer,
        authorization_signer,
    }
}
