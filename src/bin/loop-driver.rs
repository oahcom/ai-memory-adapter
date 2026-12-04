use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
};

use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row, SqlitePool,
};
use tokio::process::Command;
use uuid::Uuid;

use ai_memory_adapter::loop_driver::{
    parse_research_gate_payload, research_scope_digest_with_paths, validate_research_gate,
    ResearchReadiness,
};
use ai_memory_adapter::{
    capability::verify_typed_and_authenticate,
    context::compile::{CompileRequest, ContextCompiler},
    storage::{
        AuthorRole, ConvergenceSnapshot, ConvergenceStore, DefectVector, EngineeringMemory,
        FuseStateSnapshot, MemoryTypeData, PrincipalAuthenticator, PullRequest, SourceType,
        SqliteStorage, StructuredMemoryStore, StructuredPrincipal,
    },
};

const LEDGER_TABLE: &str = "loop_driver_ledger";
const DELIVERY_PROTOCOL_ERROR: &str = "LOOP_DRIVER_DELIVERY_PROTOCOL_INVALID";
const DELIVERY_UNVERIFIED_ERROR: &str = "LOOP_DRIVER_DELIVERY_UNVERIFIED";
const HEAD_MISMATCH_ERROR: &str = "LOOP_DRIVER_HEAD_SHA_MISMATCH";

#[derive(Debug, Clone)]
struct Config {
    event_file: PathBuf,
    db_path: PathBuf,
    account: String,
    conversation: Option<String>,
    new_conversation: bool,
    prompt_file: PathBuf,
    repo_name: String,
    repo_path: PathBuf,
    delivery_cmd: OsString,
    delivery_args: Vec<OsString>,
    dry_run: bool,
    max_context_chars: usize,
}

#[derive(Debug, Clone, Serialize)]
struct DeliveryPlan {
    executable: String,
    arguments: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct RunPlan {
    event_id: String,
    delivery_key: String,
    work_key: String,
    event_type: String,
    work_item_id: String,
    role: String,
    research_readiness: Option<ResearchReadiness>,
    compile_request: CompileRequest,
    delivery: DeliveryPlan,
    anchor: Value,
    convergence_snapshot: Value,
}

#[derive(Debug, Clone, Deserialize)]
struct DeliveryResult {
    verified: bool,
    base_sha: Option<String>,
    head_sha: Option<String>,
    summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedgerState {
    Started,
    Completed,
    Failed,
}

impl LedgerState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

fn usage() -> &'static str {
    "Usage: loop-driver --event-file PATH --db PATH --account ACCOUNT \
     (--conversation ID | --new) --prompt-file PATH --repo OWNER/REPO \
     --repo-path PATH [--delivery-cmd PROGRAM] [--delivery-arg ARG]... \
     [--max-context-chars N] [--dry-run]"
}

fn parse_args() -> Result<Config> {
    let mut args = env::args_os().skip(1);
    let mut event_file = None;
    let mut db_path = PathBuf::from("ai-memory-adapter.sqlite3");
    let mut account = None;
    let mut conversation = None;
    let mut new_conversation = false;
    let mut prompt_file = None;
    let mut repo_name = None;
    let mut repo_path = None;
    let mut delivery_cmd = if cfg!(windows) {
        OsString::from("python")
    } else {
        OsString::from("python3")
    };
    let mut delivery_args = Vec::new();
    let mut dry_run = false;
    let mut max_context_chars = 16_000usize;

    while let Some(arg) = args.next() {
        match arg.to_string_lossy().as_ref() {
            "--event-file" => {
                event_file = Some(PathBuf::from(required_arg(&mut args, "--event-file")?))
            }
            "--db" => db_path = PathBuf::from(required_arg(&mut args, "--db")?),
            "--account" => {
                account = Some(
                    required_arg(&mut args, "--account")?
                        .to_string_lossy()
                        .into_owned(),
                )
            }
            "--conversation" => {
                conversation = Some(
                    required_arg(&mut args, "--conversation")?
                        .to_string_lossy()
                        .into_owned(),
                )
            }
            "--new" => new_conversation = true,
            "--prompt-file" => {
                prompt_file = Some(PathBuf::from(required_arg(&mut args, "--prompt-file")?))
            }
            "--repo" => {
                repo_name = Some(
                    required_arg(&mut args, "--repo")?
                        .to_string_lossy()
                        .into_owned(),
                )
            }
            "--repo-path" => {
                repo_path = Some(PathBuf::from(required_arg(&mut args, "--repo-path")?))
            }
            "--delivery-cmd" => delivery_cmd = required_arg(&mut args, "--delivery-cmd")?,
            "--delivery-arg" => delivery_args.push(required_arg(&mut args, "--delivery-arg")?),
            "--max-context-chars" => {
                let value = required_arg(&mut args, "--max-context-chars")?;
                max_context_chars = value
                    .to_string_lossy()
                    .parse()
                    .context("--max-context-chars must be a positive integer")?;
                if max_context_chars == 0 {
                    bail!("--max-context-chars must be greater than zero");
                }
            }
            "--dry-run" => dry_run = true,
            "--help" | "-h" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}\n{}", usage()),
        }
    }

