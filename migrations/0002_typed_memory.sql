-- Migration 0002: typed engineering memory.
--
-- The legacy `memories` table remains unchanged and continues to serve
-- contract v0.1 store/retrieve. No legacy row is automatically classified.
--
-- Typed records reference one immutable ExactAnchor. Mutable PR state is
-- stored only in `exact_anchors`, never duplicated in typed record rows.

PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS exact_anchors (
    anchor_id       TEXT PRIMARY KEY NOT NULL,
    work_item_id    TEXT NOT NULL,
    repo            TEXT NOT NULL,
    pr              INTEGER NOT NULL CHECK (pr > 0),
    base_sha        TEXT NOT NULL,
    head_sha        TEXT NOT NULL,
    ci_state        TEXT NOT NULL
                    CHECK (ci_state IN (
                        'unknown',
                        'pending',
                        'pass',
                        'fail',
                        'neutral'
                    )),
    created_at      TEXT NOT NULL,

    CHECK (length(anchor_id) = 36),
    CHECK (length(work_item_id) = 39),
    CHECK (length(repo) > 2),
    CHECK (instr(repo, '/') > 1),
    CHECK (length(base_sha) IN (40, 64)),
    CHECK (length(head_sha) IN (40, 64)),
    CHECK (base_sha = lower(base_sha)),
    CHECK (head_sha = lower(head_sha)),
    CHECK (base_sha NOT GLOB '*[^0-9a-f]*'),
    CHECK (head_sha NOT GLOB '*[^0-9a-f]*')
);

CREATE INDEX IF NOT EXISTS idx_exact_anchors_work_item
    ON exact_anchors(work_item_id);

CREATE INDEX IF NOT EXISTS idx_exact_anchors_repo_pr
    ON exact_anchors(repo, pr);

-- ExactAnchor is immutable. A changed base/head/CI observation must create
-- a new anchor_id; it must never rewrite an existing historical anchor.
CREATE TRIGGER IF NOT EXISTS trg_exact_anchors_no_update
BEFORE UPDATE ON exact_anchors
BEGIN
    SELECT RAISE(ABORT, 'ExactAnchor is immutable; create a new anchor');
END;

CREATE TRIGGER IF NOT EXISTS trg_exact_anchors_no_delete
BEFORE DELETE ON exact_anchors
BEGIN
    SELECT RAISE(ABORT, 'ExactAnchor is immutable and cannot be deleted');
END;

CREATE TABLE IF NOT EXISTS typed_memory_records (
    record_id       TEXT PRIMARY KEY NOT NULL,
    work_item_id    TEXT NOT NULL,
    session_id      TEXT,
    record_type     TEXT NOT NULL
                    CHECK (record_type IN (
                        'frozen_spec',
                        'charter',
                        'implementation_note',
                        'execution_result',
                        'deterministic_check',
                        'decision_record',
                        'reference_material'
                    )),
    anchor_id       TEXT NOT NULL,
    source_ref      TEXT NOT NULL,
    content         TEXT NOT NULL,
    structured_data TEXT NOT NULL
                    CHECK (json_valid(structured_data))
                    CHECK (json_type(structured_data) = 'object'),
    provenance      TEXT NOT NULL
                    CHECK (json_valid(provenance))
                    CHECK (json_type(provenance) = 'object'),
    created_at      TEXT NOT NULL,

    CHECK (length(record_id) = 36),
    CHECK (length(work_item_id) = 39),
    CHECK (session_id IS NULL OR length(trim(session_id)) > 0),
    CHECK (length(trim(source_ref)) > 0),
    CHECK (length(trim(content)) > 0),
    CHECK (length(CAST(content AS BLOB)) <= 8192),

    FOREIGN KEY (anchor_id)
        REFERENCES exact_anchors(anchor_id)
        ON UPDATE RESTRICT
        ON DELETE RESTRICT
);

CREATE INDEX IF NOT EXISTS idx_typed_records_work_item
    ON typed_memory_records(work_item_id);

CREATE INDEX IF NOT EXISTS idx_typed_records_anchor
    ON typed_memory_records(anchor_id);

