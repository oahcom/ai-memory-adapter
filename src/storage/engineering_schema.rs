//! Additive v0.2 SQLite schema statements.
//!
//! Each entry is one executable SQL statement. `sqlx::query` on SQLite prepares
//! a single statement, so multi-statement scripts are deliberately split here.
//! The human-readable script lives in `engineering_schema.sql`.

pub const STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS records (
        record_id TEXT PRIMARY KEY NOT NULL,
        work_item_id TEXT NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN (
            'INVARIANT','RULING','FINDING','ATTEMPT',
            'ANTIPATTERN','ANCHOR','CHECK_OUTPUT','NOTE')),
        status TEXT NOT NULL DEFAULT 'OPEN' CHECK (status IN ('OPEN','CLOSED','SUPERSEDED')),
        content TEXT NOT NULL CHECK (length(trim(content)) > 0),
        content_hash TEXT NOT NULL,
        severity TEXT CHECK (severity IS NULL OR severity IN ('BLOCKER','MAJOR','MINOR')),
        first_seen_sha TEXT,
        closed_by_sha TEXT,
        error_fingerprint TEXT,
        session_id TEXT,
        provenance_json TEXT NOT NULL,
        created_at TEXT NOT NULL,
        CHECK (
            (kind = 'FINDING' AND severity IS NOT NULL AND first_seen_sha IS NOT NULL)
            OR (kind != 'FINDING' AND severity IS NULL AND first_seen_sha IS NULL AND closed_by_sha IS NULL)
        ),
        CHECK (kind IN ('ATTEMPT','ANTIPATTERN') OR error_fingerprint IS NULL),
        CHECK (kind NOT IN ('ATTEMPT','ANTIPATTERN') OR
            (error_fingerprint IS NOT NULL AND length(trim(error_fingerprint)) > 0)),
        CHECK (session_id IS NULL OR length(trim(session_id)) > 0),
        UNIQUE(work_item_id, kind, content_hash)
    )",
    "CREATE INDEX IF NOT EXISTS idx_records_work_item_kind_status ON records(work_item_id, kind, status)",
    "CREATE INDEX IF NOT EXISTS idx_records_work_item_created ON records(work_item_id, created_at ASC, record_id ASC)",
    "CREATE INDEX IF NOT EXISTS idx_records_findings ON records(work_item_id, status, severity, created_at ASC) WHERE kind = 'FINDING'",
    "CREATE INDEX IF NOT EXISTS idx_records_fingerprint ON records(work_item_id, error_fingerprint, kind) WHERE error_fingerprint IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_records_session_created ON records(work_item_id, session_id, created_at DESC)",
    "CREATE TABLE IF NOT EXISTS anchors (
        work_item_id TEXT PRIMARY KEY NOT NULL,
        repo TEXT NOT NULL CHECK (length(trim(repo)) > 0),
        branch TEXT NOT NULL CHECK (length(trim(branch)) > 0),
        base_sha TEXT NOT NULL,
        head_sha TEXT NOT NULL,
        ci_state TEXT NOT NULL CHECK (ci_state IN ('UNKNOWN','PASS','FAIL','RUNNING')),
        fencing_token INTEGER NOT NULL CHECK (fencing_token >= 0),
        provenance_json TEXT NOT NULL,
        updated_at TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_anchors_repo_branch ON anchors(repo, branch)",
    "CREATE TABLE IF NOT EXISTS transitions (
        transition_id TEXT PRIMARY KEY NOT NULL,
        work_item_id TEXT NOT NULL,
        record_id TEXT NOT NULL,
        from_status TEXT NOT NULL CHECK (from_status IN ('OPEN','CLOSED','SUPERSEDED')),
        to_status TEXT NOT NULL CHECK (to_status IN ('OPEN','CLOSED','SUPERSEDED')),
        artifact_sha TEXT NOT NULL,
        provenance_json TEXT NOT NULL,
        created_at TEXT NOT NULL,
        CHECK (from_status != to_status),
        CHECK ((from_status = 'OPEN' AND to_status IN ('CLOSED','SUPERSEDED'))
            OR (from_status = 'CLOSED' AND to_status = 'SUPERSEDED')),
        FOREIGN KEY(record_id) REFERENCES records(record_id) ON DELETE RESTRICT
    )",
    "CREATE INDEX IF NOT EXISTS idx_transitions_work_item_created ON transitions(work_item_id, created_at DESC, transition_id)",
    "CREATE INDEX IF NOT EXISTS idx_transitions_record ON transitions(record_id, created_at ASC)",
    "CREATE TABLE IF NOT EXISTS ma_schema_version (
        version INTEGER PRIMARY KEY NOT NULL,
        applied_at TEXT NOT NULL
    )",
    "INSERT OR IGNORE INTO ma_schema_version(version, applied_at) VALUES (2, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
    "CREATE TRIGGER IF NOT EXISTS trg_transitions_no_update BEFORE UPDATE ON transitions BEGIN SELECT RAISE(ABORT, 'transitions are append-only'); END",
    "CREATE TRIGGER IF NOT EXISTS trg_transitions_no_delete BEFORE DELETE ON transitions BEGIN SELECT RAISE(ABORT, 'transitions are append-only'); END",
    "CREATE TRIGGER IF NOT EXISTS trg_ruling_immutable BEFORE UPDATE ON records WHEN OLD.kind = 'RULING' BEGIN SELECT RAISE(ABORT, 'RULING records are immutable'); END",
    "CREATE TRIGGER IF NOT EXISTS trg_record_no_delete BEFORE DELETE ON records BEGIN SELECT RAISE(ABORT, 'engineering records are immutable'); END",
];
