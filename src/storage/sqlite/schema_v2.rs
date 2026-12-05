use super::*;

pub(super) async fn apply_v2_schema_and_migrations(
    connection: &mut sqlx::SqliteConnection,
) -> AdapterResult<()> {
    // v0.2 typed-memory storage. This is independent of the v0.1 `memories`
    // table and its request-receipt mechanism.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS typed_memories (
                memory_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                repository TEXT NOT NULL,
                kind TEXT NOT NULL CHECK (kind IN (
                    'invariant',
                    'ruling',
                    'open_finding',
                    'attempt_record',
                    'anti_pattern',
                    'exact_anchor',
                    'frozen_spec',
                    'deterministic_check_output'
                )),
                identity_key TEXT NOT NULL,
                schema_version INTEGER NOT NULL CHECK (schema_version = 1),
                content_hash TEXT NOT NULL CHECK (
                    length(content_hash) = 64
                    AND content_hash NOT GLOB '*[^0-9a-f]*'
                ),
                created_at TEXT NOT NULL,
                created_by_json TEXT NOT NULL,
                provenance_json TEXT NOT NULL,
                verification_status TEXT NOT NULL CHECK (
                    verification_status IN ('unverified', 'verified', 'rejected')
                ),
                payload_json TEXT NOT NULL,
                provenance_node_id TEXT,
                provenance_node_digest TEXT,
                UNIQUE(work_item_id, repository, kind, identity_key)
            )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_typed_memories_work_item_kind_created
             ON typed_memories(work_item_id, kind, created_at DESC, memory_id)",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_typed_memories_work_item_verification
             ON typed_memories(work_item_id, verification_status, created_at DESC)",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS store_receipts (
                request_id TEXT PRIMARY KEY NOT NULL,
                request_digest TEXT NOT NULL CHECK (
                    length(request_digest) = 64
                    AND request_digest NOT GLOB '*[^0-9a-f]*'
                ),
                scope_key TEXT NOT NULL CHECK (
                    length(scope_key) = 64
                    AND scope_key NOT GLOB '*[^0-9a-f]*'
                ),
                memory_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(scope_key, request_id),
                FOREIGN KEY(memory_id) REFERENCES typed_memories(memory_id)
            )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_store_receipts_memory_id
             ON store_receipts(memory_id)",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    // Owner-defined migration rejection audit table. Column names and order are
    // intentionally fixed to the approved definition.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS engineering_memory_migration_rejects (
                reject_id TEXT PRIMARY KEY NOT NULL,
                legacy_memory_id TEXT NOT NULL,
                legacy_work_item_id TEXT,
                legacy_memory_type TEXT,
                legacy_status TEXT,
                reason TEXT NOT NULL CHECK (reason IN (
                    'UNMAPPABLE_KIND',
                    'INVALID_TYPED_MEMORY',
                    'INVALID_WORK_ITEM_ID',
                    'INVALID_CONTENT_HASH',
                    'IDENTITY_CONFLICT'
                )),
                detail TEXT NOT NULL,
                legacy_row_json TEXT NOT NULL,
                rejected_at TEXT NOT NULL
            )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    // Detect the historical UNIQUE(work_item_id, content_hash) constraint by
    // inspecting the actual unique indexes and their ordered member columns.
    // Do not infer its presence from an index name: SQLite may call it
    // sqlite_autoindex_engineering_memories_N.
    let mut legacy_content_hash_unique = false;
    let legacy_table_exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table' AND name = 'engineering_memories'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(storage_error)?;

    if legacy_table_exists != 0 {
        let indexes = sqlx::query("PRAGMA index_list('engineering_memories')")
            .fetch_all(&mut *connection)
            .await
            .map_err(storage_error)?;

        for index in indexes {
            let unique: i64 = index.try_get("unique").map_err(storage_error)?;
            if unique != 1 {
                continue;
            }

            let index_name: String = index.try_get("name").map_err(storage_error)?;
            // PRAGMA does not accept a bound parameter for the index identifier.
            // Quote it as an SQLite identifier, escaping embedded double quotes.
            let quoted = index_name.replace('"', "\"\"");
            let pragma = format!("PRAGMA index_info(\"{quoted}\")");
            let members = sqlx::query(&pragma)
                .fetch_all(&mut *connection)
                .await
                .map_err(storage_error)?;

            let columns: Vec<String> = members
                .iter()
                .map(|row| row.try_get::<String, _>("name").map_err(storage_error))
                .collect::<Result<_, _>>()?;

            if columns == ["work_item_id".to_string(), "content_hash".to_string()] {
                legacy_content_hash_unique = true;
                break;
            }
        }

        // No old record is assumed to be equivalent to a v0.2 record. In
        // particular, legacy finding_code is not finding_id, and legacy Anchor
        // lacks the v0.2 tool_name/tool_output_digest evidence fields. Preserve
        // every legacy column/value in the audit JSON and reject these rows.
        let legacy_rows = sqlx::query(
            "SELECT
                    memory_id,
                    work_item_id,
                    memory_type,
                    status,
                    json_object(
                        'memory_id', memory_id,
                        'work_item_id', work_item_id,
                        'memory_type', memory_type,
                        'schema_version', schema_version,
                        'content', content,
                        'status', status,
                        'source_type', source_type,
                        'source_id', source_id,
                        'author_role', author_role,
                        'captured_at', captured_at,
                        'content_hash', content_hash,
                        'supersedes', supersedes,
                        'type_data_json', type_data_json,
                        'metadata_json', metadata_json,
                        'created_at', created_at
                    ) AS legacy_row_json
                 FROM engineering_memories",
        )
        .fetch_all(&mut *connection)
        .await
        .map_err(storage_error)?;

        for row in legacy_rows {
            let legacy_memory_id: String = row.try_get("memory_id").map_err(storage_error)?;
            let already_rejected: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM engineering_memory_migration_rejects
                     WHERE legacy_memory_id = ? AND reason = 'UNMAPPABLE_KIND'",
            )
            .bind(&legacy_memory_id)
            .fetch_one(&mut *connection)
            .await
            .map_err(storage_error)?;

            if already_rejected != 0 {
                continue;
            }

            let legacy_work_item_id: Option<String> =
                row.try_get("work_item_id").map_err(storage_error)?;
            let legacy_memory_type: Option<String> =
                row.try_get("memory_type").map_err(storage_error)?;
            let legacy_status: Option<String> = row.try_get("status").map_err(storage_error)?;
            let legacy_row_json: String = row.try_get("legacy_row_json").map_err(storage_error)?;

            // UUIDv4 is generated only for the first insertion. The existence
            // check above makes repeated migration runs idempotent while this
            // whole migration remains serialized by BEGIN IMMEDIATE.
            let reject_id = Uuid::new_v4().to_string();
            let rejected_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

            sqlx::query(
                    "INSERT INTO engineering_memory_migration_rejects (
                        reject_id, legacy_memory_id, legacy_work_item_id,
                        legacy_memory_type, legacy_status, reason, detail,
                        legacy_row_json, rejected_at
                     ) VALUES (?, ?, ?, ?, ?, 'UNMAPPABLE_KIND', ?, ?, ?)",
                )
                .bind(reject_id)
                .bind(legacy_memory_id)
                .bind(legacy_work_item_id)
                .bind(legacy_memory_type)
                .bind(legacy_status)
                .bind(
                    "Legacy v0.1 payload has no proven field-for-field equivalent in the v0.2 typed-memory contract.",
                )
                .bind(legacy_row_json)
                .bind(rejected_at)
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;
        }

        // The v0.1 table is left in place, still backing `typed_memory_v01`.
        // Its historical UNIQUE(work_item_id, content_hash) constraint is not
        // copied into `typed_memories`, whose only logical uniqueness rule is
        // the four-column identity constraint above.
        let _legacy_had_content_hash_unique = legacy_content_hash_unique;
    }

    // Remove the historical UNIQUE(work_item_id, content_hash) constraint
    // from both v0.1 tables. The legacy-row audit above deliberately runs
    // before this rebuild so it observes the original table and its rows.
    //
    // Detect the constraint by its exact ordered columns, never by the
    // SQLite-generated autoindex name.
    let mut engineering_memories_has_hash_unique = false;
    let mut engineering_memory_receipts_has_hash_unique = false;

    for (table, found) in [
        (
            "engineering_memories",
            &mut engineering_memories_has_hash_unique,
        ),
        (
            "engineering_memory_receipts",
            &mut engineering_memory_receipts_has_hash_unique,
        ),
    ] {
        let indexes = sqlx::query(&format!("PRAGMA index_list('{table}')"))
            .fetch_all(&mut *connection)
            .await
            .map_err(storage_error)?;

        for index in indexes {
            let unique: i64 = index.try_get("unique").map_err(storage_error)?;
            if unique != 1 {
                continue;
            }

            let index_name: String = index.try_get("name").map_err(storage_error)?;
            let quoted = index_name.replace('"', "\"\"");
            let pragma = format!("PRAGMA index_info(\"{quoted}\")");

            let members = sqlx::query(&pragma)
                .fetch_all(&mut *connection)
                .await
                .map_err(storage_error)?;

            let columns: Vec<Option<String>> = members
                .iter()
                .map(|row| {
                    row.try_get::<Option<String>, _>("name")
                        .map_err(storage_error)
                })
                .collect::<Result<_, _>>()?;

            if columns
                == vec![
                    Some("work_item_id".to_owned()),
                    Some("content_hash".to_owned()),
                ]
            {
                *found = true;
                break;
            }
        }
    }

    if engineering_memories_has_hash_unique || engineering_memory_receipts_has_hash_unique {
        // Record row counts before changing either table. These checks are
        // intentionally inside the same BEGIN IMMEDIATE transaction.
        let memories_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
            .fetch_one(&mut *connection)
            .await
            .map_err(storage_error)?;

        let receipts_before: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
                .fetch_one(&mut *connection)
                .await
                .map_err(storage_error)?;

        // Build the replacement parent table without the historical
        // content-hash uniqueness rule.
        sqlx::query(
            "CREATE TABLE engineering_memories__dedup_new (
                    memory_id TEXT PRIMARY KEY NOT NULL,
                    work_item_id TEXT NOT NULL,
                    memory_type TEXT NOT NULL,
                    schema_version INTEGER NOT NULL,
                    content TEXT NOT NULL,
                    status TEXT NOT NULL,
                    source_type TEXT NOT NULL,
                    source_id TEXT NOT NULL,
                    author_role TEXT NOT NULL,
                    captured_at TEXT NOT NULL,
                    content_hash TEXT NOT NULL,
                    supersedes TEXT,
                    type_data_json TEXT NOT NULL,
                    metadata_json TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    CHECK (
                        memory_type IN (
                            'blocker',
                            'finding',
                            'invariant',
                            'ruling',
                            'attempt',
                            'anti_pattern',
                            'anchor'
                        )
                    )
                )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "INSERT INTO engineering_memories__dedup_new (
                    memory_id,
                    work_item_id,
                    memory_type,
                    schema_version,
                    content,
                    status,
                    source_type,
                    source_id,
                    author_role,
                    captured_at,
                    content_hash,
                    supersedes,
                    type_data_json,
                    metadata_json,
                    created_at
                 )
                 SELECT
                    memory_id,
                    work_item_id,
                    memory_type,
                    schema_version,
                    content,
                    status,
                    source_type,
                    source_id,
                    author_role,
                    captured_at,
                    content_hash,
                    supersedes,
                    type_data_json,
                    metadata_json,
                    created_at
                 FROM engineering_memories",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // Back up receipts into a temporary table without a foreign key.
        // The old child table must be dropped before its referenced parent.
        sqlx::query(
            "CREATE TEMP TABLE engineering_memory_receipts__dedup_backup AS
                 SELECT
                    receipt_id,
                    work_item_id,
                    memory_id,
                    content_hash,
                    write_status,
                    created_at
                 FROM engineering_memory_receipts",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // Drop child first, then parent. The replacement parent is renamed
        // back to the original name before the replacement child is created.
        sqlx::query("DROP TABLE engineering_memory_receipts")
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

        sqlx::query("DROP TABLE engineering_memories")
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

        sqlx::query(
            "ALTER TABLE engineering_memories__dedup_new
                 RENAME TO engineering_memories",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // Recreate the child table without the old hash uniqueness rule.
        // Deliberately do not add UNIQUE(memory_id): that would introduce
        // a new one-receipt-per-memory restriction.
        sqlx::query(
            "CREATE TABLE engineering_memory_receipts (
                    receipt_id TEXT PRIMARY KEY NOT NULL,
                    work_item_id TEXT NOT NULL,
                    memory_id TEXT NOT NULL,
                    content_hash TEXT NOT NULL,
                    write_status TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    FOREIGN KEY(memory_id)
                        REFERENCES engineering_memories(memory_id)
                )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "INSERT INTO engineering_memory_receipts (
                    receipt_id,
                    work_item_id,
                    memory_id,
                    content_hash,
                    write_status,
                    created_at
                 )
                 SELECT
                    receipt_id,
                    work_item_id,
                    memory_id,
                    content_hash,
                    write_status,
                    created_at
                 FROM engineering_memory_receipts__dedup_backup",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query("DROP TABLE engineering_memory_receipts__dedup_backup")
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;

        // DROP TABLE also drops the old table's ordinary indexes. Restore
        // all three indexes that were defined for engineering_memories.
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_eng_memory_work_item_type_status
                 ON engineering_memories(
                     work_item_id, memory_type, status, memory_id
                 )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_eng_memory_work_item_captured
                 ON engineering_memories(
                     work_item_id, captured_at DESC, memory_id
                 )",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_eng_memory_supersedes
                 ON engineering_memories(work_item_id, supersedes)",
        )
        .execute(&mut *connection)
        .await
        .map_err(storage_error)?;

        // Verify that neither table lost or gained rows.
        let memories_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memories")
            .fetch_one(&mut *connection)
            .await
            .map_err(storage_error)?;

        let receipts_after: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM engineering_memory_receipts")
                .fetch_one(&mut *connection)
                .await
                .map_err(storage_error)?;

        if memories_before != memories_after {
            return Err(AdapterError::Storage(format!(
                    "engineering_memories row count changed during dedup migration: before={memories_before}, after={memories_after}"
                )));
        }

        if receipts_before != receipts_after {
            return Err(AdapterError::Storage(format!(
                    "engineering_memory_receipts row count changed during dedup migration: before={receipts_before}, after={receipts_after}"
                )));
        }
    }

    // Verify referential integrity after the optional rebuild. This is
    // intentionally unconditional, so a previously migrated database is
    // checked too.
    let foreign_key_violations = sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&mut *connection)
        .await
        .map_err(storage_error)?;

    if !foreign_key_violations.is_empty() {
        return Err(AdapterError::Storage(format!(
            "foreign_key_check failed after engineering-memory dedup migration: {} violation(s)",
            foreign_key_violations.len()
        )));
    }

    // Final schema verification for both tables. A unique index is
    // forbidden only when its ordered columns are exactly
    // (work_item_id, content_hash).
    for table in ["engineering_memories", "engineering_memory_receipts"] {
        let indexes = sqlx::query(&format!("PRAGMA index_list('{table}')"))
            .fetch_all(&mut *connection)
            .await
            .map_err(storage_error)?;

        for index in indexes {
            let unique: i64 = index.try_get("unique").map_err(storage_error)?;
            if unique != 1 {
                continue;
            }

            let index_name: String = index.try_get("name").map_err(storage_error)?;
            let quoted = index_name.replace('"', "\"\"");
            let pragma = format!("PRAGMA index_info(\"{quoted}\")");

            let members = sqlx::query(&pragma)
                .fetch_all(&mut *connection)
                .await
                .map_err(storage_error)?;

            let columns: Vec<Option<String>> = members
                .iter()
                .map(|row| {
                    row.try_get::<Option<String>, _>("name")
                        .map_err(storage_error)
                })
                .collect::<Result<_, _>>()?;

            if columns
                == vec![
                    Some("work_item_id".to_owned()),
                    Some("content_hash".to_owned()),
                ]
            {
                return Err(AdapterError::Storage(format!(
                    "{table} still has forbidden UNIQUE(work_item_id, content_hash) index"
                )));
            }
        }
    }

    // Rotation state is authoritative and independent of memories.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS rotation_state_packs (
                state_pack_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                idempotency_key TEXT NOT NULL,
                head_sha TEXT NOT NULL,
                open_findings_hash TEXT NOT NULL,
                attempt_round INTEGER NOT NULL CHECK(attempt_round >= 0),
                content_hash TEXT NOT NULL,
                total_parts INTEGER NOT NULL CHECK(total_parts > 0),
                completed_parts INTEGER NOT NULL DEFAULT 0
                    CHECK(completed_parts >= 0),
                status TEXT NOT NULL
                    CHECK(status IN ('pending', 'complete')),
                created_at TEXT NOT NULL,
                UNIQUE(work_item_id, idempotency_key)
            )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS rotation_state_pack_parts (
                state_pack_id TEXT NOT NULL,
                part INTEGER NOT NULL CHECK(part > 0),
                total INTEGER NOT NULL CHECK(total > 0),
                content_hash TEXT NOT NULL,
                content TEXT NOT NULL,
                PRIMARY KEY(state_pack_id, part),
                FOREIGN KEY(state_pack_id)
                    REFERENCES rotation_state_packs(state_pack_id)
                    ON DELETE CASCADE
            )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_rotation_packs_work_item_status
             ON rotation_state_packs(work_item_id, status, created_at)",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    // WI-07 convergence control data is additive. These tables are
    // created inside the existing BEGIN IMMEDIATE migration transaction.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS convergence_events (
                event_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                sequence INTEGER NOT NULL CHECK(sequence > 0),
                state TEXT NOT NULL CHECK(state IN (
                    'INTAKE', 'SPEC_FROZEN', 'IMPLEMENTING', 'CI_VERIFYING',
                    'INDEPENDENT_REVIEW', 'BOUNDED_FIX', 'MERGE_GATED', 'MERGED'
                )),
                recorded_at TEXT NOT NULL,
                source TEXT NOT NULL,
                base_sha TEXT,
                head_sha TEXT,
                vector_json TEXT NOT NULL,
                fix_round INTEGER NOT NULL CHECK(fix_round >= 0),
                error_fingerprints_json TEXT NOT NULL,
                fuse_state_json TEXT NOT NULL,
                UNIQUE(work_item_id, sequence)
            )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_convergence_events_work_item_sequence
             ON convergence_events(work_item_id, sequence)",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS convergence_evaluation_state (
                work_item_id TEXT PRIMARY KEY NOT NULL,
                state_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS convergence_fix_rounds (
                record_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                fix_round INTEGER NOT NULL CHECK(fix_round > 0),
                attempt_record_id TEXT NOT NULL,
                head_sha TEXT,
                recorded_at TEXT NOT NULL,
                UNIQUE(work_item_id, fix_round)
            )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_convergence_fix_rounds_work_item
             ON convergence_fix_rounds(work_item_id, fix_round)",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS convergence_fingerprints (
                work_item_id TEXT NOT NULL,
                fingerprint TEXT NOT NULL
                    CHECK(length(fingerprint) = 64
                      AND fingerprint NOT GLOB '*[^0-9a-f]*'),
                created_at TEXT NOT NULL,
                PRIMARY KEY(work_item_id, fingerprint)
            )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS convergence_fingerprint_occurrences (
                occurrence_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                fingerprint TEXT NOT NULL,
                attempt_record_id TEXT,
                anchor_id TEXT,
                observed_at TEXT NOT NULL,
                source_event_id TEXT,
                FOREIGN KEY(work_item_id, fingerprint)
                    REFERENCES convergence_fingerprints(work_item_id, fingerprint)
            )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_convergence_fingerprint_occurrences_lookup
             ON convergence_fingerprint_occurrences(
                 work_item_id, fingerprint, observed_at, occurrence_id
             )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS convergence_fuses (
                fuse_event_id TEXT PRIMARY KEY NOT NULL,
                work_item_id TEXT NOT NULL,
                sequence INTEGER NOT NULL CHECK(sequence > 0),
                status TEXT NOT NULL CHECK(status IN ('armed', 'triggered', 'released')),
                reason TEXT CHECK(reason IS NULL OR reason IN (
                    'max_fix_rounds', 'error_fingerprint_repeat',
                    'session_rotate', 'owner_override'
                )),
                recorded_at TEXT NOT NULL,
                triggered_at TEXT,
                trigger_event_id TEXT,
                related_fingerprint TEXT,
                policy_reference TEXT,
                originating_session TEXT,
                trigger_fuse_id TEXT,
                UNIQUE(work_item_id, sequence),
                FOREIGN KEY(trigger_fuse_id)
                    REFERENCES convergence_fuses(fuse_event_id)
            )",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_convergence_fuses_work_item_sequence
             ON convergence_fuses(work_item_id, sequence)",
    )
    .execute(&mut *connection)
    .await
    .map_err(storage_error)?;

    // Every convergence record is immutable, including logical fingerprint
    // identities. Corrections are represented by additional records.
    for table in [
        "convergence_events",
        "convergence_fix_rounds",
        "convergence_fingerprints",
        "convergence_fingerprint_occurrences",
        "convergence_fuses",
    ] {
        for operation in ["UPDATE", "DELETE"] {
            let trigger_name =
                format!("trg_{}_{}_immutable", table, operation.to_ascii_lowercase());
            let trigger_sql = format!(
                "CREATE TRIGGER IF NOT EXISTS {trigger_name}
                     BEFORE {operation} ON {table}
                     BEGIN
                         SELECT RAISE(ABORT, 'IMMUTABLE_RECORD');
                     END"
            );
            sqlx::query(&trigger_sql)
                .execute(&mut *connection)
                .await
                .map_err(storage_error)?;
        }
    }

    // Broker DDL deliberately follows both existing test hooks. It remains
    // inside this transaction so either hook can roll back all schema work.
    crate::broker_store::BrokerStore::initialize_schema_in_transaction(connection)
        .await
        .map_err(|error| AdapterError::Storage(error.to_string()))?;

    // Additive v0.2 C/P graph migration follows the established DDL hooks.
    // Existing rows stay unproven until an authenticated write attaches a root.
    let typed_columns = sqlx::query("PRAGMA table_info(typed_memories)")
        .fetch_all(&mut *connection)
        .await
        .map_err(storage_error)?;
    let has_column = |name: &str| {
        typed_columns
            .iter()
            .any(|row| row.try_get::<String, _>("name").ok().as_deref() == Some(name))
    };
    if !has_column("provenance_node_id") {
        sqlx::query("ALTER TABLE typed_memories ADD COLUMN provenance_node_id TEXT")
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;
    }
    if !has_column("provenance_node_digest") {
        sqlx::query("ALTER TABLE typed_memories ADD COLUMN provenance_node_digest TEXT")
            .execute(&mut *connection)
            .await
            .map_err(storage_error)?;
    }
    sqlx::query("CREATE TABLE IF NOT EXISTS typed_provenance_nodes (provenance_node_id TEXT PRIMARY KEY NOT NULL, canonical_digest TEXT NOT NULL, node_json TEXT NOT NULL, content BLOB NOT NULL)")
            .execute(&mut *connection).await.map_err(storage_error)?;

    Ok(())
}
