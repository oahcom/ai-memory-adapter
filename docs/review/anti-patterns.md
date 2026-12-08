# Anti-Patterns: Review Taxonomy and Operating Contract

## 1. Purpose and operating mode

This document defines the review taxonomy, machine-checkable boundaries, human-review obligations, and evidence requirements for anti-pattern findings.

The checker is an advisory static-analysis gate. Its default mode reports findings without failing the command. Strict mode returns a non-zero exit code when findings exist. A clean checker run is not proof that the implementation is correct: reviewers must still answer the human-review checklist and verify the relevant source, runtime behavior, and authoritative state.

The taxonomy has exactly four formal classes. Their IDs are stable identifiers and must not be renamed, reordered, merged, or repurposed:

- `AP-UNREACHABLE`
- `AP-ERROR-RELABEL`
- `AP-STALE-SNAPSHOT`
- `AP-CONTRACT-DRIFT`

A finding ID is emitted as `<class>/<rule>`. The class portion must exactly match one of the four stable IDs above. A rule name describes a concrete detectable manifestation and is not a replacement for its class ID. Human-only findings remain review obligations even when the checker does not emit a corresponding machine finding.

Baseline examples in this document refer to commit `f16a8f3f93eac92ffcec5ff834bd499f05124e66`.

## 2. Severity vocabulary

| Severity | Meaning | Operating rule |
|---|---|---|
| `BLOCKER` | Direct violation of an explicit, binding contract or invariant that can invalidate persisted data or required behavior. | Must be resolved or explicitly dispositioned before approval. |
| `MAJOR` | A material correctness defect, including unreachable production logic, loss of error meaning, or a decision made from stale state. | Requires a code fix or evidence-backed reviewer disposition. |
| `NOTICE` | A lower-confidence, lower-impact, or advisory finding that still merits review. | Must be examined; it is not automatically harmless. |

Severity is assigned according to the class and the concrete rule:

| Class | Rule | Default severity |
|---|---|---|
| `AP-UNREACHABLE` | `dead-const` | `MAJOR`, except a reference occurring only in a formatting capture, which is `NOTICE` |
| `AP-UNREACHABLE` | `dead-enum-variant` | `MAJOR` |
| `AP-UNREACHABLE` | `dead-migration-path` | `MAJOR` |
| `AP-UNREACHABLE` | `single-iteration-loop` | `MAJOR` |
| `AP-UNREACHABLE` | `unreachable-branch` | Human-assigned; normally `MAJOR` when production behavior is silently bypassed |
| `AP-ERROR-RELABEL` | `error-relabel` | `MAJOR` |
| `AP-STALE-SNAPSHOT` | `event-payload-authority` | `MAJOR` |
| `AP-CONTRACT-DRIFT` | `must-not-constraint` | `BLOCKER` |
| `AP-CONTRACT-DRIFT` | Other explicit contract violations | `BLOCKER` or `MAJOR`, according to the violated contract's impact |

A finding's severity does not determine whether a checklist item can be skipped. Every required checklist item must receive an evidence-backed answer.

## 3. Four formal anti-pattern classes

### 3.1 `AP-UNREACHABLE` — 不可达分支

**Definition:** Production logic, a declared value, a migration path, or a loop body is present in source but cannot perform its apparent intended work under the actual control flow or use sites.

**Machine-detectable forms and checker boundaries:**

- `dead-const`: detects eligible Rust constant declarations under `src/**/*.rs` with no qualifying code reference in the scanned production Rust corpus. The declaration itself is not a use. Comments and string literals are not code references. A formatting capture such as `format!("{NAME}")` is treated as a string/formatting reference and is limited to `NOTICE`/low confidence. This is a lexical reference check, not proof of runtime use.
- `dead-enum-variant`: detects only the recognized `RecordKind::AntiPattern` variant in `src/review_context.rs` when it is excluded by the recognized `is_allowed_reviewer_finding` predicate while `RecordKind::Finding` is allowed. This is not a general enum reachability analysis.
- `dead-migration-path`: detects the recognized `load_state` or `load_scheduler_state` Python function when its syntax tree contains a call to `_migrate_state` or `migrate_state` and a call to `atomic_write` or `write_state`. It reports the migration call site. This narrow syntactic rule does not establish execution order, branch feasibility, or whether persistence is actually reached.
- `single-iteration-loop`: scans Python files under `scripts/` for `for` loops whose iterator is a direct `range(...)` call. It reports only when the loop body has no `continue` and either the loop target is not read in the body or the `range(...)` arguments contain `RETRIES` or `ATTEMPTS` (case-insensitive). Other iterator forms, including `for item in items`, `for index, left in enumerate(...)`, and `while`, are outside this rule. Nested loops and nested function bodies are not treated as the containing loop's `continue` or target use.
- `unreachable-branch`: a human-review form covering branches that are unreachable because of guards, state invariants, caller constraints, feature configuration, or control flow not proven by the machine patterns above. There is no general machine detector for this rule.

