use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const SCHEMA_VERSION: u64 = 1;
pub const MAX_FIX_ROUNDS: u64 = 3;
pub const REPEATED_FINGERPRINT_LIMIT: u64 = 2;
pub const STAGNANT_REVIEW_ROUNDS_LIMIT: u64 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub code: u8,
    pub lines: Vec<String>,
}

impl Verdict {
    pub fn pass() -> Self {
        Self {
            code: 0,
            lines: vec!["GATE: VERDICT=PASS code=OK".to_string()],
        }
    }

    pub fn violation(code: &'static str) -> Self {
        Self {
            code: 1,
            lines: vec![format!("GATE: VERDICT=VIOLATION code={code}")],
        }
    }

    pub fn incomplete(code: &'static str) -> Self {
        Self {
            code: 2,
            lines: vec![format!("GATE: VERDICT=INCOMPLETE code={code}")],
        }
    }

    fn action(code: &'static str, verdict: &'static str) -> Self {
        Self {
            code: 1,
            lines: vec![
                format!("GATE: ACTION={code}"),
                format!("GATE: VERDICT=VIOLATION code={verdict}"),
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefectVector {
    pub ci_failures: u64,
    pub blockers: u64,
    pub majors: u64,
}

impl DefectVector {
    pub fn from_event(event: &Value) -> Option<Self> {
        let ci_failures = event.get("ci_failures")?.as_array()?.len() as u64;

        let findings = event.get("findings")?.as_array()?;
        let mut blockers = 0;
        let mut majors = 0;

        for finding in findings {
            match finding.get("severity")?.as_str()? {
                "BLOCKER" => blockers += 1,
                "MAJOR" => majors += 1,
                "MINOR" => {}
                _ => return None,
            }
        }

        Some(Self {
            ci_failures,
            blockers,
            majors,
        })
    }

    pub fn non_increasing(self, next: Self) -> bool {
        next.ci_failures <= self.ci_failures
            && next.blockers <= self.blockers
            && next.majors <= self.majors
    }

    pub fn strictly_decreases(self, next: Self) -> bool {
        self.non_increasing(next)
            && (next.ci_failures < self.ci_failures
                || next.blockers < self.blockers
                || next.majors < self.majors)
    }

    pub fn is_zero(self) -> bool {
        self.ci_failures == 0 && self.blockers == 0 && self.majors == 0
    }

    pub fn has_major_debt(self) -> bool {
        self.blockers > 0 || self.majors > 0
    }
}

pub fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn field<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value.get(name)?.as_str()
}

fn identity(finding: &Value) -> Option<String> {
    let severity = field(finding, "severity")?;
    let code = field(finding, "code")?;
    let path = field(finding, "path")?;

    if severity.is_empty() || code.is_empty() || path.is_empty() {
        return None;
    }

    Some(format!("{severity}|{code}|{path}"))
}

pub fn findings_hash(findings: &[Value]) -> Option<String> {
    let mut identities = Vec::new();

    for finding in findings {
        identities.push(identity(finding)?);
    }

    identities.sort();

    if identities.windows(2).any(|pair| pair[0] == pair[1]) {
        return None;
    }

    Some(sha256(identities.join("\n").as_bytes()))
}

fn allowed_transition(from: &str, to: &str) -> bool {
    matches!(
        (from, to),
        ("INTAKE", "SPEC_FROZEN")
            | ("SPEC_FROZEN", "IMPLEMENTING")
            | ("IMPLEMENTING", "CI_VERIFYING")
            | ("CI_VERIFYING", "INDEPENDENT_REVIEW")
            | ("INDEPENDENT_REVIEW", "BOUNDED_FIX")
            | ("BOUNDED_FIX", "IMPLEMENTING")
            | ("INDEPENDENT_REVIEW", "MERGE_GATED")
            | ("MERGE_GATED", "MERGED")
    )
}

fn validate_event_shape(event: &Value) -> Result<(), Verdict> {
    for name in ["from", "to"] {
        if field(event, name).is_none() {
            return Err(Verdict::incomplete("EVENT_FIELD_MISSING"));
        }
    }

    if event.get("round").and_then(Value::as_u64).is_none() {
        return Err(Verdict::incomplete("EVENT_ROUND_MISSING"));
    }

    for name in [
        "findings",
        "changed_paths",
        "ci_failures",
        "error_fingerprints",
    ] {
        if event.get(name).and_then(Value::as_array).is_none() {
            return Err(Verdict::incomplete("EVENT_ARRAY_MISSING"));
        }
    }

    for fingerprint in event["error_fingerprints"].as_array().unwrap() {
        let Some(fingerprint) = fingerprint.as_str() else {
            return Err(Verdict::violation("FINGERPRINT_INVALID"));
        };

        if fingerprint.len() != 64
            || !fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(Verdict::violation("FINGERPRINT_INVALID"));
        }
    }

    let artifact = event
        .get("artifact")
        .ok_or_else(|| Verdict::incomplete("ARTIFACT_MISSING"))?;

    for name in ["path", "type", "producer"] {
        if field(artifact, name).is_none_or(str::is_empty) {
            return Err(Verdict::incomplete("ARTIFACT_FIELD_MISSING"));
        }
    }

    let digest = field(artifact, "sha256")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Verdict::incomplete("ARTIFACT_SHA256_MISSING"))?;

    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Verdict::violation("ARTIFACT_SHA256_INVALID"));
    }

    Ok(())
}

