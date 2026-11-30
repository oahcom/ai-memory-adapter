# SO–MA Engineering Memory and Role-Scoped Compilation Contract

Version: 0.2.0  
Protocol version: 0.2  
Status: PROPOSED FOR IMPLEMENTATION — NOT EFFECTIVE  
Owner: Session Ops (protocol consumer and WorkItem authority)  
Counterparty: Memory Adapter (memory provider and context compiler)

## 1. Purpose and authority boundaries

This contract extends the v0.1 SO–MA direct memory contract with:

- Typed Engineering Memory.
- Append-only finding transition evidence.
- Role-scoped context compilation.
- Deterministic character-budget and truncation semantics.
- Persistent typed-record idempotency.
- Version negotiation and legacy degradation.

It does not transfer WorkItem lifecycle authority to MA.

SO owns:

- WorkItem identity and lifecycle.
- Session-to-WorkItem association.
- WorkItem DAG and scheduling.
- Role assignment and role-grant issuance.
- Runner invocation and acceptance of Runner artifacts.
- Review workflow and publication authorization.
- Event outbox and event dispatch.

MA owns:

- Memory persistence and retrieval.
- Typed-record validation and deduplication.
- WorkItem-scoped filtering.
- Role-specific context projection.
- Bounded context rendering.
- Provenance and immutable record preservation.

Runner owns deterministic execution facts:

- Commit and tree coordinates.
- File diffs and file hashes.
- Build, test, lint and CI results.
- Execution logs and artifact digests.
- Reproducible error fingerprints.

ChatGPT output is not a deterministic execution fact. MA MUST NOT convert an assistant statement into a Runner result, verified finding, passing check, or publication authorization.

## 2. Backward compatibility

Contract v0.1 remains supported without semantic changes.

A v0.1 request:

- MUST continue to use `contract_version: "0.1"`.
- MUST retain the existing `store` and `retrieve` operations.
- MUST retain the existing JSON Lines framing.
- MUST retain existing WorkItem scoping and provenance requirements.
- MUST retain existing response and error semantics.

A v0.2 implementation MUST support v0.1 and v0.2 requests concurrently.

A v0.2 implementation MUST NOT reinterpret a v0.1 `store` request as a typed record.

Legacy v0.1 entries remain legacy, untyped records. They MUST NOT be silently promoted to `invariant`, `ruling`, `open_finding`, or another typed kind.

Unknown v0.2 fields may be ignored only if doing so cannot weaken scope, provenance, role isolation, idempotency, or authority boundaries.

## 3. Protocol framing and envelope

Transport remains UTF-8 JSON Lines.

The v0.1 framing rules remain unchanged:

- One request per process invocation.
- The first complete JSON request line is the only request processed.
- One JSON response line on stdout.
- stdout contains protocol data only.
- stderr contains diagnostics only.
- The process does not wait for EOF after receiving a complete request line.

v0.2 request envelope:

```json
{
  "contract_version": "0.2",
  "request_id": "req_000001",
  "operation": "typed_store",
  "payload": {}
}
```

Required envelope fields:

- `contract_version`: exact string `"0.2"`.
- `request_id`: non-empty invocation correlation identifier.
- `operation`: supported v0.2 operation.
- `payload`: JSON object.

Supported v0.2 operations:

- `capabilities`
- `typed_store`
- `finding_transition`
- `compile`

The existing `store` and `retrieve` operations remain available under both supported contract versions, with their v0.1 semantics.

`request_id` is not an idempotency key.

## 4. Common Typed Engineering Memory record

Every typed record has this common structure:

```json
{
  "record_id": "mem_...",
  "work_item_id": "wi_<UUIDv4>",
  "session_id": "session-001",
  "kind": "invariant",
  "content": "The WorkItem lifecycle is owned by SO.",
  "typed_fields": {},
  "provenance": {
    "source_type": "user_instruction",
    "source_id": "session-001",
    "captured_at": "2026-11-30T10:00:00Z"
  },
  "authority_class": "owner_spec",
  "content_hash": "<generated-by-MA>",
  "anchor_sha": null,
  "created_at": "2026-11-30T10:00:00Z"
}
```

Required common fields:

- `work_item_id`
- `session_id`
- `kind`
- `content`
- `typed_fields`
- `provenance`
- `authority_class`

MA generates:

- `record_id`
- `content_hash`
- `created_at`

The caller MUST NOT choose or override those generated values.

`work_item_id` MUST be an SO-generated canonical `wi_<UUIDv4>` identifier. MA validates its format but does not claim to verify the existence or lifecycle status of the WorkItem in SO.

`session_id` identifies the originating session. It is not a substitute for `work_item_id`.

`provenance` preserves:

- `source_type`
- `source_id`
- `captured_at`

Allowed `source_type` values retain the v0.1 enumeration:

- `conversation`
- `user_instruction`
- `execution_result`
- `external_reference`

`authority_class` is one of:

- `owner_spec`
- `owner_ruling`
- `runner_artifact`
- `assistant_note`
- `user_note`
- `external_observation`

This field records the authority asserted by the trusted SO ingestion path. MA does not independently authenticate an Owner or Runner merely because a caller supplies a string value.

MA MUST NOT upgrade `assistant_note` or `user_note` into `owner_spec`, `owner_ruling`, or `runner_artifact`.

## 5. Typed kind enumeration and required fields

The v0.2 kind enumeration is closed:

- `invariant`
- `ruling`
- `open_finding`
- `attempt`
- `anti_pattern`
- `exact_anchor`

Unknown kinds MUST be rejected.

### 5.1 invariant

Required `typed_fields`:

```json
{
  "statement": "SO is the sole WorkItem lifecycle authority.",
  "scope": "architecture",
  "status": "active",
  "evidence_refs": []
}
```

Rules:

- `statement` is non-empty.
- `scope` is non-empty.
- `status` is `active` or `superseded`.
- `evidence_refs` is an array of stable references.
- An invariant does not become authoritative merely because it is stored.
- An `invariant` used in the reviewer view MUST have `authority_class: "owner_spec"`.

### 5.2 ruling

Required `typed_fields`:

```json
{
  "decision": "MA does not own WorkItem lifecycle transitions.",
  "rationale": "Lifecycle authority remains in SO.",
  "status": "proposed",
  "authority_ref": "owner-decision-reference",
  "effective_at": null,
  "supersedes": []
}
```