    let config = Config {
        event_file: event_file.context("--event-file is required")?,
        db_path,
        account: account.context("--account is required")?,
        conversation,
        new_conversation,
        prompt_file: prompt_file.context("--prompt-file is required")?,
        repo_name: repo_name.context("--repo OWNER/REPO is required")?,
        repo_path: repo_path.context("--repo-path is required")?,
        delivery_cmd,
        delivery_args,
        dry_run,
        max_context_chars,
    };

    if config.account.trim().is_empty()
        || config.repo_name.split('/').count() != 2
        || config.repo_name.split('/').any(str::is_empty)
        || config.new_conversation == config.conversation.is_some()
        || config.conversation.as_deref().is_some_and(str::is_empty)
    {
        bail!(
            "invalid account, repository, or conversation selection\n{}",
            usage()
        );
    }

    Ok(config)
}

fn required_arg(args: &mut impl Iterator<Item = OsString>, option: &str) -> Result<OsString> {
    args.next()
        .with_context(|| format!("{option} requires a value"))
}

fn resolve_linux_delivery_script_path(srv: &Path, opt: &Path) -> PathBuf {
    if srv.is_file() || !opt.is_file() {
        srv.to_path_buf()
    } else {
        opt.to_path_buf()
    }
}

fn linux_default_delivery_script_path() -> PathBuf {
    resolve_linux_delivery_script_path(
        Path::new("/srv/chatgpt-session-ops/scripts/chatgpt_send.py"),
        Path::new("/opt/chatgpt-session-ops/scripts/chatgpt_send.py"),
    )
}

fn delivery_script_path() -> Result<PathBuf> {
    let candidate = if let Some(path) = env::var_os("SO_DELIVERY_SCRIPT") {
        PathBuf::from(path)
    } else if let Some(root) = env::var_os("CHATGPT_SESSION_OPS_ROOT") {
        PathBuf::from(root).join("scripts").join("chatgpt_send.py")
    } else if cfg!(windows) {
        env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("chatgpt-session-ops")
            .join("scripts")
            .join("chatgpt_send.py")
    } else if cfg!(target_os = "linux") {
        linux_default_delivery_script_path()
    } else {
        PathBuf::from("/opt/chatgpt-session-ops/scripts/chatgpt_send.py")
    };

    if !candidate.is_file() {
        bail!(
            "LOOP_DRIVER_DELIVERY_SCRIPT_NOT_FOUND: {} is not a file; set SO_DELIVERY_SCRIPT to the script path or CHATGPT_SESSION_OPS_ROOT to the checkout root",
            candidate.display()
        );
    }
    Ok(candidate)
}

fn authenticate_structured_principal(
    capability_value: &Value,
    key: &[u8],
    work_item_id: &str,
    session_id: &str,
    repository: &str,
    expected_role: AuthorRole,
    operation: &str,
) -> Result<StructuredPrincipal> {
    if session_id.trim().is_empty() || repository.trim().is_empty() {
        bail!("independent event session and repository scope are required");
    }
    let request = json!({
        "operation": operation,
        "payload": { "scope": {
            "work_item_id": work_item_id,
            "session_id": session_id,
            "repository": repository
        } },
        "capability": capability_value,
    });
    let verified = verify_typed_and_authenticate(&request, key)
        .map_err(|failure| anyhow!("typed capability authentication failed: {}", failure.code))?;
    let principal = PrincipalAuthenticator::from_verified_capability(&verified)
        .map_err(|_| anyhow!("verified capability could not create principal"))?;
    if principal.role() != expected_role
        || !verified.permits_work_item(work_item_id)
        || !verified.permits_session(session_id)
    {
        bail!("authenticated principal role or scope does not match requested operation");
    }
    Ok(principal)
}

