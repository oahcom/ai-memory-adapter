//! Test-only support for schema migration fault injection.
//! Only compiled during `cargo test` or with the `test-support` feature.
#![cfg_attr(all(feature = "test-support", not(test)), allow(dead_code))]

use std::sync::Arc;

/// Hook invoked after the legacy memories table receives `work_item_id`.
pub(crate) type SchemaMigrationHook = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Hook invoked after the first memories migration index is created.
pub(crate) type SchemaMigrationIndexHook =
    Arc<dyn Fn(&str, bool) -> Result<(), String> + Send + Sync>;

/// Explicit fault-injection hooks for one schema initialization.
///
/// This value is owned by the caller and is never stored globally. Passing it
/// to `SqliteStorage::open_with_schema_hooks` scopes both callbacks to that
/// single open operation.
#[derive(Default)]
pub(crate) struct SchemaMigrationHooks {
    pub(crate) after_alter_work_item_id: Option<SchemaMigrationHook>,
    pub(crate) after_first_index_created: Option<SchemaMigrationIndexHook>,
}
