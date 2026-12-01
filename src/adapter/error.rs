//! Adapter error definitions.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AdapterError {
    #[error("Validation error: {0}")]
    Validation(String),
    #[error("Storage error: {0}")]
    Storage(String),
    #[error("Duplicate record: {0}")]
    Duplicate(String),

    #[error("Invalid typed record: {0}")]
    InvalidRecord(String),

    #[error("Invalid finding: {0}")]
    InvalidFinding(String),

    #[error("Context budget is invalid: {0}")]
    ContextBudgetInvalid(String),

    #[error("Finding not found: {0}")]
    FindingNotFound(String),

    #[error("Typed record not found: {0}")]
    RecordNotFound(String),

    #[error("Unsupported typed record type: {0}")]
    InvalidRecordType(String),
    #[error("Vector backend error: {0}")]
    Vector(String),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("Internal error: {0}")]
    Internal(String),
    #[error("ExactAnchor not found: {0}")]
    AnchorNotFound(String),
    #[error("ExactAnchor WorkItem mismatch: {0}")]
    AnchorMismatch(String),
    #[error("Invalid Finding lifecycle transition: {0}")]
    InvalidFindingTransition(String),
    #[error("Finding closure requires closing head and evidence: {0}")]
    FindingCloseEvidenceRequired(String),
    #[error("Reviewer scope violation: {0}")]
    ReviewerScopeViolation(String),
    #[error("Compiled context exceeds its byte budget: {0}")]
    ContextBudgetExceeded(String),
}

pub type AdapterResult<T> = std::result::Result<T, AdapterError>;
