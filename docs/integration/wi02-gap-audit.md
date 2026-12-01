# WI-02 gap audit: additive typed-memory persistence schema

Contract: `docs/integration/session-ops-contract-v0.2.md` (1718 lines, v0.2.1 rulings) on `origin/main` @ `4a10a20`.
Audit first performed against `96ac5f6`; requirement text re-checked against the current revision (V2-DB-10, V2-AT-011..013, V2-AT-028..030, V2-AT-071..077 are unchanged in substance).
Implementation audited: `src/storage/typed_memory.rs`, the additive DDL in `src/storage/sqlite.rs`, `tests/typed_memory.rs`, `tests/sqlite_storage.rs`.
Method: every normative statement in contract sections 4, 5, 11 and 12 was mapped to a function, DDL object or test, and adjudicated as SATISFIED / PARTIAL / MISSING / OUT-OF-SCOPE. The adjudication was produced by the external review session and verified locally against the code.

## 1. Section 4 and 5 (typed memory, verification state)

| ID | verdict | evidence | note |
|---|---|---|---|
| V2-TM-01 | MISSING | `EngineeringMemory`; `engineering_memories` | Persisted row lacks the contract envelope: `kind`, `created_by`, `provenance`, `verification_status` and `payload` are not represented as specified. |
| V2-TM-02 | PARTIAL | `store_engineering_memory`; `memory_id` primary key | A primary key enforces uniqueness, but the API accepts a caller-supplied `EngineeringMemory`; MA-generated UUIDv4 is not established. |
| V2-TM-03 | PARTIAL | `EngineeringMemory::content_hash`; `same_work_item_content_hash_is_deduplicated` | Canonical hashing exists, but the supplied implementation shape does not establish the contract's exact hash input fields or exclusions. |
| V2-TM-04 | MISSING | `EngineeringMemory::content_hash` | No evidence establishes RFC 8785 canonicalization after NFC normalization of keys and string values. |
| V2-TM-05 | OUT-OF-SCOPE-WI-03+ | `store_engineering_memory`; `same_memory_id_different_hash_returns_conflict` | Post-persistence immutability is a lifecycle/update-authority rule, not established by this additive schema contract audit. |
| V2-TM-06 | SATISFIED | `get_engineering_memory`; `list_engineering_memories` | Typed records have a dedicated typed retrieval path rather than relying on ordinary prose parsing. |
| V2-TM-07 | PARTIAL | `get_engineering_memory`; `list_engineering_memories`; `list_engineering_memories_is_scoped_and_filtered` | Typed retrieval is scoped and filtered, but the supplied evidence does not establish that the v0.1 retrieval path excludes typed rows. |
| V2-TM-08 | SATISFIED | `memory_and_receipt_commit_atomically`; `failed_transaction_does_not_return_success_receipt` | The typed record and receipt are committed atomically, with failure not returning a success receipt. |
| V2-TM-09 | OUT-OF-SCOPE-WI-03+ | `implementer_cannot_modify_frozen_invariant` | Downstream-role immutability is an authority and lifecycle policy. |
| V2-TM-10 | OUT-OF-SCOPE-WI-03+ | `implementer_cannot_modify_frozen_invariant` | Rejecting ordinary updates based on role and authority belongs to lifecycle enforcement. |
| V2-TM-11 | OUT-OF-SCOPE-WI-03+ | `EngineeringMemory.supersedes` | Superseding through append-only correction is a lifecycle rule. |
| V2-TM-12 | OUT-OF-SCOPE-WI-03+ | `cross_work_item_supersedes_is_rejected` | Same-WorkItem supersession validation is lifecycle relationship enforcement. |
| V2-TM-13 | OUT-OF-SCOPE-WI-03+ | `supersedes_cycle_is_rejected` | Historical retention of superseded records is a lifecycle policy. |
| V2-TM-14 | OUT-OF-SCOPE-WI-03+ | `owner_approval_is_required_for_active_ruling` | Owner authorization for supersession or revocation is an authority policy. |
| V2-TM-15 | OUT-OF-SCOPE-WI-03+ | `list_engineering_memories` | Active-versus-historical presentation is lifecycle and compilation behavior. |
| V2-TM-16 | OUT-OF-SCOPE-WI-03+ | `store_engineering_memory` | Ruling append-only behavior is a lifecycle rule. |
| V2-TM-17 | OUT-OF-SCOPE-WI-03+ | `store_engineering_memory` | Role-based prohibition on overwriting a ruling is lifecycle authority enforcement. |
| V2-TM-18 | OUT-OF-SCOPE-WI-03+ | `EngineeringMemory.supersedes` | Decision replacement and valid supersession are lifecycle behavior. |
| V2-TM-19 | OUT-OF-SCOPE-WI-03+ | `EngineeringMemory.source_type`; `EngineeringMemory.source_id` | Preserving originating authority and provenance as an authoritative ruling property is outside the persistence-schema deliverable. |
| V2-TM-20 | OUT-OF-SCOPE-WI-03+ | `owner_approval_is_required_for_active_ruling` | Preventing authority promotion by repetition is role and authority enforcement. |
| V2-TM-21 | OUT-OF-SCOPE-WI-03+ | `EngineeringMemory.status`; `list_engineering_memories` | Active-versus-historical ruling semantics are lifecycle behavior. |
| V2-TM-22 | OUT-OF-SCOPE-WI-03+ | `MemoryTypeData::Finding` | Binding discovery to an immutable exact head is finding lifecycle/evidence enforcement. |
| V2-TM-23 | OUT-OF-SCOPE-WI-03+ | `MemoryTypeData::Finding` | Discovery-SHA immutability is a lifecycle rule. |
| V2-TM-24 | OUT-OF-SCOPE-WI-03+ | `resolved_finding_requires_resolution_evidence` | Verification-based closure is a finding lifecycle rule. |
| V2-TM-25 | OUT-OF-SCOPE-WI-03+ | `resolved_finding_requires_resolution_evidence` | Requiring a deterministic anchor before closure is lifecycle enforcement. |
| V2-TM-26 | OUT-OF-SCOPE-WI-03+ | `resolved_finding_requires_resolution_evidence` | Required closure fields are part of the finding closure lifecycle. |
| V2-TM-27 | OUT-OF-SCOPE-WI-03+ | `resolved_finding_requires_resolution_evidence` | Matching closure SHA to anchor SHA is closure evidence validation. |
| V2-TM-28 | OUT-OF-SCOPE-WI-03+ | `anchor_requires_trusted_source` | Determining whether an anchor proves resolution is lifecycle/evidence qualification. |
| V2-TM-29 | OUT-OF-SCOPE-WI-03+ | `cross_work_item_supersedes_is_rejected` | Cross-WorkItem closure-anchor rejection is finding lifecycle enforcement. |
| V2-TM-30 | OUT-OF-SCOPE-WI-03+ | `MemoryTypeData::Finding` | Preserving prior closure events on reopening is lifecycle event handling. |
| V2-TM-31 | OUT-OF-SCOPE-WI-03+ | `MemoryTypeData::Finding` | Append-only reopening events are lifecycle behavior. |
| V2-TM-32 | OUT-OF-SCOPE-WI-03+ | `MemoryTypeData::Finding` | Immutable severity-change events are lifecycle event handling. |
| V2-TM-33 | PARTIAL | `MemoryTypeData::Attempt`; `store_engineering_memory_accepts_valid_attempt` | An Attempt type exists, but the schema does not establish that every submitted implementation attempt is persisted as one. |
| V2-TM-34 | OUT-OF-SCOPE-WI-03+ | `store_engineering_memory` | Retaining failed attempts after later success is append-only lifecycle behavior. |
| V2-TM-35 | OUT-OF-SCOPE-WI-03+ | `same_memory_id_different_hash_returns_conflict` | Preventing attempt overwrite is lifecycle behavior beyond the typed schema. |
| V2-TM-36 | PARTIAL | `MemoryTypeData::Attempt` | Only an optional singular `error_fingerprint` is represented; the contract requires an exact, validated collection of fingerprints. |
| V2-TM-37 | MISSING | `EngineeringMemory`; `MemoryTypeData::Attempt` | No explicit per-record `unverified` / `verified` / `rejected` state exists. |
| V2-TM-38 | MISSING | `anchor_requires_trusted_source` | The Attempt payload has no required execution-anchor reference that gates a verified `succeeded` outcome. |
| V2-TM-39 | MISSING | `MemoryTypeData::Attempt` | The Attempt payload has no round number or recorded convergence-history association. |
| V2-TM-40 | OUT-OF-SCOPE-WI-03+ | `MemoryTypeData::Attempt` | Choosing a next convergence round is workflow coordination, not persistence-schema behavior. |
| V2-TM-41 | PARTIAL | `MemoryTypeData::AntiPattern`; `store_engineering_memory_accepts_valid_anti_pattern` | Related attempts are representable, but the supplied evidence does not establish validation that at least one is failed or abandoned. |
| V2-TM-42 | PARTIAL | `MemoryTypeData::AntiPattern` | Only one optional fingerprint is represented, rather than the contract's collection of supporting fingerprints. |
| V2-TM-43 | PARTIAL | `MemoryTypeData::AntiPattern` | `occurrence_count` and related attempts exist, but the schema does not establish append-only occurrence references preserving each original event. |
| V2-TM-44 | OUT-OF-SCOPE-WI-03+ | `MemoryTypeData::AntiPattern` | Avoiding predictive treatment of an AntiPattern is downstream interpretation policy. |
| V2-TM-45 | OUT-OF-SCOPE-WI-03+ | `MemoryTypeData::AntiPattern` | Retirement and historical presentation are lifecycle behavior. |
| V2-TM-46 | PARTIAL | `anchor_requires_trusted_source` | Trusted-source validation is tested, but the supplied model does not establish a distinct deterministic execution-plane issuer identity. |
| V2-TM-47 | OUT-OF-SCOPE-WI-03+ | `anchor_requires_trusted_source` | Restricting which external actor may issue an anchor is an authority boundary beyond schema persistence. |
| V2-TM-48 | PARTIAL | `MemoryTypeData::Anchor`; `store_engineering_memory_accepts_valid_anchor` | Repository, PR, base/head SHA and CI state exist, but tool name and tool-output digest are absent. |
| V2-TM-49 | OUT-OF-SCOPE-WI-03+ | `stale_anchor_is_not_current_fact` | Preventing anchor reuse for a changed head is evidence lifecycle enforcement. |
| V2-TM-50 | PARTIAL | `MemoryTypeData::Anchor`; `invalid_git_sha_is_rejected` | CI state is stored, but the supplied evidence does not establish the contract's successful-claim-to-`passed` validation. |
| V2-TM-51 | PARTIAL | `MemoryTypeData::Anchor`; `anchor_requires_trusted_source` | Trusted-source validation exists, but no explicit verification state prevents failed execution from being represented as successful verification. |
| V2-TM-52 | MISSING | `MemoryTypeData::Anchor` | The anchor model has no tool-output digest or issuer field to preserve. |
| V2-TM-53 | OUT-OF-SCOPE-WI-03+ | `store_engineering_memory` | Anchor immutability after acceptance is lifecycle enforcement. |
| V2-TM-54 | OUT-OF-SCOPE-WI-03+ | `stale_anchor_is_not_current_fact` | Requiring a new anchor for a new head is evidence lifecycle behavior. |
| V2-TM-55 | OUT-OF-SCOPE-WI-03+ | `anchor_requires_trusted_source` | Checking WorkItem repository/PR association against SO-owned data is an external authority integration. |
| V2-TM-56 | MISSING | `MemoryType`; `MemoryTypeData` | FrozenSpec is not a supported memory type or payload variant. |
| V2-TM-57 | MISSING | `MemoryTypeData` | No FrozenSpec version or content-hash persistence model exists. |
| V2-TM-58 | MISSING | `MemoryType`; `MemoryTypeData` | Without a FrozenSpec type, the persistence layer cannot distinguish an explicitly frozen specification from ordinary conversation content. |
| V2-TM-59 | OUT-OF-SCOPE-WI-03+ | `MemoryTypeData` | Authorization of SO's freeze operation is an external authority workflow. |
| V2-TM-60 | OUT-OF-SCOPE-WI-03+ | `list_engineering_memories` | Selecting the authoritative frozen version during context compilation is a compilation responsibility. |
| V2-TM-61 | MISSING | `MemoryType`; `MemoryTypeData` | DeterministicCheckOutput is not a supported memory type or payload variant. |
| V2-TM-62 | MISSING | `MemoryTypeData::Anchor` | No check-output digest or check-to-anchor persistence relationship is represented. |
| V2-TM-63 | MISSING | `MemoryTypeData` | No original deterministic check output digest is persisted. |
| V2-TM-64 | MISSING | `MemoryTypeData::Anchor` | The schema does not distinguish deterministic check outputs from conversation summaries as separate typed records. |
| V2-TM-65 | MISSING | `MemoryTypeData` | No DeterministicCheckOutput type or persisted check status/digest exists to prevent summary-text-based pass claims. |
| V2-VERIFY-01 | MISSING | `EngineeringMemory`; `engineering_memories` | There is no explicit verification-state field with an `unverified` default. |
| V2-VERIFY-02 | MISSING | `EngineeringMemory`; `anchor_requires_trusted_source` | Trusted-source validation does not provide a per-record state preventing self-reports from being marked verified. |
| V2-VERIFY-03 | MISSING | `MemoryTypeData::Anchor` | Records have no verification state or required ExactAnchor reference for successful-check claims. |
| V2-VERIFY-04 | MISSING | `MemoryTypeData::Anchor` | Required `anchor_id`, `head_sha`, `tool_output_digest` and execution-plane issuer evidence are not represented together. |
| V2-VERIFY-05 | MISSING | `EngineeringMemory::validate`; `anchor_requires_trusted_source` | Structural anchor validation exists, but no verification-state mechanism keeps incomplete evidence explicitly unverified. |
| V2-VERIFY-06 | OUT-OF-SCOPE-WI-03+ | `list_engineering_memories` | Excluding unverified claims from Reviewer context is a context-compilation responsibility. |
| V2-VERIFY-07 | MISSING | `EngineeringMemory`; `list_engineering_memories` | No explicit unverified state is available to expose to Coordinator consumers. |
| V2-VERIFY-08 | MISSING | `EngineeringMemory`; `list_engineering_memories` | No verification state exists to prevent silent promotion during retrieval. |
| V2-VERIFY-09 | MISSING | `EngineeringMemory` | No per-record verified state or associated immutable evidence fields exist. |
| V2-VERIFY-10 | OUT-OF-SCOPE-WI-03+ | `store_engineering_memory` | Evidence correction by creating a new record rather than overwriting is lifecycle behavior. |
| V2-VERIFY-11 | MISSING | `EngineeringMemory.author_role`; `MemoryTypeData::Anchor` | Submitter role exists, but a separate execution-plane issuer identity is absent. |
| V2-VERIFY-12 | PARTIAL | `EngineeringMemory::validate`; `invalid_git_sha_is_rejected`; `anchor_requires_trusted_source` | Anchor structural validation is tested for SHA and source trust, but the full contract anchor structure is not represented. |
| V2-VERIFY-13 | MISSING | `anchor_requires_trusted_source` | No explicit distinction is represented between structural validity and independent issuer trust. |
| V2-VERIFY-14 | OUT-OF-SCOPE-WI-03+ | `anchor_requires_trusted_source` | Establishing issuer trust through an external authorization mechanism is outside the persistence schema. |
| V2-VERIFY-15 | OUT-OF-SCOPE-WI-03+ | `anchor_requires_trusted_source` | External issuer authorization and its trust decision belong to the execution-plane integration boundary. |
| V2-VERIFY-16 | PARTIAL | `stale_anchor_is_not_current_fact` | Stale-anchor handling is tested, but the contract's explicit verification claim-to-current-head binding is not established. |
| V2-VERIFY-17 | PARTIAL | `stale_anchor_is_not_current_fact` | Stale evidence is recognized, but no explicit verification state prevents it from automatically qualifying a subsequent head. |
| V2-VERIFY-18 | OUT-OF-SCOPE-WI-03+ | `list_engineering_memories` | Reviewer compilation filtering is a context-compilation responsibility. |
| V2-VERIFY-19 | OUT-OF-SCOPE-WI-03+ | `list_engineering_memories` | Coordinator compilation policy is outside typed persistence. |
| V2-VERIFY-20 | OUT-OF-SCOPE-WI-03+ | `list_engineering_memories` | Implementer compilation policy and authority distinction are outside typed persistence. |
| V2-VERIFY-21 | MISSING | `EngineeringMemory.status` | Generic memory status does not provide a distinct `rejected` verification state. |

