//! v0.2 typed engineering-memory acceptance tests.
//!
//! These tests are written first (TDD RED). They exercise the additive v0.2
//! public API: typed records, idempotent put, role-isolated deterministic
//! compilation, authoritative anchors, breaker counters, write-policy denial,
//! and the state-transition ledger. v0.1 behavior is regression-checked by the
//! pre-existing integration test files, which must remain green.

use std::path::PathBuf;

use ai_memory_adapter::engineering::{
    actor_parse, authorize_anchor_write, authorize_record_write, authorize_transition,
    bundle_digest, canonical_json, compile_records, content_hash, legal_transition,
    validate_git_sha, validate_work_item_id, ActorRole, Anchor, BreakerState, CiState,
    CompileRequest, CompileRole, CompiledContext, EngineeringRecord, RecordInput, RecordKind,
    RecordProvenance, RecordStatus, Severity, TransitionInput,
};
use ai_memory_adapter::storage::SqliteStorage;
use chrono::{TimeZone, Utc};
use serde_json::json;
use uuid::Uuid;

fn wi() -> String {
    format!("wi_{}", Uuid::new_v4())
}

fn sha(c: char) -> String {
    std::iter::repeat(c).take(40).collect()
}

fn prov() -> RecordProvenance {
    RecordProvenance {
        source_type: "execution_result".into(),
        source_id: "session-001".into(),
        captured_at: Utc.with_ymd_and_hms(2026, 11, 30, 10, 0, 0).unwrap(),
    }
}

fn rec_input(w: &str, kind: RecordKind, content: &str) -> RecordInput {
    let mut input = RecordInput {
        work_item_id: w.into(),
        kind,
        content: content.into(),
        status: None,
        severity: None,
        first_seen_sha: None,
        error_fingerprint: None,
        session_id: Some("session-001".into()),
        provenance: prov(),
    };
    if kind == RecordKind::Finding {
        input.severity = Some(Severity::Major);
        input.first_seen_sha = Some(sha('a'));
    }
    if matches!(kind, RecordKind::Attempt | RecordKind::Antipattern) {
        input.error_fingerprint = Some("fp-lock-v1".into());
    }
    input
}

async fn db() -> (SqliteStorage, PathBuf) {
    let path = std::env::temp_dir().join(format!("ma-v02-{}.sqlite3", Uuid::new_v4()));
    let storage = SqliteStorage::open(&path).await.unwrap();
    (storage, path)
}

// ---------- MODEL / VALIDATION (T001–T018) ----------

#[test]
fn invariant_record_validates() {
    let r = rec_input(&wi(), RecordKind::Invariant, "never delete the index");
    r.validate().unwrap();
}

#[test]
fn finding_requires_severity_and_first_seen() {
    let mut r = rec_input(&wi(), RecordKind::Finding, "lost index");
    r.severity = None;
    assert!(
        r.validate().is_err(),
        "FINDING without severity must be rejected"
    );
    r.severity = Some(Severity::Blocker);
    r.first_seen_sha = None;
    assert!(
        r.validate().is_err(),
        "FINDING without first_seen_sha must be rejected"
    );
}

#[test]
fn attempt_requires_fingerprint() {
    let mut r = rec_input(&wi(), RecordKind::Attempt, "tried X");
    r.error_fingerprint = None;
    assert!(
        r.validate().is_err(),
        "ATTEMPT without fingerprint must be rejected"
    );
}

#[test]
fn non_attempt_cannot_carry_fingerprint() {
    let mut r = rec_input(&wi(), RecordKind::Invariant, "rule");
    r.error_fingerprint = Some("fp".into());
    assert!(
        r.validate().is_err(),
        "fingerprint only valid for ATTEMPT/ANTIPATTERN"
    );
}

#[test]
fn new_record_must_start_open() {
    let mut r = rec_input(&wi(), RecordKind::Note, "note");
    r.status = Some(RecordStatus::Closed);
    assert!(r.validate().is_err(), "new records must start in OPEN");
}

