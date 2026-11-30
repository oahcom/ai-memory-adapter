# Convergence Control Contract v1

## 1. Purpose

This contract provides deterministic, offline-verifiable workflow
convergence control.

It consists of:

- Finite-state machine.
- Componentwise monotonic defect-vector ratchet.
- Immutable frozen finding set.
- Bounded repair rounds.
- Error fingerprint circuit breaker.
- Session rotation circuit breaker.
- Independent review evidence.

The executable validator is `convergence-gate`.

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

Every event must have a verifiable artifact.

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

## 6. Frozen findings

Finding identity:

`severity|code|path`

Canonicalization:

1. Construct identity strings.
2. Sort lexicographically.
3. Reject duplicate identities.
4. Join using LF without a trailing LF.
5. Hash UTF-8 bytes using SHA-256.

The first transition into BOUNDED_FIX freezes the finding identities
and their associated repository paths.

The frozen set is immutable for the entire repair workflow.

Allowed re-review:

- Verify whether an original finding has been resolved.
- Check the current diff for a newly introduced regression.

Forbidden re-review:

- Introduce a new finding identity.
- Add a new subjective MINOR.
- Modify an unauthorized path.
- Replace the original finding baseline.

A regression is a new violation introduced by the current diff
relative to the frozen base evidence.

## 7. Circuit breakers

### 7.1 Maximum fix rounds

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

### 7.2 Repeated error fingerprint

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

### 7.3 Session rotation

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

## 8. Exit codes

| Exit | Verdict |
|---|---|
| 0 | PASS |
| 1 | VIOLATION |
| 2 | INCOMPLETE |

INCOMPLETE is never downgraded to PASS.

## 9. Determinism

The validator uses no current time, randomness, network requests
or GitHub API calls.

All evidence is evaluated from local JSON and artifact files.

## 10. Limitations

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