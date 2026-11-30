use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use ai_memory_adapter::convergence_intake::{generate, generate_fail_closed, IntakeError};

fn usage() -> &'static str {
    "usage: convergence-intake --snapshot-dir DIR --since RFC3339 --until RFC3339 --output FILE"
}

fn parse_args() -> Result<(PathBuf, String, String, PathBuf), IntakeError> {
    let mut snapshot_dir = None;
    let mut since = None;
    let mut until = None;
    let mut output = None;

    let mut args = env::args().skip(1);
    while let Some(argument) = args.next() {
        if argument == "--help" || argument == "-h" {
            println!("{}", usage());
            std::process::exit(0);
        }

        let value = args.next().ok_or_else(|| {
            IntakeError::invalid(
                "ARGUMENT_VALUE",
                format!("missing value for {argument}; {}", usage()),
            )
        })?;

        match argument.as_str() {
            "--snapshot-dir" => snapshot_dir = Some(PathBuf::from(value)),
            "--since" => since = Some(value),
            "--until" => until = Some(value),
            "--output" => output = Some(PathBuf::from(value)),
            _ => {
                return Err(IntakeError::invalid(
                    "ARGUMENT_UNKNOWN",
                    format!("unknown argument {argument}; {}", usage()),
                ));
            }
        }
    }

    Ok((
        snapshot_dir.ok_or_else(|| {
            IntakeError::invalid(
                "ARGUMENT_REQUIRED",
                format!("--snapshot-dir is required; {}", usage()),
            )
        })?,
        since.ok_or_else(|| {
            IntakeError::invalid(
                "ARGUMENT_REQUIRED",
                format!("--since is required; {}", usage()),
            )
        })?,
        until.ok_or_else(|| {
            IntakeError::invalid(
                "ARGUMENT_REQUIRED",
                format!("--until is required; {}", usage()),
            )
        })?,
        output.ok_or_else(|| {
            IntakeError::invalid(
                "ARGUMENT_REQUIRED",
                format!("--output is required; {}", usage()),
            )
        })?,
    ))
}

fn run() -> Result<(), IntakeError> {
    let (snapshot_dir, since, until, output) = parse_args()?;
    match generate(&snapshot_dir, &since, &until, &output) {
        Ok(report) => {
            println!(
                "INTAKE: OK events={} evidence_sha256={}",
                report.event_count, report.evidence_sha256
            );
            Ok(())
        }
        Err(error) => {
            if error.is_incomplete() {
                generate_fail_closed(&output)?;
            }
            Err(error)
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("INTAKE: {}", error.message());
            ExitCode::from(error.exit_code() as u8)
        }
    }
}