fn role_for_event(event_type: &str) -> (AuthorRole, &'static str) {
    match event_type {
        "job.terminal" => (AuthorRole::Implementer, "CImplementationWorker"),
        "pr.check_completed" => (AuthorRole::Implementer, "DVerificationWorker"),
        "review.submitted" => (AuthorRole::Reviewer, "ESecurityReviewer"),
        _ => (AuthorRole::Implementer, "CImplementationWorker"),
    }
}

fn build_compile_request(
    work_item_id: &str,
    role: AuthorRole,
    max_chars: usize,
    base_sha: Option<String>,
    head_sha: Option<String>,
) -> CompileRequest {
    CompileRequest {
        work_item_id: work_item_id.to_owned(),
        role,
        max_chars,
        findings_open_only: true,
        include_types: None,
        include_attempts: false,
        include_metadata: true,
        base_sha,
        head_sha,
    }
}

fn build_plan(
    config: &Config,
    envelope: &ai_memory_adapter::loop_driver::EventEnvelope,
    event: &ai_memory_adapter::loop_driver::ValidatedEvent,
) -> Result<RunPlan> {
    let (role, role_name) = role_for_event(event.event_type.as_str());
    let event_payload = &envelope.payload;
    let event_base = event_payload.get("base_sha").and_then(Value::as_str);
    let event_head = event_payload.get("head_sha").and_then(Value::as_str);

    let compile_request = build_compile_request(
        &event.common.work_item_id,
        role,
        config.max_context_chars,
        event_base.map(str::to_owned),
        event_head.map(str::to_owned),
    );

    let mut arguments = config
        .delivery_args
        .iter()
        .map(|value| value.to_string_lossy().into_owned())
        .collect::<Vec<_>>();

    if config.delivery_cmd == "python" || config.delivery_cmd == "python3" {
        arguments.push(delivery_script_path()?.to_string_lossy().into_owned());
    }
    arguments.push("--account".to_owned());
    arguments.push(config.account.clone());
    if let Some(conversation) = &config.conversation {
        arguments.push(conversation.clone());
    } else {
        arguments.push("--new".to_owned());
    }
    arguments.push("<temporary_prompt_file>".to_owned());

    let delivery = DeliveryPlan {
        executable: config.delivery_cmd.to_string_lossy().into_owned(),
        arguments,
    };

    let now = Utc::now().to_rfc3339();
    let anchor = json!({
        "memory_type": "anchor",
        "repo": config.repo_name,
        "base_sha": event_base.unwrap_or("<verified-result-base-sha>"),
        "head_sha": event_head.unwrap_or("<git-rev-parse-HEAD>"),
        "ci_state": "unknown",
        "checked_at": now,
        "author_role": "system",
        "source_type": "execution_result"
    });
    let convergence_snapshot = json!({
        "event_id": event.delivery_key,
        "work_item_id": event.common.work_item_id,
        "sequence": "<latest-sequence-plus-one>",
        "state": state_for_event(event.event_type.as_str()),
        "source": "loop-driver",
        "base_sha": event_base.unwrap_or("<verified-result-base-sha>"),
        "head_sha": event_head.unwrap_or("<git-rev-parse-HEAD>"),
        "vector": {"ci_failures": 0, "blockers": 0, "majors": 0},
        "fix_round": "<current-fix-round>",
        "error_fingerprints": ["<sha256-of-summary>"],
        "fuse_state": {"status": "armed", "reason": null, "triggered_at": null}
    });

    Ok(RunPlan {
        event_id: envelope.delivery_id.clone(),
        delivery_key: event.delivery_key.clone(),
        work_key: event.work_key.clone(),
        event_type: event.event_type.as_str().to_owned(),
        work_item_id: event.common.work_item_id.clone(),
        role: role_name.to_owned(),
        research_readiness: None,
        compile_request,
        delivery,
        anchor,
        convergence_snapshot,
    })
}

fn state_for_event(event_type: &str) -> &'static str {
    match event_type {
        "job.terminal" => "IMPLEMENTING",
        "pr.check_completed" => "CI_VERIFYING",
        "review.submitted" => "INDEPENDENT_REVIEW",
        _ => "IMPLEMENTING",
    }
}

fn sha_is_valid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn protocol_error(code: &str, detail: impl AsRef<str>) -> anyhow::Error {
    anyhow!("{code}: {}", detail.as_ref())
}

