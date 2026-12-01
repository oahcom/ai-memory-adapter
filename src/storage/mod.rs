//! Storage backends.

pub mod content_hash;
pub mod convergence;
pub mod sqlite;
mod sqlite_permissions;
pub mod structured;
pub mod typed_memory;
pub mod typed_memory_v01;

pub use convergence::{
    AnchorReference, ConvergenceHistory, ConvergenceSnapshot, ConvergenceStore, DefectVector,
    FingerprintOccurrence, FingerprintSummary, FixRoundRecord, FuseEvent, FuseStateSnapshot,
};
pub use sqlite::{compute_flat_v02_payload_digest, FlatStoreStatus, SqliteStorage};
pub use structured::{
    MemoryRole, PrincipalAuthenticator, StructuredMemory, StructuredMemoryStore,
    StructuredPrincipal, MAX_STRUCTURED_RECORDS, REVIEWER_POLICY_VERSION,
};
pub use typed_memory::{
    calculate_content_hash, StoreMemory, StoreReceipt, StoredTypedMemory, TypedMemoryEnvelope,
    TypedMemoryError, TypedMemoryFilter, TypedMemoryKind, TypedScope, TypedStoreRequest,
};
pub use typed_memory_v01::{
    AuthorRole, EngineeringMemory, EngineeringMemoryError, EngineeringMemoryFilter,
    EngineeringMemoryReceipt, MemoryType, MemoryTypeData, PullRequest, SourceType,
    StoredEngineeringMemory,
};