fn validate_findings(findings: &[Value]) -> Result<BTreeSet<String>, Verdict> {
    let mut result = BTreeSet::new();

    for finding in findings {
        let item =
            identity(finding).ok_or_else(|| Verdict::incomplete("FINDING_IDENTITY_MISSING"))?;

        if !result.insert(item) {
            return Err(Verdict::violation("FINDING_DUPLICATE"));
        }
    }

    Ok(result)
}

fn validate_strategy_change(event: &Value) -> Result<(), Verdict> {
    let strategy = event
        .get("strategy_change")
        .ok_or_else(|| Verdict::violation("FINGERPRINT_REPEAT_REQUIRES_STRATEGY_CHANGE"))?;

    if field(strategy, "action") != Some("CHANGE_STRATEGY")
        || field(strategy, "strategy_id").is_none_or(str::is_empty)
    {
        return Err(Verdict::violation(
            "FINGERPRINT_REPEAT_REQUIRES_STRATEGY_CHANGE",
        ));
    }

    let anti_pattern = strategy
        .get("anti_pattern_artifact")
        .ok_or_else(|| Verdict::incomplete("ANTIPATTERN_ARTIFACT_MISSING"))?;

    for name in ["path", "sha256", "producer"] {
        if field(anti_pattern, name).is_none_or(str::is_empty) {
            return Err(Verdict::incomplete("ANTIPATTERN_ARTIFACT_INCOMPLETE"));
        }
    }

    Ok(())
}

fn validate_escalation(event: &Value) -> Result<(), Verdict> {
    let escalation = event
        .get("escalation")
        .ok_or_else(|| Verdict::incomplete("ESCALATION_ARTIFACT_MISSING"))?;

    for name in ["path", "sha256", "producer", "work_item_id", "reason"] {
        if field(escalation, name).is_none_or(str::is_empty) {
            return Err(Verdict::incomplete("ESCALATION_ARTIFACT_INCOMPLETE"));
        }
    }

    if field(escalation, "reason") != Some("MAX_FIX_ROUNDS") {
        return Err(Verdict::violation("ESCALATION_REASON_INVALID"));
    }

    Ok(())
}

fn validate_rotation(event: &Value) -> Result<(), Verdict> {
    let summary = event
        .get("summary_artifact")
        .ok_or_else(|| Verdict::incomplete("ROTATION_SUMMARY_MISSING"))?;

    for name in ["path", "sha256", "producer"] {
        if field(summary, name).is_none_or(str::is_empty) {
            return Err(Verdict::incomplete("ROTATION_SUMMARY_INCOMPLETE"));
        }
    }

    let old_session =
        field(event, "session_id").ok_or_else(|| Verdict::incomplete("SESSION_ID_MISSING"))?;
    let new_session = field(event, "next_session_id")
        .ok_or_else(|| Verdict::incomplete("NEXT_SESSION_ID_MISSING"))?;

    if old_session == new_session {
        return Err(Verdict::violation("SESSION_ROTATION_IDENTITY_REUSED"));
    }

    if field(event, "resume_mode") != Some("--new") {
        return Err(Verdict::violation("SESSION_ROTATION_MODE_INVALID"));
    }

    Ok(())
}

