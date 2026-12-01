use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::convergence::{findings_hash, sha256};

const SNAPSHOT_FILES: [&str; 8] = [
    "pull-request.json",
    "check-runs.json",
    "annotations.json",
    "review-comments.json",
    "reviews.json",
    "findings.json",
    "changed-paths.json",
    "transitions.json",
];

const STATES: [&str; 8] = [
    "INTAKE",
    "SPEC_FROZEN",
    "IMPLEMENTING",
    "CI_VERIFYING",
    "INDEPENDENT_REVIEW",
    "BOUNDED_FIX",
    "MERGE_GATED",
    "MERGED",
];

const FAILURE_CONCLUSIONS: [&str; 6] = [
    "failure",
    "cancelled",
    "timed_out",
    "action_required",
    "startup_failure",
    "stale",
];

const FINDING_STATUSES: [&str; 3] = ["FIXED", "NOT_FIXED", "REGRESSED"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntakeError {
    Invalid(String),
    Incomplete(String),
    Io(String),
}

impl IntakeError {
    pub fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self::Invalid(format!("{code}: {}", message.into()))
    }

    pub fn incomplete(code: &'static str, message: impl Into<String>) -> Self {
        Self::Incomplete(format!("{code}: {}", message.into()))
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::Io(message.into())
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Invalid(_) | Self::Io(_) => 1,
            Self::Incomplete(_) => 2,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(message) | Self::Incomplete(message) | Self::Io(message) => message,
        }
    }

    pub fn is_incomplete(&self) -> bool {
        matches!(self, Self::Incomplete(_))
    }
}

impl std::fmt::Display for IntakeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for IntakeError {}

#[derive(Debug, Clone)]
pub struct IntakeReport {
    pub event_count: usize,
    pub evidence_path: PathBuf,
    pub evidence_sha256: String,
}

#[derive(Debug, Clone)]
struct Transition {
    source_index: usize,
    at: String,
    value: Value,
}

#[derive(Debug, Clone)]
struct Finding {
    severity: String,
    code: String,
    path: String,
}

impl Finding {
    fn identity(&self) -> String {
        format!("{}|{}|{}", self.severity, self.code, self.path)
    }

    fn to_value(&self) -> Value {
        json!({
            "severity": self.severity,
            "code": self.code,
            "path": self.path
        })
    }
}

fn read_json(directory: &Path, filename: &str) -> Result<Value, IntakeError> {
    let path = directory.join(filename);
    let bytes = fs::read(&path)
        .map_err(|error| IntakeError::io(format!("cannot read {}: {error}", path.display())))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| IntakeError::invalid("JSON_INVALID", format!("{filename}: {error}")))
}

fn required_string<'a>(value: &'a Value, field: &str) -> Result<&'a str, IntakeError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|item| !item.is_empty())
        .ok_or_else(|| {
            IntakeError::invalid("FIELD_REQUIRED", format!("missing string field {field}"))
        })
}

fn required_array<'a>(value: &'a Value, field: &str) -> Result<&'a Vec<Value>, IntakeError> {
    value.get(field).and_then(Value::as_array).ok_or_else(|| {
        IntakeError::invalid("ARRAY_REQUIRED", format!("missing array field {field}"))
    })
}

fn parse_utc_timestamp(value: &str) -> Result<(), IntakeError> {
    let valid_shape = value.len() >= 20
        && value.ends_with('Z')
        && value.as_bytes().get(4) == Some(&b'-')
        && value.as_bytes().get(7) == Some(&b'-')
        && value.as_bytes().get(10) == Some(&b'T')
        && value.as_bytes().get(13) == Some(&b':')
        && value.as_bytes().get(16) == Some(&b':');
    if !valid_shape {
        return Err(IntakeError::invalid(
            "TIMESTAMP_INVALID",
            format!("expected UTC RFC3339 timestamp ending in Z: {value}"),
        ));
    }

    let date = &value[..10];
    let time = &value[11..19];
    if !date
        .bytes()
        .enumerate()
        .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit())
        || !time
            .bytes()
            .enumerate()
            .all(|(index, byte)| index == 2 || index == 5 || byte.is_ascii_digit())
    {
        return Err(IntakeError::invalid(
            "TIMESTAMP_INVALID",
            format!("invalid UTC timestamp: {value}"),
        ));
    }
    Ok(())
}

fn in_window(timestamp: &str, since: &str, until: &str) -> bool {
    timestamp >= since && timestamp <= until
}

fn safe_repo_path(value: &str) -> Result<String, IntakeError> {
    if value.is_empty()
        || value.contains('\\')
        || value.contains(':')
        || value.contains('\0')
        || value.starts_with('/')
    {
        return Err(IntakeError::invalid(
            "PATH_UNSAFE",
            format!("unsafe repository-relative path: {value:?}"),
        ));
    }

    let path = Path::new(value);
    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            _ => {
                return Err(IntakeError::invalid(
                    "PATH_UNSAFE",
                    format!("unsafe repository-relative path: {value:?}"),
                ));
            }
        }
    }
    Ok(value.to_owned())
}