#[test]
fn work_item_id_validation() {
    assert!(validate_work_item_id(&wi()).is_ok());
    assert!(validate_work_item_id("not-a-wi").is_err());
    // UUIDv1 must be rejected.
    assert!(validate_work_item_id("wi_550e8400-e29b-11d4-a716-446655440000").is_err());
}

#[test]
fn git_sha_validation() {
    assert!(validate_git_sha(Some(&sha('a'))).is_ok());
    assert!(validate_git_sha(Some(&sha('A'))).is_ok());
    assert!(validate_git_sha(Some("abc")).is_err());
    assert!(validate_git_sha(Some(&format!("{}z", "a".repeat(39)))).is_err());
}

#[test]
fn content_hash_is_sha256_of_utf8() {
    assert_eq!(
        content_hash("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn role_parse_lowercase() {
    assert_eq!(actor_parse("implementer").unwrap(), ActorRole::Implementer);
    assert_eq!(actor_parse("reviewer").unwrap(), ActorRole::Reviewer);
    assert_eq!(actor_parse("coordinator").unwrap(), ActorRole::Coordinator);
    assert!(actor_parse("admin").is_err());
}

// ---------- LEGAL TRANSITIONS / POLICY (T050, T150–T157) ----------

#[test]
fn legal_transition_matrix() {
    assert!(legal_transition(RecordStatus::Open, RecordStatus::Closed));
    assert!(legal_transition(
        RecordStatus::Open,
        RecordStatus::Superseded
    ));
    assert!(legal_transition(
        RecordStatus::Closed,
        RecordStatus::Superseded
    ));
    assert!(!legal_transition(RecordStatus::Closed, RecordStatus::Open));
    assert!(!legal_transition(
        RecordStatus::Superseded,
        RecordStatus::Open
    ));
    assert!(!legal_transition(RecordStatus::Open, RecordStatus::Open));
}

#[test]
fn implementer_cannot_create_ruling_or_invariant() {
    assert!(authorize_record_write(ActorRole::Implementer, RecordKind::Attempt).is_ok());
    assert!(authorize_record_write(ActorRole::Implementer, RecordKind::Ruling).is_err());
    assert!(authorize_record_write(ActorRole::Implementer, RecordKind::Invariant).is_err());
}

#[test]
fn reviewer_cannot_create_attempt_or_note() {
    assert!(authorize_record_write(ActorRole::Reviewer, RecordKind::Finding).is_ok());
    assert!(authorize_record_write(ActorRole::Reviewer, RecordKind::Attempt).is_err());
    assert!(authorize_record_write(ActorRole::Reviewer, RecordKind::Note).is_err());
}

#[test]
fn closing_finding_requires_coordinator() {
    assert!(authorize_transition(
        ActorRole::Coordinator,
        RecordKind::Finding,
        RecordStatus::Closed
    )
    .is_ok());
    assert!(authorize_transition(
        ActorRole::Implementer,
        RecordKind::Finding,
        RecordStatus::Closed
    )
    .is_err());
    assert!(authorize_transition(
        ActorRole::Reviewer,
        RecordKind::Finding,
        RecordStatus::Closed
    )
    .is_err());
}

#[test]
fn ruling_is_immutable_and_only_coordinator_sets_anchor() {
    assert!(authorize_transition(
        ActorRole::Coordinator,
        RecordKind::Ruling,
        RecordStatus::Superseded
    )
    .is_err());
    assert!(authorize_anchor_write(ActorRole::Coordinator).is_ok());
    assert!(authorize_anchor_write(ActorRole::Implementer).is_err());
    assert!(authorize_anchor_write(ActorRole::Reviewer).is_err());
}

// ---------- IDEMPOTENCY (T019–T023) ----------

#[tokio::test]
async fn duplicate_put_is_idempotent() {
    let (storage, _p) = db().await;
    let w = wi();
    let (id1, h1, ins1) = storage
        .put_record(
            ActorRole::Implementer,
            rec_input(&w, RecordKind::Attempt, "attempt one"),
        )
        .await
        .unwrap();
    assert!(ins1);
    let (id2, h2, ins2) = storage
        .put_record(
            ActorRole::Implementer,
            rec_input(&w, RecordKind::Attempt, "attempt one"),
        )
        .await
        .unwrap();
    assert!(!ins2, "duplicate must not insert");
    assert_eq!(id1, id2, "duplicate returns original id");
    assert_eq!(h1, h2);
}

#[tokio::test]
async fn different_content_or_kind_creates_distinct_records() {
    let (storage, _p) = db().await;
    let w = wi();
    let (i1, _, _) = storage
        .put_record(
            ActorRole::Implementer,
            rec_input(&w, RecordKind::Attempt, "alpha"),
        )
        .await
        .unwrap();
    let (i2, _, _) = storage
        .put_record(
            ActorRole::Implementer,
            rec_input(&w, RecordKind::Attempt, "beta"),
        )
        .await
        .unwrap();
    let (i3, _, _) = storage
        .put_record(
            ActorRole::Implementer,
            rec_input(&w, RecordKind::Note, "alpha"),
        )
        .await
        .unwrap();
    assert_ne!(i1, i2);
    assert_ne!(i1, i3);
}

// ---------- ANCHOR / FENCING (T114–T130) ----------

fn anchor(w: &str, token: i64, ci: CiState) -> Anchor {
    Anchor {
        work_item_id: w.into(),
        repo: "oahcom/ai-memory-adapter".into(),
        branch: "main".into(),
        base_sha: sha('a'),
        head_sha: sha('b'),
        ci_state: ci,
        fencing_token: token,
        provenance: prov(),
        updated_at: Utc.with_ymd_and_hms(2026, 11, 30, 11, 0, 0).unwrap(),
    }
}

#[tokio::test]
async fn anchor_set_get_and_fencing() {
    let (storage, _p) = db().await;
    let w = wi();
    storage
        .set_anchor(ActorRole::Coordinator, anchor(&w, 1, CiState::Pass))
        .await
        .unwrap();
    let got = storage.get_anchor(&w).await.unwrap().unwrap();
    assert_eq!(got.fencing_token, 1);
    // Greater token succeeds.
    storage
        .set_anchor(ActorRole::Coordinator, anchor(&w, 2, CiState::Fail))
        .await
        .unwrap();
    // Equal/lower token rejected.
    assert!(storage
        .set_anchor(ActorRole::Coordinator, anchor(&w, 2, CiState::Pass))
        .await
        .is_err());
    assert!(storage
        .set_anchor(ActorRole::Coordinator, anchor(&w, 1, CiState::Pass))
        .await
        .is_err());
    assert_eq!(
        storage.get_anchor(&w).await.unwrap().unwrap().fencing_token,
        2
    );
}

#[tokio::test]
async fn anchor_required_fail_closed() {
    let w = wi();
    let req = CompileRequest {
        work_item_id: w.clone(),
        role: CompileRole::Reviewer,
        budget_chars: 8000,
        anchor_required: true,
        query: String::new(),
    };
    let result = compile_records(&req, vec![], None);
    assert!(
        result.is_err(),
        "missing anchor with anchor_required=true must fail closed"
    );
}

// ---------- COMPILER DETERMINISM / REVIEWER ISOLATION ----------

fn full_record(w: &str, kind: RecordKind, content: &str, secs: i64) -> EngineeringRecord {
    EngineeringRecord {
        record_id: Uuid::new_v4(),
        work_item_id: w.into(),
        kind,
        status: RecordStatus::Open,
        content: content.into(),
        content_hash: content_hash(content),
        severity: if kind == RecordKind::Finding {
            Some(Severity::Major)
        } else {
            None
        },
        first_seen_sha: if kind == RecordKind::Finding {
            Some(sha('a'))
        } else {
            None
        },
        closed_by_sha: None,
        error_fingerprint: if matches!(kind, RecordKind::Attempt | RecordKind::Antipattern) {
            Some("fp".into())
        } else {
            None
        },
        session_id: Some("s".into()),
        provenance: prov(),
        created_at: Utc.with_ymd_and_hms(2026, 11, 30, 10, 0, 0).unwrap()
            + chrono::Duration::seconds(secs),
    }
}

#[test]
fn reviewer_view_excludes_attempt_note_ruling_antipattern() {
    let w = wi();
    let records = vec![
        full_record(&w, RecordKind::Invariant, "invariant rule", 1),
        full_record(&w, RecordKind::Finding, "finding body", 2),
        full_record(&w, RecordKind::Attempt, "SECRET_ATTEMPT", 3),
        full_record(&w, RecordKind::Note, "SECRET_NOTE", 4),
        full_record(&w, RecordKind::Ruling, "SECRET_RULING", 5),
        full_record(&w, RecordKind::Antipattern, "SECRET_ANTIPATTERN", 6),
        full_record(&w, RecordKind::CheckOutput, "check ok", 7),
    ];
    let req = CompileRequest {
        work_item_id: w.clone(),
        role: CompileRole::Reviewer,
        budget_chars: 8000,
        anchor_required: false,
        query: String::new(),
    };
    let out = compile_records(&req, records, None).unwrap();
    assert!(out.context.contains("invariant rule"));
    assert!(out.context.contains("finding body"));
    assert!(out.context.contains("check ok"));
    for secret in [
        "SECRET_ATTEMPT",
        "SECRET_NOTE",
        "SECRET_RULING",
        "SECRET_ANTIPATTERN",
    ] {
        assert!(
            !out.context.contains(secret),
            "reviewer must not see {secret}"
        );
    }
}

#[test]
fn compiler_is_deterministic_and_digest_is_stable() {
    let w = wi();
    let records = vec![
        full_record(&w, RecordKind::Invariant, "rule a", 1),
        full_record(&w, RecordKind::Finding, "finding a", 2),
        full_record(&w, RecordKind::Note, "note a", 3),
    ];
    let req = CompileRequest {
        work_item_id: w.clone(),
        role: CompileRole::Implementer,
        budget_chars: 8000,
        anchor_required: false,
        query: "a".into(),
    };
    let a: CompiledContext = compile_records(&req, records.clone(), None).unwrap();
    let b: CompiledContext = compile_records(&req, records, None).unwrap();
    assert_eq!(a.context, b.context);
    assert_eq!(a.bundle_digest, b.bundle_digest);
    assert_eq!(a.bundle_digest.len(), 64);
}

#[test]
fn canonical_json_sorts_keys() {
    let v = json!({"b": 1, "a": {"z": 2, "y": 3}});
    let bytes = canonical_json(&v).unwrap();
    assert_eq!(
        String::from_utf8(bytes).unwrap(),
        "{\"a\":{\"y\":3,\"z\":2},\"b\":1}"
    );
}

#[test]
fn digest_changes_with_role_and_context() {
    let w = wi();
    let records = vec![full_record(&w, RecordKind::Invariant, "rule", 1)];
    let r1 = CompileRequest {
        work_item_id: w.clone(),
        role: CompileRole::Implementer,
        budget_chars: 8000,
        anchor_required: false,
        query: String::new(),
    };
    let r2 = CompileRequest {
        work_item_id: w.clone(),
        role: CompileRole::Coordinator,
        budget_chars: 8000,
        anchor_required: false,
        query: String::new(),
    };
    let d1 = compile_records(&r1, records.clone(), None)
        .unwrap()
        .bundle_digest;
    let d2 = compile_records(&r2, records, None).unwrap().bundle_digest;
    assert_ne!(d1, d2, "digest must include role");
    let _ = bundle_digest(&w, CompileRole::Reviewer, "ctx", &[], &[], &None).unwrap();
}

#[test]
fn budget_omits_whole_entry_and_counts_scalars() {
    let w = wi();
    let records = vec![full_record(&w, RecordKind::Invariant, "中文规则", 1)];
    // Very small budget: entry omitted whole, never truncated.
    let req = CompileRequest {
        work_item_id: w.clone(),
        role: CompileRole::Implementer,
        budget_chars: 5,
        anchor_required: false,
        query: String::new(),
    };
    let out = compile_records(&req, records, None).unwrap();
    assert_eq!(out.entries_included, 0);
    assert_eq!(out.entries_omitted, 1);
    assert!(!out.context.contains("中文"));
}

// ---------- BREAKER (T133–T147) ----------

#[tokio::test]
async fn breaker_counts_match_persisted_records() {
    let (storage, _p) = db().await;
    let w = wi();
    let empty: BreakerState = storage.breaker_state(&w).await.unwrap();
    assert_eq!(empty.fix_rounds, 0);
    assert_eq!(empty.open_blocker, 0);
    assert_eq!(empty.open_major, 0);
    assert_eq!(empty.fingerprint_repeats, 0);

    storage
        .put_record(
            ActorRole::Implementer,
            rec_input(&w, RecordKind::Attempt, "attempt a"),
        )
        .await
        .unwrap();
    storage
        .put_record(
            ActorRole::Implementer,
            rec_input(&w, RecordKind::Attempt, "attempt b"),
        )
        .await
        .unwrap();
    storage
        .put_record(
            ActorRole::Reviewer,
            rec_input(&w, RecordKind::Finding, "blocker finding"),
        )
        .await
        .unwrap();

    let b = storage.breaker_state(&w).await.unwrap();
    assert_eq!(b.fix_rounds, 2);
    assert_eq!(b.open_major, 1, "Finding via rec_input defaults to MAJOR");
}

// ---------- TRANSITION LEDGER (T150–T168) ----------

#[tokio::test]
async fn transition_ledger_and_finding_closure() {
    let (storage, _p) = db().await;
    let w = wi();
    let (fid, _, _) = storage
        .put_record(
            ActorRole::Reviewer,
            rec_input(&w, RecordKind::Finding, "finding"),
        )
        .await
        .unwrap();
    let t = TransitionInput {
        work_item_id: w.clone(),
        record_id: fid,
        from: RecordStatus::Open,
        to: RecordStatus::Closed,
        artifact_sha: sha('c'),
        provenance: prov(),
    };
    let res = storage
        .transition_record(ActorRole::Coordinator, t)
        .await
        .unwrap();
    assert_eq!(res.to, RecordStatus::Closed);
    // implementer cannot close a finding
    let t2 = TransitionInput {
        work_item_id: w.clone(),
        record_id: fid,
        from: RecordStatus::Closed,
        to: RecordStatus::Superseded,
        artifact_sha: sha('d'),
        provenance: prov(),
    };
    assert!(
        storage
            .transition_record(ActorRole::Implementer, t2)
            .await
            .is_ok(),
        "implementer may supersede, only closing finding is coordinator-only"
    );
}

#[tokio::test]
async fn illegal_transition_rejected() {
    let (storage, _p) = db().await;
    let w = wi();
    let (fid, _, _) = storage
        .put_record(
            ActorRole::Reviewer,
            rec_input(&w, RecordKind::Finding, "finding"),
        )
        .await
        .unwrap();
    let t = TransitionInput {
        work_item_id: w.clone(),
        record_id: fid,
        from: RecordStatus::Open,
        to: RecordStatus::Open,
        artifact_sha: sha('c'),
        provenance: prov(),
    };
    assert!(storage
        .transition_record(ActorRole::Coordinator, t)
        .await
        .is_err());
}

// ---------- WRITE POLICY ENFORCED IN STORAGE (T172, T175) ----------

#[tokio::test]
async fn policy_denial_leaves_storage_unchanged() {
    let (storage, _p) = db().await;
    let w = wi();
    // implementer cannot create RULING (authorize checked before insert)
    assert!(storage
        .put_record(
            ActorRole::Implementer,
            rec_input(&w, RecordKind::Ruling, "ruling")
        )
        .await
        .is_err());
    let b = storage.breaker_state(&w).await.unwrap();
    assert_eq!(b.fix_rounds, 0);
    // reviewer cannot set anchor
    assert!(storage
        .set_anchor(ActorRole::Reviewer, anchor(&w, 1, CiState::Pass))
        .await
        .is_err());
    assert!(storage.get_anchor(&w).await.unwrap().is_none());
}
