//! Append-only persistence for SO-submitted convergence control data.
//!
//! This module validates and stores convergence observations. It does not
//! advance the FSM, calculate defect vectors, choose fuse thresholds, or
//! release fuses automatically.

mod store;
#[cfg(test)]
mod tests;
mod types_validation;

pub use store::*;
pub use types_validation::*;
