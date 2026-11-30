# SO–MA Engineering Memory Integration Contract

Version: 0.2.0
Protocol version: 0.2
Status: PROPOSED — NOT FROZEN
Owner: Session Ops (protocol consumer)
Counterparty: Memory Adapter (protocol provider)
Effective: Pending bilateral approval
Supersedes: None until bilateral activation

## 1. Purpose

This document specifies the proposed transition of Memory Adapter (MA)
from a text-memory service into a typed engineering working-memory kernel.

The contract introduces:

- Invariant records.
- Ruling records.
- OpenFinding records.
- AttemptRecord records.
- AntiPattern records.
- ExactAnchor records.
- Role-isolated context compilation.
- Persistent business-key idempotency.
- Monotonic evidence and decision state.

MA remains a memory and evidence service. It does not become the
authoritative WorkItem lifecycle manager, source-control authority,
CI authority, or decision-maker.

SO owns:

- WorkItem identity and lifecycle.
- Session-to-WorkItem association.
- Current WorkItem status.
- Selection and authorization of information submitted to MA.
- The authority to request a role-specific operation through a
  trusted execution boundary.

MA owns:

- Typed record validation and persistence.
- Record identity and deduplication.
- WorkItem scope enforcement.
- Record visibility enforcement.
- Evidence provenance preservation.
- Exact-anchor comparison.
- Monotonic record transitions.
- Deterministic role-view compilation.
- Character-budget enforcement.

The contract does not require HTTP, a remote Gateway, MCP, or a
third-party Python package. JSON Lines remains the preferred local
process transport.

This version is PROPOSED. It must not be treated as an activated
SO–MA bilateral contract until the change-control requirements in
§21 are satisfied.

## 2. Compatibility and protocol selection

The implementation accepts exactly:

- `"0.1"`
- `"0.2"`

The implementation MUST reject every other protocol version.

A `"0.1"` request MUST retain the exact v0.1 operation semantics,
validation behavior, response field semantics, scope rules, and
resource limits.

A `"0.2"` request MAY use the new typed operations.

The following operations are defined:

| Version | Operation | Meaning |
|---|---|---|
| 0.1 | store | Legacy text-memory store |
| 0.1 | retrieve | Legacy text-memory retrieval |
| 0.2 | store | Legacy text-memory store, unchanged |
| 0.2 | retrieve | Legacy text-memory retrieval, unchanged |
| 0.2 | store_typed | Persist one typed engineering record |
| 0.2 | retrieve_typed | Retrieve typed engineering records |
| 0.2 | compile_view | Compile an authorized role-specific context |

A v0.1 request MUST NOT invoke a v0.2 operation.

A v0.2 request MUST NOT change the semantics of the legacy store
or retrieve operations.

The response contract_version MUST echo the recognized request
version. An unsupported version error uses the implementation
contract version `"0.2"`.

The executable version MUST NOT be used to infer the protocol
version.

Unknown operations MUST be rejected with INVALID_OPERATION.

## 3. Protocol framing and resource limits

The v0.1 framing contract remains unchanged:

- UTF-8 JSON Lines.
- One request per process invocation.
- Only the first complete request line is processed.
- A final non-empty line terminated by EOF is accepted.
- The process MUST NOT wait for EOF after a complete request line.
- Input after the first request line MUST NOT be processed.
- Exactly one JSON response line is written to stdout.
- stdout contains protocol data only.
- stderr contains diagnostic information only.
- No interactive prompts.
- No build output on stdout.

The following limits apply to both protocol versions:

| Resource | Maximum |
|---|---:|
| Request frame | 65,536 bytes |
| Content | 8,192 UTF-8 bytes |
| Query | 8,192 UTF-8 bytes |
| Metadata properties | 128 |
| Result limit | 50 |
| Response frame | 65,536 bytes |
| Request ID | 128 UTF-8 bytes |
| JSON nesting depth | 64 |

Typed records MUST additionally enforce per-field limits before
persistence. Implementations MUST NOT use an unbounded JSON value,
unbounded collection, or unbounded log field to bypass these limits.

A typed record's complete serialized representation MUST fit within
the request and response frame limits.

The limits are byte limits unless explicitly defined as character
limits. Context budgets use Unicode scalar values, not UTF-8 bytes.

## 4. Identifier and scope rules

The following identifiers are not interchangeable:

- session_id: identifies one Session.
- work_item_id: identifies one WorkItem.
- memory_id: identifies one stored memory record.
- request_id: identifies one protocol invocation.
- idempotency_key: identifies one logical typed-write operation.
- record_id: identifies one typed engineering record.
- repo: identifies one repository using its canonical owner/name form.

SO remains the only authority that creates WorkItem IDs.

The canonical WorkItem format is:

wi_<UUIDv4>

MA MUST NOT generate, infer, or silently repair a WorkItem ID.

Every typed record MUST have an explicit WorkItem scope.

Global typed-memory retrieval is forbidden.

A typed retrieval MUST specify exactly one WorkItem.

A Session filter MAY narrow the WorkItem scope but MUST NOT replace
the WorkItem scope.

Any returned record outside the requested WorkItem MUST cause
SCOPE_VIOLATION and MUST fail closed.

## 5. Typed record envelope

Every typed record has the following logical envelope:

- record_id
- work_item_id
- record_type
- schema_version
- idempotency_key
- content
- created_at
- created_by_role
- visibility
- exact_anchor
- evidence_refs
- state

The JSON representation MUST use stable field names and explicit
enum values.

`record_type` is one of:

- invariant
- ruling
- open_finding
- attempt
- anti_pattern

Unknown record types MUST be rejected.

`schema_version` is independent of `contract_version`.

Unknown required schema versions MUST be rejected. Optional
extensions MUST NOT weaken scope, authority, visibility, or
validation requirements.

Records are append-only except for explicitly defined monotonic
state transitions.

Records are append-only except for explicitly defined monotonic
state transitions.

### 5.1 `store_typed` request and response

Request envelope: `contract_version="0.2"`, `request_id` (required UUID
string, 1..128 UTF-8 bytes), `operation="store_typed"`, and `payload`.
Payload fields: `work_item_id` (required string, 1..128 bytes),
`idempotency_key` (required string, 1..256 bytes), `content` (required
`RecordContent` tagged object), `created_at` (required RFC3339 timestamp),
`visibility` (required enum), `exact_anchor` (required `ExactAnchor`), and
`evidence_refs` (required array of at most 100 non-empty strings, each at most
2,048 bytes). `created_by_role` is assigned from the trusted process role;
`role` and `created_by_role` in the request payload are forbidden.
The serialized typed record MUST fit the 65,536-byte request/response frame.
The v0.2 typed payload object is additionally capped at 60,000 bytes.

Success response: `contract_version`, `request_id`, `ok=true`, and
`result={record: TypedRecord, deduplicated: boolean}`. A replay with the same
business key and canonical payload returns the original record with
`deduplicated=true`; a different canonical payload returns
`IDEMPOTENCY_CONFLICT`.

### 5.2 `retrieve_typed` request and response

Request payload: `work_item_id` (required, 1..128 bytes), `record_id`
(optional, 1..128 bytes), `record_type` (optional enum), `limit` (optional
integer, default 50, range 1..500), and `include_superseded` (optional
boolean, default false). JSON `role` is forbidden. The trusted process role
is applied by storage before record content is materialized.

Success response: `result={records: TypedRecord[], records_included: integer}`.
With `include_superseded=false`, only `state=active` records are returned.
With `include_superseded=true`, active, superseded, closed, and invalidated
records are returned as historical evidence, subject to the same WorkItem and
visibility filters. `record_id` narrows to one record; if supplied together
with `record_type`, both filters apply.

### 5.3 `compile_view` request and response

Request payload: `work_item_id` (required, 1..128 bytes), `limit` (optional
integer, default 100, range 1..500), `max_chars` (optional integer, default
8,000, range 1..100,000), `include_superseded` (optional boolean, default
false), and `current_anchor` (optional `ExactAnchor`). JSON `role` is forbidden.
The role is obtained only from `MA_SESSION_ROLE` in the process environment.

Success response: `result={role_view, text, records_included, entries_omitted,
chars_used}`. `role_view` is the trusted role enum. The output is deterministic
for identical authorized inputs and persisted records.

### 5.4 Priority derivation and stable ordering

Priority is derived; there is no writable priority field. Lower numbers sort
first. Within equal priority, order by `created_at` ascending, then `record_id`
ascending.

| Priority | Record condition |
|---:|---|
| 0 | Active Critical Invariant |
| 1 | Active Blocking Invariant |
| 2 | OpenFinding with status `open` |
| 3 | Ruling |
| 4 | Attempt |
| 5 | AntiPattern |
| 6 | Advisory or non-active Invariant |

