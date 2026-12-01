//! v0.2 typed-memory receipt persistence.

use serde::{Deserialize, Serialize};

use crate::adapter::typed::TypedEnvelope;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreReceipt {
    pub request_id: String,
    pub request_digest: String,
    pub scope_key: String,
    pub memory_id: String,
}

#[derive(Debug, Clone)]
pub struct ReceiptWrite {
    pub envelope: TypedEnvelope,
    pub repository: String,
    pub request_id: String,
    pub request_digest: String,
    pub scope_key: String,
}

pub const CREATE_TYPED_MEMORIES: &str = r#"
CREATE TABLE IF NOT EXISTS typed_memories (
    memory_id TEXT PRIMARY KEY NOT NULL,
    work_item_id TEXT NOT NULL,
    repository TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN (
        'invariant', 'ruling', 'open_finding', 'attempt_record',
        'anti_pattern', 'exact_anchor', 'frozen_spec',
        'deterministic_check_output'
    )),
    schema_version INTEGER NOT NULL CHECK (schema_version = 1),
    content_hash TEXT NOT NULL,
    created_at TEXT NOT NULL,
    envelope_json TEXT NOT NULL
)
"#;

pub const CREATE_STORE_RECEIPTS: &str = r#"
CREATE TABLE IF NOT EXISTS store_receipts (
    request_id TEXT PRIMARY KEY NOT NULL,
    request_digest TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    memory_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(scope_key, request_id),
    FOREIGN KEY(memory_id) REFERENCES typed_memories(memory_id)
)
"#;
