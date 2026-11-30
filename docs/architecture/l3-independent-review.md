# L3 Independent Review Mechanism

Status: Implementation specification
Version: 1
Scope: ai-memory-adapter / MA

## 1. Objective

Provide an independently generated, read-only, structured review verdict
bound to an exact Git base/head pair.

The Loop Driver may consume a verdict as review evidence only after the
review context and reviewer identity have passed isolation validation.

The mechanism fails closed when independence cannot be established.

## 2. Trust boundaries

The implementation has four separate trust boundaries.

### 2.1 Implementer

The Implementer can modify source code and produce implementation evidence.

The Implementer's conversation, attempts, anti-patterns, self-assessments,
and session summaries are not Reviewer evidence.

### 2.2 Reviewer

The Reviewer operates in a separate session.

The Reviewer receives only:

- Frozen Specification
- Base SHA and Head SHA
- Base..Head Git diff
- Deterministic checks bound to the exact Head SHA
- Trusted Reviewer historical findings
- Validated Git, CI, and Sandbox anchors

The Reviewer cannot:

- Modify implementation files
- Modify the repository
- Authorize publishing
- Merge a pull request
- Change Owner approval
- Change the allowed-path policy

### 2.3 Context compiler

The context compiler is responsible for the actual visibility boundary.

It must filter before sorting and budgeting.

A filtering failure is not an empty successful context.

A mixed precompiled context is rejected entirely.

The compiler does not authenticate an external platform identity.
It validates the explicit account and session identifiers and their
independence assertions supplied to MA.

### 2.4 Loop Driver

The Loop Driver consumes validated Verdict data.

It does not infer approval from a missing response, timeout, malformed
document, or unverified Reviewer identity.

## 3. Context compilation

Entry point:

`review_context::compile_context`

The compiler validates in this order:

1. Reviewer account identifiers
2. Account separation
3. Account-binding assertion
4. Reviewer session identifiers
5. Session separation
6. Independent-session assertion
7. Reviewer policy version
8. Precompiled-context contamination
9. Isolation proof
10. Source provenance completeness
11. Filter completion
12. Result completeness
13. Repository handoff
14. Git SHA validity
15. Frozen Specification provenance
16. Diff provenance and exact base/head binding
17. Deterministic check provenance and exact head binding
18. Historical Finding visibility
19. Anchor provenance and freshness
20. Character budget
21. Context hash

Any error aborts the compilation.

No ReviewerContext is returned on failure.

## 4. Visibility policy

The following source categories are excluded:

| Category | Reviewer visibility |
|---|---|
| Implementer attempt | Denied |
| Implementer anti-pattern | Denied |
| Conversation | Denied |
| Implementer self-assessment | Denied |
| Session summary | Denied |
| Mixed context | Entire package rejected |
| Unverified execution result | Denied |
| Trusted Reviewer Finding | Allowed |
| Frozen Specification | Allowed |
| Trusted Git diff | Allowed |
| Exact-head CI/test result | Allowed |
| Validated anchor | Allowed |

`include_attempts` is deliberately non-authoritative.

No request parameter may override the server-side Reviewer visibility policy.

## 5. Context hash

The implementation uses SHA-256 over deterministic JSON serialization.

Before hashing:

- Findings are sorted by record ID.
- Checks are sorted by check ID.
- Anchors are sorted by anchor ID.
- The compiled timestamp is omitted.
- Runtime-specific data is omitted.
- No random values are included.

The resulting hash identifies the actual compiled package.

## 6. Git anchor rules

Git SHA values must contain exactly 40 or 64 hexadecimal characters.

Every Diff is bound to both base and head.

Every deterministic check is bound to head.

Every Anchor is bound to both base and head.

A mismatch is a hard failure, not a warning.

A stale anchor cannot be used to override the current Git revision.

## 7. Verdict protocol

`review_verdict::ReviewVerdict` adds an outer validity state to the
three-value Hop verdict protocol.

### 7.1 Complete

A complete Verdict contains exactly one Hop verdict:

- approve
- request_changes
- reject

### 7.2 Incomplete

An incomplete Verdict has no Hop verdict.

It requires an explicit reason.

It maps to `RequestEvidence`.

### 7.3 Not independent

A not-independent Verdict has no Hop verdict.

It requires an explicit reason.

It maps to `Block`.

It must never be interpreted as approval or a request for an ordinary
implementation retry.

### 7.4 Evidence binding

Every evidence reference contains:

- Evidence identifier
- Source reference
- Exact reviewed head SHA
- Exact context hash

Every Finding must reference evidence included in the same Verdict.

## 8. Head invalidation

A Verdict is valid only for its exact reviewed head.

The validation operation must compare:

- Verdict reviewed head
- Current repository head
- Compiled context head

The base SHA and context hash must also match the original context.

Any mismatch invalidates the Verdict.

A new commit requires a new review.

## 9. Loop Driver integration contract

The integration layer must:

1. Create a reviewer DecisionRequest.
2. Reuse the existing Driver deadline.
3. Compile the Reviewer context.
4. Dispatch the read-only review.
5. Parse the structured Verdict.
6. Validate reviewer identity and context hash.
7. Validate exact base/head.
8. Map the result to an allowed action.
9. Submit a normal Driver decision through existing receipt validation.

The mapping is:

| Result | Driver action |
|---|---|
| APPROVE | Continue |
| REQUEST_CHANGES | Retry |
| REJECT | Block |
| INCOMPLETE | RequestEvidence |
| NOT_INDEPENDENT | Block |

The existing convergence maximum of three fix rounds remains authoritative.

Reviewer failures must not create an unlimited retry loop.

## 10. Merge and publication

An approved Verdict contributes to the Reviewer gate.

It does not independently satisfy the complete merge equation:

`MERGED = G AND C AND R AND S AND M AND P AND F AND B`

In particular:

- Owner approval remains mandatory.
- Current-head equality remains mandatory.
- Other governance gates remain mandatory.
- Sandbox publication authorization remains mandatory.
- PublishPlan creation remains outside Reviewer authority.

The Reviewer cannot authorize a PublishPlan.

## 11. Contract mapping

| Contract | Implementation |
|---|---|
| session-ops §9 | Role-scoped context and deterministic hash |
| session-ops §10 | Server-side isolation and fail-closed compilation |
| session-ops §18.4 R001-R010 | Reviewer visibility acceptance tests |
| session-ops §18.4 R011 | Account/session identity binding |
| session-ops §18.4 R012 | Cross-repository handoff |
| session-ops §18.6 A001-A009 | SHA and anchor validation |
| hop-protocol §5.3.4 | Structured three-value Hop verdict |
| hop-protocol §7.2 | Merge gate remains independent |
| hop-protocol §9.2 | Reviewer has no implementation or merge authority |
| hop-protocol §9.4 | Independent Principal, Session, Capability, ContextPack |
| NR-001 | Independent session, not role-playing within Implementer session |

## 12. Explicit implementation limitations

This MA implementation provides deterministic data validation and
context compilation.

It does not:

- Call GitHub GraphQL.
- Authenticate a ChatGPT account.
- Create a ChatGPT conversation.
- Force a platform-level new-session operation.
- Prove that a human operator did not copy Implementer content manually.
- Execute CI.
- Execute Git commands.
- Submit GitHub reviews.
- Merge pull requests.
- Create PublishPlans.
- Grant publication permissions.

The orchestration and external identity-attestation layers must provide
the asserted identity and provenance inputs.

MA rejects missing or contradictory assertions rather than inventing
platform-level proof.