Allowed status values:

- `proposed`
- `effective`
- `superseded`
- `withdrawn`

Rules:

- `decision`, `rationale`, and `authority_ref` are non-empty.
- `effective_at` is required when status is `effective`.
- `effective` requires an Owner-authorized source reference accepted by SO.
- MA MUST NOT infer that a ruling is effective from assistant text or a review recommendation.
- A ruling used in the reviewer view MUST have `authority_class: "owner_ruling"` and an effective status confirmed by SO.

### 5.3 open_finding

Required `typed_fields`:

```json
{
  "finding_id": "F-001",
  "title": "Missing WorkItem scope validation",
  "description": "A query path can omit the explicit WorkItem scope.",
  "severity": "blocking",
  "status": "open",
  "acceptance_criteria": [
    "The query rejects a missing WorkItem ID."
  ],
  "evidence_refs": [],
  "revision": 1
}
```

Allowed severity values:

- `info`
- `low`
- `medium`
- `high`
- `blocking`

Allowed status values:

- `open`
- `fixed`
- `verified`
- `reopened`

Finding state transitions are append-only and defined in §6.

A finding's `finding_id` remains stable across revisions. Its content and evidence are immutable for a given record revision. A changed description or acceptance criterion creates a new record revision; it does not rewrite historical evidence.

### 5.4 attempt

Required `typed_fields`:

```json
{
  "attempt_id": "attempt-001",
  "round": 1,
  "goal": "Fix the WorkItem scope validation.",
  "action_summary": "Added explicit validation before query execution.",
  "outcome": "failed",
  "error_fingerprint": "sha256:...",
  "runner_execution_id": "runner-execution-001",
  "artifact_refs": [],
  "started_at": "2026-11-30T10:00:00Z",
  "finished_at": "2026-11-30T10:02:00Z"
}
```

Allowed outcome values:

- `started`
- `succeeded`
- `failed`
- `cancelled`

Rules:

- `round` is a positive integer.
- `runner_execution_id` is required for an attempt represented as a deterministic execution.
- `error_fingerprint` may be null only when no execution error occurred.
- `artifact_refs` identifies actual stored or externally retrievable artifacts.
- An assistant's description of an attempted command is not a Runner execution record.

### 5.5 anti_pattern

Required `typed_fields`:

```json
{
  "pattern_id": "AP-001",
  "pattern": "Treating an assistant assertion as a passing test.",
  "trigger": "A model reports that a test passed without Runner evidence.",
  "forbidden_action": "Mark the check as passed.",
  "safe_alternative": "Require a Runner-produced check artifact.",
  "status": "active",
  "evidence_refs": []
}
```

Allowed status values:

- `active`
- `retired`

An anti-pattern is guidance, not an authorization or executable policy override.

### 5.6 exact_anchor

Required `typed_fields`:

```json
{
  "anchor_type": "ci_check",
  "anchor_sha": "0123456789abcdef0123456789abcdef01234567",
  "path": null,
  "blob_sha": null,
  "artifact_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "runner_execution_id": "runner-execution-001",
  "check_name": "cargo test",
  "conclusion": "success",
  "line_start": null,
  "line_end": null
}
```

Allowed `anchor_type` values:

- `source_blob`
- `diff`
- `test_log`
- `ci_check`
- `runner_manifest`
- `commit_metadata`

Rules:

- `anchor_sha` is the exact Git commit SHA and MUST be a lowercase 40-character hexadecimal SHA-1 commit identifier.
- `artifact_sha256`, when present, MUST be a lowercase 64-character SHA-256 digest.
- `source_blob` requires `path` and `blob_sha`.
- `diff` requires a commit anchor and a retrievable diff artifact digest.
- `test_log` and `ci_check` require a Runner execution reference and artifact digest.
- `line_start` and `line_end` must either both be null or form a valid positive inclusive range.
- `conclusion` is populated only from the deterministic producer's actual result.
- MA stores the anchor; it does not independently prove that the referenced commit or artifact exists.

`anchor_sha` and `content_hash` are different identifiers:

- `anchor_sha` identifies the exact source commit to which evidence applies.
- `content_hash` identifies the immutable typed memory record.
- A record's `content_hash` MUST NOT be used as a substitute for a commit SHA.
- A commit SHA MUST NOT be treated as proof that tests passed.

## 6. Finding transitions

Finding transitions are append-only.

Allowed transitions:

| From | To | Guard |
|---|---|---|
| `open` | `fixed` | Implementer supplies a new exact commit anchor and a change/artifact reference |
| `fixed` | `verified` | Runner reports all required checks passing for the exact fix anchor; SO confirms required check policy |
| `fixed` | `reopened` | New deterministic failure or accepted review evidence invalidates the proposed fix |
| `verified` | `reopened` | A later exact anchor contains a reproducible regression or an authorized adjudication reopens the finding |
| `reopened` | `fixed` | A new fix revision and exact commit anchor are supplied |

Forbidden transitions:

- `open` directly to `verified`.
- `reopened` directly to `verified`.
- `verified` to `fixed`.
- Any transition that deletes or rewrites a previous transition.
- Any transition based only on an assistant's assertion.

A `finding_transition` request contains:

```json
{
  "contract_version": "0.2",
  "request_id": "req-transition-001",
  "operation": "finding_transition",
  "payload": {
    "work_item_id": "wi_<UUIDv4>",
    "record_id": "mem_finding_001",
    "expected_revision": 1,
    "expected_status": "open",
    "new_status": "fixed",
    "transition_idempotency_key": "wi-...:finding:F-001:revision-2",
    "evidence_anchor_sha": "0123456789abcdef0123456789abcdef01234567",
    "evidence_refs": []
  }
}
```

MA MUST compare `expected_revision` and `expected_status` inside the same SQLite transaction as the transition insert.

A mismatch returns `STATE_CONFLICT`. The caller must reread state; MA must not silently apply a stale transition.

`verified` is a Runner-backed state accepted by SO. A reviewer recommendation alone cannot produce it.

Reopening does not erase previous verification. It appends a new revision and invalidation event. The revision counter and transition sequence are monotonically increasing even when the status becomes `reopened`.

## 7. Typed store request and response

A typed store request requires:

- `work_item_id`
- `session_id`
- `kind`
- `content`
- `typed_fields`
- `provenance`
- `authority_class`
- `idempotency_key`

