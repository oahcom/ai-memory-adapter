# Session Rotation Protocol v0.1

Status: Implementation specification
Owner: SO Coordinator
Storage authority: MA SQLite rotation tables
Protocol version: 0.1

## 1. Purpose

Session Rotation replaces an overloaded ChatGPT session without losing
the authoritative state of a WorkItem.

The new session must resume from a verified MA StatePack.

Chat history is not a recovery source.

## 2. Authority boundaries

| Data | Authority |
|---|---|
| Repository commits | GitHub |
| Pull request state | GitHub |
| CI evidence | GitHub |
| WorkItem FSM and state_version | SO |
| Session links | SO |
| FrozenSpec | SO governed state |
| OpenFindings | SO governed state |
| Attempt history | SO governed state |
| Durable StatePack | MA |
| Rotation numerical policy | SO |
| ExactAnchor | Existing authorized issuer |

MA cannot create, infer, release, or modify an ExactAnchor.

## 3. Rotation policy

Policy is external JSON.

Required properties:

- schema_version
- policy_id
- version
- context_usage_percent
- tool_calls_per_round
- repeated_fingerprint_occurrences
- output_bytes_per_round
- cooldown_seconds
- max_consecutive_rotations

MA MUST NOT supply numerical defaults.

Missing policy means no rotation.

Invalid policy means no rotation.

## 4. Trigger semantics

| Signal | Comparison |
|---|---|
| context usage | usage percentage >= threshold |
| tool calls | count >= threshold |
| repeated error fingerprint | occurrences >= threshold |
| output bytes | bytes > threshold |
| cooldown | elapsed seconds >= policy value |
| rotation count | count < maximum |

All observations are obtained from SO or a trusted execution observer.

Missing observations are not converted to zero.

A trigger cannot bypass cooldown or maximum rotation count.

Context usage uses Unicode character counts consistent with MA CharBudget.
It does not pretend to be tokenizer token usage.

## 5. StatePack schema

Required fields:

- schema_version
- state_pack_id
- work_item_id
- repo
- pr
- base_sha
- head_sha
- fsm_state_version
- frozen_spec
- open_findings
- open_findings_hash
- attempt_round
- error_fingerprints
- completed_actions
- pending_actions
- anchor_refs
- budgets
- capability_scope
- publication_fence
- policy_ref
- content_hash
- created_at
- supersedes

FrozenSpec is immutable.

OpenFinding uses the contract v0.2 fields:

- finding_id
- severity
- description
- status
- first_discovered_head_sha
- first_discovered_at
- closed_at
- closed_validation_head_sha
- closure_anchor_id
- related_attempt_ids
- related_anchor_ids

Error fingerprints are SHA-256 digests.
Occurrences are retained independently of the logical digest.

Completed actions require idempotency keys.

Pending actions require owner_role and preconditions.

Anchor references may only refer to already issued anchors.

## 6. Canonical hashing

1. Serialize as JSON.
2. Sort object keys.
3. Preserve array order.
4. Remove content_hash and state_pack_id for content hashing.
5. Emit no insignificant whitespace.
6. Encode UTF-8.
7. Calculate SHA-256.
8. Use lowercase hexadecimal.

open_findings_hash is calculated independently over the findings array.

## 7. Storage

Authoritative tables:

- rotation_state_packs
- rotation_state_pack_parts

Unique key:

UNIQUE(work_item_id, idempotency_key)

Pack status:

- pending
- complete

All inserts are performed under BEGIN IMMEDIATE.

A repeated submission with the same key and same hash returns the existing ID.

A repeated submission with the same key and a different hash is rejected.

A pending pack may accept missing parts on retry.

A complete pack is immutable.

## 8. Sharding

Maximum serialized part content: 8192 UTF-8 bytes.

Records are complete JSON values.

Array elements are stored as separately indexed records.

No partial UTF-8 sequences or truncated JSON are permitted.

Each part contains:

- schema_version
- state_pack_id
- part
- total
- content_hash
- records

Recovery requires:

- all part numbers
- consistent total
- consistent content_hash
- no duplicate record keys
- valid reconstructed StatePack
- matching SHA-256

## 9. Fuse

Allowed states:

- armed
- triggered
- released

Allowed reasons:

- max_fix_rounds
- error_fingerprint_repeat
- session_rotate
- owner_override

A session_rotate event MUST identify source_session_id.

MA does not automatically release a fuse.

Release requires an explicit authorized owner event.

Fuse events are append-only.

## 10. Handoff

Maximum prompt size: 2048 UTF-8 bytes.

The prompt contains:

- WorkItem identifier
- repository and PR
- base and head SHA
- StatePack identifier
- StatePack hash
- FrozenSpec reference
- OpenFindings hash
- attempt round
- completed action keys
- pending action keys
- recovery instructions

The prompt MUST NOT contain historical chat transcripts.

An oversized prompt is rejected, never truncated.

## 11. Session replacement

1. Persist and verify StatePack.
2. Generate bounded handoff prompt.
3. Execute chatgpt_send.py --account acctN --new prompt_file.
4. Obtain the actual new session ID from command output.
5. Call session.link for the new session and WorkItem.
6. Verify the active link.
7. Call session.unlink for the old session.
8. Record old session retirement in SO.

The protocol does not assume chatgpt.session.create,
chatgpt.session.send, chatgpt.session.read, or job wait tools.

A failed new-session link does not retire the old session.

A failed unlink does not invalidate the verified StatePack.

## 12. Recovery

A coordinator reopens the same SQLite database and calls
insert_if_absent with the same StatePack.

The operation fills missing parts.

Once all parts are present, the store verifies the complete hash and
changes status to complete.

Only complete packs may be used for handoff.

## 13. Budget preservation

Rotation MUST NOT reset:

- WorkItem
- Hop history
- repair round
- error fingerprint occurrences
- tool-call budget
- execution-action budget
- capability scope
- publication fence
- FSM state_version

The new session receives a newly compiled ContextPack.

## 14. Failure behavior

| Failure | Behavior |
|---|---|
| Missing policy | no trigger |
| Invalid policy | no trigger |
| Missing observation | no trigger for that criterion |
| Invalid StatePack | no write |
| Missing shard | incomplete |
| Hash mismatch | reject |
| Idempotency conflict | reject |
| Concurrent identical writer | return same logical ID |
| New session creation failure | retain old session |
| New session link failure | retain old session |
| Old session unlink failure | keep verified pack and report failure |
| Handoff exceeds 2 KiB | reject |

## 15. Explicit exclusions

- No chat-history compression.
- No MA-selected thresholds.
- No automatic fuse release.
- No automatic PR merge.
- No ExactAnchor inference.
- No memory-stdio contract changes.
- No truncation of state records.
- No WorkItem reset.
