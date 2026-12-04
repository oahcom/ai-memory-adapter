use super::normalize::*;
use crate::convergence::findings_hash;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub(super) fn collect_findings(
    snapshot: &BTreeMap<String, Value>,
) -> Result<Vec<Finding>, IntakeError> {
    let mut findings = Vec::new();

    for item in required_array(
        snapshot
            .get("findings.json")
            .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "findings.json missing"))?,
        "findings",
    )? {
        let severity = required_string(item, "severity")?;
        let severity = normalize_severity(severity).ok_or_else(|| {
            IntakeError::invalid(
                "FINDING_SEVERITY",
                format!("unsupported severity {severity}"),
            )
        })?;
        let code = required_string(item, "code")?.to_owned();
        let path = safe_repo_path(required_string(item, "path")?)?;
        findings.push(Finding {
            severity: severity.to_owned(),
            code,
            path,
        });
    }

    let comments = snapshot
        .get("review-comments.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "review-comments.json missing"))?;
    for comment in required_array(comments, "comments")? {
        let body = required_string(comment, "body")?;
        let path = safe_repo_path(required_string(comment, "path")?)?;
        if let Some((severity, code)) = parse_review_markers(body) {
            findings.push(Finding {
                severity,
                code,
                path,
            });
        }
    }

    let annotations = snapshot
        .get("annotations.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "annotations.json missing"))?;
    for record in required_array(annotations, "annotations")? {
        let items = required_array(record, "items")?;
        for annotation in items {
            if annotation.get("annotation_level").and_then(Value::as_str) != Some("failure") {
                continue;
            }
            let path = safe_repo_path(required_string(annotation, "path")?)?;
            let title = annotation
                .get("title")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .or_else(|| annotation.get("message").and_then(Value::as_str))
                .ok_or_else(|| {
                    IntakeError::invalid(
                        "ANNOTATION_MESSAGE",
                        "failure annotation has no title or message",
                    )
                })?;
            let code = annotation
                .get("code")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| stable_code("ANNOTATION", title));
            findings.push(Finding {
                severity: "MAJOR".to_owned(),
                code,
                path,
            });
        }
    }

    findings.sort_by_key(Finding::identity);
    findings.dedup_by(|left, right| left.identity() == right.identity());
    Ok(findings)
}

pub(super) fn check_run_id(value: &Value) -> Result<u64, IntakeError> {
    value.get("id").and_then(Value::as_u64).ok_or_else(|| {
        IntakeError::invalid("CHECK_RUN_ID", "check run id must be an unsigned integer")
    })
}

pub(super) fn latest_check_run_ids(
    check_runs: &[Value],
    head_sha: &str,
    since: &str,
    until: &str,
) -> Result<BTreeSet<u64>, IntakeError> {
    let mut latest: BTreeMap<(String, String), (String, u64)> = BTreeMap::new();

    for run in check_runs {
        let run_head = required_string(run, "head_sha")?;
        if run_head != head_sha {
            continue;
        }
        let completed_at = run
            .get("completed_at")
            .and_then(Value::as_str)
            .or_else(|| run.get("started_at").and_then(Value::as_str))
            .ok_or_else(|| IntakeError::invalid("CHECK_RUN_TIME", "check run has no timestamp"))?;
        parse_utc_timestamp(completed_at)?;
        if !in_window(completed_at, since, until) {
            continue;
        }
        let name = required_string(run, "name")?.to_owned();
        let id = check_run_id(run)?;
        let key = (name, run_head.to_owned());
        let candidate = (completed_at.to_owned(), id);
        match latest.get(&key) {
            Some(existing) if existing >= &candidate => {}
            _ => {
                latest.insert(key, candidate);
            }
        }
    }

    Ok(latest.values().map(|(_, id)| *id).collect())
}

