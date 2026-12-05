use super::*;

pub(super) async fn handle(
    request: Value,
    db_path: &str,
    storage: &mut Option<SqliteStorage>,
    capability_key_path: Option<&str>,
    require_capability: bool,
) -> Value {
    let Some(object) = request.as_object() else {
        return error_response(
            "",
            &Failure::new("INVALID_REQUEST", "request must be a JSON object"),
        );
    };

    let request_id_value = object
        .get("request_id")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::Null);
    let request_id = request_id_value.as_str().unwrap_or_default();

    let Some(version) = object.get("contract_version").and_then(Value::as_str) else {
        return error_response_with_envelope(
            CONTRACT_VERSION,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "contract_version is required and must be a string",
            ),
        );
    };

    if version != CONTRACT_VERSION && version != CONTRACT_VERSION_V2 {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "UNSUPPORTED_VERSION",
                format!("unsupported contract_version: {version}"),
            ),
        );
    }

    if request_id.trim().is_empty() {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "request_id is required and must be a non-empty string",
            ),
        );
    }
    if request_id.len() > MAX_REQUEST_ID_BYTES {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new("INVALID_REQUEST", "request_id exceeds the 128-byte limit"),
        );
    }

    if version == CONTRACT_VERSION && has_v2_only_fields(object) {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "v0.1 request contains v0.2-only fields or typed-record semantics",
            ),
        );
    }

    let has_capability = object.contains_key("capability");

    let is_store_status = version == CONTRACT_VERSION_V2
        && object.get("operation").and_then(Value::as_str) == Some("get_store_status");
    if require_capability && !has_capability && !is_store_status {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "CAPABILITY_MISSING",
                "this deployment requires a capability for every request",
            ),
        );
    }

    // A capability-bearing request is always verified, even when the
    // deployment is in legacy-compatible mode. Only a request with no
    // capability and require_capability=false takes the original v0.1 path.
    let mut verified_capability = None;
    if has_capability {
        let Some(key_path) = capability_key_path else {
            return error_response_with_envelope(
                version,
                request_id_value,
                &Failure::new(
                    "CAPABILITY_KEY_UNAVAILABLE",
                    "capability verification key is unavailable",
                ),
            );
        };

        if !std::path::Path::new(key_path).is_absolute() {
            return error_response_with_envelope(
                version,
                request_id_value,
                &Failure::new(
                    "CAPABILITY_KEY_UNAVAILABLE",
                    "capability verification key is unavailable",
                ),
            );
        }

        let key = match read_capability_key_file(std::path::Path::new(key_path)) {
            Ok(key) => key,
            Err(_) => {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "CAPABILITY_KEY_UNAVAILABLE",
                        "capability verification key is unavailable",
                    ),
                );
            }
        };

        let typed_v2 = version == CONTRACT_VERSION_V2
            && object
                .get("operation")
                .and_then(Value::as_str)
                .zip(object.get("payload").and_then(Value::as_object))
                .is_some_and(|(operation, payload)| {
                    is_typed_v2_request(operation, payload)
                        || operation == "compile_context"
                        || operation == "get_store_status"
                        || payload.get("capability").and_then(Value::as_str)
                            == Some("compile_context")
                });
        if typed_v2 {
            let operation = object
                .get("operation")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let verified = if operation == "get_store_status" {
                ai_memory_adapter::capability::verify_and_authenticate(&request, &key)
            } else {
                ai_memory_adapter::capability::verify_typed_and_authenticate(&request, &key)
            };
            verified_capability = match verified {
                Ok(capability) => Some(capability),
                Err(failure) => {
                    return error_response_with_envelope(
                        version,
                        request_id_value,
                        &Failure::new(failure.code, failure.message),
                    );
                }
            };
        } else if version == CONTRACT_VERSION_V2 {
            verified_capability =
                match ai_memory_adapter::capability::verify_and_authenticate(&request, &key) {
                    Ok(capability) => Some(capability),
                    Err(failure) => {
                        return error_response_with_envelope(
                            version,
                            request_id_value,
                            &Failure::new(failure.code, failure.message),
                        );
                    }
                };
        } else if let Err(failure) =
            ai_memory_adapter::capability::authorize_request(&request, &key)
        {
            return error_response_with_envelope(
                version,
                request_id_value,
                &Failure::new(failure.code, failure.message),
            );
        }
    }

    let Some(operation) = object.get("operation").and_then(Value::as_str) else {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "operation is required and must be a string",
            ),
        );
    };

    let operation_allowed = match version {
        CONTRACT_VERSION => matches!(operation, "store" | "retrieve"),
        CONTRACT_VERSION_V2 => matches!(
            operation,
            "store" | "retrieve" | "compile_context" | "get_store_status"
        ),
        _ => false,
    };
    if !operation_allowed {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_OPERATION",
                format!("unsupported operation: {operation}"),
            ),
        );
    }

    let Some(payload) = object.get("payload").and_then(Value::as_object) else {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "payload is required and must be a JSON object",
            ),
        );
    };

    let typed_v2_request =
        version == CONTRACT_VERSION_V2 && is_typed_v2_request(operation, payload);
    if typed_v2_request && verified_capability.is_none() {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "CAPABILITY_MISSING",
                "a verified capability is required for v0.2 typed store/retrieve",
            ),
        );
    }

    // compile_context is a first-class v0.2 operation. Retain the old
    // retrieve+marker spelling as a compatibility alias.
    if operation == "compile_context"
        || payload.get("capability").and_then(Value::as_str) == Some("compile_context")
    {
        if version != CONTRACT_VERSION_V2 || !matches!(operation, "compile_context" | "retrieve") {
            return error_response_with_envelope(
                version,
                request_id_value,
                &Failure::new("INVALID_REQUEST", "compile_context requires a v0.2 request"),
            );
        }

        let Some(capability) = verified_capability.as_ref() else {
            return error_response_with_envelope(
                version,
                request_id_value,
                &Failure::new(
                    "CAPABILITY_MISSING",
                    "compile_context requires a verified capability",
                ),
            );
        };

        return match ai_memory_adapter::context::wire::compile_context(db_path, payload, capability)
            .await
        {
            Ok(result) => ok_response_with_envelope(version, request_id_value, result),
            Err(code) => {
                let message = match code {
                    "CAPABILITY_ROLE_DENIED" => {
                        "capability role is not permitted to compile typed context"
                    }
                    "CAPABILITY_SCOPE_DENIED" => "capability is not authorized for this work item",
                    "COMPILE_CONTEXT_INVALID" => "compile_context request is invalid",
                    _ => "typed context compilation failed",
                };

                error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(code, message),
                )
            }
        };
    }

    if version == CONTRACT_VERSION_V2 {
        let result = if operation == "store" && is_typed_v2_request("store", payload) {
            let Some(capability) = verified_capability.as_ref() else {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "CAPABILITY_MISSING",
                        "typed Store requires a verified capability",
                    ),
                );
            };
            store_typed(payload, db_path, storage, request_id, capability).await
        } else if operation == "retrieve" && is_typed_v2_request("retrieve", payload) {
            let Some(capability) = verified_capability.as_ref() else {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "CAPABILITY_MISSING",
                        "typed Retrieve requires a verified capability",
                    ),
                );
            };
            retrieve_typed(payload, db_path, storage, capability).await
        } else if operation == "get_store_status" {
            get_store_status(payload, db_path, storage, verified_capability.as_ref()).await
        } else {
            if payload
                .get("metadata")
                .and_then(Value::as_object)
                .is_some_and(|metadata| metadata.len() > MAX_METADATA_PROPERTIES)
            {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "INVALID_REQUEST",
                        "metadata exceeds the protocol resource limit",
                    ),
                );
            }
            if operation == "store"
                && payload
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|value| value.len() > MAX_CONTENT_BYTES)
            {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "INVALID_CONTENT",
                        "content exceeds the 8192-byte UTF-8 limit",
                    ),
                );
            }
            if operation == "retrieve"
                && payload
                    .get("query")
                    .and_then(Value::as_str)
                    .is_some_and(|value| value.len() > MAX_QUERY_BYTES)
            {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new("INVALID_REQUEST", "query exceeds the 8192-byte UTF-8 limit"),
                );
            }
            if operation == "retrieve"
                && payload
                    .get("limit")
                    .and_then(Value::as_u64)
                    .is_some_and(|value| value > MAX_RESULTS as u64)
            {
                return error_response_with_envelope(
                    version,
                    request_id_value,
                    &Failure::new(
                        "INVALID_REQUEST",
                        "limit exceeds the 50-result protocol limit",
                    ),
                );
            }
            if operation == "store" {
                store_v02_flat(payload, db_path, storage).await
            } else {
                retrieve(
                    payload,
                    db_path,
                    storage,
                    verified_capability.as_ref(),
                    true,
                )
                .await
            }
        };

        return match result {
            Ok(result) => ok_response_with_envelope(version, request_id_value, result),
            Err(failure) => error_response_with_envelope(version, request_id_value, &failure),
        };
    }

    if payload
        .get("metadata")
        .and_then(Value::as_object)
        .is_some_and(|m| m.len() > MAX_METADATA_PROPERTIES)
    {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "metadata exceeds the protocol resource limit",
            ),
        );
    }
    if operation == "store"
        && payload
            .get("content")
            .and_then(Value::as_str)
            .is_some_and(|v| v.len() > MAX_CONTENT_BYTES)
    {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_CONTENT",
                "content exceeds the 8192-byte UTF-8 limit",
            ),
        );
    }
    if operation == "retrieve"
        && payload
            .get("query")
            .and_then(Value::as_str)
            .is_some_and(|v| v.len() > MAX_QUERY_BYTES)
    {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new("INVALID_REQUEST", "query exceeds the 8192-byte UTF-8 limit"),
        );
    }
    if operation == "retrieve"
        && payload
            .get("limit")
            .and_then(Value::as_u64)
            .is_some_and(|v| v > MAX_RESULTS as u64)
    {
        return error_response_with_envelope(
            version,
            request_id_value,
            &Failure::new(
                "INVALID_REQUEST",
                "limit exceeds the 50-result protocol limit",
            ),
        );
    }

    let result = if operation == "store" {
        store(payload, request_id, db_path, storage).await
    } else {
        retrieve(payload, db_path, storage, None, false).await
    };

    match result {
        Ok(result) => ok_response_with_envelope(version, request_id_value, result),
        Err(failure) => error_response_with_envelope(version, request_id_value, &failure),
    }
}

