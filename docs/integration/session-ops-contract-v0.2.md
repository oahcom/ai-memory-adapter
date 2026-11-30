# ChatGPT Session Ops Integration Contract v0.2.0

- **文件路径**：`docs/integration/session-ops-contract-v0.2.md`
- **Protocol version**：`0.2`
- **Contract version**：`0.2.0`
- **Status**：PROPOSED — PENDING SO MIRROR AND CROSS-REPOSITORY ACCEPTANCE
- **Effective date**：待 SO 与 MA 双仓库批准
- **Supersedes**：无；本版本是 v0.1 的增量扩展
- **Related model**：[`docs/architecture/engineering-memory-model.md`](../architecture/engineering-memory-model.md)

---

## §1. 目的与适用范围

本契约定义 Memory Adapter（MA）作为工程工作记忆内核（Engineering Working Memory Kernel）的外部协议。

v0.2 在既有被动文本记忆能力之上增加：

1. 结构化工程记忆（Typed Engineering Memory）的写入与读取。
2. Finding、Blocker、Invariant、Ruling、Attempt、AntiPattern、Anchor 的生命周期和数据约束。
3. 按角色编译上下文（Role-Scoped Context Compilation）。
4. Reviewer 上下文硬隔离（Reviewer Hard Isolation）。
5. 内容幂等、版本替代关系和持久写入回执。
6. 可重复计算的上下文编译结果及其 SHA-256 锚定元数据。

本契约只规定 MA 与调用方之间的数据协议、作用域、可见性、排序、资源预算和错误语义。

本契约不授予 MA 执行 Git、运行 CI、创建或合并 PR、启动 ChatGPT 会话或修改 SO WorkItem State 的权限。

**权威边界：**

- Git 仓库中的实际提交是源码状态的权威。
- Sandbox Executor 的执行记录是测试执行事实的权威。
- SO WorkItem State 是 SO 管理的 WorkItem 状态的权威。
- GitHub Issue、PR 和 CI 数据是相应 GitHub 对象状态的权威。
- MA 保存历史证据、工程约束、判断记录和可追溯引用，不取代上述权威来源。
- ChatGPT 会话内容不能单独证明测试通过、源码已合并或 CI 已成功。

## §2. v0.1 兼容关系

### 2.1 向后兼容原则

v0.2 保留 v0.1 的协议入口和原有操作：

- `store`
- `retrieve`

v0.1 客户端继续使用：

```json
{
  "contract_version": "0.1",
  "request_id": "req-001",
  "operation": "store",
  "payload": {}
}
```

其既有行为不因 v0.2 增加的结构化记忆能力而改变。

新增能力只能通过：

1. 新 operation 名称；
2. 不改变既有语义的新增可选字段；
3. 新 operation 对应的新响应字段；

提供。

不得将 v0.1 的 `store` 或 `retrieve` 静默重定义为结构化记忆操作。

### 2.2 版本协商

请求信封：

```json
{
  "contract_version": "0.2",
  "request_id": "req-002",
  "operation": "store_engineering_memory",
  "payload": {}
}
```

规则：

- `contract_version` 为协议版本字符串，不是 SemVer 完整版本。
- v0.1 请求仍按 v0.1 规则处理。
- v0.2 请求只能调用已在 v0.2 契约中定义的 operation。
- 未知版本返回 `UNSUPPORTED_VERSION`。
- 未知 operation 返回 `INVALID_OPERATION`。
- 不允许根据 payload 内容猜测调用方意图。
- 不允许把 v0.2 请求自动降级为 v0.1 请求。

### 2.3 传输兼容

v0.1 已定义的传输约束保持不变：

| 项目 | 契约 |
|---|---|
| 传输 | JSON Lines over stdin/stdout |
| 进程处理 | 一次进程只处理第一个完整请求行 |
| stdout | 只允许协议响应数据 |
| stderr | 诊断日志 |
| 成功退出码 | 0 |

OPEN: 当前 `origin/main` 的实现是否已满足单请求进程语义，必须结合 Issue #35 的修复证据确认。v0.2 不得以新增 operation 为理由改变该约束。

## §3. 通用请求与响应信封

### 3.1 请求信封

```json
{
  "contract_version": "0.2",
  "request_id": "req-2026-0001",
  "operation": "retrieve_engineering_memory",
  "payload": {
    "work_item_id": "WI-123"
  }
}
```

字段：

| 字段 | 必填 | 类型 | 约束 |
|---|---|---|---|
| `contract_version` | 是 | string | 固定为 `"0.2"` |
| `request_id` | 是 | string | 1–128 UTF-8 bytes |
| `operation` | 是 | string | 必须是已注册 operation |
| `payload` | 是 | object | 必须符合对应 operation schema |

### 3.2 成功响应

```json
{
  "contract_version": "0.2",
  "request_id": "req-2026-0001",
  "ok": true,
  "result": {}
}
```

### 3.3 失败响应

```json
{
  "contract_version": "0.2",
  "request_id": "req-2026-0001",
  "ok": false,
  "error": {
    "code": "INVALID_SCOPE",
    "message": "work_item_id is required",
    "retryable": false
  }
}
```

`message` 是诊断信息，不得作为机器决策依据。

`retryable` 只表示是否允许调用方考虑重试，不保证重试必然成功。

### 3.4 request_id

`request_id` 是请求关联标识。

- 所有响应必须回显原请求 ID。
- 不得把 `request_id` 当作内容唯一键。
- 不得仅因两个请求具有相同 `request_id` 就推断其业务操作已经成功。
- 持久幂等必须由 §12 定义的内容哈希与写入回执实现。

## §4. Operation 注册表

| Operation | 版本 | 用途 |
|---|---|---|
| `store` | v0.1 | 原始文本记忆写入 |
| `retrieve` | v0.1 | 原始文本记忆检索 |
| `store_engineering_memory` | v0.2 | 写入一条结构化工程记忆 |
| `retrieve_engineering_memory` | v0.2 | 按 WorkItem 读取结构化工程记忆 |
| `compile_context` | v0.2 | 为指定角色编译确定性上下文包 |

v0.2 不引入隐式批量写入、网络服务或会话管理 operation。

## §5. 工程记忆统一模型

### 5.1 类型枚举

结构化记忆必须且只能属于以下一种类型：

```text
blocker
finding
invariant
ruling
attempt
anti_pattern
anchor
```

类型与模型定义对应：

| 类型 | 模型分类 | 用途 |
|---|---|---|
| `blocker` | OpenFinding | 阻塞工程推进的问题 |
| `finding` | OpenFinding | 独立识别的工程问题 |
| `invariant` | Invariant/Ruling | 冻结约束 |
| `ruling` | Invariant/Ruling | 已批准的工程裁决 |
| `attempt` | AttemptRecord | 一次具体执行或修复尝试 |
| `anti_pattern` | AttemptRecord & AntiPattern | 已确认不应重复的失败模式 |
| `anchor` | ExactAnchor | 可验证的客观事实引用 |

模型详细分类、持久化映射和角色可见性参见：

[`engineering-memory-model.md`](../architecture/engineering-memory-model.md)。

### 5.2 统一记录格式

所有结构化记忆在逻辑上采用以下公共字段：

```json
{
  "memory_id": "mem-123",
  "work_item_id": "WI-123",
  "memory_type": "finding",
  "schema_version": 1,
  "content": "The integration test fails when the work item has no parent.",
  "status": "open",
  "severity": "major",
  "source_type": "execution_result",
  "source_id": "run-456",
  "captured_at": "2026-11-30T06:00:00Z",
  "author_role": "reviewer",
  "supersedes": null,
  "metadata": {}
}
```

公共字段定义：

