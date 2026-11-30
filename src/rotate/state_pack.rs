use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FrozenSpec {
    pub spec_id: String,
    pub version: u64,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ErrorFingerprint {
    pub digest: String,
    pub occurrences: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BudgetState {
    pub tool_calls_used: u64,
    pub tool_calls_remaining: u64,
    pub exec_actions_used: u64,
    pub exec_actions_remaining: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PolicyReference {
    pub policy_id: String,
    pub version: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatePack {
    pub schema_version: String,
    pub state_pack_id: String,
    pub work_item_id: String,
    pub repo: String,
    pub pr: u64,
    pub base_sha: String,
    pub head_sha: String,
    pub fsm_state_version: u64,
    pub frozen_spec: Option<FrozenSpec>,
    pub open_findings: Option<Vec<Value>>,
    pub open_findings_hash: String,
    pub attempt_round: u64,
    pub error_fingerprints: Option<Vec<ErrorFingerprint>>,
    pub completed_actions: Vec<Value>,
    pub pending_actions: Vec<Value>,
    pub anchor_refs: Vec<Value>,
    pub budgets: BudgetState,
    pub capability_scope: Value,
    pub publication_fence: Value,
    pub policy_ref: PolicyReference,
    pub content_hash: String,
    pub created_at: String,
    pub supersedes: Option<String>,
}

impl StatePack {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != "0.1" {
            return Err("schema_version must be 0.1".into());
        }
        if !valid_work_item_id(&self.work_item_id) {
            return Err("invalid work_item_id".into());
        }
        if self.repo.split('/').count() != 2 || self.repo.split('/').any(str::is_empty) {
            return Err("repo must be owner/name".into());
        }
        if self.pr == 0 {
            return Err("pr must be positive".into());
        }
        if !valid_sha(&self.base_sha) || !valid_sha(&self.head_sha) {
            return Err("base_sha and head_sha must be full SHA-1 commit identifiers".into());
        }
        let frozen = self
            .frozen_spec
            .as_ref()
            .ok_or_else(|| "frozen_spec is required".to_owned())?;
        if frozen.spec_id.trim().is_empty()
            || frozen.version == 0
            || !valid_sha256(&frozen.content_hash)
        {
            return Err("invalid frozen_spec".into());
        }

        let findings = self
            .open_findings
            .as_ref()
            .ok_or_else(|| "open_findings is required".to_owned())?;

        if !valid_sha256(&self.open_findings_hash) {
            return Err("open_findings_hash must be SHA-256".into());
        }
        let findings_value = Value::Array(findings.clone());

        if hash_json(&findings_value)? != self.open_findings_hash {
            return Err("open_findings_hash does not match open_findings".to_owned());
        }

        for finding in findings {
            for field in [
                "finding_id",
                "severity",
                "description",
                "status",
                "first_discovered_head_sha",
                "first_discovered_at",
                "closed_at",
                "closed_validation_head_sha",
                "closure_anchor_id",
                "related_attempt_ids",
                "related_anchor_ids",
            ] {
                if !finding
                    .as_object()
                    .is_some_and(|object| object.contains_key(field))
                {
                    return Err(format!("OpenFinding missing field: {field}"));
                }
            }

            let severity = finding["severity"]
                .as_str()
                .ok_or_else(|| "invalid finding severity".to_owned())?;

            if !matches!(severity, "BLOCKER" | "MAJOR" | "MINOR") {
                return Err("invalid finding severity".into());
            }

            let status = finding["status"]
                .as_str()
                .ok_or_else(|| "invalid finding status".to_owned())?;

            if !matches!(status, "open" | "closed" | "reopened") {
                return Err("invalid finding status".into());
            }

            if !valid_sha(
                finding["first_discovered_head_sha"]
                    .as_str()
                    .ok_or_else(|| "invalid first_discovered_head_sha".to_owned())?,
            ) {
                return Err("invalid first_discovered_head_sha".into());
            }

            if !finding["related_attempt_ids"].is_array()
                || !finding["related_anchor_ids"].is_array()
            {
                return Err("finding related references must be arrays".into());
            }
        }

        let fingerprints = self
            .error_fingerprints
            .as_ref()
            .ok_or_else(|| "error_fingerprints is required".to_owned())?;

        for fingerprint in fingerprints {
            if !valid_sha256(&fingerprint.digest) || fingerprint.occurrences == 0 {
                return Err("invalid error fingerprint".into());
            }
        }

        for action in &self.completed_actions {
            if action
                .get("idempotency_key")
                .and_then(Value::as_str)
                .is_none()
            {
                return Err("completed action missing idempotency_key".into());
            }
        }

        for action in &self.pending_actions {
            if action
                .get("idempotency_key")
                .and_then(Value::as_str)
                .is_none()
                || action.get("owner_role").and_then(Value::as_str).is_none()
                || action.get("preconditions").is_none()
            {
                return Err("pending action missing required fields".into());
            }
        }

        for anchor in &self.anchor_refs {
            if anchor.get("anchor_id").and_then(Value::as_str).is_none()
                || anchor.get("repo").and_then(Value::as_str).is_none()
                || anchor.get("pr").and_then(Value::as_u64).is_none()
                || anchor.get("head_sha").and_then(Value::as_str).is_none()
                || anchor.get("ci_state").and_then(Value::as_str).is_none()
            {
                return Err("anchor reference is incomplete".into());
            }
        }

        if self.policy_ref.policy_id.trim().is_empty()
            || self.policy_ref.version.trim().is_empty()
            || !valid_sha256(&self.policy_ref.content_hash)
        {
            return Err("invalid policy_ref".into());
        }

        DateTime::parse_from_rfc3339(&self.created_at)
            .map_err(|_| "created_at must be RFC3339".to_owned())?;

        if !valid_sha256(&self.content_hash) {
            return Err("content_hash must be SHA-256".into());
        }

        if self.state_pack_id != self.state_pack_id()? {
            return Err("state_pack_id does not match idempotency key".into());
        }

        if self.calculate_content_hash()? != self.content_hash {
            return Err("content_hash does not match canonical StatePack".into());
        }

        Ok(())
    }

    pub fn canonical_value(&self) -> Result<Value, String> {
        let mut value = serde_json::to_value(self).map_err(|e| e.to_string())?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| "state pack must serialize to an object".to_owned())?;
        object.remove("content_hash");
        object.remove("state_pack_id");
        Ok(value)
    }

    pub fn calculate_content_hash(&self) -> Result<String, String> {
        let bytes = canonical_json(&self.canonical_value()?)?;
        Ok(sha256(&bytes))
    }

    pub fn open_findings_digest(findings: &[Value]) -> Result<String, String> {
        let findings_value = Value::Array(findings.to_vec());
        hash_json(&findings_value)
    }

    pub fn idempotency_key(&self) -> Result<String, String> {
        let attempt_round = self.attempt_round.to_string();
        let fields: [&[u8]; 4] = [
            self.work_item_id.as_bytes(),
            self.head_sha.as_bytes(),
            self.open_findings_hash.as_bytes(),
            attempt_round.as_bytes(),
        ];

        let mut data = Vec::new();

        for field in fields {
            let length =
                u64::try_from(field.len()).map_err(|_| "idempotency field too long".to_owned())?;

            data.extend_from_slice(&length.to_be_bytes());
            data.extend_from_slice(field);
        }

        Ok(sha256(&data))
    }

    pub fn state_pack_id(&self) -> Result<String, String> {
        let key = self.idempotency_key()?;
        Ok(format!("sp_{}", &key[..32]))
    }

    pub fn completed_action(&self, key: &str) -> bool {
        self.completed_actions
            .iter()
            .any(|action| action.get("idempotency_key").and_then(Value::as_str) == Some(key))
    }

    pub fn assert_action_not_completed(&self, key: &str) -> Result<(), String> {
        if self.completed_action(key) {
            return Err(format!("completed action cannot be repeated: {key}"));
        }
        Ok(())
    }

    pub fn finalize_hash(&mut self) -> Result<(), String> {
        self.content_hash = self.calculate_content_hash()?;
        self.state_pack_id = self.state_pack_id()?;
        Ok(())
    }

    pub fn canonical_record_map(&self) -> Result<Map<String, Value>, String> {
        serde_json::to_value(self)
            .map_err(|e| e.to_string())?
            .as_object()
            .cloned()
            .ok_or_else(|| "state pack is not an object".to_owned())
    }
}

pub fn canonical_json(value: &Value) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|e| e.to_string())
}

pub fn hash_json(value: &Value) -> Result<String, String> {
    Ok(sha256(&canonical_json(value)?))
}

pub fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn valid_sha(value: &str) -> bool {
    value.len() == 40
        && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        && value.bytes().all(|byte| !byte.is_ascii_uppercase())
}

pub fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        && value.bytes().all(|byte| !byte.is_ascii_uppercase())
}

pub fn valid_work_item_id(value: &str) -> bool {
    let Some(uuid) = value.strip_prefix("wi_") else {
        return false;
    };

    let bytes = uuid.as_bytes();

    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes[14] == b'4'
        && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
        && uuid.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

pub fn utc_now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true)
}