fn normalize_severity(value: &str) -> Option<&'static str> {
    match value.to_ascii_uppercase().as_str() {
        "BLOCKER" => Some("BLOCKER"),
        "MAJOR" => Some("MAJOR"),
        "MINOR" => Some("MINOR"),
        _ => None,
    }
}

fn stable_code(prefix: &str, text: &str) -> String {
    let digest = sha256(text.as_bytes());
    format!("{prefix}_{}", &digest[..16])
}

fn parse_review_markers(body: &str) -> Option<(String, String)> {
    let upper = body.to_ascii_uppercase();
    let severity = ["BLOCKER", "MAJOR", "MINOR"].iter().find(|candidate| {
        upper.contains(&format!("[{}]", candidate))
            || upper.starts_with(&format!("{}:", candidate))
            || upper.contains(&format!(" {}:", candidate))
    })?;

    let code = upper
        .split("CODE:")
        .nth(1)
        .and_then(|tail| {
            tail.split(|character: char| {
                character.is_whitespace() || matches!(character, ']' | '[' | ')' | '(' | ',')
            })
            .next()
        })
        .filter(|candidate| {
            !candidate.is_empty()
                && candidate.chars().all(|character| {
                    character.is_ascii_alphanumeric() || character == '_' || character == '-'
                })
        })
        .map(str::to_owned)
        .unwrap_or_else(|| stable_code("REVIEW", body));

    Some(((*severity).to_owned(), code))
}