**Human-only portion and why:** Reviewers must trace cross-function control flow, callers, feature gates, macro expansion, generated code, runtime iterator behavior, and whether a loop or branch is reachable under real inputs. Textual occurrence counts cannot establish semantic use or reachability. Rust macros, generated code, conditional compilation, and indirect references can hide uses from a source scanner. The loop rule is deliberately limited to a small Python AST pattern; it does not determine the runtime cardinality of arbitrary iterators or prove that a retry operation is reachable.

**Real counterexamples at `f16a8f3`:**

- `src/convergence.rs:7`: `REPEATED_FINGERPRINT_LIMIT` is a dead production constant and is reported as `dead-const`.
- `src/review_context.rs:150`: `RecordKind::AntiPattern` is the explicitly excluded enum variant and is reported as `dead-enum-variant`.
- `scripts/workitem_scheduler.py:582`: the recognized migration path is reported as `dead-migration-path`.

**Positive examples:**

- A constant referenced by executable production code in the same file or another production Rust file is not reported as dead.
- An enum variant admitted by the relevant predicate is not reported by the narrow `RecordKind::AntiPattern` rule.
- A migration function without both recognized migration and persistence calls is not reported by `dead-migration-path`.
- `for item in items` and `for index, left in enumerate(active_writers)` are ordinary iterable loops and are not reported by `single-iteration-loop`.
- A `range(...)` retry loop containing a `continue` is excluded from the single-iteration heuristic.

**Finding level:** `dead-const`, `dead-enum-variant`, and `dead-migration-path` are `MAJOR` by default. A formatting-capture-only constant reference is `NOTICE`/low confidence. `single-iteration-loop` is `MAJOR`. A human-confirmed production branch that silently bypasses required behavior is normally `MAJOR`.

### 3.2 `AP-ERROR-RELABEL` — 错误被翻译成预期内状态

**Definition:** An implementation discards the original failure identity and translates it into an error or state whose name denotes an expected, in-band, retryable, conflicting, or otherwise materially different condition.

**Machine-detectable form and checker boundaries:**

- Rule: `error-relabel`.
- Rust detection is limited to `.map_err(|_| X)` where the closure explicitly discards its error argument and the final target name matches one of `InProgress`, `Conflict`, `Busy`, `AlreadyExists`, `NotFound`, `Mismatch`, `Locked`, `Retry`, or `Unavailable`, case-insensitively.
- Python detection is limited to an `except` handler containing a direct `raise B` or `raise B(...)` statement where the raised target name matches the same list, case-insensitively.
- Rust scanning is limited to the source files under `src/`. Python scanning excludes test, fixture, build, and virtual-environment directories. Python detection uses parsed `try`/`except` syntax and does not infer conversions hidden behind helper calls.
- Other `map_err` forms, including closures that preserve or use the original error argument, are not reported by this rule. Other Python exception conversions whose target name does not match the list are not reported.
- The rule is a narrow syntactic warning. It does not prove that every matching conversion is semantically wrong, nor does it detect every possible error relabel.

**Human-only portion and why:** Reviewers must trace the original error source, the conversion site, the caller's handling, and the observable result. Whether an error is truly expected, recoverable, retryable, or equivalent to another error depends on API and domain semantics that cannot be established from syntax alone. Reviewers must inspect `serde` conversions, macro-generated conversions, wrappers, helper functions, and caller behavior. A same-named error variant may be legitimate if the conversion is explicitly part of the operation's contract and preserves all material information.

**Real counterexamples at `f16a8f3`:**

