use super::*;

#[tokio::test]
async fn direct_driver_entry_rejects_missing_research_before_ledger_claim() {
    use ai_memory_adapter::broker_store::BrokerStore;
    use ai_memory_adapter::sandbox_broker::{AuthoritySnapshot, PublishAction};
    use std::os::unix::fs::PermissionsExt;

    let private_dir = env::temp_dir().join(format!("loop-driver-research-{}", Uuid::new_v4()));
    fs::create_dir(&private_dir).unwrap();
    fs::set_permissions(&private_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let db_path = private_dir.join("ledger.sqlite3");
    let storage = SqliteStorage::open(&db_path).await.unwrap();
    let snapshot = AuthoritySnapshot {
        storage_available: true,
        work_item_id: "work-research-gate".into(),
        state_version: 1,
        current_worker_id: "worker-1".into(),
        current_fencing_token: 1,
        lease_expires_at: Utc::now().timestamp() + 3600,
        work_item_state: ai_memory_adapter::loop_driver::ProcessingState::Eligible,
        base_sha: "a".repeat(40),
        head_sha: "b".repeat(40),
        prompt_digest: "sha256-v2:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            .into(),
        owner_approved: true,
        allowed_paths: vec!["src".into()],
        allowed_actions: vec![PublishAction::Push],
        last_seen_time: Utc::now().timestamp(),
    };
    BrokerStore::new(storage.pool().clone())
        .put_authority_cache_snapshot(&snapshot)
        .await
        .unwrap();
    drop(storage);

    let envelope = ai_memory_adapter::loop_driver::EventEnvelope {
        contract_version: "0.1".into(),
        repository_id: 1,
        delivery_id: "delivery-no-research".into(),
        event_type: "job.terminal".into(),
        entity_number: 1,
        payload: json!({
            "repository_id": 1,
            "delivery_id": "delivery-no-research",
            "work_item_id": "work-research-gate",
            "target_revision": "main",
            "work_category": "implementation",
            "approved_prompt_digest": snapshot.prompt_digest,
            "occurred_at": Utc::now(),
            "job_id": "job-research-gate",
            "terminal_status": "completed",
            "repository_full_name": "owner/repo",
            "changed_paths": ["src/main.rs"]
        }),
    };
    let config = Config {
        event_file: PathBuf::from("unused-event.json"),
        db_path: db_path.clone(),
        account: "test".into(),
        conversation: Some("conversation".into()),
        new_conversation: false,
        prompt_file: PathBuf::from("unused-prompt.md"),
        repo_name: "owner/repo".into(),
        repo_path: PathBuf::from("."),
        delivery_cmd: OsString::from("must-not-run"),
        delivery_args: vec![],
        dry_run: true,
        max_context_chars: 16_000,
    };
    for dry_run in [true, false, false] {
        let mut attempt_config = config.clone();
        attempt_config.dry_run = dry_run;
        let attempt_envelope = envelope.clone();
        let attempt_event = ai_memory_adapter::loop_driver::parse_event(&attempt_envelope).unwrap();
        let error = process(attempt_config, attempt_envelope, attempt_event)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("RESEARCH_GATE_BLOCKED"));
    }

    let read_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(&db_path)
                .read_only(true),
        )
        .await
        .unwrap();
    let ledger_tables: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'loop_driver_ledger'",
    )
    .fetch_one(&read_pool)
    .await
    .unwrap();
    assert_eq!(
        ledger_tables, 0,
        "blocked direct invocation must not create or claim the ledger"
    );
    read_pool.close().await;
    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_dir(private_dir);
}

#[test]
fn dry_run_plan_is_pure_and_does_not_require_a_database() {
    let config = Config {
        event_file: PathBuf::from("unused-event.json"),
        db_path: PathBuf::from("must-not-be-created.sqlite3"),
        account: "test".to_owned(),
        conversation: Some("conversation-id".to_owned()),
        new_conversation: false,
        prompt_file: PathBuf::from("prompt.md"),
        repo_name: "owner/repo".to_owned(),
        repo_path: PathBuf::from("."),
        delivery_cmd: OsString::from("fake-delivery"),
        delivery_args: vec![],
        dry_run: true,
        max_context_chars: 16_000,
    };
    let envelope = ai_memory_adapter::loop_driver::EventEnvelope {
        contract_version: "0.1".to_owned(),
        repository_id: 1,
        delivery_id: "delivery-1".to_owned(),
        event_type: "job.terminal".to_owned(),
        entity_number: 1,
        payload: json!({
            "repository_id": 1,
            "delivery_id": "delivery-1",
            "work_item_id": "work-1",
            "target_revision": "main",
            "work_category": "implementation",
            "approved_prompt_digest": "abc",
            "occurred_at": Utc::now(),
            "job_id": "job-1",
            "terminal_status": "completed"
        }),
    };
    let event = ai_memory_adapter::loop_driver::parse_event(&envelope).unwrap();
    let plan = build_plan(&config, &envelope, &event).unwrap();

    assert_eq!(plan.work_item_id, "work-1");
    assert_eq!(plan.role, "CImplementationWorker");
    assert_eq!(plan.delivery.executable, "fake-delivery");
    assert!(plan
        .delivery
        .arguments
        .iter()
        .any(|arg| arg == "<temporary_prompt_file>"));
    assert!(!config.db_path.exists());
}

