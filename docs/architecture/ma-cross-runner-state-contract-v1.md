# MA Cross-Runner State Contract v1

Status: ACCEPTED DESIGN / NOT ENABLED FOR MUTATING TICKS

## 1. Decision

The current MA scheduler remains read-only.

A dedicated Git branch may be used as the future authoritative state ref only
after every state mutation path is routed through remote compare-and-swap (CAS).
A successful local `Scheduler.save_state()` is not a durable cross-runner
commit and must never be reported as one.

The main branch remains the source of reviewed code and WorkItem configuration.
The state branch must not be merged into main and must not be used as a PR base.

## 2. Why this is not enabled yet

The current scheduler has three distinct persistence boundaries:

1. `Scheduler.save_state()` performs a local revision compare-and-swap.
2. `Scheduler.mutex()` creates a local `.scheduler.lock` file.
3. `_recover_pending()` writes both `scheduler/work-items.json` and
   `scheduler/state.json`.

A runner-local lock cannot serialize two GitHub-hosted runners. A remote CAS
around only `state.json` does not make the config/state pending transaction
atomic. Existing CLI mutation paths also call Scheduler methods directly.

Until all of these paths use one remote persistence gateway, enabling acquire
from a GitHub-hosted runner would create split-brain state.

## 3. Storage evaluation

| Backend | Decision |
| --- | --- |
| main branch file | Rejected: protected branch, PR/CI churn, state/config conflicts |
| dedicated Git state branch | Future candidate; remote ref CAS is available |
| Actions cache | Not authoritative: immutable cache entries, no CAS |
| Actions artifact | Audit output only; not a mutable shared ledger |
| GitHub Variables | Not authoritative: size limit and no conditional update |
| external database/KV | Not available in this repository |

## 4. Required remote CAS

The future state gateway must:

1. Read the exact remote ref SHA.
2. Fetch the state snapshot at that SHA.
3. Apply one mutation against that snapshot.
4. Create a commit whose parent is the observed SHA.
5. Push with:
   `git push --force-with-lease=refs/heads/ma-scheduler-state:<expected-sha>`
6. On rejection, discard the computed state and refetch.
7. Retry at most three times; then return exit code 7.

Creating the initial state ref must use an empty expected value, so concurrent
initializers cannot silently overwrite one another.

The local `.scheduler.lock` is only an intra-process/filesystem aid. It is not
the cross-runner lock.

## 5. CAS result and recovery rules

- One writer with the expected SHA succeeds.
- A concurrent writer with the same expected SHA is rejected.
- A rejected writer must never push its stale computed commit again.
- If the push response is lost, read the remote ref. If it equals the exact
  attempted commit, treat the write as committed. Otherwise refetch and retry.
- If the runner is killed after the remote commit, the next run reconstructs
  its evidence from the committed state and lease sidecar.
- If the runner is killed before the remote commit, no lease is considered
  acquired.
- Lease sidecars and `state.json` must be part of the same commit.

## 6. Pending transaction constraint

The current `_recover_pending()` writes a target WorkItem configuration and
then clears `events.pending` in state. A future state-branch implementation
must preserve this two-file transaction.

It is forbidden to clear `events.pending` in the remote state branch while
the corresponding `scheduler/work-items.json` update is not durably committed
to the authoritative configuration location.

Until this is solved, a mutating remote tick must fail closed if
`events.pending` is not null.

## 7. Required lease audit artifact

A future successful acquire must commit an audit sidecar atomically with
state.json. The sidecar schema is:

```json
{
  "schema_version": 1,
  "work_item_id": "AID-YYYY-NNN",
  "status": "ACTIVE",
  "acquired_by": {
    "repository": "owner/repository",
    "workflow": "MA Scheduler",
    "run_id": "string",
    "run_attempt": "string"
  },
  "acquired_at": "RFC3339 timestamp",
  "ttl_seconds": 1800,
  "expires_at": "RFC3339 timestamp",
  "released_at": null,
  "lease_token_sha256": "64 lowercase hexadecimal characters"
}
```

The raw lease token must not be included in artifacts or logs.

On release, the same sidecar is updated to `status=RELEASED` and a non-null
`released_at`. On expiry, reconciliation records `status=EXPIRED`; expiry is
not represented as an explicit release.

## 8. Exit-code contract

- 0: safe idle / successful observation
- 2: invalid configuration or status input
- 3: WorkItem blocked or already leased
- 4: lease token invalid or expired
- 5: integrity failure
- 6: Git transport failure
- 7: remote CAS conflict after the bounded retry policy

The MA tick must not translate 3, 4, 5, 6, or 7 into success.

## 9. Required acceptance evidence before enabling acquire

- Local bare-Git concurrent create/update CAS tests pass.
- GitHub temporary-branch CAS probe passes.
- GITHUB_TOKEN push-trigger behavior is measured in this repository.
- All mutation commands use the same remote state gateway.
- Pending config/state recovery is atomic.
- Two independent runners race for one READY WorkItem; exactly one lease
  becomes durable.
- A crash after remote commit is recoverable from the state branch.
- An expired lease is reconciled without waiting for the production TTL.
- No new required check is introduced and the required `test` context remains
  unchanged.