Example:

```json
{
  "contract_version": "0.2",
  "request_id": "req-store-001",
  "operation": "typed_store",
  "payload": {
    "work_item_id": "wi_<UUIDv4>",
    "session_id": "session-001",
    "kind": "invariant",
    "content": "SO owns WorkItem lifecycle.",
    "typed_fields": {
      "statement": "SO owns WorkItem lifecycle.",
      "scope": "architecture",
      "status": "active",
      "evidence_refs": []
    },
    "provenance": {
      "source_type": "user_instruction",
      "source_id": "session-001",
      "captured_at": "2026-11-30T10:00:00Z"
    },
    "authority_class": "owner_spec",
    "idempotency_key": "wi-...:invariant:architecture:001",
    "anchor_sha": null
  }
}
```

Response:

```json
{
  "contract_version": "0.2",
  "request_id": "req-store-001",
  "ok": true,
  "result": {
    "record_id": "mem_...",
    "content_hash": "sha256:...",
    "deduplicated": false
  }
}
```

MA calculates the canonical content hash. A caller-supplied hash is rejected.

## 8. Idempotency and coexistence with v0.1 content deduplication

`request_id` remains a correlation identifier.

Every v0.2 `typed_store` request MUST include an `idempotency_key`.

The typed record hash is calculated over a canonical, versioned representation of:

- kind
- WorkItem ID
- canonical typed fields
- immutable content
- anchor SHA
- provenance source identity and capture time
- authority class

The hash input uses a domain prefix, for example:

`MA:TYPED:0.2\n`

Canonical JSON rules:

- UTF-8.
- Object keys sorted lexicographically.
- No insignificant whitespace.
- Numbers represented consistently.
- Null values retained when part of the schema.
- Arrays retain their defined order.

The resulting SHA-256 is the typed record's `content_hash`.

Idempotency behavior:

1. Same WorkItem, same idempotency key, same canonical payload: return the existing record ID.
2. Same WorkItem, same idempotency key, different canonical payload: return `IDEMPOTENCY_CONFLICT`.
3. Same WorkItem, same typed content hash: return the existing record ID.
4. Same content with a different kind or materially different typed fields: distinct typed record.
5. Same content in different WorkItems: distinct records.

The existing v0.1 `memories` table and its `(work_item_id, content_hash)` uniqueness rule remain unchanged.

v0.2 typed records use a separate `engineering_memory` table and a separate typed-record uniqueness constraint. The old index is not repurposed, weakened, dropped, or silently redefined.

Legacy v0.1 entries are not silently copied into the typed table.

A retry after an uncertain outcome MUST use the same idempotency key.

## 9. Role-scoped compile request

The compile operation is:

`compile(work_item_id, role, budget)`

Request:

```json
{
  "contract_version": "0.2",
  "request_id": "req-compile-001",
  "operation": "compile",
  "payload": {
    "work_item_id": "wi_<UUIDv4>",
    "session_id": "session-review-001",
    "role": "reviewer",
    "focus": "Review the WorkItem implementation against its approved specification.",
    "budget": {
      "max_chars": 12000
    },
    "target_anchor_sha": "0123456789abcdef0123456789abcdef01234567",
    "role_grant": {
      "issuer": "SO",
      "subject": "session-review-001",
      "work_item_id": "wi_<UUIDv4>",
      "role": "reviewer",
      "scopes": ["memory.compile:reviewer"],
      "expires_at": "2026-11-30T10:30:00Z",
      "nonce": "unique-grant-nonce",
      "signature": "<SO-signature>"
    }
  }
}
```

Required:

- `work_item_id`
- `session_id`
- `role`
- `budget.max_chars`
- `role_grant`

Allowed roles:

- `implementer`
- `reviewer`
- `coordinator`

`max_chars` is a positive integer with a configured implementation ceiling. The initial implementation ceiling is 32,000 Unicode scalar values.

`target_anchor_sha` is optional for general context compilation. When supplied, anchor-dependent evidence MUST be restricted to that exact commit or explicitly related base-to-head evidence.

The role grant is issued by SO. MA verifies the signature against the configured SO public key and verifies:

- issuer
- subject
- WorkItem ID
- role
- allowed scope
- expiry
- nonce

A caller-supplied `role` without a valid grant is insufficient.

A reviewer grant MUST NOT authorize implementer context access.

## 10. Role-specific response schemas

The compile response contains:

- `work_item_id`
- `role`
- `policy_version`
- `context_chars`
- `budget_chars`
- `entries_included`
- `entries_omitted`
- `complete`
- role-specific `sections`
- `source_manifest`

### 10.1 Implementer view

May include:

- Active invariants.
- Effective rulings.
- Open and reopened findings.
- Anti-patterns.
- Previous attempts.
- Exact source and Runner anchors.
- Relevant legacy notes, clearly marked as untyped and lower trust.

Implementer output may contain historical free text, but MUST preserve its source and authority labels.

### 10.2 Reviewer view — hard isolation

The reviewer response is a different schema, not a filtered generic text blob.

Allowed sections:

- `spec`
- `anchors`
- `diffs`
- `deterministic_checks`

Example:

```json
{
  "spec": [
    {
      "record_id": "mem_spec_001",
      "kind": "invariant",
      "statement": "SO owns WorkItem lifecycle.",
      "source_ref": "owner-spec-reference"
    }
  ],
  "anchors": [
    {
      "anchor_sha": "0123456789abcdef0123456789abcdef01234567",
      "path": "src/example.rs",
      "blob_sha": "0123456789abcdef0123456789abcdef01234567"
    }
  ],
  "diffs": [
    {
      "anchor_sha": "0123456789abcdef0123456789abcdef01234567",
      "artifact_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "path": "src/example.rs",
      "diff_text": "<Runner-retrieved exact diff>"
    }
  ],
  "deterministic_checks": [
    {
      "anchor_sha": "0123456789abcdef0123456789abcdef01234567",
      "runner_execution_id": "runner-execution-001",
      "check_name": "cargo test",
      "conclusion": "success",
      "artifact_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      "output": "<Runner-produced check output>"
    }
  ]
}
```

The reviewer view MUST NOT contain:

- Implementer free-text notes.
- Assistant reasoning or self-reported progress.
- `attempt.action_summary`.
- Unverified finding descriptions authored by an implementer.
- Generic legacy memory content.
- Private coordinator discussion.
- Any field that permits implementer text to be smuggled into an allowed section.

