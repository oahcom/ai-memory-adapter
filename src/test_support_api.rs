//! Testing-only observation facade.
//! This module is compiled only with `--features test-support`, which is not enabled
//! by default and is therefore excluded from the default build.
//! This is NOT a stable API; it may evolve or be removed as the testing mechanisms change.

#![cfg(feature = "test-support")]

use uuid::Uuid;

/// Returns the candidate ids that the most recent `SqliteStorage::query()` call
/// actually selected, before scoring. Empty if no query has run yet.
pub fn last_query_candidate_ids() -> Vec<Uuid> {
    crate::test_support::last_query_candidate_ids()
}

/// Installs a test hook for typed schema migration fault injection.
pub fn set_typed_schema_migration_hook(
    hook: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static,
) -> TypedSchemaMigrationHookGuard {
    TypedSchemaMigrationHookGuard {
        _guard: crate::test_support::set_typed_schema_migration_hook(std::sync::Arc::new(hook)),
    }
}

pub struct TypedSchemaMigrationHookGuard {
    _guard: crate::test_support::TypedSchemaMigrationHookGuard,
}
