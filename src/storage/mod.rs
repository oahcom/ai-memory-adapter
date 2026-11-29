//! Storage backends.

pub mod sqlite;
mod sqlite_permissions;

pub use sqlite::SqliteStorage;
