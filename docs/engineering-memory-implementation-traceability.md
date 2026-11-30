# Phase B1 S1 — Contract Traceability and Execution Status

Base: `7a955bdc8d6cd3762e118c3441acc4604a20ef70` (PR #54 merged)
Branch: `feature/ma-b1-s1-v02-engineering-memory`

This document records code/test traceability, not an independent acceptance verdict.

| Contract area | Rust module / function | Stable tests | Status |
|---|---|---|---|
| Seven memory types and common/type-specific field validation | `src/engineering_memory.rs::authorize_and_normalize_record` | `m001_all_seven_memory_schemas_accept_valid_records`, `m002_invalid_initial_status_and_type_specific_values_are_rejected` | Partial |
| Server-derived role and rejection of caller role spoofing | `IdentityProvider`, `authorize_and_normalize_record` | `caller_role_spoof_is_rejected_and_security_claims_are_overwritten` | Interface implemented; stdio provider unavailable |
| Caller security injection / assertion default | `SecurityMetadata::untrusted_default`, `authorize_and_normalize_record` | `caller_role_spoof_is_rejected_and_security_claims_are_overwritten`, `evidence_verifier_unavailable_never_promotes` | Partial |
| Provenance content addressing and digest binding | `provenance_node`, `validate_provenance_graph` | `provenance_id_is_content_addressed_and_digest_checked` | Partial; source receipt trust supplied by host |
| Recursive provenance and confidentiality propagation | `validate_provenance_graph`, `inherit_security` | `taint_union_and_unknown_source_are_monotonic`, `reviewer_context_excludes_coordinator_summaries_with_implementer_ancestry` | Partial; no source-object resolver |
| Evidence trust distinction | `IndependentEvidenceVerifier`, `promote_verified_evidence` | `evidence_verifier_unavailable_never_promotes`, `reviewer_does_not_treat_assertion_anchor_as_verified_evidence` | UNRESOLVED; no independent trust root or verifier receipt |
| WorkItem-scoped persistence and receipts | `SqliteStorage::store_engineering_memory` | `e001_engineering_memory_and_receipt_commit_atomically_and_survive_restart` | Implemented for authenticated library adapter |
| WorkItem-scoped retrieval, filters, ordering, character budget | `SqliteStorage::retrieve_engineering_memory_filtered` | `e002_engineering_retrieval_fails_closed_without_scope_or_capability`, `e004_retrieval_filters_and_character_budget_are_deterministic` | Partial |
| Supersession and state transition | `SqliteStorage::store_engineering_memory`, `validate_status_transition` | `e003_supersession_updates_previous_record_in_same_transaction`, `e005_state_transition_requires_supersession_and_updates_atomically` | Partial |
| Deterministic role-aware context compiler | `compile_context`, `SqliteStorage::compile_engineering_context` | `deterministic_context_digest_for_same_input`, `unknown_provenance_is_excluded_from_governed_context`, `reviewer_context_excludes_coordinator_summaries_with_implementer_ancestry` | Partial |
| Reviewer isolation | `compile_context` | `reviewer_context_excludes_coordinator_summaries_with_implementer_ancestry`, `reviewer_does_not_treat_assertion_anchor_as_verified_evidence` | Partial |
| v0.2 JSONL dispatch / no untrusted identity claims | `src/bin/memory-stdio.rs::handle_v02_fail_closed` | `v02_governed_operations_fail_closed_without_so_identity`, `v02_unknown_operation_is_not_mistaken_for_an_identity_failure` | Fail-closed adapter only |
| v0.1 compatibility | Existing `store` / `retrieve` handlers and JSONL framing | Existing v0.1 test suite; baseline run recorded in execution log | No intentional v0.1 semantic edits; full oracle still required |
| Additive migration, restart and rollback | `initialize_schema`, `migrations/0002_engineering_memory.sql` | `e001_engineering_memory_and_receipt_commit_atomically_and_survive_restart`; existing ignored SQLite rollback tests | Partial; new-migration injected-failure rollback not separately tested |
| PR #49 scheduler/path leases/rebase integrity | `scripts/workitem_scheduler.py` | Existing scheduler tests | Source unchanged |
| PR #54 loop driver and sandbox broker | `src/loop_driver.rs`, `src/sandbox_broker.rs` | `tests/loop_driver_broker.rs` | Source and tests unchanged |

## Explicit unresolved gates

1. The B1 runtime has no authenticated SO principal/capability adapter. The stdio adapter therefore denies the three governed v0.2 operations with `CAPABILITY_DENIED`. The MA-side `IdentityProvider` and authenticated-source interface are present; a production adapter is not.
2. No independently authenticated evidence trust root, signing-key registry, policy verifier, or independent verifier receipt is available. `VERIFIED_EVIDENCE_REF` promotion is disabled. All ordinary records remain `MEMORY_ASSERTION`.
3. The storage/domain API is implemented, but the three governed v0.2 operations are not wired through stdio to an authenticated provider. This is an acceptance blocker, not a passing implementation claim.
4. Provenance/taint inheritance primitives exist, but the recursive source-object resolver and authorized declassification service are not present.
5. Full v0.1 compatibility oracle and the complete required JSONL adversarial matrix must be verified on the final candidate.

## Classification

- Implemented: additive SQLite tables/receipts, server-normalized domain model, JCS provenance node addressing, fail-closed identity port, deterministic compiler core, retrieval filters, supersession path, additive security schema.
- Deferred: SO identity/capability integration, recursive source-object resolver, authorized declassification, independent evidence trust root/signature verification, complete stdio wiring for governed operations.
- Blocked: S1 acceptance / `READY_FOR_L3_REVIEW` until the identity and independent verification trust boundaries are available and the remaining required verification gates pass.