- `src/broker_store.rs:552`, `src/broker_store.rs:555`, `src/broker_store.rs:560`, and `src/broker_store.rs:642`: `AuthorityError::Unavailable` is reported by `error-relabel`. These conversions map underlying storage errors to a dependency-unavailable state. This is an expected in-band state relabel in the current design; reviewers must read the original error source, conversion context, caller behavior, and observable contract to confirm whether the conversion is semantically equivalent and preserves sufficient diagnostic information. The syntactic finding is retained and must not be silently dismissed merely because the target state is expected.
- `src/review_verdict.rs:180`: `verify_context_hash(...).map_err(|_| ReviewVerdictError::ContextHashMismatch)` discards the original error and maps it to `ContextHashMismatch`. This is also reported by `error-relabel`; verify the exact source line against the checked-out `f16a8f3` tree when reproducing the baseline.
- The recorded so-mcp `#294` case is an additional example: an `IntegrityError` is translated into `RotationInProgress`, turning an integrity failure into an in-progress state. This is a semantic error-relabel example; the machine rule only detects it when it appears in one of the supported syntactic forms.

**Positive example:** Preserve the original error category and relevant context through explicit variant matching or a typed `ContextVerification` result. A `map_err(|err| StorageError::Storage(err))` conversion that retains the source error is not reported by this rule. A Python handler that raises `ValueError(...) from exc` is not reported because `ValueError` is not one of the expected/in-band target names.

**Finding level:** `MAJOR`.

### 3.3 `AP-STALE-SNAPSHOT` — 判定读缓存快照而非当前权威状态

**Definition:** A decision that must reflect current authoritative state is instead made from a mutable event-payload field or cached snapshot that may be stale.

**Machine-detectable form and checker boundaries:**

- Rule: `event-payload-authority`.
- The checker scans only direct files in `.github/workflows/` with `.yml` or `.yaml` suffixes.
- A candidate must contain a `github.event.<path>` reference whose path matches one of the ten mutable fields in Section 6: `body`, `head.sha`, `base.sha`, `state`, `mergeable`, `labels`, `title`, `user.login`, `closed`, or `merged`. Intermediate path segments are permitted; the matched path must end in one of these whitelist fields.
- If the same workflow file contains `gh api`, `api.github.com`, or `github.rest.pulls.get`, the checker treats that as an authoritative API-read marker and emits no finding for that file.
- `workflow_run.id`, `pull_requests[0].number`, and other identity fields are not in the mutable-field whitelist and do not independently trigger this rule.
- The detector is a file-level syntactic heuristic. It does not prove that the mutable event field controls a decision, that the API read actually returns the needed field, or that the API result is used after the read. The presence of an API marker anywhere in the same file suppresses the candidate; reviewers must verify that the read is correctly ordered and authoritative.

**Human-only portion and why:** Reviewers must establish the freshness and authority requirements of the operation, identify whether a fresh API read occurs before the decision, and verify rerun semantics. Event payloads can be valid immutable evidence for the event that triggered a workflow, but they are not automatically authoritative for the current state at rerun or execution time. The meaning of “current” depends on the operation's timing and contract. The detector cannot reason about YAML expressions, shell indirection, reusable workflows, composite actions, or whether an API call actually governs the decision.

**Real counterexample at `f16a8f3`:**

- AIMB `#1753` and `#1878` record workflows using `github.event.pull_request.body` as the decision source where current pull-request body state is required. The body field is mutable and belongs to the Section 6 whitelist. These cases demonstrate why a mutable event payload must not be treated as authoritative merely because it is present in the triggering event.

**Positive example:** Use the event payload to identify the workflow run or pull request, then fetch current authoritative pull-request state and make the mutable-state decision from that fresh result. A workflow that reads `workflow_run.id` or `pull_requests[0].number` only to identify the run or pull request is not a stale-snapshot finding. A workflow file containing a mutable body reference and a same-file authoritative API-read marker is not emitted by this narrow detector, but reviewers must still verify that the fetched value is the one actually used for the decision.

**Finding level:** `MAJOR`.

### 3.4 `AP-CONTRACT-DRIFT` — 实现违反自己声明的契约

**Definition:** Implementation behavior, persistence constraints, or control flow contradicts an explicit contract declared by the same system or by a binding integration specification.