CREATE INDEX IF NOT EXISTS idx_typed_records_type
    ON typed_memory_records(work_item_id, record_type);

CREATE INDEX IF NOT EXISTS idx_typed_records_session
    ON typed_memory_records(work_item_id, session_id);

CREATE TABLE IF NOT EXISTS findings (
    finding_id          TEXT PRIMARY KEY NOT NULL,
    work_item_id        TEXT NOT NULL,
    anchor_id           TEXT NOT NULL,
    finding_key         TEXT NOT NULL,
    severity            TEXT NOT NULL
                        CHECK (severity IN (
                            'critical',
                            'high',
                            'medium',
                            'low',
                            'info'
                        )),
    status              TEXT NOT NULL
                        CHECK (status IN (
                            'open',
                            'in_progress',
                            'closed'
                        )),
    description         TEXT NOT NULL,
    source_refs         TEXT NOT NULL
                        CHECK (json_valid(source_refs))
                        CHECK (json_type(source_refs) = 'array'),
    opened_at           TEXT NOT NULL,
    closing_head_sha    TEXT,
    close_evidence_refs TEXT,
    closed_at           TEXT,

    CHECK (length(finding_id) = 36),
    CHECK (length(work_item_id) = 39),
    CHECK (length(trim(finding_key)) > 0),
    CHECK (length(trim(description)) > 0),

    CHECK (
        (
            status IN ('open', 'in_progress')
            AND closing_head_sha IS NULL
            AND close_evidence_refs IS NULL
            AND closed_at IS NULL
        )
        OR
        (
            status = 'closed'
            AND closing_head_sha IS NOT NULL
            AND length(closing_head_sha) IN (40, 64)
            AND closing_head_sha = lower(closing_head_sha)
            AND closing_head_sha NOT GLOB '*[^0-9a-f]*'
            AND close_evidence_refs IS NOT NULL
            AND json_valid(close_evidence_refs)
            AND json_type(close_evidence_refs) = 'array'
            AND json_array_length(close_evidence_refs) > 0
            AND closed_at IS NOT NULL
        )
    ),

    FOREIGN KEY (anchor_id)
        REFERENCES exact_anchors(anchor_id)
        ON UPDATE RESTRICT
        ON DELETE RESTRICT
);

CREATE INDEX IF NOT EXISTS idx_findings_work_item_status
    ON findings(work_item_id, status);

CREATE INDEX IF NOT EXISTS idx_findings_anchor
    ON findings(anchor_id);

CREATE INDEX IF NOT EXISTS idx_findings_key
    ON findings(work_item_id, finding_key);

CREATE TABLE IF NOT EXISTS finding_events (
    event_id            TEXT PRIMARY KEY NOT NULL,
    finding_id          TEXT NOT NULL,
    work_item_id        TEXT NOT NULL,
    event_type          TEXT NOT NULL
                        CHECK (event_type IN (
                            'created',
                            'updated',
                            'transitioned',
                            'closed'
                        )),
    previous_status     TEXT
                        CHECK (
                            previous_status IS NULL
                            OR previous_status IN (
                                'open',
                                'in_progress',
                                'closed'
                            )
                        ),
    new_status          TEXT NOT NULL
                        CHECK (new_status IN (
                            'open',
                            'in_progress',
                            'closed'
                        )),
    closing_head_sha    TEXT,
    evidence_refs       TEXT
                        CHECK (
                            evidence_refs IS NULL
                            OR (
                                json_valid(evidence_refs)
                                AND json_type(evidence_refs) = 'array'
                            )
                        ),
    event_payload       TEXT NOT NULL
                        CHECK (json_valid(event_payload))
                        CHECK (json_type(event_payload) = 'object'),
    created_at          TEXT NOT NULL,

    CHECK (length(event_id) = 36),
    CHECK (length(finding_id) = 36),
    CHECK (length(work_item_id) = 39),

    CHECK (
        event_type != 'closed'
        OR (
            new_status = 'closed'
            AND closing_head_sha IS NOT NULL
            AND length(closing_head_sha) IN (40, 64)
            AND closing_head_sha = lower(closing_head_sha)
            AND closing_head_sha NOT GLOB '*[^0-9a-f]*'
            AND evidence_refs IS NOT NULL
            AND json_array_length(evidence_refs) > 0
        )
    ),

    FOREIGN KEY (finding_id)
        REFERENCES findings(finding_id)
        ON UPDATE RESTRICT
        ON DELETE RESTRICT
);

