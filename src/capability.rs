use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub capability_id: String,
    pub role: String,
    pub work_item_ids: Vec<String>,
    pub operations: Vec<String>,
    pub expires_at: u64,
    pub max_spawn_depth: u8,
    pub current_spawn_depth: u8,
    pub signature: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CapabilityFailure {
    pub code: &'static str,
    pub message: &'static str,
}

impl CapabilityFailure {
    fn new(code: &'static str, message: &'static str) -> Self {
        Self { code, message }
    }
}

#[derive(Serialize)]
struct SignedCapability<'a> {
    capability_id: &'a str,
    role: &'a str,
    work_item_ids: &'a [String],
    operations: &'a [String],
    expires_at: u64,
    max_spawn_depth: u8,
    current_spawn_depth: u8,
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    if value.len() != 64 || !value.is_ascii() {
        return None;
    }

    let mut output = Vec::with_capacity(32);
    let bytes = value.as_bytes();

    for i in (0..bytes.len()).step_by(2) {
        let high = (bytes[i] as char).to_digit(16)?;
        let low = (bytes[i + 1] as char).to_digit(16)?;
        output.push(((high << 4) | low) as u8);
    }

    Some(output)
}

fn signed_bytes(capability: &Capability) -> Result<Vec<u8>, CapabilityFailure> {
    let signed = SignedCapability {
        capability_id: &capability.capability_id,
        role: &capability.role,
        work_item_ids: &capability.work_item_ids,
        operations: &capability.operations,
        expires_at: capability.expires_at,
        max_spawn_depth: capability.max_spawn_depth,
        current_spawn_depth: capability.current_spawn_depth,
    };

    serde_json::to_vec(&signed).map_err(|_| {
        CapabilityFailure::new("CAPABILITY_INVALID", "capability serialization failed")
    })
}

fn verify_signature(capability: &Capability, key: &[u8]) -> Result<(), CapabilityFailure> {
    if key.len() < 32 {
        return Err(CapabilityFailure::new(
            "CAPABILITY_INVALID",
            "capability key must contain at least 32 bytes",
        ));
    }

    let signature = decode_hex(&capability.signature).ok_or_else(|| {
        CapabilityFailure::new(
            "CAPABILITY_INVALID",
            "capability signature must be 64 hexadecimal characters",
        )
    })?;

    let bytes = signed_bytes(capability)?;

    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| {
        CapabilityFailure::new("CAPABILITY_INVALID", "capability MAC initialization failed")
    })?;

    mac.update(&bytes);

    mac.verify_slice(&signature).map_err(|_| {
        CapabilityFailure::new(
            "CAPABILITY_INVALID",
            "capability signature verification failed",
        )
    })
}

fn now_unix_seconds() -> Result<u64, CapabilityFailure> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| {
            CapabilityFailure::new("CAPABILITY_INVALID", "system clock is before UNIX epoch")
        })
}

fn operation_allowed(capability: &Capability, operation: &str) -> bool {
    capability
        .operations
        .iter()
        .any(|allowed| allowed == operation)
}

