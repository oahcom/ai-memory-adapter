# Loop Closure FSM and Dry-Run Contract

**Version:** 0.1  
**Status:** Implemented skeleton; production integration pending  
**Publication authority:** Sandbox Broker  
**Autonomous publication:** DISABLED

## 1. State machine

`LoopState` is an independent lifecycle enum. It is not an alias for
`loop_driver::ProcessingState`.

| LoopState | Meaning | ProcessingState relationship |
|---|---|---|
| INTAKE | Validate immutable work-item bindings | No automatic mapping |
| SPEC_FROZEN | Specification accepted | No automatic mapping |
| IMPLEMENTING | Implementation evidence accepted | No automatic mapping |
| CI_VERIFYING | Verification evidence accepted | No automatic mapping |
| INDEPENDENT_REVIEW | Independent SHA-bound approval accepted | No automatic mapping |
| BOUNDED_FIX | Bounded-fix evidence accepted | No automatic mapping |
| MERGE_GATED | Broker approved an inert Merge plan | Broker request uses Eligible |
| MERGED | External merge has been independently observed | Not implemented |
| BLOCKED | Fail-closed terminal state | No automatic mapping |

`ProcessingState::Eligible` is used only as the broker's eligibility
input. It does not imply that the loop has reached MERGE_GATED.

## 2. Transition table

| From | To | Trigger | Preconditions | Success artifact | Failure transition |
|---|---|---|---|---|---|
| INTAKE | SPEC_FROZEN | Intake accepted | Required IDs, revision, digest, SHA and paths valid | IntakeAccepted | BLOCKED |
| SPEC_FROZEN | IMPLEMENTING | Specification accepted | Specification frozen | SpecificationFrozen | BLOCKED |
| IMPLEMENTING | CI_VERIFYING | Implementation recorded | Implementation evidence present | ImplementationRecorded | BLOCKED |
| CI_VERIFYING | INDEPENDENT_REVIEW | CI evidence accepted | CI passed | CiVerificationRecorded | BLOCKED |
| INDEPENDENT_REVIEW | BOUNDED_FIX | Review accepted | Independent reviewer; exact reviewed HEAD; approval | IndependentReviewRecorded | BLOCKED |
| BOUNDED_FIX | MERGE_GATED | Broker plan approved | Bounded-fix evidence; unchanged HEAD; valid fencing plan | BoundedFixRecorded; BrokerPlanApproved | BLOCKED |
| MERGE_GATED | MERGED | External merge observed | Future authoritative merge receipt | Not implemented | Not implemented |
| Any active state | BLOCKED | Validation failure or HEAD drift | Any failed precondition | No success artifact for failed step | Terminal |

The executor returns `LoopState::Blocked` with a stable `LoopError`
and the state at which execution stopped.

There is no automatic retry, HEAD correction, or transition from
BLOCKED back into an active state.

## 3. Per-step decision table

| State | Admission decision | Success condition | Failure code |
|---|---|---|---|
| INTAKE | Validate immutable input | All required identifiers and paths are nonempty | EmptyIdentifier / EmptyAllowedPaths / EmptyChangedPaths |
| SPEC_FROZEN | Check specification evidence | specification_frozen = true | SpecificationNotFrozen |
| IMPLEMENTING | Check implementation evidence | implementation_recorded = true | ImplementationMissing |
| CI_VERIFYING | Check verification evidence | ci_passed = true | CiFailed |
| INDEPENDENT_REVIEW | Check reviewer identity and session | Reviewer differs from implementer in both dimensions | ReviewerNotIndependent |
| INDEPENDENT_REVIEW | Check review binding | reviewed_head_sha equals authoritative HEAD | ReviewHeadMismatch |
| INDEPENDENT_REVIEW | Check review disposition | approved = true | ReviewNotApproved |
| BOUNDED_FIX | Check bounded-fix evidence | bounded_fix_recorded = true | BoundedFixMissing |
| MERGE_GATED | Run Broker authorization | PublishDecision::Approved | BrokerRejected(code) / BrokerPortFailure |

Every active-state transition also checks:

`input.head_sha == authority.head_sha`

Failure produces `HeadDrift` and BLOCKED.

The implementation currently receives one immutable observed HEAD
for the complete run. It does not model a sequence of independently
retrieved GitHub HEAD observations.

## 4. Loop input contract