Only approved Owner specification/ruling records and exact Runner/Git artifacts may populate the reviewer view.

The reviewer endpoint MUST NOT offer a fallback to generic v0.1 `retrieve`. A reviewer role grant is valid only for the reviewer projection.

If any required diff or deterministic check artifact is missing or omitted due to budget, `complete` MUST be false. A caller MUST NOT treat an incomplete reviewer context as a complete review basis.

### 10.3 Coordinator view

May include:

- WorkItem-scoped invariants and rulings.
- Finding state and revision metadata.
- Attempt summaries and error fingerprints.
- Exact anchors and Runner artifacts.
- Session and task coordination references.
- DAG dependency references supplied by SO.

The coordinator view does not grant the coordinator authority to alter SO lifecycle state or publish changes.

## 11. Character budget, ordering and truncation

Budget unit:

- Unicode scalar values, measured with Rust `chars().count()`.
- The budget includes rendered field names, values, separators and section framing.
- It does not count serialized JSON byte length.
- It does not count omitted records.

No record is partially truncated.

Records are ordered deterministically by:

1. Role-specific priority.
2. Kind rank.
3. Authority class rank.
4. `created_at` descending.
5. `record_id` ascending.

Initial priority order:

| Role | Priority order, highest first |
|---|---|
| Implementer | effective ruling, active invariant, open/reopened finding, anti-pattern, exact anchor, attempt, legacy note |
| Reviewer | approved specification, effective ruling, exact diff, deterministic check output, source anchor |
| Coordinator | effective ruling, active invariant, finding state, exact anchor, attempt summary, anti-pattern, session reference |

For equal priority, the ordering rules in this section are applied in order.

Admission algorithm:

1. Calculate the complete rendered size of the next record.
2. If it fits in the remaining budget, include it whole.
3. Otherwise omit that record whole and continue to the next candidate.
4. Never shorten a diff, check output, specification, or evidence record.
5. Return omission counts and `complete`.

If a required reviewer artifact is omitted, `complete` is false even if other reviewer sections fit.

An absent or invalid budget is an error. There is no implicit unlimited compile.

## 12. Capabilities and version negotiation

A v0.2 `capabilities` request returns:

- supported contract versions
- supported operations
- supported typed kinds
- supported roles
- maximum compile budget
- role policy version
- typed storage schema version

A v0.1 client continues to use v0.1 and does not need to negotiate v0.2.

A v0.2 client MUST NOT silently downgrade `compile`, `typed_store`, or `finding_transition` into v0.1 `store` or `retrieve`.

If a v0.2 operation is unsupported, MA returns an explicit error.

If a client receives `UNSUPPORTED_VERSION`, it may retry using v0.1 only for an operation whose v0.1 semantics are explicitly equivalent. There is no equivalent v0.1 operation for role-scoped compile or typed finding transitions.

## 13. Errors

v0.2 retains the v0.1 error envelope and adds:

- `INVALID_KIND`
- `INVALID_ROLE`
- `INVALID_ROLE_GRANT`
- `ROLE_GRANT_EXPIRED`
- `ROLE_AUTH_UNAVAILABLE`
- `INVALID_ANCHOR`
- `INVALID_TYPED_FIELDS`
- `IDEMPOTENCY_CONFLICT`
- `STATE_CONFLICT`
- `INCOMPLETE_CONTEXT`
- `BUDGET_EXCEEDED`
- `UNSUPPORTED_OPERATION`

Retryability is condition-specific.

A validation error, state conflict, or idempotency conflict is not automatically retryable.

A storage error is not automatically retryable.

An incomplete reviewer context is not a passing review.

## 14. Scope enforcement

Every typed record and compile request MUST contain an explicit WorkItem ID.

Every query MUST remain within that WorkItem.

MA MUST fail closed on a cross-WorkItem record.

MA MUST NOT infer WorkItem identity from session ID, title, or content.

SO independently verifies the WorkItem scope of every returned record before using it.

No global retrieval fallback is allowed.

## 15. Provenance and authority

Typed memory is historical engineering evidence, not an authority override.

MA preserves provenance and authority labels. It does not independently create Owner authorization, Runner facts, or SO lifecycle state.

Current authoritative instructions and source state take precedence over historical memory.

A historical ruling is not automatically current.

A Runner artifact is tied to its exact commit anchor and artifact digest.

A successful compile operation means that a bounded context was produced. It does not mean that its contents are true, current, complete, or approved.

## 16. Failure degradation

If typed storage is unavailable:

- v0.1 memory operations continue where safe.
- SO WorkItem lifecycle continues.
- No false typed-store success is returned.

If role-grant validation fails:

- The compile request is rejected.
- MA MUST NOT fall back to an unscoped or generic context.

If a reviewer artifact is missing:

- Reviewer compilation is marked incomplete.
- The caller cannot treat it as a complete review basis.

If storage returns a cross-WorkItem record:

- The operation fails closed.
- The record is not injected.

If a typed state transition conflicts:

- The caller rereads the latest revision.
- MA does not silently overwrite it.

## 17. Out-of-scope operations

v0.2 does not make MA responsible for:

- WorkItem creation or lifecycle transitions.
- WorkItem DAG mutation.
- Session creation or scheduling.
- ChatGPT job execution.
- Runner execution.
- Review authorization.
- Merge gate policy.
- Git publication.
- Merge or revert.
- Event outbox ownership.
- Cross-WorkItem search.
- Autonomous policy changes.

## 18. Acceptance tests

MA acceptance:

1. v0.1 store and retrieve remain unchanged.
2. v0.2 typed store validates every kind.
3. Unknown kinds are rejected.
4. Typed hash is deterministic across process restarts.
5. Same idempotency key and payload returns the same record.
6. Same idempotency key with different payload fails.
7. Different kinds with identical display content remain distinct typed records.
8. Existing v0.1 deduplication remains unchanged.
9. Finding transitions enforce expected status and revision.
10. `open` cannot transition directly to `verified`.
11. Only Runner-backed exact-anchor evidence can support `verified`.
12. Reviewer compile omits all implementer free text.
13. Reviewer compile rejects an invalid or expired role grant.
14. Reviewer compile cannot invoke generic retrieval as a fallback.
15. Missing required diff/check artifacts make the reviewer context incomplete.
16. Character-budget ordering and omission are deterministic.
17. A single record is never partially truncated.
18. WorkItem scope is enforced on every typed query.
19. Concurrent schema initialization is safe.
20. stdout remains one JSON response line; diagnostics remain on stderr.

