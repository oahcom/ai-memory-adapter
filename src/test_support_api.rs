//! Testing-only observation facade.
//! This module is compiled only with `--features test-support`, which is not enabled
//! by default and is therefore excluded from the default build.
//! This is NOT a stable API; it may evolve or be removed as the testing mechanisms change.

#![cfg(feature = "test-support")]

use uuid::Uuid;

use crate::storage::SqliteStorage;

/// Returns the candidate ids selected by the most recent query on `storage`,
/// before scoring. Empty if no query has run on this storage instance yet.
pub fn last_query_candidate_ids(storage: &SqliteStorage) -> Vec<Uuid> {
    storage.last_query_candidate_ids()
}
