//! v0.2 typed engineering memory.
//!
//! The restricted canonicalizer in this module is deliberately independent
//! from serde_json's object serializer. serde_jcs is used only for the full
//! request_digest input.

// The v0.1 typed model is still consumed by `storage::structured` and
// `context::compile`; it stays in `typed_memory_v01` until those callers are
// migrated to this contract-compliant model. Re-exported so existing
// `storage::typed_memory::<Name>` paths keep resolving.
pub use super::typed_memory_v01::{
    AuthorRole, EngineeringMemory, EngineeringMemoryError, EngineeringMemoryFilter,
    EngineeringMemoryReceipt, MemoryType, MemoryTypeData, PullRequest, SourceType,
    StoredEngineeringMemory,
};

mod canonical;
mod store;
mod types;
mod validation;

pub use canonical::calculate_content_hash;
pub use types::*;
