# SO–MA Direct Memory Integration Contract

Version: 0.2.0
Protocol version: 0.2
Status: PROPOSED FOR IMPLEMENTATION
Supersedes: No part of v0.1; this document is an additive extension
Base contract: docs/integration/session-ops-contract-v0.1.md

## 1. Compatibility and authority

This document adds typed engineering memory and bounded context compilation to the v0.1 contract.

The v0.1 contract remains authoritative for the `store` and `retrieve` operations.

The following v0.1 behavior MUST remain unchanged:

- The `store` request fields, validation, provenance semantics, and response shape.
- The `retrieve` request fields, scope enforcement, scoring semantics, result shape, and `max_chars` behavior.
- The v0.1 request and response envelope.
- The v0.1 error meanings and retryability rules.
- The one-request/one-response JSON Lines process framing.
- The existing `memories` storage representation.
- The requirement that every retrieval is explicitly scoped.

A v0.1 request MUST produce the same observable application semantics as before this extension. Adding typed tables MUST NOT rewrite, reinterpret, delete, or automatically classify existing `memories` rows.

New operations use `contract_version: "0.2"`.

The implementation MUST continue accepting `"0.1"` for `store` and `retrieve`. It MUST reject a v0.1 request that attempts to invoke a v0.2-only operation with `INVALID_OPERATION`.

A v0.2 request MAY invoke the legacy `store` and `retrieve` operations. Their payload and result semantics remain those of v0.1. A v0.2 implementation MUST NOT silently reinterpret a legacy request as a typed-record operation.

Unknown contract versions MUST be rejected with `UNSUPPORTED_VERSION`.

This document does not authorize changes to the SO implementation or its MCP tool surface. Cross-repository rollout requires a separately reviewed SO change.

## 2. New concepts and authority boundaries

### 2.1 Typed engineering memory

Typed engineering memory is a separate record domain from legacy text-fragment memory.

A typed record MUST have:

- A stable record identifier.
- An explicit WorkItem scope.
- An explicit record type.
- A non-empty source reference.
- A reference to exactly one `ExactAnchor`.
- Structured JSON data.
- Provenance.
- A creation timestamp.

Typed records MUST NOT be inserted into the legacy `memories` table as disguised text fragments.

The typed record domain MUST NOT infer authority from recency, retrieval score, author confidence, or free-form narrative.

### 2.2 ExactAnchor is the sole mutable engineering-state authority

`ExactAnchor` is the only authoritative object for the following tuple:

- `repo`
- `pr`
- `base_sha`
- `head_sha`
- `ci_state`

Every typed record associated with a pull request MUST reference one `anchor_id`.

A typed record MUST NOT copy any of the five mutable anchor fields into its own structured payload as an independently authoritative value.

A record may contain `anchor_id` and immutable source references. It MUST resolve the anchor fields through that identifier.

A compiler MUST reject a request whose anchor does not exist or whose anchor WorkItem scope differs from the requested WorkItem scope.

An `ExactAnchor` is immutable. If the base SHA, head SHA, or CI state changes, the producer MUST create a new anchor. It MUST NOT mutate the existing anchor to make historical records appear to describe a newer state.

The `ci_state` value is one of:

- `unknown`
- `pending`
- `pass`
- `fail`
- `neutral`

The value describes the CI state observed for the exact `head_sha`. It MUST NOT be interpreted as a general approval or merge authorization.

### 2.3 WorkItem scope

Every typed record, anchor, finding, and context compilation request MUST include an explicit `work_item_id`.

The identifier MUST satisfy the v0.1 WorkItem identifier rule:

`wi_<UUIDv4>` in lowercase canonical hyphenated form.

MA MUST NOT create WorkItem identifiers or infer them from session identifiers, titles, repository names, or pull request numbers.

MA MUST NOT perform global typed-record searches.

## 3. Typed record types

The `record_type` field is a required enum. Its serialized representation uses lowercase `snake_case`.

The initial v0.2 values are:

| Value | Meaning | Reviewer-visible |
|---|---|---|
| `frozen_spec` | Frozen requirements, acceptance criteria, or implementation specification | Yes |
| `charter` | Authoritative project or repository charter | Yes |
| `implementation_note` | Implementer-authored engineering notes or self-reported status | No |
| `execution_result` | Machine-produced result of a deterministic command or test | Yes, only by output reference |
| `deterministic_check` | Machine-produced, reproducible check result | Yes, only by output reference |
| `decision_record` | Explicitly recorded decision with provenance and source reference | No by default |
| `reference_material` | External or repository reference material | No by default |

