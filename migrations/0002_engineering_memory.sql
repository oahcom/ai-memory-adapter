-- MA v0.2 additive engineering-memory migration (schema version 2).
-- Run transactionally. This migration does not rewrite v0.1 memories or fabricate provenance.
CREATE TABLE IF NOT EXISTS ma_schema_migrations (
    version INTEGER PRIMARY KEY NOT NULL,
    applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS engineering_memories (
    memory_id TEXT NOT NULL,
    work_item_id TEXT NOT NULL,
    memory_type TEXT NOT NULL CHECK (memory_type IN
        ('blocker','finding','invariant','ruling','attempt','anti_pattern','anchor')),
    schema_version INTEGER NOT NULL CHECK (schema_version = 1),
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
    security_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY(work_item_id, memory_id),
    UNIQUE(work_item_id, content_hash)
);

CREATE INDEX IF NOT EXISTS idx_eng_memory_work_item_type_status
    ON engineering_memories(work_item_id, memory_type, status, memory_id);
CREATE INDEX IF NOT EXISTS idx_eng_memory_supersedes
    ON engineering_memories(work_item_id, supersedes);

CREATE TABLE IF NOT EXISTS engineering_memory_receipts (
    receipt_id TEXT PRIMARY KEY NOT NULL,
    work_item_id TEXT NOT NULL,
    memory_id TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    write_status TEXT NOT NULL CHECK (write_status IN ('created','duplicate')),
    created_at TEXT NOT NULL,
    UNIQUE(work_item_id, content_hash),
    FOREIGN KEY(work_item_id, memory_id)
        REFERENCES engineering_memories(work_item_id, memory_id)
);

INSERT OR IGNORE INTO ma_schema_migrations(version, applied_at)
VALUES (2, strftime('%Y-%m-%dT%H:%M:%fZ','now'));
