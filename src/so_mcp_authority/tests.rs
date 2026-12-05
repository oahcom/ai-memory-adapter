use super::trust_root::*;
use super::verify::*;
use super::*;
use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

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
        payload_digest: URL_SAFE_NO_PAD.encode(Sha256::digest(serde_jcs::to_vec(&claims).unwrap())),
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
    let updated = apply_trust_root_update(&authenticated, next.clone(), &signatures, 10).unwrap();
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
    sqlx::query(
        "UPDATE trust_root_registry_versions SET previous_root_digest = ? WHERE root_version = 2",
    )
    .bind(&updated.root.previous_root_digest)
    .execute(&restarted_pool)
    .await
    .unwrap();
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
    let publication = verify_publication_receipt(publication_signed, &root, &intent, 150).unwrap();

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