pub(super) fn failure_conclusion(value: &Value) -> bool {
    value
        .get("conclusion")
        .and_then(Value::as_str)
        .map(|conclusion| FAILURE_CONCLUSIONS.contains(&conclusion))
        .unwrap_or(false)
}

pub(super) fn collect_ci_failures(
    check_runs: &[Value],
    latest_ids: &BTreeSet<u64>,
) -> Result<(Vec<Value>, Vec<String>), IntakeError> {
    let mut failures = Vec::new();
    let mut fingerprints = BTreeSet::new();

    for run in check_runs {
        let id = check_run_id(run)?;
        if !latest_ids.contains(&id) || !failure_conclusion(run) {
            continue;
        }

        let name = required_string(run, "name")?;
        let conclusion = required_string(run, "conclusion")?;
        let head_sha = required_string(run, "head_sha")?;
        let details_url = run
            .get("details_url")
            .and_then(Value::as_str)
            .unwrap_or_default();

        failures.push(json!({
            "name": name,
            "conclusion": conclusion,
            "head_sha": head_sha,
            "details_url": details_url
        }));

        if let Some(summary) = run
            .get("output")
            .and_then(|output| output.get("summary"))
            .and_then(Value::as_str)
        {
            if !summary.trim().is_empty() {
                fingerprints.insert(failure_fingerprint(summary));
            }
        }
    }

    failures.sort_by(|left, right| {
        (
            left["name"].as_str().unwrap_or_default(),
            left["head_sha"].as_str().unwrap_or_default(),
        )
            .cmp(&(
                right["name"].as_str().unwrap_or_default(),
                right["head_sha"].as_str().unwrap_or_default(),
            ))
    });

    Ok((failures, fingerprints.into_iter().collect()))
}

pub(super) fn validate_annotations(
    annotations: &Value,
    check_runs: &[Value],
    latest_ids: &BTreeSet<u64>,
) -> Result<(), IntakeError> {
    let records = required_array(annotations, "annotations")?;
    let mut by_id: BTreeMap<u64, &Value> = BTreeMap::new();

    for record in records {
        let id = record
            .get("check_run_id")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                IntakeError::invalid("ANNOTATION_RUN_ID", "annotation record lacks check_run_id")
            })?;
        if by_id.insert(id, record).is_some() {
            return Err(IntakeError::invalid(
                "ANNOTATION_DUPLICATE",
                format!("duplicate annotation record for check run {id}"),
            ));
        }
    }

    for run in check_runs {
        let id = check_run_id(run)?;
        if !latest_ids.contains(&id) {
            continue;
        }

        let count = run
            .get("output")
            .and_then(|output| output.get("annotations_count"))
            .and_then(Value::as_u64)
            .or_else(|| run.get("annotations_count").and_then(Value::as_u64))
            .ok_or_else(|| {
                IntakeError::incomplete(
                    "ANNOTATION_COUNT_MISSING",
                    format!("check run {id} has no captured output.annotations_count"),
                )
            })?;

        let record = by_id.get(&id).ok_or_else(|| {
            IntakeError::incomplete(
                "ANNOTATION_CAPTURE_MISSING",
                format!("check run {id} has no annotation capture record"),
            )
        })?;

        if record.get("available").and_then(Value::as_bool) != Some(true) {
            return Err(IntakeError::incomplete(
                "ANNOTATION_CAPTURE_UNAVAILABLE",
                format!("annotations for check run {id} are unavailable"),
            ));
        }

        let items = required_array(record, "items")?;
        if items.len() as u64 != count {
            return Err(IntakeError::incomplete(
                "ANNOTATION_CAPTURE_PARTIAL",
                format!(
                    "check run {id} reports {count} annotations but snapshot contains {}",
                    items.len()
                ),
            ));
        }
    }

    Ok(())
}

