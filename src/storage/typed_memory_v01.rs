//! Typed engineering memory models, validation, hashing and SQLite operations.

mod store;
#[cfg(test)]
mod tests;
mod types_validation;

pub use types_validation::*;
