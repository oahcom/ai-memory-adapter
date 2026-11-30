//! Storage backends.

pub mod sqlite;
pub mod structured;

pub use sqlite::SqliteStorage;
pub use structured::{
    MemoryRole, MemoryType, NewStructuredMemory, StructuredMemory, StructuredMemoryStore,
    StructuredPrincipal,
};
