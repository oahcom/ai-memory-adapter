# WI-02 gap audit — contract v0.2 vs origin/main

Contract: `docs/integration/session-ops-contract-v0.2.md`, **2491 lines**, sha256 prefix `2FC5FCA31B75AB71`, `origin/main = 41391f2` (#87 merged).
Scope of audit: §4, §5, §7.3, §11, §12, §14.2, §14.7. No design, statements only.

Legend: OK = matches; PARTIAL = exists but incomplete; WRONG = implemented differently / violates; MISSING = absent; UNWIRED = exists but no production caller.

## 1. Typed-memory envelope (§4.2, V2-TM-01..08)

| ID | Contract requirement | Existing implementation / test | Verdict | Evidence |
|---|---|---|---|---|
| V2-TM-01 | Persisted envelope = `memory_id, work_item_id, kind, schema_version, content_hash, created_at, created_by{actor_id,role,session_id}, provenance{source_type,source_id,captured_at}, verification_status, payload` | `EngineeringMemory{memory_id, work_item_id, schema_version, content, status, severity, source_type, source_id, author_role, captured_at, supersedes, metadata, data}` | WRONG | typed_memory.rs:424-438 |
| V2-TM-02 | `memory_id` MA-generated UUIDv4, caller must not supply | caller supplies; only `validate_identifier(..,128)`; tests use `fnd-001` | WRONG | typed_memory.rs:447, tests/typed_memory.rs:22-45 |
| V2-TM-03 | `content_hash` = SHA-256 over JCS canonical `{work_item_id,kind,schema_version,created_by,provenance,verification_status,payload}`, 64 lowercase hex, no prefix | hashes `serde_json::to_vec` of struct `{work_item_id,memory_type,schema_version,content,type_data,source_type,source_id,author_role,supersedes}`; returns `"sha256:"+hex` | WRONG | typed_memory.rs:537-566 |
| V2-TM-04 | RFC 8785 JCS + NFC normalization (V2-CANON-01..03) | no JCS, no NFC anywhere; only `rotate/state_pack.rs::canonical_json` (serde-based, rotate-only) | MISSING | grep `jcs|NFC|unicode-normalization` = 0 |
| V2-TM-05 / V2-DB-08 | Immutability enforced at storage-operation boundary | no UPDATE API for typed rows; no DB trigger/guard; only `supersedes` status flip | MISSING | typed_memory.rs:995-1003 |
| V2-TM-07 | Retrievable by `memory_id` + typed dims; v0.1 path must not return typed | `get_engineering_memory`, `list_engineering_memories` exist; **0 callers outside tests**; v0.1 path reads only `memories` | UNWIRED / OK(iso) | typed_memory.rs:1032-1147; memory-stdio.rs:1394-1405 returns error after validation |
| V2-TM-08 | Record + receipt commit in one transaction | one `tx` for insert + receipt insert | PARTIAL (tx OK, receipt shape WRONG) | typed_memory.rs:834-1020 |

## 2. Record kinds (§4.1, §4.3-§4.10)

| ID | Contract | Existing | Verdict |
|---|---|---|---|
| §4.1 kinds | 8: `invariant, ruling, open_finding, attempt_record, anti_pattern, exact_anchor, frozen_spec, deterministic_check_output` | 7: `blocker, finding, invariant, ruling, attempt, anti_pattern, anchor` | MISSING 2 (`frozen_spec`, `deterministic_check_output`); WRONG naming (`open_finding/attempt_record/exact_anchor`); extra non-contract `blocker` | typed_memory.rs:23-47 |
| §4.3 Invariant | payload `invariant_id, statement, severity(mandatory\|advisory), authority(owner\|architecture_owner), status, supersedes`; UNIQUE(work_item_id, invariant_id) | `invariant_code, scope, priority, approved_by, effective_at, revocation_reason`; no unique key (only work_item+content_hash) | WRONG shape, MISSING unique key | typed_memory.rs:111-119, sqlite.rs:251-284 |
| §4.4 Ruling | payload `ruling_id, subject, decision, rationale, authority, status, supersedes`; UNIQUE(work_item_id, ruling_id) | `ruling_code, decision, rationale, approved_by, effective_at, revocation_reason` | WRONG shape, MISSING unique key | typed_memory.rs:120-128 |
| §4.5 OpenFinding | `finding_id, severity(BLOCKER\|MAJOR\|MINOR), description, status(open\|closed\|reopened), first_discovered_head_sha, first_discovered_at, closed_at, closed_validation_head_sha, closure_anchor_id, related_attempt_ids, related_anchor_ids`; append-only lifecycle events | `finding_code, related_anchors, resolution, resolved_by, resolved_at, rejection_evidence`; severity lowercase; status `open/acknowledged/resolved/rejected/superseded` | WRONG; MISSING `first_discovered_head_sha`, closure anchor binding, `finding_events` | typed_memory.rs:101-110, 213-251 |
| §4.6 AttemptRecord | `attempt_id, round>0, actor_role, base_sha, head_sha, outcome(succeeded\|failed\|abandoned\|incomplete), started_at, finished_at, error_fingerprints[], affected_finding_ids[], execution_anchor_ids[], summary` | `attempt_kind, base_sha, head_sha, result, error_fingerprint(single), related_findings` | WRONG (no `round`, no fingerprint array, no execution anchors) | typed_memory.rs:129-137, 314-348 |
| §4.7 AntiPattern | `anti_pattern_id, pattern_key, description, error_fingerprints[], origin_attempt_ids[], status(active\|retired), recommended_avoidance`; UNIQUE(work_item_id, pattern_key); occurrences append-only | `pattern_code, error_fingerprint, occurrence_count, recommended_response, related_attempts` | WRONG shape; MISSING `anti_patterns` occurrence table | typed_memory.rs:138-145, 349-369 |
| §4.8 ExactAnchor | `anchor_id, repo, pr(int), base_sha, head_sha, ci_state, tool_name, tool_output_digest, error_fingerprint, issued_at, issuer`; UNIQUE(repo,pr,head_sha,tool_name,tool_output_digest) | `repo, base_sha, head_sha, pr{number,url}, ci_state, checked_at` | WRONG (no `tool_name`, `tool_output_digest`, `issuer`); MISSING anchor unique key + `engineering_anchors` table | typed_memory.rs:146-153, 370-417 |
| §4.9 FrozenSpec | `spec_id, version, content, content_hash, frozen_at, authority`; UNIQUE(work_item_id, spec_id, version) | — | MISSING (no type, no table) |
| §4.10 DeterministicCheckOutput | `check_id, anchor_id, check_name, status, output_digest, summary, executed_at`; UNIQUE(work_item_id, anchor_id, check_name, output_digest) | — | MISSING |

## 3. Verification state (§5)

| ID | Contract | Existing | Verdict |
|---|---|---|---|
| V2-VERIFY-01/02 | explicit `verification_status ∈ {unverified, verified, rejected}`; default `unverified` | no such field; `status` is lifecycle state | MISSING |
| V2-VERIFY-03/04 | verified execution claim needs `anchor_id, head_sha, tool_output_digest, error_fingerprint, issuer` | Anchor lacks `tool_output_digest` + `issuer` | MISSING |
| V2-VERIFY-09/10 | verified record evidence immutable; correction = new anchor | no immutability guard | MISSING |
| V2-VERIFY-14/15 | issuer authorization external to content; unauthorized ⇒ unverified | no issuer concept | MISSING |
| V2-VERIFY-18/20 | reviewer excludes unverified success claims | review_context filters by role/verified flag at projection level only | PARTIAL (out of WI-02) |

## 4. Idempotency / dedup (§7.3, V2-DEDUP-*, V2-CANON-05..09)

| ID | Contract | Existing | Verdict |
|---|---|---|---|
| V2-DEDUP-01 | durable `store_receipts` row keyed by `request_id`; **MUST NOT** enforce `UNIQUE(work_item_id, kind, content_hash)` | `engineering_memory_receipts(receipt_id PK, work_item_id, memory_id, content_hash, write_status, created_at, UNIQUE(work_item_id, content_hash))`; `engineering_memories` also has `UNIQUE(work_item_id, content_hash)` | WRONG (forbidden content-hash uniqueness) |
| V2-DEDUP-01/02 | replay by same `request_id` returns original receipt + memory_id | typed store has **no** `request_id`; dedup by content hash; `memory_idempotency` is v0.1-only (`request_id, work_item_id, session_id, payload_digest, memory_id`) | MISSING |
| V2-DEDUP-04 | reuse `request_id` with different digest/scope ⇒ `IDEMPOTENCY_CONFLICT`, before any write | `IdempotencyConflict` variant only raised for `memory_id` + different hash | WRONG semantics |
| V2-DEDUP-05/06 | distinct record IDs must not merge on equal `content_hash` | `store_engineering_memory` merges (returns `duplicate:true`); test asserts merge | WRONG | typed_memory.rs:863-883; tests/typed_memory.rs:309-336 |
| V2-CANON-05 | scope exactly `{work_item_id: ^wi_<uuid4>$, repository: ^owner/repo$}` | no scope validation in typed path; `work_item_id` free-form (`WI-001`) | MISSING |
| V2-CANON-06/07 | `scope_key` / `request_digest` computed per RFC 8785 | absent | MISSING |
| V2-CANON-08 | global `UNIQUE(request_id)` + compare stored scope_key/digest | absent | MISSING |

## 5. Persistence & schema (§11.2, §11.3, §12)

| ID | Contract | Existing | Verdict |
|---|---|---|---|
| V2-DB-01/02/03 | keep `memories` table + rows + provenance | untouched; `memories` DDL identical to §11.1 | OK |
| V2-DB-04 | WorkItem-scoped retrieval excludes unscoped | `work_item_id IS NULL` excluded (test `null_work_item_is_not_a_global_deduplication_scope`) | OK |
| V2-DB-05/06 | explicit typed schema, not text in `memories.content` | separate table | OK |
| V2-DB-07 | DB-level uniqueness on typed records | only `UNIQUE(work_item_id, content_hash)` | WRONG (wrong key set) |
| V2-DB-09 | reviewer filtering in persistence query path | `storage/structured.rs::load_for_role` filters in SQL | OK (structured path, not typed path) |
| §11.2 `typed_memories` | PK `memory_id`; columns `work_item_id, kind, schema_version, content_hash, created_at, created_by, provenance, verification_status, payload`; no FK to `memories` | table named `engineering_memories`, PK ok, no FK ok, columns differ | WRONG (name + columns) |
| §11.2 `store_receipts` | `UNIQUE/PK(request_id)`, `UNIQUE(scope_key, request_id)`, `UNIQUE(memory_id)`, FK `memory_id→typed_memories`, columns `request_id, request_digest, scope_key, memory_id, created_at` | `engineering_memory_receipts` lacks `request_id/request_digest/scope_key`; no UNIQUE(memory_id) | WRONG |
| §11.2 `engineering_anchors` | exact execution evidence | — | MISSING |
| §11.2 `finding_events` | append-only finding lifecycle | — | MISSING |
| §11.2 `attempt_records` | attempt history | — | MISSING |
| §11.2 `anti_patterns` | failure-pattern identities | — | MISSING |
| §11.2 `convergence_events` | FSM + vector snapshots | convergence module has no SQL persistence (in-memory structs only) | MISSING |
| §11.2 `convergence_fuses` | fuse events | — | MISSING |
| §11.2 `compilation_audit` | compilation audit metadata | — | MISSING |
| V2-DB-11/12/13 | transactional migration, failure leaves DB usable, no silent rewrite | `BEGIN IMMEDIATE` + `ROLLBACK`; two rollback-injection tests | OK |
| V2-DB-14/15/16 | no weakened isolation, FK enforced, history queryable | FK pragma on; additive only | OK |
| V2-DB-17 | schema version stored independently of protocol version | no `PRAGMA user_version`, no `schema_migrations` table | MISSING |
| V2-DB-18 | re-run idempotent | `CREATE TABLE/INDEX IF NOT EXISTS` | OK |
| V2-DB-19 | newer unsupported schema version fails safely | no version check at all | MISSING |
| V2-DB-20/21, V2-MIG-01..07 | no auto-verification, provenance preserved, no inference | no legacy→typed import path exists | OK (vacuously) / MISSING (no import path, `verification_status` absent) |
| V2-MIG-15 | typed records not exposed to v0.1 | separate table, v0.1 query = `memories` only | OK |

## 6. Acceptance tests (§14.2, §14.7)

| ID | Test name | Existing test | Verdict |
|---|---|---|---|
| V2-AT-011 | `typed_memory_round_trip` | `store_engineering_memory_accepts_valid_*` (7) | PARTIAL (own model) |
| V2-AT-012 | `typed_memory_schema_rejects_invalid_kind` | `unknown_memory_type_is_rejected` | PARTIAL (code `INVALID_MEMORY_TYPE`, contract wants `UNKNOWN_MEMORY_KIND`) |
| V2-AT-013 | `typed_memory_requires_work_item` | implicit (field is `String`) | PARTIAL |
| V2-AT-028 | `store_receipt_replay_is_request_idempotent` | `duplicate_write_returns_original_receipt` — keyed by content hash, not `request_id` | WRONG |
| V2-AT-029 | `typed_deduplication_is_work_item_scoped` | `different_work_items_do_not_share_deduplication` | PARTIAL (scoping ok, dedup semantics forbidden) |
| V2-AT-030 | `legacy_memory_is_not_auto_verified` | — | MISSING |
| V2-AT-071..074 | migration preserve/idempotent/non-destructive | sqlite.rs:2007-2260 (2 rollback tests) + `old_database_without_work_item_column_opens_and_migrates` | OK |
| V2-AT-075 | `migration_does_not_verify_legacy_data` | — | MISSING |
| V2-AT-076 | `legacy_unscoped_records_remain_unscoped` | `null_work_item_is_not_a_global_deduplication_scope` + retrieval tests | OK |
| V2-AT-077 | `typed_records_have_unique_constraints` | only content-hash uniqueness tested | WRONG |
| V2-AT-083 | concurrent identical submissions | — | MISSING |

## 7. Totals

MISSING 26 / WRONG 17 / UNWIRED 1 / OK 10 / PARTIAL 8.
(The 7 non-typed §11.2 tables and `verification_status`/JCS belong to WI-02 only insofar as `typed_memories` + `store_receipts`; `engineering_anchors/finding_events/attempt_records/anti_patterns` are WI-03/WI-04, `convergence_*` WI-07.)
