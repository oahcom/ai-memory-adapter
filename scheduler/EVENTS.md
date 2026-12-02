# WorkItem Scheduler Event Contract

Version: 1.0
State ledger schema: 2
Event envelope schema: 1

## 1. Event envelope

Every externally submitted event is a UTF-8 JSON object with exactly
these fields:

| Field | Type | Constraint |
|---|---|---|
| schema_version | integer | Exactly 1 |
| event_id | string | `^evt-[0-9a-f]{64}$` |
| event_type | string | Exactly `WORK_ITEM_MERGED` |
| occurred_at | string | ISO-8601 timestamp with explicit timezone |
| work_item_id | string | `^AID-[0-9]{4}-[0-9]{3}$` |
| payload | object | Type-specific schema |

Additional envelope fields are rejected.

`occurred_at` must be parseable by Python `datetime.fromisoformat`
after replacing a terminal `Z` with `+00:00`. Naive timestamps
without a timezone offset are rejected.

The timestamp is an observation timestamp, not an ordering authority.

## 2. Event identity

Callers MUST NOT choose arbitrary event IDs.

The canonical identity input is:

`work_item_id + ":" + event_type`

The event ID is:

`evt-` + lowercase hexadecimal SHA-256 of the UTF-8 canonical input.

Python equivalent:

```python
canonical = f"{work_item_id}:{event_type}".encode("utf-8")
event_id = "evt-" + hashlib.sha256(canonical).hexdigest()
```

This deliberately permits only one event of a given type per WorkItem.
A second merge event for the same WorkItem is not a new event. A changed
merge SHA is a conflict, not a second merge.

This prevents caller-generated IDs from bypassing deduplication.

## 3. Event types

### WORK_ITEM_MERGED

The only externally accepted event type.

Payload has exactly one field:

| Field | Type | Constraint |
|---|---|---|
| merge_sha | string | `^[0-9a-f]{40,64}$` |

Applying the event:

1. Sets the WorkItem status to `MERGED`.
2. Changes dependent WorkItems in `READY` or `ACTIVE` to
   `REBASE_REQUIRED`.
3. Records the consumed event and its result.
4. Does not remove unrelated fields from work-items.json.

### Derived transitions

`WORK_ITEM_REBASE_REQUIRED` is a projection produced by
`WORK_ITEM_MERGED`. It is not independently accepted as an input event.

`LEASE_EXPIRED` is a lease-maintenance outcome, not an externally
submitted event. Expired leases are removed during acquisition.
The removal is represented by the lease ledger state, not by a second
event stream.

These are intentionally not separate event types. An independently
replayable event for either transition would permit the event ledger
and the WorkItem configuration to disagree about the cause of a
transition.

Unknown event types are rejected with exit code 2.

## 4. Idempotency and conflicts

The idempotency key is `event_id`.

The consumed-event record contains the complete canonical envelope,
a result, and the consumption revision.

Rules:

- Same key and same canonical event: return the previously recorded
  result without changing configuration or revision.
- Same key and different payload: reject with exit code 3.
- Same WorkItem and event type but a different event ID: reject with
  exit code 2 because the event ID is not canonical.
- A merge event against an already merged WorkItem without a matching
  consumed event: reject with exit code 3. This requires reconciliation
  instead of silently inventing event history.

JSON object key order is not significant. The event comparison uses
canonical JSON serialization with sorted keys and compact separators.

## 5. Ordering

The accepted event stream has one monotonic terminal transition:
`WORK_ITEM_MERGED`.

There is no externally accepted `MIGRATED` event. Migration is a
ledger-schema operation, not a WorkItem lifecycle event.

An event for an unknown WorkItem, an unsupported event type, or a
non-canonical event ID is rejected. No future event is inferred from
`occurred_at`.

A merge event cannot move a WorkItem out of `MERGED`. A different
merge SHA for an already consumed merge identity is a conflict.

The scheduler does not buffer events waiting for predecessors.
Callers retry rejected events after correcting the source condition.

## 6. Retry and dead letters

There is no message queue and no background worker.

The submitting caller owns delivery retries:

1. Submit the same envelope again.
2. Query `event show EVENT_ID`.
3. Treat a consumed record as successful delivery.
4. Treat a dead-letter record as requiring operator correction.

The state ledger has:

```json
{
  "events": {
    "schema_version": 1,
    "consumed": {},
    "dead_letters": [],
    "pending": null
  }
}
```

A rejected event that can be associated with a WorkItem is retained
in `dead_letters` with:

- `received_at`
- `work_item_id`
- `event_id` when derivable
- `reason`
- `event`

Invalid JSON that cannot be decoded is reported to stderr and cannot
be represented as a JSON event record. The caller must retain and
redeliver the original input after correcting it.

Dead letters are never automatically discarded. There is no automatic
age-based or count-based eviction. Removal requires an explicit
future administrative operation and an auditable policy change.

A dead letter does not count as a consumed event.

## 7. State ledger schema version 2

The top-level state object is:

```json
{
  "schema_version": 2,
  "revision": 0,
  "leases": {},
  "events": {
    "schema_version": 1,
    "consumed": {},
    "dead_letters": [],
    "pending": null
  },
  "reports": {}
}
```

`revision` is a non-negative integer. Every successful state mutation
increments it exactly once. Duplicate event delivery does not increment
it.

`events.consumed` is keyed by deterministic event ID. Each value
contains:

- `event`: canonical envelope
- `result`: applied transition result
- `consumed_revision`: revision at consumption

`events.pending` is either null or a transaction intent containing:

- `transaction_id`
- `event_id`
- `target_config`
- `result`

The pending intent is written to state before the configuration
projection. It is cleared only after the configuration projection
has been atomically replaced.

## 8. Transaction and recovery protocol

The state ledger is the durable transaction coordinator.

Commit sequence:

1. Acquire `.scheduler.lock`.
2. Recover any existing pending intent.
3. Read configuration and state.
4. Validate the event and its idempotency key.
5. Persist a pending intent and consumed-event record in state.
6. Atomically replace work-items.json with the target projection.
7. Clear the pending intent and persist the finalized state.

The state intent is the commit decision. Once step 5 succeeds, recovery
must finish the configuration projection; it must not roll back the
event.

Crash cases:

| Crash point | Recovery |
|---|---|
| Before step 5 | No event committed |
| After step 5, before step 6 | Apply target_config from pending |
| After step 6, before step 7 | Reapply identical target_config, then finalize |
| After step 7 | Transaction complete |

The projection is idempotent because it replaces the configuration
with the exact persisted target snapshot.

Every mutating scheduler operation performs pending-intent recovery
while holding the scheduler mutex.

## 9. Optimistic concurrency

The state ledger uses a monotonically increasing `revision`.

A writer reads revision N and submits a replacement only if the
on-disk revision is still N.

A successful replacement writes revision N+1.

A revision mismatch is never resolved by overwriting the newer state.
`save_state()` retries a bounded CAS operation up to three times. On a
revision mismatch it rereads the latest ledger and merges only safe additions:
new per-WorkItem reports, new consumed event IDs, and monotonic event-history
records. The latest lease map wins because acquire/renew/release/expiry intent
cannot be inferred safely from an already-mutated stale snapshot. Conflicting
report values, event identity mutations, pending-transaction changes, or a
non-mergeable event history fail closed with exit code 7 (`EXIT_CONFLICT`).
Retries use bounded exponential backoff when the revision changes during the
compare/write window.

The merge never replaces the consumed-event map, dead-letter history, or
failure history wholesale. Existing dead letters are retained, and duplicate
event additions are deduplicated by their canonical JSON representation.

This section describes the scheduler's state-revision CAS only. It does not
describe event-delivery retries: a failed event is written to `dead_letters`
and raises an error rather than being retried or reported as delivered.
It also does not describe the SO wakeup retry/backoff schedule, which is a
separate mechanism outside this scheduler.

The filesystem mutex serializes cooperating scheduler processes.
Revision CAS additionally detects stale snapshots and protects
internal APIs and future callers that do not share the same snapshot.

## 10. Atomic files and recovery

All JSON files are UTF-8 without BOM, LF terminated, and end with one
newline.

Writes use a same-directory uniquely named temporary file, flush,
fsync, and `os.replace`.

At startup under the mutex:

- Orphan files matching `state.json.*.tmp` and
  `work-items.json.*.tmp` are removed.
- The canonical JSON files are parsed strictly.
- A malformed canonical file is an integrity/configuration failure;
  it is never silently replaced with an empty ledger.
- A pending transaction is replayed before any business operation.

Temporary files are not transaction commits. Only canonical files
participate in recovery.

## 11. Cross-platform mutex

The mutex uses `os.open` with `O_CREAT | O_EXCL | O_WRONLY`.

This is the standard-library exclusive-create primitive on both
Windows and POSIX. No `fcntl` or `msvcrt` implementation is used.

The existing 1800-second stale-lock threshold is retained for
compatibility. A lock older than 1800 seconds may be removed and
reacquired. The lock file is removed by the owner on normal exit.

The lock is process coordination, not a lease and not an ownership
credential.

## 12. CLI

Apply an event from a file:

```powershell
python scripts/workitem_scheduler.py event apply --file merge-event.json
```

Apply an event from standard input:

```powershell
Get-Content -Raw merge-event.json |
  python scripts/workitem_scheduler.py event apply
```

Query a consumed event:

```powershell
python scripts/workitem_scheduler.py event show evt-<64-hex-digits>
```

A missing event returns exit code 2. A consumed event prints its
canonical record. A dead-letter event prints its dead-letter record.

## 13. Exit codes

| Code | Name | Meaning |
|---:|---|---|
| 0 | SUCCESS | Operation completed |
| 2 | CONFIG | Invalid configuration, envelope, event ID, or missing event |
| 3 | BLOCKED | Dependency, lifecycle, or event replay conflict |
| 4 | TOKEN | Missing, expired, or invalid lease token |
| 5 | INTEGRITY | WorkItem file-loss integrity failure |
| 6 | GIT | Git command failure |
| 7 | CONFLICT | State revision CAS exhausted |

Code 7 is the only new exit code.

## 14. State schema migration

A schema-version-1 state ledger is migrated in memory to schema 2:

- Existing leases are preserved.
- Existing reports are preserved.
- Existing event records are retained under `events.consumed`.
- Legacy event records are tagged as legacy records.
- `revision` is initialized to zero.
- `events.dead_letters` is initialized to an empty array.
- `events.pending` is initialized to null.

Migration is deterministic and idempotent. The migrated ledger is
persisted before the next state mutation.

An absent state file initializes an empty schema-version-2 ledger.
A malformed or unsupported ledger is not treated as an absent ledger.
