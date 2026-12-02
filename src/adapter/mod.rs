//! Memory adapter contracts and models.

pub mod error;
pub mod models;

pub use error::{AdapterError, AdapterResult};
pub use models::{MemoryEntry, Query};

use crate::storage::structured::StructuredPrincipal;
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
    /// Authenticated read. Implementations must enforce caller scope and C/P policy.
    async fn query_authorized(
        &self,
        _query: &Query,
        _principal: &StructuredPrincipal,
    ) -> AdapterResult<Vec<MemoryEntry>> {
        Err(AdapterError::Storage(
            "AUTHORIZED_READ_UNAVAILABLE".to_owned(),
        ))
    }
    /// Build context for a session.
    async fn inject_context(&self, session_id: &str) -> AdapterResult<String>;
    /// Authenticated context injection; default fails closed.
    async fn inject_context_authorized(
        &self,
        _session_id: &str,
        _work_item_id: &str,
        _principal: &StructuredPrincipal,
    ) -> AdapterResult<String> {
        Err(AdapterError::Storage(
            "AUTHORIZED_READ_UNAVAILABLE".to_owned(),
        ))
    }
    /// Authenticated context injection across sessions in one Work Item.
    /// Implementations must filter every returned row by the principal's session scopes.
    async fn inject_work_item_authorized(
        &self,
        _work_item_id: &str,
        _query_text: &str,
        _principal: &StructuredPrincipal,
    ) -> AdapterResult<String> {
        Err(AdapterError::Storage(
            "AUTHORIZED_READ_UNAVAILABLE".to_owned(),
        ))
    }
}
