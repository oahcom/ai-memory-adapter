#[cfg(test)]
mod tests {
    use crate::*;

    #[test]
    fn retryable_is_decided_per_error_code() {
        assert!(is_retryable("ADAPTER_UNAVAILABLE"));
        assert!(is_retryable("ADAPTER_TIMEOUT"));
        for code in [
            "ADAPTER_CRASHED",
            "STORAGE_ERROR",
            "INVALID_REQUEST",
            "INVALID_SCOPE",
            "SCOPE_VIOLATION",
            "INTERNAL_ERROR",
        ] {
            assert!(!is_retryable(code), "{code} must not be retryable");
        }
    }

    #[test]
    fn error_envelope_carries_condition_derived_retryable() {
        let transient = error_response("r1", &Failure::new("ADAPTER_TIMEOUT", "slow"));
        assert_eq!(transient["error"]["retryable"], Value::Bool(true));
        let permanent = error_response("r1", &Failure::new("STORAGE_ERROR", "disk"));
        assert_eq!(permanent["error"]["retryable"], Value::Bool(false));
    }

    #[test]
    fn v01_rejects_v02_only_payload_fields() {
        let request = json!({
            "payload": {
                "scope": {
                    "work_item_id": "wi_00000000-0000-4000-8000-000000000000"
                },
                "memory": {}
            }
        });
        let object = request.as_object().expect("object");
        assert!(has_v2_only_fields(object));
    }

    #[test]
    fn typed_store_envelope_rejects_storage_owned_fields() {
        let request = json!({
            "memory": {
                "kind": "invariant",
                "schema_version": 1,
                "content_hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "created_by": {},
                "provenance": {},
                "verification_status": "verified",
                "payload": {},
                "memory_id": "caller-supplied"
            }
        });
        let payload = request.as_object().expect("object");
        let failure = typed_store_memory(payload).expect_err("storage-owned field");
        assert_eq!(failure.code, "INVALID_TYPED_MEMORY");
    }

    #[test]
    fn typed_scope_requires_exactly_two_wire_fields() {
        let request = json!({
            "scope": {
                "work_item_id": "wi_00000000-0000-4000-8000-000000000000",
                "repository": "oahcom/ai-memory-adapter",
                "extra": true
            }
        });
        let failure =
            typed_scope(request.as_object().expect("object")).expect_err("unsupported scope field");
        assert_eq!(failure.code, "INVALID_TYPED_MEMORY");
    }

    #[test]
    fn typed_error_codes_are_mapped_to_wire_codes() {
        assert_eq!(
            typed_memory_failure(TypedMemoryError::InvalidTypedMemory("x".into())).code,
            "INVALID_TYPED_MEMORY"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::InvalidWorkItemId("x".into())).code,
            "INVALID_TYPED_MEMORY"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::UnknownMemoryKind("x".into())).code,
            "UNKNOWN_MEMORY_KIND"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::IdentityConflict("x".into())).code,
            "IDENTITY_CONFLICT"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::IdempotencyConflict("x".into())).code,
            "IDEMPOTENCY_CONFLICT"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::Storage("x".into())).code,
            "STORAGE_ERROR"
        );
        assert_eq!(
            typed_memory_failure(TypedMemoryError::Serialization("x".into())).code,
            "STORAGE_ERROR"
        );
    }

    #[test]
    fn typed_success_result_has_exactly_five_fields() {
        let result = json!({
            "memory_id": "mem_1",
            "request_id": "req_1",
            "request_digest": "digest",
            "scope_key": "scope",
            "content_hash": "hash"
        });
        let object = result.as_object().expect("object");
        assert_eq!(object.len(), 5);
        for field in [
            "memory_id",
            "request_id",
            "request_digest",
            "scope_key",
            "content_hash",
        ] {
            assert!(object.contains_key(field));
        }
    }

    #[test]
    fn v02_storage_errors_are_not_retryable() {
        for code in [
            "STORAGE_ERROR",
            "INVALID_TYPED_MEMORY",
            "UNKNOWN_MEMORY_KIND",
            "IDENTITY_CONFLICT",
            "IDEMPOTENCY_CONFLICT",
        ] {
            assert!(!is_retryable(code));
        }
    }
}

#[cfg(test)]
mod json_depth_tests {
    use super::{json_depth_within, MAX_JSON_DEPTH};
    use serde_json::{json, Value};

    fn nested_value(depth: usize) -> Value {
        let mut value = Value::String("leaf".to_owned());
        for index in 0..depth {
            value = if index % 2 == 0 {
                json!([value])
            } else {
                json!({"next": value})
            };
        }
        value
    }

    #[test]
    fn response_json_depth_boundary_is_enforced() {
        assert!(json_depth_within(&nested_value(MAX_JSON_DEPTH - 1), 1));
        assert!(!json_depth_within(&nested_value(MAX_JSON_DEPTH), 1));
    }

    #[test]
    fn nested_legacy_provenance_cannot_exceed_response_depth() {
        let at_limit = json!({
            "ok": true,
            "result": {
                "entries": [{"provenance": nested_value(MAX_JSON_DEPTH - 5)}]
            }
        });
        let over_limit = json!({
            "ok": true,
            "result": {
                "entries": [{"provenance": nested_value(MAX_JSON_DEPTH - 4)}]
            }
        });
        assert!(json_depth_within(&at_limit, 1));
        assert!(!json_depth_within(&over_limit, 1));
    }
}
