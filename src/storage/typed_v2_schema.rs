//! Additive SQLite schema for contract v0.2 typed memories.
//!
//! This migration is deliberately isolated from the v0.1 `memories` and
//! `memory_idempotency` tables and from the legacy engineering-memory tables.

use sqlx::{Row, SqliteConnection};

const TYPED_V2_SCHEMA_VERSION: i64 = 1;

/// Initialize the v0.2 schema inside the caller's active SQLite transaction.
///
/// The caller owns the transaction. This function never commits or rolls it
/// back, so schema creation and the surrounding migration remain atomic.
pub(crate) async fn initialize_typed_v2_schema(
    connection: &mut SqliteConnection,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS typed_v2_schema_version (
            singleton INTEGER PRIMARY KEY NOT NULL CHECK (singleton = 1),
            version INTEGER NOT NULL CHECK (version >= 1)
        )
        "#,
    )
    .execute(&mut *connection)
    .await?;

    let current_version: Option<i64> =
        sqlx::query_scalar("SELECT version FROM typed_v2_schema_version WHERE singleton = 1")
            .fetch_optional(&mut *connection)
            .await?;

    if let Some(version) = current_version {
        if version > TYPED_V2_SCHEMA_VERSION {
            return Err(sqlx::Error::Protocol(format!(
                "unsupported typed-memory schema version {version}; maximum supported version is {TYPED_V2_SCHEMA_VERSION}"
            )));
        }
        if version < TYPED_V2_SCHEMA_VERSION {
            return Err(sqlx::Error::Protocol(format!(
                "typed-memory schema version {version} requires an explicit migration to version {TYPED_V2_SCHEMA_VERSION}"
            )));
        }
    }

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS typed_memories (
            memory_id TEXT PRIMARY KEY NOT NULL
                CHECK (
                    length(memory_id) = 36
                    AND substr(memory_id, 9, 1) = '-'
                    AND substr(memory_id, 14, 1) = '-'
                    AND substr(memory_id, 19, 1) = '-'
                    AND substr(memory_id, 24, 1) = '-'
                    AND lower(memory_id) = memory_id
                ),
            work_item_id TEXT NOT NULL,
            kind TEXT NOT NULL CHECK (
                kind IN (
                    'invariant',
                    'ruling',
                    'open_finding',
                    'attempt_record',
                    'anti_pattern',
                    'exact_anchor',
                    'frozen_spec',
                    'deterministic_check_output'
                )
            ),
            schema_version INTEGER NOT NULL CHECK (schema_version = 1),
            content_hash TEXT NOT NULL CHECK (
                length(content_hash) = 64
                AND content_hash NOT GLOB '*[^0-9a-f]*'
            ),
            created_at TEXT NOT NULL,
            created_by_json TEXT NOT NULL
                CHECK (json_valid(created_by_json)),
            provenance_json TEXT NOT NULL
                CHECK (json_valid(provenance_json)),
            verification_status TEXT NOT NULL CHECK (
                verification_status IN ('unverified', 'verified', 'rejected')
            ),
            payload_json TEXT NOT NULL
                CHECK (json_valid(payload_json))
        )
        "#,
    )
    .execute(&mut *connection)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS store_receipts (
            request_id TEXT PRIMARY KEY NOT NULL,
            request_digest TEXT NOT NULL CHECK (
                length(request_digest) = 64
                AND request_digest NOT GLOB '*[^0-9a-f]*'
            ),
            scope_key TEXT NOT NULL CHECK (
                length(scope_key) = 64
                AND scope_key NOT GLOB '*[^0-9a-f]*'
            ),
            memory_id TEXT NOT NULL UNIQUE,
            created_at TEXT NOT NULL,
            UNIQUE (scope_key, request_id),
            FOREIGN KEY (memory_id)
                REFERENCES typed_memories(memory_id)
                ON UPDATE RESTRICT
                ON DELETE RESTRICT
        )
        "#,
    )
    .execute(&mut *connection)
    .await?;

    // Scope and typed-dimension retrieval indexes.
    sqlx::query(
        r#"
        CREATE INDEX IF NOT EXISTS idx_typed_memories_work_item_created
        ON typed_memories (work_item_id, created_at DESC, memory_id ASC)
        "#,
    )
    .execute(&mut *connection)
    .await?;

    sqlx::query(
        r#"
        CREATE INDEX IF NOT EXISTS idx_typed_memories_work_item_kind_created
        ON typed_memories (work_item_id, kind, created_at DESC, memory_id ASC)
        "#,
    )
    .execute(&mut *connection)
    .await?;

    sqlx::query(
        r#"
        CREATE INDEX IF NOT EXISTS idx_typed_memories_work_item_verification_created
        ON typed_memories (
            work_item_id,
            verification_status,
            created_at DESC,
            memory_id ASC
        )
        "#,
    )
    .execute(&mut *connection)
    .await?;

    // Contract identity constraints. These are logical-identity constraints,
    // not content-hash deduplication constraints.
    sqlx::query(
        r#"
        CREATE UNIQUE INDEX IF NOT EXISTS uq_typed_v2_invariant_identity
        ON typed_memories (
            work_item_id,
            json_extract(payload_json, '$.invariant_id')
        )
        WHERE kind = 'invariant'
        "#,
    )
    .execute(&mut *connection)
    .await?;

    sqlx::query(
        r#"
        CREATE UNIQUE INDEX IF NOT EXISTS uq_typed_v2_ruling_identity
        ON typed_memories (
            work_item_id,
            json_extract(payload_json, '$.ruling_id')
        )
        WHERE kind = 'ruling'
        "#,
    )
    .execute(&mut *connection)
    .await?;

    sqlx::query(
        r#"
        CREATE UNIQUE INDEX IF NOT EXISTS uq_typed_v2_finding_identity
        ON typed_memories (
            work_item_id,
            json_extract(payload_json, '$.finding_id')
        )
        WHERE kind = 'open_finding'
        "#,
    )
    .execute(&mut *connection)
    .await?;

    sqlx::query(
        r#"
        CREATE UNIQUE INDEX IF NOT EXISTS uq_typed_v2_attempt_identity
        ON typed_memories (
            work_item_id,
            json_extract(payload_json, '$.attempt_id')
        )
        WHERE kind = 'attempt_record'
        "#,
    )
    .execute(&mut *connection)
    .await?;

    sqlx::query(
        r#"
        CREATE UNIQUE INDEX IF NOT EXISTS uq_typed_v2_antipattern_key
        ON typed_memories (
            work_item_id,
            json_extract(payload_json, '$.pattern_key')
        )
        WHERE kind = 'anti_pattern'
        "#,
    )
    .execute(&mut *connection)
    .await?;

    sqlx::query(
        r#"
        CREATE UNIQUE INDEX IF NOT EXISTS uq_typed_v2_anchor_identity
        ON typed_memories (
            json_extract(payload_json, '$.repo'),
            COALESCE(json_extract(payload_json, '$.pr'), 0),
            json_extract(payload_json, '$.head_sha'),
            json_extract(payload_json, '$.tool_name'),
            json_extract(payload_json, '$.tool_output_digest')
        )
        WHERE kind = 'exact_anchor'
        "#,
    )
    .execute(&mut *connection)
    .await?;

    sqlx::query(
        r#"
        CREATE UNIQUE INDEX IF NOT EXISTS uq_typed_v2_frozen_spec_version
        ON typed_memories (
            work_item_id,
            json_extract(payload_json, '$.spec_id'),
            json_extract(payload_json, '$.version')
        )
        WHERE kind = 'frozen_spec'
        "#,
    )
    .execute(&mut *connection)
    .await?;

    sqlx::query(
        r#"
        CREATE UNIQUE INDEX IF NOT EXISTS uq_typed_v2_check_output_identity
        ON typed_memories (
            work_item_id,
            json_extract(payload_json, '$.anchor_id'),
            json_extract(payload_json, '$.check_name'),
            json_extract(payload_json, '$.output_digest')
        )
        WHERE kind = 'deterministic_check_output'
        "#,
    )
    .execute(&mut *connection)
    .await?;

    // The version row is written last. The caller's transaction ensures that
    // a failure at any preceding step leaves no partially initialized schema.
    sqlx::query(
        r#"
        INSERT INTO typed_v2_schema_version (singleton, version)
        VALUES (1, ?)
        ON CONFLICT(singleton) DO NOTHING
        "#,
    )
    .bind(TYPED_V2_SCHEMA_VERSION)
    .execute(&mut *connection)
    .await?;

    // Verify the persisted version instead of assuming the INSERT succeeded.
    let persisted_version: i64 =
        sqlx::query("SELECT version FROM typed_v2_schema_version WHERE singleton = 1")
            .fetch_one(&mut *connection)
            .await?
            .try_get("version")?;

    if persisted_version != TYPED_V2_SCHEMA_VERSION {
        return Err(sqlx::Error::Protocol(format!(
            "typed-memory schema version is {persisted_version}; expected {TYPED_V2_SCHEMA_VERSION}"
        )));
    }

    Ok(())
}
