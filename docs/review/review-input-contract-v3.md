# Review Input Contract v3

- Contract ID: `MA-REVIEW-INPUT-V3`
- Schema: `3`
- Status: Normative
- Applies to: `oahcom/ai-memory-adapter`
- Required review mode: Independent, head-bound, fail-closed
- Supersedes: Review input arrangements v1 and v2

## 1. Normative principles

1. A review is valid only for one exact `repository_id`, `base_sha`, `head_sha`, `context_hash`, reviewer account, reviewer session, and reviewer conversation.
2. Every evidence item must have an identifiable producer, provenance, and head binding.
3. Missing evidence is never equivalent to successful verification.
4. `VerdictStatus` remains exactly `COMPLETE`, `INCOMPLETE`, and `NOT_INDEPENDENT`.
5. No implementation may convert an existing `INCOMPLETE` condition into `COMPLETE`.
6. A pre-merge approval does not establish post-merge convergence.
7. Unknown provenance, stale evidence, invalid hashes, malformed reports, and incomplete required answers fail closed.

## 2. Input schema and structural evolution

The v3 review input consists of exactly three evidence classes:

| Class | Artifact | Producer | Authority |
|---|---|---|---|
| A | Frozen Specification | Implementer freezes; reviewer consumes | Frozen contract |
| B | `04-repo-context.md` | Read-only Git repository context generator | Exact Git HEAD bytes |
| C | Git Diff + deterministic outputs | Git produces Diff; trusted CI/test runner produces checks | Exact base/head pair |

Existing public Rust types evolve in place:

- `ReviewContextInput` gains `repo_context: Option<EvidenceDocument>`, `session_attestation: Option<ReviewerSessionAttestation>`, and independently supplied research-scope inputs: `target_revision`, `approved_prompt_digest`, `allowed_paths`, and `changed_paths` (alongside its `work_item_id`).
- `ReviewerContext` gains mandatory `repo_context: EvidenceDocument`, `session_attestation: ReviewerSessionAttestation`, and the complete `research_scope` binding. These scope fields are included in `context_hash`; `REVIEW_CONTEXT_SCHEMA_VERSION` remains `3`.
- `ReviewIdentity` retains all existing fields and validation semantics.
- `EvidenceSource` gains `RepoContext`.
- `ReviewContextError` gains `MissingRepoContext` and `IncompleteAntiPatternEvidence`.
- `ReviewVerdict` gains structured human checklist answers.
- `ReviewVerdict` retains its three existing statuses and existing required fields.

The two integration-test construction helpers in `tests/review_context.rs` and `tests/review_verdict.rs` must populate the new fields.

There is no legacy compiler entry point. Missing v3 fields produce `INCOMPLETE` evidence or a compilation error. A caller must not construct a usable `ReviewerContext` without RepoContext or its independently supplied research scope. Reviewer validation recomputes the v1 scope digest from these fields using the loop-side domain, tuple serialization, and sorted path lists; the digest in a research artifact is never an authority for its own expected scope. A research artifact is optional under this v3 contract. If present, it must be valid and READY for its classification; a `DEEP_RESEARCH` artifact additionally requires independently visible mandatory evidence and acceptance-criteria evidence. Absence of an artifact alone does not invalidate a Complete verdict.

## 3. Evidence class A: Frozen Specification

### 3.1 Content boundary

Frozen Specification contains the complete binding requirements for the work item:

- Scope and exclusions.
- Required behavior.
- Invariants.
- Acceptance criteria.
- Required tests.
- Explicit non-goals.
- Relevant contract references.
- Original design intent, affected boundary contracts, and preserved invariants (with explicit justification if intentionally altered).

It must not contain an implementation's self-reported success as evidence.

### 3.2 Producer

The implementer freezes the specification before implementation review. The reviewer consumes the frozen bytes.

### 3.3 Head binding

`EvidenceDocument` must have:

- `source = FrozenSpecification`
- non-empty `content`
- non-empty `source_ref`

The frozen specification is associated with the review through the containing `ReviewerContext`, whose `head_sha` is the reviewed implementation head.

### 3.4 Hashing

The complete serialized `EvidenceDocument` is included in the mandatory context payload and therefore in `context_hash`.

A change to the specification changes `context_hash`.

## 4. Evidence class B: RepoContext

### 4.1 Content boundary

`04-repo-context.md` contains read-only source material from the exact reviewed Git head.

It supplies:

- Existing implementation relevant to the frozen specification.
- Existing regression tests relevant to the implementation.
- Unchanged code paths referenced by the contract.
- Relevant type definitions and callers.
- File line counts.
- Per-file SHA-256 digests.
- Exact source line anchors.
- Explicit truncation metadata, if applicable.

It supplements the Diff. It does not replace, reinterpret, or summarize the Diff.

### 4.2 Producer and authority

Only `tools/repo_context_builder.py` may generate this artifact for a v3 review.

The generator obtains bytes exclusively through:

`git show <head_sha>:<path>`

It must reject:

- Files outside the explicit requested path list.
- Files absent at the requested Git head.
- Binary files.
- Non-UTF-8 files.
- Invalid Git object identifiers.
- Source material supplied from the working tree rather than Git objects.
- Extracted source that does not match the corresponding Git object.

An implementer cannot supply free-form replacement text.

### 4.3 Required metadata

Every artifact must contain:

- Repository HEAD SHA.
- Generator version.
- Complete requested path list.
- Complete file SHA-256 summary table.
- Original line counts.
- Extracted line intervals.
- Explicit truncation markers and omitted original line intervals.

The file SHA-256 is computed over the original complete Git blob bytes, not the extracted text.

### 4.4 Head binding

The Rust representation is:

- `source = RepoContext`
- `head_sha = Some(input.head_sha)`
- `base_sha = None`
- `source_ref` identifies the generated artifact and its generator version.

A missing RepoContext returns `MissingRepoContext`.

A RepoContext with another head returns `HeadShaMismatch`.

A RepoContext whose source is not `RepoContext` returns `UntrustedSource`.

### 4.5 Budget

The generator's default maximum artifact size is 100,000 bytes.

The absolute maximum is 200,000 bytes.

The generator must reject an invalid maximum and must never silently remove mandatory metadata.

When truncation is necessary:

1. Preserve the complete SHA-256 summary table.
2. Preserve the complete requested path list.
3. Preserve every file heading.
4. Preserve the first and last extracted source lines.
5. Preserve explicit original line numbers.
6. Preserve the omitted interval.
7. Truncate only the middle of an individual source excerpt.
8. Reject the generation if mandatory metadata alone exceeds the budget.

The Rust context compiler independently applies its character budget. RepoContext is mandatory material and cannot be displaced by findings.

### 4.6 Explicit exclusions

RepoContext must not contain:

- Implementer self-description.
- Chat transcripts.
- Session summaries.
- Implementation explanations or defenses.
- Patch fragments.
- Review verdicts.
- Assertions beginning with or equivalent to "I think".
- Unverified external source material.

### 4.7 Verification

The reviewer recomputes each complete file digest from Git and compares it with the artifact summary.

The reviewer also verifies each extracted line interval against the corresponding Git blob.

Any mismatch rejects the artifact.

`--check` must exit `2` on a mismatch.

## 5. Reviewer session attestation

### 5.1 Required structure

`ReviewerSessionAttestation` contains:

- `reviewer_session_id`
- `implementer_session_id`
- `reviewer_account_id`
- `implementer_account_id`
- `new_session_requested`
- `session_created_by_new`
- `conversation_id`
- `implementer_conversation_id`
- `reviewed_head_sha`
- `context_hash`
- `attestation_hash`

### 5.2 Required invariants

The following must all hold:

```text
reviewer_session_id != implementer_session_id
reviewer_account_id != implementer_account_id
conversation_id != implementer_conversation_id
new_session_requested == true
session_created_by_new == true
reviewed_head_sha == expected_head
context_hash != empty
attestation_hash == SHA256(canonical_attestation_without_attestation_hash)
```

The attestation's four identity fields must exactly equal the corresponding fields in `ReviewIdentity`.

A false boolean is not evidence of independent session creation.

### 5.3 Verification order

The verification order is fixed:

1. Validate non-empty identity and conversation identifiers.
2. Compare account identifiers.
3. Compare session identifiers.
4. Compare conversation identifiers.
5. Verify both new-session booleans.
6. Validate `reviewed_head_sha`.
7. Compare `reviewed_head_sha` with the expected head.
8. Recompute the attestation hash.
9. Cross-check all identity fields against `ReviewIdentity`.
10. Include the verified attestation in the context hash.

Failure mapping:

| Failure | Error |
|---|---|
| Shared account | `SharedAccount` |
| Shared session | `SharedSession` |
| Failed new-session proof | `UnverifiedSessionCreation` |
| Different attestation head | `HeadShaMismatch` |
| Invalid or empty hash | `ContextHashMismatch` |

### 5.4 Rebinding every round

Every independent review round must create a new reviewer session using the explicit `--new` operation.

The newly created session must produce a new attestation.

An attestation from an earlier round cannot be reused.

The validity expression is:

```text
valid(attestation, context) =
    verify_reviewer_session_attestation(attestation, context.head_sha).is_ok()
    AND attestation.context_hash == context.context_hash
    AND attestation.reviewer_session_id == context.reviewer_session_id
    AND attestation.reviewer_account_id == context.reviewer_account_id
```

Any head drift invalidates the old attestation:

```text
attestation.reviewed_head_sha != current_head_sha
    => invalid
```

The fact that a new conversation was requested is not, by itself, proof that the new conversation was created. Both booleans and the independently bound identifiers are required.

### 5.5 Isolation disclosure

The reviewer must explicitly disclose:

> This review establishes conversation/context isolation only. It does not establish multi-model consensus, independent model consensus, or independent professional certification. It does not replace R3 professional review.

This disclosure is a required human checklist answer.

## 6. Evidence class C: Pre-merge and post-merge

### 6.1 Pre-merge

Pre-merge evidence is bound to the exact PR head.

It consists of:

- Frozen Specification.
- RepoContext.
- Base-to-head Diff.
- Trusted deterministic checks.
- Valid reviewer attestation.
- Required AP checklist answers.
- Reviewer findings and evidence references.
- Original design intent and affected boundary contracts/invariants summary (with explicit justification if intentionally altered).

Pre-merge review must not require:

- Merge-commit SHA.
- Merge-commit check-runs.
- `rebase_integrity.new_head`.

These facts do not exist reliably before merging.

Their absence cannot make an otherwise complete pre-merge review incomplete.

The existing `merge_gate_eligible` remains a pre-merge decision.

It requires:

```text
status == Complete
AND verdict == Approve
AND validate_for_context(...) == Ok
```

It does not require post-merge evidence.

### 6.2 Post-merge

Post-merge evidence is represented independently by `PostMergeEvidence`.

It contains:

- A `MergeReceipt`.
- `merge_commit_sha`.
- `merge_commit_check_runs`.
- `rebase_integrity_new_head`.
- `reviewed_head_sha`.
- `context_hash`.
- `observed_target_head_sha`.

The field `rebase_integrity_new_head` is the explicit Rust representation of `rebase_integrity.new_head`.

### 6.3 Producer and timing

The post-merge verifier is a separate coordinator/gate role.

It runs only after the authoritative merge receipt has been retrieved and the target branch has been observed.

It must not reuse the pre-merge reviewer decision as proof of merge convergence.

