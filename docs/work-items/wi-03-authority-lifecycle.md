# WI-03 Authority and OpenFinding Lifecycle

## Purpose

This document records the authority-validation boundary and the deterministic
OpenFinding lifecycle derivation contract implemented by
`src/authority/mod.rs`.

The module provides:

- fail-closed validation for storage requests whose record types require
  owner-authorized creation;
- validation of the initial OpenFinding representation;
- parsing of lifecycle Rulings;
- validation of lifecycle evidence fields;
- deterministic derivation of the current finding state from lifecycle Rulings.

This document does not claim that owner-authorized writes are currently
enforced at the storage persistence boundary.

## Authority boundary

The module rejects `invariant`, `ruling`, and `frozen_spec` requests through
`validate_store_request` with `OwnerAuthorityUnavailable`.

The available trust artifacts do not establish that the presenter of a
storage request is the owner principal authorized to perform the requested
authority-record operation.

In particular:

- a signed capability proves that a capability was signed by the holder of
  the configured signing key; it does not independently bind the request
  presenter to the capability's subject;
- an SO-MCP publication receipt is not, by itself, evidence that the request
  presenter is authorized to issue or supersede WI-03 authority records;
- caller-supplied `created_by`, `authority`, or `principal_id` fields are not
  an independent authenticated identity source.

The implementation must not infer owner authorization from those fields.

### Persistence-boundary status

The `validate_store_request` function documents the intended storage policy,
but this WI-03 scope choice does not add a call to it from
`SqliteStorage::store_typed_memory`.

Consequently, this PR does not enforce the function's owner-authority
rejection at the persistence boundary. It adds the pure validation and
lifecycle derivation module without changing existing storage write behavior.

A later change must establish a verifiable authorization contract and
explicitly integrate it at the storage boundary before claiming that
owner-authorized persistence is enforced.

## OpenFinding representation

An original OpenFinding is an immutable discovery record.

Its initial payload must contain:

- `status` equal to `open`;
- `closed_at` equal to `null`;
- `closed_validation_head_sha` equal to `null`;
- `closure_anchor_id` equal to `null`.

Closure and reopening are not mutations of the original OpenFinding. They are
represented by separate append-only Rulings.

The module rejects an initial OpenFinding request whose status is not `open`
or whose closure fields are not null.

## Lifecycle Ruling encoding

Lifecycle Rulings use this canonical subject:

    open_finding:<finding_id>:lifecycle

The Ruling payload contains:

- `ruling_id`: a non-empty string;
- `subject`: the canonical lifecycle subject;
- `decision`: `finding.close` or `finding.reopen`;
- `rationale`: a JSON-encoded string.

The decoded `rationale` object has exactly these five keys:

| Key | Meaning |
|---|---|
| `schema` | Lifecycle schema identifier |
| `finding_id` | Finding whose lifecycle is changing |
| `event` | `closed` or `reopened` |
| `evidence` | Event-specific evidence object |
| `supersedes_memory_id` | Previous lifecycle Ruling envelope's `memory_id`, or `null` for the first event |

The schema identifier is:

    wi-03-finding-lifecycle/v1

The `decision` must agree with `event`:

| Event | Decision | Resulting state |
|---|---|---|
| `closed` | `finding.close` | `closed` |
| `reopened` | `finding.reopen` | `open` |

The ordinary Ruling payload field `supersedes` refers to the preceding
lifecycle Ruling's `ruling_id`. The rationale field `supersedes_memory_id`
refers to the preceding persisted envelope's `memory_id`. Both references
must identify the immediately preceding lifecycle event during derivation.

## Evidence validation

### Close event

A `closed` event requires an `evidence` object containing:

| Field | Validation |
|---|---|
| `closed_at` | RFC3339 timestamp with UTC offset |
| `closed_validation_head_sha` | Exactly 40 hexadecimal characters |
| `closure_anchor_id` | Exactly 64 lowercase hexadecimal characters |

The parser validates the syntax and shape of these fields. It does not fetch
or independently verify the referenced Git commit or ExactAnchor record.

### Reopen event

A `reopened` event requires an `evidence` object containing:

| Field | Validation |
|---|---|
| `reopened_at` | RFC3339 timestamp with UTC offset |
| `reason` | Non-empty string after trimming whitespace |

The parser validates the syntax and shape of these fields. It does not
independently verify the truth of the supplied reason.

## Deterministic lifecycle derivation

The caller of `derive_finding_lifecycle` must supply the complete candidate
set of lifecycle Rulings for the relevant WorkItem and repository.

The derivation function:

1. Selects Rulings whose subject equals the canonical lifecycle subject for
   the requested finding.
2. Sorts the candidates by `(created_at ASC, memory_id ASC)`.
3. Starts from the initial state `open`.
4. Parses and validates every selected event.
5. Checks both predecessor references against the immediately preceding
   lifecycle event.
6. Applies only valid state transitions.
7. Returns the resulting state, latest lifecycle envelope `memory_id`, and
   event count.

The accepted transition sequence is:

    open -> closed -> reopened -> closed -> ...

A close event is valid only when the current state is `open`.
A reopen event is valid only when the current state is `closed`.

A repeated close, an initial reopen, a broken predecessor reference, or a
malformed selected lifecycle event fails derivation. Invalid selected events
are not silently skipped.

When no lifecycle Rulings exist, the derived state is `open`, the latest
memory ID is absent, and the event count is zero.

### Ordering and identity

`created_at` is the primary ordering key. `memory_id` is the deterministic
tie-breaker when two candidate events have equal `created_at` values.

The derivation function does not deduplicate events. If multiple records
produce an invalid transition or predecessor chain after sorting, derivation
fails.

## Scope limitations

This module does not:

- authenticate the presenter of a storage request;
- authorize an owner to create, supersede, or revoke an Invariant or Ruling;
- enforce `validate_store_request` inside `SqliteStorage::store_typed_memory`;
- verify that a closure ExactAnchor exists or belongs to the same WorkItem and
  repository;
- verify that the closure anchor's head SHA equals
  `closed_validation_head_sha`;
- independently verify the execution evidence or reopen reason;
- query storage or guarantee that the caller supplied the complete candidate
  set of lifecycle Rulings.

These are explicit boundaries, not implied guarantees.

## Test coverage

The integration tests in `tests/authority.rs` exercise the public API for:

- canonical lifecycle subject construction;
- parsing valid close and reopen events;
- rejection of malformed Ruling envelopes and rationale;
- close evidence timestamp, Git SHA, and anchor digest validation;
- reopen evidence reason validation;
- initial `open` derivation;
- deterministic `(created_at, memory_id)` ordering;
- the `open -> closed -> reopened` state machine;
- invalid state transitions;
- both predecessor-reference chains;
- surfacing malformed selected lifecycle events;
- ignoring Rulings for a different lifecycle subject.

The test names are descriptive. No §14.2 acceptance identifier is assigned
where the available contract does not justify one.