## 2. Section 11 and 12 (persistence, migration, v0.1 interoperability)

| ID | verdict | evidence | note |
|---|---|---|---|
| V2-DB-01 | SATISFIED | `initialize_schema`; `memories` | The existing v0.1 table is retained and extended additively rather than destructively replaced. |
| V2-DB-02 | SATISFIED | `decode_entry`; `old_database_without_work_item_column_opens_and_migrates` | Legacy rows remain readable after migration, including databases predating `work_item_id`. |
| V2-DB-03 | SATISFIED | `memories.metadata_json`; `decode_entry` | Existing metadata storage is preserved, retaining legacy provenance rather than rewriting it. |
| V2-DB-04 | SATISFIED | `SqliteStorage::query` | Existing WorkItem-scoped retrieval filters by WorkItem, so rows with a null WorkItem ID are excluded. |
| V2-DB-05 | PARTIAL | `MemoryType`; `MemoryTypeData`; `EngineeringMemory::validate` | Typed schemas and validation exist, but FrozenSpec and DeterministicCheckOutput are missing from the seven supported variants. |
| V2-DB-06 | SATISFIED | `engineering_memories`; `type_data_json` | Typed records use a separate typed table and structured type data rather than relying exclusively on `memories.content`. |
| V2-DB-07 | SATISFIED | `engineering_memories` DDL; `same_work_item_content_hash_is_deduplicated`; `same_memory_id_different_hash_returns_conflict` | The typed table enforces primary-key and WorkItem/content-hash uniqueness at the database boundary. |
| V2-DB-08 | SATISFIED | `store_engineering_memory`; `implementer_cannot_modify_frozen_invariant`; `owner_approval_is_required_for_active_ruling` | Role and authority restrictions are checked in the storage operation path, not merely during context rendering. |
| V2-DB-09 | MISSING | `list_engineering_memories` | The query supports type and status filters, but no reviewer-specific filtering or verification-state filter is available. |
| V2-DB-10 | MISSING | `engineering_memory_receipts` DDL; `duplicate_write_returns_original_receipt` | Receipts lack request ID, request digest and scope key constraints; content-hash uniqueness is used instead of request-based idempotency. |
| V2-DB-11 | SATISFIED | `initialize_schema` | The schema changes execute inside a `BEGIN IMMEDIATE` transaction. |
| V2-DB-12 | SATISFIED | `initialize_schema` | The migration transaction has a rollback path, so a failed migration does not leave partially applied schema changes. |
| V2-DB-13 | SATISFIED | `initialize_schema`; `memories` DDL | Migration preserves the existing table and rows, adding the missing column without destructive replacement. |
| V2-DB-14 | SATISFIED | `engineering_memories`; `list_engineering_memories` | Typed records are stored separately and retrieved through a WorkItem-scoped query path, preserving separation from legacy retrieval. |
| V2-DB-15 | SATISFIED | `engineering_memory_receipts` DDL | The receipt-to-memory foreign key is declared against `engineering_memories.memory_id`. |
| V2-DB-16 | PARTIAL | `engineering_memories.schema_version`; `get_engineering_memory`; `list_engineering_memories` | Records carry a schema version and remain queryable, but there is no database schema-version migration history to govern later schema upgrades. |
| V2-DB-17 | MISSING | none | No schema-version table or independently stored schema version exists. |
| V2-DB-18 | SATISFIED | `initialize_schema`; `CREATE TABLE IF NOT EXISTS`; conditional `ALTER TABLE` | Repeated initialization avoids recreating existing tables and only adds `work_item_id` when absent. |
| V2-DB-19 | MISSING | none | No stored schema version or newer-version rejection path exists. |
| V2-DB-20 | SATISFIED | `initialize_schema`; `engineering_memories` | Migration leaves legacy records in `memories` and does not promote them into verified typed records. |
| V2-DB-21 | SATISFIED | `memories`; `engineering_memories` | Legacy records remain in the legacy table unless separately written through the typed-memory API. |
| V2-MIG-01 | SATISFIED | `memories`; `decode_entry` | Existing legacy content remains stored and readable without migration-time content rewriting. |
| V2-MIG-02 | SATISFIED | `SqliteStorage::store`; `store_engineering_memory` | The v0.1 store path remains separate and does not infer Invariant or Ruling types from text. |
| V2-MIG-03 | SATISFIED | `SqliteStorage::store`; `store_engineering_memory` | Legacy execution descriptions remain ordinary memories and are not automatically promoted to verified evidence. |
| V2-MIG-04 | MISSING | `EngineeringMemory`; `engineering_memories` | No per-record verification state exists to default imported legacy execution descriptions to `unverified`. |
| V2-MIG-05 | SATISFIED | `memories.work_item_id`; conditional `ALTER TABLE` | The added WorkItem column is nullable, so legacy records without a WorkItem remain unscoped. |
| V2-MIG-06 | SATISFIED | `memories.metadata_json`; `decode_entry` | Legacy metadata remains intact, preserving provenance values without conversion. |
| V2-MIG-07 | SATISFIED | `initialize_schema` | Migration adds schema structures but does not infer missing provenance from content or timestamps. |
| V2-MIG-08 | SATISFIED | `lexical_score`; `SqliteStorage::query` | The v0.1 score remains a lexical retrieval score and is not used as verification confidence. |
| V2-MIG-09 | SATISFIED | `SqliteStorage::store`; `store_engineering_memory` | The legacy store operation writes ordinary memories and does not automatically create typed records. |
| V2-MIG-10 | SATISFIED | `SqliteStorage::query`; `list_engineering_memories` | Legacy retrieval queries `memories`; typed retrieval uses the separate engineering-memory table. |
| V2-MIG-11 | SATISFIED | `initialize_schema`; `SqliteStorage::store`; `store_engineering_memory` | The additive schema and separate typed API leave the v0.1 storage path available during incomplete v0.2 adoption. |
| V2-MIG-12 | SATISFIED | `store_engineering_memory`; `list_engineering_memories` | v0.2 typed operations require explicit use of the separate typed-memory API. |
| V2-MIG-13 | SATISFIED | `initialize_schema` | Migration changes are transactional, and rollback does not require deleting legacy records. |
| V2-MIG-14 | SATISFIED | `memories`; `decode_entry` | Application rollback leaves the original v0.1-readable table and its data intact. |
| V2-MIG-15 | SATISFIED | `engineering_memories`; `SqliteStorage::query` | Typed records are not inserted into the legacy table and therefore are not fabricated as ordinary v0.1 memories. |
| V2-MIG-16 | SATISFIED | `engineering_memories`; `initialize_schema` | The additive migration does not drop typed-memory tables or records during application downgrade. |

