# Convergence Control Contract v1

## 1. Purpose

This contract provides deterministic, offline-verifiable workflow
convergence control.

It consists of:

- Finite-state machine.
- Componentwise monotonic defect-vector ratchet.
- Immutable frozen finding set.
- Per-transition finding-resolution status evidence.
- Bounded repair rounds.
- Error fingerprint circuit breaker.
- Defect-vector stagnation circuit breaker.
- Session rotation circuit breaker.
- Independent review evidence.

The executable validator is `convergence-gate`.

The intake producer is `convergence-intake`. It converts the captured
snapshot files into gate events and an exact-byte evidence sidecar.
The intake does not read or synthesize the loop driver's failure ledger.

## 2. Ownership and independence

The implementer owns implementation and repair.

The independent reviewer owns review findings.

The implementer MUST NOT act as the independent reviewer.

The evidence must contain distinct implementer and reviewer session
identities and context identities.

Required disclosure:

`隔离仅限对话/上下文`

This disclosure means only conversation/context isolation.
It does not claim human, organizational, account or infrastructure
isolation.

## 3. FSM

Initial state: `INTAKE`.

Terminal state: `MERGED`.

Allowed transitions:

| From | To |
|---|---|
| INTAKE | SPEC_FROZEN |
| SPEC_FROZEN | IMPLEMENTING |
| IMPLEMENTING | CI_VERIFYING |
| CI_VERIFYING | INDEPENDENT_REVIEW |
| INDEPENDENT_REVIEW | BOUNDED_FIX |
| BOUNDED_FIX | IMPLEMENTING |
| INDEPENDENT_REVIEW | MERGE_GATED |
| MERGE_GATED | MERGED |

The repair loop is:

`INDEPENDENT_REVIEW -> BOUNDED_FIX -> IMPLEMENTING -> CI_VERIFYING -> INDEPENDENT_REVIEW`

Repeated execution of this legitimate cycle is allowed.

Repair rounds are strictly increasing.

A repair-round rollback is divergence, even when each individual
transition is otherwise legal.

Every event must have a verifiable artifact and the `head_sha` recorded
on the corresponding transition journal entry.

The event `head_sha` MUST be copied from that transition's
`transitions.json.transitions[].head_sha`. The intake MUST NOT replace
it with the pull request's current head SHA.

## 4. Evidence

Every primary artifact has:

- path
- type
- sha256
- producer

SHA-256 covers exact file bytes.

A missing or unreadable file is INCOMPLETE.

A hash mismatch is VIOLATION.

Absolute paths, parent traversal, symlinks and non-regular files
are rejected.

The intake evidence sidecar records the time window, pull request
metadata, snapshot file hashes, transition count, latest check-run IDs
and finding identities. Gate events reference the exact sidecar bytes.

## 5. Defect vector

`V(t) = (ci_failures, blockers, majors)`

Definitions:

- `ci_failures`: number of entries in `ci_failures`.
- `blockers`: number of BLOCKER findings.
- `majors`: number of MAJOR findings.

The comparison is componentwise:

`V(t+1) <= V(t)`

Specifically:

- next.ci_failures <= previous.ci_failures
- next.blockers <= previous.blockers
- next.majors <= previous.majors

A lexicographical comparison is not sufficient.

A decrease in blockers cannot conceal an increase in CI failures.

The terminal condition is:

`V(t) = (0, 0, 0)`

MINOR findings are excluded from the vector, but the frozen
finding identity set prevents subsequent MINOR expansion.

## 6. Finding identity and status evidence

Finding identity:

`severity|code|path`

Canonicalization:

1. Construct identity strings.
2. Sort lexicographically.
3. Reject duplicate identities.
4. Join using LF without a trailing LF.
5. Hash UTF-8 bytes using SHA-256.

The event field `finding_statuses` is an array of:

```json
{
  "identity": "MAJOR|REVIEW-1|src/lib.rs",
  "status": "FIXED"
}
```

Allowed status values:

- `FIXED`
- `NOT_FIXED`
- `REGRESSED`

### 6.1 Primary status source

`findings.json.findings[]` is the primary status source.

A finding record may carry these optional fields:

- `status`
- `head_sha`
- `round`

A status record is attributed to an event only when both its `head_sha`
and `round` exactly match that event's transition `head_sha` and `round`.

A missing head SHA or round is not inferred from the pull request,
neighboring transitions, timestamps or array position. Such a record
does not emit a status for an event.

### 6.2 Supplemental review-body markers

Review comments and reviews may supplement the primary status source
using explicit body markers:

```text
STATUS: FIXED
CODE: REVIEW-1
PATH: src/lib.rs
ROUND: 2
```

For review comments, the path may come from the comment's structured
`path` field. For review bodies, `PATH` must be present in the body.

The review comment or review `commit_id` supplies the candidate head
SHA. The explicit round marker supplies the candidate repair round.

The same exact head-SHA and round matching rule applies. Unmatched
records are ignored for event attribution. The intake does not guess
which transition a review belongs to.

Conflicting statuses for the same finding identity and transition
are invalid input.

### 6.3 Status semantics

- `FIXED`: the reviewer confirms the frozen finding is resolved.
- `NOT_FIXED`: the reviewer confirms the frozen finding remains open.
- `REGRESSED`: the reviewer identifies a regression introduced by
  the current diff.

A status does not change the finding identity or rewrite the frozen
baseline. A `REGRESSED` status is a regression signal, not permission
to add the regression to the original frozen set.

## 7. Frozen findings

Finding identity:

`severity|code|path`

The first transition:

`INDEPENDENT_REVIEW -> BOUNDED_FIX`

freezes the finding identities and their associated repository paths.

The first freeze event carries exactly these freeze-binding fields:

- `frozen_findings`
- `frozen_findings_sha256`
- `frozen_head_sha`

`frozen_head_sha` is copied from the `head_sha` of that first freeze
transition. It binds the immutable baseline to the reviewed commit.

Only the first freeze event emits the frozen finding set, its hash and
the frozen head SHA. Later events carry their own transition `head_sha`
but do not repeat or replace the frozen fields.

The frozen set is immutable for the entire repair workflow.

### 7.1 Changed-path scope

The captured `changed_paths` array is attached only to the first
freeze event. On that event:

`changed_paths subset of frozen finding paths`

A path outside the frozen finding path set is rejected.

All non-freeze events carry an empty `changed_paths` array. The intake
does not copy the global changed-path snapshot into every event.

### 7.2 Allowed re-review

- Verify whether an original finding has been resolved.
- Check the current diff for a newly introduced regression.

### 7.3 Forbidden re-review

- Introduce a new finding identity into the frozen baseline.
- Add a new subjective MINOR finding.
- Modify an unauthorized path.
- Replace the original finding baseline.

A regression is a new violation introduced by the current diff
relative to the frozen base evidence.

## 8. Circuit breakers

### 8.1 Maximum fix rounds

Threshold: 3.

Condition:

`round >= 3 AND (blockers > 0 OR majors > 0)`

Required escalation evidence:

- path
- sha256
- producer
- work_item_id
- reason = MAX_FIX_ROUNDS

Action:

`ESCALATE_SPLIT`

The repair process is suspended in BOUNDED_FIX.

The remaining work must be split into independently tracked work items.

### 8.2 Repeated error fingerprint

A fingerprint is supplied by the upstream evidence producer.

The same fingerprint in two consecutive repair rounds triggers
a strategy change.

Required evidence:

- action = CHANGE_STRATEGY
- strategy_id
- AntiPattern artifact path
- AntiPattern artifact SHA-256
- AntiPattern producer

The second occurrence must not be treated as permission to retry
the same strategy.

The action is idempotent for the same event identity.

### 8.3 Defect-vector stagnation

Three consecutive independent review vectors without improvement
trigger a strategy change.

Action:

`CHANGE_STRATEGY`

The control loop must surface:

`CONTROL_ACTION_REQUIRED`

Stagnation takes precedence over the maximum-fix-round escalation
check. When the stagnation threshold is reached, the controller must
request a strategy change rather than invoking the maximum-round
escalation validator for that same decision.

### 8.4 Session rotation

Triggers:

- HTTP 413.
- Explicit model-control-loss signal.

Required evidence:

- MA summary artifact.
- Summary SHA-256.
- Previous session identity.
- New session identity.
- Resume mode = --new.

The current FSM state, repair count, frozen finding set,
fingerprint history and defect vector are preserved.

Execution is suspended until the new session resumes with the
verified summary.

## 9. Intake and failure-ledger ownership

The intake consumes exactly the eight captured snapshot files:

- `pull-request.json`
- `check-runs.json`
- `annotations.json`
- `review-comments.json`
- `reviews.json`
- `findings.json`
- `changed-paths.json`
- `transitions.json`

It does not consume a failure-ledger snapshot and does not create
`events.failures` entries.

The loop driver owns retry-failure ledger events and circuit-breaker
streak calculation. In particular, `RETRY_FAILURE` payloads and the
`streak >= 2 || round >= 3` circuit decision remain outside intake.
The intake only emits the captured CI/review evidence and the
per-transition status evidence described above.

## 10. Exit codes

| Exit | Verdict |
|---|---|
| 0 | PASS |
| 1 | VIOLATION |
| 2 | INCOMPLETE |

INCOMPLETE is never downgraded to PASS.

## 11. Determinism

The validator uses no current time, randomness, network requests
or GitHub API calls.

All evidence is evaluated from local JSON and artifact files.

The intake preserves source-array order when transition timestamps
tie. Status attribution uses exact head-SHA and round equality, not
timestamp proximity or array position.

## 12. Limitations

The validator verifies the structural evidence and file hashes.
It does not authenticate the identity of a human reviewer,
prove organizational independence, or independently reproduce
an upstream CI provider's assertions.

The upstream evidence producer is responsible for generating
truthful CI and review records.

Missing required evidence remains INCOMPLETE.

The validator does not infer that a model is near a 413 threshold.
Session rotation is triggered by an observed 413 or an explicit
model-control-loss signal.

A hash proves byte identity, not the truthfulness of the artifact.