pub fn authorize_request(request: &Value, key: &[u8]) -> Result<(), CapabilityFailure> {
    let object = request.as_object().ok_or_else(|| {
        CapabilityFailure::new("CAPABILITY_INVALID", "capability request must be an object")
    })?;

    let capability_value = object
        .get("capability")
        .ok_or_else(|| CapabilityFailure::new("CAPABILITY_INVALID", "capability is required"))?;

    let capability: Capability =
        serde_json::from_value(capability_value.clone()).map_err(|_| {
            CapabilityFailure::new("CAPABILITY_INVALID", "capability structure is invalid")
        })?;

    if capability.capability_id.trim().is_empty()
        || capability.work_item_ids.is_empty()
        || capability.operations.is_empty()
    {
        return Err(CapabilityFailure::new(
            "CAPABILITY_INVALID",
            "capability contains empty required fields",
        ));
    }

    verify_signature(&capability, key)?;

    if capability.max_spawn_depth > 1 || capability.current_spawn_depth > capability.max_spawn_depth
    {
        return Err(CapabilityFailure::new(
            "CAPABILITY_DEPTH_EXCEEDED",
            "capability spawn depth exceeds its limit",
        ));
    }

    if capability.expires_at <= now_unix_seconds()? {
        return Err(CapabilityFailure::new(
            "CAPABILITY_EXPIRED",
            "capability has expired",
        ));
    }

    let operation = object
        .get("operation")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CapabilityFailure::new("CAPABILITY_INVALID", "operation must be a string")
        })?;

    match operation {
        "session.create" => {
            return Err(CapabilityFailure::new(
                "CAPABILITY_OPERATION_DENIED",
                "session creation is disabled",
            ));
        }
        "verdict.submit" => {
            let verdict = object
                .get("payload")
                .and_then(|value| value.get("verdict"))
                .and_then(Value::as_str);

            if capability.role == "Worker" && verdict == Some("APPROVE") {
                return Err(CapabilityFailure::new(
                    "VERDICT_SELF_REVIEW_DENIED",
                    "Worker cannot approve its own implementation",
                ));
            }

            return Err(CapabilityFailure::new(
                "CAPABILITY_OPERATION_DENIED",
                "verdict submission is not available through memory-stdio",
            ));
        }
        "merge" => {
            return Err(CapabilityFailure::new(
                "MERGE_UNAUTHORIZED",
                "ChatGPT sessions cannot execute merge",
            ));
        }
        "store" | "retrieve" => {}
        _ => {
            return Err(CapabilityFailure::new(
                "CAPABILITY_OPERATION_DENIED",
                "operation is not permitted",
            ));
        }
    }

    let required_operation = if operation == "store" {
        "memory.store"
    } else {
        "memory.retrieve"
    };

    if !operation_allowed(&capability, required_operation) {
        return Err(CapabilityFailure::new(
            "CAPABILITY_OPERATION_DENIED",
            "capability does not grant this operation",
        ));
    }

    let payload = object
        .get("payload")
        .and_then(Value::as_object)
        .ok_or_else(|| CapabilityFailure::new("CAPABILITY_INVALID", "payload must be an object"))?;

    let work_item_id = payload
        .get("work_item_id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CapabilityFailure::new("CAPABILITY_SCOPE_DENIED", "work_item_id is not authorized")
        })?;

    if !capability
        .work_item_ids
        .iter()
        .any(|authorized| authorized == work_item_id)
    {
        return Err(CapabilityFailure::new(
            "CAPABILITY_SCOPE_DENIED",
            "requested work_item_id is outside capability scope",
        ));
    }

    match (capability.role.as_str(), operation) {
        ("Worker", "store" | "retrieve") => {}
        ("Reviewer", "retrieve") => {}
        _ => {
            return Err(CapabilityFailure::new(
                "CAPABILITY_OPERATION_DENIED",
                "role does not permit this memory operation",
            ));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_hmac_sha256_vector_is_verified() {
        let capability: Capability = serde_json::from_value(serde_json::json!({
            "capability_id": "cap-test-001",
            "role": "Worker",
            "work_item_ids": [
                "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
            ],
            "operations": [
                "memory.store",
                "memory.retrieve"
            ],
            "expires_at": 4102444800u64,
            "max_spawn_depth": 0,
            "current_spawn_depth": 0,
            "signature": "071c446dd2b7e70369aa9ca909b18bbcb326e9598ccba380d433445b698466d6"
        }))
        .expect("fixed test capability must deserialize");

        assert!(verify_signature(&capability, b"0123456789abcdef0123456789abcdef").is_ok());
        assert_eq!(
            verify_signature(&capability, b"wrong-test-key")
                .err()
                .map(|error| error.code),
            Some("CAPABILITY_INVALID")
        );
    }
}
