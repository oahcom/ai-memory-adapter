mod collectors;
mod normalize;

pub use normalize::{failure_fingerprint, IntakeError, IntakeReport};

use crate::convergence::sha256;
use collectors::*;
use normalize::*;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub fn generate(
    snapshot_dir: &Path,
    since: &str,
    until: &str,
    output: &Path,
) -> Result<IntakeReport, IntakeError> {
    parse_utc_timestamp(since)?;
    parse_utc_timestamp(until)?;
    if since > until {
        return Err(IntakeError::invalid(
            "TIME_WINDOW_INVALID",
            "since must be less than or equal to until",
        ));
    }

    let mut snapshot = BTreeMap::new();
    for filename in SNAPSHOT_FILES {
        let value = read_json(snapshot_dir, filename)?;
        snapshot.insert(filename.to_owned(), value);
    }

    let pr = snapshot
        .get("pull-request.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "pull-request.json missing"))?;
    validate_pull_request(pr)?;

    let head_sha = required_string(pr, "head_sha")?;
    let check_runs_value = snapshot
        .get("check-runs.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "check-runs.json missing"))?;
    let check_runs = required_array(check_runs_value, "check_runs")?;

    let latest_ids = latest_check_run_ids(check_runs, head_sha, since, until)?;
    let annotations = snapshot
        .get("annotations.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "annotations.json missing"))?;
    validate_annotations(annotations, check_runs, &latest_ids)?;

    validate_reviews(&snapshot, since, until)?;

    let transitions_value = snapshot
        .get("transitions.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "transitions.json missing"))?;
    let transitions = collect_transitions(transitions_value, since, until)?;
    if transitions.is_empty() {
        write_fail_closed(output)?;
        return Err(IntakeError::incomplete(
            "TRANSITIONS_EMPTY",
            "no transition journal entries exist in the requested window",
        ));
    }

    let findings = collect_findings(&snapshot)?;
    let frozen_findings = findings.clone();

    let changed_paths_value = snapshot
        .get("changed-paths.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "changed-paths.json missing"))?;
    let mut changed_paths = Vec::new();
    for path in required_array(changed_paths_value, "changed_paths")? {
        let path = path.as_str().ok_or_else(|| {
            IntakeError::invalid("CHANGED_PATH_TYPE", "changed path must be a string")
        })?;
        changed_paths.push(safe_repo_path(path)?);
    }
    changed_paths.sort();
    changed_paths.dedup();

    // Preserve the original bounded-fix path guard: every transition entering
    // BOUNDED_FIX triggers validation, regardless of its `from` state.
    if transitions
        .iter()
        .any(|transition| transition.value.get("to").and_then(Value::as_str) == Some("BOUNDED_FIX"))
    {
        let frozen_paths: BTreeSet<String> = frozen_findings
            .iter()
            .map(|finding| finding.path.clone())
            .collect();
        for path in &changed_paths {
            if !frozen_paths.contains(path) {
                return Err(IntakeError::invalid(
                    "BOUNDED_FIX_PATH_EXPANSION",
                    format!("changed path {path} is outside the frozen finding path set"),
                ));
            }
        }
    }

    let (ci_failures, error_fingerprints) = collect_ci_failures(check_runs, &latest_ids)?;

    let evidence = json!({
        "contract": "ai-memory-adapter/convergence-intake",
        "version": 1,
        "time_window": {"since": since, "until": until},
        "pull_request": pr,
        "snapshot_files": SNAPSHOT_FILES.iter().map(|name| {
            let path = snapshot_dir.join(name);
            let bytes = fs::read(path).unwrap_or_default();
            (name.to_string(), sha256(&bytes))
        }).collect::<BTreeMap<_, _>>(),
        "transition_count": transitions.len(),
        "latest_check_run_ids": latest_ids.iter().copied().collect::<Vec<_>>(),
        "finding_identities": frozen_findings.iter().map(Finding::identity).collect::<Vec<_>>()
    });
    let evidence_bytes = serde_json::to_vec_pretty(&evidence)
        .map_err(|error| IntakeError::invalid("EVIDENCE_SERIALIZE", error.to_string()))?;

    let output_parent = output.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(output_parent)
        .map_err(|error| IntakeError::io(format!("cannot create output directory: {error}")))?;
    let evidence_path = output_parent.join("convergence-intake-evidence.json");
    fs::write(&evidence_path, &evidence_bytes)
        .map_err(|error| IntakeError::io(format!("cannot write evidence sidecar: {error}")))?;

    let evidence_hash = sha256(&evidence_bytes);
    let evidence_name = evidence_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| IntakeError::invalid("EVIDENCE_PATH", "evidence filename is not UTF-8"))?;

    let artifact = json!({
        "path": evidence_name,
        "type": "convergence-intake-evidence-v1",
        "sha256": evidence_hash,
        "producer": "convergence-intake-v1"
    });

    let mut events = Vec::new();
    let mut freeze_written = false;
    for transition in &transitions {
        let is_first_freeze = !freeze_written
            && transition.value.get("from").and_then(Value::as_str) == Some("INDEPENDENT_REVIEW")
            && transition.value.get("to").and_then(Value::as_str) == Some("BOUNDED_FIX");

        // Status records are conclusions of an independent review. Matching
        // head SHA and round alone must never attach them to implementation
        // or other non-review transitions.
        let is_review_conclusion =
            transition.value.get("from").and_then(Value::as_str) == Some("INDEPENDENT_REVIEW");
        let finding_statuses = if is_review_conclusion {
            collect_finding_statuses(&snapshot, transition)?
        } else {
            Vec::new()
        };

        events.push(build_event(
            transition,
            &artifact,
            &findings,
            if is_first_freeze {
                Some(&frozen_findings)
            } else {
                None
            },
            &ci_failures,
            &error_fingerprints,
            &changed_paths,
            is_first_freeze,
            &finding_statuses,
        )?);
        if is_first_freeze {
            freeze_written = true;
        }
    }

    let gate_input = json!({
        "schema_version": 1,
        "events": events
    });
    let serialized = serde_json::to_vec_pretty(&gate_input)
        .map_err(|error| IntakeError::invalid("GATE_INPUT_SERIALIZE", error.to_string()))?;
    fs::write(output, serialized)
        .map_err(|error| IntakeError::io(format!("cannot write gate input: {error}")))?;

    Ok(IntakeReport {
        event_count: transitions.len(),
        evidence_path,
        evidence_sha256: evidence_hash,
    })
}

pub fn generate_fail_closed(output: &Path) -> Result<(), IntakeError> {
    write_fail_closed(output)
}