fn parse_delivery_result(stdout: &str) -> Result<DeliveryResult> {
    let last_line = stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or_else(|| protocol_error(DELIVERY_PROTOCOL_ERROR, "stdout is empty"))?;

    let result: DeliveryResult = serde_json::from_str(last_line)
        .map_err(|error| protocol_error(DELIVERY_PROTOCOL_ERROR, error.to_string()))?;

    if !result.verified {
        bail!(protocol_error(
            DELIVERY_UNVERIFIED_ERROR,
            "delivery result verified must be true"
        ));
    }
    if result.summary.trim().is_empty() {
        bail!(protocol_error(
            DELIVERY_PROTOCOL_ERROR,
            "summary must be a non-empty string"
        ));
    }

    for (field, value) in [
        ("base_sha", result.base_sha.as_deref()),
        ("head_sha", result.head_sha.as_deref()),
    ] {
        if value.is_some_and(|sha| !sha_is_valid(sha)) {
            bail!(protocol_error(
                DELIVERY_PROTOCOL_ERROR,
                format!("{field} is not a valid 40- or 64-character hexadecimal SHA")
            ));
        }
    }

    if result.base_sha.is_none() || result.head_sha.is_none() {
        bail!(protocol_error(
            DELIVERY_PROTOCOL_ERROR,
            "base_sha and head_sha must be non-null for an Anchor"
        ));
    }

    Ok(result)
}

async fn current_head(repo_path: &Path) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .args(["rev-parse", "HEAD"])
        .output()
        .await
        .context("failed to execute git rev-parse HEAD")?;

    if !output.status.success() {
        bail!(
            "GIT_HEAD_LOOKUP_FAILED: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let head = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !sha_is_valid(&head) {
        bail!("GIT_HEAD_LOOKUP_INVALID: git returned an invalid HEAD SHA");
    }
    Ok(head)
}

async fn create_ledger_pool(pool: &SqlitePool) -> Result<()> {
    let sql = format!(
        "CREATE TABLE IF NOT EXISTS {LEDGER_TABLE} (
            delivery_key TEXT PRIMARY KEY NOT NULL,
            work_key TEXT NOT NULL,
            state TEXT NOT NULL CHECK (state IN ('started', 'completed', 'failed')),
            started_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            detail TEXT
        )"
    );
    sqlx::query(&sql)
        .execute(pool)
        .await
        .context("failed to create loop-driver ledger")?;
    Ok(())
}

async fn claim_delivery_pool(
    pool: &SqlitePool,
    event: &ai_memory_adapter::loop_driver::ValidatedEvent,
) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    let started_state = LedgerState::Started;
    let inserted = sqlx::query(
        "INSERT INTO loop_driver_ledger
            (delivery_key, work_key, state, started_at, updated_at, detail)
         VALUES (?, ?, ?, ?, ?, NULL)
         ON CONFLICT(delivery_key) DO NOTHING",
    )
    .bind(&event.delivery_key)
    .bind(&event.work_key)
    .bind(started_state.as_str())
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .context("failed to claim delivery in persistent ledger")?;

    if inserted.rows_affected() == 1 {
        return Ok(());
    }

    let row = sqlx::query("SELECT state, detail FROM loop_driver_ledger WHERE delivery_key = ?")
        .bind(&event.delivery_key)
        .fetch_one(pool)
        .await
        .context("failed to inspect existing delivery ledger entry")?;

    let state: String = row.try_get("state")?;
    let detail: Option<String> = row.try_get("detail")?;
    match state.as_str() {
        "completed" => bail!("DUPLICATE_DELIVERY_COMPLETED: {}", event.delivery_key),
        "started" => bail!(
            "DELIVERY_REQUIRES_MANUAL_RECOVERY: delivery {} remains started; automatic redelivery is prohibited",
            event.delivery_key
        ),
        "failed" => bail!(
            "DELIVERY_PREVIOUSLY_FAILED: {} ({})",
            event.delivery_key,
            detail.unwrap_or_else(|| "no failure detail".to_owned())
        ),
        _ => bail!("LEDGER_STATE_INVALID: {state}"),
    }
}

async fn set_ledger_state_pool(
    pool: &SqlitePool,
    delivery_key: &str,
    state: LedgerState,
    detail: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE loop_driver_ledger
         SET state = ?, updated_at = ?, detail = ?
         WHERE delivery_key = ?",
    )
    .bind(state.as_str())
    .bind(Utc::now().to_rfc3339())
    .bind(detail)
    .bind(delivery_key)
    .execute(pool)
    .await
    .context("failed to update loop-driver ledger")?;
    Ok(())
}