| 字段 | 必填 | 类型 | 约束 |
|---|---|---|---|
| `memory_id` | 是 | string | 1–128 UTF-8 bytes；WorkItem 内唯一 |
| `work_item_id` | 是 | string | 1–128 UTF-8 bytes；禁止为空 |
| `memory_type` | 是 | enum | §5.1 中的类型 |
| `schema_version` | 是 | integer | 当前为 `1` |
| `content` | 是 | string | 非空；最多 8192 UTF-8 bytes |
| `status` | 依类型 | enum | 必须符合具体类型的状态枚举 |
| `severity` | 依类型 | enum | 仅允许在适用类型中使用 |
| `source_type` | 是 | enum | 继承 v0.1 的四种来源 |
| `source_id` | 是 | string | 1–128 UTF-8 bytes |
| `captured_at` | 是 | string | RFC3339 UTC |
| `author_role` | 是 | enum | `coordinator`、`implementer`、`reviewer`、`system` |
| `supersedes` | 否 | string/null | 被本记录替代的记录 ID |
| `metadata` | 否 | object | 默认 `{}`；最多 128 个顶层属性 |

`author_role` 不能由不可信调用方自行声明后直接作为权限凭证。

服务端必须从已认证调用身份和授权 capability 推导真实角色。请求中出现与认证身份不一致的角色声明时，返回 `SCOPE_VIOLATION`。

OPEN: 当前 SO 是否提供可供 MA 验证的稳定角色身份凭证，以及独立 Reviewer 的账号映射方式，需要双仓库确定。

### 5.3 来源类型

保留 v0.1 来源枚举：

```text
conversation
user_instruction
execution_result
external_reference
```

不得在 v0.2 中静默修改既有来源含义。

来源的可信程度由来源类型、认证身份和证据验证状态共同决定。

特别规定：

- `conversation` 不等于已验证事实。
- `execution_result` 只有在可信执行身份及执行证据通过验证后，才可作为执行事实。
- `user_instruction` 是约束来源，但不自动等于当前 Owner 最新指令。
- `external_reference` 必须保留可追溯来源，不能仅凭其被引用就获得权威性。

## §6. 各类型字段级 Schema

以下示例均为 v0.2 的逻辑 JSON 记录。未列出的字段不得通过 `metadata` 伪装成该类型的正式字段。

### 6.1 Blocker

用途：记录当前阻止 WorkItem 继续推进的问题。

示例：

```json
{
  "memory_id": "blk-001",
  "work_item_id": "WI-123",
  "memory_type": "blocker",
  "schema_version": 1,
  "content": "Independent review cannot proceed because the PR head differs from the tested head.",
  "status": "open",
  "severity": "blocker",
  "source_type": "execution_result",
  "source_id": "check-run-123",
  "captured_at": "2026-11-30T06:00:00Z",
  "author_role": "system",
  "supersedes": null,
  "finding_code": "TESTED_HEAD_MISMATCH",
  "related_anchors": ["anc-001"],
  "resolved_by": null,
  "resolved_at": null,
  "metadata": {}
}
```

专属字段：

| 字段 | 必填 | 约束 |
|---|---|---|
| `finding_code` | 是 | 1–128 bytes；稳定机器标识 |
| `related_anchors` | 否 | anchor ID 数组；最多 32 项 |
| `resolved_by` | 否 | 关闭该问题的记录 ID |
| `resolved_at` | 否 | RFC3339 UTC |

状态：

```text
open
acknowledged
resolved
rejected
superseded
```

规则：

1. 新建必须为 `open`。
2. `acknowledged` 不代表问题已经解决。
3. `resolved` 必须提供 `resolved_by` 和 `resolved_at`。
4. `rejected` 必须保留拒绝依据。
5. `superseded` 必须具有有效替代记录。
6. 不允许直接删除已写入的 Blocker 来表示关闭。
7. `severity` 仅允许 `blocker`、`critical`、`major`、`minor`。

### 6.2 Finding

用途：记录尚未解决或已处理的工程发现。

示例：

```json
{
  "memory_id": "fnd-001",
  "work_item_id": "WI-123",
  "memory_type": "finding",
  "schema_version": 1,
  "content": "The retrieval path does not currently distinguish stale anchors from current anchors.",
  "status": "open",
  "severity": "major",
  "source_type": "external_reference",
  "source_id": "review-456",
  "captured_at": "2026-11-30T06:00:00Z",
  "author_role": "reviewer",
  "supersedes": null,
  "finding_code": "STALE_ANCHOR_FILTER",
  "related_anchors": [],
  "resolution": null,
  "resolved_by": null,
  "resolved_at": null,
  "metadata": {}
}
```

专属字段：

| 字段 | 必填 | 约束 |
|---|---|---|
| `finding_code` | 是 | 1–128 bytes |
| `related_anchors` | 否 | 最多 32 个 anchor ID |
| `resolution` | 否 | 关闭原因或处理结果，最多 8192 bytes |
| `resolved_by` | 否 | 处理记录 ID |
| `resolved_at` | 否 | RFC3339 UTC |

状态与 Blocker 相同。

`finding` 和 `blocker` 的区别是语义分类，不是严重程度：

- Blocker 必须影响推进条件。
- Finding 可以是一般缺陷、风险、遗漏或待确认问题。

`findings_open_only=true` 时，仅返回 `open` 和 `acknowledged` 状态。

### 6.3 Invariant

用途：保存不能由普通下游工作记录覆盖的冻结约束。

示例：

```json
{
  "memory_id": "inv-001",
  "work_item_id": "WI-123",
  "memory_type": "invariant",
  "schema_version": 1,
  "content": "Reviewer context must not contain Implementer-authored attempt narratives.",
  "status": "active",
  "source_type": "user_instruction",
  "source_id": "owner-decision-001",
  "captured_at": "2026-11-30T06:00:00Z",
  "author_role": "coordinator",
  "supersedes": null,
  "invariant_code": "REVIEWER_CONTEXT_ISOLATION",
  "scope": "work_item",
  "priority": "frozen",
  "approved_by": "owner-decision-001",
  "effective_at": "2026-11-30T06:00:00Z",
  "metadata": {}
}
```

专属字段：

| 字段 | 必填 | 约束 |
|---|---|---|
| `invariant_code` | 是 | 稳定唯一标识 |
| `scope` | 是 | `global`、`repository`、`work_item` |
| `priority` | 是 | 固定为 `frozen` |
| `approved_by` | 是 | 已认证的批准来源 ID |
| `effective_at` | 是 | RFC3339 UTC |

状态：

```text
active
superseded
revoked
```

规则：

- 普通 Implementer 不得创建、修改或撤销 Invariant。
- Invariant 不得被 Finding、Attempt 或普通叙述覆盖。
- 修改必须创建新的 Invariant，并通过 `supersedes` 指向旧记录。
- `revoked` 必须保留批准来源和撤销原因。
- `scope=global` 的读取和写入必须由明确授权支持；不允许借助缺失 `work_item_id` 隐式访问全局记录。

OPEN: 全局 Invariant 的授权主体、跨 WorkItem 继承规则和存储隔离策略尚需 Owner 确认。

### 6.4 Ruling

用途：保存已经批准的工程裁决。

示例：

```json
{
  "memory_id": "rul-001",
  "work_item_id": "WI-123",
  "memory_type": "ruling",
  "schema_version": 1,
  "content": "The adapter will retain SQLite as its default persistence backend in this phase.",
  "status": "active",
  "source_type": "user_instruction",
  "source_id": "owner-decision-002",
  "captured_at": "2026-11-30T06:00:00Z",
  "author_role": "coordinator",
  "supersedes": null,
  "ruling_code": "DEFAULT_STORAGE_BACKEND",
  "decision": "retain_sqlite",
  "rationale": "Avoid introducing a new runtime dependency in this phase.",
  "approved_by": "owner-decision-002",
  "effective_at": "2026-11-30T06:00:00Z",
  "metadata": {}
}
```