fn validate_review_statuses(event: &Value, frozen: &BTreeSet<String>) -> Result<(), Verdict> {
    let Some(value) = event.get("finding_statuses") else {
        return Ok(());
    };

    let statuses = value
        .as_array()
        .ok_or_else(|| Verdict::incomplete("REVIEW_STATUS_INVALID"))?;
    let mut seen = BTreeSet::new();

    for status in statuses {
        let finding_identity = field(status, "identity")
            .filter(|value| !value.is_empty())
            .ok_or_else(|| Verdict::incomplete("REVIEW_STATUS_INVALID"))?;
        let state =
            field(status, "status").ok_or_else(|| Verdict::incomplete("REVIEW_STATUS_INVALID"))?;

        if !matches!(state, "FIXED" | "NOT_FIXED" | "REGRESSED") {
            return Err(Verdict::violation("REVIEW_STATUS_INVALID"));
        }

        if !frozen.contains(finding_identity) {
            return Err(Verdict::violation("REVIEW_STATUS_OUTSIDE_FROZEN_SET"));
        }

        if !seen.insert(finding_identity.to_owned()) {
            return Err(Verdict::violation("REVIEW_STATUS_DUPLICATE"));
        }

        if state == "REGRESSED" {
            return Err(Verdict::violation("NEW_REGRESSION_DETECTED"));
        }
    }

    if seen != *frozen {
        return Err(Verdict::incomplete("REVIEW_STATUS_MISSING"));
    }

    Ok(())
}

fn validate_new_findings(event: &Value) -> Result<(), Verdict> {
    let Some(value) = event.get("new_findings") else {
        return Ok(());
    };

    let findings = value
        .as_array()
        .ok_or_else(|| Verdict::incomplete("NEW_FINDINGS_INVALID"))?;

    if findings.is_empty() {
        return Ok(());
    }

    // New findings are deliberately not merged into the frozen baseline.
    Err(Verdict::action(
        "OPEN_NEW_WORK_ITEM",
        "NEW_FINDING_REQUIRES_NEW_WORK_ITEM",
    ))
}

fn validate_regressions(event: &Value) -> Result<(), Verdict> {
    let Some(value) = event.get("regressions") else {
        return Ok(());
    };

    let regressions = value
        .as_array()
        .ok_or_else(|| Verdict::incomplete("REGRESSION_EVIDENCE_INVALID"))?;

    if !regressions.is_empty() {
        return Err(Verdict::violation("NEW_REGRESSION_DETECTED"));
    }

    Ok(())
}

#[derive(Default)]
struct EvaluationState {
    state: String,
    previous_vector: Option<DefectVector>,
    previous_review_vector: Option<DefectVector>,
    stagnant_review_rounds: u64,
    frozen_identities: Option<BTreeSet<String>>,
    frozen_paths: BTreeSet<String>,
    frozen_head_sha: Option<String>,
    freeze_event_id: Option<String>,
    previous_fix_round: u64,
    previous_fingerprint: Option<(u64, String)>,
    previous_event_id: Option<String>,
    last_event_fingerprint: Option<String>,
    pending_action: Option<&'static str>,
}

impl EvaluationState {
    fn new() -> Self {
        Self {
            state: "INTAKE".to_string(),
            ..Self::default()
        }
    }

