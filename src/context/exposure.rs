//! Conservative exposure checks for the legacy uncredentialed MemoryAdapter API.
use serde_json::Value;

/// Legacy adapter rows do not carry a verifiable provenance graph or caller
/// principal. Explicit non-public confidentiality and taint markers are rejected;
/// `provenance_node` records are rejected because this path cannot verify them.
/// Legacy `_so_contract.provenance` remains descriptive metadata only, not an
/// authorization proof. Sensitive reads must use StructuredMemoryStore, where
/// canonical digests, ancestry, and C/P authorization are re-verified.
pub(crate) fn legacy_context_metadata_is_safe(value: &Value) -> bool {
    fn walk(value: &Value, found_public_label: &mut bool) -> bool {
        match value {
            Value::Object(object) => object.iter().all(|(key, child)| {
                let normalized = key.to_ascii_lowercase();
                if normalized == "provenance_node" {
                    return false;
                }
                if normalized == "tainted" || normalized == "is_tainted" {
                    return child == &Value::Bool(false);
                }
                if normalized == "confidentiality" || normalized == "confidentiality_level" {
                    let public = child
                        .as_str()
                        .is_some_and(|v| v.eq_ignore_ascii_case("public"))
                        || child
                            .get("level")
                            .and_then(Value::as_str)
                            .is_some_and(|v| v.eq_ignore_ascii_case("public"));
                    *found_public_label |= public;
                    return public;
                }
                if normalized == "confidentiality_labels" {
                    let Some(labels) = child.as_array() else {
                        return false;
                    };
                    if labels.is_empty() {
                        return false;
                    }
                    for label in labels {
                        let public = label
                            .get("level")
                            .and_then(Value::as_str)
                            .is_some_and(|v| v.eq_ignore_ascii_case("public"));
                        if !public {
                            return false;
                        }
                        *found_public_label = true;
                    }
                    return true;
                }
                walk(child, found_public_label)
            }),
            Value::Array(values) => values.iter().all(|child| walk(child, found_public_label)),
            _ => true,
        }
    }
    let mut found_public_label = false;
    walk(value, &mut found_public_label) && found_public_label
}

#[cfg(test)]
mod tests {
    use super::legacy_context_metadata_is_safe;
    use serde_json::json;

    #[test]
    fn nested_non_public_taint_and_provenance_are_rejected() {
        for metadata in [
            json!({"nested": {"confidentiality_level": "restricted"}}),
            json!({"nested": {"confidentiality": {"level": "restricted"}}}),
            json!({"nested": {"tainted": true}}),
            json!({"nested": {"provenance_node": {"provenance_node_id": "p1"}}}),
            json!({"nested": {"confidentiality_labels": [{"level": "internal"}]}}),
        ] {
            assert!(!legacy_context_metadata_is_safe(&metadata));
        }
    }

    #[test]
    fn only_explicitly_public_legacy_metadata_is_exposable() {
        assert!(legacy_context_metadata_is_safe(&json!({
            "confidentiality_level": "public",
            "access_count": 0
        })));
        assert!(legacy_context_metadata_is_safe(&json!({
            "nested": {"confidentiality": {"level": "public"}}
        })));
        assert!(!legacy_context_metadata_is_safe(
            &json!({"confidentiality": {}})
        ));
    }
}