专属字段：

| 字段 | 必填 | 约束 |
|---|---|---|
| `ruling_code` | 是 | 稳定唯一标识 |
| `decision` | 是 | 非空；最多 2048 bytes |
| `rationale` | 是 | 非空；最多 4096 bytes |
| `approved_by` | 是 | 批准来源 ID |
| `effective_at` | 是 | RFC3339 UTC |

状态：

```text
active
superseded
revoked
```

只有经过授权的 Coordinator 或 Owner 决策来源才能提交生效 Ruling。

Coordinator 的模型输出本身不能自动变成 Owner 批准。

### 6.5 Attempt

用途：记录一次可追溯的实施或验证尝试。

示例：

```json
{
  "memory_id": "att-001",
  "work_item_id": "WI-123",
  "memory_type": "attempt",
  "schema_version": 1,
  "content": "Changed the query ordering and ran the focused storage tests.",
  "status": "completed",
  "source_type": "execution_result",
  "source_id": "sandbox-run-001",
  "captured_at": "2026-11-30T06:00:00Z",
  "author_role": "implementer",
  "supersedes": null,
  "attempt_kind": "fix",
  "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "result": "failed",
  "error_fingerprint": "sha256:0123456789abcdef",
  "related_findings": ["fnd-001"],
  "metadata": {}
}
```

专属字段：

| 字段 | 必填 | 约束 |
|---|---|---|
| `attempt_kind` | 是 | `implementation`、`fix`、`test`、`review`、`investigation` |
| `base_sha` | 否 | Git SHA；40 或 64 个十六进制字符 |
| `head_sha` | 否 | Git SHA；40 或 64 个十六进制字符 |
| `result` | 是 | `succeeded`、`failed`、`inconclusive` |
| `error_fingerprint` | 否 | `sha256:` 加 64 位十六进制值 |
| `related_findings` | 否 | 最多 32 个 Finding ID |

状态：

```text
started
completed
aborted
```

`completed` 必须有 `result`。

Attempt 是历史记录，不是当前源码或 CI 状态的权威证明。

### 6.6 AntiPattern

用途：保存已经识别、具有重复风险的失败模式。

示例：

```json
{
  "memory_id": "ap-001",
  "work_item_id": "WI-123",
  "memory_type": "anti_pattern",
  "schema_version": 1,
  "content": "Do not retry the same patch against a changed base without rebuilding and revalidating the patch.",
  "status": "active",
  "source_type": "execution_result",
  "source_id": "sandbox-run-002",
  "captured_at": "2026-11-30T06:00:00Z",
  "author_role": "system",
  "supersedes": null,
  "pattern_code": "STALE_BASE_RETRY",
  "error_fingerprint": "sha256:0123456789abcdef",
  "occurrence_count": 2,
  "recommended_response": "Rebuild from the current base and rerun the focused test suite.",
  "related_attempts": ["att-001"],
  "metadata": {}
}
```

专属字段：

| 字段 | 必填 | 约束 |
|---|---|---|
| `pattern_code` | 是 | 稳定唯一标识 |
| `error_fingerprint` | 否 | SHA-256 指纹 |
| `occurrence_count` | 是 | 大于等于 1 |
| `recommended_response` | 是 | 非空；最多 4096 bytes |
| `related_attempts` | 否 | 最多 32 个 Attempt ID |

状态：

```text
active
superseded
revoked
```

AntiPattern 必须有可追溯的历史证据。单次未经验证的模型猜测不得自动提升为 AntiPattern。

### 6.7 Anchor

用途：保存工程状态的事实锚点（ExactAnchor）。

示例：

```json
{
  "memory_id": "anc-001",
  "work_item_id": "WI-123",
  "memory_type": "anchor",
  "schema_version": 1,
  "content": "Validated PR head and CI state.",
  "status": "current",
  "source_type": "execution_result",
  "source_id": "publication-check-001",
  "captured_at": "2026-11-30T06:00:00Z",
  "author_role": "system",
  "supersedes": null,
  "repo": "oahcom/ai-memory-adapter",
  "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "pr": {
    "number": 300,
    "url": "https://github.com/oahcom/ai-memory-adapter/pull/300"
  },
  "ci_state": "passed",
  "checked_at": "2026-11-30T06:05:00Z",
  "metadata": {}
}
```

专属字段：

| 字段 | 必填 | 类型 | 约束 |
|---|---|---|---|
| `repo` | 是 | string | `owner/repository` |
| `base_sha` | 是 | string | 40 或 64 位十六进制 SHA |
| `head_sha` | 是 | string | 40 或 64 位十六进制 SHA |
| `pr` | 否 | object/null | 包含 `number` 和 `url` |
| `pr.number` | 条件必填 | integer | 大于 0 |
| `pr.url` | 条件必填 | string | HTTPS GitHub PR URL |
| `ci_state` | 是 | enum | `unknown`、`pending`、`passed`、`failed`、`cancelled` |
| `checked_at` | 是 | string | RFC3339 UTC |

Anchor 状态：

```text
current
stale
superseded
```

Anchor 不能仅由会话叙述创建为可信事实。

创建可信 Anchor 必须由被授权的事实采集主体提供，并保留 `source_id`。

`checked_at` 表示事实采集时间，不是记忆写入时间。

Anchor 的有效性必须与当前仓库基线、PR head 和对应 CI 运行关联。仅凭 `status=current` 字段不能证明它当前仍然有效。

### 6.8 通用 Schema 验证规则

1. 所有必填字段必须存在。
2. 不允许将错误类型的 JSON 值静默转换为字符串。
3. 不允许未知 `memory_type`。
4. 不允许跨 WorkItem 建立替代关系。
5. 不允许 `supersedes` 指向自身。
6. 不允许替代链形成循环。
7. 不允许状态转换绕过类型定义。
8. 不允许将未认证的 `author_role` 作为 Reviewer 隔离依据。
9. 无法验证引用关系时，写入必须失败或进入明确的非权威待验证状态；不得静默提升可信度。

## §7. Operation：store_engineering_memory

### 7.1 请求

```json
{
  "contract_version": "0.2",
  "request_id": "req-store-001",
  "operation": "store_engineering_memory",
  "payload": {
    "record": {
      "memory_id": "fnd-001",
      "work_item_id": "WI-123",
      "memory_type": "finding",
      "schema_version": 1,
      "content": "A stale anchor can be returned as current.",
      "status": "open",
      "severity": "major",
      "source_type": "execution_result",
      "source_id": "run-001",
      "captured_at": "2026-11-30T06:00:00Z",
      "author_role": "reviewer",
      "supersedes": null,
      "finding_code": "STALE_ANCHOR",
      "related_anchors": [],
      "resolution": null,
      "resolved_by": null,
      "resolved_at": null,
      "metadata": {}
    }
  }
}
```

### 7.2 Payload 字段

| 字段 | 必填 | 类型 | 约束 |
|---|---|---|---|
| `record` | 是 | object | §5、§6 定义的完整记录 |
| `expected_previous_id` | 否 | string/null | 乐观并发控制；预期被替代的记录 ID |
| `client_content_hash` | 否 | string | 用于一致性核对的 SHA-256 值 |

`expected_previous_id` 不替代 `supersedes`，二者用途不同：

- `supersedes` 表示业务替代关系。
- `expected_previous_id` 表示调用方预期的前置版本。

### 7.3 写入验证

服务端依次执行：

