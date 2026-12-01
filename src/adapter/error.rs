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
