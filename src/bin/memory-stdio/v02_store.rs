use serde_json::{json, Value};

use ai_memory_adapter::{
    adapter::typed::{build_envelope, request_digest, scope_key, validate_memory, validate_scope},
    storage::receipts::ReceiptWrite,
};

use super::{open_storage, SqliteStorage};

fn ok_v02(request_id: &str, result: Value) -> Value {
    json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "ok": true,
        "result": result
    })
}

fn error_v02(request_id: &str, code: &'static str, message: impl Into<String>) -> Value {
    json!({
        "contract_version": "0.2",
        "request_id": request_id,
        "ok": false,
        "error": {
            "code": code,
            "message": message.into(),
            "retryable": false
        }
    })
}

pub(super) async fn handle(
    request: Value,
    db_path: &str,
    slot: &mut Option<SqliteStorage>,
    capability_key_path: Option<&str>,
    require_capability: bool,
) -> Value {
    let Some(object) = request.as_object() else {
        return error_v02("", "INVALID_REQUEST", "request must be a JSON object");
    };
    let request_id = object
        .get("request_id")
        .and_then(Value::as_str)
        .unwrap_or_default();

    if object.get("operation").and_then(Value::as_str) != Some("store") {
        return error_v02(
            request_id,
            "INVALID_OPERATION",
            "v0.2 currently supports store only",
        );
    }
    if request_id.trim().is_empty() || request_id.len() > 128 {
        return error_v02(
            request_id,
            "INVALID_REQUEST",
            "request_id must be a non-empty string of at most 128 bytes",
        );
    }

    let has_capability = object.contains_key("capability");
    if require_capability && !has_capability {
        return error_v02(
            request_id,
            "CAPABILITY_MISSING",
            "this deployment requires a capability for every request",
        );
    }

    let Some(scope_value) = object.get("scope") else {
        return error_v02(request_id, "INVALID_SCOPE", "scope is required");
    };
    let scope = match validate_scope(scope_value) {
        Ok(scope) => scope,
        Err(message) => return error_v02(request_id, "INVALID_SCOPE", message),
    };

    let Some(memory_value) = object.get("memory") else {
        return error_v02(request_id, "INVALID_REQUEST", "memory is required");
    };
    let memory = match validate_memory(memory_value) {
        Ok(memory) => memory,
        Err(message) => return error_v02(request_id, "INVALID_MEMORY", message),
    };

    // The capability session is sourced only from memory.created_by.session_id.
    if has_capability {
        let Some(key_path) = capability_key_path else {
            return error_v02(
                request_id,
                "CAPABILITY_KEY_UNAVAILABLE",
                "capability verification key is unavailable",
            );
        };
        if !std::path::Path::new(key_path).is_absolute() {
            return error_v02(
                request_id,
                "CAPABILITY_KEY_UNAVAILABLE",
                "capability verification key is unavailable",
            );
        }
        let key = match std::fs::read(key_path) {
            Ok(key) => key,
            Err(_) => {
                return error_v02(
                    request_id,
                    "CAPABILITY_KEY_UNAVAILABLE",
                    "capability verification key is unavailable",
                )
            }
        };
        if let Err(failure) =
            ai_memory_adapter::capability::authorize_typed_request(&request, &key, memory.kind)
        {
            return error_v02(request_id, failure.code, failure.message);
        }
    }

    let digest = match request_digest(request_id, scope_value, memory_value) {
        Ok(value) => value,
        Err(message) => return error_v02(request_id, "INVALID_REQUEST", message),
    };
    let scope_key = match scope_key(&scope) {
        Ok(value) => value,
        Err(message) => return error_v02(request_id, "INVALID_SCOPE", message),
    };
    let envelope = match build_envelope(&scope, memory) {
        Ok(value) => value,
        Err(message) => return error_v02(request_id, "INVALID_MEMORY", message),
    };

    let storage = match open_storage(db_path, slot).await {
        Ok(storage) => storage,
        Err(failure) => return error_v02(request_id, failure.code, failure.message),
    };

    let write = ReceiptWrite {
        envelope,
        repository: scope.repository.clone(),
        request_id: request_id.to_owned(),
        request_digest: digest,
        scope_key,
    };

    match storage.store_with_receipt(write).await {
        Ok(result) => ok_v02(
            request_id,
            json!({
                "memory_id": result.memory_id,
                "request_id": result.request_id,
                "request_digest": result.request_digest,
                "scope_key": result.scope_key,
                "content_hash": result.content_hash
            }),
        ),
        Err(error) => {
            let text = error.to_string();
            if text.contains("IDEMPOTENCY_CONFLICT") {
                error_v02(
                    request_id,
                    "IDEMPOTENCY_CONFLICT",
                    "request_id is already bound to a different request",
                )
            } else {
                error_v02(request_id, "STORAGE_ERROR", text)
            }
        }
    }
}