The evidence producer must obtain:

1. The authoritative merge receipt.
2. The actual merge commit SHA.
3. Check-runs attached to that merge commit.
4. The observed target branch head.
5. The rebase integrity result.

### 6.4 Post-merge verification

All conditions must hold:

- Receipt exists.
- Merge commit exists.
- Merge commit SHA is a valid Git SHA.
- Merge commit check-runs are complete.
- Every required merge-commit check is successful.
- `MergeReceipt.ci_completed == true`.
- `MergeReceipt.ci_success == true`.
- `target_branch_contains_merge == true`.
- `observed_head_sha` matches the authoritative observed target head.
- `rebase_integrity_new_head` is present.
- `rebase_integrity_new_head == observed_head_sha`.
- `reviewed_head_sha` and `context_hash` identify the pre-merge review being closed.
- Merge receipt and rebase evidence are internally consistent.

PR-head CI cannot substitute for merge-commit CI.

A successful pre-merge `merge_gate_eligible` does not imply post-merge convergence.

### 6.5 Failure behavior

Post-merge evidence missing or invalid means:

```text
post_merge_convergence_eligible == false
```

The verifier returns a diagnostic `PostMergeEvidenceError`.

The gate must not report convergence and must not issue a successful closure result.

This failure does not rewrite the original pre-merge verdict.

The two gates are independent:

```text
pre_merge = merge_gate_eligible(...)
post_merge = post_merge_convergence_eligible(...)
```

## 7. Anti-pattern checklist integration

### 7.1 Checklist source

The authoritative checklist is `docs/review/anti-patterns.md` §5–§7.

The checklist has 26 stable question IDs.

The existing `RecordKind::AntiPattern` filtering behavior remains unchanged. AP answers are not inserted into reviewer findings.

### 7.2 Machine-checkable questions

The following questions require deterministic evidence:

| Question IDs | Required evidence |
|---|---|
| AP1-Q1, AP1-Q3, AP1-Q4, AP1-Q5 | Checker report and rule-specific completion record |
| AP2-Q1, AP2-Q2 | Checker report and rule-specific completion record |
| AP3-Q1, AP3-Q2 | Checker report and workflow detector completion record |
| AP4-Q1 | Checker report and DDL rule completion record |
| AP5-Q1 through AP5-Q5 | Checker report and corresponding detector completion record |

The `DeterministicCheck.check_id` convention is:

```text
ap-checker-v5/report
ap-checker-v5/AP1-Q1
ap-checker-v5/AP1-Q3
ap-checker-v5/AP1-Q4
ap-checker-v5/AP1-Q5
ap-checker-v5/AP2-Q1
ap-checker-v5/AP2-Q2
ap-checker-v5/AP3-Q1
ap-checker-v5/AP3-Q2
ap-checker-v5/AP4-Q1
ap-checker-v5/AP5-Q1
ap-checker-v5/AP5-Q2
ap-checker-v5/AP5-Q3
ap-checker-v5/AP5-Q4
ap-checker-v5/AP5-Q5
```

Each check must contain:

- The exact command.
- The trusted executor.
- Completion state.
- Exact reviewed head SHA.
- The stable question ID.
- The source report reference.

The report check must preserve the checker JSON, including:

- `schema = anti-pattern-checker-v5`
- `total_findings`
- `truncated`
- `findings`

The report must verify the five baseline rule/path pairs:

| Rule | Required path |
|---|---|
| `dead-const` | `src/convergence.rs` |
| `dead-enum-variant` | `src/review_context.rs` |
| `dead-migration-path` | `scripts/workitem_scheduler.py` |
| `must-not-constraint` | `src/storage/sqlite.rs` |
| `must-not-constraint` | `src/storage/sqlite.rs` |

Both SQLite occurrences must be present.

The baseline check uses stable rule and path identity, not permanent source line numbers.