    fn process(&mut self, event: &Value) -> Result<(), Verdict> {
        // Priority: evidence completeness, structural violations, then convergence breakers.
        validate_event_shape(event)?;

        let from = field(event, "from").unwrap();
        let to = field(event, "to").unwrap();

        if from != self.state || !allowed_transition(from, to) {
            return Err(Verdict::violation("FSM_ILLEGAL_TRANSITION"));
        }

        if ![
            "INTAKE",
            "SPEC_FROZEN",
            "IMPLEMENTING",
            "CI_VERIFYING",
            "INDEPENDENT_REVIEW",
            "BOUNDED_FIX",
            "MERGE_GATED",
            "MERGED",
        ]
        .contains(&from)
        {
            return Err(Verdict::violation("FSM_UNKNOWN_STATE"));
        }

        let round = event["round"].as_u64().unwrap();
        let current = validate_findings(event["findings"].as_array().unwrap())?;

        if to == "BOUNDED_FIX" && self.frozen_identities.is_none() {
            let frozen = event
                .get("frozen_findings")
                .and_then(Value::as_array)
                .ok_or_else(|| Verdict::incomplete("FROZEN_FINDINGS_MISSING"))?;

            let identities = validate_findings(frozen)?;
            let expected_hash = findings_hash(frozen).unwrap();

            if field(event, "frozen_findings_sha256") != Some(expected_hash.as_str()) {
                return Err(Verdict::violation("FROZEN_FINDINGS_HASH_MISMATCH"));
            }

            self.frozen_paths = frozen
                .iter()
                .filter_map(|finding| field(finding, "path"))
                .map(str::to_string)
                .collect();

            self.frozen_identities = Some(identities);

            // Optional fields preserve compatibility with pre-v1.1 gate documents.
            self.frozen_head_sha = field(event, "head_sha").map(str::to_owned);
            self.freeze_event_id = field(event, "event_id")
                .or_else(|| field(event, "freeze_event_id"))
                .map(str::to_owned);
        } else if to == "BOUNDED_FIX" {
            if event.get("frozen_findings").is_some()
                || event.get("frozen_findings_sha256").is_some()
            {
                let supplied = event
                    .get("frozen_findings")
                    .and_then(Value::as_array)
                    .ok_or_else(|| Verdict::violation("FROZEN_FINDINGS_REPLACED"))?;
                let supplied_identities = validate_findings(supplied)
                    .map_err(|_| Verdict::violation("FROZEN_FINDINGS_REPLACED"))?;
                let supplied_hash = findings_hash(supplied)
                    .ok_or_else(|| Verdict::violation("FROZEN_FINDINGS_REPLACED"))?;

                if Some(&supplied_identities) != self.frozen_identities.as_ref()
                    || field(event, "frozen_findings_sha256") != Some(supplied_hash.as_str())
                {
                    return Err(Verdict::violation("FROZEN_FINDINGS_REPLACED"));
                }

                if let Some(expected_id) = self.freeze_event_id.as_deref() {
                    if field(event, "freeze_event_id") != Some(expected_id) {
                        return Err(Verdict::violation("FROZEN_FINDINGS_REPLACED"));
                    }
                }
            }

            if let Some(expected_head) = self.frozen_head_sha.as_deref() {
                if field(event, "frozen_head_sha") != Some(expected_head) {
                    return Err(Verdict::violation("FROZEN_HEAD_MISMATCH"));
                }
            }
        }

        if let Some(frozen) = &self.frozen_identities {
            if !current.is_subset(frozen) {
                return Err(Verdict::violation("FROZEN_FINDING_EXPANSION"));
            }
        }

        if from == "BOUNDED_FIX" || to == "BOUNDED_FIX" {
            let paths = event["changed_paths"].as_array().unwrap();

            for path in paths {
                let path = path
                    .as_str()
                    .ok_or_else(|| Verdict::incomplete("CHANGED_PATH_INVALID"))?;

                if !self.frozen_paths.contains(path) {
                    return Err(Verdict::violation("FROZEN_SCOPE_EXPANSION"));
                }
            }
        }

        validate_new_findings(event)?;
        validate_regressions(event)?;

        if to == "INDEPENDENT_REVIEW" {
            if let Some(frozen) = &self.frozen_identities {
                validate_review_statuses(event, frozen)?;
            }
        }

        if to == "BOUNDED_FIX" {
            if round <= self.previous_fix_round {
                return Err(Verdict::violation("DIVERGENCE_OSCILLATION"));
            }

            self.previous_fix_round = round;
        } else if round < self.previous_fix_round {
            return Err(Verdict::violation("FIX_ROUND_REGRESSION"));
        }

        if let Some(event_id) = field(event, "event_id") {
            if self.previous_event_id.as_deref() == Some(event_id) {
                let fingerprint = sha256(
                    serde_json::to_vec(event)
                        .map_err(|_| Verdict::incomplete("EVENT_SERIALIZATION_FAILED"))?
                        .as_slice(),
                );

                if self.last_event_fingerprint.as_deref() == Some(&fingerprint) {
                    return Ok(());
                }

                return Err(Verdict::violation("EVENT_ID_REUSED"));
            }

            self.previous_event_id = Some(event_id.to_string());
            self.last_event_fingerprint = Some(sha256(
                serde_json::to_vec(event)
                    .map_err(|_| Verdict::incomplete("EVENT_SERIALIZATION_FAILED"))?
                    .as_slice(),
            ));
        }

        if to == "BOUNDED_FIX" {
            if let Some(fingerprint) = event["error_fingerprints"]
                .as_array()
                .unwrap()
                .first()
                .and_then(Value::as_str)
            {
                if let Some((previous_round, previous)) = &self.previous_fingerprint {
                    if *previous_round + 1 == round && previous == fingerprint {
                        validate_strategy_change(event)?;
                        self.pending_action = Some("CHANGE_STRATEGY");
                    }
                }

                self.previous_fingerprint = Some((round, fingerprint.to_string()));
            } else {
                self.previous_fingerprint = None;
            }

            if round >= MAX_FIX_ROUNDS && self.previous_vector.is_some() {
                let vector = DefectVector::from_event(event)
                    .ok_or_else(|| Verdict::incomplete("DEFECT_VECTOR_INVALID"))?;

                if vector.has_major_debt()
                    && self.stagnant_review_rounds < STAGNANT_REVIEW_ROUNDS_LIMIT.saturating_sub(1)
                {
                    validate_escalation(event)?;
                    self.pending_action = Some("ESCALATE_SPLIT");
                }
            }
        }

        if event.get("http_status").and_then(Value::as_u64) == Some(413)
            || event.get("model_control_lost").and_then(Value::as_bool) == Some(true)
        {
            validate_rotation(event)?;
            self.pending_action = Some("SESSION_ROTATE");
        }

        let vector = DefectVector::from_event(event)
            .ok_or_else(|| Verdict::incomplete("DEFECT_VECTOR_INVALID"))?;

        // A defect-vector increase is evidence to retain, not a gate violation by itself.
        // Explicit regression evidence is rejected above by validate_regressions and
        // validate_review_statuses.
        if to == "BOUNDED_FIX"
            && self.frozen_identities.is_some()
            && self.previous_review_vector.is_none()
        {
            self.previous_review_vector = Some(vector);
        }

        if to == "INDEPENDENT_REVIEW" && self.frozen_identities.is_some() {
            if let Some(previous_review) = self.previous_review_vector {
                if vector == previous_review {
                    self.stagnant_review_rounds = self.stagnant_review_rounds.saturating_add(1);
                } else {
                    // Any changed vector ends the consecutive-stagnation sequence.
                    // This includes a valid increase, which is retained for later review.
                    self.stagnant_review_rounds = 0;
                }

                if self.stagnant_review_rounds >= STAGNANT_REVIEW_ROUNDS_LIMIT {
                    self.pending_action = Some("CHANGE_STRATEGY");
                }
            }

            self.previous_review_vector = Some(vector);
        }

        self.previous_vector = Some(vector);
        self.state = to.to_string();

        Ok(())
    }
}