SO/MA joint acceptance:

1. SO-issued role grants are accepted by MA.
2. Expired or wrong-role grants are rejected.
3. SO independently validates WorkItem scope.
4. SO rejects incomplete reviewer context as a complete review basis.
5. SO preserves Runner artifact coordinates.
6. A v0.1 SO client continues to work against a v0.2 MA binary.

## 19. Change control

v0.1 remains frozen and unchanged.

v0.2 is not effective until:

- MA v0.2 implementation is merged.
- SO mirror contract is updated to the same version.
- Matching contract versions and semantics are verified.
- SO/MA cross-repository compatibility tests pass.
- A recorded protocol decision identifies the effective version.

No unilateral protocol drift is permitted.</WritingBlock>

### v0.2 的三个重要设计选择

1. **Typed records 不塞进旧 `memories` 表的自由文本结构。** 旧接口继续工作；typed 数据独立保存，避免 v0.1 序列化结构和 B2 唯一索引受到破坏。
2. **Reviewer 不是拿到全部文本后再靠提示词“忽略”实现者内容。** Reviewer response 本身采用专用 schema，没有 `attempt.action_summary`、implementer notes 或 legacy free text 字段。
3. **Role 必须有 SO 签发的 grant。** 只传 `"role":"reviewer"` 不足以证明调用者是 reviewer。MA 通过 SO 公钥验证角色、WorkItem、session、scope 和 expiry。

---

## Q2 — Milestone 1 实施计划

### M1 目标

一个 MA PR 完成：

- v0.2 typed record 模型；
- SQLite typed 表及 finding transition 表；
- `typed_store` 和 `finding_transition`；
- `compile(work_item_id, role, budget)`；
- Reviewer 专用响应投影；
- v0.1 原接口不变。

**不在 M1 实现完整自循环调度器，也不接 SO event_outbox。**

### 文件与函数改动

| 文件 | 具体改动 |
|---|---|
| `src/adapter/models.rs` | 新增 `MemoryKind`、`AuthorityClass`、`TypedMemoryRecord`、六种 `TypedFields`、`FindingStatus`、`FindingTransition`、`CompileRole`、`CompileRequest`、`CompiledContext`、`ReviewerContext` 等类型和验证函数 |
| `src/adapter/mod.rs` | 新增独立的 `EngineeringMemoryAdapter` trait，避免破坏现有 `MemoryAdapter` trait 和外部实现 |
| `src/storage/sqlite.rs` | 新增 typed schema migration、`store_typed()`、`transition_finding()`、`query_typed_for_compile()` |
| `src/context/injector.rs` | 新增 `ContextCompiler` / `compile()`，按角色构建不同的类型化响应，不复用旧的通用自由文本注入路径 |
| `src/bin/memory-stdio.rs` | 扩展 version dispatch 和 operation routing，保留 v0.1 `store` / `retrieve` 的原路径 |
| `docs/integration/session-ops-contract-v0.2.md` | 加入本轮契约全文；v0.1 文件保持冻结 |

建议的新增函数签名：

```rust
// src/storage/sqlite.rs
pub async fn store_typed(
    &self,
    request: TypedStoreRequest,
) -> AdapterResult<TypedStoreResult>;

pub async fn transition_finding(
    &self,
    request: FindingTransitionRequest,
) -> AdapterResult<FindingTransitionResult>;

pub async fn query_typed_for_compile(
    &self,
    request: CompileQuery,
) -> AdapterResult<Vec<TypedMemoryRecord>>;
```

```rust
// src/context/injector.rs
pub async fn compile(
    store: &dyn EngineeringMemoryAdapter,
    request: CompileRequest,
) -> AdapterResult<CompiledContext>;
```

`ContextInjector::inject()` 和 `inject_work_item()` 保留现有行为；不要在 M1 将它们改写成 v0.2 compile 的别名。

### SQLite schema

建议增加独立表，不修改旧表的去重语义：

```sql
CREATE TABLE IF NOT EXISTS engineering_memory (
    record_id TEXT PRIMARY KEY NOT NULL,
    work_item_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    content TEXT NOT NULL,
    typed_fields_json TEXT NOT NULL,
    authority_class TEXT NOT NULL,
    provenance_json TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    anchor_sha TEXT,
    created_at TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS
    idx_engineering_memory_work_item_hash
ON engineering_memory(work_item_id, content_hash);

CREATE INDEX IF NOT EXISTS
    idx_engineering_memory_scope_kind_created
ON engineering_memory(work_item_id, kind, created_at DESC, record_id);
```

Finding 状态转换使用 append-only 表：

```sql
CREATE TABLE IF NOT EXISTS engineering_memory_transitions (
    transition_id TEXT PRIMARY KEY NOT NULL,
    record_id TEXT NOT NULL,
    work_item_id TEXT NOT NULL,
    finding_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    from_status TEXT NOT NULL,
    to_status TEXT NOT NULL,
    transition_idempotency_key TEXT NOT NULL,
    evidence_anchor_sha TEXT,
    evidence_refs_json TEXT NOT NULL,
    actor_role TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(work_item_id, transition_idempotency_key),
    UNIQUE(record_id, revision)
);
```

必要索引：

```sql
CREATE INDEX IF NOT EXISTS
    idx_engineering_transitions_finding_revision
ON engineering_memory_transitions(work_item_id, finding_id, revision DESC);
```

迁移约束：

- 沿用现有 `BEGIN IMMEDIATE` + schema 检查 + commit/rollback 模式。
- 每个新列或新表都必须可重复检查，不依赖“只会启动一次”。
- 旧 `memories` 表的行不自动搬迁。
- 旧 `memories` 表的 `(work_item_id, content_hash)` 唯一索引不删除、不改定义。
- typed 表使用自己的 `content_hash` 计算和唯一索引。
- 不将旧数据自动标记为 `invariant` 或 `ruling`。
- 不在迁移期间对历史记录做隐式修复或语义推断。