## 3. Scope split (what WI-02 owns)

| gap | owner | why |
|---|---|---|
| FrozenSpec / DeterministicCheckOutput record schemas | WI-03 / WI-04 | record semantics and execution evidence, not the persistence envelope |
| Reviewer-aware verification filtering | WI-04 / WI-05 | role projection and evidence trust |
| Explicit `unverified` / `verified` / `rejected` state semantics | WI-04 | verification lifecycle |
| Receipt identity (`scope_key`, `request_id`, `request_digest`), no content-hash write uniqueness | WI-02 | V2-DB-10 is a persistence constraint |
| `schema_migrations` and newer-version rejection | WI-02 | V2-DB-17 / V2-DB-19 |
| Migration failure / idempotency / legacy preservation tests | WI-02 | V2-AT-071..V2-AT-077 |
| `EngineeringMemoryRequest` request identity on the write path | WI-02 | V2-AT-028 / V2-AT-029 / V2-AT-077 |

## 4. Upstream drift during the audit

While the patch was being prepared, `origin/main` advanced past the audit base (`96ac5f6`) and now carries its own request-idempotency work: `store_idempotent`, the `memory_idempotency` table, and a `SchemaMigrationHooks` test-injection facility in `src/storage/sqlite.rs`. Those changes overlap the receipt area this audit flags, so the code patch prepared against `96ac5f6` (branch `audit/wi02-typed-schema-gap`, PR #109) conflicts with them and was closed rather than force-resolved: choosing between two idempotency designs is an owner decision, not a mechanical merge.

What still holds on the current revision:

- typed records are still written through `store_engineering_memory` without request identity, so V2-AT-028 replay semantics remain unimplemented for typed records;
- `engineering_memories` still carries `UNIQUE(work_item_id, content_hash)`, which V2-DB-10 forbids;
- `engineering_memory_receipts` still has no `scope_key` / `request_id` / `request_digest`.

The patch that closes these three items is preserved on `audit/wi02-typed-schema-gap` (commit 7976049, 6 files, +1609/-236, all suites green on its base) for whoever owns the new storage layout to replay.

## 5. Outcome

The audit found the persistence layer shipped in #70 was close but not contract-conformant in five places, all inside WI-02's own scope:

1. `engineering_memories` carried `UNIQUE(work_item_id, content_hash)`, which V2-DB-10 forbids; it also made equal content under different request IDs impossible to store separately.
2. `engineering_memory_receipts` had no `scope_key` / `request_id` / `request_digest`, so V2-AT-028 request replay was not implementable.
3. No `schema_migrations` table, so V2-DB-17 (schema version stored independently of the protocol version) and V2-DB-19 (newer unsupported version fails safely) were unmet.
4. No `migration_failure_is_non_destructive` / `migration_is_idempotent` / version-guard tests (V2-AT-073, V2-AT-074).
5. The v0.2 typed write path had no request identity, so replay could only be approximated by content hash.

Everything else in sections 4 and 5 was either already satisfied or belongs to WI-03..WI-05. This change closes the five WI-02 gaps and leaves WI-03..WI-05 untouched.

## 6. Post-#125 status (2026-11-30)

The historical findings above describe the implementation audited before
the v0.2 typed-memory convergence in #125 (`48dca0a`). They must not be
interpreted as a description of the current `origin/main` storage schema.

PR #125 has merged the canonical v0.2 typed-memory persistence implementation:

- `typed_memories` stores v0.2 typed-memory records;
- `store_receipts` provides request-identity-based store receipts;
- `engineering_memory_migration_rejects` records auditable migration rejects;
- typed records use the contract-defined logical identity and flat
  `content_hash` preimage;
- `payload.scope` is a sibling of `payload.memory`, as required by contract
  section 9.2.

Consequently, the historical storage gaps concerning typed request identity,
receipt persistence, and the duplicate content-hash uniqueness constraint
must be reassessed against #125 rather than treated as currently open.
The pre-#125 implementation preserved on `audit/wi02-typed-schema-gap`
must not be replayed as an independent storage implementation.

Remaining WI-02 integration work is to connect the stdio Store/Retrieve
protocol paths and typed-request authorization to the canonical storage
implementation. PR #91 (`feat/ma-m1-store-receipts`) is the designated
integration candidate, subject to convergence against `origin/main`.
This addendum does not change the scope of WI-03..WI-05.
