//! Read-only GitHub fact collector for the research-gated loop-closure receipt gate.

use ai_memory_adapter::loop_closure::{
    observe_merge_receipt_with_research, validate_merge_receipt_research, LoopRun, MergeReceipt,
};
use ai_memory_adapter::loop_driver::ResearchGateArtifact;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::{env, path::PathBuf, process::Stdio};
use tokio::{fs, process::Command};

fn argument(args: &mut impl Iterator<Item = String>, name: &str) -> Result<String> {
    args.next()
        .with_context(|| format!("{name} requires a value"))
}

async fn gh_json(args: &[String]) -> Result<Value> {
    let output = Command::new("gh")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .context("failed to execute gh; install and authenticate GitHub CLI")?;
    if !output.status.success() {
        bail!(
            "gh command failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    serde_json::from_slice(&output.stdout).context("gh returned invalid JSON")
}

async fn run() -> Result<()> {
    let mut args = env::args().skip(1);
    let mut repo = None;
    let mut pr = None;
    let mut run_file = None;
    let mut expected_target = None;
    let mut research_file = None;
    let mut allowed_paths = Vec::new();
    let mut changed_paths = Vec::new();
    let mut previous_merged_at = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--repo" => repo = Some(argument(&mut args, "--repo")?),
            "--pr" => pr = Some(argument(&mut args, "--pr")?),
            "--run-json" => run_file = Some(PathBuf::from(argument(&mut args, "--run-json")?)),
            "--target-branch" => expected_target = Some(argument(&mut args, "--target-branch")?),
            "--research-gate" => {
                research_file = Some(PathBuf::from(argument(&mut args, "--research-gate")?))
            }
            "--allowed-path" => allowed_paths.push(argument(&mut args, "--allowed-path")?),
            "--changed-path" => changed_paths.push(argument(&mut args, "--changed-path")?),
            "--previous-merged-at" => {
                previous_merged_at =
                    Some(argument(&mut args, "--previous-merged-at")?.parse::<i64>()?);
            }
            "--help" | "-h" => {
                println!(
                    "Usage: merge-receipt-collector --repo OWNER/REPO --pr NUMBER --run-json PATH --target-branch BRANCH [--research-gate FILE] --allowed-path PATH... --changed-path PATH... [--previous-merged-at UNIX_SECONDS]"
                );
                return Ok(());
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    let repo = repo.context("--repo OWNER/REPO is required")?;
    let pr = pr.context("--pr NUMBER is required")?;
    let run_file = run_file.context("--run-json PATH is required")?;
    let expected_target = expected_target.context("--target-branch is required")?;
    if allowed_paths.is_empty() || changed_paths.is_empty() {
        bail!("at least one --allowed-path and --changed-path are required");
    }
    if repo.split('/').count() != 2
        || repo.split('/').any(str::is_empty)
        || pr.parse::<u64>().is_err()
    {
        bail!("invalid repository or pull request number");
    }

    let serialized = fs::read(&run_file)
        .await
        .with_context(|| format!("failed to read {}", run_file.display()))?;
    let run: LoopRun = serde_json::from_slice(&serialized).context("run JSON is not a LoopRun")?;
    if run.terminal_state != ai_memory_adapter::loop_closure::LoopState::MergeGated {
        bail!("receipt collection requires a MERGE_GATED LoopRun");
    }

    // Missing, unreadable, or malformed research evidence is not an operator
    // error that may be bypassed: pass None to the checked observer so it emits
    // BLOCKED/ResearchNotReady and never a merge artifact.
    let research: Option<ResearchGateArtifact> = match research_file {
        Some(path) => match fs::read(&path).await {
            Ok(bytes) => serde_json::from_slice(&bytes).ok(),
            Err(_) => None,
        },
        None => None,
    };
    if validate_merge_receipt_research(
        &run,
        research.as_ref(),
        &repo,
        &allowed_paths,
        &changed_paths,
    )
    .is_err()
    {
        let mut blocked = run;
        blocked.terminal_state = ai_memory_adapter::loop_closure::LoopState::Blocked;
        blocked.failure = Some(ai_memory_adapter::loop_closure::LoopFailure {
            code: ai_memory_adapter::loop_closure::LoopError::ResearchNotReady,
            blocked_at: ai_memory_adapter::loop_closure::LoopState::MergeGated,
        });
        blocked.merge_receipt = None;
        println!("{}", serde_json::to_string_pretty(&blocked)?);
        return Ok(());
    }

    let pr_args = vec![
        "pr".into(),
        "view".into(),
        pr,
        "--repo".into(),
        repo.clone(),
        "--json".into(),
        "baseRefName,headRefOid,mergedAt,mergeCommit".into(),
    ];
    let pr_data = gh_json(&pr_args).await?;
    let merged_at = match pr_data.get("mergedAt").and_then(Value::as_str) {
        Some(value) if !value.is_empty() => chrono::DateTime::parse_from_rfc3339(value)
            .context("GitHub mergedAt is not RFC3339")?
            .timestamp(),
        _ => {
            println!("{}", serde_json::to_string_pretty(&run)?);
            return Ok(());
        }
    };
    let merge_sha = pr_data
        .pointer("mergeCommit.oid")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .context("merged PR has no merge commit SHA")?
        .to_owned();
    let base_ref = pr_data
        .get("baseRefName")
        .and_then(Value::as_str)
        .context("PR response has no baseRefName")?
        .to_owned();
    let observed_head = pr_data
        .get("headRefOid")
        .and_then(Value::as_str)
        .context("PR response has no headRefOid")?
        .to_owned();

    let merge_commit = gh_json(&[
        "api".into(),
        format!("repos/{repo}/git/commits/{merge_sha}"),
    ])
    .await?;
    let merge_tree = merge_commit
        .pointer("tree.sha")
        .and_then(Value::as_str)
        .context("merge commit response has no tree SHA")?
        .to_owned();
    let head_commit = gh_json(&[
        "api".into(),
        format!("repos/{repo}/git/commits/{}", run.head_sha),
    ])
    .await?;
    let expected_tree = head_commit
        .pointer("tree.sha")
        .and_then(Value::as_str)
        .context("implementation HEAD response has no tree SHA")?
        .to_owned();

    let branch = gh_json(&["api".into(), format!("repos/{repo}/branches/{base_ref}")]).await?;
    let target_sha = branch
        .pointer("commit.sha")
        .and_then(Value::as_str)
        .context("target branch response has no commit SHA")?;
    let comparison = gh_json(&[
        "api".into(),
        format!("repos/{repo}/compare/{merge_sha}...{target_sha}"),
    ])
    .await?;
    let target_contains_merge = matches!(
        comparison.get("status").and_then(Value::as_str),
        Some("ahead" | "identical")
    );

    let checks = gh_json(&[
        "api".into(),
        "--paginate".into(),
        "--slurp".into(),
        format!("repos/{repo}/commits/{merge_sha}/check-runs"),
    ])
    .await?;
    let pages = checks
        .as_array()
        .context("paginated check-runs response is not an array")?;
    let check_runs = pages
        .iter()
        .flat_map(|page| {
            page.get("check_runs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .collect::<Vec<_>>();
    let ci_completed = !check_runs.is_empty()
        && check_runs
            .iter()
            .all(|check| check.get("status").and_then(Value::as_str) == Some("completed"));
    let ci_success = ci_completed
        && check_runs
            .iter()
            .all(|check| check.get("conclusion").and_then(Value::as_str) == Some("success"));

    let receipt = MergeReceipt {
        merge_commit_sha: Some(merge_sha),
        merge_commit_exists: true,
        merge_commit_tree_sha: Some(merge_tree),
        expected_head_tree_sha: expected_tree,
        merged_at_utc_unix_seconds: Some(merged_at),
        previous_merged_at_utc_unix_seconds: previous_merged_at,
        base_ref,
        expected_target_branch: expected_target,
        observed_head_sha: observed_head,
        target_branch_contains_merge: target_contains_merge,
        ci_completed,
        ci_success,
    };
    let observed = observe_merge_receipt_with_research(
        &run,
        &receipt,
        research.as_ref(),
        &repo,
        &allowed_paths,
        &changed_paths,
    );
    println!("{}", serde_json::to_string_pretty(&observed)?);
    Ok(())
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("merge-receipt-collector: {error:#}");
        std::process::exit(1);
    }
}