**特别注意：** 当前我读取的远端 `main` 源码没有 B2 `content_hash` 实现。因此执行端必须在确定 PR base 后先做一次 schema preflight。如果最终 base 不含 B2，M1 不得把“保留 B2 索引”写成已通过的前置事实；应先让 #46 的最终实现进入 base，再实施本迁移。

### `memory-stdio.rs` 路由

当前入口的 `handle()` 对 `contract_version` 做严格版本判断，并只接受 `store` / `retrieve`。建议按版本分派：

```text
contract_version = 0.1
    store    -> 原 store()
    retrieve -> 原 retrieve()
    other    -> 原错误语义

contract_version = 0.2
    store             -> 原 v0.1 store 语义
    retrieve          -> 原 v0.1 retrieve 语义
    capabilities      -> capabilities()
    typed_store       -> typed_store()
    finding_transition-> finding_transition()
    compile           -> compile()
    other             -> INVALID_OPERATION
```

响应 envelope 必须回显实际请求版本，不能继续无条件用一个固定 `CONTRACT_VERSION` 常量写 `"0.1"`。

### M1 必须新增的 Rust 测试

| 测试名 | 关键断言 |
|---|---|
| `v01_store_and_retrieve_remain_compatible` | 原请求、原响应字段和原作用域行为不变 |
| `typed_store_rejects_unknown_kind` | 未知 kind 返回 `INVALID_KIND` |
| `typed_store_validates_kind_required_fields` | 六种 kind 分别拒绝缺失必填字段 |
| `typed_hash_is_stable_across_serialization_order` | JSON key 顺序变化不改变 hash |
| `typed_hash_separates_different_kinds` | 相同 content、不同 kind 得到不同 typed hash |
| `typed_store_same_idempotency_key_returns_existing_id` | 重试返回同一个 record ID |
| `typed_store_idempotency_key_payload_conflict_fails` | 相同 key、不同 payload 返回冲突 |
| `typed_store_does_not_change_legacy_deduplication` | v0.1 去重行为不变 |
| `finding_open_to_fixed_requires_exact_anchor` | 缺少 anchor 时拒绝 |
| `finding_open_to_verified_is_rejected` | 禁止跳过 fixed |
| `finding_fixed_to_verified_requires_runner_evidence` | 没有 Runner artifact 不得 verified |
| `finding_transition_uses_compare_and_swap_revision` | 并发旧 revision 不能覆盖新状态 |
| `finding_transition_retry_is_idempotent` | 同 transition key 不重复追加 |
| `compile_reviewer_excludes_implementer_text` | Reviewer response 中不存在 implementer free text |
| `compile_reviewer_rejects_invalid_role_grant` | 错误角色、错误 WorkItem、过期 grant 均拒绝 |
| `compile_reviewer_has_no_generic_retrieve_fallback` | reviewer 路径不能退化为通用 retrieve |
| `compile_reviewer_requires_complete_diff_and_checks` | 必需 artifact 缺失时 `complete=false` |
| `compile_budget_uses_unicode_scalar_count` | 中英文、emoji 按 Unicode scalar 计数 |
| `compile_budget_order_is_deterministic` | 同一数据重复编译排序完全相同 |
| `compile_omits_whole_records_only` | 不截断单条记录 |
| `compile_isolated_by_work_item` | 任何跨 WorkItem 数据都拒绝 |
| `concurrent_typed_schema_initialization_is_safe` | 多进程初始化不会留下半迁移状态 |

### M1 不做什么

以下内容明确排除，避免一个 PR 变成整个自循环系统的重写：

- 不修改 SO 的 WorkItem 状态机。
- 不实现 `event_outbox` 或 `MCPEventDispatcher`。
- 不实现 ChatGPT session 创建、轮换或异步 job 调度。
- 不实现 WorkItem DAG。
- 不实现 Runner。
- 不实现 Fenced Publication Broker。
- 不执行 Git push、PR 创建、merge 或 revert。
- 不让 MA 决定 finding 是否 verified；MA 只校验并保存带 Runner 证据的转换。
- 不引入向量数据库、embedding 或新的检索后端。
- 不做历史自由文本自动分类。
- 不改 v0.1 contract 的冻结文本。
- 不在 MA 中实现全局 WorkItem 搜索。
- 不在 M1 将 MA 变成 WorkItem 生命周期权威。

M1 完成标准是：旧客户端不受影响，新 typed API 可持久化、去重、按角色编译，Reviewer 投影在 schema 层没有实现者自由文本入口。

---

## Q3 — 确定性 Loop Driver v0 规格

### 3.1 组件职责

| 组件 | 职责 | 不负责 |
|---|---|---|
| SO Coordinator | WorkItem 生命周期、DAG、session/job 调度、事件 outbox | 代码执行事实 |
| MA | typed memory、角色上下文编译 | WorkItem 生命周期、merge |
| ChatGPT Implementer | 根据 implementer context 提出修改方案 | 声称测试通过 |
| ChatGPT Reviewer | 根据 reviewer context 形成 review recommendation | 伪造 Runner 结果、授权 merge |
| Runner | checkout、diff、build、test、lint、artifact 生成 | Owner 授权 |
| Merge Gate Evaluator | 对精确坐标和必需 checks 做确定性判定 | 修改源码 |
| Fenced Publication Broker | 校验授权、fencing token、坐标并执行发布 | 自行生成 Owner 授权 |
| Owner Authorization | 对精确发布对象事前授权 | 代替 Runner 生成测试结果 |

### 3.2 事件名与生产者

事件采用带版本的命名：

`engineering.<aggregate>.<event>.v1`

