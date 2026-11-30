//! Storage backends.

pub mod sqlite;

pub use sqlite::{Receipt, SqliteStorage};