const MAX_CAPABILITY_KEY_FILE_BYTES: u64 = 4096;
const MIN_CAPABILITY_KEY_BYTES: usize = 32;

fn is_ascii_key_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_capability_key_bytes(raw: Vec<u8>) -> Result<Vec<u8>, ()> {
    let start = raw
        .iter()
        .position(|&b| !is_ascii_key_ws(b))
        .unwrap_or(raw.len());
    let end = raw
        .iter()
        .rposition(|&b| !is_ascii_key_ws(b))
        .map(|idx| idx + 1)
        .unwrap_or(start);
    let stripped = &raw[start..end];

    if stripped.len() >= MIN_CAPABILITY_KEY_BYTES * 2
        && stripped.len().is_multiple_of(2)
        && stripped.iter().all(|b| b.is_ascii_hexdigit())
    {
        let mut decoded = Vec::with_capacity(stripped.len() / 2);
        for &[hi_b, lo_b] in stripped.as_chunks::<2>().0 {
            let hi = hex_nibble(hi_b).ok_or(())?;
            let lo = hex_nibble(lo_b).ok_or(())?;
            decoded.push((hi << 4) | lo);
        }
        return Ok(decoded);
    }

    if raw.len() == MIN_CAPABILITY_KEY_BYTES {
        return Ok(raw);
    }

    if raw.len() > MIN_CAPABILITY_KEY_BYTES
        && !raw
            .iter()
            .all(|&b| b.is_ascii_hexdigit() || is_ascii_key_ws(b))
    {
        return Ok(raw);
    }

    Err(())
}

fn read_capability_key_file(key_path: &std::path::Path) -> Result<Vec<u8>, ()> {
    use std::io::Read;

    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(key_path)
            .map_err(|_| ())?;
        let meta = f.metadata().map_err(|_| ())?;
        if !meta.is_file() {
            return Err(());
        }
        let euid = unsafe { libc::geteuid() };
        if meta.uid() != euid {
            return Err(());
        }
        if (meta.mode() & 0o077) != 0 {
            return Err(());
        }
        f
    };

    #[cfg(not(unix))]
    let file = {
        // Best-effort non-Unix check; full O_NOFOLLOW/uid/mode hardening is Unix-only.
        let lmeta = std::fs::symlink_metadata(key_path).map_err(|_| ())?;
        if lmeta.file_type().is_symlink() || !lmeta.is_file() {
            return Err(());
        }
        std::fs::File::open(key_path).map_err(|_| ())?
    };

    let mut raw = Vec::new();
    file.take(MAX_CAPABILITY_KEY_FILE_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|_| ())?;
    if raw.len() as u64 > MAX_CAPABILITY_KEY_FILE_BYTES {
        return Err(());
    }
    decode_capability_key_bytes(raw)
}