fn collect_findings(snapshot: &BTreeMap<String, Value>) -> Result<Vec<Finding>, IntakeError> {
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

fn check_run_id(value: &Value) -> Result<u64, IntakeError> {
    value.get("id").and_then(Value::as_u64).ok_or_else(|| {
        IntakeError::invalid("CHECK_RUN_ID", "check run id must be an unsigned integer")
    })
}

fn latest_check_run_ids(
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

fn failure_conclusion(value: &Value) -> bool {
    value
        .get("conclusion")
        .and_then(Value::as_str)
        .map(|conclusion| FAILURE_CONCLUSIONS.contains(&conclusion))
        .unwrap_or(false)
}

fn strip_ansi(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut output = String::new();
    let mut index = 0;

    while index < chars.len() {
        if chars[index] == '\u{1b}' && index + 1 < chars.len() {
            match chars[index + 1] {
                '[' => {
                    index += 2;
                    while index < chars.len() {
                        let character = chars[index];
                        index += 1;
                        if ('@'..='~').contains(&character) {
                            break;
                        }
                    }
                    continue;
                }
                ']' => {
                    index += 2;
                    while index < chars.len() {
                        if chars[index] == '\u{7}' {
                            index += 1;
                            break;
                        }
                        if chars[index] == '\u{1b}' && chars.get(index + 1) == Some(&'\\') {
                            index += 2;
                            break;
                        }
                        index += 1;
                    }
                    continue;
                }
                _ => {
                    index += 2;
                    continue;
                }
            }
        }
        output.push(chars[index]);
        index += 1;
    }
    output
}

fn normalize_diagnostic(input: &str) -> String {
    let mut value = strip_ansi(input).replace("\r\n", "\n").replace('\r', "\n");

    let mut normalized_lines = Vec::new();
    for line in value.lines() {
        let mut line = line.trim().to_owned();
        if line.is_empty() {
            continue;
        }

        line = normalize_volatile_tokens(&line);
        let mut compact = String::new();
        let mut previous_space = false;
        for character in line.chars() {
            if character.is_whitespace() {
                if !previous_space {
                    compact.push(' ');
                }
                previous_space = true;
            } else {
                compact.push(character);
                previous_space = false;
            }
        }
        let compact = compact.trim().to_owned();
        if !compact.is_empty() {
            normalized_lines.push(compact);
        }
    }

    normalized_lines.sort();
    normalized_lines.dedup();
    value = normalized_lines.join("\n");
    value
}

fn normalize_volatile_tokens(input: &str) -> String {
    let mut output = String::new();
    let bytes = input.as_bytes();
    let mut index = 0;

    while index < bytes.len() {
        let rest = &input[index..];

        if let Some(hex_tail) = rest.strip_prefix("0x") {
            let digits = hex_tail
                .chars()
                .take_while(|character| character.is_ascii_hexdigit())
                .count();
            if digits >= 6 {
                output.push_str("<ADDRESS>");
                index += 2 + digits;
                continue;
            }
        }

        if is_uuid_prefix(rest) {
            output.push_str("<UUID>");
            index += 36;
            continue;
        }

        if rest.starts_with("/tmp/")
            || rest.starts_with("/var/tmp/")
            || rest.starts_with("C:\\Windows\\Temp\\")
            || rest.starts_with("C:\\Users\\")
        {
            output.push_str("<TEMP_PATH>");
            index += rest.find(char::is_whitespace).unwrap_or(rest.len());
            continue;
        }

        if let Some(line_tail) = rest.strip_prefix("line ") {
            let digits = line_tail
                .chars()
                .take_while(|character| character.is_ascii_digit())
                .count();
            if digits > 0 {
                output.push_str("line <LINE>");
                index += 5 + digits;
                continue;
            }
        }

        if bytes[index].is_ascii_hexdigit() {
            let token_len = rest
                .chars()
                .take_while(|character| character.is_ascii_hexdigit())
                .count();
            let has_token_boundary_before = index == 0 || !bytes[index - 1].is_ascii_alphanumeric();
            let has_token_boundary_after = rest
                .as_bytes()
                .get(token_len)
                .map(|byte| !byte.is_ascii_alphanumeric())
                .unwrap_or(true);
            if token_len >= 16 && has_token_boundary_before && has_token_boundary_after {
                output.push_str("<HEX>");
                index += token_len;
                continue;
            }
        }

        if bytes[index].is_ascii_digit() {
            let integer_digits = rest
                .chars()
                .take_while(|character| character.is_ascii_digit())
                .count();
            let mut number_len = integer_digits;
            if rest.as_bytes().get(integer_digits) == Some(&b'.') {
                let fractional_digits = rest[integer_digits + 1..]
                    .chars()
                    .take_while(|character| character.is_ascii_digit())
                    .count();
                if fractional_digits > 0 {
                    number_len += 1 + fractional_digits;
                }
            }
            let after_number = &rest[number_len..];

            let duration_unit_len = if after_number.starts_with("ms") {
                2
            } else if after_number.starts_with('s')
                || after_number.starts_with('m')
                || after_number.starts_with('h')
            {
                1
            } else {
                0
            };
            if duration_unit_len > 0 {
                output.push_str("<DURATION>");
                index += number_len + duration_unit_len;
                continue;
            }

            if let Some(after_colon) = after_number.strip_prefix(':') {
                let second_digits = after_colon
                    .chars()
                    .take_while(|character| character.is_ascii_digit())
                    .count();
                if second_digits > 0 {
                    output.push_str(":<LINE>");
                    index += number_len + 1 + second_digits;
                    if let Some(column_tail) = input[index..].strip_prefix(':') {
                        let column_digits = column_tail
                            .chars()
                            .take_while(|character| character.is_ascii_digit())
                            .count();
                        if column_digits > 0 {
                            output.push_str(":<COLUMN>");
                            index += 1 + column_digits;
                        }
                    }
                    continue;
                }
            }
        }

        if rest.starts_with("20") && rest.len() >= 20 && rest.as_bytes().get(10) == Some(&b'T') {
            let timestamp_len = rest
                .find(|character: char| character.is_whitespace() || character == ',')
                .unwrap_or(rest.len());
            if timestamp_len >= 20 && rest[..timestamp_len].ends_with('Z') {
                output.push_str("<TIMESTAMP>");
                index += timestamp_len;
                continue;
            }
        }

        let character = rest.chars().next().unwrap_or_default();
        output.push(character);
        index += character.len_utf8();
    }

    output
}

fn is_uuid_prefix(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 36 {
        return false;
    }
    for index in [8, 13, 18, 23] {
        if bytes[index] != b'-' {
            return false;
        }
    }
    bytes.iter().take(36).enumerate().all(|(index, byte)| {
        [8, 13, 18, 23].contains(&index) || (*byte as char).is_ascii_hexdigit()
    })
}

pub fn failure_fingerprint(input: &str) -> String {
    let normalized = normalize_diagnostic(input);
    let digest = Sha256::digest(normalized.as_bytes());
    format!("failure-fingerprint-v1:{}", hex::encode(digest))
}

fn collect_ci_failures(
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

fn validate_annotations(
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

fn collect_transitions(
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

fn validate_reviews(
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
fn body_marker(body: &str, key: &str) -> Option<String> {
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

fn parse_status(value: &str) -> Result<String, IntakeError> {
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

fn status_record(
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

fn collect_finding_statuses(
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

fn validate_pull_request(pr: &Value) -> Result<(), IntakeError> {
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
fn build_event(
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

fn write_fail_closed(output: &Path) -> Result<(), IntakeError> {
    let parent = output.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| IntakeError::io(format!("cannot create output directory: {error}")))?;
    fs::write(output, br#"{"schema_version":1,"events":[]}"#)
        .map_err(|error| IntakeError::io(format!("cannot write fail-closed gate input: {error}")))
}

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