| 事件 | 唯一生产者 | 消费者 | 主要 artifact |
|---|---|---|---|
| `engineering.work_item.ready.v1` | SO | Coordinator | WorkItem snapshot + DAG version |
| `engineering.context.compile_requested.v1` | SO | MA | Compile request |
| `engineering.context.compiled.v1` | SO（验证 MA 响应后） | Coordinator / ChatGPT | Context digest + policy version |
| `engineering.session.turn_requested.v1` | SO | Session Dispatcher | Role + context digest |
| `engineering.session.turn_completed.v1` | SO | Coordinator | Session/job result reference |
| `engineering.runner.execution_requested.v1` | SO | Runner | Exact checkout coordinates + command manifest |
| `engineering.runner.execution_completed.v1` | Runner，经 SO 验证后入账 | Coordinator / Gate | Runner manifest + commit + diff + checks |
| `engineering.runner.execution_failed.v1` | Runner，经 SO 验证后入账 | Coordinator | Exit code + log digest + fingerprint |
| `engineering.finding.opened.v1` | SO 接受有来源的 finding 后 | Coordinator / MA | Finding record |
| `engineering.finding.fixed.v1` | SO 接受 implementer 的 fix evidence 后 | Runner / MA | Exact fix anchor |
| `engineering.finding.verified.v1` | SO 接受 Runner 全绿证据后 | Coordinator / MA | Check manifest |
| `engineering.finding.reopened.v1` | SO 接受新失败或授权裁决后 | Coordinator / MA | Regression evidence |
| `engineering.review.recommendation.v1` | Reviewer session，经 SO 接收 | Coordinator | Non-authoritative recommendation |
| `engineering.merge_gate.evaluate_requested.v1` | SO | Merge Gate Evaluator | Exact base/head + policy |
| `engineering.merge_gate.evaluated.v1` | Merge Gate Evaluator | SO | Gate result + check manifest |
| `engineering.publication.authorized.v1` | Owner Authorization service | Broker | Signed exact-scope authorization |
| `engineering.publication.started.v1` | Broker | SO | Fencing token + target coordinates |
| `engineering.publication.completed.v1` | Broker | SO | Published commit/ref |
| `engineering.publication.rejected.v1` | Broker | SO | Rejection reason |
| `engineering.session.rotate_requested.v1` | SO | Session Dispatcher | Rotation reason + next session generation |
| `engineering.loop.blocked.v1` | SO Circuit Breaker | Owner / Coordinator | Block reason + evidence |

MA 不直接产生 WorkItem lifecycle 事件，也不拥有 SO 的 `event_outbox`。

MA 操作成功后由 SO 读取响应、验证 scope 和结果，再决定是否产生 SO 事件。

### 3.3 FSM 状态

主状态：

```text
IDLE
READY
CONTEXT_COMPILED
SESSION_ACTIVE
EXECUTING
EVIDENCE_READY
REVIEW_PENDING
FIX_REQUIRED
GATE_PENDING
PUBLICATION_AUTHORIZED
PUBLISHING
COMPLETE
BLOCKED
```

迁移表：

| 当前状态 | 事件 / guard | 下一状态 | 产出 artifact |
|---|---|---|---|
| `IDLE` | SO 确认 WorkItem ready | `READY` | WorkItem snapshot |
| `READY` | MA compile 成功且 grant 有效 | `CONTEXT_COMPILED` | Context digest + policy version |
| `CONTEXT_COMPILED` | SO 创建对应 role session | `SESSION_ACTIVE` | Session ID + generation |
| `SESSION_ACTIVE` | 需要确定性执行 | `EXECUTING` | Runner execution request |
| `EXECUTING` | Runner 成功并提交完整 manifest | `EVIDENCE_READY` | Exact SHA + diff + checks |
| `EXECUTING` | Runner 失败 | `FIX_REQUIRED` 或 `BLOCKED` | Error fingerprint + logs |
| `EVIDENCE_READY` | 需要独立 review | `REVIEW_PENDING` | Reviewer compile manifest |
| `REVIEW_PENDING` | 存在有效 blocking finding | `FIX_REQUIRED` | Finding records |
| `REVIEW_PENDING` | Review recommendation + required checks 满足 | `GATE_PENDING` | Recommendation + exact evidence |
| `FIX_REQUIRED` | fix rounds 未超限 | `READY` | 新 attempt revision |
| `FIX_REQUIRED` | fix rounds 达上限 | `BLOCKED` | Circuit-breaker artifact |
| `GATE_PENDING` | Gate PASS，尚无 Owner 授权 | `GATE_PENDING` | Gate result |
| `GATE_PENDING` | Gate PASS + 精确 Owner 授权 + 有效 fencing token | `PUBLICATION_AUTHORIZED` | Signed authorization |
| `PUBLICATION_AUTHORIZED` | Broker 二次校验通过 | `PUBLISHING` | Publication request |
| `PUBLISHING` | Broker 返回匹配的实际发布结果 | `COMPLETE` | Published SHA/ref |
| 任意非终态 | 坐标漂移、签名错误、过期 fencing token、scope violation | `BLOCKED` | Rejection evidence |

`COMPLETE` 和 `BLOCKED` 是终态。重新运行必须创建新的 loop generation，不得重写原终态记录。

### 3.4 单调棘轮

单调性作用于以下字段，而不是要求状态名称按字母或数字递增：

- `loop_generation`
- `event_sequence`
- `attempt_sequence`
- `finding_revision`
- `fencing_epoch`
- `publication_authorization_id`

这些值只增不减。

状态变更必须附带：

- `expected_state`
- `expected_generation`
- `event_id`
- `artifact_refs`

任何旧 session、旧 event 或旧 Runner 回报都不能覆盖更新 generation 的状态。

`verified → reopened` 是追加一条新 finding revision，不是删除之前的 verified 证据。

### 3.5 Fencing token

`fencing_token` 采用每个 publication resource 独立递增的 epoch：

```text
resource = repository + target_ref
fencing_token = (epoch, lease_id, expires_at, issuer, signature)
```

规则：

1. SO 在创建新的 publication lease 时分配严格递增的 epoch。
2. SO 对 token 签名；Broker 验证签名、issuer、resource 和有效期。
3. Broker 持久化每个 resource 已接受的最高 epoch。
4. 小于或等于已消费 epoch 的 token 一律拒绝。
5. token 不等于 Owner 授权；它只防止旧 session 或旧任务继续发布。
6. publication authorization 必须单独绑定 WorkItem、PR/ref、base SHA、head SHA、操作范围和有效期。
7. Broker 在执行前再次核对 live base/head 与授权坐标。
8. 坐标变化、token 过期或授权失效时 fail closed。

Fencing token 不能只使用 session ID、时间戳或随机 UUID 代替。epoch 必须可比较、可持久化、可验证。

### 3.6 Circuit breaker 表达式

初始参数建议由 SO 配置，而不是由 ChatGPT 在运行中自行修改：

```text
max_fix_rounds = 3
error_fingerprint_repeat = 3
max_turns_per_session = 12
```

这些是初始建议值，不是 MA 数据库常量。

**Fix round：**

```text
fix_rounds =
  count(distinct Runner-produced fix revisions accepted by SO)
```

当：