| Field | Type | Purpose |
|---|---|---|
| work_item_id | String | Work-item binding |
| target_revision | String | Requested revision binding |
| approved_prompt_digest | String | Approved prompt binding |
| base_sha | String | Broker base revision |
| head_sha | String | Observed implementation revision |
| allowed_paths | Vec<String> | Authorized path scope |
| changed_paths | Vec<String> | Proposed changed paths |
| role | Role | Existing adapter role provenance |
| implementer_id | String | Implementer identity |
| implementer_session_id | String | Implementer session |
| worker_id | String | Fencing worker identity |
| fencing_token | u64 | Fencing token value |
| lease_expires_at | i64 | Lease expiry |
| now | i64 | Injected logical time |
| idempotency_key | String | Publication-plan correlation |
| owner_approved | bool | Owner authorization evidence |
| specification_frozen | bool | Specification evidence |
| implementation_recorded | bool | Implementation evidence |
| ci_passed | bool | CI result |
| review | Option<ReviewEvidence> | Independent review evidence |
| bounded_fix_recorded | bool | Bounded-fix evidence |

The `role` field records the caller's declared role. It does not
authenticate that identity or confer authority.

## 5. Artifact contract

Every `LoopArtifact` contains:

| Field | Binding |
|---|---|
| sequence | Deterministic artifact sequence |
| kind | Artifact classification |
| state | State producing the artifact |
| work_item_id | Immutable input work item |
| target_revision | Immutable target revision |
| approved_prompt_digest | Immutable approved prompt digest |
| base_sha | Immutable base revision |
| head_sha | Exact HEAD binding |
| payload | Deterministic evidence descriptor |

### Artifact registry

| Sequence | ArtifactKind | Producing state |
|---:|---|---|
| 0 | IntakeAccepted | INTAKE |
| 1 | SpecificationFrozen | SPEC_FROZEN |
| 2 | ImplementationRecorded | IMPLEMENTING |
| 3 | CiVerificationRecorded | CI_VERIFYING |
| 4 | IndependentReviewRecorded | INDEPENDENT_REVIEW |
| 5 | BoundedFixRecorded | BOUNDED_FIX |
| 6 | BrokerPlanApproved | MERGE_GATED |

Failed steps do not produce their success artifact.

A blocked run retains artifacts from successfully completed preceding
steps. All retained artifacts remain bound to the same input HEAD.

The result contains:

- Immutable work-item and revision bindings.
- Initial and terminal states.
- Optional failure code and failure location.
- Ordered artifact collection.
- Optional broker-approved publication plan.
- Autonomous publication flag, always false.

## 6. Independent review contract

A review is accepted only when all conditions hold:

1. Reviewer identity is nonempty.
2. Reviewer identity differs from implementer identity.
3. Reviewer session differs from implementer session.
4. Reviewer identity and session also differ from the corresponding
   implementer values in the loop input.
5. `reviewed_head_sha` is present.
6. `reviewed_head_sha` equals authoritative HEAD.
7. Review disposition is approved.

Missing SHA and mismatched SHA both fail closed.

A reviewer identity or session collision fails closed.

This implementation validates declared identifiers. It does not
authenticate external principals or prove that two sessions belong
to distinct humans.

## 7. Broker authorization contract

MERGE_GATED can only be reached through:

1. Constructing a `PublishRequest`.
2. Retrieving the in-memory authority snapshot.
3. Calling `plan_with_ports`.
4. Receiving `PublishDecision::Approved`.
5. Recording the inert plan using `record_approved_plan`.

The request uses:

- `PublishAction::Merge`
- `ProcessingState::Eligible`
- The supplied worker ID and fencing token.
- The supplied base SHA and authoritative HEAD.
- The approved prompt digest.
- Owner approval evidence.
- Changed paths.

No local boolean or review receipt can bypass the Broker.

### Broker rejection mapping

| BrokerErrorCode | LoopError |
|---|---|
| StorageUnavailable | BrokerRejected(StorageUnavailable) |
| ClockRollback | BrokerRejected(ClockRollback) |
| IdempotencyDuplicate | BrokerRejected(IdempotencyDuplicate) |
| WorkItemMismatch | BrokerRejected(WorkItemMismatch) |
| LeaseMissing | BrokerRejected(LeaseMissing) |
| FencingSuperseded | BrokerRejected(FencingSuperseded) |
| LeaseExpired | BrokerRejected(LeaseExpired) |
| WorkItemNotEligible | BrokerRejected(WorkItemNotEligible) |
| OwnerApprovalMissing | BrokerRejected(OwnerApprovalMissing) |
| PromptDigestMismatch | BrokerRejected(PromptDigestMismatch) |
| BaseShaMismatch | BrokerRejected(BaseShaMismatch) |
| HeadShaMismatch | BrokerRejected(HeadShaMismatch) |
| PathNotAllowed | BrokerRejected(PathNotAllowed) |
| PathInvalid | BrokerRejected(PathInvalid) |
| ActionNotAllowed | BrokerRejected(ActionNotAllowed) |

