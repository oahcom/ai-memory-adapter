use ai_memory_adapter::convergence::{evaluate, sha256, Verdict};
use serde_json::Value;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

fn incomplete(code: &'static str) -> Verdict {
    Verdict::incomplete(code)
}

fn verify_evidence_object(evidence: &Value, base: &Path) -> Result<(), Verdict> {
    let path = evidence
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| incomplete("ARTIFACT_PATH_MISSING"))?;

    let expected = evidence
        .get("sha256")
        .and_then(Value::as_str)
        .ok_or_else(|| incomplete("ARTIFACT_SHA256_MISSING"))?;

    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Verdict::violation("ARTIFACT_SHA256_INVALID"));
    }

    let relative = Path::new(path);

    if relative.is_absolute()
        || relative.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(Verdict::violation("ARTIFACT_PATH_UNSAFE"));
    }

    let full_path = base.join(relative);

    let metadata =
        fs::symlink_metadata(&full_path).map_err(|_| incomplete("ARTIFACT_UNREADABLE"))?;

    if !metadata.file_type().is_file() {
        return Err(Verdict::violation("ARTIFACT_NOT_REGULAR_FILE"));
    }

    let bytes = fs::read(&full_path).map_err(|_| incomplete("ARTIFACT_UNREADABLE"))?;

    if sha256(&bytes) != expected.to_ascii_lowercase() {
        return Err(Verdict::violation("ARTIFACT_SHA256_MISMATCH"));
    }

    Ok(())
}

fn verify_nested_evidence(value: &Value, base: &Path) -> Result<(), Verdict> {
    match value {
        Value::Object(object) => {
            if object.contains_key("path")
                && object.contains_key("sha256")
                && object.contains_key("producer")
            {
                verify_evidence_object(value, base)?;
            }

            for child in object.values() {
                verify_nested_evidence(child, base)?;
            }
        }
        Value::Array(items) => {
            for child in items {
                verify_nested_evidence(child, base)?;
            }
        }
        _ => {}
    }

    Ok(())
}

fn run(input: &Path) -> Verdict {
    let bytes = match fs::read(input) {
        Ok(bytes) => bytes,
        Err(_) => return incomplete("INPUT_UNREADABLE"),
    };

    let document: Value = match serde_json::from_slice(&bytes) {
        Ok(document) => document,
        Err(_) => return incomplete("INPUT_JSON_INVALID"),
    };

    let base = input.parent().unwrap_or_else(|| Path::new("."));

    if let Err(verdict) = verify_nested_evidence(&document, base) {
        return verdict;
    }

    evaluate(&document)
}

fn main() -> ExitCode {
    let mut args = env::args_os();
    let _program = args.next();

    let input = match (args.next(), args.next()) {
        (Some(input), None) => PathBuf::from(input),
        _ => {
            println!("GATE: VERDICT=INCOMPLETE code=INPUT_ARGUMENT_INVALID");
            return ExitCode::from(2);
        }
    };

    let verdict = run(&input);

    for line in verdict.lines {
        println!("{line}");
    }

    ExitCode::from(verdict.code)
}