pub(super) fn collect_transitions(
    transitions: &Value,
    since: &str,
    until: &str,
) -> Result<Vec<Transition>, IntakeError> {
    let mut result = Vec::new();
    for (source_index, value) in required_array(transitions, "transitions")?
        .iter()
        .enumerate()
    {
        let from = required_string(value, "from")?;
        let to = required_string(value, "to")?;
        if !STATES.contains(&from) || !STATES.contains(&to) {
            return Err(IntakeError::invalid(
                "TRANSITION_STATE",
                format!("unknown transition {from} -> {to}"),
            ));
        }
        let at = required_string(value, "at")?.to_owned();
        parse_utc_timestamp(&at)?;
        if !in_window(&at, since, until) {
            continue;
        }
        let round = value.get("round").and_then(Value::as_u64).ok_or_else(|| {
            IntakeError::invalid("TRANSITION_ROUND", "transition round must be unsigned")
        })?;
        if round == 0 {
            return Err(IntakeError::invalid(
                "TRANSITION_ROUND",
                "transition round must be positive",
            ));
        }
        result.push(Transition {
            source_index,
            at,
            value: value.clone(),
        });
    }

    result.sort_by(|left, right| {
        left.at
            .cmp(&right.at)
            .then(left.source_index.cmp(&right.source_index))
    });
    Ok(result)
}

pub(super) fn validate_reviews(
    snapshot: &BTreeMap<String, Value>,
    since: &str,
    until: &str,
) -> Result<(), IntakeError> {
    let reviews = snapshot
        .get("reviews.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "reviews.json missing"))?;
    for review in required_array(reviews, "reviews")? {
        let _ = review
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| IntakeError::invalid("REVIEW_ID", "review id must be unsigned"))?;
        let _ = required_string(review, "state")?;
        let _ = required_string(review, "commit_id")?;
        let submitted_at = required_string(review, "submitted_at")?;
        parse_utc_timestamp(submitted_at)?;
        let _ = in_window(submitted_at, since, until);
    }

    let comments = snapshot
        .get("review-comments.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "review-comments.json missing"))?;
    for comment in required_array(comments, "comments")? {
        let _ = comment.get("id").and_then(Value::as_u64).ok_or_else(|| {
            IntakeError::invalid("REVIEW_COMMENT_ID", "review comment id must be unsigned")
        })?;
        let _ = required_string(comment, "commit_id")?;
        let created_at = required_string(comment, "created_at")?;
        parse_utc_timestamp(created_at)?;
        let _ = in_window(created_at, since, until);
    }
    Ok(())
}

// `STATUS: FIXED|NOT_FIXED|REGRESSED` is accepted only when the record also
// identifies a finding and a positive round. No inferred round is permitted.
pub(super) fn body_marker(body: &str, key: &str) -> Option<String> {
    body.lines().find_map(|line| {
        let (marker, value) = line.trim().split_once(':')?;
        if marker.trim().eq_ignore_ascii_case(key) {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_owned())
        } else {
            None
        }
    })
}

pub(super) fn parse_status(value: &str) -> Result<String, IntakeError> {
    let status = value.trim().to_ascii_uppercase();
    if FINDING_STATUSES.contains(&status.as_str()) {
        Ok(status)
    } else {
        Err(IntakeError::invalid(
            "REVIEW_STATUS_INVALID",
            format!("unsupported finding status {value:?}"),
        ))
    }
}

pub(super) fn status_record(
    identity: &str,
    status: &str,
    head_sha: &str,
    round: u64,
    transition_head_sha: &str,
    transition_round: u64,
    output: &mut BTreeMap<String, String>,
) -> Result<(), IntakeError> {
    if head_sha != transition_head_sha || round != transition_round {
        return Ok(());
    }
    let status = parse_status(status)?;
    if let Some(previous) = output.insert(identity.to_owned(), status.clone()) {
        if previous != status {
            return Err(IntakeError::invalid(
                "REVIEW_STATUS_CONFLICT",
                format!("conflicting statuses for finding {identity}"),
            ));
        }
    }
    Ok(())
}

