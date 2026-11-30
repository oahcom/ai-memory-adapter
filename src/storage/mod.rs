//! Storage backends.

pub mod sqlite;
mod sqlite_permissions;
pub mod structured;
pub mod typed_memory;
pub mod typed_v2;
mod typed_v2_schema;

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
pub use typed_v2::{
    TypedV2CreatedBy, TypedV2Envelope, TypedV2Error, TypedV2Kind, TypedV2Provenance, TypedV2Query,
    TypedV2Receipt, TypedV2Scope, TypedV2StoreMemory, TypedV2StoreRequest, TypedV2StoreResult,
    TypedV2VerificationStatus,
};