Active Critical/Blocking Invariants and OpenFindings are mandatory records.
Other eligible records are optional. Mandatory records are budgeted first; if
they cannot all fit, compilation fails with `BUDGET_INSUFFICIENT`. Optional
records that do not fit are omitted whole, in deterministic priority order.
`entries_omitted` counts only eligible optional records omitted for budget;
records excluded by visibility, WorkItem scope, state, or anchor policy do not
contribute to that count. Character accounting uses Unicode scalar values.

### 5.5 OpenFinding canonical idempotency key

The key is `of:v1:` followed by lowercase hexadecimal SHA-256 of the UTF-8
JSON serialization of the four-element tuple
`(work_item_id, repository, first_seen_sha, fingerprint)` in that exact order.
The implementation MUST validate the supplied key against this derivation
before persistence. `first_seen_sha` is immutable across duplicate reports.
The existing unique constraint on `(work_item_id, record_type, idempotency_key)`
is the concurrency serialization point; concurrent identical writes converge
to one stored row. Same key with a different canonical payload is a conflict.

### 5.6 Role source and trust boundary

`MA_SESSION_ROLE` accepts exactly `owner`, `implementer`, or
`independent_reviewer`. Missing or unknown values fail closed with
`AUTHORIZATION_DENIED`. The JSON request MUST NOT set or override the role.
The environment variable is trusted only as process-launch configuration:
if the same OS user can modify the environment and launch the process, this
mechanism does not authenticate that user or defend against that user changing
the role. Deployments requiring mutually distrustful same-host principals MUST
use separate OS identities and enforced filesystem/process permissions or an
equivalent broker boundary.

A correction MUST create a new record linked to the prior record.
A correction MUST NOT silently rewrite historical evidence.

## 6. Invariant

An Invariant expresses a condition that MUST remain true for a
defined scope.

Required fields:

- invariant_id
- statement
- scope
- severity
- status
- evidence_refs
- exact_anchor
- created_at
- created_by_role

`scope` identifies the repositories, WorkItems, paths, components,
or operations to which the invariant applies.

`severity` is one of:

- blocking
- critical
- advisory

`status` is one of:

- active
- superseded

An active blocking or critical invariant is non-discardable.

If a proposed operation violates an applicable active blocking
or critical invariant, the operation MUST fail closed.

MA MUST NOT silently downgrade an invariant because a later
record disagrees with it.

An invariant may be superseded only by a new explicit ruling
that identifies the prior invariant and provides supporting
evidence.

The prior invariant remains historically retrievable.

A superseded invariant MUST NOT be presented as an active current
invariant.

An invariant violation MUST be represented as an explicit
validation failure. It MUST NOT be converted into a low retrieval
score or silently omitted.

## 7. Ruling

A Ruling is an authoritative decision record. It is distinct from
an Invariant.

A ruling MUST contain:

- ruling_id
- decision
- rationale
- decision_scope
- ruling_role
- ruled_at
- evidence_refs
- exact_anchor
- supersedes, if applicable

`ruling_role` MUST identify the authority role that made the
decision.

The minimum role set is:

- Owner
- IndependentReviewer

A ruling MUST identify the exact evidence used to reach the
decision. A free-form assertion without evidence references is
not a complete ruling.

A ruling MUST have an explicit applicability scope.

A ruling is immutable after creation.

A later decision MUST create a new ruling and explicitly reference
the prior ruling when it supersedes or narrows that ruling.

A later attempt, implementation note, or ordinary memory MUST NOT
silently reverse a ruling.

A ruling is not automatically an invariant. An invariant requires
an explicit invariant record or an explicit ruling that creates,
supersedes, or retires an invariant.

## 8. OpenFinding

An OpenFinding represents an unresolved defect, discrepancy,
failed acceptance condition, or unverified risk.

Required fields:

- finding_id
- work_item_id
- repository
- fingerprint
- summary
- first_seen_sha
- first_seen_at
- discovered_by_role
- evidence_refs
- exact_anchor
- status

`first_seen_sha` MUST identify the exact repository commit at which
the finding was first observed.

A finding MUST NOT be accepted without both:

- canonical repository identity;
- a full commit SHA.

The first-seen identity is immutable.

The deduplication key is:

(work_item_id, repository, first_seen_sha, fingerprint)

Repeated reports with the same key MUST resolve to the existing
finding_id.

Repeated reports MUST NOT reset first_seen_at, replace the
original evidence, or create a second active finding.

Additional observations MAY be appended as evidence events.

A finding status is one of:

- open
- closed
- superseded

An open finding is non-discardable in a role view when its scope
matches the requested WorkItem and repository.

### 8.1 Closing a finding

Closing requires:

- closed_at;
- closed_by_role;
- close_verification_sha;
- close_evidence_refs;
- an explicit closure result.

`close_verification_sha` MUST identify the exact commit on which
the closure was verified.

The closing role MUST be independent of the discovering role.

An Implementer MUST NOT close a finding discovered by that same
Implementer principal or role identity.

The IndependentReviewer role MAY close an Implementer-discovered
finding only after verifying the closure evidence.

The discovering identity and closing identity MUST be retained.

A close operation without a valid verification SHA or evidence
reference MUST fail.

A closed finding MUST NOT be reopened by an ordinary update.

If the defect reappears, a new finding MUST be created with a new
first-seen SHA or a distinct fingerprint.

A closed finding remains retrievable as historical evidence.

## 9. AttemptRecord

An AttemptRecord records one concrete execution or engineering
attempt.

Required fields:

- attempt_id
- work_item_id
- action
- command
- result
- error_fingerprint
- started_at
- completed_at
- actor_role
- exact_anchor
- evidence_refs

`action` identifies the intended operation.

`command` records the executed command or a stable command
representation.

`result` is one of:

- succeeded
- failed
- blocked
- timed_out
- cancelled

A failed attempt SHOULD include an error fingerprint.

A successful attempt MUST NOT claim that an invariant or finding
has been closed unless the corresponding authoritative transition
was separately committed.

AttemptRecords are immutable.

Repeated attempts MUST remain separately observable, even if
their error fingerprints are identical.

## 10. Error fingerprint normalization

The error fingerprint is a stable grouping key, not a substitute
for raw evidence.

Normalization version 1 MUST apply the following rules in order:

1. Convert CRLF and CR line endings to LF.
2. Remove ANSI terminal escape sequences.
3. Remove timestamps in recognized ISO-8601/RFC3339 log positions.
4. Remove volatile runner, process, temporary-directory, and
   generated request identifiers only when they match documented
   normalization patterns.
5. Replace absolute workspace prefixes with `$WORKSPACE`.
6. Replace line-number-only location suffixes with a stable
   location marker while preserving file paths and error codes.
7. Trim leading and trailing whitespace on each line.
8. Collapse consecutive blank lines into one blank line.
9. Preserve error codes, assertion names, stable file paths,
   exception classes, and meaningful diagnostic text.
10. Encode the normalized text as UTF-8.

The normalized text MUST be versioned.

The logical fingerprint input is:

normalization_version || LF || normalized_text

The persisted fingerprint MUST identify the normalization
version and a deterministic digest of that input.

The digest implementation MUST be explicitly specified and
identical across implementations. A process-local hash function,
randomized hash map hasher, or platform-dependent hash MUST NOT
be used.

If the implementation cannot confidently normalize a log, it
MUST preserve the raw evidence and use a conservative fingerprint.
It MUST NOT erase meaningful diagnostic distinctions.

Two logs that differ only in normalized volatile fields MUST
produce the same fingerprint.

Logs with different stable error causes MUST produce different
fingerprints.

## 11. Failure streaks and circuit-breaker recommendations

Failure streaks are grouped by:

(work_item_id, repository, action_class, error_fingerprint)

Only consecutive failed or timed-out attempts in the same group
increase the streak.

A successful attempt in the same group resets the current streak.

An unrelated action or error fingerprint MUST NOT increment the
streak.

The recommended default thresholds are:

| Consecutive failures | Recommendation |
|---|---|
| 1 | Record evidence |
| 2 | Require explicit next-step review |
| 3 | Recommend circuit breaker |
| 5 | Recommend stopping automatic retries |

These thresholds are recommendations, not WorkItem lifecycle
transitions.

MA MUST NOT autonomously stop SO or mutate a WorkItem state.

A circuit-breaker recommendation MUST identify the fingerprint,
count, affected scope, and supporting AttemptRecord IDs.

## 12. AntiPattern

An AntiPattern is a reusable negative engineering lesson derived
from repeated failures.

Required fields:

- anti_pattern_id
- work_item_id or explicitly authorized shared scope
- title
- description
- error_fingerprint
- supporting_attempt_ids
- applicability
- created_at
- created_by_role
- status
- invalidation_reason, when invalidated

An AntiPattern MUST reference supporting AttemptRecords.

An AntiPattern MUST NOT be created solely from an unsupported
opinion.

