# Convergence Capture v1

## Purpose and boundary

Convergence Capture is the online evidence collector for the offline
Convergence Intake and Convergence Gate pipeline.

- `scripts/convergence_capture.py` is the only GitHub network adapter.
- Capture writes local JSON snapshots. Intake and Gate do not access GitHub.
- The collector uses Python 3.12 standard-library facilities only.
- No Rust dependencies are added.
- The existing CI job and required check context remain named `test`.

Capture is evidence collection, not a reconstruction engine. It must not infer
historical state transitions from a pull request's current state, review count,
merge timestamp, combined status, or check-run conclusion.

## Snapshot contract

Each capture emits these eight files:

| File | Top-level property | Purpose |
| --- | --- | --- |
| `pull-request.json` | PR object | Repository/PR identity and head/base commit identity |
| `check-runs.json` | `check_runs` | Check runs queried for the PR head SHA |
| `annotations.json` | `annotations` | Per-run completeness record and original annotation items |
| `review-comments.json` | `comments` | Inline review comments |
| `reviews.json` | `reviews` | Submitted reviews |
| `findings.json` | `findings` | Explicit authoritative finding records |
| `changed-paths.json` | `changed_paths` | Changed repository paths |
| `transitions.json` | `transitions` | Explicit authoritative transition journal |

The `output.annotations_count` value returned by GitHub is preserved. The
collector must not filter warning annotations, rewrite the count, or drop
items that appear noisy. For every selected check run, Intake requires an
annotation record with `available=true` and exactly the reported number of
items. Missing, unavailable, or partial annotation capture is INCOMPLETE.

Warnings do not become findings: Intake only derives annotation findings from
annotations whose `annotation_level` is `failure`. A warning annotation can
therefore remain in the captured evidence without increasing the defect vector.

The `combined_status` API is a separate status system. It must not be
substituted for check runs or used to rewrite a check-run conclusion.

## PR-head selection and merge conflicts

Check runs are queried against the pull request's actual `head_sha`. The
collector does not require `refs/pull/N/merge`, `merge_commit_sha`, or a
successful mergeability calculation. A conflicted pull request may have
`mergeable=false` and `merge_commit_sha=null`; those values do not change the
head SHA used to select check runs.

Check-run history is retained in the snapshot. Intake selects the latest run
for each `(name, head_sha)` pair within the caller-supplied UTC time window.
A later successful rerun therefore supersedes an earlier failed run for the
same pair.

## Delivery identity

A GitHub delivery fact is identified exactly by:

`github:{repository_id}:{delivery_id}`

The repository ID and delivery ID are not replaced by a PR number, workflow
run name, commit SHA, or combined status. A repeated delivery key must not
create a second distinct capture fact.

## Annotation interpretation

Capture preserves the API annotation payload and the original count. Noise
classification is interpretation, not destructive normalization. The
following properties are not sufficient to turn an annotation into a finding:

- `annotation_level=warning`;
- an empty `title`;
- a path that names a directory;
- a Node.js runtime deprecation warning.

Only failure-level annotations are eligible for Intake finding extraction.
The collector must not discard a failure annotation based on title, path,
message, or an assumed noise pattern.

## Authoritative history and PR #78 recording

The PR #78 recording is stored under
`scripts/fixtures/convergence-capture/`. It contains the supplied raw evidence:
one successful `test` check run, five warning annotations, no review comments,
no submitted reviews, and seven changed paths.

The fixture preserves the supplied annotation records verbatim, including
four Cargo dependency warnings. The supplemental statement that all five
annotations had `.github` as their path is inconsistent with the supplied
five annotation objects; the fixture follows the actual objects in the
provided REST payload.

The recording has empty `findings` and `transitions` arrays because no
authoritative finding journal or transition journal was supplied. PR #78's
merged state, merge timestamp, successful check run, and absence of reviews
do not prove the intermediate FSM transitions required by the Gate. In
particular, this capture does not invent an independent-review event or a
review round.

Consequently, running Intake on the PR #78 recording returns exit code `2`
(`INCOMPLETE`, no transition journal entries), writes a fail-closed Gate input
with an empty event list, and Gate also returns exit code `2`. This is the
expected result for the evidence actually available; it is not a passing
convergence verdict.

## Repository defaults and workflow behavior

`docs/convergence/findings.json` and `docs/convergence/transitions.json` are
the checked-in default inputs for the automated workflow. Both currently
contain empty arrays. Their presence prevents an accidental missing-file
failure, but does not imply that historical findings or transitions are
complete. An empty transition journal remains INCOMPLETE.

The workflow is triggered when the `CI` workflow completes and can also be
run manually with a PR number. `workflow_run` can be caused by a push to
`main` with an empty `pull_requests` array. In that case, the target-resolution
step emits a notice and skips capture successfully; it does not exit with an
error or attempt to infer a PR from a branch name.

For a PR-associated CI run, the workflow:

1. captures the PR and its head-SHA check-run evidence;
2. runs `convergence-intake` over the eight snapshots;
3. runs `convergence-gate` on the resulting gate input, including the
   fail-closed empty input when Intake returns INCOMPLETE;
4. uploads the captured snapshots as a workflow artifact.

Intake exit code `2` is not silently converted to success. The workflow still
runs Gate to produce its explicit INCOMPLETE verdict and returns Gate's
nonzero exit code. A later authoritative transition journal can make Intake
complete; the workflow does not synthesize one.

## Running locally

Run the Python capture regression suite from the repository root:

```sh
python scripts/test_convergence_capture.py
```

The suite uses the recorded PR #78 fixture and invokes both Rust binaries for
the end-to-end checks. The Rust toolchain and dependencies must be available.

For a live capture, provide a GitHub token with read access to the repository
and use the capture CLI's PR, output-directory, delivery-ID, findings-file,
and transitions-file arguments. Keep the resulting snapshots immutable when
they are used as audit evidence.
