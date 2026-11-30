use serde::{Deserialize, Serialize};

use super::policy::RotationPolicy;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RotationObservation {
    pub context_chars: Option<u64>,
    pub context_budget_chars: Option<u64>,
    pub tool_calls: Option<u32>,
    pub repeated_fingerprint_occurrences: Option<u32>,
    pub output_bytes: Option<u64>,
    pub seconds_since_last_rotation: Option<u64>,
    pub consecutive_rotations: Option<u32>,
    pub source_session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RotationDecision {
    pub triggered: bool,
    pub reason: Option<String>,
    pub source_session_id: String,
    pub policy_missing: bool,
    pub observations_missing: Vec<String>,
}

impl RotationDecision {
    pub fn no_trigger(session: &str, policy_missing: bool) -> Self {
        Self {
            triggered: false,
            reason: None,
            source_session_id: session.to_owned(),
            policy_missing,
            observations_missing: Vec::new(),
        }
    }
}

pub fn evaluate(
    policy: Option<&RotationPolicy>,
    observation: &RotationObservation,
) -> RotationDecision {
    let Some(policy) = policy else {
        let mut decision = RotationDecision::no_trigger(&observation.source_session_id, true);
        decision.observations_missing.push("policy_missing".into());
        return decision;
    };

    if policy.validate().is_err() {
        let mut decision = RotationDecision::no_trigger(&observation.source_session_id, false);
        decision.observations_missing.push("policy_invalid".into());
        return decision;
    }

    let mut missing = Vec::new();

    let context = match (observation.context_chars, observation.context_budget_chars) {
        (Some(chars), Some(budget)) if budget > 0 => {
            (chars.saturating_mul(100) / budget) >= u64::from(policy.context_usage_percent)
        }
        _ => {
            missing.push("context_chars_or_budget".into());
            false
        }
    };

    let tools = match observation.tool_calls {
        Some(value) => value >= policy.tool_calls_per_round,
        None => {
            missing.push("tool_calls".into());
            false
        }
    };

    let fingerprint = match observation.repeated_fingerprint_occurrences {
        Some(value) => value >= policy.repeated_fingerprint_occurrences,
        None => {
            missing.push("repeated_fingerprint_occurrences".into());
            false
        }
    };

    let output = match observation.output_bytes {
        Some(value) => value > policy.output_bytes_per_round,
        None => {
            missing.push("output_bytes".into());
            false
        }
    };

    let cooldown_allowed = match observation.seconds_since_last_rotation {
        Some(value) => value >= policy.cooldown_seconds,
        None => {
            missing.push("seconds_since_last_rotation".into());
            false
        }
    };

    let rotation_limit_allowed = match observation.consecutive_rotations {
        Some(value) => value < policy.max_consecutive_rotations,
        None => {
            missing.push("consecutive_rotations".into());
            false
        }
    };

    let reason = if context {
        Some("context_budget".to_owned())
    } else if tools {
        Some("tool_calls".to_owned())
    } else if fingerprint {
        Some("error_fingerprint_repeat".to_owned())
    } else if output {
        Some("output_bytes".to_owned())
    } else {
        None
    };

    let triggered = reason.is_some() && cooldown_allowed && rotation_limit_allowed;

    RotationDecision {
        triggered,
        reason: if triggered { reason } else { None },
        source_session_id: observation.source_session_id.clone(),
        policy_missing: false,
        observations_missing: missing,
    }
}