1. 验证协议版本与 operation。
2. 验证请求大小。
3. 验证 `work_item_id`。
4. 验证调用身份与角色 capability。
5. 验证来源类型和来源身份。
6. 验证类型专属 Schema。
7. 验证替代关系。
8. 计算服务端 `content_hash`。
9. 执行幂等检查。
10. 在同一持久化事务中写入记录及回执。

任何权限或作用域检查失败必须 fail-closed。

### 7.4 成功响应

首次写入：

```json
{
  "contract_version": "0.2",
  "request_id": "req-store-001",
  "ok": true,
  "result": {
    "memory_id": "fnd-001",
    "work_item_id": "WI-123",
    "content_hash": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "write_status": "created",
    "receipt_id": "rcpt-001",
    "duplicate_of": null
  }
}
```

相同内容重复写入：

```json
{
  "contract_version": "0.2",
  "request_id": "req-store-002",
  "ok": true,
  "result": {
    "memory_id": "fnd-001",
    "work_item_id": "WI-123",
    "content_hash": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "write_status": "duplicate",
    "receipt_id": "rcpt-001",
    "duplicate_of": "fnd-001"
  }
}
```

响应语义：

- `created`：创建了新记录。
- `duplicate`：检测到相同 WorkItem、相同内容哈希的已有记录，没有再次创建。
- 重复写入不得增加逻辑记录数量。
- 重复写入必须返回原有记录 ID 和持久回执 ID。
- 不得把重复写入误报为新的成功业务事件。

## §8. Operation：retrieve_engineering_memory

### 8.1 请求

```json
{
  "contract_version": "0.2",
  "request_id": "req-read-001",
  "operation": "retrieve_engineering_memory",
  "payload": {
    "work_item_id": "WI-123",
    "memory_types": ["blocker", "finding", "invariant", "ruling", "anchor"],
    "statuses": ["open", "acknowledged", "active", "current"],
    "findings_open_only": true,
    "limit": 20,
    "max_chars": 12000
  }
}
```

### 8.2 Payload Schema

| 字段 | 必填 | 默认值 | 约束 |
|---|---|---|---|
| `work_item_id` | 是 | 无 | 非空；1–128 bytes |
| `memory_types` | 否 | 全部类型 | 最多 7 个，不得重复 |
| `statuses` | 否 | 全部适用状态 | 最多 5 个 |
| `findings_open_only` | 否 | `false` | boolean |
| `limit` | 否 | 10 | 1–50 |
| `max_chars` | 否 | 无上限（受响应上限约束） | 非负整数 |

规则：

- 缺少 `work_item_id` 必须返回 `INVALID_SCOPE`。
- 不允许通过 `session_id` 代替 `work_item_id`。
- 不允许跨 WorkItem 检索。
- `findings_open_only=true` 仅影响 Blocker 和 Finding。
- `limit` 是候选记录数量上限，不是字符预算。
- 字符预算超出时整条省略，不截断 `content`。
- `entries_omitted` 仅统计因 `max_chars` 或响应字符预算被省略的记录，不统计因 `limit` 排除的记录。

### 8.3 响应

```json
{
  "contract_version": "0.2",
  "request_id": "req-read-001",
  "ok": true,
  "result": {
    "work_item_id": "WI-123",
    "entries": [],
    "entries_returned": 0,
    "entries_omitted": 0,
    "limit": 20,
    "max_chars": 12000
  }
}
```

Reviewer 调用时，服务端必须先实施 §10 的隔离，再执行排序和预算分配。

不得先返回所有记录，再要求 Reviewer 客户端自行过滤。

## §9. Operation：compile_context

### 9.1 目的

`compile_context` 是本版本的核心 operation。

它把同一 `work_item_id` 下的工程记忆编译成指定角色能够消费的上下文包。

相同的：

- `work_item_id`
- `role`
- 输入记录集合
- 权限策略版本
- 编译器版本
- 预算参数

必须产生相同的逻辑输出和相同的内容摘要。

不同角色必须执行独立的服务端可见性过滤。

### 9.2 请求

```json
{
  "contract_version": "0.2",
  "request_id": "req-compile-001",
  "operation": "compile_context",
  "payload": {
    "work_item_id": "WI-123",
    "role": "reviewer",
    "max_chars": 16000,
    "findings_open_only": true,
    "include_types": [
      "invariant",
      "ruling",
      "blocker",
      "finding",
      "anchor"
    ],
    "include_attempts": false,
    "include_metadata": true,
    "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
  }
}
```

### 9.3 Payload 字段

| 字段 | 必填 | 默认值 | 约束 |
|---|---|---|---|
| `work_item_id` | 是 | 无 | 非空；1–128 bytes |
| `role` | 是 | 无 | `implementer`、`reviewer`、`coordinator` |
| `max_chars` | 是 | 无 | 0–65536 Unicode scalar values |
| `findings_open_only` | 否 | `true` | boolean |
| `include_types` | 否 | 角色默认集合 | 最多 7 个类型 |
| `include_attempts` | 否 | `false` | boolean；不能绕过角色权限 |
| `include_metadata` | 否 | `true` | boolean |
| `base_sha` | 否 | 无 | Git SHA |
| `head_sha` | 否 | 无 | Git SHA |

约束：

1. `role` 是请求目标，不是调用方自行声明权限的凭证。
2. 调用方必须具有为该目标角色编译上下文的 capability。
3. Reviewer 请求不能因为设置 `include_attempts=true` 而获得 Implementer 的 Attempt。
4. Coordinator 不能通过参数跳过当前权限策略。
5. `max_chars` 按 Unicode scalar values 计数，与 v0.1 `max_chars` 语义一致。
6. 单条记录超出剩余预算时整条省略，绝不截断。
7. 不允许无 `work_item_id` 的全局编译。

### 9.4 角色默认集合

| 记忆类型 | Implementer | Reviewer | Coordinator |
|---|---|---|---|
| Invariant | 可见 | 可见 | 可见 |
| Ruling | 可见 | 可见 | 可见 |
| Blocker | 可见 | 可见 | 可见 |
| Finding | 可见 | 受限可见 | 可见 |
| Attempt | 可见 | 不可见 | 可见 |
| AntiPattern | 可见 | 不可见 | 可见 |
| Anchor | 可见 | 可见 | 可见 |

具体可见性以 §10 的服务端过滤规则为准。

### 9.5 确定性排序

在完成角色隔离和状态过滤后，按以下优先级排序：

1. 冻结约束：Invariant、Ruling。
2. 未解决问题：Blocker、Finding。
3. 事实锚点：Anchor。
4. 历史尝试：Attempt、AntiPattern。

同一类别内部排序：

- Invariant/Ruling：`priority DESC`、`effective_at ASC`、`memory_id ASC`。
- Blocker/Finding：严重程度 `blocker > critical > major > minor`、状态 `open > acknowledged > resolved > rejected > superseded`、`captured_at ASC`、`memory_id ASC`。
- Anchor：`checked_at DESC`、`memory_id ASC`。
- Attempt/AntiPattern：`captured_at DESC`、`memory_id ASC`。

所有比较必须使用固定的字节序比较规则，不得依赖 SQLite 未指定的自然行顺序或运行环境区域设置。

平局规则：

1. 先比较上述字段。
2. 所有比较字段相同时，以 `memory_id` 的 UTF-8 字节序升序排列。
3. ID 相同但内容不同属于数据完整性错误，不允许随机选择。

### 9.6 预算规则

预算顺序：

```text
冻结约束
    ↓
Blocker / Finding
    ↓
Anchor
    ↓
Attempt / AntiPattern
```

- 约束优先。
- Findings 次之。
- Anchor 用于说明当前事实状态。
- Attempts 最后。
- 每条记录必须作为不可拆分单元计入预算。
- `max_chars` 不足以容纳一条记录时，不输出部分记录。
- 不允许用截断后的内容冒充完整证据。
- `entries_omitted` 只统计已通过权限过滤、但因字符预算未能放入的记录。