Unknown record types MUST be rejected with `INVALID_RECORD_TYPE`.

A record type MUST NOT become reviewer-visible merely because its author labels it as authoritative.

The reviewer-visible allowlist is closed. Only `frozen_spec`, `charter`, and `deterministic_check` are eligible for direct reviewer-context inclusion. `execution_result` is eligible only as a deterministic output reference and MUST NOT be rendered as implementer-authored narrative.

The allowlist MUST NOT be extended by a record payload, metadata field, caller-supplied visibility flag, or user-controlled role string.

## 4. Typed record request

The v0.2 operation name is `typed_record`.

Request envelope:

```json
{
  "contract_version": "0.2",
  "request_id": "req_typed_001",
  "operation": "typed_record",
  "payload": {
    "action": "create",
    "record": {
      "record_id": "00000000-0000-4000-8000-000000000001",
      "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
      "session_id": "session-001",
      "record_type": "frozen_spec",
      "anchor_id": "00000000-0000-4000-8000-000000000002",
      "source_ref": "repo://docs/spec.md#acceptance",
      "content": "The implementation must preserve the v0.1 store and retrieve semantics.",
      "structured_data": {
        "acceptance_id": "AC-001"
      },
      "provenance": {
        "source_type": "user_instruction",
        "source_id": "session-001",
        "captured_at": "2026-11-30T12:00:00Z"
      }
    }
  }
}
```

`action` initially supports only `create`.

The record fields are:

- `record_id`: required UUID.
- `work_item_id`: required canonical WorkItem identifier.
- `session_id`: optional non-empty string.
- `record_type`: required v0.2 record type.
- `anchor_id`: required UUID referencing an existing ExactAnchor in the same WorkItem.
- `source_ref`: required non-empty source locator.
- `content`: required non-empty UTF-8 string, at most 8192 bytes.
- `structured_data`: required JSON object.
- `provenance`: required object using the v0.1 provenance fields and validation rules.

The reserved metadata key `_so_contract` remains reserved to the v0.1 contract. Typed records MUST NOT overwrite, reinterpret, or silently discard it.

A successful response is:

```json
{
  "contract_version": "0.2",
  "request_id": "req_typed_001",
  "ok": true,
  "result": {
    "record_id": "00000000-0000-4000-8000-000000000001",
    "anchor_id": "00000000-0000-4000-8000-000000000002"
  }
}
```

A successful response means the typed record has been committed to the configured SQLite database. It does not mean the content has been independently verified or approved.

Duplicate `record_id` values MUST be rejected with `DUPLICATE_RECORD`. The implementation MUST NOT silently overwrite an existing record. A database UNIQUE constraint violation raised while creating a typed record MUST be classified as `DUPLICATE_RECORD`; other SQLite failures MUST remain `STORAGE_ERROR`.

## 5. ExactAnchor registration

The v0.2 operation name is `exact_anchor`.

The initial action is `create`.

Request:

```json
{
  "contract_version": "0.2",
  "request_id": "req_anchor_001",
  "operation": "exact_anchor",
  "payload": {
    "action": "create",
    "anchor": {
      "anchor_id": "00000000-0000-4000-8000-000000000002",
      "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
      "repo": "oahcom/ai-memory-adapter",
      "pr": 123,
      "base_sha": "0123456789012345678901234567890123456789",
      "head_sha": "abcdefabcdefabcdefabcdefabcdefabcdefabcd",
      "ci_state": "pending"
    }
  }
}
```

Validation:

- `anchor_id` MUST be a UUID.
- `work_item_id` MUST be a canonical WorkItem identifier.
- `repo` MUST be a non-empty `owner/repository` string.
- `pr` MUST be a positive integer.
- `base_sha` and `head_sha` MUST each be 40- or 64-character lowercase hexadecimal strings.
- `ci_state` MUST be one of the values defined in §2.2.
- The anchor identifier MUST be unique.
- The anchor MUST be immutable after creation.

A successful response returns only the `anchor_id`.

A new observation of a different base SHA, head SHA, or CI state requires a new anchor identifier. A new anchor MUST NOT rewrite the old anchor or retarget existing records.

