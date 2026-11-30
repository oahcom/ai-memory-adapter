use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RotationPolicy {
    pub schema_version: String,
    pub policy_id: String,
    pub version: String,
    pub context_usage_percent: u8,
    pub tool_calls_per_round: u32,
    pub repeated_fingerprint_occurrences: u32,
    pub output_bytes_per_round: u64,
    pub cooldown_seconds: u64,
    pub max_consecutive_rotations: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyStatus {
    Available,
    Missing,
}

impl RotationPolicy {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != "0.1" {
            return Err("unsupported policy schema_version".into());
        }
        if self.policy_id.trim().is_empty() || self.version.trim().is_empty() {
            return Err("policy_id and version are required".into());
        }
        if !(1..=100).contains(&self.context_usage_percent) {
            return Err("context_usage_percent must be in 1..=100".into());
        }
        if self.tool_calls_per_round == 0
            || self.repeated_fingerprint_occurrences == 0
            || self.output_bytes_per_round == 0
            || self.cooldown_seconds == 0
            || self.max_consecutive_rotations == 0
        {
            return Err("policy thresholds must be positive".into());
        }
        Ok(())
    }

    pub fn content_hash(&self) -> Result<String, String> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }

    pub fn load(path: &str) -> Result<Self, String> {
        let content = std::fs::read_to_string(path).map_err(|e| format!("policy_missing: {e}"))?;
        let policy: Self =
            serde_json::from_str(&content).map_err(|e| format!("policy_invalid: {e}"))?;
        policy.validate()?;
        Ok(policy)
    }
}