权限过滤掉的记录不计入 `entries_omitted`，也不向调用方暴露其 ID、标题、内容或具体数量。

### 9.7 响应

```json
{
  "contract_version": "0.2",
  "request_id": "req-compile-001",
  "ok": true,
  "result": {
    "work_item_id": "WI-123",
    "role": "reviewer",
    "compiler_version": "0.2.0",
    "policy_version": "reviewer-isolation-v1",
    "budget": {
      "max_chars": 16000,
      "used_chars": 4200,
      "entries_returned": 5,
      "entries_omitted": 2
    },
    "entries": [],
    "anchors": {
      "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      "anchor_set_hash": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    },
    "context_hash": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    "compiled_at": "2026-11-30T06:00:00Z"
  }
}
```

响应字段：

| 字段 | 必填 | 说明 |
|---|---|---|
| `work_item_id` | 是 | 唯一作用域 |
| `role` | 是 | 实际编译目标角色 |
| `compiler_version` | 是 | 编译器语义版本 |
| `policy_version` | 是 | 实际应用的隔离策略版本 |
| `budget.max_chars` | 是 | 请求预算 |
| `budget.used_chars` | 是 | 实际使用的 Unicode scalar 数 |
| `budget.entries_returned` | 是 | 输出条目数量 |
| `budget.entries_omitted` | 是 | 因预算省略的条目数 |
| `entries` | 是 | 按确定性排序输出 |
| `anchors` | 是 | 输入基线与事实锚点摘要 |
| `context_hash` | 是 | 完整逻辑上下文摘要 |
| `compiled_at` | 是 | RFC3339 UTC |

### 9.8 SHA 摘要规则

定义两个独立摘要：

- `anchor_set_hash`：实际参与编译的 Anchor 集合摘要。
- `context_hash`：最终上下文包摘要。

计算规则：

1. 将最终输出的记录按照 §9.5 排序。
2. 使用确定性 JSON 规范化表示。
3. 规范化时按对象键的 UTF-8 字节序排列。
4. 数组保持契约规定的顺序。
5. 使用 UTF-8 编码。
6. 不包含 `request_id`、`compiled_at` 和非确定性诊断信息。
7. 使用 SHA-256 计算摘要，格式为 `sha256:` 加 64 位小写十六进制字符串。

OPEN: 实现必须确认现有依赖中是否已有符合该规范的 SHA-256 和 JSON 规范化能力。不得仅为此假设一个未批准的新运行时服务或外部数据库。

## §10. Reviewer 硬隔离

### 10.1 原则

Reviewer 上下文必须在服务端形成独立的可见数据集合。

Reviewer 不能依赖调用方过滤、提示词过滤或 UI 隐藏来保证独立性。

隔离发生在：

```text
存储层
  ↓
身份与 capability 验证
  ↓
服务端角色过滤
  ↓
状态过滤
  ↓
确定性排序
  ↓
预算编译
  ↓
Reviewer 响应
```

任何阶段无法确认隔离策略是否正确时，必须拒绝编译。

### 10.2 Reviewer 禁止读取的数据

Reviewer 不得读取：

1. `author_role=implementer` 的全部叙述性记录。
2. Implementer 的 `conversation` 来源记录。
3. Implementer 的 `attempt` 记录。
4. Implementer 的 `anti_pattern` 叙述。
5. Implementer 对 Finding 的自行判断、修复解释和完成声明。
6. Implementer 的会话摘要。
7. 未经可信执行主体验证的 Implementer 执行结果。
8. 包含上述内容的混合摘要或预编译上下文。

特别规定：

`source_type=conversation` 的条目不得作为 Reviewer 的工程证据输入，不论其声明的 `author_role` 是什么。

`author_role=implementer` 的叙述不得因为被复制到 Coordinator 摘要、metadata 或其他记录而重新获得 Reviewer 可见性。

### 10.3 Reviewer 允许读取的数据

Reviewer 默认允许读取：

| 类型 | 条件 |
|---|---|
| Invariant | 已授权、有效的冻结约束 |
| Ruling | 已批准且未撤销的裁决 |
| Blocker | 非 Implementer 叙述来源；具有可验证来源 |
| Finding | Reviewer、Coordinator 或可信系统来源 |
| Anchor | 可信执行或外部事实采集来源 |
| CI 结果 | 必须关联具体 `head_sha` |
| PR 信息 | 必须保留仓库和 PR 身份 |

对于 `finding`：

- `author_role=reviewer`：可见。
- `author_role=coordinator`：可见，但不得伪装成独立 Reviewer 证据。
- `author_role=system`：只有来源经过验证时可见。
- `author_role=implementer`：不可见。
- 未知或无法认证的角色：不可见。

对于 `anchor`：

只有通过可信来源验证的 Anchor 才可见。

对于 `execution_result`：

只有来自可信 Sandbox Executor 或经批准事实采集主体的执行结果才可作为证据。

OPEN: Sandbox Executor 的身份格式、签名机制和证据校验接口由 Step 3 定义，本契约不假定其已经存在。

### 10.4 服务端角色身份

服务端不得直接信任记录中由调用方填写的 `author_role`。

角色必须绑定到经过认证的调用身份。

最少 capability：

| 角色 | 允许行为 | 禁止行为 |
|---|---|---|
| Coordinator | 编译协调上下文、管理授权范围内的裁决和工作记忆 | 伪造 Owner 批准、直接合并 |
| Implementer | 写入实施证据、Attempt、执行关联记录 | 写 Reviewer verdict、派生子会话、修改冻结约束 |
| Reviewer | 只读独立审查上下文；写入独立 Reviewer Finding | 修改实现记录、读取 Implementer 私有叙述、写入实现内容 |
| System | 写入经过验证的执行与锚点记录 | 以系统身份绕过证据校验 |

具体 capability token 格式为 OPEN，不能在 MA 尚未实现身份验证机制时宣称已具备强隔离能力。

### 10.5 隔离失败

以下情况必须 fail-closed：

- 无法确认调用者身份。
- 无法确认目标角色权限。
- 无法识别记录的可信作者身份。
- 预编译内容混入 Implementer 私有叙述。
- 角色策略版本未知。
- 数据库记录违反角色隔离约束。
- 过滤器执行失败或结果不完整。

错误码：

```text
ROLE_ISOLATION_VIOLATION
SCOPE_VIOLATION
INVALID_SCOPE
```

`ROLE_ISOLATION_VIOLATION` 用于隔离策略无法保证的情况。

不得返回部分未经隔离验证的 Reviewer 上下文。

不得通过返回 `entries=[]` 并标记成功来掩盖隔离失败。

## §11. Anchor 优先与事实冲突处理

### 11.1 事实优先级

同一 WorkItem 下出现叙述与 Anchor 冲突时，读取规则为：

```text
当前权威 Git / CI / GitHub 状态
        >
经验证且未过期的 Anchor
        >
已验证的执行结果
        >
Ruling / Invariant（其适用范围内）
        >
Finding / Attempt / Conversation 叙述
```

注意：

Invariant/Ruling 是工程约束和裁决，不是当前 Git 或 CI 状态的替代来源。

### 11.2 冲突处理

例如：

- Attempt 声称 `head_sha=A`。
- Anchor 记录 `head_sha=B`。
- 当前 PR API 返回 `head_sha=C`。

不得把三者合并为一个模糊的“最新 head”。

必须：

1. 保留三个来源的原始记录。
2. 将不匹配的 Anchor 标记为 `stale` 或要求重新验证。
3. 不把 Attempt 中的 head 作为当前事实。
4. 不以旧 Anchor 覆盖当前 PR head。
5. 在编译结果中明确拒绝使用过期事实作为当前基线。
6. 如果无法确认当前状态，返回明确的未知或过期状态。

