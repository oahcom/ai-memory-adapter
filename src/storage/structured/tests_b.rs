use super::tests_a::{elevated_provenance_memory, execution, finding, store};
use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;
use sha2::Sha256;
use std::fs;

#[tokio::test]
async fn reviewer_authored_unverified_execution_result_is_hidden_from_reviewer_only() {
    let (store, path) = store().await;

    let mut public_memory = elevated_provenance_memory(
        "reviewer-unverified",
        EvidenceTrustClass::Observed,
        AuthorRole::Reviewer,
    );
    public_memory.metadata["session_id"] = json!("test-session");
    public_memory.metadata["verification_state"] = json!("unverified");
    assert!(store
        .insert(
            public_memory,
            &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
        )
        .await
        .unwrap());

    for role in [AuthorRole::Implementer, AuthorRole::Coordinator] {
        let rows = store
            .load_for_role("WI-TEST", role, &StructuredPrincipal::test_verified(role))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].memory().author_role, AuthorRole::Reviewer);
        assert_eq!(rows[0].verification_state, "unverified");
    }

    let reviewer = store
        .load_for_role(
            "WI-TEST",
            AuthorRole::Reviewer,
            &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
        )
        .await
        .unwrap();
    assert!(reviewer.is_empty());

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn reviewer_authored_verified_execution_result_is_visible_to_reviewer() {
    let (store, path) = store().await;

    assert!(store
        .insert(
            execution(
                "reviewer-verified",
                json!({"session_id": "test-session", "verification_state": "verified"}),
                finding(),
            ),
            &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
        )
        .await
        .unwrap());

    let reviewer = store
        .load_for_role(
            "WI-TEST",
            AuthorRole::Reviewer,
            &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
        )
        .await
        .unwrap();

    assert_eq!(reviewer.len(), 1);
    assert_eq!(reviewer[0].memory().author_role, AuthorRole::Reviewer);
    assert_eq!(reviewer[0].verification_state, "verified");

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn reviewer_excludes_composite_summary_only() {
    let (store, path) = store().await;

    assert!(store
        .insert(
            execution(
                "composite",
                json!({
                    "session_id": "test-session",
                    "composite_summary": true,
                    "verification_state": "verified"
                }),
                finding(),
            ),
            &StructuredPrincipal::test_verified(AuthorRole::Implementer),
        )
        .await
        .unwrap());

    for role in [AuthorRole::Implementer, AuthorRole::Coordinator] {
        assert_eq!(
            store
                .load_for_role("WI-TEST", role, &StructuredPrincipal::test_verified(role),)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    assert!(store
        .load_for_role(
            "WI-TEST",
            AuthorRole::Reviewer,
            &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
        )
        .await
        .unwrap()
        .is_empty());

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn reviewer_excludes_attempt_and_antipattern_types() {
    let (store, path) = store().await;

    let attempt = MemoryTypeData::Attempt {
        attempt_kind: "test".into(),
        base_sha: None,
        head_sha: None,
        result: Some("failed".into()),
        error_fingerprint: None,
        related_findings: vec![],
    };
    let anti_pattern = MemoryTypeData::AntiPattern {
        pattern_code: "AP-TEST".into(),
        error_fingerprint: None,
        occurrence_count: 1,
        recommended_response: "avoid recurrence".into(),
        related_attempts: vec!["attempt-1".into()],
    };

    for (id, data) in [("attempt", attempt), ("anti-pattern", anti_pattern)] {
        assert!(store
            .insert(
                execution(
                    id,
                    json!({"session_id": "test-session", "verification_state": "verified"}),
                    data,
                ),
                &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            )
            .await
            .unwrap());
    }

    for role in [AuthorRole::Implementer, AuthorRole::Coordinator] {
        assert_eq!(
            store
                .load_for_role("WI-TEST", role, &StructuredPrincipal::test_verified(role),)
                .await
                .unwrap()
                .len(),
            2
        );
    }

    let reviewer = store
        .load_for_role(
            "WI-TEST",
            AuthorRole::Reviewer,
            &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
        )
        .await
        .unwrap();

    assert!(reviewer.is_empty());
    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn persisted_provenance_content_tampering_fails_closed_on_reload() {
    let (store, path) = store().await;
    let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);
    assert!(store
        .insert(
            execution(
                "tampered-provenance",
                json!({"session_id": "test-session"}),
                finding(),
            ),
            &principal
        )
        .await
        .unwrap());

    sqlx::query("UPDATE engineering_provenance_nodes SET content = ? WHERE object_id = ?")
        .bind(b"tampered bytes".as_slice())
        .bind("tampered-provenance")
        .execute(store.storage.pool())
        .await
        .unwrap();

    let result = store
        .load_for_role("WI-TEST", AuthorRole::Implementer, &principal)
        .await;
    assert!(result.is_err(), "tampered provenance must never reload");
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("PROVENANCE_DIGEST_MISMATCH"));

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn supersession_and_reverse_link_commit_atomically() {
    let (store, path) = store().await;
    let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);
    assert!(store
        .insert(
            execution("supersession-old", json!({}), finding()),
            &principal
        )
        .await
        .unwrap());

    let mut successor = execution("supersession-new", json!({}), finding());
    successor.supersedes = Some("supersession-old".into());
    assert!(store.insert(successor, &principal).await.unwrap());

    let old_status: String = sqlx::query_scalar(
        "SELECT status FROM engineering_memories WHERE memory_id = 'supersession-old'",
    )
    .fetch_one(store.storage.pool())
    .await
    .unwrap();
    let successor_link: String = sqlx::query_scalar(
        "SELECT memory_id FROM engineering_memories
         WHERE work_item_id = 'WI-TEST' AND supersedes = 'supersession-old'",
    )
    .fetch_one(store.storage.pool())
    .await
    .unwrap();
    assert_eq!(old_status, "superseded");
    assert_eq!(successor_link, "supersession-new");

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn b07_provenance_node_id_rebinding_conflicts_without_partial_write() {
    let (store, path) = store().await;
    let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);

    let mut first = elevated_provenance_memory(
        "b07-rebind-first",
        EvidenceTrustClass::Authenticated,
        AuthorRole::Implementer,
    );
    let mut first_node: ProvenanceNode =
        serde_json::from_value(first.metadata.get("provenance_node").unwrap().clone()).unwrap();
    first_node.provenance_node_id = "b07-shared-node-id".into();
    let first_digest = first_node.canonical_digest().unwrap();
    first.metadata["provenance_node"] = serde_json::to_value(&first_node).unwrap();
    first.metadata["provenance_node_digest"] = Value::String(first_digest);
    assert!(store.insert(first, &principal).await.unwrap());

    let mut second = elevated_provenance_memory(
        "b07-rebind-second",
        EvidenceTrustClass::Authenticated,
        AuthorRole::Implementer,
    );
    let mut second_node: ProvenanceNode =
        serde_json::from_value(second.metadata.get("provenance_node").unwrap().clone()).unwrap();
    second_node.provenance_node_id = "b07-shared-node-id".into();
    let second_digest = second_node.canonical_digest().unwrap();
    second.metadata["provenance_node"] = serde_json::to_value(&second_node).unwrap();
    second.metadata["provenance_node_digest"] = Value::String(second_digest);

    let result = store.insert(second, &principal).await;
    assert!(result.is_err(), "one provenance node ID cannot be rebound");
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM engineering_memories WHERE memory_id LIKE 'b07-rebind-%'",
    )
    .fetch_one(store.storage.pool())
    .await
    .unwrap();
    assert_eq!(
        count, 1,
        "conflicting provenance write must roll back atomically"
    );

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn duplicate_hash_is_scoped_to_work_item() {
    let (store, path) = store().await;

    let mut first = execution("one", json!({}), finding());
    first.work_item_id = "WI-A".into();

    let mut second = first.clone();
    second.memory_id = "two".into();
    second.work_item_id = "WI-B".into();

    assert!(store
        .insert(
            first,
            &StructuredPrincipal::test_verified(AuthorRole::Implementer),
        )
        .await
        .unwrap());
    assert!(store
        .insert(
            second,
            &StructuredPrincipal::test_verified(AuthorRole::Implementer),
        )
        .await
        .unwrap());

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn load_for_role_rejects_records_from_sessions_outside_verified_scope() {
    let (store, path) = store().await;
    let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);
    let memory = execution(
        "out-of-scope-session",
        json!({"session_id": "unauthorized-session"}),
        finding(),
    );
    assert!(store.insert(memory, &principal).await.unwrap());
    let loaded = store
        .load_for_role("WI-TEST", AuthorRole::Implementer, &principal)
        .await
        .unwrap();
    assert!(
        loaded.is_empty(),
        "session-scoped records must not escape the verified session set"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn load_for_role_rejects_missing_null_empty_and_non_string_sessions() {
    for (index, metadata) in [
        json!({}),
        json!({"session_id": null}),
        json!({"session_id": ""}),
        json!({"session_id": 42}),
    ]
    .into_iter()
    .enumerate()
    {
        let (store, path) = store().await;
        let principal = StructuredPrincipal::test_verified(AuthorRole::Implementer);
        let memory = execution(&format!("malformed-session-{index}"), metadata, finding());
        store.insert(memory, &principal).await.unwrap();

        let error = store
            .load_for_role("WI-TEST", AuthorRole::Implementer, &principal)
            .await
            .expect_err("malformed session metadata must fail closed");
        assert!(matches!(
            error,
            AdapterError::Storage(message) if message == "CAPABILITY_SESSION_DENIED"
        ));
        drop(store);
        let _ = fs::remove_file(path);
    }
}

#[tokio::test]
async fn missing_or_unverified_principal_fails_closed_and_scope_is_required() {
    let (store, path) = store().await;

    let principal = StructuredPrincipal::test_unverified(AuthorRole::Reviewer);
    assert!(store
        .load_for_role("WI-TEST", AuthorRole::Reviewer, &principal)
        .await
        .is_err());

    assert!(store
        .load_for_role(
            "",
            AuthorRole::Reviewer,
            &StructuredPrincipal::test_verified(AuthorRole::Reviewer),
        )
        .await
        .is_err());

    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn structured_read_rejects_work_item_outside_verified_capability_scope() {
    let (store, path) = store().await;
    let error = store
        .load_for_role(
            "WI-OTHER",
            AuthorRole::Implementer,
            &StructuredPrincipal::test_verified(AuthorRole::Implementer),
        )
        .await
        .expect_err("mismatched work-item scope must fail closed");
    assert!(error.to_string().contains("CAPABILITY_SCOPE_DENIED"));
    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn expired_structured_principal_is_rejected_at_insert() {
    let (store, path) = store().await;
    let error = store
        .insert(
            execution("expired-principal", json!({}), finding()),
            &StructuredPrincipal::test_expired(AuthorRole::Implementer),
        )
        .await
        .expect_err("expired principal must fail closed");
    assert!(error.to_string().contains("ROLE_ISOLATION_VIOLATION"));
    drop(store);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn expired_provenance_attestation_is_rejected_at_insert() {
    let (store, path) = store().await;
    let memory = elevated_provenance_memory(
        "expired-provenance-attestation",
        EvidenceTrustClass::IndependentlyVerified,
        AuthorRole::Implementer,
    );
    let node: ProvenanceNode =
        serde_json::from_value(memory.metadata["provenance_node"].clone()).unwrap();
    let node_digest = node.canonical_digest().unwrap();

    let attestor_signer = SigningKey::from_bytes(&[51u8; 32]);
    let bootstrap = SigningKey::from_bytes(&[52u8; 32]);
    let mut root = crate::so_mcp_authority::TrustRoot {
        schema_version: "trust-root-registry/v1".into(),
        root_version: 1,
        previous_root_digest: None,
        digest_algorithm: "SHA-256".into(),
        digest: String::new(),
        issuers: vec!["ma-test-issuer".into()],
        keys: vec![crate::so_mcp_authority::TrustedKey {
            issuer: "ma-test-issuer".into(),
            key_id: "attestor-key".into(),
            public_key: URL_SAFE_NO_PAD.encode(attestor_signer.verifying_key().to_bytes()),
            purposes: vec!["provenance-attestation".into()],
            valid_from: 1,
            valid_until: None,
            revoked_at: None,
            compromised_from: None,
        }],
        revoked_receipts: std::collections::BTreeSet::new(),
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
    let mut root_payload = serde_json::to_value(&root).unwrap();
    root_payload.as_object_mut().unwrap().remove("digest");
    let root_bytes = serde_jcs::to_vec(&root_payload).unwrap();
    root.digest = URL_SAFE_NO_PAD.encode(Sha256::digest(&root_bytes));
    let bootstrap_signature = crate::so_mcp_authority::BootstrapSignature {
        key_id: "test-bootstrap".into(),
        signature: URL_SAFE_NO_PAD.encode(bootstrap.sign(&root_bytes).to_bytes()),
    };
    let root = crate::so_mcp_authority::bootstrap_trust_root(
        root,
        "test-bootstrap",
        &bootstrap.verifying_key().to_bytes(),
        &bootstrap_signature,
    )
    .unwrap();

    let claims = json!({
        "provenance_node_id": node.provenance_node_id,
        "object_id": node.object_id,
        "content_digest": node.content_digest.value,
        "provenance_node_digest": node_digest,
        "evidence_trust_class": "independently_verified",
        "producer_identity": node.producer_identity,
        "producer_role": node.producer_role
    });
    let verified_at = chrono::Utc::now().timestamp();
    let expires_at = verified_at + 60;
    let mut envelope = crate::so_mcp_authority::PurposeEnvelope {
        schema_version: "ma-purpose-envelope/v1".into(),
        signature_domain: "MA-PURPOSE-ENVELOPE-V1".into(),
        issuer: "ma-test-issuer".into(),
        signer_identity: "independent-attestor".into(),
        key_id: "attestor-key".into(),
        trust_root_version: 1,
        signature_algorithm: "Ed25519".into(),
        signature_purpose: "provenance-attestation".into(),
        issued_at: verified_at - 10,
        expires_at,
        audience: "ma.memory-adapter".into(),
        claims,
        signature: String::new(),
    };
    let mut unsigned = serde_json::to_value(&envelope).unwrap();
    unsigned.as_object_mut().unwrap().remove("signature");
    envelope.signature = URL_SAFE_NO_PAD.encode(
        attestor_signer
            .sign(&serde_jcs::to_vec(&unsigned).unwrap())
            .to_bytes(),
    );
    let verified = crate::so_mcp_authority::verify_purpose_envelope_at(
        &root,
        envelope,
        "provenance-attestation",
        "ma.memory-adapter",
        verified_at,
    )
    .unwrap();
    assert!(verified.verified_at() < verified.expires_at());

    let error = store
        .insert_inner_at(
            memory,
            &StructuredPrincipal::test_verified(AuthorRole::Implementer),
            Some(&verified),
            expires_at,
        )
        .await
        .expect_err("expired attestation must fail closed");
    assert!(error
        .to_string()
        .contains("PROVENANCE_TRUST_ATTESTATION_EXPIRED"));
    drop(store);
    let _ = fs::remove_file(path);
}
