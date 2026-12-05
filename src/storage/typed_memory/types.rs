use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use thiserror::Error;

pub const MAX_TYPED_JSON_BYTES: usize = 256 * 1024;
pub const MAX_TYPED_STRING_BYTES: usize = 64 * 1024;
pub const MAX_TYPED_ARRAY_ITEMS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypedMemoryKind {
    Invariant,
    Ruling,
    OpenFinding,
    AttemptRecord,
    AntiPattern,
    ExactAnchor,
    FrozenSpec,
    DeterministicCheckOutput,
}

impl TypedMemoryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invariant => "invariant",
            Self::Ruling => "ruling",
            Self::OpenFinding => "open_finding",
            Self::AttemptRecord => "attempt_record",
            Self::AntiPattern => "anti_pattern",
            Self::ExactAnchor => "exact_anchor",
            Self::FrozenSpec => "frozen_spec",
            Self::DeterministicCheckOutput => "deterministic_check_output",
        }
    }

    pub(super) fn parse(value: &str) -> Result<Self, TypedMemoryError> {
        match value {
            "invariant" => Ok(Self::Invariant),
            "ruling" => Ok(Self::Ruling),
            "open_finding" => Ok(Self::OpenFinding),
            "attempt_record" => Ok(Self::AttemptRecord),
            "anti_pattern" => Ok(Self::AntiPattern),
            "exact_anchor" => Ok(Self::ExactAnchor),
            "frozen_spec" => Ok(Self::FrozenSpec),
            "deterministic_check_output" => Ok(Self::DeterministicCheckOutput),
            _ => Err(TypedMemoryError::UnknownMemoryKind(value.to_owned())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedScope {
    pub work_item_id: String,
    pub repository: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoreMemory {
    pub kind: String,
    pub schema_version: i64,
    pub content_hash: String,
    pub created_by: Value,
    pub provenance: Value,
    pub verification_status: String,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedStoreRequest {
    pub request_id: String,
    pub scope: TypedScope,
    pub memory: StoreMemory,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedMemoryEnvelope {
    pub memory_id: String,
    pub work_item_id: String,
    pub repository: String,
    pub kind: String,
    pub schema_version: i64,
    pub content_hash: String,
    pub created_at: String,
    pub created_by: Value,
    pub provenance: Value,
    pub verification_status: String,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreReceipt {
    pub request_id: String,
    pub request_digest: String,
    pub scope_key: String,
    pub memory_id: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredTypedMemory {
    pub memory: TypedMemoryEnvelope,
    pub receipt: StoreReceipt,
    pub duplicate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TypedMemoryFilter {
    pub kind: Option<String>,
    pub verification_status: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Error)]
pub enum TypedMemoryError {
    #[error("INVALID_TYPED_MEMORY: {0}")]
    InvalidTypedMemory(String),
    #[error("UNKNOWN_MEMORY_KIND: {0}")]
    UnknownMemoryKind(String),
    #[error("INVALID_WORK_ITEM_ID: {0}")]
    InvalidWorkItemId(String),
    #[error("IDENTITY_CONFLICT: {0}")]
    IdentityConflict(String),
    #[error("IDEMPOTENCY_CONFLICT: {0}")]
    IdempotencyConflict(String),
    #[error("NOT_FOUND: {0}")]
    NotFound(String),
    #[error("STORAGE_ERROR: {0}")]
    Storage(String),
    #[error("SERIALIZATION_ERROR: {0}")]
    Serialization(String),
}