### 11.3 Base/Head 漂移

如果调用方提供的 `base_sha` 或 `head_sha` 与当前可信 Anchor 不一致：

- 不得静默继续把旧 Anchor 当作当前状态。
- 不得声称 PR 已通过针对新 head 的 CI。
- 对需要精确基线的 Reviewer 编译，返回 `ANCHOR_STALE`。
- 对仅用于历史调查的 Coordinator 编译，可在明确标记历史状态后提供旧记录。

OPEN: 当前权威 GitHub 状态的在线校验由 Step 3 Loop Driver/Sandbox Broker 集成确定。v0.2 MA 单独运行时不能声称实时获知 GitHub 状态。

## §12. 幂等、冲突与替代关系

### 12.1 内容哈希

每条结构化记录计算：

```text
content_hash = SHA256(canonical_record)
```

`canonical_record` 包含：

- `work_item_id`
- `memory_type`
- `schema_version`
- `content`
- 类型专属字段
- `source_type`
- `source_id`
- `author_role`
- `supersedes`

不包含：

- `memory_id`
- `captured_at`
- 服务端访问计数
- `last_accessed`
- `receipt_id`
- `request_id`

这样，同一业务内容在不同请求时间重复提交时，不会仅因时间戳不同而形成新的逻辑记录。

### 12.2 去重作用域

唯一约束：

```text
UNIQUE(work_item_id, content_hash)
```

不得把 `work_item_id IS NULL` 当作全局唯一去重域。

结构化工程记忆的 `work_item_id` 必须非空。

### 12.3 冲突语义

| 情况 | 结果 |
|---|---|
| 相同 WorkItem、相同 content_hash | `duplicate` |
| 相同 memory_id、不同 content_hash | `IDEMPOTENCY_CONFLICT` |
| 相同内容、不同 memory_id | 返回既有记录的 ID |
| 替代目标不存在 | `MEMORY_CONFLICT` |
| 替代目标属于其他 WorkItem | `INVALID_SCOPE` |
| 替代链形成循环 | `MEMORY_CONFLICT` |
| expected_previous_id 与当前版本不匹配 | `MEMORY_CONFLICT` |
| 新记录违反冻结约束 | `SCOPE_VIOLATION` |

### 12.4 supersedes / superseded_by

`supersedes` 是写入字段。

`superseded_by` 是服务端根据有效替代关系派生的读取字段。

规则：

1. 替代关系必须发生在同一个 `work_item_id`。
2. 替代记录必须属于相同或明确兼容的记忆类型。
3. 不允许替代链循环。
4. 旧记录保留，不物理删除。
5. 被替代记录的逻辑状态转为 `superseded`。
6. `superseded_by` 必须唯一指向有效的新版本。
7. 普通 Attempt 不得替代 Invariant 或 Ruling。
8. Finding 的关闭不等于删除 Finding。

### 12.5 持久写入回执

与 MA Issue #46（durable idempotent WorkItem store receipts）衔接：

v0.2 将回执作为协议目标定义，但不声称 #46 已经合并或已经实现。

逻辑回执：

```json
{
  "receipt_id": "rcpt-001",
  "work_item_id": "WI-123",
  "memory_id": "fnd-001",
  "content_hash": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "write_status": "created",
  "created_at": "2026-11-30T06:00:00Z"
}
```

要求：

- 回执必须持久化。
- 写入记录与回执必须在同一事务中提交。
- 进程崩溃后，已提交的记录必须能够通过回执查询语义恢复。
- 未提交的记录不能返回成功回执。
- 重复写入必须返回原始回执。
- 回执不得依赖进程内存。

OPEN: v0.2 当前 operation 注册表没有单独的回执查询 operation。是否增加 `get_store_receipt`，以及是否通过现有读取响应恢复回执，由 #46 的实现设计和 SO 镜像评审决定。

### 12.6 B2 本地实现边界

以下内容仅记录为已知的本地分支进展，不视为 `origin/main` 已合并能力：

- `content_hash` 列。
- `(work_item_id, content_hash)` 唯一索引。
- 写入去重。
- 只读审计子命令。
- `B2-FOLLOWUP-NULL-WORK-ITEM` 相关修正。

v0.2 的验收必须以实际合并到目标分支的代码为准。

不得因为本地分支已有实现就把相应能力标为主线已交付。

## §13. 大小预算与资源上限

### 13.1 基础限制

继承 v0.1：

| 资源 | 上限 |
|---|---:|
| 请求 JSON | 65,536 bytes |
| 响应 JSON | 65,536 bytes |
| 普通 content | 8,192 bytes |
| query | 8,192 bytes |
| request_id | 128 bytes |
| metadata 顶层属性 | 128 |
| JSON 嵌套深度 | 64 |
| retrieve 默认 limit | 10 |
| retrieve 最大结果 | 50 |

### 13.2 v0.2 类型限制

| 字段/资源 | 上限 |
|---|---:|
| `memory_id` | 128 bytes |
| `work_item_id` | 128 bytes |
| `source_id` | 128 bytes |
| `finding_code` | 128 bytes |
| `invariant_code` | 128 bytes |
| `ruling_code` | 128 bytes |
| `pattern_code` | 128 bytes |
| `repo` | 256 bytes |
| `decision` | 2,048 bytes |
| `rationale` | 4,096 bytes |
| `recommended_response` | 4,096 bytes |
| 关联 ID 数组 | 32 项 |
| `include_types` | 7 项 |
| 单次结构化读取结果 | 50 条 |
| 单次上下文编译结果 | 50 条 |
| `max_chars` | 65,536 Unicode scalar values |

### 13.3 计数定义

- byte 上限按 UTF-8 字节数。
- `max_chars` 按 Unicode scalar values。
- 不按 UTF-16 code units 计数。
- 不按显示宽度或终端列数计数。
- 结构化记录必须完整序列化。
- 单条记录不能容纳时整条省略。
- 若单条记录超过自身字段或响应限制，返回验证错误，而不是将其作为预算省略处理。

### 13.4 响应上限

即使 `max_chars` 允许较大结果，最终 JSON 响应也必须不超过 65,536 bytes。

响应序列化后超过上限时，按确定性排序继续省略尾部记录，并更新：

- `entries_returned`
- `entries_omitted`
- `used_chars`

不得输出半截 JSON。

如果连最小错误响应都无法序列化，应按实现内部错误路径处理，不得写入额外 stdout 诊断文本。

## §14. 错误码

### 14.1 v0.1 错误码保留

以下错误码语义继续保留：

```text
INVALID_REQUEST
UNSUPPORTED_VERSION
INVALID_OPERATION
INVALID_ID
INVALID_SCOPE
SCOPE_VIOLATION
INVALID_CONTENT
INVALID_PROVENANCE
STORAGE_ERROR
SERIALIZATION_ERROR
INTERNAL_ERROR
ADAPTER_UNAVAILABLE
ADAPTER_TIMEOUT
ADAPTER_CRASHED
```

### 14.2 v0.2 新增错误码

```text
INVALID_MEMORY_TYPE
INVALID_MEMORY_STATUS
INVALID_ANCHOR
ANCHOR_STALE
MEMORY_CONFLICT
IDEMPOTENCY_CONFLICT
ROLE_ISOLATION_VIOLATION
CAPABILITY_DENIED
```

### 14.3 错误映射