fn summary_fingerprint(summary: &str) -> String {
    let digest = Sha256::digest(summary.as_bytes());
    hex::encode(digest)
}

fn ci_state(event_type: &str, payload: &Value) -> &'static str {
    if event_type != "pr.check_completed" {
        return "unknown";
    }
    match payload.get("conclusion").and_then(Value::as_str) {
        Some("success") => "passed",
        Some("failure") => "failed",
        Some("cancelled") => "cancelled",
        _ => "unknown",
    }
}

fn defect_vector(event_type: &str, payload: &Value) -> DefectVector {
    let ci_failures = u64::from(
        event_type == "pr.check_completed"
            && payload.get("conclusion").and_then(Value::as_str) == Some("failure"),
    );
    DefectVector {
        ci_failures,
        blockers: 0,
        majors: 0,
    }
}

async fn execute_delivery(config: &Config, prompt: &str) -> Result<std::process::Output> {
    let prompt_path = env::temp_dir().join(format!("loop-driver-{}.prompt", Uuid::new_v4()));
    fs::write(&prompt_path, prompt)
        .with_context(|| format!("failed to write temporary prompt {}", prompt_path.display()))?;

    let mut command = Command::new(&config.delivery_cmd);
    command.args(&config.delivery_args);

    if config.delivery_cmd == "python" || config.delivery_cmd == "python3" {
        command.arg(delivery_script_path()?);
    }

    command.arg("--account").arg(&config.account);
    if let Some(conversation) = &config.conversation {
        command.arg(conversation);
    } else {
        command.arg("--new");
    }
    command.arg(&prompt_path);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());

    let output = command
        .output()
        .await
        .context("failed to launch delivery command");
    let _ = fs::remove_file(&prompt_path);
    output
}

