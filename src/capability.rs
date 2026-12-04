use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

const EXPECTED_ISSUER: &str = "SO";
const EXPECTED_AUDIENCE: &str = "ma.memory-adapter";
pub const OP_MEMORY_STORE: &str = "memory.store";
pub const OP_MEMORY_RETRIEVE: &str = "memory.retrieve";
pub const OP_MEMORY_RETRIEVE_CROSS_SESSION: &str = "memory.retrieve_cross_session";

const SIGNING_DOMAIN: &[u8] = b"MA-CAPABILITY-V1\0";

#[derive(Debug, Serialize, Deserialize)]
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

/// Opaque capability that can only be produced after signature, issuer, audience, scope and expiry checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedCapability {
    capability_id: String,
    subject: String,
    role: String,
    expires_at: u64,
    work_item_ids: Vec<String>,
    session_ids: Vec<String>,
    operations: Vec<String>,
}
impl VerifiedCapability {
    pub fn capability_id(&self) -> &str {
        &self.capability_id
    }
    pub fn subject(&self) -> &str {
        &self.subject
    }
    pub fn role(&self) -> &str {
        &self.role
    }
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }
    pub fn permits_work_item(&self, work_item_id: &str) -> bool {
        self.work_item_ids.iter().any(|id| id == work_item_id)
    }
    pub fn permits_session(&self, session_id: &str) -> bool {
        self.session_ids.iter().any(|id| id == session_id)
    }
    pub fn permits_operation(&self, operation: &str) -> bool {
        self.operations.iter().any(|allowed| allowed == operation)
    }
    pub fn work_item_ids(&self) -> &[String] {
        &self.work_item_ids
    }
    pub fn session_ids(&self) -> &[String] {
        &self.session_ids
    }
    pub fn operations(&self) -> &[String] {
        &self.operations
    }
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

/// Maps a verified capability role to the compiler's author-role vocabulary.
///
/// Coordinator and unknown roles are deliberately rejected. The caller must
/// only invoke this function after capability verification has succeeded.
pub fn capability_author_role(
    capability: &VerifiedCapability,
) -> Result<&'static str, CapabilityFailure> {
    match capability.role.as_str() {
        "Worker" => Ok("implementer"),
        "Reviewer" => Ok("reviewer"),
        _ => Err(CapabilityFailure::new(
            "CAPABILITY_ROLE_DENIED",
            "capability role is not permitted to compile typed context",
        )),
    }
}

/// Verify a signed capability and return an opaque authenticated identity.
/// The operation in `request` is checked by the same authorization path used by the API.
pub fn verify_and_authenticate(
    request: &Value,
    key: &[u8],
) -> Result<VerifiedCapability, CapabilityFailure> {
    let typed_request = request
        .get("payload")
        .and_then(|payload| payload.get("scope"))
        .is_some();
    if typed_request {
        authorize_typed_request(request, key)?;
    } else {
        authorize_request(request, key)?;
    }
    let capability_value = request
        .as_object()
        .and_then(|object| object.get("capability"))
        .ok_or_else(|| CapabilityFailure::new("CAPABILITY_INVALID", "capability is required"))?;
    let capability: Capability =
        serde_json::from_value(capability_value.clone()).map_err(|_| {
            CapabilityFailure::new("CAPABILITY_INVALID", "capability structure is invalid")
        })?;
    if !matches!(capability.role.as_str(), "Worker" | "Reviewer" | "System") {
        return Err(CapabilityFailure::new(
            "CAPABILITY_ROLE_DENIED",
            "principal role is not supported",
        ));
    }
    Ok(VerifiedCapability {
        capability_id: capability.capability_id,
        subject: capability.subject,
        role: capability.role,
        expires_at: capability.expires_at,
        work_item_ids: capability.work_item_ids,
        session_ids: capability.session_ids,
        operations: capability.operations,
    })
}

/// Preserves the original untyped authorization API and behavior.
pub fn authorize_request(request: &Value, key: &[u8]) -> Result<(), CapabilityFailure> {
    authorize_request_inner(request, key, false).map(|_| ())
}

/// Preserves the original typed authorization API and behavior.
pub fn authorize_typed_request(request: &Value, key: &[u8]) -> Result<(), CapabilityFailure> {
    authorize_request_inner(request, key, true).map(|_| ())
}

/// Strict typed authorization. Missing or malformed scope never falls back to legacy authorization.
pub fn verify_typed_and_authenticate(
    request: &Value,
    key: &[u8],
) -> Result<VerifiedCapability, CapabilityFailure> {
    let operation = request
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let capability = authorize_request_inner(request, key, operation != "get_store_status")?;
    if !matches!(capability.role.as_str(), "Worker" | "Reviewer" | "System") {
        return Err(CapabilityFailure::new(
            "CAPABILITY_ROLE_DENIED",
            "principal role is not supported",
        ));
    }
    Ok(VerifiedCapability {
        capability_id: capability.capability_id,
        subject: capability.subject,
        role: capability.role,
        expires_at: capability.expires_at,
        work_item_ids: capability.work_item_ids,
        session_ids: capability.session_ids,
        operations: capability.operations,
    })
}

fn authorize_request_inner(
    request: &Value,
    key: &[u8],
    typed: bool,
) -> Result<Capability, CapabilityFailure> {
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

    // The only cryptographic verification point for all public authorization
    // entry points. The verified object is returned on success.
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
        "get_store_status" if !typed => {}
        _ => {
            return Err(CapabilityFailure::new(
                "CAPABILITY_OPERATION_DENIED",
                "operation is not permitted",
            ));
        }
    }

    let required_operation = if operation == "store" {
        OP_MEMORY_STORE
    } else {
        OP_MEMORY_RETRIEVE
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

    if typed {
        let scope = payload
            .get("scope")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                CapabilityFailure::new("CAPABILITY_SCOPE_DENIED", "typed scope is required")
            })?;
        if scope
            .get("repository")
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        {
            return Err(CapabilityFailure::new(
                "CAPABILITY_SCOPE_DENIED",
                "repository is required in typed scope",
            ));
        }
    }
    let work_item_id = if typed {
        payload
            .get("scope")
            .and_then(|scope| scope.get("work_item_id"))
    } else {
        payload.get("work_item_id")
    }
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

    let is_compile_context = typed
        && operation == "retrieve"
        && payload.get("capability").and_then(Value::as_str) == Some("compile_context");

    let session_id = if typed {
        payload
            .get("scope")
            .and_then(|scope| scope.get("session_id"))
            .or_else(|| {
                payload
                    .get("memory")
                    .and_then(|memory| memory.get("created_by"))
                    .and_then(|created_by| created_by.get("session_id"))
            })
            .or_else(|| payload.get("session_id"))
    } else {
        payload.get("session_id")
    }
    .and_then(Value::as_str)
    .filter(|value| !value.trim().is_empty());

    if let Some(session_id) = session_id {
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
    } else if !is_compile_context {
        return Err(CapabilityFailure::new(
            "CAPABILITY_SESSION_DENIED",
            "session_id is required for capability-authorized memory access",
        ));
    }

    // Cross-session retrieval is a separate signed permission. Both
    // memory.retrieve and memory.retrieve_cross_session are required.
    // Check it after WorkItem and Session authorization so that an
    // unauthorized session retains CAPABILITY_SESSION_DENIED precedence.
    if operation == "retrieve"
        && payload.get("cross_session") == Some(&Value::Bool(true))
        && !operation_allowed(&capability, OP_MEMORY_RETRIEVE_CROSS_SESSION)
    {
        return Err(CapabilityFailure::new(
            "CAPABILITY_OPERATION_DENIED",
            "capability does not grant cross-session retrieval",
        ));
    }

    match (capability.role.as_str(), operation) {
        ("Worker", "store" | "retrieve" | "get_store_status") => {}
        ("Reviewer", "retrieve" | "get_store_status") => {}
        ("System", "store" | "retrieve") => {}
        _ => {
            return Err(CapabilityFailure::new(
                "CAPABILITY_OPERATION_DENIED",
                "role does not permit this memory operation",
            ));
        }
    }

    Ok(capability)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed_capability(role: &str, operations: &[&str], key: &[u8]) -> Capability {
        let mut capability = Capability {
            capability_id: "cap-typed-test".into(),
            issuer: EXPECTED_ISSUER.into(),
            audience: EXPECTED_AUDIENCE.into(),
            subject: "typed-test".into(),
            role: role.into(),
            work_item_ids: vec!["wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into()],
            session_ids: vec!["worker-session".into(), "reviewer-session".into()],
            operations: operations.iter().map(|value| (*value).into()).collect(),
            expires_at: 4_102_444_800,
            max_spawn_depth: 0,
            current_spawn_depth: 0,
            signature: String::new(),
        };
        let mut mac = HmacSha256::new_from_slice(key).expect("valid test key");
        mac.update(&canonical_signing_bytes(&capability));
        capability.signature = hex::encode(mac.finalize().into_bytes());
        capability
    }

    fn typed_request(capability: Capability, operation: &str) -> Value {
        let mut request = serde_json::json!({
            "operation": operation,
            "payload": {
                "scope": {
                    "work_item_id": "wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                    "session_id": "reviewer-session",
                    "repository": "oahcom/ai-memory-adapter"
                },
                "session_id": "reviewer-session",
                "memory": {
                    "created_by": {
                        "session_id": "worker-session"
                    }
                }
            }
        });
        request["capability"] = serde_json::to_value(capability).expect("serialize capability");
        request
    }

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

    #[test]
    fn verify_and_authenticate_returns_opaque_signed_principal() {
        let key = b"0123456789abcdef0123456789abcdef";
        let capability = signed_capability("Worker", &["memory.retrieve"], key);
        let request = typed_request(capability, "retrieve");
        let verified = verify_and_authenticate(&request, key).expect("signed capability verifies");
        assert_eq!(verified.subject(), "typed-test");
        assert_eq!(verified.role(), "Worker");
        assert!(verified.permits_work_item("wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"));
        assert!(verified.permits_session("reviewer-session"));
        assert!(verify_and_authenticate(&request, b"wrong-test-key").is_err());
    }

    #[test]
    fn typed_worker_can_store_and_retrieve_in_scope() {
        let key = b"0123456789abcdef0123456789abcdef";
        for operation in ["store", "retrieve"] {
            let capability = signed_capability("Worker", &["memory.store", "memory.retrieve"], key);
            let request = typed_request(capability, operation);
            assert!(authorize_typed_request(&request, key).is_ok());
        }
    }

    #[test]
    fn typed_reviewer_can_retrieve_but_cannot_store() {
        let key = b"0123456789abcdef0123456789abcdef";
        let retrieve = typed_request(
            signed_capability("Reviewer", &["memory.retrieve"], key),
            "retrieve",
        );
        assert!(authorize_typed_request(&retrieve, key).is_ok());

        let store = typed_request(
            signed_capability("Reviewer", &["memory.store"], key),
            "store",
        );
        assert_eq!(
            authorize_typed_request(&store, key)
                .expect_err("Reviewer cannot store")
                .code,
            "CAPABILITY_OPERATION_DENIED"
        );
    }

    #[test]
    fn strict_typed_authentication_never_falls_back_to_legacy_scope() {
        let key = b"0123456789abcdef0123456789abcdef";
        let capability = signed_capability("Worker", &["memory.retrieve"], key);
        let mut request = typed_request(capability, "retrieve");
        request["payload"].as_object_mut().unwrap().remove("scope");
        request["payload"]["work_item_id"] =
            Value::String("wi_aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into());
        // The legacy shape is valid, but this strict typed path must not fall back to it.
        assert!(verify_and_authenticate(&request, key).is_ok());
        assert_eq!(
            verify_typed_and_authenticate(&request, key)
                .unwrap_err()
                .code,
            "CAPABILITY_SCOPE_DENIED"
        );
    }

    #[test]
    fn worker_and_reviewer_capabilities_cannot_acquire_system_role() {
        let key = b"0123456789abcdef0123456789abcdef";
        for role in ["Worker", "Reviewer"] {
            let capability = signed_capability(role, &["memory.retrieve"], key);
            let request = typed_request(capability, "retrieve");
            let verified = verify_typed_and_authenticate(&request, key).unwrap();
            assert_eq!(verified.role(), role);
            assert_ne!(verified.role(), "System");
            let principal =
                crate::storage::PrincipalAuthenticator::from_verified_capability(&verified)
                    .unwrap();
            assert_ne!(
                principal.role(),
                crate::storage::typed_memory::AuthorRole::System
            );
            assert_eq!(
                principal.role(),
                if role == "Worker" {
                    crate::storage::typed_memory::AuthorRole::Implementer
                } else {
                    crate::storage::typed_memory::AuthorRole::Reviewer
                }
            );
        }
    }

    #[test]
    fn typed_scope_and_session_are_checked_at_v02_paths() {
        let key = b"0123456789abcdef0123456789abcdef";
        let capability = signed_capability("Worker", &["memory.store", "memory.retrieve"], key);

        let mut wrong_scope = typed_request(capability, "retrieve");
        wrong_scope["payload"]["scope"]["work_item_id"] =
            Value::String("wi_bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".into());
        assert_eq!(
            authorize_typed_request(&wrong_scope, key)
                .expect_err("scope must be checked")
                .code,
            "CAPABILITY_SCOPE_DENIED"
        );

        let capability = signed_capability("Worker", &["memory.store", "memory.retrieve"], key);
        let mut wrong_session = typed_request(capability, "store");
        wrong_session["payload"]["scope"]["session_id"] =
            Value::String("unauthorized-session".into());
        assert_eq!(
            authorize_typed_request(&wrong_session, key)
                .expect_err("store session must be checked at independent typed scope")
                .code,
            "CAPABILITY_SESSION_DENIED"
        );

        let capability = signed_capability("Worker", &["memory.store", "memory.retrieve"], key);
        let mut missing_session = typed_request(capability, "retrieve");
        missing_session["payload"]["scope"]["session_id"] = Value::String("".into());
        assert_eq!(
            authorize_typed_request(&missing_session, key)
                .expect_err("retrieve session must be non-empty")
                .code,
            "CAPABILITY_SESSION_DENIED"
        );
    }

    #[test]
    fn authorized_capability_returns_the_verified_typed_capability() {
        let key = b"0123456789abcdef0123456789abcdef";
        let capability = signed_capability("Worker", &["memory.store", "memory.retrieve"], key);
        let request = typed_request(capability, "retrieve");

        let verified = verify_typed_and_authenticate(&request, key)
            .expect("typed capability must be authorized");

        assert_eq!(verified.role, "Worker");
        assert_eq!(capability_author_role(&verified), Ok("implementer"));
    }

    #[test]
    fn compile_context_typed_retrieve_does_not_require_a_session_id() {
        let key = b"0123456789abcdef0123456789abcdef";
        let capability = signed_capability("Reviewer", &["memory.retrieve"], key);
        let mut request = typed_request(capability, "retrieve");
        request["payload"]
            .as_object_mut()
            .expect("payload object")
            .remove("session_id");
        request["payload"]["capability"] = Value::String("compile_context".into());

        let verified = verify_typed_and_authenticate(&request, key)
            .expect("compile_context uses work-item scope without session binding");

        assert_eq!(verified.role, "Reviewer");
        assert_eq!(capability_author_role(&verified), Ok("reviewer"));
    }

    #[test]
    fn coordinator_and_unknown_roles_are_denied_for_compilation() {
        let key = b"0123456789abcdef0123456789abcdef";

        for role in ["Coordinator", "Unknown"] {
            let capability = signed_capability(role, &["memory.retrieve"], key);
            let request = typed_request(capability, "retrieve");
            let failure = verify_typed_and_authenticate(&request, key)
                .expect_err("unsupported role must fail authorization");

            assert_eq!(failure.code, "CAPABILITY_OPERATION_DENIED");
        }

        let capability = signed_capability("System", &["memory.retrieve"], key);
        let request = typed_request(capability, "retrieve");
        let verified =
            verify_typed_and_authenticate(&request, key).expect("System capability verifies");

        assert_eq!(
            capability_author_role(&verified)
                .expect_err("System must not compile typed context")
                .code,
            "CAPABILITY_ROLE_DENIED"
        );
    }
}
