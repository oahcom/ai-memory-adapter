use crate::convergence::sha256;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub(super) const SNAPSHOT_FILES: [&str; 8] = [
    "pull-request.json",
    "check-runs.json",
    "annotations.json",
    "review-comments.json",
    "reviews.json",
    "findings.json",
    "changed-paths.json",
    "transitions.json",
];

pub(super) const STATES: [&str; 8] = [
    "INTAKE",
    "SPEC_FROZEN",
    "IMPLEMENTING",
    "CI_VERIFYING",
    "INDEPENDENT_REVIEW",
    "BOUNDED_FIX",
    "MERGE_GATED",
    "MERGED",
];

pub(super) const FAILURE_CONCLUSIONS: [&str; 6] = [
    "failure",
    "cancelled",
    "timed_out",
    "action_required",
    "startup_failure",
    "stale",
];

pub(super) const FINDING_STATUSES: [&str; 3] = ["FIXED", "NOT_FIXED", "REGRESSED"];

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
pub(super) struct Transition {
    pub(super) source_index: usize,
    pub(super) at: String,
    pub(super) value: Value,
}

#[derive(Debug, Clone)]
pub(super) struct Finding {
    pub(super) severity: String,
    pub(super) code: String,
    pub(super) path: String,
}

impl Finding {
    pub(super) fn identity(&self) -> String {
        format!("{}|{}|{}", self.severity, self.code, self.path)
    }

    pub(super) fn to_value(&self) -> Value {
        json!({
            "severity": self.severity,
            "code": self.code,
            "path": self.path
        })
    }
}

pub(super) fn read_json(directory: &Path, filename: &str) -> Result<Value, IntakeError> {
    let path = directory.join(filename);
    let bytes = fs::read(&path)
        .map_err(|error| IntakeError::io(format!("cannot read {}: {error}", path.display())))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| IntakeError::invalid("JSON_INVALID", format!("{filename}: {error}")))
}

pub(super) fn required_string<'a>(value: &'a Value, field: &str) -> Result<&'a str, IntakeError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|item| !item.is_empty())
        .ok_or_else(|| {
            IntakeError::invalid("FIELD_REQUIRED", format!("missing string field {field}"))
        })
}

pub(super) fn required_array<'a>(
    value: &'a Value,
    field: &str,
) -> Result<&'a Vec<Value>, IntakeError> {
    value.get(field).and_then(Value::as_array).ok_or_else(|| {
        IntakeError::invalid("ARRAY_REQUIRED", format!("missing array field {field}"))
    })
}

pub(super) fn parse_utc_timestamp(value: &str) -> Result<(), IntakeError> {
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

pub(super) fn in_window(timestamp: &str, since: &str, until: &str) -> bool {
    timestamp >= since && timestamp <= until
}

pub(super) fn safe_repo_path(value: &str) -> Result<String, IntakeError> {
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

pub(super) fn normalize_severity(value: &str) -> Option<&'static str> {
    match value.to_ascii_uppercase().as_str() {
        "BLOCKER" => Some("BLOCKER"),
        "MAJOR" => Some("MAJOR"),
        "MINOR" => Some("MINOR"),
        _ => None,
    }
}

pub(super) fn stable_code(prefix: &str, text: &str) -> String {
    let digest = sha256(text.as_bytes());
    format!("{prefix}_{}", &digest[..16])
}

pub(super) fn parse_review_markers(body: &str) -> Option<(String, String)> {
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

pub(super) fn strip_ansi(input: &str) -> String {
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

pub(super) fn normalize_diagnostic(input: &str) -> String {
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

pub(super) fn normalize_volatile_tokens(input: &str) -> String {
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

pub(super) fn is_uuid_prefix(value: &str) -> bool {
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
    hex::encode(digest)
}