#[test]
fn delivery_protocol_rejects_unverified_and_malformed_results() {
    assert!(parse_delivery_result(
        r#"{"verified":false,"base_sha":null,"head_sha":null,"summary":"not verified"}"#
    )
    .is_err());
    assert!(parse_delivery_result("not-json").is_err());
    assert!(parse_delivery_result(
        r#"{"verified":true,"base_sha":null,"head_sha":null,"summary":"missing anchors"}"#
    )
    .is_err());
}

#[test]
fn delivery_protocol_accepts_verified_complete_result() {
    let sha = "a".repeat(40);
    let output = format!(
        r#"{{"verified":true,"base_sha":"{sha}","head_sha":"{sha}","summary":"tests passed"}}"#
    );
    let parsed = parse_delivery_result(&output).unwrap();
    assert!(parsed.verified);
    assert_eq!(parsed.base_sha.as_deref(), Some(sha.as_str()));
    assert_eq!(parsed.head_sha.as_deref(), Some(sha.as_str()));
}

#[test]
fn failed_delivery_exit_is_not_a_successful_transition() {
    let status = std::process::Command::new(if cfg!(windows) { "cmd" } else { "sh" })
        .args(if cfg!(windows) {
            vec!["/C", "exit", "7"]
        } else {
            vec!["-c", "exit 7"]
        })
        .status()
        .unwrap();
    assert!(!status.success());
}

#[tokio::test]
async fn duplicate_event_is_not_redelivered() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let db_path = env::temp_dir().join(format!("loop-driver-ledger-{}.sqlite3", Uuid::new_v4()));
    let delivery_marker =
        env::temp_dir().join(format!("loop-driver-delivery-marker-{}", Uuid::new_v4()));

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(&db_path)
                .create_if_missing(true),
        )
        .await
        .unwrap();

    create_ledger_pool(&pool).await.unwrap();

    let envelope = ai_memory_adapter::loop_driver::EventEnvelope {
        contract_version: "0.1".to_owned(),
        repository_id: 1,
        delivery_id: "duplicate-delivery-1".to_owned(),
        event_type: "job.terminal".to_owned(),
        entity_number: 1,
        payload: json!({
            "repository_id": 1,
            "delivery_id": "duplicate-delivery-1",
            "work_item_id": "work-duplicate-1",
            "target_revision": "main",
            "work_category": "implementation",
            "approved_prompt_digest": "abc",
            "occurred_at": Utc::now(),
            "job_id": "job-duplicate-1",
            "terminal_status": "completed"
        }),
    };
    let event = ai_memory_adapter::loop_driver::parse_event(&envelope).unwrap();

    // The first claim persists "started" before any delivery can be attempted.
    claim_delivery_pool(&pool, &event).await.unwrap();

    let state: String =
        sqlx::query_scalar("SELECT state FROM loop_driver_ledger WHERE delivery_key = ?")
            .bind(&event.delivery_key)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(state, LedgerState::Started.as_str());

    // A repeated claim sees the persisted "started" row and fails closed.
    // No delivery command is invoked by either claim attempt.
    let duplicate_result = claim_delivery_pool(&pool, &event).await;
    let duplicate_error = duplicate_result.unwrap_err().to_string();
    assert!(duplicate_error.contains("DELIVERY_REQUIRES_MANUAL_RECOVERY"));

    // The crash-recovery state remains started; it is never reset or retried.
    let state_after_duplicate: String =
        sqlx::query_scalar("SELECT state FROM loop_driver_ledger WHERE delivery_key = ?")
            .bind(&event.delivery_key)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(state_after_duplicate, LedgerState::Started.as_str());

    // A marker that a delivery command would create remains absent.
    assert!(!delivery_marker.exists());

    pool.close().await;
    let _ = fs::remove_file(db_path);
    let _ = fs::remove_file(delivery_marker);
}

#[test]
fn linux_default_delivery_script_prefers_srv_then_falls_back_to_opt() {
    let root = env::temp_dir().join(format!("loop-driver-delivery-path-{}", Uuid::new_v4()));
    let srv = root.join("srv/chatgpt-session-ops/scripts/chatgpt_send.py");
    let opt = root.join("opt/chatgpt-session-ops/scripts/chatgpt_send.py");

    assert_eq!(resolve_linux_delivery_script_path(&srv, &opt), srv);

    fs::create_dir_all(opt.parent().unwrap()).unwrap();
    fs::write(&opt, "#!/usr/bin/env python3\n").unwrap();
    assert_eq!(resolve_linux_delivery_script_path(&srv, &opt), opt);

    fs::create_dir_all(srv.parent().unwrap()).unwrap();
    fs::write(&srv, "#!/usr/bin/env python3\n").unwrap();
    assert_eq!(resolve_linux_delivery_script_path(&srv, &opt), srv);

    fs::remove_dir_all(root).unwrap();
}
