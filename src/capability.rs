use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::Value;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

const EXPECTED_ISSUER: &str = "SO";
const EXPECTED_AUDIENCE: &str = "ma.memory-adapter";
const SIGNING_DOMAIN: &[u8] = b"MA-CAPABILITY-V1\0";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub capability_id: String,
    pub issuer: String,
    pub audience: String,
    pub subject: String,
    pub role: String,
    pub work_item_ids: Vec<String>,
    pub session_ids: Vec<String>,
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

fn put_bytes(output: &mut Vec<u8>, value: &[u8]) {
    output.extend_from_slice(&(value.len() as u64).to_be_bytes());
    output.extend_from_slice(value);
}

fn put_string(output: &mut Vec<u8>, value: &str) {
    put_bytes(output, value.as_bytes());
}

fn put_string_list(output: &mut Vec<u8>, values: &[String]) {
    output.extend_from_slice(&(values.len() as u64).to_be_bytes());
    for value in values {
        put_string(output, value);
    }
}

/// Canonical signing format MA-CAPABILITY-V1:
///
/// domain:       ASCII "MA-CAPABILITY-V1\\0"
/// string:       u64 big-endian byte length, followed by UTF-8 bytes
/// string list:  u64 big-endian item count, followed by encoded strings
/// integers:    expires_at u64 BE, max_spawn_depth u8,
///              current_spawn_depth u8
///
/// Field order:
/// capability_id, issuer, audience, subject, role, work_item_ids,
/// session_ids, operations, expires_at, max_spawn_depth,
/// current_spawn_depth.
///
/// The signature field is excluded. This format is independent of JSON
/// serializer behavior and must be implemented identically by the SO issuer.
pub fn canonical_signing_bytes(capability: &Capability) -> Vec<u8> {
    let mut output = Vec::with_capacity(512);
    output.extend_from_slice(SIGNING_DOMAIN);

    put_string(&mut output, &capability.capability_id);
    put_string(&mut output, &capability.issuer);
    put_string(&mut output, &capability.audience);
    put_string(&mut output, &capability.subject);
    put_string(&mut output, &capability.role);

    put_string_list(&mut output, &capability.work_item_ids);
    put_string_list(&mut output, &capability.session_ids);
    put_string_list(&mut output, &capability.operations);

    output.extend_from_slice(&capability.expires_at.to_be_bytes());
    output.push(capability.max_spawn_depth);
    output.push(capability.current_spawn_depth);

    output
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    if value.len() != 64 || !value.is_ascii() {
        return None;
    }

    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(32);

    for index in (0..bytes.len()).step_by(2) {
        let high = match bytes[index] {
            b'0'..=b'9' => bytes[index] - b'0',
            b'a'..=b'f' => bytes[index] - b'a' + 10,
            _ => return None,
        };

        let low = match bytes[index + 1] {
            b'0'..=b'9' => bytes[index + 1] - b'0',
            b'a'..=b'f' => bytes[index + 1] - b'a' + 10,
            _ => return None,
        };

        output.push((high << 4) | low);
    }

    Some(output)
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
            "capability signature must be 64 lowercase hexadecimal characters",
        )
    })?;

    let bytes = canonical_signing_bytes(capability);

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
        || capability.issuer.trim().is_empty()
        || capability.audience.trim().is_empty()
        || capability.subject.trim().is_empty()
        || capability.work_item_ids.is_empty()
        || capability.session_ids.is_empty()
        || capability.operations.is_empty()
    {
        return Err(CapabilityFailure::new(
            "CAPABILITY_INVALID",
            "capability contains empty required fields",
        ));
    }

    verify_signature(&capability, key)?;

    if capability.issuer != EXPECTED_ISSUER {
        return Err(CapabilityFailure::new(
            "CAPABILITY_ISSUER_DENIED",
            "capability issuer is not trusted",
        ));
    }

    if capability.audience != EXPECTED_AUDIENCE {
        return Err(CapabilityFailure::new(
            "CAPABILITY_AUDIENCE_DENIED",
            "capability audience does not identify this adapter",
        ));
    }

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

    let session_id = payload
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            CapabilityFailure::new(
                "CAPABILITY_SESSION_DENIED",
                "session_id is required for capability-authorized memory access",
            )
        })?;

    if !capability
        .session_ids
        .iter()
        .any(|authorized| authorized == session_id)
    {
        return Err(CapabilityFailure::new(
            "CAPABILITY_SESSION_DENIED",
            "requested session_id is outside capability scope",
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

/// v0.2 typed Store authorization.
///
/// This is deliberately separate from authorize_request(): the v0.1
/// payload.work_item_id / payload.session_id authorization path stays intact.
pub fn authorize_typed_request(
    request: &Value,
    key: &[u8],
    kind: crate::adapter::typed::MemoryKind,
) -> Result<(), CapabilityFailure> {
    let object = request.as_object().ok_or_else(|| {
        CapabilityFailure::new("CAPABILITY_INVALID", "capability request must be an object")
    })?;

    if object.get("contract_version").and_then(Value::as_str) != Some("0.2")
        || object.get("operation").and_then(Value::as_str) != Some("store")
    {
        return Err(CapabilityFailure::new(
            "CAPABILITY_INVALID",
            "typed capability authorization requires contract_version 0.2 and operation store",
        ));
    }

    let capability_value = object
        .get("capability")
        .ok_or_else(|| CapabilityFailure::new("CAPABILITY_INVALID", "capability is required"))?;

    let capability: Capability =
        serde_json::from_value(capability_value.clone()).map_err(|_| {
            CapabilityFailure::new("CAPABILITY_INVALID", "capability structure is invalid")
        })?;

    if !matches!(
        capability.role.as_str(),
        "Worker" | "Reviewer" | "Coordinator"
    ) {
        return Err(CapabilityFailure::new(
            "CAPABILITY_INVALID",
            "capability role must be Worker, Reviewer, or Coordinator",
        ));
    }

    if capability.capability_id.trim().is_empty()
        || capability.issuer.trim().is_empty()
        || capability.audience.trim().is_empty()
        || capability.subject.trim().is_empty()
        || capability.work_item_ids.is_empty()
        || capability.session_ids.is_empty()
        || capability.operations.is_empty()
    {
        return Err(CapabilityFailure::new(
            "CAPABILITY_INVALID",
            "capability contains empty required fields",
        ));
    }

    // Same MA-CAPABILITY-V1 signing bytes as v0.1.
    verify_signature(&capability, key)?;

    if capability.issuer != EXPECTED_ISSUER {
        return Err(CapabilityFailure::new(
            "CAPABILITY_ISSUER_DENIED",
            "capability issuer is not trusted",
        ));
    }
    if capability.audience != EXPECTED_AUDIENCE {
        return Err(CapabilityFailure::new(
            "CAPABILITY_AUDIENCE_DENIED",
            "capability audience does not identify this adapter",
        ));
    }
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

    if !operation_allowed(&capability, "memory.store") {
        return Err(CapabilityFailure::new(
            "CAPABILITY_OPERATION_DENIED",
            "capability does not grant this operation",
        ));
    }

    if capability.role == "Coordinator" {
        return Err(CapabilityFailure::new(
            "CAPABILITY_OPERATION_DENIED",
            "role does not permit this memory operation",
        ));
    }

    let scope = object
        .get("scope")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            CapabilityFailure::new("CAPABILITY_SCOPE_DENIED", "scope is not authorized")
        })?;
    let work_item_id = scope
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

    let memory = object
        .get("memory")
        .and_then(Value::as_object)
        .ok_or_else(|| CapabilityFailure::new("CAPABILITY_INVALID", "memory must be an object"))?;
    let created_by = memory
        .get("created_by")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            CapabilityFailure::new("AUTHORITY_VIOLATION", "memory.created_by is required")
        })?;

    // Never infer this session from scope, payload, headers, or capability subject.
    let session_id = created_by
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            CapabilityFailure::new(
                "AUTHORITY_VIOLATION",
                "memory.created_by.session_id is required",
            )
        })?;

    if !capability
        .session_ids
        .iter()
        .any(|authorized| authorized == session_id)
    {
        return Err(CapabilityFailure::new(
            "AUTHORITY_VIOLATION",
            "memory.created_by.session_id is outside capability scope",
        ));
    }

    let created_by_role = created_by
        .get("role")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CapabilityFailure::new("ROLE_FORBIDDEN", "memory.created_by.role is required")
        })?;

    let expected_created_by_role = match capability.role.as_str() {
        "Worker" => "implementer",
        "Reviewer" => "reviewer",
        "Coordinator" => "coordinator",
        _ => unreachable!("role enum was checked above"),
    };
    if created_by_role != expected_created_by_role {
        return Err(CapabilityFailure::new(
            "ROLE_FORBIDDEN",
            "capability role does not authorize memory.created_by.role",
        ));
    }

    if capability.role == "Reviewer" && kind != crate::adapter::typed::MemoryKind::OpenFinding {
        return Err(CapabilityFailure::new(
            "CAPABILITY_OPERATION_DENIED",
            "role does not permit this memory kind",
        ));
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
            "issuer": "SO",
            "audience": "ma.memory-adapter",
            "subject": "worker-001",
            "role": "Worker",
            "work_item_ids": [
                "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
            ],
            "session_ids": ["s001"],
            "operations": [
                "memory.store",
                "memory.retrieve"
            ],
            "expires_at": 4102444800u64,
            "max_spawn_depth": 0,
            "current_spawn_depth": 0,
            "signature": "a8fb496b9595793017ff37d3cec609d18951ce3fc638be67bc8fbc5bbdaad72c"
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

    #[test]
    fn uppercase_signature_hex_is_rejected() {
        let mut capability: Capability = serde_json::from_value(serde_json::json!({
            "capability_id": "cap-test-001",
            "issuer": "SO",
            "audience": "ma.memory-adapter",
            "subject": "worker-001",
            "role": "Worker",
            "work_item_ids": ["wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"],
            "session_ids": ["s001"],
            "operations": ["memory.retrieve"],
            "expires_at": 4102444800u64,
            "max_spawn_depth": 0,
            "current_spawn_depth": 0,
            "signature": "a8fb496b9595793017ff37d3cec609d18951ce3fc638be67bc8fbc5bbdaad72c"
        }))
        .expect("test capability must deserialize");

        capability.signature = capability.signature.to_uppercase();

        assert_eq!(
            verify_signature(&capability, b"0123456789abcdef0123456789abcdef")
                .err()
                .map(|error| error.code),
            Some("CAPABILITY_INVALID")
        );
    }
}