## 6. Finding lifecycle

Findings are first-class typed entities. A finding is not merely a text record.

A finding has:

- `finding_id`
- `work_item_id`
- `anchor_id`
- `finding_key`
- `severity`
- `status`
- `description`
- `source_refs`
- `opened_at`
- Optional `closing_head_sha`
- Optional `close_evidence_refs`
- Optional `closed_at`

`anchor_id` is required and MUST resolve to an ExactAnchor in the same WorkItem.

Initial severity values:

- `critical`
- `high`
- `medium`
- `low`
- `info`

Initial status values:

- `open`
- `in_progress`
- `closed`

New findings MUST be created as `open`.

Allowed lifecycle transitions:

- `open` → `in_progress`
- `open` → `closed`, only through the close action in §6.2
- `in_progress` → `closed`, only through the close action in §6.2

A closed finding MUST NOT be reopened or silently rewritten. A later recurrence MUST be represented by a new finding identifier and a new finding record.

### 6.1 Create or update a finding

The operation name is `finding`.

The `action` is `create` or `update`.

`update` may change only the description, severity, or source references while the finding is not closed. It MUST NOT change `finding_id`, `work_item_id`, `anchor_id`, `finding_key`, or lifecycle status.

An update MUST append an audit event. It MUST NOT erase the prior value from the event history.

### 6.2 Close a finding

A finding may become `closed` only through the explicit `finding` operation with `action: "close"`.

Required close payload:

```json
{
  "contract_version": "0.2",
  "request_id": "req_finding_close_001",
  "operation": "finding",
  "payload": {
    "action": "close",
    "finding_id": "00000000-0000-4000-8000-000000000003",
    "closing_head_sha": "abcdefabcdefabcdefabcdefabcdefabcdefabcd",
    "close_evidence_refs": [
      "repo://checks/test-report.json",
      "repo://diff/abcdefabcdefabcdefabcdefabcdefabcdefabcd"
    ]
  }
}
```

Validation:

- `closing_head_sha` MUST be a valid 40- or 64-character lowercase hexadecimal SHA.
- `close_evidence_refs` MUST contain at least one non-empty reference.
- The close action MUST be bound to the exact `closing_head_sha`.
- The close action MUST append an immutable lifecycle event.
- A close action MUST NOT infer closure from a passing CI state, a changed description, an implementation note, or a reviewer statement without the required evidence references.
- A close action MUST NOT change the finding's original `anchor_id`.
- A close action MUST NOT overwrite the original finding evidence.

The `closing_head_sha` records the implementation head claimed to address the finding. It does not replace the finding's original anchor.

The close response MUST include the finding identifier and the stored `closing_head_sha`.

A missing SHA, malformed SHA, empty evidence list, or missing evidence reference MUST be rejected. There is no administrative or implicit no-evidence close path in v0.2.

## 7. Role-aware context compilation

The v0.2 operation name is `compile_context`.

The compiler produces a bounded, role-specific context document from typed records associated with one WorkItem and one ExactAnchor.

It MUST NOT use an unscoped search.

Request:

```json
{
  "contract_version": "0.2",
  "request_id": "req_compile_001",
  "operation": "compile_context",
  "payload": {
    "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
    "session_id": "session-002",
    "anchor_id": "00000000-0000-4000-8000-000000000002",
    "role": "reviewer",
    "budget": {
      "max_output_bytes": 8192,
      "max_entries": 32
    }
  }
}
```

Required request fields:

- `work_item_id`
- `anchor_id`
- `role`
- `budget.max_output_bytes`
- `budget.max_entries`

Optional request field:

- `session_id`

`role` is one of:

- `implementer`
- `reviewer`

`max_output_bytes` MUST be between 1 and 8192 inclusive.

`max_entries` MUST be between 1 and 50 inclusive.

The compiler MUST reject a missing or mismatched anchor. It MUST reject a WorkItem mismatch between the request, anchor, and every selected record.

### 7.1 Implementer view

The implementer view MAY include:

1. Charter.
2. Frozen specification.
3. Deterministic check results.
4. Execution result references.
5. Open and in-progress findings.
6. Implementation notes.
7. Other explicitly permitted typed references.

The implementer view MUST preserve each item's record type, source reference, provenance, and anchor reference.

The implementer view MUST distinguish authoritative specifications from historical notes and machine-generated results.