| 错误条件 | 错误码 |
|---|---|
| JSON 无法解析 | `INVALID_REQUEST` |
| 未知协议版本 | `UNSUPPORTED_VERSION` |
| 未知 operation | `INVALID_OPERATION` |
| ID 格式错误 | `INVALID_ID` |
| 缺少 WorkItem 作用域 | `INVALID_SCOPE` |
| 跨 WorkItem 引用 | `SCOPE_VIOLATION` |
| 调用者无对应写权限 | `CAPABILITY_DENIED` |
| 角色声明与认证身份冲突 | `SCOPE_VIOLATION` |
| content 超限或为空 | `INVALID_CONTENT` |
| 来源信息缺失或不合法 | `INVALID_PROVENANCE` |
| 未知记忆类型 | `INVALID_MEMORY_TYPE` |
| 状态转换非法 | `INVALID_MEMORY_STATUS` |
| Anchor 字段不合法 | `INVALID_ANCHOR` |
| Base/Head 不匹配 | `ANCHOR_STALE` |
| 替代链冲突 | `MEMORY_CONFLICT` |
| 相同 ID、不同内容 | `IDEMPOTENCY_CONFLICT` |
| Reviewer 隔离无法保证 | `ROLE_ISOLATION_VIOLATION` |
| SQLite 操作失败 | `STORAGE_ERROR` |
| JSON 序列化失败 | `SERIALIZATION_ERROR` |
| 未预期内部故障 | `INTERNAL_ERROR` |

错误响应不能包含被隔离记录的内容或 ID。

## §15. 存储与迁移约束

v0.2 允许增加 SQLite 表或列，但不得破坏 v0.1 数据读取与写入路径。

最低要求：

1. v0.1 `memories` 表继续可用。
2. v0.1 `store` 与 `retrieve` 语义不变。
3. 结构化记忆不得通过不透明的 metadata 字段替代类型化持久化约束。
4. 结构化记录必须保留 WorkItem 作用域。
5. 内容哈希必须与 WorkItem 作用域共同构成去重键。
6. 回执必须具有持久化存储。
7. 替代关系必须能通过数据库约束或事务内校验保持一致。
8. 角色过滤必须在服务端完成。
9. 迁移失败不得使既有 v0.1 读取路径进入不确定状态。

具体表结构、索引和迁移步骤见：

[`engineering-memory-model.md`](../architecture/engineering-memory-model.md)。

OPEN: 最终 DDL、SQLite migration 编号、回滚策略以及是否将结构化记录映射到单独表，必须由 MA 实现评审确定。

## §16. 权威性、作用域与安全纪律

以下 v0.1 原则继续有效：

1. 记忆是历史证据，不是权威覆盖。
2. 不得覆盖当前 Owner 指令。
3. 不得覆盖当前权威项目状态。
4. 不得覆盖当前 main 源码。
5. 不得覆盖最新 Issue 决策。
6. 不得覆盖权限和安全边界。
7. 缺失 `work_item_id` 时禁止全局检索。
8. 不得用 `session_id` 顶替 `work_item_id`。
9. 不得跨 WorkItem 返回条目。
10. SO 侧继续对返回条目的 `work_item_id` 执行二次校验。

新增规则：

- 不得把会话声称的测试结果当作 Sandbox 执行事实。
- 不得把 Attempt 的 head SHA 当作当前 PR head。
- 不得把旧 Anchor 当作当前 CI 状态。
- 不得把 Implementer 的自述复制到 Reviewer 可见记录中。
- 不得把未经 Owner 批准的模型建议写成有效 Ruling。
- 不得通过角色切换绕过 capability 限制。

## §17. 编译器版本与可重复性

编译器版本必须显式返回。

v0.2 初始版本：

```text
compiler_version = 0.2.0
```

排序规则、角色策略、规范化方式或预算语义发生不兼容变化时，必须升级编译器版本或策略版本。

同一编译器版本不得在不升级版本号的情况下静默改变：

- 角色可见性；
- 记录排序；
- 预算优先级；
- `entries_omitted` 定义；
- JSON 规范化规则；
- SHA 摘要范围。

`compiled_at` 是响应时间元数据，不属于确定性内容摘要。

## §18. 验收测试清单

以下测试名可直接作为 Rust 集成测试或单元测试名称。测试必须使用真实 SQLite 持久化路径；不能只验证纯内存 mock 的理想行为。

### 18.1 协议与兼容性

| 编号 | 标记 | 测试名 | 验收要求 |
|---|---|---|---|
| C001 | [MA] | `v01_store_behavior_remains_unchanged` | v0.1 store 语义不变 |
| C002 | [MA] | `v01_retrieve_behavior_remains_unchanged` | v0.1 retrieve 语义不变 |
| C003 | [MA] | `v02_new_operations_are_registered` | 三个 v0.2 operation 可识别 |
| C004 | [MA] | `unknown_contract_version_is_rejected` | 返回 UNSUPPORTED_VERSION |
| C005 | [MA] | `unknown_operation_is_rejected` | 返回 INVALID_OPERATION |
| C006 | [MA] | `stdio_process_handles_only_first_complete_request` | 一次进程只处理第一条完整请求 |
| C007 | [SO] | `so_v02_request_envelope_matches_ma_contract` | SO 信封字段一致 |
| C008 | [both] | `cross_repository_contract_version_matches` | SO 与 MA 协议版本一致 |

### 18.2 结构化记忆

| 编号 | 标记 | 测试名 | 验收要求 |
|---|---|---|---|
| M001 | [MA] | `store_engineering_memory_accepts_valid_finding` | 合法 Finding 可写入 |
| M002 | [MA] | `store_engineering_memory_accepts_valid_blocker` | 合法 Blocker 可写入 |
| M003 | [MA] | `store_engineering_memory_accepts_valid_invariant` | 合法 Invariant 可写入 |
| M004 | [MA] | `store_engineering_memory_accepts_valid_ruling` | 合法 Ruling 可写入 |
| M005 | [MA] | `store_engineering_memory_accepts_valid_attempt` | 合法 Attempt 可写入 |
| M006 | [MA] | `store_engineering_memory_accepts_valid_anti_pattern` | 合法 AntiPattern 可写入 |
| M007 | [MA] | `store_engineering_memory_accepts_valid_anchor` | 合法 Anchor 可写入 |
| M008 | [MA] | `unknown_memory_type_is_rejected` | 未知类型拒绝 |
| M009 | [MA] | `invalid_memory_status_transition_is_rejected` | 非法状态拒绝 |
| M010 | [MA] | `cross_work_item_supersedes_is_rejected` | 跨 WorkItem 替代拒绝 |
| M011 | [MA] | `supersedes_cycle_is_rejected` | 替代循环拒绝 |
| M012 | [MA] | `resolved_finding_requires_resolution_evidence` | 关闭 Finding 必须保留依据 |
| M013 | [MA] | `implementer_cannot_modify_frozen_invariant` | Implementer 不能覆盖冻结约束 |
| M014 | [MA] | `owner_approval_is_required_for_active_ruling` | 未批准 Ruling 不得生效 |

### 18.3 幂等与持久化

| 编号 | 标记 | 测试名 | 验收要求 |
|---|---|---|---|
| I001 | [MA] | `same_work_item_content_hash_is_deduplicated` | 相同内容不重复创建 |
| I002 | [MA] | `different_work_items_do_not_share_deduplication` | 不跨 WorkItem 去重 |
| I003 | [MA] | `same_memory_id_different_hash_returns_conflict` | 返回 IDEMPOTENCY_CONFLICT |
| I004 | [MA] | `duplicate_write_returns_original_receipt` | 重复写入返回原回执 |
| I005 | [MA] | `memory_and_receipt_commit_atomically` | 记录和回执原子提交 |
| I006 | [MA] | `committed_receipt_survives_process_restart` | 重启后回执仍存在 |
| I007 | [MA] | `failed_transaction_does_not_return_success_receipt` | 失败事务无成功回执 |
| I008 | [MA] | `null_work_item_is_not_a_global_deduplication_scope` | NULL 不形成全局去重 |

