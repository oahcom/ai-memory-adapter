use ai_memory_adapter::storage::compute_flat_v02_payload_digest;
use serde_json::{json, Map, Value};

fn metadata(value: Value) -> Map<String, Value> {
    value.as_object().expect("metadata object").clone()
}

#[test]
fn flat_v02_digest_matches_ascii_contract_vector() {
    let digest = compute_flat_v02_payload_digest(
        "wi-001",
        "session-ascii-001",
        "Deploy completed successfully.",
        &json!({
            "source_type": "execution_result",
            "source_id": "run-001",
            "captured_at": "2026-11-30T10:00:00Z"
        }),
        &metadata(json!({
            "attempt": 1,
            "environment": "staging"
        })),
    )
    .unwrap();

    assert_eq!(
        digest,
        "7a43a89b412497df045058a9f8dced8617514d63ad6580f06f9b350793a18aca"
    );
}

#[test]
fn flat_v02_digest_matches_utf8_contract_vector() {
    let digest = compute_flat_v02_payload_digest(
        "wi-中文-002",
        "session-zh-002",
        "已完成跨仓同步与验证。",
        &json!({
            "source_type": "user_instruction",
            "source_id": "指令-002",
            "captured_at": "2026-11-30T10:01:00Z"
        }),
        &metadata(json!({
            "说明": "确保 UTF-8 编码",
            "语言": "简体中文"
        })),
    )
    .unwrap();

    assert_eq!(
        digest,
        "f7c4be01611aad49c59a8bb1234299ab04cfd4d364b56bf3f499735e80df0f23"
    );
}

#[test]
fn flat_v02_digest_matches_nested_metadata_contract_vector() {
    let digest = compute_flat_v02_payload_digest(
        "wi-nested-003",
        "session-nested-003",
        "Nested metadata canonicalization test.",
        &json!({
            "source_type": "external_reference",
            "source_id": "spec-003",
            "captured_at": "2026-11-30T10:02:00Z"
        }),
        &metadata(json!({
            "checks": [
                {"name": "digest", "passed": true},
                {"name": "receipt", "passed": false}
            ],
            "labels": ["storage", "consistency", "v0.2"],
            "retry": {"count": 2, "enabled": true}
        })),
    )
    .unwrap();

    assert_eq!(
        digest,
        "8fdc0ffa0934e17daa81a074d0eb013e85e549183961bc56eb208f33c5eb1160"
    );
}

#[test]
fn flat_v02_digest_ignores_so_contract_and_object_key_order() {
    let provenance_a = json!({
        "captured_at": "2026-11-30T10:03:00Z",
        "source_id": "run-004",
        "source_type": "execution_result"
    });
    let provenance_b = json!({
        "source_type": "execution_result",
        "source_id": "run-004",
        "captured_at": "2026-11-30T10:03:00Z"
    });
    let metadata_a = metadata(json!({
        "nested": {
            "z": 1,
            "a": {"y": true, "b": false}
        },
        "items": [{"z": 2, "a": 1}],
        "_so_contract": {"version": "0.2", "ignored": true}
    }));
    let metadata_b = metadata(json!({
        "_so_contract": {"ignored": false, "version": "9.9"},
        "items": [{"a": 1, "z": 2}],
        "nested": {
            "a": {"b": false, "y": true},
            "z": 1
        }
    }));

    let first = compute_flat_v02_payload_digest(
        "wi-004",
        "session-004",
        "Key order invariance.",
        &provenance_a,
        &metadata_a,
    )
    .unwrap();
    let second = compute_flat_v02_payload_digest(
        "wi-004",
        "session-004",
        "Key order invariance.",
        &provenance_b,
        &metadata_b,
    )
    .unwrap();

    assert_eq!(first, second);
}
