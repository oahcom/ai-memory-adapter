//! Storage backends.

pub mod sqlite;
pub mod typed;

pub use sqlite::SqliteStorage;
pub use typed::{
    initialize_typed_schema,
    AdapterResult,
    TypedMemoryStore,
};
