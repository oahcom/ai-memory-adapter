use serde_json::{Map, Value};

use crate::capability::{capability_author_role, VerifiedCapability};
use crate::storage::structured::{MemoryRole, PrincipalAuthenticator, StructuredMemoryStore};
use crate::storage::typed_memory::AuthorRole;
use crate::storage::SqliteStorage;

use super::{
    CompileRequest, ContextCompiler, DEFAULT_REVIEWER_MAX_CHARS, DEFAULT_TYPED_CONTEXT_MAX_CHARS,
};

/// Compile a typed context using the already-verified capability.
///
/// The caller must pass only a VerifiedCapability returned by
/// `capability::verify_typed_and_authenticate`. This function never reads identity
/// or author-role information from the request payload.
pub async fn compile_context(
    db_path: &str,
    payload: &Map<String, Value>,
    capability: &VerifiedCapability,
) -> Result<Value, &'static str> {
    let work_item_id = payload
        .get("scope")
        .and_then(Value::as_object)
        .and_then(|scope| scope.get("work_item_id"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or("COMPILE_CONTEXT_INVALID")?;

    if !capability.permits_work_item(work_item_id) {
        return Err("CAPABILITY_SCOPE_DENIED");
    }

    // The role is derived exclusively from the verified capability.
    let role_name = capability_author_role(capability).map_err(|_| "CAPABILITY_ROLE_DENIED")?;

    let role: MemoryRole = match role_name {
        "implementer" => AuthorRole::Implementer,
        "reviewer" => AuthorRole::Reviewer,
        _ => return Err("CAPABILITY_ROLE_DENIED"),
    };

    let default_max_chars = match role {
        AuthorRole::Reviewer => DEFAULT_REVIEWER_MAX_CHARS,
        _ => DEFAULT_TYPED_CONTEXT_MAX_CHARS,
    };

    let max_chars = payload
        .get("max_chars")
        .cloned()
        .unwrap_or_else(|| Value::from(default_max_chars));

    // Build a fresh CompileRequest object. Do not deserialize caller-provided
    // work_item_id or role, and do not forward unrelated wire fields.
    let mut request_value = serde_json::json!({
        "work_item_id": work_item_id,
        "role": role,
        "max_chars": max_chars,
        "findings_open_only": payload
            .get("findings_open_only")
            .cloned()
            .unwrap_or(Value::Bool(true)),
        "include_attempts": payload
            .get("include_attempts")
            .cloned()
            .unwrap_or(Value::Bool(false)),
        "include_metadata": payload
            .get("include_metadata")
            .cloned()
            .unwrap_or(Value::Bool(true)),
        "base_sha": payload.get("base_sha").cloned().unwrap_or(Value::Null),
        "head_sha": payload.get("head_sha").cloned().unwrap_or(Value::Null),
        "include_types": payload.get("include_types").cloned().unwrap_or(Value::Null),
    });

    // Keep the deserialization boundary explicit: malformed optional fields
    // fail closed rather than being silently coerced.
    let request: CompileRequest =
        serde_json::from_value(request_value.take()).map_err(|_| "COMPILE_CONTEXT_INVALID")?;

    // S1: use an independent read-only compiler connection. No storage
    // ownership or Clone API changes are required.
    let storage = SqliteStorage::open(db_path)
        .await
        .map_err(|_| "COMPILE_CONTEXT_FAILED")?;
    let store = StructuredMemoryStore::new(storage);

    let principal = PrincipalAuthenticator::from_verified_capability(capability)
        .map_err(|_| "CAPABILITY_ROLE_DENIED")?;
    let compiler = ContextCompiler::new(&store);

    let result = compiler
        .compile(request, &principal)
        .await
        .map_err(|_| "COMPILE_CONTEXT_FAILED")?;

    serde_json::to_value(result).map_err(|_| "COMPILE_CONTEXT_FAILED")
}
