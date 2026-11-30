# SO–MA Direct Memory Integration Contract

Version: 0.2.0
Protocol version: 0.2
Status: ADDITIVE MINOR EXTENSION
Owner: Session Ops (protocol consumer)
Counterparty: Memory Adapter (protocol provider)
Effective: 2026-11-30

## 1. Purpose

This document extends the frozen v0.1 direct integration contract.

The v0.2 extension adds typed engineering records, role-isolated context
compilation, authoritative repository anchors, deterministic breaker-state
queries, and an append-only state-transition ledger.

The extension does not change the responsibilities or semantics defined
by v0.1.

SO owns:
- WorkItem identity.
- WorkItem lifecycle.
- Session-to-WorkItem association.
- Current WorkItem status.
- Selection of information to store.
- Authorization of SO actors and their assigned roles.

MA owns:
- Memory persistence.
- Typed engineering record persistence.
- WorkItem-scoped filtering.
- Scope enforcement.
- Provenance preservation.
- Role-isolated context compilation.
- Anchor persistence and retrieval.
- Breaker-state calculation.
- State-transition ledger persistence.
- Bounded context rendering.

MA is not a WorkItem management system and does not independently
establish whether a WorkItem exists in SO's authoritative registry.

## 2. Backward compatibility

v0.1 is frozen.

Every v0.2-capable MA implementation MUST preserve v0.1 behavior:

- Existing `store` requests remain accepted.
- Existing `retrieve` requests remain accepted.
- Existing request and response fields retain their v0.1 meanings.
- Existing `MemoryAdapter` and `MemoryEntry` behavior is unchanged.
- Existing `memories` storage remains available.
- Existing provenance handling remains unchanged.
- Existing WorkItem and Session scope enforcement remains unchanged.
- Existing v0.1 error codes retain their meanings.
- Existing JSONL framing remains unchanged.
- Existing v0.1 clients do not need to send actor_role.
- Existing v0.1 clients do not need to understand typed records.

The new `records`, `anchors`, and `transitions` data structures
coexist with `memories`.

There is no implicit migration of v0.1 memories into typed records.
A legacy memory is not automatically an INVARIANT, FINDING, ATTEMPT,
or any other engineering record.

A v0.2 implementation MUST NOT change the meaning of a v0.1 request
according to the version of the executable.

## 3. Architecture

SO invokes MA through the existing local process boundary.

Transport:
JSON Lines over stdin/stdout.

The v0.2 protocol preserves the v0.1 framing:

- One request per process invocation.
- The first complete JSON request line is processed.
- EOF terminates a final non-empty request line.
- Input after the first request line is ignored.
- MA does not wait for stdin EOF after receiving a complete request.
- Exactly one JSON response line is written to stdout.
- stdout contains protocol data only.
- stderr contains diagnostic information only.
- A successfully emitted application response uses process exit code 0.

The stdio executable continues to dispatch through the same request
entry point.

No MCP, Gateway, HTTP service, or network dependency is required.

## 4. Version negotiation

The request envelope accepts:

- `"contract_version": "0.1"`
- `"contract_version": "0.2"`

A v0.2-capable adapter MUST accept both versions.

A request with contract_version "0.1" is processed using the complete
v0.1 contract, without requiring actor_role or any v0.2 fields.

A request with contract_version "0.2" may use:
- store
- retrieve
- record.put
- record.transition
- anchor.set
- anchor.get
- compile_context
- breaker_state

A v0.1 request MUST NOT invoke a v0.2-only operation.

A v0.2 request MAY invoke the legacy store and retrieve operations.
Those operations retain their original payload and response semantics.

Unknown contract versions return UNSUPPORTED_VERSION.

The protocol version is explicit and MUST NOT be inferred from the
MA executable version.

## 5. Common request envelope

Every request has the following structure:

{
  "contract_version": "0.2",
  "request_id": "req_001",
  "operation": "compile_context",
  "payload": {}
}

Fields:

contract_version:
- Required string.
- Exact supported values: "0.1" or "0.2".

request_id:
- Required non-empty string.
- Unique per invocation.
- Correlation identifier only.

operation:
- Required string.

payload:
- Required JSON object.

For v0.2 write operations, payload MUST contain actor_role.

Allowed actor_role values:

- implementer
- reviewer
- coordinator

The role is an asserted protocol input supplied by SO.
MA enforces the declared role's write permissions but does not
authenticate the identity of the caller independently.

SO remains responsible for securely determining actor_role.

