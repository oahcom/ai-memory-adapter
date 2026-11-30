//! Adapter error definitions.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AdapterError {
    #[error("Validation error: {0}")]
    Validation(String),
    #[error("Storage error: {0}")]
    Storage(String),
    #[error("Vector backend error: {0}")]
    Vector(String),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("Internal error: {0}")]
    Internal(String),
    #[error("Invalid engineering record: {0}")]
    InvalidRecord(String),
    #[error("Invalid actor role: {0}")]
    InvalidRole(String),
    #[error("Write policy denied: {0}")]
    PolicyDenied(String),
    #[error("Invalid state transition: {0}")]
    InvalidTransition(String),
    #[error("Required WorkItem anchor is missing")]
    AnchorMissing,
    #[error("Stale fencing token: {0}")]
    StaleFencingToken(String),
    #[error("Invalid repository anchor: {0}")]
    InvalidAnchor(String),
    #[error("Digest generation failed: {0}")]
    Digest(String),
    #[error("Invalid context budget: {0}")]
    InvalidBudget(String),
}

pub type AdapterResult<T> = std::result::Result<T, AdapterError>;
