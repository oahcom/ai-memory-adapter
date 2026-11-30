# AIMB WorkItem Claim Read-only Synchronization Specification

Version: 1.0
Status: Specification
Direction: AIMB -> ai-memory-adapter
Authority: AIMB work-item-claims branch

## 1. Purpose

This integration allows the ai-memory-adapter WorkItem scheduler to
observe the authoritative claim registry maintained by
AiMemoryBrainArchitecture (AIMB).

The integration is strictly read-only.

The local scheduler remains authoritative for its own:

- DAG dependencies
- repository assignment
- path reservations
- local lifecycle projection
- lease ownership
- Git integrity reports

AIMB remains authoritative for claim ownership and claim lifecycle
observations.

Neither authority is allowed to silently overwrite the other.

## 2. Authoritative source

Repository:

`oahcom/AiMemoryBrainArchitecture`

Branch:

`refs/heads/work-item-claims`

Path:

`14-ai-development/work-items/registry/work-item-claims.yaml`

Top-level schema version:

`2`

The reader MUST read the named branch and path, not a working-tree
copy from an unrelated branch.

The expected top-level structure is:

```yaml
schema_version: 2
registry:
  repository: ...
  canonical_branch: work-item-claims
  canonical_path: 14-ai-development/work-items/registry/work-item-claims.yaml
  policy: atomic-single-owner
  created_at: ...
  updated_at: ...
claims: []
```

The registry branch is a separate source of truth. A local
ai-memory-adapter state file is never a replacement for it.

## 3. Required claim fields

Every claim is inspected using the following fields.

| Field | Required | Validation |
|---|---|---|
| work_item_id | Yes | `^AID-[0-9]{4}-[0-9]{3}$` |
| status | Yes | Non-empty string in the supported status enumeration |
| repository | Yes | Non-empty `owner/repository` string |
| pull_request | No | Null or positive integer |
| owner_work_item | Yes | Valid AID |
| claimed_at | Yes | ISO-8601 timestamp with timezone |
| updated_at | Yes | ISO-8601 timestamp with timezone |
| expires_at | No | Null or ISO-8601 timestamp with timezone |
| head_sha | No | Null or lowercase 40-64 character Git SHA |
| merge_commit_sha | No | Null or lowercase 40-64 character Git SHA |
| reservation.method | Yes | Non-empty string |
| reservation.ref | No | Null or non-empty string |
| reservation.ref_commit_sha | No | Null or valid Git SHA |
| evidence[].type | No | Non-empty string |
| evidence[].reference | No | Non-empty string |

The reader MUST preserve the distinction between an absent field,
an explicit YAML null, and an empty string.

A missing required field is a parse failure.

The following optional fields are not used as ownership authorities:

- `evidence[].description`
- `history`
- `registry.created_at`
- `registry.updated_at`

They may be retained for diagnostics, but cannot change local
scheduling decisions.

## 4. Standard-library parsing strategy

PyYAML and all third-party YAML libraries are prohibited.

The reader uses a conservative line-oriented YAML subset parser
implemented with Python standard-library facilities.

The parser accepts only the registry serialization subset:

- UTF-8 without BOM
- LF or CRLF input
- Two-space indentation
- Mapping keys consisting of `[a-z_]+`
- Sequence entries introduced by `- `
- Plain scalar strings without YAML structural characters
- Single-quoted scalar strings
- Double-quoted JSON-compatible scalar strings
- Explicit `null`
- Decimal integer scalars
- ISO-8601 timestamp scalars
- Inline empty arrays `[]`
- Inline empty mappings `{}`

The parser MUST reject:

- YAML anchors and aliases
- Custom tags
- Merge keys
- Block scalars (`|` and `>`)
- Arbitrary nested structures outside the registry schema
- Duplicate mapping keys
- Duplicate `work_item_id` claims
- Unsupported escape sequences
- Indentation that does not match the registry serialization
- Multiline quoted scalars
- Ambiguous unquoted scalar values

The parser does not claim to implement the complete YAML specification.

It implements the specific, constrained registry representation
and fails closed when the source leaves that representation.

### Why no JSON projection is required

The current authoritative source is YAML. Requiring a second
independently maintained JSON registry would introduce another
representation that could drift from the authoritative branch.

Therefore this specification uses the existing YAML source and
a constrained standard-library parser.

If AIMB later publishes a canonical JSON projection generated
atomically from the YAML registry, that projection may replace the
line parser only after an explicit schema-versioned contract change.

### Read procedure

1. Confirm the configured AIMB repository path exists.
2. Confirm the local Git repository is valid.
3. Read the exact branch/path using Git object access:

   `git show refs/heads/work-item-claims:14-ai-development/work-items/registry/work-item-claims.yaml`

4. Do not check out the branch.
5. Do not modify the AIMB working tree.
6. Parse the source bytes using strict UTF-8.
7. Validate the top-level schema.
8. Validate every claim.
9. Validate duplicate IDs and repository ownership.
10. Build an immutable in-memory lookup keyed by `work_item_id`.

The reader does not fetch from the network. The caller is responsible
for ensuring that the local `work-item-claims` ref is current.

The SHA of the Git blob read should be retained in diagnostic
metadata so that an observed decision can be traced to a precise
registry version.

## 5. Repository identity

The local WorkItem repository must equal the claim repository.

Comparison is exact after validating both strings against:

`^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$`

No case folding, alias resolution, repository renaming, or
implicit fork equivalence is permitted.

A mismatch is a security and ownership boundary violation.

## 6. Status model

The local scheduler statuses are:

- PLANNED
- READY
- ACTIVE
- REBASE_REQUIRED
- BLOCKED
- MERGED

The supported remote observation statuses are:

- PLANNED
- CLAIMED
- RESERVED
- ACTIVE
- BLOCKED
- MERGED
- EXPIRED
- RELEASED

Any other remote status is unknown and fails closed.

The remote statuses describe claim lifecycle, not necessarily local
execution readiness.

## 7. Drift decision matrix

The following matrix defines the synchronization result.

`ALLOW` means the remote claim observation is consistent with the
local lifecycle projection.

`BLOCK` means acquisition is denied until an authoritative
reconciliation occurs.

`VERIFY` means verification may execute, but no new lease may be
acquired.

| Local status | Remote status | acquire | verify | Decision |
|---|---|---|---|---|
| PLANNED | PLANNED | BLOCK | ALLOW | Not schedulable |
| PLANNED | CLAIMED | BLOCK | BLOCK | Ownership drift |
| PLANNED | RESERVED | BLOCK | BLOCK | Ownership drift |
| PLANNED | ACTIVE | BLOCK | BLOCK | Ownership drift |
| PLANNED | BLOCKED | BLOCK | VERIFY | Remote block |
| PLANNED | MERGED | BLOCK | BLOCK | Terminal drift |
| PLANNED | EXPIRED | BLOCK | BLOCK | Claim expired |
| PLANNED | RELEASED | BLOCK | BLOCK | Claim released |
| READY | PLANNED | BLOCK | ALLOW | Claim not established |
| READY | CLAIMED | ALLOW | ALLOW | Claim established |
| READY | RESERVED | ALLOW | ALLOW | Reservation established |
| READY | ACTIVE | ALLOW | ALLOW | Active claim observed |
| READY | BLOCKED | BLOCK | VERIFY | Remote block |
| READY | MERGED | BLOCK | BLOCK | Remote terminal state |
| READY | EXPIRED | BLOCK | BLOCK | Claim expired |
| READY | RELEASED | BLOCK | BLOCK | Claim released |
| ACTIVE | PLANNED | BLOCK | BLOCK | Ownership drift |
| ACTIVE | CLAIMED | ALLOW | ALLOW | Claim retained |
| ACTIVE | RESERVED | ALLOW | ALLOW | Reservation retained |
| ACTIVE | ACTIVE | ALLOW | ALLOW | Claim retained |
| ACTIVE | BLOCKED | BLOCK | VERIFY | Remote block |
| ACTIVE | MERGED | BLOCK | BLOCK | Terminal drift |
| ACTIVE | EXPIRED | BLOCK | BLOCK | Claim expired |
| ACTIVE | RELEASED | BLOCK | BLOCK | Claim released |
| REBASE_REQUIRED | PLANNED | BLOCK | ALLOW | Rebase required |
| REBASE_REQUIRED | CLAIMED | BLOCK | ALLOW | Rebase required |
| REBASE_REQUIRED | RESERVED | BLOCK | ALLOW | Rebase required |
| REBASE_REQUIRED | ACTIVE | BLOCK | ALLOW | Rebase required |
| REBASE_REQUIRED | BLOCKED | BLOCK | VERIFY | Remote block |
| REBASE_REQUIRED | MERGED | BLOCK | BLOCK | Terminal drift |
| REBASE_REQUIRED | EXPIRED | BLOCK | BLOCK | Claim expired |
| REBASE_REQUIRED | RELEASED | BLOCK | BLOCK | Claim released |
| BLOCKED | PLANNED | BLOCK | VERIFY | Local block |
| BLOCKED | CLAIMED | BLOCK | VERIFY | Local block |
| BLOCKED | RESERVED | BLOCK | VERIFY | Local block |
| BLOCKED | ACTIVE | BLOCK | VERIFY | Local block |
| BLOCKED | BLOCKED | BLOCK | VERIFY | Both blocked |
| BLOCKED | MERGED | BLOCK | BLOCK | Terminal drift |
| BLOCKED | EXPIRED | BLOCK | BLOCK | Claim expired |
| BLOCKED | RELEASED | BLOCK | BLOCK | Claim released |
| MERGED | MERGED | BLOCK | ALLOW | Consistent terminal state |
| MERGED | PLANNED | BLOCK | BLOCK | Terminal regression |
| MERGED | CLAIMED | BLOCK | BLOCK | Terminal regression |
| MERGED | RESERVED | BLOCK | BLOCK | Terminal regression |
| MERGED | ACTIVE | BLOCK | BLOCK | Terminal regression |
| MERGED | BLOCKED | BLOCK | BLOCK | Terminal regression |
| MERGED | EXPIRED | BLOCK | BLOCK | Terminal regression |
| MERGED | RELEASED | BLOCK | BLOCK | Terminal regression |

### Missing remote claim

If a local WorkItem has no corresponding remote claim:

| Local status | acquire | verify |
|---|---|---|
| PLANNED | BLOCK | ALLOW |
| READY | BLOCK | ALLOW |
| ACTIVE | BLOCK | BLOCK |
| REBASE_REQUIRED | BLOCK | ALLOW |
| BLOCKED | BLOCK | VERIFY |
| MERGED | BLOCK | BLOCK |

Missing claims do not imply permission to create a claim.

### Remote-only claim

A remote claim with no corresponding local WorkItem is reported
as `REMOTE_ONLY_CLAIM`.

It does not create a local WorkItem.

The registry remains authoritative for the remote claim. The
synchronizer reports the discrepancy and blocks the overall
synchronization check until an operator resolves it.

## 8. Fail-closed behavior

| Condition | Classification | acquire | verify |
|---|---|---|---|
| AIMB repository unavailable | READ_FAILURE | BLOCK | BLOCK |
| Branch ref unavailable | READ_FAILURE | BLOCK | BLOCK |
| Registry path missing | READ_FAILURE | BLOCK | BLOCK |
| Git object read failure | READ_FAILURE | BLOCK | BLOCK |
| Invalid UTF-8 | PARSE_FAILURE | BLOCK | BLOCK |
| Invalid YAML subset | PARSE_FAILURE | BLOCK | BLOCK |
| Duplicate YAML keys | PARSE_FAILURE | BLOCK | BLOCK |
| Duplicate claim ID | PARSE_FAILURE | BLOCK | BLOCK |
| Unknown schema_version | UNKNOWN_SCHEMA | BLOCK | BLOCK |
| Repository mismatch | REPOSITORY_MISMATCH | BLOCK | BLOCK |
| Invalid AID format | INVALID_AID | BLOCK | BLOCK |
| Missing required claim field | PARSE_FAILURE | BLOCK | BLOCK |
| Unknown claim status | UNKNOWN_STATUS | BLOCK | BLOCK |
| Missing remote claim | CLAIM_MISSING | BLOCK | Per matrix |
| Remote-only claim | REMOTE_ONLY_CLAIM | BLOCK | BLOCK |
| Expired claim | CLAIM_EXPIRED | BLOCK | BLOCK |

A failed read must never be interpreted as an empty registry.

A schema-version mismatch must never be interpreted as a valid
older registry.

A parse failure must never fall back to an earlier cached registry.

`verify` is allowed to operate without a remote claim only in
the explicitly permitted matrix cases. It is not allowed to
operate when the registry itself cannot be read or validated.

## 9. Event adapter relationship

The AIMB registry is not an event queue for this scheduler.

The scheduler's `WORK_ITEM_MERGED` event is applied only through
the local event contract.

A remote `MERGED` observation is evidence for reconciliation,
not permission to synthesize an arbitrary event ID or bypass
event validation.

The merge commit SHA may be compared with the local consumed
event's `merge_sha`.

A mismatch is an integrity conflict requiring explicit
reconciliation.

The synchronizer never rewrites local WorkItem status merely
because an arbitrary remote status string was observed.

## 10. Explicit non-goals

This integration does not:

- Write to the AIMB repository.
- Push to `work-item-claims`.
- Create or reserve remote claims.
- Allocate AID identifiers.
- Change claim ownership.
- Renew or release remote claims.
- Replace `claim_work_item.py`.
- Reimplement AIMB's create-only ref and CAS push saga.
- Replace AIMB's `atomic-single-owner` policy.
- Automatically resolve conflicting lifecycle states.
- Treat a local cache as the authoritative claim registry.

All remote claim mutations remain exclusively owned by AIMB's
existing `scripts/ci/claim_work_item.py` workflow.
