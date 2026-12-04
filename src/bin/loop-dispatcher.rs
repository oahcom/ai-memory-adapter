//! Production entry point for deterministic one-hop dispatch.
//!
//! This binary performs no model call, no network access, and no
//! publication side effect.
//!
//! It only parses queued events, applies durable deduplication,
//! reads authoritative snapshots, builds DecisionRequests and persists them.

use ai_memory_adapter::loop_dispatch::{
    connect_database, dispatch_pending, DispatchConfig, DispatchRole,
};
use ai_memory_adapter::loop_driver::Role;
use chrono::{DateTime, Utc};
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
Usage: loop-dispatcher --db PATH [OPTIONS]

Options:
  --db PATH             SQLite database path (required)
  --limit N             Maximum pending events (default: 100)
  --now RFC3339         Deterministic UTC clock override (default: current UTC)
  --role ROLE           Explicit role (default: c_implementation_worker)
                        Use 'auto' for fixed work_category routing.
  --deadline-secs N     Decision deadline in seconds (default: 900)
  --dry-run             Validate and plan without persisting event results
  -h, --help            Print this help

Roles:
  a_owner_arbiter
  b_architecture_authority
  c_implementation_worker
  d_verification_worker
  e_security_reviewer
  f_integration_worker
  g_release_authority
  h_evidence_auditor
  i_recovery_worker

Role auto-routing:
  implementation -> c_implementation_worker
  verification   -> d_verification_worker
  review         -> e_security_reviewer
  other          -> c_implementation_worker

Research readiness:
  Every dispatch requires a WorkItem-bound research_gate artifact in the event payload.
  Missing or stale research is rejected before DecisionRequest creation.
  Explicit --role and --role auto cannot bypass the research gate.

This binary performs no model call, no network access, and no publication side effect.
";

#[derive(Debug)]
struct Arguments {
    database: PathBuf,
    limit: i64,
    now: DateTime<Utc>,
    role: DispatchRole,
    deadline_secs: i64,
    dry_run: bool,
}

#[derive(Debug)]
enum CliError {
    Invalid(String),
    Runtime(String),
}

fn parse_positive_integer(name: &str, value: &str) -> Result<i64, CliError> {
    let parsed = value
        .parse::<i64>()
        .map_err(|_| CliError::Invalid(format!("{name} must be an integer")))?;

    if parsed <= 0 {
        return Err(CliError::Invalid(format!(
            "{name} must be greater than zero"
        )));
    }

    Ok(parsed)
}

fn parse_args() -> Result<Option<Arguments>, CliError> {
    let mut database = None;
    let mut limit = 100_i64;
    let mut now = Utc::now();
    let mut role = DispatchRole::Explicit(Role::CImplementationWorker);
    let mut deadline_secs = 900_i64;
    let mut dry_run = false;

    let mut args = env::args().skip(1);

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "--dry-run" => {
                dry_run = true;
            }
            "--db" => {
                let value = args
                    .next()
                    .ok_or_else(|| CliError::Invalid("--db requires a path".into()))?;
                database = Some(PathBuf::from(value));
            }
            "--limit" => {
                let value = args
                    .next()
                    .ok_or_else(|| CliError::Invalid("--limit requires a value".into()))?;
                limit = parse_positive_integer("--limit", &value)?;
            }
            "--deadline-secs" => {
                let value = args
                    .next()
                    .ok_or_else(|| CliError::Invalid("--deadline-secs requires a value".into()))?;
                deadline_secs = parse_positive_integer("--deadline-secs", &value)?;
            }
            "--now" => {
                let value = args.next().ok_or_else(|| {
                    CliError::Invalid("--now requires an RFC3339 timestamp".into())
                })?;

                now = DateTime::parse_from_rfc3339(&value)
                    .map_err(|error| {
                        CliError::Invalid(format!("invalid --now timestamp: {error}"))
                    })?
                    .with_timezone(&Utc);
            }
            "--role" => {
                let value = args
                    .next()
                    .ok_or_else(|| CliError::Invalid("--role requires a value".into()))?;

                role = if value == "auto" {
                    DispatchRole::ByWorkCategory
                } else {
                    DispatchRole::Explicit(
                        DispatchRole::parse(&value)
                            .map_err(|error| CliError::Invalid(error.to_string()))?,
                    )
                };
            }
            _ => {
                return Err(CliError::Invalid(format!("unknown argument: {argument}")));
            }
        }
    }

    let database = database.ok_or_else(|| CliError::Invalid("--db is required".into()))?;

    Ok(Some(Arguments {
        database,
        limit,
        now,
        role,
        deadline_secs,
        dry_run,
    }))
}

async fn run(arguments: Arguments) -> Result<(), CliError> {
    let pool = connect_database(&arguments.database)
        .await
        .map_err(|error| CliError::Runtime(error.to_string()))?;

    let config = DispatchConfig {
        limit: arguments.limit,
        now: arguments.now,
        role: arguments.role,
        deadline_secs: arguments.deadline_secs,
        dry_run: arguments.dry_run,
    };

    let report = dispatch_pending(&pool, &config)
        .await
        .map_err(|error| CliError::Runtime(error.to_string()))?;

    println!(
        "DISPATCH: examined={} dispatched={} duplicate={} rejected={} planned={} dry_run={}",
        report.examined,
        report.dispatched,
        report.duplicate,
        report.rejected,
        report.planned,
        arguments.dry_run
    );

    pool.close().await;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let arguments = match parse_args() {
        Ok(Some(arguments)) => arguments,
        Ok(None) => return ExitCode::SUCCESS,
        Err(CliError::Invalid(error)) => {
            eprintln!("DISPATCH: ARGUMENT_ERROR: {error}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
        Err(CliError::Runtime(error)) => {
            eprintln!("DISPATCH: RUNTIME_ERROR: {error}");
            return ExitCode::from(1);
        }
    };

    match run(arguments).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Invalid(error)) => {
            eprintln!("DISPATCH: ARGUMENT_ERROR: {error}");
            ExitCode::from(2)
        }
        Err(CliError::Runtime(error)) => {
            eprintln!("DISPATCH: RUNTIME_ERROR: {error}");
            ExitCode::from(1)
        }
    }
}
