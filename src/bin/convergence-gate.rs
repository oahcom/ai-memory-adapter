use ai_memory_adapter::{
    convergence::{
        evaluate_with_state, sha256, ConvergenceAction, ConvergenceActionDispatcher,
        EvaluationState, JsonlConvergenceActionDispatcher, Verdict,
    },
    storage::{ConvergenceStore, SqliteStorage},
};
use chrono::{SecondsFormat, Utc};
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

async fn run(
    input: &Path,
    db: Option<&Path>,
    work_item_id: Option<&str>,
    action_log: Option<&Path>,
) -> Verdict {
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

    let mut state = EvaluationState::new();
    let persisted = if let (Some(db_path), Some(work_item_id)) = (db, work_item_id) {
        let storage = match SqliteStorage::open(db_path).await {
            Ok(storage) => storage,
            Err(_) => return incomplete("CONVERGENCE_STORAGE_FAILED"),
        };
        let store = ConvergenceStore::new(&storage);
        match store.load_evaluation_state(work_item_id).await {
            Ok(Some(encoded)) => match serde_json::from_str::<EvaluationState>(&encoded) {
                Ok(restored) => state = restored,
                Err(_) => return incomplete("CONVERGENCE_STATE_INVALID"),
            },
            Ok(None) => {}
            Err(_) => return incomplete("CONVERGENCE_STORAGE_FAILED"),
        }
        Some((storage, store))
    } else {
        None
    };

    let verdict = evaluate_with_state(&document, &mut state);

    if let (Some((_, store)), Some(work_item_id)) = (persisted.as_ref(), work_item_id) {
        let encoded = match serde_json::to_string(&state) {
            Ok(encoded) => encoded,
            Err(_) => return incomplete("CONVERGENCE_STATE_SERIALIZATION_FAILED"),
        };
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        if store
            .save_evaluation_state(work_item_id, &encoded, &now)
            .await
            .is_err()
        {
            return incomplete("CONVERGENCE_STORAGE_FAILED");
        }
    }

    if let Some(action) = state.pending_action() {
        let action_log = action_log
            .map(Path::to_path_buf)
            .or_else(|| db.map(|path| path.with_extension("actions.jsonl")));
        if let Some(path) = action_log {
            let action_field = match action {
                "SESSION_ROTATE" => "summary_artifact",
                "CHANGE_STRATEGY" => "strategy_change",
                "ESCALATE_SPLIT" => "escalation",
                _ => return Verdict::violation("CONTROL_ACTION_INVALID"),
            };
            let event = document
                .get("events")
                .and_then(Value::as_array)
                .and_then(|events| {
                    events
                        .iter()
                        .rev()
                        .find(|event| event.get(action_field).is_some())
                });
            let Some(event) = event else {
                return incomplete("CONTROL_ACTION_PAYLOAD_MISSING");
            };
            let command = match ConvergenceAction::new(action, event) {
                Ok(command) => command,
                Err(verdict) => return verdict,
            };
            if JsonlConvergenceActionDispatcher::new(path)
                .dispatch(&command)
                .is_err()
            {
                return incomplete("CONTROL_ACTION_DISPATCH_FAILED");
            }
        }
    }

    verdict
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let mut input = None;
    let mut db = None;
    let mut work_item_id = None;
    let mut action_log = None;
    while let Some(argument) = args.next() {
        match argument.to_str() {
            Some("--db") => db = args.next().map(PathBuf::from),
            Some("--work-item-id") => {
                work_item_id = args.next().and_then(|value| value.into_string().ok())
            }
            Some("--action-log") => action_log = args.next().map(PathBuf::from),
            Some(value) if value.starts_with('-') => {
                println!("GATE: VERDICT=INCOMPLETE code=INPUT_ARGUMENT_INVALID");
                return ExitCode::from(2);
            }
            _ if input.is_none() => input = Some(PathBuf::from(argument)),
            _ => {
                println!("GATE: VERDICT=INCOMPLETE code=INPUT_ARGUMENT_INVALID");
                return ExitCode::from(2);
            }
        }
    }

    if input.is_none()
        || db.is_some() != work_item_id.is_some()
        || work_item_id.as_deref().is_some_and(str::is_empty)
    {
        println!("GATE: VERDICT=INCOMPLETE code=INPUT_ARGUMENT_INVALID");
        return ExitCode::from(2);
    }

    let verdict = run(
        input.as_deref().unwrap(),
        db.as_deref(),
        work_item_id.as_deref(),
        action_log.as_deref(),
    )
    .await;

    for line in verdict.lines {
        println!("{line}");
    }

    ExitCode::from(verdict.code)
}
