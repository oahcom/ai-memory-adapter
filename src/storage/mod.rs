//! Storage backends.

pub mod sqlite;
pub mod structured;
mod sqlite_permissions;
pub mod typed_memory;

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