Its status is one of:

- active
- invalidated
- superseded

An active AntiPattern is retrievable by applicable scope and
fingerprint.

Invalidation MUST be explicit and evidence-backed.

Invalidation MUST NOT delete the historical record.

A new implementation or environment may invalidate an AntiPattern
only when evidence demonstrates that its applicability has
changed.

An AntiPattern MUST NOT be treated as a universal prohibition
outside its declared applicability.

## 13. ExactAnchor

Every authoritative or execution-related typed record MUST carry
an ExactAnchor:

{
  "repo": "owner/repository",
  "pr": 123,
  "base_sha": "<full commit SHA>",
  "head_sha": "<full commit SHA>",
  "ci_state": "success"
}

`pr` MAY be null only when the record is not associated with a PR.

`ci_state` is one of:

- success
- failure
- pending
- cancelled
- unknown

The repository identity and commit SHAs MUST be validated.

An ExactAnchor is immutable.

The anchor is the root of traceability for typed engineering
memory. Evidence references MUST be resolvable against the
declared repository and commit context.

### 13.1 Current-anchor comparison

The caller supplies the current anchor obtained from the
authoritative source.

An anchor matches only when all applicable fields match:

- repo
- pr
- base_sha
- head_sha
- ci_state

No partial or fuzzy match is permitted.

If an anchor does not match, the record MUST be classified as
historical evidence.

Historical evidence MUST NOT be presented as a current fact,
current CI result, current PR state, or current source-code state.

A historical record MAY be included in context only when it is
explicitly labelled as historical and the role-view policy allows
it.

Missing current-anchor information MUST NOT be interpreted as a
match.

## 14. Role views and hard isolation

The minimum supported views are:

- Implementer
- IndependentReviewer

A role view is an authorized projection over typed records. It is
not a client-selected filter.

The compiler MUST receive an internally established principal.
A caller MUST NOT obtain additional access by setting a `role`
field in JSON.

### 14.1 Implementer view

The Implementer view MAY contain:

- active applicable Invariants;
- applicable Owner Rulings;
- open OpenFindings;
- historical OpenFindings explicitly labelled historical;
- relevant AttemptRecords;
- active applicable AntiPatterns;
- public execution evidence.

The Implementer view MUST NOT contain:

- IndependentReviewer private judgments;
- reviewer-only deliberation;
- private reviewer annotations;
- unverified private reviewer hypotheses;
- records explicitly restricted to Owner or reviewer principals.

### 14.2 IndependentReviewer view

The IndependentReviewer view MAY contain:

- active applicable Invariants;
- applicable authoritative Rulings;
- open OpenFindings;
- closure evidence;
- AttemptRecords;
- active applicable AntiPatterns;
- public implementation evidence.

The IndependentReviewer view MUST NOT contain:

- Implementer private reasoning;
- private implementation hypotheses;
- unpublished Implementer deliberation;
- records explicitly restricted to Implementer principals.

The reviewer MUST be able to inspect implementation evidence,
commands, execution results, and source anchors. These are evidence,
not private reasoning.

### 14.3 Storage-time enforcement

Visibility MUST be enforced before record content is returned.

Compiler-only filtering is insufficient.

Legacy `retrieve` MUST query only the legacy `memories` table.
It MUST never query `engineering_memories`.

Typed retrieval MUST enforce WorkItem scope and visibility in
the storage query or in an equivalent fail-closed authorization
boundary before materializing private content.

A typed record MUST NOT become public merely because a caller
requests a different role view.

The authorization principal MUST be established by a trusted
process boundary. For the stdio implementation, `MA_SESSION_ROLE` is
read from the process environment and accepts only `owner`, `implementer`, or
`independent_reviewer`; JSON role fields are never authoritative.
This environment-variable mechanism is only as trustworthy as the
process launcher: if the same OS user can change the environment and
launch the process, the boundary does not protect against that user.
A JSON role field, request_id, session_id, or WorkItem ID is not an
authentication credential.

A deployment that gives Implementer and Reviewer processes the
same unrestricted SQLite file access MUST NOT claim isolation
against a malicious process with direct database access.

Where mutually distrustful principals share a host, the trusted
broker MUST provide separate OS identities, filesystem ACLs,
capability-gated storage access, or an equivalent enforced
boundary.

### 14.4 Fail-closed behavior

Missing principal, unknown role, invalid capability, ambiguous
visibility, or scope mismatch MUST fail closed.