**Machine-detectable forms and checker boundaries:**

- Rule: `must-not-constraint`.
- The checker detects the supported DDL pattern that creates `UNIQUE(work_item_id, content_hash)` when the review document contains the corresponding explicit prohibition.
- The DDL check is deliberately bounded to recognized `CREATE TABLE` statements in Rust files directly under `src/storage/` and supported SQL text extraction. SQL comments are excluded from evidence; Rust string content is retained for inspection.
- A match is tied to the explicit prohibition documented in the contract. The checker does not claim to understand arbitrary SQL semantics, dynamically assembled DDL, every database migration mechanism, or all equivalent constraints.
- Other contract drift, including violations expressed only in prose, API behavior, or distributed-system semantics, requires human review and has no general machine detector.

**Human-only portion and why:** Reviewers must interpret natural-language `MUST`, `MUST NOT`, and equivalent normative language; determine whether an implementation is behaviorally equivalent to a prohibited operation; and trace effects across code, database migrations, runtime configuration, and external interfaces. A string or syntax match alone cannot establish the complete semantic effect of an implementation.

This class also covers the **表象补丁 / 破坏原设计意图（Symptom-Patch / Design-Intent Erosion）** anti-pattern: patching surface symptoms or adding defensive bloat/workarounds without first reading and understanding the existing code's original design intent, boundary contracts, and architectural invariants (e.g., relaxing Fail-Closed guards, silently degrading v0.2 envelopes into v0.1 tables, or bypassing caller/callee invariants). Reviewers must verify that any behavioral or boundary change is backed by explicit contract justification rather than an ad-hoc workaround.

**Real counterexample at `f16a8f3`:**

- `src/storage/sqlite.rs:320` and `src/storage/sqlite.rs:363`: prohibited content-hash-based write uniqueness constraints are present in the SQLite schema.
- `docs/integration/session-ops-contract-v0.2.md:1127`: the binding contract explicitly states that `UNIQUE(work_item_id, kind, content_hash)` or an equivalent content-hash-based write uniqueness constraint must not be enforced.

**Positive example:** Store the relevant records without imposing the prohibited content-hash-based write uniqueness constraint, and enforce only the uniqueness or idempotency properties that the contract actually permits. A schema that does not introduce the prohibited constraint and whose write path preserves the declared contract is not a `must-not-constraint` finding.

**Finding level:** `must-not-constraint` is `BLOCKER`. Other explicit contract violations are `BLOCKER` or `MAJOR`, according to their impact.

## 4. JSON output contract

The JSON output is a stable machine-readable report. The top-level object contains exactly these keys:

- `schema`
- `root`
- `total_findings`
- `truncated`
- `summary`
- `findings`

`schema` identifies the report format as `anti-pattern-checker-v5`. `root` identifies the scanned repository root. `total_findings` is the total number of findings before any output truncation. `truncated` indicates whether the emitted finding list was truncated; the current checker always emits `false`. `summary` contains finding counts grouped by severity. `findings` contains the emitted finding records.

Each finding contains exactly these six keys:

- `id`
- `file`
- `line`
- `severity`
- `confidence`
- `message`

`id` is the stable `<class>/<rule>` identifier. `file` is repository-relative. `line` is the source line number. `severity` uses only `BLOCKER`, `MAJOR`, or `NOTICE`. `confidence` describes the syntactic confidence level. `message` describes the finding.

Consumers must not infer a new class from a rule name or rely on finding order. Consumers must tolerate future output truncation and use `total_findings` and `truncated` to understand report completeness.

## 5. Stable-ID required checklist

Checklist IDs are permanent review references. Do not renumber, reorder, reuse, or silently delete an ID. Additions must use a new ID within the relevant class. Every item must be answered with evidence or explicitly marked incomplete under Section 7.

### `AP-UNREACHABLE` — AP1

