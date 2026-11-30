//! Storage backends.

pub mod typed_sqlite;
pub mod sqlite;

pub use sqlite::SqliteStorage;
