//! Storage backends.

pub mod content_hash;
pub mod convergence;
pub mod receipts;
pub mod sqlite;
mod sqlite_permissions;
pub mod structured;
pub mod typed_memory;

pub use convergence::{
    AnchorReference, ConvergenceHistory, ConvergenceSnapshot, ConvergenceStore, DefectVector,
    FingerprintOccurrence, FingerprintSummary, FixRoundRecord, FuseEvent, FuseStateSnapshot,
};
pub use sqlite::SqliteStorage;
pub use structured::{
    MemoryRole, StructuredMemory, StructuredMemoryStore, StructuredPrincipal,
    MAX_STRUCTURED_RECORDS, REVIEWER_POLICY_VERSION,
};
pub use typed_memory::{
    AuthorRole, EngineeringMemory, EngineeringMemoryError, EngineeringMemoryFilter,
    EngineeringMemoryReceipt, MemoryType, MemoryTypeData, PullRequest, SourceType,
    StoredEngineeringMemory,
};