CREATE INDEX IF NOT EXISTS idx_finding_events_finding
    ON finding_events(finding_id, created_at);

CREATE INDEX IF NOT EXISTS idx_finding_events_work_item
    ON finding_events(work_item_id, created_at);

-- Lifecycle history is append-only. Corrections are represented by new
-- events; existing audit events cannot be rewritten or deleted.
CREATE TRIGGER IF NOT EXISTS trg_finding_events_no_update
BEFORE UPDATE ON finding_events
BEGIN
    SELECT RAISE(ABORT, 'finding_events is append-only');
END;

CREATE TRIGGER IF NOT EXISTS trg_finding_events_no_delete
BEFORE DELETE ON finding_events
BEGIN
    SELECT RAISE(ABORT, 'finding_events is append-only');
END;

-- A finding may not leave the closed state. A later recurrence is a new
-- finding with a new finding_id.
CREATE TRIGGER IF NOT EXISTS trg_closed_finding_immutable
BEFORE UPDATE ON findings
WHEN OLD.status = 'closed'
BEGIN
    SELECT RAISE(ABORT, 'closed finding is immutable');
END;

CREATE TRIGGER IF NOT EXISTS trg_closed_finding_no_delete
BEFORE DELETE ON findings
WHEN OLD.status = 'closed'
BEGIN
    SELECT RAISE(ABORT, 'closed finding cannot be deleted');
END;

-- Ensure that the WorkItem recorded on a typed record matches the WorkItem
-- owning its referenced ExactAnchor.
CREATE TRIGGER IF NOT EXISTS trg_typed_record_anchor_scope_insert
BEFORE INSERT ON typed_memory_records
WHEN NOT EXISTS (
    SELECT 1
    FROM exact_anchors a
    WHERE a.anchor_id = NEW.anchor_id
      AND a.work_item_id = NEW.work_item_id
)
BEGIN
    SELECT RAISE(ABORT, 'typed record ExactAnchor WorkItem mismatch');
END;

-- Ensure that the WorkItem recorded on a finding matches its ExactAnchor.
CREATE TRIGGER IF NOT EXISTS trg_finding_anchor_scope_insert
BEFORE INSERT ON findings
WHEN NOT EXISTS (
    SELECT 1
    FROM exact_anchors a
    WHERE a.anchor_id = NEW.anchor_id
      AND a.work_item_id = NEW.work_item_id
)
BEGIN
    SELECT RAISE(ABORT, 'finding ExactAnchor WorkItem mismatch');
END;

-- Ensure that a finding event cannot claim a different WorkItem from its
-- parent finding.
CREATE TRIGGER IF NOT EXISTS trg_finding_event_scope_insert
BEFORE INSERT ON finding_events
WHEN NOT EXISTS (
    SELECT 1
    FROM findings f
    WHERE f.finding_id = NEW.finding_id
      AND f.work_item_id = NEW.work_item_id
)
BEGIN
    SELECT RAISE(ABORT, 'finding event WorkItem mismatch');
END;

-- Closing is an evidence-bearing transition. The table CHECK constraints
-- enforce the closed-row shape; this trigger additionally prevents a
-- non-closed finding from being changed to closed without a matching
-- append-only close event in the same transaction.
CREATE TRIGGER IF NOT EXISTS trg_finding_close_requires_event
BEFORE UPDATE OF status ON findings
WHEN NEW.status = 'closed'
 AND OLD.status != 'closed'
 AND NOT EXISTS (
    SELECT 1
    FROM finding_events e
    WHERE e.finding_id = NEW.finding_id
      AND e.event_type = 'closed'
      AND e.new_status = 'closed'
      AND e.closing_head_sha = NEW.closing_head_sha
      AND e.evidence_refs = NEW.close_evidence_refs
 )
BEGIN
    SELECT RAISE(ABORT, 'finding close requires matching evidence event');
END;