- **AP1-Q1 — 机器可判:** Have all `dead-const` findings been checked against executable production-code references, including same-file and cross-file references?
- **AP1-Q2 — 人读必答:** Have macro expansions, generated code, conditional compilation, and indirect references been checked for uses invisible to the scanner?
- **AP1-Q3 — 机器可判:** Has the `dead-enum-variant` finding been checked against the exact recognized variant and the `is_allowed_reviewer_finding` exclusion predicate?
- **AP1-Q4 — 机器可判:** Has each `dead-migration-path` finding been checked for the recognized migration and persistence call patterns?
- **AP1-Q5 — 机器可判:** Have Python `range(...)` loops without `continue` been checked using the implemented unused-target or `RETRIES`/`ATTEMPTS` bound heuristic?
- **AP1-Q6 — 人读必答:** Have callers, guards, feature gates, runtime inputs, cross-function control flow, and actual loop cardinality been examined for unreachable branches?

### `AP-ERROR-RELABEL` — AP2

- **AP2-Q1 — 机器可判:** Have Rust `.map_err(|_| X)` targets been checked against the implemented expected/in-band target-name list?
- **AP2-Q2 — 机器可判:** Have Python `except` handlers with direct `raise B` or `raise B(...)` statements been checked against the same target-name list?
- **AP2-Q3 — 人读必答:** Does every error conversion preserve the original failure category and enough context for diagnosis?
- **AP2-Q4 — 人读必答:** Have callers and downstream consumers been traced to verify that the converted result cannot hide a failure or change retry/terminal behavior?
- **AP2-Q5 — 人读必答:** Have `serde`, macro-generated, wrapper, and helper-function conversions been checked for loss of material error information?

### `AP-STALE-SNAPSHOT` — AP3

- **AP3-Q1 — 机器可判:** Have direct `.github/workflows/*.yml` and `*.yaml` files been checked for the exact mutable event-field whitelist?
- **AP3-Q2 — 机器可判:** Has a same-file `gh api`, `api.github.com`, or `github.rest.pulls.get` marker been checked before treating an event-payload match as a finding?
- **AP3-Q3 — 人读必答:** Does every decision that requires current state use a fresh read from the authoritative source?
- **AP3-Q4 — 人读必答:** Have rerun, delayed execution, retry, concurrent-update, and reusable-workflow semantics been checked?
- **AP3-Q5 — 人读必答:** Is the event payload used only for event identity or historical evidence when the operation requires current authoritative state?

### `AP-CONTRACT-DRIFT` — AP4

- **AP4-Q1 — 机器可判:** Has every `must-not-constraint` finding been checked against the supported `CREATE TABLE` DDL pattern and the corresponding explicit prohibition?
- **AP4-Q2 — 人读必答:** Have all relevant normative contract statements, including `MUST` and `MUST NOT`, been compared with implementation behavior?
- **AP4-Q3 — 人读必答:** Have equivalent constraints, dynamically assembled SQL, migrations, and runtime persistence behavior been reviewed beyond the scanner's syntactic boundary?
- **AP4-Q4 — 人读必答:** Does the implementation preserve the contract across all affected code paths and persisted data, rather than merely avoiding the exact text pattern?

### False-positive protection — AP5

- **AP5-Q1 — 机器可判:** Are comments and string literals excluded from ordinary Rust code-reference counts, while supported Rust string-literal content is retained for the DDL contract check?
- **AP5-Q2 — 机器可判:** Are Rust lifetimes such as `'a` preserved as code rather than mistaken for character literals?
- **AP5-Q3 — 机器可判:** Are formatting-capture-only constant references kept at `NOTICE`/low confidence rather than treated as ordinary executable references?
- **AP5-Q4 — 机器可判:** Are workflow identity fields excluded from the mutable event-field detector, and are files outside `.github/workflows/` excluded?
- **AP5-Q5 — 机器可判:** Are non-matching `map_err` targets and Python exception targets excluded from `error-relabel`?
- **AP5-Q6 — 人读必答:** Has every apparent false positive been validated against the actual production call path, macro expansion, generated code, and runtime semantics before disposition?

## 6. Workflow mutable-field whitelist

The following ten fields represent mutable pull-request state and must be treated as potentially stale when read from an event payload or cached snapshot for a decision that requires current authoritative state:

1. `.body`
2. `.head.sha`
3. `.base.sha`
4. `.state`
5. `.mergeable`
6. `.labels`
7. `.title`
8. `.user.login`
9. `.closed`
10. `.merged`

The following fields are identity fields, not mutable-state fields, and must not independently trigger `AP-STALE-SNAPSHOT`:

- `workflow_run.id`
- `pull_requests[0].number`

Identity fields can be used to locate the workflow run or pull request and perform an authoritative read. Their presence does not make the associated mutable fields authoritative. A workflow must fetch current state before making a decision that depends on any of the ten mutable fields.

The checker suppresses a candidate if the same workflow file contains one of its recognized API-read markers. This is only a syntactic suppression condition; it does not prove that the API response is fresh, complete, correctly scoped, or used as the decision source.

## 7. Incomplete evidence and verdict mapping

A required checklist item is incomplete if it has no answer, has no supporting evidence, or cannot be verified against the relevant source head and context hash.

If any required item has no answer, no evidence, or the relevant head and context hash cannot be confirmed, the result must be:

`VerdictStatus::Incomplete`

The result must include a `reason` that identifies the missing answer, evidence, or verification prerequisite.

`NOT_CHECKED` is not a passing result and must never be interpreted as approval, successful verification, or absence of a finding. An unanswered item cannot be converted into a pass by omission, default value, or an empty evidence field.

This mapping does not add a verdict status, change the existing verdict enum, or add required fields. It uses the existing `VerdictStatus::Incomplete` and `reason` contract.

## 8. Baseline and verification

Baseline commit:

`f16a8f3f93eac92ffcec5ff834bd499f05124e66`

The findings below were re-measured against this base after the rebase.

The v8 observed baseline contains **14 findings**. The total is a measurement of this source state, not a permanent invariant; it may change as source code changes. **判定以必须命中的 5 条为准，而不是以总数为准。** The complete observed baseline is:

| Location | Rule | Severity / confidence |
|---|---|---|
| `scripts/workitem_scheduler.py:582` | `dead-migration-path` | `MAJOR` / medium |
| `src/broker_store.rs:552` | `error-relabel` — `AuthorityError::Unavailable` | `MAJOR` / high |
| `src/broker_store.rs:555` | `error-relabel` — `AuthorityError::Unavailable` | `MAJOR` / high |
| `src/broker_store.rs:560` | `error-relabel` — `AuthorityError::Unavailable` | `MAJOR` / high |
| `src/broker_store.rs:642` | `error-relabel` — `AuthorityError::Unavailable` | `MAJOR` / high |
| `src/convergence.rs:7` | `dead-const` | `MAJOR` / high |
| `src/loop_driver.rs:15` | `dead-const` — formatting capture only | `NOTICE` / low |
| `src/review_context.rs:150` | `dead-enum-variant` | `MAJOR` / high |
| `src/review_verdict.rs:180` | `error-relabel` — `ReviewVerdictError::ContextHashMismatch` | `MAJOR` / high |
| `src/rotate/mod.rs:11` | `dead-const` | `NOTICE` / medium |
| `src/rotate/mod.rs:12` | `dead-const` | `NOTICE` / medium |
| `src/rotate/mod.rs:14` | `dead-const` | `NOTICE` / medium |
| `src/storage/sqlite.rs:320` | `must-not-constraint` | `BLOCKER` / high |
| `src/storage/sqlite.rs:363` | `must-not-constraint` | `BLOCKER` / high |

The five mandatory baseline hits are:

1. `src/convergence.rs:7` — `dead-const`
2. `src/review_context.rs:150` — `dead-enum-variant`
3. `scripts/workitem_scheduler.py:582` — `dead-migration-path`
4. `src/storage/sqlite.rs:320` — `must-not-constraint`
5. `src/storage/sqlite.rs:363` — `must-not-constraint`

These five findings must remain present. Other findings, including the four `AuthorityError::Unavailable` findings and the `ReviewVerdictError::ContextHashMismatch` finding, are part of the observed 14-finding baseline and must be evaluated against their source and semantics. The four `AuthorityError::Unavailable` hits require human review as described in Section 3.2; they must not be silently removed from the baseline.

The following are expected not to be reported by `dead-const`:

- `src/context/compile.rs`
- `src/rotate/mod.rs` constants that have production-code references; the three NOTICE entries above are the recorded exceptions and must not be mistaken for additional false positives
- `src/storage/content_hash.rs`
- `src/storage/typed_memory.rs`

The test suite contains **40 tests**. The recorded verification result for v8 is:

