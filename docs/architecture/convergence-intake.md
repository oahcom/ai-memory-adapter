# Convergence Intake v1

## Purpose

Convergence Intake converts a complete, locally captured repository snapshot into
the JSON event stream consumed by `convergence::evaluate`.

It is an offline evidence adapter. It does not contact GitHub, invoke subprocesses,
read the system clock, generate random values, or modify repository state beyond
the caller-designated gate-input file and evidence sidecar.

## Invocation

```text
convergence-intake --snapshot-dir DIR --since RFC3339 --until RFC3339 --output FILE
```

Both time arguments are caller-supplied UTC RFC3339 timestamps ending in `Z`.
The interval is inclusive. No implicit time window exists.

## Snapshot

The snapshot directory contains:

- `pull-request.json`
- `check-runs.json`
- `annotations.json`
- `review-comments.json`
- `reviews.json`
- `findings.json`
- `changed-paths.json`
- `transitions.json`

The exact field contract is in `convergence-intake-contract-v1.json`.

The transition journal is authoritative. A pull request's current state cannot
reconstruct its historical convergence transitions. Intake therefore does not
infer missing transitions from the current pull-request state.

## Event sources and trigger rules

| Source | Role | Event trigger |
|---|---|---|
| `transitions.json` | Authoritative convergence-state journal | Each valid journal transition inside the inclusive time window produces one event. |
| `pull-request.json` | Repository/PR identity and current head/base metadata | Does not independently trigger an event. Its `head_sha` scopes check-run selection. |
| `check-runs.json` | CI execution evidence | The latest run for each `(name, head_sha)` pair is selected; a selected run with a failure conclusion contributes a CI failure record to events. |
| `annotations.json` | Check-run annotation evidence | Does not independently trigger an event. It must pass exact capture-completeness validation for every selected run. |
| `review-comments.json` | Inline review feedback | Does not independently trigger an event. A comment becomes a finding only when it contains an explicit supported severity marker. |
| `reviews.json` | Review state and commit evidence | Does not independently trigger an event. |
| `findings.json` | Explicit finding records | Does not independently trigger an event; records enrich event evidence and the frozen finding set. |
| `changed-paths.json` | Changed repository paths | Does not independently trigger an event; BOUNDED_FIX transitions enforce the frozen-path restriction. |

The journal is the only event trigger. CI, review, annotation, finding, and path
records are evidence attached to those journal-triggered events. An empty or
missing transition journal is INCOMPLETE; current PR state is not a substitute.

## Capture identity and deduplication

The capture boundary identifies a GitHub webhook delivery using:

```text
github:{repository_id}:{delivery_id}
```

This is a capture-fact key, scoped to one repository and one provider delivery.
A repeated key is the same delivery fact and must not be ingested as a second
distinct delivery. Different delivery IDs remain distinct even if their payloads
are equivalent.

The delivery key is not a convergence event ID. Event identity and ordering
remain governed by the explicit transition journal.

## Determinism

All source ordering is explicit. Transition records are ordered by timestamp,
then by their original array index. Check runs are reduced to the latest run for
each `(name, head_sha)` pair using `(completed_at, id)` ordering.

Finding identity is `severity|code|path`. Paths must be safe repository-relative
paths. Finding hashes use `convergence::findings_hash`.

Failure fingerprints normalize only the volatile token classes defined in the
versioned contract: timestamps, source line/column numbers, durations, memory
addresses, UUIDs, recognized temporary paths, and standalone long hexadecimal
identifiers. Arbitrary ASCII hexadecimal characters are not normalized.
Normalization is versioned by the `failure-fingerprint-v1:` prefix.

## Evidence completeness

GitHub check-run annotation counts are read from `output.annotations_count`.
For each selected check run, the captured annotation record must be available
and contain exactly that many items. A missing or partial annotation capture is
INCOMPLETE; it is never interpreted as zero findings.

Only annotations with `annotation_level` equal to `failure` can produce findings.
Warnings and notices are not findings.

Review comments without an explicit severity marker do not become findings.
This avoids silently inventing severity. Explicit review codes are preserved;
otherwise a stable digest-derived code is used.

## Output and exit codes

The output JSON contains `schema_version` and `events`. An evidence sidecar is
written before the gate input and its exact bytes are SHA-256 hashed into each
event artifact reference.

- `0`: complete intake generated.
- `1`: invalid input, unsafe path, or contradictory evidence.
- `2`: required evidence is incomplete.

On INCOMPLETE, intake writes the fail-closed gate input
`{"schema_version":1,"events":[]}` so `convergence-gate` returns its
INCOMPLETE exit status.

## Collection, persistence, and read boundaries

The architecture has four distinct boundaries:

1. **Capture:** A GitHub-facing capture adapter obtains source records and writes
   the eight local snapshot files. It deduplicates webhook delivery facts using
   `github:{repository_id}:{delivery_id}`. Network access belongs to this
   capture adapter, not to Intake.
2. **Intake:** Intake reads only the completed local snapshot. It validates
   completeness, normalizes and orders evidence, then writes the gate-input JSON
   and evidence sidecar. It performs no network access, clock reads, random
   generation, or subprocess execution.
3. **Orchestration and Broker:** LoopDriver coordinates deterministic workflow
   state and does not call an LLM directly. Broker isolates external operations
   behind Port traits. GitHub SDK calls and SDK-specific types remain behind the
   GitHub adapter implementing those ports; core orchestration does not depend
   directly on a GitHub SDK.
4. **Persistence and gate read:** The snapshot and evidence sidecar are
   filesystem artifacts. This change adds no persistence table and does not
   alter the existing `memories` table. The convergence gate reads the generated
   gate-input JSON and its referenced evidence artifact through the existing
   artifact contract. Intake does not bypass or modify `convergence::evaluate`.

## Non-goals and authority

Intake does not change convergence gate semantics. It does not infer reviewer
independence, fabricate session identifiers, or treat absent evidence as
successful evidence. `src/convergence.rs` remains the authority for gate
evaluation.