`total_findings` alone is insufficient. `truncated` must be false, and all five required rule/path occurrences must exist.

### 7.3 Human-only questions

The following IDs require explicit Reviewer answers:

```text
AP1-Q2
AP1-Q6
AP2-Q3
AP2-Q4
AP2-Q5
AP3-Q3
AP3-Q4
AP3-Q5
AP4-Q2
AP4-Q3
AP4-Q4
AP5-Q6
```

Each answer must contain:

- Stable question ID.
- Non-empty answer.
- At least one evidence reference.
- Evidence bound to the current head and context hash.

The reviewer must not use `NOT_CHECKED`, an empty answer, or a generic statement such as "reviewed" as a passing answer.

### 7.4 Verdict mapping

Missing machine evidence:

```text
VerdictStatus::Incomplete
reason: "Missing AP checklist machine evidence: APx-Qy"
```

Missing human answer:

```text
VerdictStatus::Incomplete
reason: "Missing AP checklist human answer: APx-Qy"
```

Missing evidence reference:

```text
VerdictStatus::Incomplete
reason: "Missing AP checklist evidence: APx-Qy"
```

Multiple failures must list every missing question ID.

A `COMPLETE` verdict requires all 26 checklist items.

### 7.5 Checker boundary

The checker report does not answer human questions.

It does not prove semantic correctness.

It does not convert a syntactic finding into an approved disposition.

The original checker schema remains unchanged.

## 8. Reuse between MA and AIMB

The following components are shared:

- Three evidence classes.
- RepoContext generation and verification.
- SHA-256 provenance.
- Reviewer session attestation.
- Missing-evidence matrix.
- Pre-merge/post-merge separation.
- AP1–AP5 checklist mapping.
- Fail-closed behavior.

The repository-specific integration differs:

| Dimension | MA | AIMB |
|---|---|---|
| Review representation | Rust `ReviewerContext` and `ReviewVerdict` | PR comments/files |
| Required CI evidence | Existing `test` check | 19 required checks |
| Merge gate | `merge_gate_eligible` | AIMB PR merge governance |
| Post-merge receipt | Rust `PostMergeEvidence` | PR/merge receipt evidence |
| Session disclosure | Independent conversation attestation | NR-001 conversation-isolation-only disclosure |
| Checklist answers | Rust `AntiPatternAnswer` | PR review artifact fields |

AIMB must use a field mapping table with these columns:

| Column | Meaning |
|---|---|
| `required_id` | Stable AIMB required-check identifier |
| `required_name` | Exact required-check name |
| `evidence_class` | A, B, or C |
| `producer` | Implementer, Git, CI, generator, reviewer, coordinator |
| `source_ref` | Authoritative source |
| `head_binding` | Exact head SHA binding |
| `context_binding` | Context hash binding |
| `check_id` | Deterministic check ID, when applicable |
| `reviewer_answer_id` | Human answer ID, when applicable |
| `phase` | Pre-merge or post-merge |
| `missing_mapping` | `INCOMPLETE` or `NOT_INDEPENDENT` |
| `verification_result` | PASS, FAIL, UNKNOWN |

All 19 required AIMB checks must map to a row. An unmapped required check is `INCOMPLETE`.

NR-001's disclosure obligation remains mandatory and cannot be replaced by the MA session attestation.

This contract establishes conversation/context isolation only. It does not claim multi-model consensus or replace R3 professional review.

## 9. Missing-evidence decision matrix