## 6. Typed engineering records

### 6.1 Record kinds

The `kind` field MUST be one of:

- INVARIANT
- RULING
- FINDING
- ATTEMPT
- ANTIPATTERN
- ANCHOR
- CHECK_OUTPUT
- NOTE

### 6.2 Record statuses

The `status` field MUST be one of:

- OPEN
- CLOSED
- SUPERSEDED

New records default to OPEN.

### 6.3 Record structure

A persisted engineering record contains:

{
  "record_id": "UUID",
  "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
  "kind": "FINDING",
  "status": "OPEN",
  "content": "The migration can lose an existing index.",
  "content_hash": "sha256-hex",
  "severity": "MAJOR",
  "first_seen_sha": "0123456789abcdef0123456789abcdef01234567",
  "closed_by_sha": null,
  "error_fingerprint": null,
  "session_id": "session-001",
  "provenance": {
    "source_type": "execution_result",
    "source_id": "session-001",
    "captured_at": "2026-11-30T10:00:00Z"
  },
  "created_at": "2026-11-30T10:00:00Z"
}

Required:
- work_item_id
- kind
- content
- provenance

Optional:
- status, default OPEN
- severity, required for FINDING
- first_seen_sha, required for FINDING
- closed_by_sha, nullable
- error_fingerprint, required for ATTEMPT and ANTIPATTERN
- session_id

The following conditional constraints apply:

FINDING:
- severity is required.
- severity is BLOCKER, MAJOR, or MINOR.
- first_seen_sha is required.
- closed_by_sha is nullable.
- Closing a FINDING requires an artifact_sha.

ATTEMPT:
- error_fingerprint is required.

ANTIPATTERN:
- error_fingerprint is required.

Other kinds:
- severity MUST be null.
- first_seen_sha MUST be null.
- closed_by_sha MUST be null.
- error_fingerprint MAY be null.

The content_hash is SHA-256 over the exact UTF-8 bytes of content.
It is generated by MA and cannot be supplied or overridden by SO.

The UNIQUE constraint is:

UNIQUE(work_item_id, kind, content_hash)

A duplicate insertion returns the existing record_id and
`inserted: false`. It MUST NOT create a second record.

Record content is immutable after insertion.

A change to content creates a new record. It does not overwrite
the previous record.

### 6.4 Provenance

Every typed record MUST preserve:

- source_type
- source_id
- captured_at

source_type uses the v0.1 enumeration:

- conversation
- user_instruction
- execution_result
- external_reference

captured_at MUST be a UTC RFC3339 timestamp.

created_at is assigned by MA.

A record's provenance is historical evidence, not an authority override.

All typed records are restricted to their explicit work_item_id.
No global retrieval or fallback is permitted.

## 7. Operation: record.put

Request:

{
  "contract_version": "0.2",
  "request_id": "req_010",
  "operation": "record.put",
  "payload": {
    "actor_role": "implementer",
    "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
    "kind": "ATTEMPT",
    "content": "Ran the migration test; the second opener failed.",
    "error_fingerprint": "sqlite-migration-lock-v1",
    "session_id": "session-001",
    "provenance": {
      "source_type": "execution_result",
      "source_id": "session-001",
      "captured_at": "2026-11-30T10:00:00Z"
    }
  }
}

Required:
- actor_role
- work_item_id
- kind
- content
- provenance

Conditional required fields:
- FINDING: severity, first_seen_sha.
- ATTEMPT: error_fingerprint.
- ANTIPATTERN: error_fingerprint.

Optional:
- session_id
- status

Rules:

- work_item_id MUST pass the v0.1 WorkItem identifier validation.
- content MUST be non-empty.
- provenance MUST pass v0.1 provenance validation.
- MA computes content_hash.
- MA assigns record_id and created_at.
- MA enforces the write-policy matrix in §12.
- MA MUST NOT overwrite an existing record.
- Duplicate insertion is successful idempotency, not an error.

Response:

{
  "contract_version": "0.2",
  "request_id": "req_010",
  "ok": true,
  "result": {
    "record_id": "550e8400-e29b-41d4-a716-446655440000",
    "content_hash": "sha256-hex",
    "inserted": true
  }
}

For an idempotent duplicate:

{
  "contract_version": "0.2",
  "request_id": "req_010",
  "ok": true,
  "result": {
    "record_id": "550e8400-e29b-41d4-a716-446655440000",
    "content_hash": "sha256-hex",
    "inserted": false
  }
}