### 7.2 Reviewer view — hard isolation

The reviewer view MUST include only:

1. Frozen specifications.
2. Charter records.
3. References to deterministic check outputs.

The reviewer view MUST NOT include:

- Implementer free-form self-reports.
- Implementation notes.
- Claims that work is complete unless represented by deterministic check output references.
- Implementer-authored summaries of the diff.
- Implementer-authored claims about test success.
- Unverified completion statements.
- Arbitrary legacy memory content.
- Records whose type or source cannot be validated.

Reviewer visibility is an allowlist, not a denylist.

A reviewer request MUST NOT accept a caller-supplied override that expands the allowlist.

The compiler MUST NOT include a record merely because it is recent, highly scored, frequently accessed, or marked as important by its author.

The compiler MUST include source references for each included item. It MUST NOT convert a reference into a claim that the referenced artifact passed review.

### 7.3 Context response

Successful response:

```json
{
  "contract_version": "0.2",
  "request_id": "req_compile_001",
  "ok": true,
  "result": {
    "work_item_id": "wi_550e8400-e29b-41d4-a716-446655440000",
    "anchor_id": "00000000-0000-4000-8000-000000000002",
    "role": "reviewer",
    "budget": {
      "max_output_bytes": 8192,
      "max_entries": 32,
      "output_bytes": 1024,
      "entries_included": 3,
      "entries_omitted": 2
    },
    "truncated": true,
    "truncation_reason": "entry_limit",
    "entries": [
      {
        "record_id": "00000000-0000-4000-8000-000000000004",
        "record_type": "frozen_spec",
        "source_ref": "repo://docs/spec.md#acceptance",
        "content": "The implementation must preserve the v0.1 store and retrieve semantics.",
        "structured_data": {
          "acceptance_id": "AC-001"
        },
        "provenance": {
          "source_type": "user_instruction",
          "source_id": "session-001",
          "captured_at": "2026-11-30T12:00:00Z"
        }
      }
    ]
  }
}
```

`output_bytes` is the UTF-8 byte length of the complete serialized `result` object, including all JSON keys, values, separators, and escaping. It is not a character count and not a sum of content lengths.

The implementation MUST serialize the candidate response and verify the actual byte length before returning it.

The complete serialized response line MUST NOT exceed the existing 65536-byte request/response envelope limit. The compiled `result` object MUST NOT exceed `max_output_bytes`, which itself MUST NOT exceed 8192.

The compiler MUST NOT truncate an individual record's content. It MUST omit a whole record if that record does not fit.

### 7.4 Deterministic truncation priority

The compiler MUST apply this fixed priority, highest first:

1. `charter`
2. `frozen_spec`
3. `deterministic_check`
4. `execution_result` references, for implementer role only
5. Open findings, for implementer role only
6. In-progress findings, for implementer role only
7. `implementation_note`, for implementer role only
8. Other permitted implementer references

Within one priority class, order by:

1. ExactAnchor match (all selected records must match the requested anchor).
2. Stable `record_id` lexical ascending order.

The compiler MUST NOT use semantic similarity scores or access frequency to reorder authoritative records.

The compiler MUST omit lower-priority whole records when the entry count or byte budget is exhausted.

`entries_omitted` counts records omitted by the compiler's byte or entry budget. It MUST NOT count records excluded by role isolation, WorkItem scope, anchor mismatch, or type filtering.

`truncated` is true if and only if at least one otherwise eligible record was omitted due to the byte or entry budget.

`truncation_reason` is one of:

- `none`
- `byte_limit`
- `entry_limit`
- `byte_and_entry_limits`

The compiler MUST NOT return a partial JSON document or a partial record.

## 8. Context compilation safety invariants

The compiler MUST fail closed.

It MUST reject:

- Missing WorkItem scope.
- Missing anchor.
- Unknown role.
- Unknown record type.
- A record outside the requested WorkItem.
- A record attached to a different anchor.
- A reviewer-visible candidate outside the reviewer allowlist.
- Invalid provenance.
- A result that cannot fit the requested budget without splitting a record.

The compiler MUST NOT fall back to legacy `retrieve` to fill a missing typed context.

The compiler MUST NOT infer an anchor from the latest PR, latest commit, branch name, session identifier, or most recently accessed record.

The compiler MUST NOT silently omit an invalid reviewer candidate and then report a complete reviewer context. An invalid eligible candidate is a compilation error.