```text
unresolved_blocking_findings > 0
AND fix_rounds >= max_fix_rounds
```

结果：

```text
BLOCKED(MAX_FIX_ROUNDS_EXCEEDED)
```

一次 ChatGPT 对话或一次重试不自动计为 fix round。必须有新的 Runner 执行和可识别的修复 revision。

**重复错误指纹：**

```text
error_fingerprint =
  SHA256(
    runner_tool_id
    || normalized_command
    || exit_code
    || normalized_stderr
    || input_manifest_digest
  )
```

连续相同指纹计数：

```text
repeat_count(fp) =
  consecutive occurrences of fp within the current loop generation
```

当：

```text
repeat_count(fp) >= error_fingerprint_repeat
```

结果：

```text
BLOCKED(REPEATED_DETERMINISTIC_FAILURE)
```

归一化必须由 Runner 产生固定规则；不得由 ChatGPT 自行改写 stderr 以消除重复指纹。

**Session rotation：**

```text
rotate =
  turn_count >= max_turns_per_session
  OR session_terminal
  OR context_policy_version_changed
  OR context_digest_changed_for_required_review
```

轮换后：

- 新 session generation 增加。
- 重新从 MA 编译角色上下文。
- 保留 fix round 计数。
- 保留 error fingerprint 历史。
- 保留 finding revision。
- 保留 fencing epoch 高水位。
- 不因 session 轮换重置 circuit breaker。

Session rotation 不是修复，不是验证，也不是授权。

### 3.7 SO event_outbox 边界

SO 是 `event_outbox` 的唯一 owner。

生产者：

- SO WorkItem lifecycle service。
- SO session/job lifecycle service。
- SO 在验证 Runner artifact 后的事件接收服务。
- SO 在验证 MA response 后的上下文事件接收服务。

消费者：

- SO `MCPEventDispatcher`。
- ChatGPT session/job dispatch adapters。
- Runner dispatch adapter。
- Gate/Broker integration adapter。

MA：

- 不写 SO `event_outbox`。
- 不分配 SO event sequence。
- 不直接创建 ChatGPT session。
- 不直接消费 WorkItem lifecycle event。
- 只响应 SO 发来的 memory/compile 请求。

Outbox 至少一次投递；消费端必须幂等。

建议 event idempotency key：

```text
event_key =
  work_item_id
  + aggregate_type
  + aggregate_id
  + aggregate_version
  + event_type
```

每次真实状态变更增加 `aggregate_version`。同一状态版本的重复投递返回原处理结果，不重复创建 session、Runner execution 或 publication。

SO outbox event ID 与 MA `idempotency_key` 是两个不同层次的键，不可互换。

## 4. 角色能力矩阵

角色权限必须通过 SO role grant 下发。ChatGPT prompt 中自称的角色没有授权效力。

| 能力 / 工具族 | Implementer | Reviewer | Coordinator |
|---|---|---|---|
| `memory.compile(implementer)` | Allow | Deny | Allow |
| `memory.compile(reviewer)` | Deny | Allow | Allow |
| `memory.typed_store(attempt)` | Allow | Deny | Allow |
| `memory.typed_store(open_finding)` | Allow | Allow recommendation only | Allow |
| `memory.typed_store(exact_anchor)` | Deny；Runner ingestion only | Deny | Deny；Runner ingestion only |
| `work_item.read` | Allow | Allow | Allow |
| `work_item.submit` | Request only | Deny | Allow |
| `work_item.finish` | Deny | Deny | Request only; SO validates |
| `session.read` | Own session | Assigned reviewer session | Authorized sessions |
| `session.send` | Own implementer session | Own reviewer session | Dispatch only |
| `job.get / job.wait` | Own jobs | Assigned review jobs | Authorized jobs |
| `runner.submit` | Request only through SO | Deny | Allow |
| `runner.artifact.read` | Own task artifacts | Assigned exact review artifacts | Allow |
| `git.diff.read` | Own task scope | Exact assigned base/head only | Allow |
| `ci.checks.read` | Own task scope | Exact assigned head only | Allow |
| `finding.recommend` | Allow | Allow | Allow |
| `finding.transition` | Request fixed | Reopen recommendation only | SO validates transition |
| `review.verdict.write` | Deny | Deny authoritative verdict; recommendation only | Deny |
| `merge_gate.evaluate` | Deny | Deny | Allow request only |
| `publication.authorize` | Deny | Deny | Deny |
| `publication.execute` | Deny | Deny | Deny |
| `event_outbox.read/ack` | Deny | Deny | SO dispatcher only |

Spawn limits:

| Role | `max_spawn_depth` | Rule |
|---|---:|---|
| Implementer | 0 | Cannot spawn child agents or delegate another implementation session |
| Reviewer | 0 | Cannot spawn sub-reviewers or delegate verdicts |
| Coordinator | 2 | May create bounded implementer/reviewer children; cannot create unbounded recursive coordinator trees |

All roles:

- Cannot manufacture Runner facts.
- Cannot mint Owner authorization.
- Cannot bypass fencing.
- Cannot publish directly.
- Cannot turn a recommendation into a verified finding.
- Cannot alter a role grant.

Authoritative review verdict and publication authorization are outside the three ChatGPT roles. The Reviewer may produce a recommendation; SO records it as non-authoritative until the applicable adjudication policy is satisfied.

Actual MCP tool names MUST be mapped from the verified SO tool registry. This matrix defines logical capabilities, not an assertion that a particular unverified SO PR has already implemented them.

## 5. Implementation order

1. Confirm exact MA `main` SHA and B2 schema state.
2. Wait for MA PR #41 and #46 to merge, or obtain an explicit owner-approved integration plan that incorporates their final changes.
3. Inspect #42 for SQLite artifact/storage migration overlap before selecting the M1 base.
4. Add the v0.2 contract and typed-memory implementation in MA.
5. Run MA unit, migration, compatibility, idempotency, role-isolation and process-level acceptance tests.
6. Coordinate the matching SO v0.2 contract and role-grant implementation.
7. Only after joint compatibility tests pass, enable v0.2 compile calls in SO.
8. Implement the SO Loop Driver and event outbox integration.
9. Implement Runner artifact ingestion and deterministic Gate.
10. Implement Fenced Publication Broker and Owner authorization integration.

No stage may treat an assistant's self-reported success as a deterministic artifact.