## 8. Operation: record.transition

This operation appends a state-transition ledger entry and updates
the current status of the target record in one SQLite transaction.

Request:

{
  "contract_version": "0.2",
  "request_id": "req_011",
  "operation": "record.transition",
  "payload": {
    "actor_role": "coordinator",
    "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
    "record_id": "550e8400-e29b-41d4-a716-446655440000",
    "from": "OPEN",
    "to": "CLOSED",
    "artifact_sha": "abcdef0123456789abcdef0123456789abcdef01",
    "provenance": {
      "source_type": "execution_result",
      "source_id": "session-002",
      "captured_at": "2026-11-30T11:00:00Z"
    }
  }
}

Required:
- actor_role
- work_item_id
- record_id
- from
- to
- artifact_sha
- provenance

Legal transitions:

OPEN -> CLOSED
OPEN -> SUPERSEDED
CLOSED -> SUPERSEDED

No other transitions are legal.

In particular:
- CLOSED -> OPEN is illegal.
- SUPERSEDED -> OPEN is illegal.
- SUPERSEDED -> CLOSED is illegal.
- Same-state transitions are illegal.

The supplied `from` MUST match the persisted current status.
A mismatch returns INVALID_TRANSITION.

artifact_sha MUST be a non-empty Git object SHA.
For this contract, accepted lengths are 40 or 64 hexadecimal characters.

Closing a FINDING:
- Requires actor_role coordinator.
- Sets closed_by_sha to artifact_sha.

Closing an ATTEMPT or ANTIPATTERN is not a substitute for
closing a FINDING.

A transition and its ledger insertion MUST commit atomically.

Response:

{
  "contract_version": "0.2",
  "request_id": "req_011",
  "ok": true,
  "result": {
    "record_id": "550e8400-e29b-41d4-a716-446655440000",
    "from": "OPEN",
    "to": "CLOSED",
    "artifact_sha": "abcdef0123456789abcdef0123456789abcdef01",
    "transition_id": "660e8400-e29b-41d4-a716-446655440001"
  }
}

## 9. Authoritative Anchor

The Anchor is the single authoritative repository-state snapshot
for one WorkItem.

It contains:

{
  "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
  "repo": "oahcom/ai-memory-adapter",
  "branch": "main",
  "base_sha": "0123456789abcdef0123456789abcdef01234567",
  "head_sha": "abcdef0123456789abcdef0123456789abcdef01",
  "ci_state": "PASS",
  "fencing_token": 7,
  "updated_at": "2026-11-30T11:00:00Z"
}

ci_state is one of:

- UNKNOWN
- PASS
- FAIL
- RUNNING

The Anchor is stored separately from `records`.

There is at most one current Anchor per work_item_id.

fencing_token is a monotonically increasing integer.

An update MUST provide a fencing_token strictly greater than the
persisted fencing_token.

A stale or equal fencing token is rejected with STALE_FENCING_TOKEN.

### 9.1 Operation: anchor.set

Request:

{
  "contract_version": "0.2",
  "request_id": "req_020",
  "operation": "anchor.set",
  "payload": {
    "actor_role": "coordinator",
    "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
    "repo": "oahcom/ai-memory-adapter",
    "branch": "main",
    "base_sha": "0123456789abcdef0123456789abcdef01234567",
    "head_sha": "abcdef0123456789abcdef0123456789abcdef01",
    "ci_state": "PASS",
    "fencing_token": 7,
    "provenance": {
      "source_type": "execution_result",
      "source_id": "session-002",
      "captured_at": "2026-11-30T11:00:00Z"
    }
  }
}

Required:
- actor_role
- work_item_id
- repo
- branch
- base_sha
- head_sha
- ci_state
- fencing_token
- provenance

Only coordinator may set or replace an Anchor.

The operation is an atomic compare-and-set against fencing_token.

Response:

{
  "contract_version": "0.2",
  "request_id": "req_020",
  "ok": true,
  "result": {
    "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
    "fencing_token": 7,
    "updated": true
  }
}

### 9.2 Operation: anchor.get

Request:

{
  "contract_version": "0.2",
  "request_id": "req_021",
  "operation": "anchor.get",
  "payload": {
    "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000"
  }
}

Response when present:

{
  "contract_version": "0.2",
  "request_id": "req_021",
  "ok": true,
  "result": {
    "anchor": {
      "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
      "repo": "oahcom/ai-memory-adapter",
      "branch": "main",
      "base_sha": "0123456789abcdef0123456789abcdef01234567",
      "head_sha": "abcdef0123456789abcdef0123456789abcdef01",
      "ci_state": "PASS",
      "fencing_token": 7,
      "updated_at": "2026-11-30T11:00:00Z"
    }
  }
}

If no Anchor exists, return:

{
  "contract_version": "0.2",
  "request_id": "req_021",
  "ok": true,
  "result": {
    "anchor": null
  }
}

## 10. Operation: compile_context

Purpose:

Produce a deterministic, bounded, role-isolated engineering context
for one WorkItem.

Request:

{
  "contract_version": "0.2",
  "request_id": "req_030",
  "operation": "compile_context",
  "payload": {
    "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
    "role": "reviewer",
    "budget_chars": 8000,
    "anchor_required": true,
    "query": "sqlite migration locking"
  }
}

Required:
- work_item_id
- role
- budget_chars
- anchor_required

Optional:
- query, default empty string

role is one of:
- implementer
- reviewer
- coordinator

budget_chars MUST be greater than zero.

Budget is measured by Unicode scalar values (`str.chars().count()`).

The compiler MUST:
- Restrict every query to the explicit work_item_id.
- Fail closed if any returned record violates that scope.
- Apply role isolation before rendering.
- Use deterministic ordering.
- Use deterministic serialization for digest generation.
- Include or omit whole entries only.
- Never truncate entry content.
- Return entries_included and entries_omitted.

### 10.1 Reviewer isolation

The reviewer view MUST include only:

- INVARIANT
- FINDING
- ANCHOR
- CHECK_OUTPUT

The reviewer view MUST NOT expose:

- ATTEMPT
- NOTE
- RULING
- ANTIPATTERN

The exclusion applies to both entry bodies and any metadata that
could reveal excluded content.

The implementation MUST enforce this restriction in the storage
selection and compiler layers.

This is a data-layer independence boundary, not a prompt instruction.

### 10.2 Implementer and coordinator views

Implementer view may include:

- INVARIANT
- RULING
- FINDING
- ATTEMPT
- ANTIPATTERN
- ANCHOR
- CHECK_OUTPUT
- NOTE

Coordinator view may include all eight record kinds.

### 10.3 Deterministic ordering

The compiler uses fixed sections in this order:

1. INVARIANT
2. RULING
3. FINDING
4. ANTIPATTERN
5. ANCHOR
6. CHECK_OUTPUT
7. NOTE
8. ATTEMPT

Within sections:

INVARIANT:
- created_at ascending
- record_id ascending

RULING:
- created_at ascending
- record_id ascending

FINDING:
- OPEN before CLOSED before SUPERSEDED
- BLOCKER before MAJOR before MINOR
- first_seen time (created_at) ascending
- record_id ascending

ANTIPATTERN:
- created_at descending
- record_id ascending

ANCHOR:
- Current Anchor only.
- No historical Anchor record is substituted.

CHECK_OUTPUT:
- created_at descending
- record_id ascending

NOTE:
- Descending lexical relevance score against query.
- Ties are broken by record_id ascending.
- An empty query assigns score zero to all NOTE records.

ATTEMPT:
- created_at descending
- record_id ascending

Reviewer isolation overrides this ordering by excluding
all disallowed kinds before sorting.

### 10.4 Lexical relevance

The compiler uses deterministic lexical scoring.

Normalization:
- Unicode lowercase.
- Split on non-alphanumeric Unicode characters.
- Discard empty tokens.

Score:
- Number of distinct query tokens occurring in the content,
  divided by the number of distinct query tokens.
- Empty query produces score zero.

No embeddings, remote service, or nondeterministic ranking is used.

### 10.5 Budget semantics

The budget counts Unicode scalar values in the complete rendered
entry, including its section header contribution and the newline
separator where applicable.

Entries are considered in the deterministic order above.

If an entry does not fit in the remaining budget:
- Omit the entire entry.
- Do not truncate its content.
- Continue considering subsequent entries.

entries_included counts included entries.

entries_omitted counts eligible entries omitted because of budget.

Entries excluded by role policy are not counted as budget omissions.

The compiler output envelope and digest metadata are not charged
against budget_chars.

### 10.6 Output shape

{
  "contract_version": "0.2",
  "request_id": "req_030",
  "ok": true,
  "result": {
    "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
    "role": "reviewer",
    "context": "## INVARIANT\n...\n\n## FINDING\n...",
    "bundle_digest": "sha256-hex",
    "entries_included": 4,
    "entries_omitted": 2,
    "chars_used": 7200,
    "anchor": {
      "repo": "oahcom/ai-memory-adapter",
      "branch": "main",
      "base_sha": "0123456789abcdef0123456789abcdef01234567",
      "head_sha": "abcdef0123456789abcdef0123456789abcdef01",
      "ci_state": "PASS",
      "fencing_token": 7
    },
    "included_record_ids": [
      "record-1",
      "record-2"
    ],
    "omitted_record_ids": [
      "record-3"
    ]
  }
}

### 10.7 Digest

bundle_digest is:

SHA-256(canonical_json(bundle))

The digest input is the JSON object containing:

- work_item_id
- role
- context
- included_record_ids
- omitted_record_ids
- anchor

The digest object does not contain bundle_digest itself.

canonical_json requirements:

- UTF-8.
- No insignificant whitespace.
- Object keys sorted lexicographically.
- Arrays retain their order.
- Strings use JSON escaping.
- Numbers use canonical JSON number formatting.
- No NaN or Infinity.
- Null is serialized as null.

The same persisted data and the same request parameters MUST
produce the same digest.

created_at values are persisted record data and are not regenerated
during compilation.

## 11. Operation: breaker_state

Request:

{
  "contract_version": "0.2",
  "request_id": "req_040",
  "operation": "breaker_state",
  "payload": {
    "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000"
  }
}

This is a read-only operation.

Response:

{
  "contract_version": "0.2",
  "request_id": "req_040",
  "ok": true,
  "result": {
    "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
    "fix_rounds": 5,
    "open_blocker": 1,
    "open_major": 2,
    "fingerprint_repeats": 1
  }
}

Definitions:

fix_rounds:
- Number of persisted ATTEMPT records for this WorkItem.
- Idempotent duplicate insertions do not increment this value.

open_blocker:
- Number of OPEN FINDING records with severity BLOCKER.

open_major:
- Number of OPEN FINDING records with severity MAJOR.

fingerprint_repeats:
- Number of distinct non-null error_fingerprint values occurring
  at least twice across ATTEMPT and ANTIPATTERN records in the
  WorkItem.
- Each fingerprint contributes at most one to this count.

The result is derived from persisted records, not conversation history.

An empty WorkItem result returns zero for all counters.

## 12. Write-policy matrix

MA enforces authorization on every v0.2 write operation.

Role authorization:

implementer:
- May create ATTEMPT.
- May create ANTIPATTERN.
- May create CHECK_OUTPUT.
- May create NOTE.
- May create FINDING.
- May not create RULING.
- May not create INVARIANT.
- May not set ANCHOR.
- May not transition a FINDING to CLOSED.
- May not modify an existing record.

reviewer:
- May create FINDING.
- May create CHECK_OUTPUT.
- May not create ATTEMPT.
- May not create ANTIPATTERN.
- May not create NOTE.
- May not create RULING.
- May not create INVARIANT.
- May not set ANCHOR.
- May not transition a FINDING.
- May not modify an existing record.

coordinator:
- May create all record kinds.
- May set ANCHOR.
- May perform legal record transitions.
- May create RULING, but cannot subsequently modify its content
  or status.

No role may update or overwrite existing record content.

Unauthorized operations return POLICY_DENIED.

This policy is enforced by MA regardless of instructions in
the calling prompt.

## 13. Scope enforcement

Every v0.2 record operation MUST include work_item_id.

Every Anchor operation MUST include work_item_id.

Every compiler operation MUST include work_item_id.

Every breaker-state operation MUST include work_item_id.

MA MUST NOT:
- Query all WorkItems when scope is missing.
- Infer WorkItem identity from session_id.
- Use an Anchor belonging to another WorkItem.
- Return records belonging to another WorkItem.
- Fall back to legacy memories when typed records are absent.
- Treat missing Anchor data as valid repository state.

A scope violation fails closed.

v0.1 provenance and scope guarantees continue to apply unchanged.

## 14. Error response

The v0.1 error envelope remains unchanged:

{
  "contract_version": "0.2",
  "request_id": "req_030",
  "ok": false,
  "error": {
    "code": "ANCHOR_MISSING",
    "message": "An authoritative WorkItem Anchor is required.",
    "retryable": false
  }
}

Existing v0.1 error codes remain valid.

New v0.2 error codes:

INVALID_RECORD:
Missing, malformed, or conditionally invalid typed record data.

INVALID_ROLE:
Unknown role value.

POLICY_DENIED:
The actor role is not authorized for the requested write.

INVALID_TRANSITION:
The requested state transition is illegal or its `from` state
does not match persisted state.

ANCHOR_MISSING:
A required WorkItem Anchor does not exist.

STALE_FENCING_TOKEN:
The supplied fencing token is not strictly greater than the
current persisted fencing token.

INVALID_ANCHOR:
Anchor fields, Git SHAs, repository, branch, or CI state are invalid.

DIGEST_ERROR:
Canonical serialization or SHA-256 digest generation failed.

INVALID_BUDGET:
budget_chars is zero or invalid.

All validation and policy errors are non-retryable.

A transient SQLite lock or storage failure may be retryable only
when the actual underlying condition justifies retry.

A duplicate idempotent record insertion is not an error.

## 15. Failure degradation

SO remains independently usable when MA is unavailable.

A compile_context failure MUST NOT produce fabricated context.

ANCHOR_MISSING MUST NOT cause fallback to:
- chat history,
- legacy memories,
- a previous Session's guessed repository state,
- a default branch or commit.

A breaker_state storage failure MUST NOT be interpreted as
zero counters.

A failed record.transition MUST leave both the current record
status and transition ledger unchanged.

An uncertain write result MUST NOT be reported as successful
without a confirmed response.

## 16. Idempotency

record.put idempotency is enforced by:

UNIQUE(work_item_id, kind, content_hash)

The same WorkItem, kind, and exact content produce one record.

Different content produces a different record.

error_fingerprint is a semantic recurrence indicator and is
not an idempotency key.

request_id remains a correlation identifier only.

Anchor updates use fencing_token compare-and-set semantics.

Transitions are transactional and MUST validate the persisted
current state before updating.

## 17. Out-of-scope operations

v0.2 does not provide:

- WorkItem creation or lifecycle ownership.
- Remote memory services.
- Global engineering-memory search.
- Embedding-based compiler ranking.
- Automatic inference of repository state.
- Automatic promotion of NOTE to INVARIANT.
- Automatic closure of FINDING.
- Destructive deletion of records.
- Modification of historical record content.
- Cross-WorkItem record sharing.
- Authentication independent of the SO process boundary.

## 18. Versioning rules

v0.2 is an additive MINOR version bump.

It adds optional protocol capabilities without changing the
required v0.1 envelope or the semantics of v0.1 operations.

Future changes that alter required fields, scope guarantees,
framing, or existing operation semantics incompatibly require
a MAJOR version bump.

An implementation MUST reject unsupported contract versions.

## 19. Acceptance tests

MA acceptance:

1. v0.1 store works on a v0.2-capable adapter.
2. v0.1 retrieve works on a v0.2-capable adapter.
3. Legacy MemoryEntry serialization remains compatible.
4. Typed records validate all kinds and conditional fields.
5. Duplicate record.put is idempotent.
6. Cross-WorkItem typed-record isolation is enforced.
7. Reviewer cannot read ATTEMPT or NOTE bodies.
8. Reviewer cannot read ANTIPATTERN or RULING bodies.
9. Implementer cannot close a FINDING.
10. Nobody can modify an existing RULING.
11. Coordinator can perform legal transitions.
12. Illegal transitions return INVALID_TRANSITION.
13. Failed transitions do not partially update the ledger.
14. Anchor fencing token is strictly monotonic.
15. Required missing Anchor returns ANCHOR_MISSING.
16. Compiler ordering is deterministic.
17. Compiler digest is deterministic.
18. Compiler budget counts Unicode scalar values.
19. Compiler never truncates entries.
20. Breaker counters match persisted records.
21. Repeated fingerprints are counted deterministically.
22. Policy denial is enforced by MA.
23. Scope violations fail closed.
24. JSONL framing remains one request and one response.
25. stdout contains protocol data only.
26. No MCP or Gateway is required.
27. SQLite operation succeeds without Qdrant.

## 20. Change control

This document is the MA-side v0.2 contract.

The corresponding SO-side contract mirror MUST be updated to
the same semantic content and protocol version before SO adopts
v0.2 operations.

This design does not authorize or perform any modification to SO.

The change requires:
- MA contract update.
- SO contract mirror update.
- Matching protocol version.
- Cross-repository compatibility tests.
- Recorded decision in the appropriate SO and MA change records.

No unilateral contract drift is permitted.