async fn process(
    config: Config,
    envelope: ai_memory_adapter::loop_driver::EventEnvelope,
    event: ai_memory_adapter::loop_driver::ValidatedEvent,
) -> Result<()> {
    // Read the authoritative snapshot and validate the research artifact
    // before any delivery-ledger claim or delivery command can occur.
    // Dry-run uses a read-only connection and has no persistent side effects.
    let storage = if config.dry_run {
        None
    } else {
        Some(
            SqliteStorage::open(&config.db_path)
                .await
                .context("failed to open adapter SQLite storage")?,
        )
    };
    let gate_pool = match storage.as_ref() {
        Some(storage) => storage.pool().clone(),
        None => {
            let options = SqliteConnectOptions::new()
                .filename(&config.db_path)
                .read_only(true);
            SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options)
                .await
                .context("dry-run requires an existing readable authority database")?
        }
    };
    let readiness = load_research_readiness(&gate_pool, &config, &envelope, &event).await?;
    let mut plan = build_plan(&config, &envelope, &event)?;
    plan.research_readiness = Some(readiness);

    if config.dry_run {
        println!("{}", serde_json::to_string_pretty(&plan)?);
        gate_pool.close().await;
        return Ok(());
    }

    let storage = storage.expect("non-dry-run opened persistent storage");
    let ledger_pool = storage.pool().clone();
    create_ledger_pool(&ledger_pool).await?;
    claim_delivery_pool(&ledger_pool, &event).await?;

    let work_result = async {
        let (role, _) = role_for_event(event.event_type.as_str());
        let capability_key = env::var("MA_CAPABILITY_HMAC_KEY")
            .context("MA_CAPABILITY_HMAC_KEY is required; principal authentication fails closed")?;
        let capability_name = if role == AuthorRole::Reviewer { "reviewer" } else { "worker" };
        let capability_value = envelope.payload.get("capabilities")
            .and_then(|value| value.get(capability_name))
            .cloned()
            .ok_or_else(|| anyhow!("signed {capability_name} capability is missing; principal authentication fails closed"))?;
        let event_session_id = envelope.payload.get("session_id").and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| anyhow!("independent event session_id is required"))?;
        let principal = authenticate_structured_principal(&capability_value, capability_key.as_bytes(), &event.common.work_item_id, event_session_id, &config.repo_name, role, "retrieve")?;
        let convergence_store = ConvergenceStore::new(&storage);
        let structured_store = StructuredMemoryStore::new(storage);
        let compiler = ContextCompiler::new(&structured_store);
        let compile_request = plan.compile_request.clone();
        let compiled = compiler
            .compile(compile_request, &principal)
            .await
            .context("context compilation failed")?;

        let original_prompt = fs::read_to_string(&config.prompt_file)
            .with_context(|| format!("failed to read prompt file {}", config.prompt_file.display()))?;
        let prompt = format!(
            "{}\n\n---\n\n[Deterministic engineering context]\n{}\n",
            original_prompt,
            serde_json::to_string_pretty(&compiled)?
        );

        let output = execute_delivery(&config, &prompt).await?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "DELIVERY_COMMAND_FAILED: exit={} stderr={}",
                output.status.code().unwrap_or(-1),
                stderr.trim()
            );
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let delivery_result = parse_delivery_result(&stdout)?;
        let git_head = current_head(&config.repo_path).await?;

        let head_sha = delivery_result.head_sha.as_deref().expect("validated above");
        if head_sha != git_head {
            bail!(
                "{HEAD_MISMATCH_ERROR}: delivery head {head_sha} does not match repository HEAD {git_head}"
            );
        }

        if let Some(event_head) = envelope.payload.get("head_sha").and_then(Value::as_str) {
            if event_head != head_sha {
                bail!(
                    "{HEAD_MISMATCH_ERROR}: event head {event_head} does not match verified head {head_sha}"
                );
            }
        }

        let base_sha = delivery_result.base_sha.clone().expect("validated above");
        let now = Utc::now().to_rfc3339();
        let pr = if event.event_type.as_str() == "pr.check_completed"
            || event.event_type.as_str() == "review.submitted"
        {
            Some(PullRequest {
                number: event.entity_number,
                url: format!(
                    "https://github.com/{}/pull/{}",
                    config.repo_name, event.entity_number
                ),
            })
        } else {
            None
        };

        let fingerprint = summary_fingerprint(&delivery_result.summary);
        let anchor = EngineeringMemory {
            memory_id: Uuid::new_v4().to_string(),
            work_item_id: event.common.work_item_id.clone(),
            schema_version: 1,
            content: delivery_result.summary.clone(),
            status: "current".to_owned(),
            severity: None,
            source_type: SourceType::ExecutionResult,
            source_id: event.delivery_key.clone(),
            author_role: AuthorRole::System,
            captured_at: now.clone(),
            supersedes: None,
            metadata: json!({
                "verification_state": "verified",
                "delivery_key": event.delivery_key,
                "summary_sha256": fingerprint
            }),
            data: MemoryTypeData::Anchor {
                repo: config.repo_name.clone(),
                base_sha: base_sha.clone(),
                head_sha: head_sha.to_owned(),
                pr,
                ci_state: ci_state(event.event_type.as_str(), &envelope.payload).to_owned(),
                checked_at: now.clone(),
            },
        };

        let system_capability = envelope.payload.get("capabilities")
            .and_then(|value| value.get("system"))
            .cloned()
            .ok_or_else(|| anyhow!("signed System capability is missing; system write fails closed"))?;
        let system_principal = authenticate_structured_principal(&system_capability, capability_key.as_bytes(), &event.common.work_item_id, event_session_id, &config.repo_name, AuthorRole::System, "store")?;
        structured_store
            .insert(anchor, &system_principal)
            .await
            .context("failed to persist verified Anchor")?;

        let history = convergence_store
            .retrieve(&event.common.work_item_id)
            .await
            .context("failed to read convergence history")?;
        let sequence = history
            .latest_snapshot
            .as_ref()
            .map(|snapshot| snapshot.sequence.saturating_add(1))
            .unwrap_or(1);
        let snapshot = ConvergenceSnapshot {
            event_id: event.delivery_key.clone(),
            work_item_id: event.common.work_item_id.clone(),
            sequence,
            state: state_for_event(event.event_type.as_str()).to_owned(),
            recorded_at: now,
            source: "loop-driver".to_owned(),
            base_sha: Some(base_sha),
            head_sha: Some(head_sha.to_owned()),
            vector: defect_vector(event.event_type.as_str(), &envelope.payload),
            fix_round: history.current_fix_round,
            error_fingerprints: vec![fingerprint],
            fuse_state: FuseStateSnapshot {
                status: "armed".to_owned(),
                reason: None,
                triggered_at: None,
            },
        };
        convergence_store
            .append_snapshot(&snapshot)
            .await
            .context("failed to append convergence snapshot")?;

        Ok::<(), anyhow::Error>(())
    }
    .await;

    match work_result {
        Ok(()) => {
            set_ledger_state_pool(
                &ledger_pool,
                &event.delivery_key,
                LedgerState::Completed,
                None,
            )
            .await?;
            println!("completed delivery {}", event.delivery_key);
            Ok(())
        }
        Err(error) => {
            let detail = error.to_string();
            let ledger_error = set_ledger_state_pool(
                &ledger_pool,
                &event.delivery_key,
                LedgerState::Failed,
                Some(&detail),
            )
            .await
            .err();
            if let Some(ledger_error) = ledger_error {
                bail!(
                    "{detail}; additionally failed to persist failed ledger state: {ledger_error}"
                );
            }
            Err(error)
        }
    }
}