| Missing or invalid item | Result | Structural reason |
|---|---|---|
| Frozen Specification | `INCOMPLETE` | No authoritative acceptance contract |
| RepoContext | `INCOMPLETE` | Existing implementation and regression tests cannot be compared |
| Diff | `INCOMPLETE` | Changed behavior cannot be established |
| Required deterministic check | `INCOMPLETE` | Required executable result cannot be verified |
| Required AP machine question | `INCOMPLETE` | Machine evidence cannot establish that the detector completed |
| Required AP human question | `INCOMPLETE` | Semantic judgment and supporting evidence are absent |
| Session attestation | `NOT_INDEPENDENT` | Independent reviewer provenance cannot be established |
| Shared reviewer/implementer account | `NOT_INDEPENDENT` | Account independence is false |
| Shared reviewer/implementer session | `NOT_INDEPENDENT` | Conversation isolation is false |
| Failed isolation proof | `NOT_INDEPENDENT` | Reviewer context cannot be separated |
| Head drift | Invalidated verdict | The verdict concerns another implementation |
| Context hash mismatch | Invalid evidence | The reviewed evidence has changed |
| Missing post-merge evidence | Post-merge not converged | Merge outcome cannot be established |

`UNKNOWN` is never a passing result.

## 10. Head drift and invalidation

A verdict is bound to:

```text
(reviewed_base_sha, reviewed_head_sha, context_hash)
```

A new head invalidates the old verdict:

```text
current_head_sha != reviewed_head_sha
    => verdict_is_invalidated_by_head_sha_drift == true
```

The old verdict must not be converted into `INCOMPLETE` or reused for the new head.

The new head requires a new RepoContext, Diff, deterministic checks, reviewer attestation, context hash, and independent review.

## 11. Fail-closed implementation requirements

The following are executable requirements:

1. Missing RepoContext returns `MissingRepoContext`.
2. RepoContext head mismatch returns `HeadShaMismatch`.
3. Missing or inconsistent session attestation returns its corresponding isolation error.
4. Attestation hash mismatch returns `ContextHashMismatch`.
5. Mandatory material exceeding the context budget returns `ContextTooLarge`.
6. Missing AP machine evidence returns `IncompleteAntiPatternEvidence`.
7. Missing AP human answers return `IncompleteAntiPatternEvidence`.
8. Missing post-merge evidence returns `PostMergeEvidenceMissing`.
9. Invalid merge receipt returns a specific `PostMergeEvidenceError`.
10. Head drift invalidates the old verdict.
11. The original reviewer finding filter remains unchanged.
12. The existing `test` required check name remains unchanged.
13. No additional required CI check is introduced.
14. No existing `ReviewVerdict` status is added or removed.

## 12. Resolution of v1/v2 failures

| Historical failure | v3 structural resolution |
|---|---|
| v1: no existing implementation/test source | Mandatory RepoContext |
| v1: A/B UNKNOWN | Exact Git-object excerpts, file digests, line anchors |
| v1: post-merge facts demanded pre-merge | C is split into independent phases |
| v2: scheduler-only RepoContext | Explicit requested-path manifest and complete source/test extraction |
| v2: missing `_validate_v2_events` | Required path manifest must include the relevant implementation |
| v2: missing `_pr_readiness` | Required path manifest must include the relevant implementation |
| v2: missing `_circuit` | Required path manifest must include the relevant implementation |
| v2: missing regression test bodies | Regression tests are explicit RepoContext inputs |
| v1/v2: reused reviewer context | Per-round `--new` attestation and SHA-256 rebinding |

No resolution depends on asking a reviewer to compensate for missing evidence through extra effort.

## 13. Anti-pattern baseline preservation

The five baseline hits remain mandatory.

The `RecordKind::AntiPattern` exclusion in `is_allowed_reviewer_finding` must remain unchanged.

The checker baseline is evaluated by stable rule and path, not by permanent line number.

The baseline line number `src/review_context.rs:150` is historical. If the implementation changes line positions, the new line number must be recorded in the PR verification evidence.

The checker remains advisory by default.

## 14. Versioning

Any modification to:

- Evidence class definitions.
- Head binding.
- Attestation hash semantics.
- Missing-evidence mapping.
- AP question mapping.
- Post-merge evidence validation.

requires a new contract version.

A schema or contract version change must not silently reinterpret an old attestation or verdict.
