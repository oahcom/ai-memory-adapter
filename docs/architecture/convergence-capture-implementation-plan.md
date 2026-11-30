# Convergence Capture v1 — Final Implementation Plan

## Scope and invariants

Deliver a deterministic evidence collector around the already-merged
Convergence Intake v1 and Convergence Gate. Capture is the only network
adapter; the Rust intake and gate remain offline.

Non-negotiable invariants:

- Python 3.12 standard library only.
- No new Rust dependencies.
- No changes to `src/convergence.rs` or Gate semantics.
- No changes to the required CI context name `test`.
- No new required status contexts or CI jobs.
- Preserve GitHub's original `output.annotations_count` and every captured
  annotation item.
- Select check runs using the actual PR `head_sha`; never require a merge ref.
- Deduplicate delivery facts using exactly
  `github:{repository_id}:{delivery_id}`.
- Missing or partial evidence fails closed as INCOMPLETE.
- Never infer or fabricate transition history, reviewer independence, or
  BOUNDED_FIX rounds.

## Phase A — Capture implementation and unit coverage

Files:

- `scripts/convergence_capture.py`
- `scripts/test_convergence_capture.py`

Implementation:

1. Implement a standard-library HTTP transport and GitHub API client.
2. Paginate check runs, annotations, reviews, review comments, and changed
   files.
3. Retry a 403 only when the response explicitly reports
   `x-ratelimit-remaining: 0`; wait until `x-ratelimit-reset` plus one second.
4. Fetch check runs for the PR's head SHA.
5. Preserve complete annotation arrays and the source `annotations_count`.
6. Validate findings and transitions input structures.
7. Record delivery identity with the exact repository-ID/delivery-ID key.
8. Support fixture mode for deterministic, offline tests.

Acceptance:

- No blind retry for arbitrary 403 responses.
- Annotation count mismatch is retained as incomplete evidence, not repaired.
- A failure annotation is never removed by noise classification.
- Conflict PR capture does not require a merge ref.
- No third-party Python dependency is introduced.

## Phase B — Recorded fixture and end-to-end verification

Files:

- `scripts/fixtures/convergence-capture/*.json`
- `scripts/test_convergence_capture.py`

The PR #78 fixture uses the REST data supplied for the merged PR:

- PR #78, head SHA
  `858de4c1ac57f5e0066fe7e84efac4ba11a28576`;
- one `test` check run, completed successfully;
- source `output.annotations_count` equal to five;
- five warning annotations preserved exactly;
- zero reviews and zero review comments;
- seven changed paths;
- no fabricated findings or transitions.

Acceptance:

1. Fixture mode emits all eight snapshot files.
2. The conflict regression changes only the temporary fixture's PR mergeability
   fields, invokes the real fixture capture path, and asserts head-SHA check
   run selection.
3. The recorded fixture's annotation count is exactly preserved.
4. The full Intake-to-Gate command chain is executed by the test suite.
5. The recorded fixture returns Intake `2` and Gate `2` because the
   authoritative transition journal is empty.
6. A count-mismatch regression also returns Intake `2` and Gate `2`, with a
   fail-closed empty event list.

The PR #78 result is deliberately INCOMPLETE. A successful CI check and a
merged PR do not establish the full FSM transition history or an independent
review. A separate synthetic regression fixture may exercise BOUNDED_FIX,
but must be clearly labelled synthetic and must never be mixed with the PR #78
recording.

## Phase C — Workflow integration and default inputs

Files:

- `.github/workflows/convergence-capture.yml`
- `docs/convergence/findings.json`
- `docs/convergence/transitions.json`

Implementation:

1. Trigger capture after the existing `CI` workflow completes and support
   manual dispatch.
2. Resolve the PR number from `workflow_run.pull_requests` for CI-originated
   runs.
3. If the array is empty (for example, a push to `main`), emit a notice and
   skip the capture steps successfully.
4. Check in explicit empty findings and transition documents so workflow
   defaults are not missing files.
5. Treat empty transition history as INCOMPLETE, not as a successful empty
   history.
