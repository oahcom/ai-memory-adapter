//! Deterministic loop-closure FSM and dry-run executor.
//!
//! # Implemented
//!
//! - A separate eight-state loop lifecycle.
//! - Immutable work-item, revision, prompt, base SHA and path bindings.
//! - Per-step authoritative HEAD comparison.
//! - SHA-bound independent review validation.
//! - Broker-only merge-gate authorization through `plan_with_ports`.
//! - Stable broker rejection mapping.
//! - Deterministic artifacts and injectable logical time.
//! - An inert fake-remote boundary for proving zero publication calls.
//! - Pure validation of externally retrieved merge receipts.
//!
//! # Not implemented
//!
//! - GitHub API access or webhook ingestion.
//! - LLM execution or implementation generation.
//! - Actual CI execution.
//! - Independent reviewer authentication.
//! - Durable distributed fencing or transactional storage.
//! - Git push, pull-request updates or merging.
//! - Production MCP integration.
//!
//! `LoopState` is deliberately independent of `ProcessingState`.
//! The latter remains the broker's work-item eligibility vocabulary.
//!
//! FNV-1a digests are correlation identifiers, not cryptographic
//! authentication or integrity proofs.

mod engine;
mod types_ports;

pub use engine::*;
pub use types_ports::*;