## 9. Error code extensions

The following codes are added. Existing v0.1 codes retain their meanings.

| Code | Meaning | Retryable |
|---|---|---|
| `INVALID_RECORD_TYPE` | Unknown or unsupported typed record type | No |
| `INVALID_RECORD` | Typed record is malformed or violates typed-record validation | No |
| `RECORD_NOT_FOUND` | Referenced typed record does not exist | No |
| `DUPLICATE_RECORD` | Record identifier already exists | No |
| `INVALID_CONTENT` | Typed operation input, anchor, finding transition, close evidence, or context compilation violates a content-level contract invariant | No |
| `SCOPE_VIOLATION` | Reviewer context contains or requests a prohibited record | No |
| `ANCHOR_IMMUTABLE` | Attempt to mutate an existing ExactAnchor | No |
| `INVALID_FINDING` | Finding payload is invalid | No |
| `FINDING_NOT_FOUND` | Finding identifier does not exist | No |
| `INVALID_ROLE` | Context role is unsupported | No |
| `CONTEXT_BUDGET_INVALID` | Context byte or entry budget is outside allowed bounds | No |
| `CONTEXT_COMPILATION_ERROR` | Context compilation failed without a more specific code | Depends on actual cause |

### 9.1 Structured reason details

When a v0.2 error has a typed `Reason`, the error envelope MUST include:

```json
{
  "error": {
    "code": "INVALID_CONTENT",
    "message": "Human-readable error message",
    "retryable": false,
    "details": {
      "reason": "anchor_not_found"
    }
  }
}
```

The `details.reason` value is a machine-readable discriminator. Its value MUST be one of:

| `details.reason` | Required top-level `error.code` |
|---|---|
| `anchor_not_found` | `INVALID_CONTENT` |
| `anchor_mismatch` | `INVALID_CONTENT` |
| `invalid_finding_transition` | `INVALID_CONTENT` |
| `finding_close_evidence_required` | `INVALID_CONTENT` |
| `reviewer_scope_violation` | `SCOPE_VIOLATION` |
| `context_budget_exceeded` | `INVALID_CONTENT` |

The implementation MUST emit the exact lowercase `snake_case` reason value. It MUST NOT infer a reason from message text.

Errors without a typed reason MUST omit `error.details`; they MUST NOT emit an empty `details` object or a null `reason`.

`DUPLICATE_RECORD` and `STORAGE_ERROR` are classified by the storage failure condition and do not use any of the six `details.reason` values.

These are application-level errors. Their `retryable` value MUST be derived from the actual failure condition. Validation, scope, and authorization failures MUST NOT be marked retryable.

A SQLite UNIQUE constraint violation for a typed record identifier MUST use `DUPLICATE_RECORD` and MUST NOT use `STORAGE_ERROR`. Other SQLite failures MUST use `STORAGE_ERROR`. Classification MUST use the database error's structured unique-violation classification; it MUST NOT inspect or match human-readable error message text. This typed-record duplicate classification does not change the v0.1 meanings of unrelated storage errors.

## 10. SQLite persistence and legacy relationship

The implementation remains a local SQLite single-file database.

The v0.2 migration adds typed tables. It MUST NOT drop, rename, rebuild, or alter the meaning of the v0.1 `memories` table.

The `memories` table remains the storage domain for v0.1 `store` and `retrieve`.

Typed engineering records, ExactAnchor objects, findings, and finding lifecycle events are stored in separate tables.

Existing `memories` rows MUST NOT be automatically migrated into typed records. A legacy memory has no inferred record type, ExactAnchor, or reviewer visibility.

The migration MUST enable and enforce foreign-key constraints for typed relationships.

All typed writes and their corresponding audit events MUST be committed atomically.

The migration MUST be repeatable only through the repository's migration runner. It MUST NOT silently ignore schema conflicts.

## 11. Provenance and source integrity

Typed records MUST preserve:

- `source_type`
- `source_id`
- `captured_at`
- `source_ref`
- `anchor_id`
- `created_at`

The v0.1 provenance timestamp rules apply.

A source reference identifies evidence; it does not certify that the evidence is correct.

A deterministic check record MUST identify the check output artifact or immutable output reference. A free-form statement such as "all tests passed" is not a deterministic check result.

The compiler MUST preserve provenance and source references when rendering context.

## 12. Process framing and resource limits

The v0.1 JSON Lines process framing remains unchanged.

The process continues to accept one request per invocation and emit exactly one JSON response line.

Existing limits remain in force:

- Maximum request line: 65536 bytes.
- Maximum legacy content: 8192 bytes.
- Maximum legacy result count: 50.
- Maximum JSON nesting depth: 64.

The v0.2 compiler adds:

- Maximum compiled result: 8192 UTF-8 bytes.
- Maximum compiled entries: 50.
- Caller-selected compiled result budget: 1 through 8192 bytes.
- Caller-selected entry budget: 1 through 50 entries.

The compiler MUST measure serialized UTF-8 bytes, not Unicode scalar count, for its output budget.

The compiler MUST account for JSON escaping and structural overhead before accepting an item.

The compiler MUST NOT rely on the 65536-byte transport limit as a substitute for the 8192-byte compiled-context limit.

## 13. Acceptance tests

### Legacy compatibility

1. A v0.1 Store request produces the same response shape and persistence semantics.
2. A v0.1 Retrieve request produces the same response shape and scope semantics.
3. A v0.1 Retrieve with omitted `session_id` remains restricted to its explicit WorkItem.
4. A v0.1 request using an unknown version is rejected.
5. A v0.1 request using a v0.2-only operation is rejected with `INVALID_OPERATION`.
6. Existing `memories` rows remain readable and unchanged after migration.
7. The v0.1 process continues to emit exactly one compact JSON response line per accepted request, with no non-protocol output on stdout.

### Typed records and anchors

8. A valid typed record is persisted and returned with its `record_id` and `anchor_id`.
9. A typed record with a missing anchor is rejected.
10. A typed record whose anchor belongs to another WorkItem is rejected.
11. An ExactAnchor cannot be mutated after creation.
12. A new head SHA requires a new ExactAnchor.
13. A duplicate record identifier is rejected without overwriting the original.
14. A duplicate typed `record_id` is returned as `DUPLICATE_RECORD`.
15. A non-UNIQUE SQLite failure is returned as `STORAGE_ERROR`, not `DUPLICATE_RECORD`.

### Findings

16. A finding can transition from `open` to `in_progress`.
17. A finding cannot be closed without `closing_head_sha`.
18. A finding cannot be closed without at least one evidence reference.
19. A valid close action stores the exact `closing_head_sha`.
20. A closed finding cannot be silently reopened or rewritten.
21. Every finding lifecycle transition is auditable.

### Role isolation

22. Implementer context may include permitted implementation notes.
23. Reviewer context excludes implementation notes.
24. Reviewer context excludes arbitrary legacy memory content.
25. Reviewer context includes only Frozen Spec, Charter, and deterministic check output references.
26. A caller cannot expand reviewer visibility through request fields or record metadata.
27. A WorkItem or anchor mismatch fails closed.

A typed reviewer-scope rejection uses `SCOPE_VIOLATION` with `details.reason: "reviewer_scope_violation"`; the other five typed reasons use `INVALID_CONTENT` with their exact `details.reason` values.

### Budgets

28. A context budget of zero is rejected.
29. A context budget above 8192 bytes is rejected.
30. An entry budget above 50 is rejected.
31. The serialized compiled result never exceeds its requested byte budget.
32. A record is omitted whole when it cannot fit.
33. Truncation ordering is deterministic.
34. `entries_omitted` counts only budget-based omissions.
35. The complete response line remains within the transport limit.

### Local-only architecture

36. Typed record operations work against the configured SQLite file.
37. No HTTP server or network service is required.
38. No new crate or external service is required.
39. The legacy v0.1 path remains usable when typed context compilation is not invoked.

## 14. Versioning and rollout

The v0.2 extension is additive.

An implementation MUST preserve v0.1 behavior while adding v0.2 operations.

The implementation MUST reject unsupported contract versions and unknown operation names.

A future minor version may add optional fields or new record types only if doing so does not weaken scope, provenance, anchor immutability, reviewer isolation, finding closure evidence, or resource limits.

Changing any of those invariants requires a major contract version.

The v0.2 contract does not authorize a unilateral change to the SO contract or SO tool surface.

Before SO adopts v0.2 operations, both repositories MUST contain matching contract semantics and cross-repository compatibility tests.

No MCP, HTTP, Gateway, or remote service dependency is introduced by this extension.