pub fn evaluate(document: &Value) -> Verdict {
    if document.get("schema_version").and_then(Value::as_u64) != Some(SCHEMA_VERSION) {
        return Verdict::violation("SCHEMA_VERSION_INVALID");
    }

    let events = match document.get("events").and_then(Value::as_array) {
        Some(events) if !events.is_empty() => events,
        _ => return Verdict::incomplete("EVENTS_MISSING"),
    };

    let mut state = EvaluationState::new();

    for event in events {
        if let Err(verdict) = state.process(event) {
            return verdict;
        }
    }

    if state.state != "MERGED" {
        return Verdict::incomplete("FSM_NOT_TERMINAL");
    }

    if !state.previous_vector.is_some_and(DefectVector::is_zero) {
        return Verdict::violation("DEFECT_VECTOR_NOT_ZERO");
    }

    if let Some(action) = state.pending_action {
        return Verdict::action(action, "CONTROL_ACTION_REQUIRED");
    }

    Verdict::pass()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vector() {
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn vector_is_componentwise_monotonic() {
        let first = DefectVector {
            ci_failures: 2,
            blockers: 1,
            majors: 3,
        };
        let second = DefectVector {
            ci_failures: 1,
            blockers: 1,
            majors: 2,
        };
        assert!(first.non_increasing(second));
    }

    #[test]
    fn vector_rejects_hidden_regression() {
        let first = DefectVector {
            ci_failures: 1,
            blockers: 1,
            majors: 1,
        };
        let second = DefectVector {
            ci_failures: 2,
            blockers: 0,
            majors: 0,
        };
        assert!(!first.non_increasing(second));
    }
}