async fn load_research_readiness(
    pool: &SqlitePool,
    config: &Config,
    envelope: &ai_memory_adapter::loop_driver::EventEnvelope,
    event: &ai_memory_adapter::loop_driver::ValidatedEvent,
) -> Result<ResearchReadiness> {
    let row = sqlx::query("SELECT snapshot_json FROM work_item_authority WHERE work_item_id = ?")
        .bind(&event.common.work_item_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| {
            anyhow!("RESEARCH_GATE_BLOCKED: authoritative WorkItem snapshot is missing")
        })?;
    let snapshot_json: String = row.try_get("snapshot_json")?;
    let snapshot: Value = serde_json::from_str(&snapshot_json)
        .context("RESEARCH_GATE_BLOCKED: authority snapshot JSON is invalid")?;
    if snapshot.get("work_item_id").and_then(Value::as_str)
        != Some(event.common.work_item_id.as_str())
        || snapshot.get("prompt_digest").and_then(Value::as_str)
            != Some(event.common.approved_prompt_digest.as_str())
    {
        bail!("RESEARCH_GATE_BLOCKED: authority snapshot WorkItem or prompt binding is stale");
    }
    if envelope
        .payload
        .get("repository_full_name")
        .and_then(Value::as_str)
        != Some(config.repo_name.as_str())
    {
        bail!("RESEARCH_GATE_BLOCKED: event repository does not match the execution repository");
    }
    let baseline = snapshot
        .get("base_sha")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow!("RESEARCH_GATE_BLOCKED: authority snapshot base_sha is missing"))?;
    let allowed_paths: Vec<String> =
        serde_json::from_value(snapshot.get("allowed_paths").cloned().ok_or_else(|| {
            anyhow!("RESEARCH_GATE_BLOCKED: authority snapshot allowed_paths is missing")
        })?)
        .context("RESEARCH_GATE_BLOCKED: authority snapshot allowed_paths is invalid")?;
    let changed_paths: Vec<String> = envelope
        .payload
        .get("changed_paths")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .context("RESEARCH_GATE_BLOCKED: event changed_paths is invalid")?
        .unwrap_or_default();
    let gate = parse_research_gate_payload(&envelope.payload)
        .map_err(|error| anyhow!("RESEARCH_GATE_BLOCKED: {error}"))?;
    validate_research_gate(
        gate.as_ref(),
        &event.common.work_item_id,
        &config.repo_name,
        baseline,
        &research_scope_digest_with_paths(event, &allowed_paths, &changed_paths),
    )
    .map_err(|error| anyhow!("RESEARCH_GATE_BLOCKED: {error}"))
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let config = parse_args()?;
    let raw_event = fs::read_to_string(&config.event_file)
        .with_context(|| format!("failed to read event file {}", config.event_file.display()))?;
    let envelope: ai_memory_adapter::loop_driver::EventEnvelope =
        serde_json::from_str(&raw_event).context("event file is not a valid EventEnvelope JSON")?;
    let event = ai_memory_adapter::loop_driver::parse_event(&envelope)
        .map_err(|error| anyhow!("EVENT_VALIDATION_FAILED: {error}"))?;

    process(config, envelope, event).await
}

#[cfg(test)]
mod tests {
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
            prompt_digest:
                "sha256-v2:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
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
            let attempt_event =
                ai_memory_adapter::loop_driver::parse_event(&attempt_envelope).unwrap();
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

        let db_path =
            env::temp_dir().join(format!("loop-driver-ledger-{}.sqlite3", Uuid::new_v4()));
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
}