### 18.4 角色隔离

| 编号 | 标记 | 测试名 | 验收要求 |
|---|---|---|---|
| R001 | [MA] | `reviewer_context_excludes_implementer_attempts` | 不返回 Implementer Attempt |
| R002 | [MA] | `reviewer_context_excludes_implementer_anti_patterns` | 不返回 Implementer AntiPattern |
| R003 | [MA] | `reviewer_context_excludes_conversation_records` | 不返回 conversation 来源叙述 |
| R004 | [MA] | `reviewer_context_excludes_implementer_findings` | 不返回 Implementer 自述 Finding |
| R005 | [MA] | `reviewer_context_accepts_trusted_reviewer_findings` | 可读取可信 Reviewer Finding |
| R006 | [MA] | `reviewer_context_accepts_validated_anchors` | 可读取可信 Anchor |
| R007 | [MA] | `reviewer_cannot_override_visibility_with_include_attempts` | 参数不能绕过隔离 |
| R008 | [MA] | `unverified_author_role_fails_closed` | 未认证角色不能进入 Reviewer |
| R009 | [MA] | `isolation_failure_returns_error_not_partial_context` | 隔离失败拒绝整个编译 |
| R010 | [MA] | `precompiled_mixed_context_is_rejected_for_reviewer` | 混合上下文不能通过 |
| R011 | [SO] | `reviewer_identity_is_bound_to_independent_account` | SO 侧身份绑定经验证 |
| R012 | [both] | `reviewer_context_isolation_survives_cross_repository_handoff` | 跨仓库传递不破坏隔离 |

### 18.5 确定性编译

| 编号 | 标记 | 测试名 | 验收要求 |
|---|---|---|---|
| D001 | [MA] | `compile_context_requires_work_item_id` | 作用域必填 |
| D002 | [MA] | `compile_context_uses_stable_type_priority` | 类型排序稳定 |
| D003 | [MA] | `compile_context_uses_stable_tie_breaker` | 平局使用 memory_id |
| D004 | [MA] | `compile_context_is_repeatable_for_same_input` | 相同输入产生相同摘要 |
| D005 | [MA] | `compile_context_hash_excludes_compiled_at` | 时间戳不影响摘要 |
| D006 | [MA] | `compile_context_hash_changes_when_content_changes` | 内容变化改变摘要 |
| D007 | [MA] | `compile_context_omits_whole_entries_over_budget` | 不截断 |
| D008 | [MA] | `compile_context_entries_omitted_counts_budget_omissions_only` | 计数语义正确 |
| D009 | [MA] | `compile_context_never_exceeds_response_limit` | 响应不超 64 KiB |
| D010 | [MA] | `compile_context_reports_policy_and_compiler_versions` | 元数据完整 |

### 18.6 Anchor 与事实优先

| 编号 | 标记 | 测试名 | 验收要求 |
|---|---|---|---|
| A001 | [MA] | `invalid_git_sha_is_rejected` | SHA 格式验证 |
| A002 | [MA] | `anchor_requires_trusted_source` | 非可信来源不能成为有效 Anchor |
| A003 | [MA] | `stale_anchor_is_not_current_fact` | 过期锚点不冒充当前事实 |
| A004 | [MA] | `head_sha_mismatch_returns_anchor_stale` | Head 漂移明确报错 |
| A005 | [MA] | `base_sha_mismatch_returns_anchor_stale` | Base 漂移明确报错 |
| A006 | [MA] | `attempt_narrative_cannot_override_anchor` | 叙述不能覆盖 Anchor |
| A007 | [MA] | `anchor_set_hash_is_stable` | Anchor 摘要稳定 |
| A008 | [SO] | `so_revalidates_work_item_scope_on_adapter_results` | SO 二次作用域校验 |
| A009 | [both] | `sandbox_evidence_is_bound_to_exact_head_sha` | 执行证据与 head 对齐 |

### 18.7 资源与安全

| 编号 | 标记 | 测试名 | 验收要求 |
|---|---|---|---|
| B001 | [MA] | `request_size_limit_is_enforced` | 请求不超过 64 KiB |
| B002 | [MA] | `response_size_limit_is_enforced` | 响应不超过 64 KiB |
| B003 | [MA] | `structured_content_byte_limit_is_enforced` | content 不超过 8 KiB |
| B004 | [MA] | `max_chars_counts_unicode_scalar_values` | Unicode 计数正确 |
| B005 | [MA] | `oversized_entry_is_omitted_without_truncation` | 整条省略 |
| B006 | [MA] | `json_depth_limit_is_enforced` | 嵌套深度不超过 64 |
| B007 | [MA] | `metadata_property_limit_is_enforced` | 顶层属性不超过 128 |
| B008 | [MA] | `stdout_contains_protocol_data_only` | stdout 无诊断文本 |
| B009 | [both] | `adapter_scope_violation_is_rejected_by_so` | SO 二次拒绝越权结果 |

## §19. 双仓库变更控制

本契约必须与 `oahcom/chatgpt-session-ops` 中的对应 Adapter 契约镜像保持语义一致。

任何契约变更必须：

1. 同步更新 MA 和 SO 两仓库的对应文档。
2. 两边使用相同的 Protocol version。
3. 两边使用相同的字段、错误码和作用域语义。
4. 增加或更新跨仓库兼容测试。
5. 不允许一边先改变 operation 语义、另一边继续按旧语义运行。
6. 对 Reviewer 隔离、幂等、Anchor 和权限语义的变化必须进行专项审查。
7. 在 SO Issue #2 与 MA Issue #23 记录决策和兼容性证据。
8. 对任何尚未在 SO 落地的能力明确标记为 OPEN，不得将文档定义写成现有运行能力。

### 19.1 版本升级规则

沿用 v0.1 规则：

- 新增可选字段：可升级 minor。
- 新增 operation：可升级 minor。
- 改变必填字段、字段语义、作用域、错误语义或帧格式：必须升级 major。
- 仅修正不改变语义的文字错误：可不改变版本号。

### 19.2 发布门槛

v0.2 标记为 FROZEN FOR DEVELOPMENT 前，必须具备：

- SO 镜像文件；
- MA 与 SO 一致的字段 Schema；
- 跨仓库兼容测试；
- Reviewer 隔离验收；
- 结构化记录持久化验收；
- 确定性编译验收；
- 幂等回执验收。

在此之前，本文件仅为待批准设计契约，不代表 SO 或 MA 已经交付全部功能。

---

## NOTES

1. OPEN: SO 对应契约镜像的准确路径及 v0.2 同步状态尚待确认。
2. OPEN: SO 是否已经支持 v0.2 operation 信封和角色 capability。
3. OPEN: 独立 Reviewer 账号身份如何传递到 MA，以及如何验证作者角色。
4. OPEN: Sandbox Executor 的认证、签名及事实证据格式由 Step 3 确定。
5. OPEN: SHA-256 和确定性 JSON 规范化的现有 Rust 依赖可用性待确认。
6. OPEN: #46 尚为开放 Issue；持久回执的数据库实现和崩溃恢复能力不能视为已合并。
7. OPEN: 是否新增 `get_store_receipt` operation，待 #46 设计评审。
8. OPEN: Invariant 的 global scope 授权与跨 WorkItem 继承策略待 Owner 决策。
9. OPEN: Anchor 实时有效性校验由 MA 本地记录还是 Step 3 外部 Broker 完成，待架构决策。
10. OPEN: 最终 SQLite DDL、迁移版本、回滚方案待 MA 实现评审。
11. OPEN: v0.1 单请求进程行为需要结合 Issue #35 的合并证据确认。
12. OPEN: SO #2 与 MA #23 的决策记录必须在契约冻结前更新。