pub(super) fn collect_finding_statuses(
    snapshot: &BTreeMap<String, Value>,
    transition: &Transition,
) -> Result<Vec<Value>, IntakeError> {
    let transition_head_sha = required_string(&transition.value, "head_sha")?;
    let transition_round = transition
        .value
        .get("round")
        .and_then(Value::as_u64)
        .ok_or_else(|| IntakeError::invalid("TRANSITION_ROUND", "transition round missing"))?;
    let mut statuses = BTreeMap::new();

    let findings = snapshot
        .get("findings.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "findings.json missing"))?;
    for finding in required_array(findings, "findings")? {
        let Some(status) = finding.get("status").and_then(Value::as_str) else {
            continue;
        };
        let Some(head_sha) = finding.get("head_sha").and_then(Value::as_str) else {
            continue;
        };
        let Some(round) = finding.get("round").and_then(Value::as_u64) else {
            continue;
        };
        let severity =
            normalize_severity(required_string(finding, "severity")?).ok_or_else(|| {
                IntakeError::invalid("FINDING_SEVERITY", "unsupported finding severity")
            })?;
        let identity = format!(
            "{}|{}|{}",
            severity,
            required_string(finding, "code")?,
            safe_repo_path(required_string(finding, "path")?)?
        );
        status_record(
            &identity,
            status,
            head_sha,
            round,
            transition_head_sha,
            transition_round,
            &mut statuses,
        )?;
    }

    // Review comments supplement findings.json. Exact commit/head and explicit
    // round markers are required; ambiguous body text is deliberately ignored.
    let comments = snapshot
        .get("review-comments.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "review-comments.json missing"))?;
    for comment in required_array(comments, "comments")? {
        let body = required_string(comment, "body")?;
        let (Some(status), Some(code), Some(round)) = (
            body_marker(body, "STATUS"),
            body_marker(body, "CODE"),
            body_marker(body, "ROUND"),
        ) else {
            continue;
        };
        let Some(head_sha) = comment.get("commit_id").and_then(Value::as_str) else {
            continue;
        };
        let round = round.parse::<u64>().map_err(|_| {
            IntakeError::invalid(
                "REVIEW_STATUS_ROUND",
                "review marker ROUND must be unsigned",
            )
        })?;
        let severity = parse_review_markers(body)
            .map(|(severity, _)| severity)
            .unwrap_or_else(|| "MAJOR".to_owned());
        let path = safe_repo_path(required_string(comment, "path")?)?;
        let identity = format!("{severity}|{code}|{path}");
        status_record(
            &identity,
            &status,
            head_sha,
            round,
            transition_head_sha,
            transition_round,
            &mut statuses,
        )?;
    }

    // Review bodies can supplement status only when they explicitly provide
    // CODE, PATH, ROUND and a commit_id that exactly matches the transition.
    let reviews = snapshot
        .get("reviews.json")
        .ok_or_else(|| IntakeError::invalid("SNAPSHOT_MISSING", "reviews.json missing"))?;
    for review in required_array(reviews, "reviews")? {
        let Some(body) = review.get("body").and_then(Value::as_str) else {
            continue;
        };
        let (Some(status), Some(code), Some(path), Some(round)) = (
            body_marker(body, "STATUS"),
            body_marker(body, "CODE"),
            body_marker(body, "PATH"),
            body_marker(body, "ROUND"),
        ) else {
            continue;
        };
        let Some(head_sha) = review.get("commit_id").and_then(Value::as_str) else {
            continue;
        };
        let round = round.parse::<u64>().map_err(|_| {
            IntakeError::invalid(
                "REVIEW_STATUS_ROUND",
                "review marker ROUND must be unsigned",
            )
        })?;
        let severity = parse_review_markers(body)
            .map(|(severity, _)| severity)
            .unwrap_or_else(|| "MAJOR".to_owned());
        let identity = format!("{severity}|{code}|{}", safe_repo_path(&path)?);
        status_record(
            &identity,
            &status,
            head_sha,
            round,
            transition_head_sha,
            transition_round,
            &mut statuses,
        )?;
    }

    Ok(statuses
        .into_iter()
        .map(|(identity, status)| json!({"identity": identity, "status": status}))
        .collect())
}

pub(super) fn validate_pull_request(pr: &Value) -> Result<(), IntakeError> {
    let _ = required_string(pr, "repository_id")?;
    let _ = pr
        .get("number")
        .and_then(Value::as_u64)
        .ok_or_else(|| IntakeError::invalid("PR_NUMBER", "pull request number must be unsigned"))?;
    let _ = required_string(pr, "state")?;
    let _ = pr
        .get("draft")
        .and_then(Value::as_bool)
        .ok_or_else(|| IntakeError::invalid("PR_DRAFT", "pull request draft must be boolean"))?;
    let _ = pr
        .get("merged")
        .and_then(Value::as_bool)
        .ok_or_else(|| IntakeError::invalid("PR_MERGED", "pull request merged must be boolean"))?;
    let _ = required_string(pr, "head_sha")?;
    let _ = required_string(pr, "base_sha")?;
    Ok(())
}

// These parameters are distinct evidence inputs consumed by the event schema.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_event(
    transition: &Transition,
    artifact: &Value,
    findings: &[Finding],
    frozen_findings: Option<&[Finding]>,
    ci_failures: &[Value],
    error_fingerprints: &[String],
    changed_paths: &[String],
    first_freeze: bool,
    finding_statuses: &[Value],
) -> Result<Value, IntakeError> {
    let from = required_string(&transition.value, "from")?;
    let to = required_string(&transition.value, "to")?;
    let head_sha = required_string(&transition.value, "head_sha")?;
    let round = transition
        .value
        .get("round")
        .and_then(Value::as_u64)
        .ok_or_else(|| IntakeError::invalid("TRANSITION_ROUND", "transition round missing"))?;

    let findings_value: Vec<Value> = findings.iter().map(Finding::to_value).collect();
    let mut event = Map::new();
    event.insert("from".to_owned(), json!(from));
    event.insert("to".to_owned(), json!(to));
    event.insert("round".to_owned(), json!(round));
    event.insert("head_sha".to_owned(), json!(head_sha));
    event.insert("artifact".to_owned(), artifact.clone());
    event.insert("findings".to_owned(), json!(findings_value));
    event.insert("finding_statuses".to_owned(), json!(finding_statuses));
    event.insert(
        "changed_paths".to_owned(),
        if first_freeze {
            json!(changed_paths)
        } else {
            json!([])
        },
    );
    event.insert("ci_failures".to_owned(), json!(ci_failures));
    event.insert("error_fingerprints".to_owned(), json!(error_fingerprints));

    if first_freeze {
        let frozen = frozen_findings.ok_or_else(|| {
            IntakeError::invalid(
                "FROZEN_FINDINGS_MISSING",
                "first BOUNDED_FIX transition requires frozen findings",
            )
        })?;
        let values: Vec<Value> = frozen.iter().map(Finding::to_value).collect();
        let hash = findings_hash(&values).ok_or_else(|| {
            IntakeError::invalid("FROZEN_FINDINGS_HASH", "cannot hash frozen findings")
        })?;
        event.insert("frozen_findings".to_owned(), json!(values));
        event.insert("frozen_findings_sha256".to_owned(), json!(hash));
        event.insert("frozen_head_sha".to_owned(), json!(head_sha));
    }

    Ok(Value::Object(event))
}

pub(super) fn write_fail_closed(output: &Path) -> Result<(), IntakeError> {
    let parent = output.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| IntakeError::io(format!("cannot create output directory: {error}")))?;
    fs::write(output, br#"{"schema_version":1,"events":[]}"#)
        .map_err(|error| IntakeError::io(format!("cannot write fail-closed gate input: {error}")))
}
