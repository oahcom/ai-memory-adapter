//! Memory adapter contracts and models.

pub mod engineering;
pub mod error;
pub mod models;

pub use engineering::{
    error_fingerprint_v1, next_failure_streak, normalize_error_v1, open_finding_idempotency_key,
    sha256_hex, AntiPattern, AntiPatternStatus, AttemptOutcome, AttemptRecord, AttemptResult,
    CiState, ExactAnchor, FailureGroup, FailureStreak, FindingClosure, FindingStatus, Invariant,
    InvariantSeverity, InvariantStatus, OpenFinding, RecordContent, RecordState, RecordType, Role,
    Ruling, TrustedActor, TypedRecord, TypedRecordInput, Visibility,
};
pub use error::{AdapterError, AdapterResult};
pub use models::{MemoryEntry, Query};

use async_trait::async_trait;
use uuid::Uuid;

/// Unified asynchronous memory adapter.
///
/// Implementations may use SQLite, Qdrant, or both.
#[async_trait]
pub trait MemoryAdapter: Send + Sync {
    /// Persist a memory entry.
    async fn store(&self, entry: MemoryEntry) -> AdapterResult<Uuid>;
    /// Retrieve relevant entries.
    async fn query(&self, query: &Query) -> AdapterResult<Vec<MemoryEntry>>;
    /// Build context for a session.
    async fn inject_context(&self, session_id: &str) -> AdapterResult<String>;
}