Broker port failures map to `BrokerPortFailure`.

The mapping preserves the original broker error code. Adding a new
broker error requires updating the exhaustive mapping tests.

## 8. MCP integration points

The following table describes future wiring, not implemented
network integration.

| FSM step | MCP tool | Intended operation | Status |
|---|---|---|---|
| INTAKE | work_item.get | Read work-item authority | Future wiring |
| INTAKE | work_item.list | Discover eligible work items | Future wiring |
| INTAKE | session.list | Read linked session evidence | Future wiring |
| SPEC_FROZEN | session.context | Retrieve relevant session context | Future wiring |
| SPEC_FROZEN | session.link | Associate execution session | Future wiring |
| IMPLEMENTING | session.context | Retrieve approved execution context | Future wiring |
| IMPLEMENTING | session.link | Associate implementation attempt | Future wiring |
| CI_VERIFYING | session.context | Retrieve verification context | Future wiring |
| INDEPENDENT_REVIEW | session.link | Associate independent reviewer session | Future wiring |
| INDEPENDENT_REVIEW | session.list | Inspect session associations | Future wiring |
| BOUNDED_FIX | session.context | Retrieve bounded-fix context | Future wiring |
| MERGE_GATED | work_item.get | Re-read work-item authority | Future wiring |
| MERGE_GATED | work_item.update | Record authorized lifecycle change | Future wiring |
| Any active state | work_item.grant | Grant scoped access | Future wiring |
| Any active state | work_item.revoke | Revoke scoped access | Future wiring |
| Session lifecycle | session.unlink | Remove an obsolete session association | Future wiring |
| New work item | work_item.create | Create work-item record | Future wiring |

The MCP contract contains exactly ten tools:

1. work_item.create
2. work_item.get
3. work_item.list
4. work_item.update
5. work_item.grant
6. work_item.revoke
7. session.link
8. session.unlink
9. session.list
10. session.context

No `chatgpt.job.*` or `chatgpt.session.*` API is assumed.

No MCP call is made by this implementation.

## 9. Dry-run contract

Dry-run execution stops at the publication boundary.

| Boundary | Dry-run implementation | Production implementation |
|---|---|---|
| Work-item authority | MemoryWorkItemPort | Future authoritative port |
| Fencing | Existing Broker evaluator | Existing Broker evaluator |
| Plan recording | MemoryGitHubPort | Future durable plan record |
| Push | No operation | Not implemented |
| PR update | No operation | Not implemented |
| Merge | No operation | Not implemented |
| Time | Injected `now` | Injected authoritative clock |
| Random IDs | None generated | Not implemented |

The same `plan_with_ports` and `evaluate_publish` logic governs
authorization. The same `LoopArtifact` structure is used for all
successful states.

`FakeRemote` exposes counters for push, pull-request update and merge.
The dry-run executor does not invoke any of these operations.

Reproduction:

`cargo test --test loop_closure dry_run_never_invokes_remote_publication_operations`

The expected remote invocation count is zero.

## 10. Determinism

The executor does not call:

- Wall-clock APIs.
- Random-number generators.
- Network clients.
- LLM clients.
- Process execution.
- Git commands.

Time, worker identity, fencing token, lease expiry, idempotency key
and revision identifiers are explicit inputs.

Repeated runs with identical inputs and authority produce identical
serialized result bytes.

The deterministic digest vocabulary is not a cryptographic security
mechanism.

## 11. Explicit non-goals

| Capability | This release |
|---|---|
| Real GitHub event ingestion | Not implemented |
| Real GitHub state retrieval | Not implemented |
| MCP integration | Not implemented |
| LLM invocation | Not implemented |
| Code generation | Not implemented |
| Actual CI execution | Not implemented |
| Cryptographic review signatures | Not implemented |
| Reviewer authentication | Not implemented |
| Durable idempotency | Not implemented |
| Distributed transactional fencing | Not implemented |
| Real push | Not implemented |
| Real PR creation/update | Not implemented |
| Real merge | Not implemented |
| MERGED transition | Not implemented |
| Autonomous publication | DISABLED |

## 12. Implementation boundaries

This module adds one independent FSM and one deterministic executor.

It does not change:

- `ProcessingState` semantics.
- Existing `LoopDriver` deduplication behavior.
- Existing `evaluate_publish` validation order.
- Existing Broker port interfaces.
- Existing CI workflows.
- Existing MCP services.

The in-memory ports are test/dry-run substitutes. They are not
durable storage, distributed locks or production authority.

The first delivery proves deterministic local orchestration and
broker-gated authorization. It does not claim an operational,
autonomous repository-maintenance system.