6. Run Intake and then Gate. Intake exit `2` must still invoke Gate on its
   fail-closed output.
7. Upload snapshots as a workflow artifact.

Acceptance:

- No PR-less `workflow_run` causes a spurious `SystemExit` or red capture job.
- Missing default files are eliminated.
- Empty authoritative transition history remains visible as INCOMPLETE.
- Gate is run for every PR-associated capture, including fail-closed intake.

## Phase D — Existing CI integration

File:

- `.github/workflows/ci.yml`

Add `python scripts/test_convergence_capture.py` to the existing `test` job
after Rust toolchain setup and before the existing Cargo build/test/clippy/fmt
steps. Keep the job name and required check context exactly `test`. Do not add
a new job or required context.

Acceptance:

- Existing scheduler and loop-status tests remain unchanged.
- Convergence capture tests run in the same required `test` job.
- Existing SQLite rollback tests retain their serialized execution.

## PR delivery plan

### PR A — Capture, recorded fixture, and tests

**Title**

`feat(convergence): add GitHub evidence capture and recorded PR fixture`

**Body**

```markdown
## Summary

- Add a standard-library-only GitHub evidence capture adapter for Convergence Intake.
- Capture PR, head-SHA check runs, annotations, reviews, review comments, changed paths, findings, and transition journal snapshots.
- Preserve the original annotation count and all captured annotation records.
- Add the supplied PR #78 REST recording as an immutable fixture.
- Add conflict-PR, annotation completeness, and Intake-to-Gate end-to-end tests.

## Evidence and fail-closed behavior

The PR #78 recording contains one successful `test` check run, five warning
annotations, no reviews, and no review comments. It contains no authoritative
transition journal. Intake and Gate therefore return INCOMPLETE (exit 2);
the fixture does not manufacture review or FSM history.

## Constraints

- Python standard library only.
- No new Rust dependencies.
- Check runs are selected by the PR head SHA.
- Delivery identity is `github:{repository_id}:{delivery_id}`.
- Annotation counts and source annotation records are preserved.

## Verification

- `python scripts/test_convergence_capture.py`
- `cargo test`
- `cargo clippy --all-targets -- -D warnings`
- `cargo fmt --all -- --check`
```

### PR B — Workflow and repository defaults

**Title**

`ci(convergence): run capture intake and gate after CI`

**Body**

```markdown
## Summary

- Add the Convergence Capture workflow after the existing CI workflow.
- Skip PR capture cleanly when a push-triggered workflow_run has no associated PR.
- Add explicit empty findings and transition journal defaults.
- Run Convergence Intake followed by Convergence Gate.
- Upload captured snapshots for audit and debugging.

## Fail-closed behavior

An empty transition journal remains INCOMPLETE. The workflow runs Gate on
Intake's fail-closed output rather than converting missing history into a
passing result.

## Compatibility

- Preserve the existing `test` job and required check context.
- Add no required status context.
- Add no Python or Rust dependencies.
```

### PR C — Existing required CI gate integration

**Title**

`ci: include convergence capture regression tests in required test job`

**Body**

```markdown
## Summary

- Run `scripts/test_convergence_capture.py` in the existing `test` job.
- Execute it after Rust toolchain setup so its Intake/Gate subprocess tests
  can run.
- Preserve the existing job name and required status context.

## Compatibility

No new job, required check, or dependency is introduced. Existing scheduler,
loop-status, Rust, and serialized SQLite rollback checks remain in place.

## Verification

- Python convergence capture regression and end-to-end tests
- Existing Cargo build, test, clippy, and fmt steps
```

## Merge order

1. Merge PR A after the recorded-fixture and local end-to-end tests pass.
2. Merge PR B after validating both a PR-associated `workflow_run` and a
   push-originated `workflow_run` with an empty `pull_requests` array.
3. Merge PR C after confirming the required check context remains `test`.

Do not mark the PR #78 recording as a passing convergence history. A future
change may add authoritative transition entries when those records actually
exist; synthetic BOUNDED_FIX scenarios belong in a separately named synthetic
fixture directory.