The compiler MUST NOT silently fall back to a less restrictive
view.

## 15. Deterministic context compilation

The logical API is:

compile_role_view(
    work_item_id,
    principal,
    role,
    current_anchor,
    query,
    budget
) -> ContextResult

`principal` is an authenticated internal authorization context.
It is not deserialized from an untrusted request payload.

The compiler MUST be deterministic:

- same authorized input records;
- same principal and role;
- same current anchor;
- same query;
- same budget;
- same compiler version;

MUST produce byte-identical output.

The compiler MUST NOT use wall-clock time, random identifiers,
unordered iteration, nondeterministic database ordering, or
external model output to decide record order or rendering.

### 15.1 Stable ordering

Records MUST be ordered by:

1. Non-discardable active records first.
2. Explicit priority rank, descending.
3. Record type rank, ascending.
4. created_at, ascending.
5. record_id, lexicographically ascending.

The record type rank is:

1. invariant
2. ruling
3. open_finding
4. anti_pattern
5. attempt

Ties MUST be resolved by the subsequent keys.

The rendered record header MUST contain the record ID, type,
scope, anchor classification, and provenance reference.

Untrusted content MUST use the same structural escaping guarantees
as the existing context injector.

A record's content MUST NOT be allowed to forge another record
header, inject a physical record, or alter compiler metadata.

## 16. Budget and truncation

Context budgets are measured in Unicode scalar values.

The compiler MUST reuse the existing CharBudget admission
semantics.

Each record is admitted whole or omitted whole.

Content MUST NOT be truncated to fit.

The priority order is:

1. Active blocking or critical Invariants.
2. Open applicable OpenFindings.
3. Applicable authoritative Rulings.
4. Active applicable AntiPatterns.
5. Relevant AttemptRecords.
6. Historical evidence.

The following are non-discardable:

- active blocking or critical Invariants;
- open applicable OpenFindings.

A non-discardable record that cannot fit MUST NOT be silently
omitted.

If all non-discardable records cannot fit in the requested budget,
compilation MUST return BUDGET_INSUFFICIENT and MUST NOT return a
partial context that appears complete.

After all non-discardable records have been admitted, optional
records are considered in the stable priority order.

Optional records that do not fit are omitted whole.

`entries_omitted` counts eligible records excluded because of the
character budget. It does not count records excluded by scope,
authorization, query filtering, or result-count limits.

`entries_included` counts complete rendered records.

`chars_used` counts the complete rendered context, including
record headers and separators.

No partial record is permitted.

An empty result is successful when no eligible records exist.

## 17. Persistent idempotency and deduplication

`request_id` remains a correlation identifier.

It MUST NOT be used as the persistent idempotency key.

Every `store_typed` request MUST include an `idempotency_key`.

The logical uniqueness key is:

(work_item_id, record_type, idempotency_key)

The key is scoped to the WorkItem and record type.

The key MUST be non-empty and MUST fit within the protocol's
field-size limits.

A repeated write with the same uniqueness key and the same
canonical record payload MUST return:

- the original record_id;
- deduplicated = true;
- the original committed state.

It MUST NOT create another record.

A repeated write with the same uniqueness key but a different
canonical record payload MUST return IDEMPOTENCY_CONFLICT.

The conflict MUST NOT overwrite the original record.

Canonical comparison MUST use a stable canonical serialization.
Object key order MUST NOT change the logical payload identity.

The canonical comparison MUST include all semantically meaningful
record fields and exclude request_id and transport-only fields.

A successful first write returns deduplicated = false.

A duplicate write returns deduplicated = true.

A timeout after an uncertain write MAY be retried using the same
idempotency key.

The client MUST NOT create a new idempotency key merely because
the prior response was lost.

## 18. Schema and legacy-data migration

The existing `memories` table remains the v0.1 text-memory store.

Typed engineering records use a separate `engineering_memories`
table and supporting indexes.

This separation is intentional:

- legacy queries cannot accidentally expose typed private records;
- typed records have independent uniqueness constraints;
- typed visibility can be indexed and enforced separately;
- old metadata remains untouched;
- the legacy retrieval scoring path remains unchanged.

The migration MUST:

- execute inside the existing schema initialization transaction;
- acquire the existing SQLite write lock before inspecting schema;
- use CREATE TABLE IF NOT EXISTS and CREATE INDEX IF NOT EXISTS;
- check schema state before any ALTER TABLE;
- be safe to execute repeatedly;
- preserve all existing legacy rows;
- roll back all migration DDL on failure;
- avoid rewriting legacy metadata;
- avoid assigning inferred types to old text memories.

Old rows without a type field remain legacy untyped memories.

They MUST NOT be automatically promoted to Invariant, Ruling,
OpenFinding, AttemptRecord, or AntiPattern.

A caller MAY explicitly create a new typed record that references
legacy evidence, but the original legacy row remains unchanged.

The migration MUST preserve the existing work_item_id migration
and all existing rollback guarantees.

## 19. Error codes

Existing v0.1 error codes retain their meanings.

The following v0.2 error codes are added:

| Code | Meaning | HTTP-like status | Retryable |
|---|---|---:|---|
| INVALID_REQUEST | Malformed envelope or operation fields | 400 | No |
| INVALID_TYPED_RECORD | Typed record validation failed | 422 | No |
| INVALID_ANCHOR | ExactAnchor is malformed or incomplete | 422 | No |
| INVARIANT_VIOLATION | An applicable invariant was violated | 409 | No |
| AUTHORIZATION_DENIED | Principal lacks required capability | 403 | No |
| VISIBILITY_VIOLATION | Requested data is outside the principal's visibility | 403 | No |
| SCOPE_VIOLATION | Record is outside the requested WorkItem scope | 403 | No |
| IDEMPOTENCY_CONFLICT | Business key already exists with different content | 409 | No |
| FINDING_CLOSE_DENIED | Caller is not independent of the discovering role | 403 | No |
| FINDING_CLOSE_INVALID | Closure lacks required verification evidence | 409 | No |
| BUDGET_INSUFFICIENT | Mandatory records cannot fit the requested budget | 422 | No |
| ANCHOR_MISMATCH | A caller attempted to treat historical evidence as current | 409 | No |
| UNSUPPORTED_RECORD_TYPE | Typed record type is unknown | 422 | No |
| UNSUPPORTED_VERSION | Protocol version is unsupported | 400 | No |
| INVALID_OPERATION | Operation is unknown or disallowed for the version | 400 | No |
| STORAGE_ERROR | Persistent storage operation failed | 500 | No by default |
| SERIALIZATION_ERROR | Request or response serialization failed | 500 | No |
| INTERNAL_ERROR | Unexpected internal failure | 500 | No |
| ADAPTER_UNAVAILABLE | Adapter transport/service is unavailable | 503 | Yes |
| ADAPTER_TIMEOUT | Adapter operation exceeded its deadline | 504 | Yes |

`STORAGE_ERROR` is not automatically retryable.

`SERIALIZATION_ERROR` is not automatically retryable.

`ADAPTER_TIMEOUT` and `ADAPTER_UNAVAILABLE` retain their
existing retryability rules.

A retryable result MUST be based on the actual failure condition.

## 20. Acceptance tests

The following tests are required before v0.2 can be frozen.

### 20.1 Protocol compatibility

1. A v0.1 store request produces the same persistence semantics
   on the v0.2 binary.
2. A v0.1 retrieve request produces the same scope, score,
   provenance, and budget semantics.
3. Unknown versions are rejected.
4. Version 0.3 is rejected.
5. Version 1.0 is rejected.
6. A v0.1 request cannot invoke a v0.2 operation.
7. v0.1 response envelopes retain contract_version 0.1.
8. v0.2 response envelopes use contract_version 0.2.

### 20.2 Typed persistence

9. Each supported record type can be stored and retrieved.
10. Typed writes preserve ExactAnchor and evidence references.
11. Same business key and same canonical content deduplicates.
12. Same business key and different canonical content returns
    IDEMPOTENCY_CONFLICT.
13. A retry after an uncertain response returns the original ID.
14. Legacy retrieve never returns typed records.

### 20.3 Invariants and rulings

15. Invariant and Ruling remain distinct record types.
16. An active blocking invariant violation fails closed.
17. A ruling requires role, timestamp, scope, and evidence.
18. Superseding a ruling preserves the prior ruling.
19. A normal AttemptRecord cannot silently reverse a ruling.

### 20.4 Findings

20. An OpenFinding requires repository and first-seen SHA.
21. Repeated finding reports deduplicate by the defined key.
22. The first-seen SHA cannot be changed.
23. Closure requires a close-verification SHA.
24. Closure requires evidence references.
25. An Implementer cannot close its own finding.
26. A different authorized reviewer can close the finding.
27. A closed finding cannot be silently reopened.

### 20.5 Attempts and AntiPatterns

28. Same cause with different timestamps produces the same
    normalized fingerprint.
29. Same cause with different runner IDs produces the same
    normalized fingerprint.
30. Different stable error causes produce different fingerprints.
31. Failure streaks count only consecutive failures in the same
    grouping key.
32. Success resets the corresponding streak.
33. AntiPatterns require supporting AttemptRecord IDs.
34. Invalidated AntiPatterns remain historically retrievable.

### 20.6 Role isolation

35. Implementer cannot retrieve Reviewer-private records.
36. Reviewer cannot retrieve Implementer-private reasoning.
37. Legacy retrieve cannot retrieve either private record class.
38. A JSON role field cannot grant a principal additional access.
39. Missing authorization context fails closed.
40. Two identical authorized compilation inputs produce
    byte-identical output.

### 20.7 Budget and anchor behavior

41. Records are admitted whole or omitted whole.
42. Mandatory records are considered before optional records.
43. An insufficient budget for mandatory records returns
    BUDGET_INSUFFICIENT.
44. Optional records are omitted in deterministic order.
45. entries_omitted counts only budget-excluded eligible records.
46. Unicode scalar counting is correct.
47. A mismatched ExactAnchor is classified as historical evidence.
48. Historical evidence is never represented as current CI or PR
    state.

### 20.8 Migration

49. Opening a v0.1 database twice produces an identical schema.
50. Existing v0.1 rows remain byte-for-byte logically equivalent.
51. New migration DDL rolls back on injected failure.
52. Existing ALTER TABLE rollback tests continue to pass.
53. Existing index rollback tests continue to pass.

### 20.9 Round 3c implementation acceptance interfaces

The following test function names are stable acceptance interfaces and MUST
NOT be renamed:

- `finding_preserves_first_seen_sha`
- `finding_deduplication_uses_canonical_business_key`
- `implementer_cannot_close_own_finding`
- `independent_reviewer_can_close_with_verification_sha`
- `closed_finding_cannot_be_reopened`
- `normalization_ignores_timestamp_and_runner_id`
- `normalization_preserves_distinct_error_causes`
- `successful_attempt_resets_failure_streak`
- `anti_pattern_requires_supporting_attempts`
- `implementer_view_excludes_reviewer_private_records`
- `reviewer_view_excludes_implementer_private_reasoning`
- `untrusted_json_role_cannot_grant_capability`
- `same_input_produces_byte_identical_context`
- `mandatory_records_cause_budget_error_when_unfittable`
- `optional_records_are_omitted_whole`
- `entries_omitted_counts_only_budget_omissions`
- `unicode_scalar_budget_is_correct`
- `anchor_mismatch_is_historical_evidence`
- `v01_store_semantics_unchanged_on_v02_binary`
- `v01_retrieve_semantics_unchanged_on_v02_binary`
- `v02_operation_rejected_under_v01_version`
- `version_03_is_rejected`
- `version_10_is_rejected`
- `v02_response_echoes_contract_version`

## 21. Change control and bilateral activation

The v0.1 contract remains preserved at:

docs/integration/session-ops-contract-v0.1.md

It MUST NOT be deleted or rewritten as part of this unilateral
proposal.

The v0.1 contract remains the frozen contract for existing clients.

This document is a proposed successor, not an automatically
activated replacement.

Before v0.2 becomes FROZEN:

- SO MUST publish the matching v0.2 contract.
- MA and SO MUST agree on the exact same protocol semantics.
- Both repositories MUST use the same protocol version.
- Both repositories MUST pass cross-repository compatibility tests.
- Both repositories MUST verify the role-authentication boundary.
- Both repositories MUST verify idempotency behavior.
- Both repositories MUST record the decision in SO#2 and MA#23.
- The authorized owners MUST explicitly approve activation.

PR Risk — `MA_SESSION_ROLE` is a process-launch trust input, not
cryptographic authentication. It does not isolate mutually distrustful
processes running under the same OS identity; same-user environment control
can select another role. Production isolation requires distinct OS identities,
ACLs, or a trusted broker that controls role assignment and database access.

Until those conditions are met:

- v0.1 remains the production integration contract.
- v0.2 operations MUST NOT be required by SO.
- v0.2-specific records MUST NOT be assumed readable by v0.1 clients.
- A unilateral MA implementation MUST NOT claim bilateral
  protocol activation.

The v0.2 proposal MUST be amended through a new contract version
if any required field, authority rule, visibility rule, scope rule,
error meaning, or framing behavior changes incompatibly.
