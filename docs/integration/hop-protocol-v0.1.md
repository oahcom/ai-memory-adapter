# SO-MA-HOP/0.1
## ChatGPT Self-Convergent Development — Hop Protocol Specification

- **Protocol ID:** `SO-MA-HOP`
- **Protocol Version:** `0.1`
- **Status:** `NORMATIVE`
- **Document Type:** Cross-Repository Integration Contract
- **Canonical Location:** `ai-memory-adapter/docs/integration/hop-protocol-v0.1.md`
- **Consumers:** ChatGPT Driver / ai-memory-adapter / chatgpt-session-ops
- **First MVP:** `oahcom/ai-memory-adapter` Issue #35
- **Authority:** Owner-approved architecture decisions
- **Language:** Chinese normative text; English field names and enum values

---

## 目录

1. 规范范围与规范性用语
2. 术语与系统不变量
3. Event Protocol
4. ContextPack Protocol
5. Decision Protocol
6. Hop Lifecycle
7. TerminalPredicate
8. Turn Budget
9. Capability 与角色边界
10. Versioning 与兼容性
11. 持久化、并发与恢复
12. 安全与失败处理
13. 一致性检查清单
14. Appendix A：Event JSON Schema
15. Appendix B：ContextPack JSON Schema
16. Appendix C：Decision JSON Schema

---

# 1. 规范范围与规范性用语

### 1.1 规范目标

本规范定义 ChatGPT 自循环工程开发系统中单次执行单元（Hop）的完整跨组件协议。

本规范统一约束：

- 事件产生、接收、投递、消费及重试。
- 角色受限的上下文编译和传递。
- ChatGPT 决策输出及确定性执行授权。
- 单次 Hop 的生命周期和终止条件。
- 资源预算、超限处理及执行结果核验。
- Publication fencing 与并发安全。
- WorkItem 的最终终态判定。
- SO、MA 和 Driver 的跨仓库协议兼容。

本规范不定义：

- ChatGPT 模型内部推理算法。
- MA 的具体数据库实现。
- SO 的具体事件队列实现。
- Sandbox 的具体运行时实现。
- GitHub Actions 的具体工作流实现。
- 任意模型供应商的内部 token 计算方法。

上述组件必须遵守本规范暴露的接口与行为约束。

### 1.2 规范性用语

本规范中的关键词具有以下含义：

| 关键词 | 含义 |
|---|---|
| MUST | 强制要求 |
| MUST NOT | 绝对禁止 |
| REQUIRED | 必需 |
| SHOULD | 除非有明确理由，否则必须遵守 |
| SHOULD NOT | 除非有明确理由，否则禁止 |
| MAY | 可选 |

违反 MUST 或 MUST NOT 的实现不符合 `SO-MA-HOP/0.1`。

### 1.3 信任模型

系统包含四种相互独立的职责：

| 组件 | 权威职责 |
|---|---|
| ChatGPT Driver | 决策提议、推理、选择下一步动作 |
| so-mcp | 会话、事件、Job、WorkItem、能力授权和确定性执行接口 |
| ai-memory-adapter | Typed Memory、持久回执、证据引用和角色受限 Context 编译 |
| External Fact Providers | GitHub、CI、Sandbox 等权威事实来源 |

Merge Gate 是独立的确定性控制主体，不属于 ChatGPT 决策权限范围。

### 1.4 核心总则

**AI 输出只是提议，不是事实，不是授权，也不是状态转移。**

任何 ChatGPT 输出，包括：

- Decision；
- Verdict；
- 测试通过声明；
- 任务完成声明；
- 合并成功声明；
- 权限需求声明；

均不得直接改变权威状态。

只有经过确定性验证、授权、执行并获得可追溯证据的结果，才可以改变系统状态。

---

# 2. 术语与系统不变量

### 2.1 术语

| 术语 | 定义 |
|---|---|
| WorkItem | 一个具有唯一 ID、目标、验收条件和生命周期的工程任务 |
| Hop | 由一次事件唤醒、具有唯一身份、固定输入快照、角色权限和资源预算的执行单元 |
| Event | 表示已发生或需要处理的系统事实或执行请求的持久化消息 |
| ContextPack | 针对一个 Hop、一个角色编译的完整受限输入快照 |
| Decision | ChatGPT 对当前 Hop 提出的唯一顶层结构化动作提议 |
| Action | Decision 中请求执行的封闭枚举操作 |
| TerminalPredicate | 通过机器可验证证据判定 WorkItem 进入最终状态的布尔表达式 |
| Fencing Token | 由 Publication Broker 签发的单调递增发布栅栏令牌，用于拒绝旧持有者的过期操作 |
| Lease | 对某个 WorkItem 或发布资源的有限期限独占使用权 |
| Evidence | 可追溯到 GitHub、CI、Sandbox、SO 或 MA 的机器可验证记录 |
| ExactAnchor | 将 repo、PR、base SHA、head SHA、CI 状态绑定到特定版本的权威证据锚点 |
| Principal | 经服务端认证的执行主体身份 |
| Capability | 服务端签发、限定角色、资源、操作和有效期的权限凭证 |
| Coordinator | 负责规划、派发、恢复、等待和升级的角色 |
| Implementer | 负责代码修改及执行验证的角色 |
| Reviewer | 负责独立审查和产生 Verdict 的角色 |
| MergeGate | 负责确定性合并资格验证及最终合并执行的角色 |
| Driver | 驱动 ChatGPT 会话、接收输出、提交 Decision 并处理后续事件的控制组件 |
| Hop Controller | 负责 Hop 阶段、预算、Decision 执行结果及 Hop 终止状态的确定性控制组件 |
| Publication Broker | 负责发布租约、fencing token 和发布动作唯一性的组件 |
| Delivery State | Event 的持久化投递状态 |
| execution.unknown | 执行请求已提交，但无法确认外部副作用是否发生的状态 |

### 2.2 身份不变量

以下条件 MUST 始终成立：

1. 每个 `hop_id` 全局唯一。
2. 每个 Hop 只属于一个 `work_item_id`。
3. 每个 Hop 只允许一个有效 Principal。
4. 每个 Hop 只允许一个有效 ContextPack。
5. 每个 Hop 只接受一个最终有效 Decision。
6. 每个 Decision 必须绑定创建时的 `state_version`。
7. 每个 Decision 必须绑定对应的 `pack_hash`。
8. 每个 WorkItem 同一时刻最多允许一个活动执行租约。
9. 每个发布资源同一时刻最多允许一个有效 fencing token。
10. 所有权威状态转移必须有持久化记录。

### 2.3 事实不变量

以下条件 MUST 始终成立：

- ChatGPT 自述不是 Evidence。
- 实施者自述不是 Reviewer Evidence。
- Reviewer APPROVE 不是 Merge Authorization。
- CI PASS 必须绑定准确的 commit SHA。
- Review 必须绑定准确的 reviewed head SHA。
- Merge 成功必须由 GitHub 权威状态确认。
- `closed=true` 不代表 `merged=true`。
- Event 已投递不代表动作已经执行。
- Job 已创建不代表 Job 已完成。
- Job 超时不代表执行失败。
- Hop completed 不代表 WorkItem completed。

### 2.4 单调棘轮不变量

WorkItem 的状态版本 `state_version` MUST 单调递增。

对于任意两个有效状态版本：

`version_new > version_old`

禁止：

- 使用旧版本覆盖新版本；
- 使用旧 Event 回退 FSM；
- 使用旧 Hop 的 Decision 覆盖新 Hop；
- 使用旧 fencing token 进行发布；
- 将已终结 WorkItem 重新置为活动状态。

任何合法恢复都必须创建新的状态版本和新的 Hop。

---

# 3. Event Protocol

## 3.1 Event 基本结构

Event 是系统唤醒和跨组件交接的唯一标准消息。

Event 的业务内容不可变；投递状态由独立 Delivery State 管理。

### 3.1.1 Event 字段

| 字段 | 类型 | 必需 | 约束 |
|---|---|---:|---|
| `protocol_version` | string | 是 | 固定为 `0.1` |
| `event_id` | UUID | 是 | 全局唯一 |
| `event_type` | enum | 是 | 见 3.2 |
| `schema_version` | string | 是 | 当前为 `1.0` |
| `work_item_id` | string | 是 | 非空 |
| `source` | object | 是 | 事件来源身份 |
| `occurred_at` | timestamp | 是 | UTC RFC 3339 |
| `idempotency_key` | string | 是 | 业务幂等键 |
| `correlation_id` | string | 是 | 工作流关联 ID |
| `causation_id` | string/null | 是 | 直接上游事件或动作 ID |
| `payload` | object | 是 | 类型化事件数据 |
| `evidence_refs` | array | 是 | 证据引用，允许为空 |
| `signature` | string/null | 是 | 跨信任边界时必需 |

### 3.1.2 Source

`source` 必须包含：

| 字段 | 类型 | 说明 |
|---|---|---|
| `component` | enum | 事件生产组件 |
| `principal_id` | string | 已认证主体 ID |
| `role` | enum | 生产者角色 |
| `instance_id` | string | 生产实例 ID |

允许的 `component`：

- `github`
- `so_mcp`
- `ai_memory_adapter`
- `sandbox`
- `coordinator`
- `reviewer`
- `merge_gate`
- `system`

允许的 `role`：

- `coordinator`
- `implementer`
- `reviewer`
- `merge_gate`
- `system`
- `external`

### 3.1.3 Event Type 枚举

| Event Type | 生产者 | 消费者 | payload 必需内容 |
|---|---|---|---|
| `issue.opened` | GitHub | Coordinator | repo、issue_number、issue_url |
| `issue.updated` | GitHub | Coordinator | repo、issue_number、revision |
| `work_item.created` | SO | Coordinator | work_item_id、issue_ref |
| `hop.dispatched` | Coordinator | 指定角色 | hop_id、target_role |
| `execution.completed` | Sandbox | Coordinator | execution_id、base_sha、head_sha |
| `execution.failed` | Sandbox | Coordinator | execution_id、error_code |
| `execution.unknown` | SO/Sandbox | Coordinator | execution_id、request_id |
| `pull_request.opened` | GitHub | Reviewer | repo、pr_number、head_sha |
| `pull_request.updated` | GitHub | Coordinator/Reviewer | repo、pr_number、head_sha |
| `check_suite.completed` | GitHub | Coordinator/MergeGate | check_run_id、head_sha、conclusion |
| `review.requested` | Coordinator | Reviewer | pr_number、head_sha |
| `review.completed` | Reviewer | Coordinator | reviewed_head_sha、verdict |
| `merge.requested` | Coordinator | MergeGate | pr_number、head_sha |
| `merge.authorized` | MergeGate | SO | pr_number、head_sha、authorization_id |
| `pull_request.merged` | GitHub/MergeGate | Coordinator | merge_commit_sha、pr_number |
| `work_item.escalated` | FSM Controller | Owner/Coordinator | reason_code、evidence_refs |
| `work_item.abandoned` | FSM Controller | Coordinator | authorization_ref、reason_code |
| `work_item.finished` | FSM Controller | Coordinator | terminal_state、terminal_evidence |
| `event.delivery.failed` | Dispatcher | Coordinator | event_id、retry_count |
| `publication.lease.expired` | Publication Broker | Coordinator | lease_id、fencing_token |
| `circuit_breaker.tripped` | FSM Controller | Coordinator | fingerprint、reason_code |

未知 `event_type` MUST 被拒绝。

### 3.1.4 Payload 字段

`payload` 的规范字段如下：

| 字段 | 类型 | 语义 |
|---|---|---|
| `repo` | string | GitHub repository full name |
| `issue_number` | integer | Issue 编号 |
| `issue_url` | string | Issue URL |
| `revision` | string | 外部对象版本或更新标识 |
| `hop_id` | string | 关联 Hop |
| `target_role` | enum | 下一执行角色 |
| `execution_id` | string | Sandbox 执行 ID |
| `request_id` | string | 原始逻辑请求 ID |
| `base_sha` | string | 基准 commit SHA |
| `head_sha` | string | 目标 commit SHA |
| `pr_number` | integer | PR 编号 |
| `check_run_id` | string | CI 检查 ID |
| `conclusion` | enum | CI 结论 |
| `reviewed_head_sha` | string | 被审查 SHA |
| `verdict` | enum | Reviewer 判定 |
| `merge_commit_sha` | string | 合并 commit SHA |
| `authorization_id` | string | 合并授权记录 |
| `terminal_state` | enum | 最终 WorkItem 状态 |
| `terminal_evidence` | array | 终态证据 |
| `reason_code` | string | 原因代码 |
| `fingerprint` | string | 错误指纹 |
| `lease_id` | string | 发布租约 ID |
| `fencing_token` | integer | 发布栅栏令牌 |
| `retry_count` | integer | 重投递次数 |
| `error_code` | string | 错误代码 |
| `evidence_refs` | array | 关联证据 |
| `state_version` | integer | FSM 版本 |

事件类型必须满足其对应的必需 payload 字段。禁止通过空字符串或伪造默认值满足必填要求。

## 3.2 Event Delivery State

### 3.2.1 状态定义

| 状态 | 含义 |
|---|---|
| `accepted` | Event 已通过验证并持久化 |
| `delivered` | Event 已成功交付目标消费者 |
| `consumed` | 消费者已确认逻辑处理结果已持久化 |
| `dead` | Event 已达到重试上限或被确定性拒绝 |

### 3.2.2 合法状态转移

```text
accepted
   |
   v
delivered
   |
   v
consumed

accepted / delivered
   |
   +---- retryable failure ----> accepted

accepted / delivered
   |
   +---- permanent failure ---> dead
```

合法转移：

| 当前状态 | 下一状态 | 条件 |
|---|---|---|
| `accepted` | `delivered` | 消费者收到消息 |
| `delivered` | `consumed` | 消费者已持久化处理结果 |
| `accepted` | `dead` | 永久性校验失败或重试耗尽 |
| `delivered` | `accepted` | 可恢复投递失败，需要重新投递 |

禁止：

- `consumed → accepted`
- `consumed → delivered`
- `dead → consumed`
- `dead → delivered`

需要恢复 `dead` 事件时，必须产生新 Event，并使用新的 `event_id`，同时保留原事件的 `causation_id`。

### 3.2.3 Delivery Metadata

Delivery Metadata 不属于不可变 Event Body。

| 字段 | 类型 | 语义 |
|---|---|---|
| `delivery_state` | enum | 当前投递状态 |
| `attempt_count` | integer | 已发生投递尝试次数 |
| `accepted_at` | timestamp | 接受时间 |
| `delivered_at` | timestamp/null | 最近一次成功投递时间 |
| `consumed_at` | timestamp/null | 消费确认时间 |
| `next_attempt_at` | timestamp/null | 下一次重试时间 |
| `last_error_code` | string/null | 最近一次失败代码 |

Delivery Metadata 的更新必须具有原子性和审计记录。

### 3.2.4 投递语义

系统采用：

**At-least-once delivery + Idempotent consumption。**

禁止宣称跨组件严格 exactly-once delivery。

允许物理重复投递，但不允许重复产生相同业务副作用。

## 3.3 幂等键规则

`event_id` 与 `idempotency_key` 是不同概念。

- `event_id` 标识一个物理事件实例。
- `idempotency_key` 标识一个逻辑业务操作。

规范规则：

| 操作 | 幂等键组成 |
|---|---|
| Issue 创建 | `repo + issue_number + issue.opened` |
| Issue 更新 | `repo + issue_number + revision` |
| WorkItem 创建 | `repo + issue_number + work_item.created` |
| Hop 派发 | `work_item_id + hop_id + hop.dispatched` |
| Sandbox 执行 | `work_item_id + hop_id + request_id` |
| PR head 更新 | `repo + pr_number + head_sha` |
| CI 完成 | `check_run_id + conclusion + head_sha` |
| Review | `pr_number + reviewed_head_sha + reviewer_principal_id` |
| Merge 请求 | `pr_number + head_sha + authorization_id` |

对于同一个幂等键：

1. 相同逻辑内容：返回原有处理结果。
2. 不同逻辑内容：返回 `IDEMPOTENCY_CONFLICT`。
3. 不得覆盖原始成功记录。
4. 不得重复产生外部副作用。

## 3.4 重投递与 execution.unknown

`execution.unknown` 表示：

`request_submitted = true AND execution_outcome_confirmed = false`

它不是成功，也不是失败。

处理规则：

1. 原始 `request_id` 必须保留。
2. 不得直接创建新的逻辑执行请求。
3. 必须先查询原 Job、执行回执或 Sandbox 状态。
4. 如果原执行确认成功，产生 `execution.completed`。
5. 如果原执行确认失败，产生 `execution.failed`。
6. 如果原执行确定不存在，才允许在同一业务幂等语义下重新提交。
7. 如果仍然无法确认，Hop 进入 `blocked`，等待恢复或升级。
8. 不得使用新 `request_id` 绕过未知结果检查。

---

# 4. ContextPack Protocol

## 4.1 定义

ContextPack 是由 MA 或受信任 Context Compiler 为一个特定 Hop 编译的不可变上下文快照。

它是 ChatGPT 本轮决策的唯一规范输入包。

ChatGPT 不得将未包含在 ContextPack 中的历史自述作为当前权威事实。

## 4.2 ContextPack 字段

| 字段 | 类型 | 必需 | 语义 |
|---|---|---:|---|
| `protocol_version` | string | 是 | `0.1` |
| `hop_id` | string | 是 | 当前 Hop |
| `work_item_id` | string | 是 | 所属 WorkItem |
| `event_ref` | string | 是 | 唤醒事件 ID |
| `role` | enum | 是 | 执行角色 |
| `principal` | object | 是 | 已认证身份 |
| `capability_ref` | string | 是 | 能力凭证引用 |
| `state_snapshot` | object | 是 | FSM 快照 |
| `budget` | object | 是 | 本 Hop 预算 |
| `task` | object | 是 | 任务目标与验收条件 |
| `constraints` | array | 是 | 不可违反的约束 |
| `repository_anchor` | object/null | 是 | GitHub SHA 锚点 |
| `compiled_memory` | array | 是 | MA 编译的记忆记录 |
| `allowed_actions` | array | 是 | 允许动作 |
| `forbidden_actions` | array | 是 | 禁止动作 |
| `previous_hop_summary` | object/null | 是 | 上一 Hop 摘要 |
| `evidence_manifest` | array | 是 | 证据目录 |
| `expires_at` | timestamp | 是 | 有效期 |
| `pack_hash` | string | 是 | 规范化内容摘要 |

## 4.3 Principal

| 字段 | 类型 | 语义 |
|---|---|---|
| `principal_id` | string | 认证主体 ID |
| `role` | enum | 认证角色 |
| `issuer` | string | 身份签发主体 |

`principal.role` MUST 与顶层 `role` 一致。

## 4.4 State Snapshot

| 字段 | 类型 | 语义 |
|---|---|---|
| `state` | enum | 当前 WorkItem 状态 |
| `state_version` | integer | 单调递增版本 |
| `fix_round` | integer | 当前修复轮数 |
| `error_fingerprint_count` | integer | 当前重复错误计数 |
| `circuit_breaker_state` | enum | 熔断状态 |
| `active_lease_id` | string/null | 活动租约 |
| `fencing_token` | integer/null | 当前栅栏令牌 |

允许的 WorkItem `state`：

- `open`
- `planned`
- `implementing`
- `reviewing`
- `awaiting_merge`
- `merged`
- `escalated`
- `abandoned`

允许的 `circuit_breaker_state`：

- `closed`
- `open`
- `half_open`

## 4.5 Budget

预算必须同时包含上限和当前已使用值。

| 字段 | 类型 | 语义 |
|---|---|---|
| `max_input_tokens` | integer | 输入 token 上限 |
| `max_output_tokens` | integer | 输出 token 上限 |
| `max_tool_calls` | integer | 工具调用上限 |
| `max_execution_actions` | integer | 执行动作上限 |
| `max_tool_timeout_seconds` | integer | 单工具超时 |
| `max_duration_seconds` | integer | Hop 总时长 |
| `input_tokens_used` | integer | 已用输入 token |
| `output_tokens_used` | integer | 已用输出 token |
| `tool_calls_used` | integer | 已用工具调用 |
| `execution_actions_used` | integer | 已用执行动作 |
| `started_at` | timestamp | 预算起始时间 |
| `deadline_at` | timestamp | 预算截止时间 |

预算字段不得为负数。

已使用值不得超过对应上限。

## 4.6 Task

| 字段 | 类型 | 语义 |
|---|---|---|
| `objective` | string | 本 WorkItem 目标 |
| `acceptance_criteria` | array | 可验证验收条件 |
| `scope` | array | 允许修改范围 |
| `out_of_scope` | array | 禁止修改范围 |

`acceptance_criteria` 不得只包含自然语言目标，必须能够映射到机器验证或有权威来源的审查条件。

## 4.7 Repository Anchor

| 字段 | 类型 | 语义 |
|---|---|---|
| `repo` | string | repository full name |
| `base_sha` | string | 基准 commit SHA |
| `head_sha` | string/null | 当前 head SHA |
| `pr_number` | integer/null | PR 编号 |
| `ci_state` | enum | CI 状态 |
| `anchor_id` | string | MA ExactAnchor ID |

允许的 `ci_state`：

- `unknown`
- `pending`
- `success`
- `failure`
- `cancelled`

Anchor 必须来自可信 GitHub 或执行证据来源。

不得使用模型自行填写的 SHA 作为有效 Anchor。

## 4.8 Compiled Memory

每条记忆记录必须具有：

| 字段 | 类型 | 语义 |
|---|---|---|
| `record_id` | string | 唯一记录 ID |
| `record_type` | string | 记忆类型 |
| `priority` | integer | 确定性截断优先级 |
| `content` | string | 已编译内容 |
| `anchor_id` | string/null | 对应权威证据锚点 |

MA MUST 根据角色执行闭合 allowlist 过滤。

Reviewer 的上下文禁止包含：

- Implementer 原始会话；
- 未验证的 implementation_note；
- 未经证据支持的实施者自述；
- 其他 WorkItem 的私有信息。

## 4.9 Evidence Manifest

| 字段 | 类型 | 语义 |
|---|---|---|
| `evidence_id` | string | 证据 ID |
| `evidence_type` | enum | 证据类型 |
| `source` | string | 权威来源 |
| `uri` | string | 证据定位 |
| `sha256` | string/null | 内容摘要 |
| `subject_sha` | string/null | 证据对应 commit SHA |

允许的 `evidence_type`：

- `github_issue`
- `github_pull_request`
- `github_commit`
- `ci_check`
- `sandbox_execution`
- `review`
- `merge`
- `so_receipt`
- `ma_record`

## 4.10 必含与必不含

MUST 包含：

1. 唯一 Hop 和 WorkItem 身份。
2. 已认证角色。
3. 当前 FSM 状态及版本。
4. 完整预算。
5. 当前任务目标及验收条件。
6. 允许和禁止动作。
7. 相关 SHA Anchor。
8. 角色过滤后的工程记忆。
9. 已验证证据目录。
10. 有效期和 pack_hash。

MUST NOT 包含：

1. API token、Cookie、OAuth refresh token。
2. SSH private key。
3. 其他 Principal 的私有会话。
4. 未经授权的跨 WorkItem 数据。
5. 将历史状态伪装为当前状态的数据。
6. Reviewer 不允许读取的实施者自述。
7. 无来源的 CI PASS 声明。
8. 任何未经授权的 Merge 指令。

## 4.11 pack_hash 确定性算法

`pack_hash` 必须由规范化后的 ContextPack 内容计算。

### 4.11.1 参与字段

参与计算的字段：

- `protocol_version`
- `hop_id`
- `work_item_id`
- `event_ref`
- `role`
- `principal`
- `capability_ref`
- `state_snapshot`
- `budget`
- `task`
- `constraints`
- `repository_anchor`
- `compiled_memory`
- `allowed_actions`
- `forbidden_actions`
- `previous_hop_summary`
- `evidence_manifest`
- `expires_at`

以下字段不参与计算：

- `pack_hash` 本身；
- 传输层 HTTP Header；
- 接收时间；
- 日志时间；
- 传输重试计数；
- 非协议传输元数据。

### 4.11.2 规范化规则

规范化算法版本固定为 `canonical-json-v1`。

MUST 遵守：

1. 使用 UTF-8 编码。
2. JSON Object 的键按 Unicode code point 升序排序。
3. 不允许重复键。
4. 不允许 NaN、Infinity、-Infinity。
5. 数字使用最短无损十进制表示。
6. 时间统一为 UTC RFC 3339，精度固定到毫秒。
7. 字符串按原始 Unicode 内容处理，不进行语义改写。
8. 不允许额外空白字符。
9. Array 默认保持原始顺序。
10. 对具有集合语义的字段，按规范指定的稳定键排序。

集合排序规则：

| 字段 | 排序键 |
|---|---|
| `constraints` | 字符串升序 |
| `compiled_memory` | `priority ASC, record_id ASC` |
| `allowed_actions` | 字符串升序 |
| `forbidden_actions` | 字符串升序 |
| `acceptance_criteria` | 按输入顺序，视为有序验收序列 |
| `scope` | 字符串升序 |
| `out_of_scope` | 字符串升序 |
| `evidence_manifest` | `evidence_id ASC` |

### 4.11.3 Hash 计算

定义：

`canonical_payload = canonical_json(pack_without_pack_hash)`

`pack_hash = "sha256:" + HEX(SHA256(UTF8(canonical_payload)))`

HEX 使用小写。

任何参与字段变化都必须重新计算 pack_hash。

ContextPack 过期、FSM 版本变化、权限变化或 SHA Anchor 变化时，必须重新编译。

---

# 5. Decision Protocol

## 5.1 定义

Decision 是 ChatGPT 对当前 Hop 提出的唯一顶层动作提议。

Decision 不直接执行，不直接写入权威状态。

执行前必须经过：

1. Schema 验证。
2. Hop 身份验证。
3. ContextPack hash 验证。
4. FSM state_version 验证。
5. Capability 验证。
6. Budget 验证。
7. Action 参数验证。
8. 幂等检查。
9. 确定性授权。

任一验证失败，必须拒绝执行。

## 5.2 Decision 公共字段

| 字段 | 类型 | 必需 | 语义 |
|---|---|---:|---|
| `protocol_version` | string | 是 | `0.1` |
| `decision_id` | string | 是 | 唯一 Decision ID |
| `hop_id` | string | 是 | 所属 Hop |
| `work_item_id` | string | 是 | 所属 WorkItem |
| `pack_hash` | string | 是 | 对应 ContextPack hash |
| `action` | enum | 是 | 封闭动作枚举 |
| `rationale` | string | 是 | 简短决策理由 |
| `input_refs` | array | 是 | 输入证据引用 |
| `expected_state_version` | integer | 是 | 预期 FSM 版本 |
| `budget_reservation` | object | 是 | 本动作预算预留 |
| `parameters` | object | 是 | 动作专属参数 |
| `requested_at` | timestamp | 是 | 决策提议时间 |

## 5.3 Action 枚举

| Action | 必填 parameters | 执行者 | 成功事件 | 失败语义 | 幂等 |
|---|---|---|---|---|---|
| `dispatch` | `target_role`, `task_ref`, `context_policy` | Coordinator Controller | `hop.dispatched` | 拒绝派发，保留当前状态 | 是 |
| `apply_patch_via_sandbox` | `repo`, `base_sha`, `patch_ref`, `test_plan`, `lease_ref` | Sandbox Broker | `execution.completed` | `execution.failed` 或 `execution.unknown` | 逻辑请求幂等 |
| `request_review` | `pr_number`, `head_sha`, `reviewer_role`, `review_scope` | Coordinator Controller | `review.requested` | `review.request.failed` | 是 |
| `verdict` | `verdict`, `reviewed_head_sha`, `evidence_refs`, `findings` | Reviewer Controller | `review.completed` | `review.rejected` | 是 |
| `escalate` | `reason_code`, `evidence_refs`, `required_authority` | FSM Controller | `work_item.escalated` | `escalation.rejected` | 是 |
| `stop` | `terminal_reason`, `terminal_evidence_refs` | Hop Controller | `hop.closed` | `stop.rejected` | 是 |
| `record_progress` | `state_delta`, `evidence_refs` | FSM Controller | `work_item.progressed` | `progress.rejected` | 是 |
| `wait_for_event` | `event_filter`, `deadline_at` | Hop Controller | `hop.yielded` | `wait.rejected` | 是 |
| `request_replan` | `blocker_refs`, `proposed_scope` | Coordinator Controller | `replan.requested` | `replan.rejected` | 是 |

### 5.3.1 dispatch

必填：

- `target_role`
- `task_ref`
- `context_policy`

`target_role` 只能是：

- `coordinator`
- `implementer`
- `reviewer`

禁止 Coordinator 派发 MergeGate 决策权限。

成功后产生新的 Hop，不允许覆盖当前 Hop 的身份。

### 5.3.2 apply_patch_via_sandbox

必填：

- `repo`
- `base_sha`
- `patch_ref`
- `test_plan`
- `lease_ref`

约束：

- 只能由 Implementer 提议。
- Sandbox Broker 必须独立验证 base SHA。
- 必须验证 lease 和 fencing token。
- 不允许直接修改受保护的默认分支。
- 不允许直接 Merge。
- 所有执行结果必须关联 execution_id 和 request_id。

### 5.3.3 request_review

必填：

- `pr_number`
- `head_sha`
- `reviewer_role`
- `review_scope`

`reviewer_role` 固定为 `reviewer`。

Review 必须针对准确 head SHA。

### 5.3.4 verdict

必填：

- `verdict`
- `reviewed_head_sha`
- `evidence_refs`
- `findings`

`verdict` 枚举：

- `approve`
- `request_changes`
- `reject`

Reviewer 只能提交 Verdict，不能授权 Merge。

如果当前 PR head SHA 与 `reviewed_head_sha` 不一致，Verdict 必须失效。

### 5.3.5 escalate

必填：

- `reason_code`
- `evidence_refs`
- `required_authority`

Escalate 只是升级请求。

FSM Controller 负责确认并持久化 `ESCALATED` 状态。

### 5.3.6 stop

必填：

- `terminal_reason`
- `terminal_evidence_refs`

Stop 只能结束当前 Hop 或请求终止。

Stop 不得直接产生 `MERGED`、`ESCALATED` 或 `ABANDONED`。

### 5.3.7 record_progress

必填：

- `state_delta`
- `evidence_refs`

只能修改当前角色被授权写入的字段。

禁止覆盖权威 GitHub 状态。

### 5.3.8 wait_for_event

必填：

- `event_filter`
- `deadline_at`

当前 Hop 结束为 `yielded`。

等待期间不得占用无限期活动执行租约。

### 5.3.9 request_replan

必填：

- `blocker_refs`
- `proposed_scope`

必须由 Coordinator 处理。

不得自动扩大 Owner 授权范围。

## 5.4 Budget Reservation

| 字段 | 类型 | 语义 |
|---|---|---|
| `input_tokens` | integer | 预留输入 token |
| `output_tokens` | integer | 预留输出 token |
| `tool_calls` | integer | 预留工具调用 |
| `execution_actions` | integer | 预留执行动作 |

每个值必须大于等于零。

预算预留必须通过原子操作完成。

## 5.5 非法动作与未知字段

协议采用 fail-closed。

以下情况 MUST 拒绝：

- 未知 `action`；
- 未知顶层字段；
- 未知 parameters 字段；
- 缺失必填字段；
- 字段类型错误；
- 未授权角色提交动作；
- ContextPack hash 不一致；
- FSM 版本过期；
- Capability 过期；
- 预算不足；
- 参数与当前 SHA Anchor 不匹配。

错误代码：

| 错误代码 | 语义 |
|---|---|
| `INVALID_SCHEMA` | Schema 不合法 |
| `UNKNOWN_ACTION` | 未知动作 |
| `UNKNOWN_FIELD` | 未知字段 |
| `MISSING_REQUIRED_FIELD` | 缺少必填字段 |
| `ROLE_FORBIDDEN` | 角色无权执行 |
| `CAPABILITY_INVALID` | Capability 无效 |
| `PACK_HASH_MISMATCH` | ContextPack 不匹配 |
| `STATE_VERSION_CONFLICT` | FSM 版本冲突 |
| `BUDGET_EXCEEDED` | 预算超限 |
| `IDEMPOTENCY_CONFLICT` | 幂等冲突 |
| `STALE_FENCING_TOKEN` | 栅栏令牌过期 |
| `ANCHOR_MISMATCH` | SHA Anchor 不匹配 |
| `EXECUTION_UNKNOWN` | 执行结果未知 |

拒绝动作不得产生其对应的业务成功事件。

拒绝记录本身必须可审计。

---

# 6. Hop Lifecycle

## 6.1 七个阶段

Hop 必须按以下七个阶段运行。

| 阶段 | 状态 | 进入条件 | 退出条件 |
|---|---|---|---|
| 1 | `event_accepted` | Event 验证成功且已持久化 | Event 投递被接受 |
| 2 | `hop_claimed` | Coordinator 获得有效租约 | Principal、Capability 和预算验证完成 |
| 3 | `context_compiled` | 身份和权限验证通过 | ContextPack 已持久化，hash 验证成功 |
| 4 | `decision_proposed` | ChatGPT 收到有效 ContextPack | 唯一 Decision 已提交 |
| 5 | `action_authorized` | Decision Schema 验证通过 | 确定性执行面完成授权 |
| 6 | `action_executed` | 动作已授权 | 执行结果已确认或转入 unknown |
| 7 | `hop_closed` | 动作结果已处理 | 终结结果已持久化，租约已释放或合法转移 |

## 6.2 Hop Result 枚举

每个 Hop 只能具有以下一个终结结果：

- `completed`
- `yielded`
- `blocked`
- `failed`
- `budget_exhausted`

定义：

| 结果 | 条件 |
|---|---|
| `completed` | 当前 Hop 的动作已完成且结果持久化 |
| `yielded` | 已交付下一责任人或等待外部事件 |
| `blocked` | 存在尚未解决的权限、证据或执行阻塞 |
| `failed` | 存在确定的不可恢复执行失败 |
| `budget_exhausted` | 任一强制预算耗尽 |

Hop 终止判定：

`HopClosed = PersistedResult AND BudgetSettled AND LeaseReleasedOrTransferred AND PendingActionsResolved`

其中：

- `PersistedResult`：Hop Result 已持久化。
- `BudgetSettled`：已用预算和剩余预算已结算。
- `LeaseReleasedOrTransferred`：租约已释放或通过合法转移交给下一执行主体。
- `PendingActionsResolved`：不存在未处理的确定执行结果。

## 6.3 唯一终结结果

同一 `hop_id` 只能写入一次终结结果。

`UNIQUE(hop_id, terminal_result)`

并且：

`COUNT(terminal_result for hop_id) = 1`

终结结果一旦提交不可修改。

如需继续执行，必须创建新的 Hop。

## 6.4 execution.unknown 的处置

当动作进入 `execution.unknown`：

1. 当前 Hop 不得进入 `completed`。
2. 不得直接重放外部副作用。
3. 保留原始 request_id。
4. 查询 SO Job 或 Sandbox 执行状态。
5. 检查原始幂等回执。
6. 能确认成功则恢复为 `execution.completed`。
7. 能确认失败则恢复为 `execution.failed`。
8. 无法确认则保持 `blocked`。
9. 达到恢复期限后产生升级事件。
10. 只有确认原动作不存在或已安全终止后，才允许重新派发。

## 6.5 租约释放与转移

租约必须具有：

- `lease_id`
- `work_item_id`
- `holder_principal_id`
- `fencing_token`
- `issued_at`
- `expires_at`

规则：

1. 同一 WorkItem 同时只能有一个有效执行租约。
2. 租约续期必须通过 Broker。
3. 续期不能改变 fencing token。
4. 释放租约必须持久化。
5. 转移租约必须先完成旧持有者失效，再激活新持有者。
6. 新租约必须使用更大的 fencing token。
7. 旧 token 的所有写入必须被拒绝。
8. 超时不能自动证明旧执行进程已经停止。

Publication fencing：

`AcceptPublication = Token == CurrentFencingToken AND LeaseValid AND PrincipalAuthorized`

不满足条件必须返回 `STALE_FENCING_TOKEN` 或 `CAPABILITY_INVALID`。

租约释放不能由 ChatGPT 的自然语言声明触发。

---

# 7. TerminalPredicate

## 7.1 WorkItem 终态枚举

WorkItem 只有三个终态：

- `MERGED`
- `ESCALATED`
- `ABANDONED`

终态不可逆。

## 7.2 MERGED

定义布尔变量：

| 变量 | 含义 |
|---|---|
| `G` | GitHub API 确认 PR merged=true |
| `C` | 所有必需 CI 检查成功 |
| `R` | Reviewer 有效 Verdict 为 approve |
| `S` | Reviewer 的 reviewed head SHA 与合并前 head SHA 一致 |
| `M` | GitHub 返回有效 merge commit SHA |
| `P` | Merge Gate 授权记录有效 |
| `F` | Publication fencing 验证通过 |
| `B` | Branch protection 要求满足 |

定义：

`MERGED = G AND C AND R AND S AND M AND P AND F AND B`

附加约束：

- CI 结果必须绑定准确 head SHA。
- Reviewer Verdict 必须绑定准确 head SHA。
- PR 必须属于当前 WorkItem 关联仓库。
- Merge Commit SHA 必须可通过 GitHub 查询。
- 合并事实必须由 GitHub API 验证。

唯一写入主体：

`MergeGate Controller / FSM Terminal Controller`

ChatGPT、Coordinator、Implementer、Reviewer、MA 均不得直接写入 `MERGED`。

## 7.3 ESCALATED

定义：

| 变量 | 含义 |
|---|---|
| `E1` | 存在已持久化升级请求 |
| `E2` | reason_code 有效 |
| `E3` | 必要 Evidence 已关联 |
| `E4` | 所需 Owner 或授权主体已确定 |
| `E5` | FSM 状态转移通过 |

定义：

`ESCALATED = E1 AND E2 AND E3 AND E4 AND E5`

唯一写入主体：

`FSM Controller`

ChatGPT 可以请求升级，但不能直接写入终态。

## 7.4 ABANDONED

定义：

| 变量 | 含义 |
|---|---|
| `A1` | 存在有效 Owner 授权或预先授权的放弃策略 |
| `A2` | 放弃原因已持久化 |
| `A3` | GitHub Issue/PR 状态已核实 |
| `A4` | 相关执行租约已释放或撤销 |
| `A5` | 所有未决执行结果已解决 |
| `A6` | FSM 状态转移通过 |

定义：

`ABANDONED = A1 AND A2 AND A3 AND A4 AND A5 AND A6`

唯一写入主体：

`FSM Controller`

ChatGPT 的 stop 请求不满足 `A1`。

## 7.5 不算终态的伪信号

以下信号均不得单独或组合替代 TerminalPredicate：

| 信号 | 为什么不算终态 |
|---|---|
| ChatGPT 声称完成 | AI 自述不是事实 |
| ChatGPT 输出 stop | 只代表请求停止 |
| Hop completed | 只代表单跳结束 |
| Job completed | 不代表 WorkItem 完成 |
| Event consumed | 不代表业务目标完成 |
| CI PASS | 不代表 PR 已合并 |
| Reviewer APPROVE | 不代表 Merge 已授权 |
| PR closed | 可能未合并 |
| Issue closed | 不能单独证明代码已合并 |
| MA 写入成功 | 不代表外部事实已发生 |
| Sandbox exit code 0 | 不代表 GitHub 已合并 |
| GitHub merge API 请求成功返回 | 仍需查询权威合并状态 |
| Publication lease released | 不代表任务成功 |

## 7.6 终态互斥

必须满足：

`NOT (MERGED AND ESCALATED)`

`NOT (MERGED AND ABANDONED)`

`NOT (ESCALATED AND ABANDONED)`

以及：

`TerminalStateCount(work_item_id) <= 1`

终态写入必须通过原子 compare-and-set。

---

# 8. Turn Budget

## 8.1 初始预算

以下为 v0.1 的初始运行上限。

| 预算项 | 初始值 | 扣减主体 | 核验来源 |
|---|---:|---|---|
| `max_input_tokens` | 12,000 | Driver | 模型调用 usage |
| `max_output_tokens` | 3,000 | Driver | 模型调用 usage |
| `max_tool_calls` | 12 | SO Tool Gateway | 工具调用审计日志 |
| `max_execution_actions` | 3 | Hop Controller | 动作执行回执 |
| `max_tool_timeout_seconds` | 120 | SO/执行器 | 执行开始与结束时间 |
| `max_duration_seconds` | 300 | Hop Controller | 单调时钟 |
| `max_fix_rounds` | 3 | FSM Controller | WorkItem 状态记录 |
| `error_fingerprint_repeat` | 2 | FSM Controller | 规范化错误指纹 |
| `max_spawn_depth` | 1 | Coordinator Controller | Spawn 授权记录 |

`max_fix_rounds`、`error_fingerprint_repeat` 和 `max_spawn_depth` 是 WorkItem 或调度级预算，不是单次模型调用预算。

## 8.2 预算核验

### Token

- 以模型调用返回的实际 usage 为准。
- 输入 token 和输出 token 分别累计。
- 不得使用模型自述估算值替代。
- 无 usage 记录时，本次调用不能被标记为预算已核验。

### Tool Calls

- 每次工具调用前原子预留一个单位。
- 成功、失败和超时调用均计入。
- 拒绝的授权请求计入安全审计，但不计入已执行工具调用。
- 重复网络投递不能被误算为多个成功业务动作。

### Execution Actions

- 每个获得授权的实际外部执行动作扣减一次。
- Sandbox 执行、PR 写入和其他有副作用的执行分别计数。
- 未授权动作不产生执行扣减，但必须产生拒绝审计。

### Duration

- 从 Hop Controller 接受 Hop 起开始计时。
- 使用单调时钟计算时长。
- 系统时钟回拨不得延长预算。
- 超时后不得再授权新的动作。

## 8.3 超限处置

| 超限情况 | 处置 |
|---|---|
| Input token 超限 | 拒绝提交或重新编译 ContextPack |
| Output token 超限 | 截止本次输出，要求合法结构化结果 |
| Tool calls 超限 | 拒绝新增工具调用 |
| Execution actions 超限 | 当前 Hop 结束为 `budget_exhausted` |
| 单工具超时 | 查询原 Job 状态 |
| Hop 总时长超限 | 停止新增动作并结算 |
| 修复轮数超限 | 熔断并升级 |
| 重复错误达到上限 | 触发 `circuit_breaker.tripped` |
| Spawn 深度超限 | 拒绝派生子任务 |

## 8.4 Session Rotation

Session Rotation 允许替换 ChatGPT 会话，但不得重置：

- WorkItem；
- Hop 历史；
- 修复轮数；
- 错误指纹计数；
- 工具调用预算；
- 执行动作预算；
- Capability 边界；
- publication fencing；
- FSM state_version。

新 Session 必须获取重新编译的 ContextPack。

---

# 9. Capability 与角色边界

## 9.1 角色定义

| 角色 | 职责 |
|---|---|
| `coordinator` | 规划、派发、等待、恢复、升级 |
| `implementer` | 修改代码、执行 Sandbox 测试 |
| `reviewer` | 独立审查、写入 Verdict |
| `merge_gate` | 独立确定性合并授权及执行 |

## 9.2 能力矩阵

| 能力 | Coordinator | Implementer | Reviewer | MergeGate |
|---|---:|---:|---:|---:|
| 创建 Hop | 是 | 否 | 否 | 否 |
| 派发子任务 | 是 | 否 | 否 | 否 |
| 修改源码 | 否 | 是 | 否 | 否 |
| 执行 Sandbox | 否 | 是 | 只读验证 | 否 |
| 请求 Review | 是 | 否 | 否 | 否 |
| 写 Review Verdict | 否 | 否 | 是 | 否 |
| 请求升级 | 是 | 是 | 是 | 是 |
| 授权 Merge | 否 | 否 | 否 | 是 |
| 执行 Merge | 否 | 否 | 否 | 是 |
| 写入 MERGED | 否 | 否 | 否 | 仅通过终态控制器 |
| 修改 Owner Ruling | 否 | 否 | 否 | 否 |

## 9.3 Spawn

| 角色 | 最大 Spawn 深度 |
|---|---:|
| Coordinator | 1 |
| Implementer | 0 |
| Reviewer | 0 |
| MergeGate | 0 |

任何 Spawn 必须满足：

`requested_depth <= max_spawn_depth`

且必须继承原 WorkItem 的权限上限，不得扩大权限。

## 9.4 Reviewer 隔离

Reviewer 必须满足：

1. 独立 Principal。
2. 独立 Session。
3. 独立 Capability。
4. 独立 ContextPack。
5. 只读取允许的审查材料。
6. 不读取 Implementer 原始会话。
7. 不读取未经验证的实施者自述。
8. Verdict 绑定 reviewed_head_sha。
9. PR head 变化后原 Verdict 失效。

---

# 10. Versioning 与兼容性

## 10.1 protocol_version

`protocol_version` 表示跨组件协议的主次版本。

当前版本：

`SO-MA-HOP/0.1`

规则：

- 同一协议版本的所有必需字段具有相同语义。
- 0.x 版本允许在明确的兼容性审查后调整接口。
- 未声明的字段不得被推断。
- 不支持的协议版本必须拒绝处理。
- 禁止静默降级到更低版本。

## 10.2 schema_version

`schema_version` 表示单个消息结构版本。

当前：

- Event：`1.0`
- ContextPack：`1.0`
- Decision：`1.0`

Schema 版本变化必须有明确迁移规则。

## 10.3 向后兼容

兼容性规则：

| 变更 | 是否兼容 |
|---|---|
| 增加可选字段 | 仅在新旧消费者明确协商后兼容 |
| 增加必需字段 | 不兼容 |
| 删除字段 | 不兼容 |
| 修改字段类型 | 不兼容 |
| 修改枚举语义 | 不兼容 |
| 增加 Action | 不兼容，必须升级支持能力 |
| 放宽权限 | 不兼容，必须重新授权 |
| 缩小权限 | 安全兼容，但必须重新签发 Capability |
| 修改 pack_hash 规范 | 不兼容 |
| 修改 TerminalPredicate | 不兼容 |

本规范的 JSON Schema 使用 `additionalProperties: false`。

因此，未知字段必须拒绝，而不是静默忽略。

## 10.4 SO/MA 双仓契约镜像

唯一协议身份为：

`SO-MA-HOP/0.1`

MA Canonical 文档：

`docs/integration/hop-protocol-v0.1.md`

SO 必须维护对应的契约镜像。

规则：

1. MA 不得独立改变协议语义。
2. SO 不得独立改变协议语义。
3. Driver 不得自行扩展动作枚举。
4. 任何协议变更必须有 Owner 批准的变更记录。
5. 两仓必须引用同一个协议版本。
6. 两仓必须记录对应 commit SHA。
7. 双仓兼容测试通过后才能启用新协议。
8. 任一仓库未升级时，生产环境不得宣称支持新版本。

协议镜像一致性定义：

`SO_PROTOCOL_VERSION = MA_PROTOCOL_VERSION = DRIVER_PROTOCOL_VERSION`

并且：

`SO_SCHEMA_HASH = MA_SCHEMA_HASH = DRIVER_SCHEMA_HASH`

其中 Schema Hash 必须基于同一规范化 Schema 集合计算。

---

# 11. 持久化、并发与恢复

## 11.1 持久化边界

以下对象必须持久化：

- Event Body；
- Delivery State；
- WorkItem State；
- Hop Identity；
- Hop Terminal Result；
- ContextPack；
- Decision；
- Decision Authorization Result；
- Tool Call Receipt；
- Execution Receipt；
- Lease；
- Fencing Token；
- Evidence Manifest；
- Terminal Evidence。

## 11.2 幂等持久化

同一逻辑请求必须满足：

`Same request_id + Same payload_digest -> Same receipt`

`Same request_id + Different payload_digest -> IDEMPOTENCY_CONFLICT`

请求幂等与内容去重必须分离。

`content_hash` 可以用于内容完整性验证或可选内容去重，但不得替代 request_id。

## 11.3 状态更新

状态更新必须使用：

- 预期 state_version；
- 原子 compare-and-set；
- 持久化回执；
- 可追溯 causation_id。

如果 state_version 不匹配：

`REJECT(StateVersionConflict)`

不得通过覆盖旧状态来解决冲突。

## 11.4 Coordinator 重启

Coordinator 重启后必须：

1. 查询未完成 WorkItem。
2. 查询活动 Hop。
3. 检查租约有效性。
4. 检查未消费 Event。
5. 检查未确认 Job。
6. 检查 execution.unknown。
7. 检查 fencing token。
8. 重新编译 ContextPack。
9. 使用新的 Hop 恢复执行。

禁止从进程内存推断未持久化状态。

---

# 12. 安全与失败处理

## 12.1 Fail-Closed

任何无法确认的身份、权限、状态、证据或执行结果，都必须拒绝相应的写操作。

## 12.2 错误处理原则

| 错误类别 | 行为 |
|---|---|
| Schema 错误 | 拒绝 |
| 身份无效 | 拒绝并审计 |
| Capability 无效 | 拒绝并审计 |
| State Version 冲突 | 重新读取状态 |
| Anchor 不匹配 | 重新验证证据 |
| 幂等冲突 | 拒绝，不覆盖 |
| 可恢复投递错误 | 有界重试 |
| 永久投递错误 | dead |
| 执行结果未知 | 查询原执行，不盲目重试 |
| Budget 超限 | 关闭 Hop |
| fencing 失效 | 拒绝发布 |
| Reviewer SHA 不匹配 | Verdict 失效 |
| Merge 条件不满足 | 拒绝合并 |
| 终态证据不足 | 拒绝终态写入 |

## 12.3 熔断规则

以下情况触发熔断：

- `fix_round >= 3`
- `error_fingerprint_count >= 2`
- 未解决的 execution.unknown 超过恢复期限；
- fencing 冲突持续发生；
- 无法恢复的身份或权限异常；
- 同一 WorkItem 出现不一致的权威事实。

熔断后：

1. 停止新的写操作。
2. 保留当前证据。
3. 释放或撤销可安全释放的租约。
4. 持久化熔断原因。
5. 产生 `circuit_breaker.tripped`。
6. 通过 FSM Controller 决定恢复或升级。

---

# 13. 一致性检查清单

以下断言是所有 Driver、MA、SO 实现必须满足的规范验收条件。

`PASS` 表示对应自动化测试或可审计事实已证明断言成立。

| ID | 必须为真的断言 | 验证方式 |
|---|---|---|
| HOP-001 | 每个 Hop 具有唯一 hop_id | 唯一约束测试 |
| HOP-002 | 每个 Hop 只属于一个 WorkItem | 外键/作用域测试 |
| HOP-003 | 每个 Hop 只有一个有效 Principal | 身份测试 |
| HOP-004 | 每个 Hop 只有一个 ContextPack | 唯一约束测试 |
| HOP-005 | 每个 Hop 只有一个终结结果 | 状态机测试 |
| EVT-001 | 未知 event_type 被拒绝 | Schema 测试 |
| EVT-002 | Event Body 持久化后不可变 | 更新拒绝测试 |
| EVT-003 | Event 重复投递不重复产生业务副作用 | 幂等测试 |
| EVT-004 | consumed 不可回退 | 状态转移测试 |
| EVT-005 | dead 不可直接恢复为 consumed | 状态转移测试 |
| EVT-006 | 不同 payload_digest 复用 request_id 被拒绝 | 幂等冲突测试 |
| EVT-007 | execution.unknown 不会触发盲目重放 | 故障注入 |
| EVT-008 | 消费确认晚于业务结果持久化 | 崩溃恢复测试 |
| CTX-001 | ContextPack 包含全部必需字段 | Schema 测试 |
| CTX-002 | ContextPack 拒绝未知字段 | additionalProperties 测试 |
| CTX-003 | principal.role 与 role 一致 | 语义验证 |
| CTX-004 | Reviewer 不可读取 Implementer 原始会话 | 权限测试 |
| CTX-005 | ContextPack 不包含秘密凭证 | 敏感信息扫描 |
| CTX-006 | pack_hash 可确定性复算 | Golden Test |
| CTX-007 | 任一参与字段改变都会导致 hash 改变 | Hash 测试 |
| CTX-008 | 过期 ContextPack 不可执行写操作 | 有效期测试 |
| CTX-009 | state_version 变化后旧 ContextPack 失效 | 并发测试 |
| DEC-001 | Decision 必须绑定 pack_hash | Schema/语义测试 |
| DEC-002 | Decision 必须绑定 expected_state_version | Schema 测试 |
| DEC-003 | 未知 Action 被拒绝 | Enum 测试 |
| DEC-004 | 未知 Decision 字段被拒绝 | Schema 测试 |
| DEC-005 | 角色越权动作被拒绝 | Capability 测试 |
| DEC-006 | AI Decision 不直接改变权威状态 | 架构测试 |
| DEC-007 | Reviewer Verdict 绑定 reviewed_head_sha | Review 测试 |
| DEC-008 | Implementer 不能提交 Reviewer Verdict | 权限测试 |
| HLC-001 | Hop 必须经过七个生命周期阶段 | FSM 测试 |
| HLC-002 | Hop 终结结果只能写入一次 | 原子状态测试 |
| HLC-003 | Hop 关闭时预算已结算 | 终结测试 |
| HLC-004 | Hop 关闭时租约已释放或合法转移 | 租约测试 |
| HLC-005 | execution.unknown 不得被标记为成功 | 故障注入 |
| FNC-001 | fencing token 单调递增 | Broker 测试 |
| FNC-002 | 旧 fencing token 的发布请求被拒绝 | 并发测试 |
| FNC-003 | 同一 WorkItem 不存在两个有效执行租约 | 并发测试 |
| FNC-004 | 租约过期不被当作执行已停止 | 故障注入 |
| BUD-001 | 输入 token 由实际 usage 核验 | 调用记录验证 |
| BUD-002 | 工具调用在执行前扣减预算 | 原子计数测试 |
| BUD-003 | 超预算动作被拒绝 | 边界测试 |
| BUD-004 | Session Rotation 不重置 WorkItem 预算 | 恢复测试 |
| TER-001 | MERGED 必须有 GitHub merged=true | GitHub API 测试 |
| TER-002 | MERGED 必须有 merge_commit_sha | GitHub API 测试 |
| TER-003 | MERGED 必须有匹配 SHA 的 CI 证据 | SHA 一致性测试 |
| TER-004 | MERGED 必须有有效 Reviewer APPROVE | Review 验证 |
| TER-005 | Reviewer APPROVE 不直接授权 Merge | 权限测试 |
| TER-006 | PR closed 不等于 MERGED | 负向测试 |
| TER-007 | ESCALATED 必须有持久化升级证据 | FSM 测试 |
| TER-008 | ABANDONED 必须有授权证据 | 授权测试 |
| TER-009 | WorkItem 最终状态互斥且不可逆 | 状态机测试 |
| VER-001 | SO、MA、Driver 协议版本一致 | 契约测试 |
| VER-002 | SO、MA、Driver Schema Hash 一致 | Golden Test |
| VER-003 | 不支持的版本被拒绝 | 兼容性测试 |
| VER-004 | 不允许静默降级 | 集成测试 |
| REC-001 | Coordinator 重启后可恢复 WorkItem | 故障恢复测试 |
| REC-002 | Coordinator 重启后可识别未完成 Job | Job 查询测试 |
| REC-003 | 重启后不重复执行未知副作用 | 幂等恢复测试 |
| REC-004 | 所有终态均可追溯到 Evidence | 审计完整性测试 |

### 13.1 验收门槛

协议一致性验收必须满足：

`PassedAssertions = TotalRequiredAssertions`

并且：

`CriticalSecurityAssertions = PASS`

不得通过删除失败测试、跳过未完成断言或降低测试要求来获得 PASS。

对于无法自动测试的外部事实，必须提供 GitHub SHA、CI Run ID、执行回执或其他可审计 Evidence。

---

# 14. Appendix A：Event JSON Schema

以下 Schema 使用 JSON Schema Draft 2020-12。

顶层及嵌套对象均使用 `additionalProperties: false`。

Event Body 与 Delivery Metadata 分离。

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://schemas.oachom0831.xyz/so-ma-hop/0.1/event.schema.json",
  "title": "SO-MA-HOP Event",
  "type": "object",
  "additionalProperties": false,
  "required": [
    "protocol_version",
    "event_id",
    "event_type",
    "schema_version",
    "work_item_id",
    "source",
    "occurred_at",
    "idempotency_key",
    "correlation_id",
    "causation_id",
    "payload",
    "evidence_refs",
    "signature"
  ],
  "properties": {
    "protocol_version": {
      "const": "0.1"
    },
    "event_id": {
      "type": "string",
      "format": "uuid"
    },
    "event_type": {
      "enum": [
        "issue.opened",
        "issue.updated",
        "work_item.created",
        "hop.dispatched",
        "execution.completed",
        "execution.failed",
        "execution.unknown",
        "pull_request.opened",
        "pull_request.updated",
        "check_suite.completed",
        "review.requested",
        "review.completed",
        "merge.requested",
        "merge.authorized",
        "pull_request.merged",
        "work_item.escalated",
        "work_item.abandoned",
        "work_item.finished",
        "event.delivery.failed",
        "publication.lease.expired",
        "circuit_breaker.tripped"
      ]
    },
    "schema_version": {
      "const": "1.0"
    },
    "work_item_id": {
      "type": "string",
      "minLength": 1
    },
    "source": {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "component",
        "principal_id",
        "role",
        "instance_id"
      ],
      "properties": {
        "component": {
          "enum": [
            "github",
            "so_mcp",
            "ai_memory_adapter",
            "sandbox",
            "coordinator",
            "reviewer",
            "merge_gate",
            "system"
          ]
        },
        "principal_id": {
          "type": "string",
          "minLength": 1
        },
        "role": {
          "enum": [
            "coordinator",
            "implementer",
            "reviewer",
            "merge_gate",
            "system",
            "external"
          ]
        },
        "instance_id": {
          "type": "string",
          "minLength": 1
        }
      }
    },
    "occurred_at": {
      "type": "string",
      "format": "date-time"
    },
    "idempotency_key": {
      "type": "string",
      "minLength": 1
    },
    "correlation_id": {
      "type": "string",
      "minLength": 1
    },
    "causation_id": {
      "type": [
        "string",
        "null"
      ]
    },
    "payload": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "repo": {
          "type": "string"
        },
        "issue_number": {
          "type": "integer",
          "minimum": 1
        },
        "issue_url": {
          "type": "string",
          "format": "uri"
        },
        "revision": {
          "type": "string"
        },
        "hop_id": {
          "type": "string"
        },
        "target_role": {
          "enum": [
            "coordinator",
            "implementer",
            "reviewer"
          ]
        },
        "execution_id": {
          "type": "string"
        },
        "request_id": {
          "type": "string"
        },
        "base_sha": {
          "type": "string"
        },
        "head_sha": {
          "type": "string"
        },
        "pr_number": {
          "type": "integer",
          "minimum": 1
        },
        "check_run_id": {
          "type": "string"
        },
        "conclusion": {
          "enum": [
            "success",
            "failure",
            "cancelled",
            "neutral",
            "skipped",
            "timed_out",
            "action_required"
          ]
        },
        "reviewed_head_sha": {
          "type": "string"
        },
        "verdict": {
          "enum": [
            "approve",
            "request_changes",
            "reject"
          ]
        },
        "merge_commit_sha": {
          "type": "string"
        },
        "authorization_id": {
          "type": "string"
        },
        "terminal_state": {
          "enum": [
            "MERGED",
            "ESCALATED",
            "ABANDONED"
          ]
        },
        "terminal_evidence": {
          "type": "array",
          "items": {
            "type": "string"
          }
        },
        "reason_code": {
          "type": "string"
        },
        "fingerprint": {
          "type": "string"
        },
        "lease_id": {
          "type": "string"
        },
        "fencing_token": {
          "type": "integer",
          "minimum": 1
        },
        "retry_count": {
          "type": "integer",
          "minimum": 0
        },
        "error_code": {
          "type": "string"
        },
        "evidence_refs": {
          "type": "array",
          "items": {
            "type": "string"
          }
        },
        "state_version": {
          "type": "integer",
          "minimum": 0
        }
      }
    },
    "evidence_refs": {
      "type": "array",
      "items": {
        "type": "string",
        "minLength": 1
      },
      "uniqueItems": true
    },
    "signature": {
      "type": [
        "string",
        "null"
      ]
    }
  },
  "allOf": [
    {
      "if": {
        "properties": {
          "event_type": {
            "const": "issue.opened"
          }
        }
      },
      "then": {
        "properties": {
          "payload": {
            "required": [
              "repo",
              "issue_number",
              "issue_url"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "event_type": {
            "const": "work_item.created"
          }
        }
      },
      "then": {
        "properties": {
          "payload": {
            "required": [
              "repo",
              "issue_number"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "event_type": {
            "const": "hop.dispatched"
          }
        }
      },
      "then": {
        "properties": {
          "payload": {
            "required": [
              "hop_id",
              "target_role"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "event_type": {
            "const": "execution.completed"
          }
        }
      },
      "then": {
        "properties": {
          "payload": {
            "required": [
              "execution_id",
              "base_sha",
              "head_sha"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "event_type": {
            "const": "execution.unknown"
          }
        }
      },
      "then": {
        "properties": {
          "payload": {
            "required": [
              "execution_id",
              "request_id"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "event_type": {
            "const": "pull_request.opened"
          }
        }
      },
      "then": {
        "properties": {
          "payload": {
            "required": [
              "repo",
              "pr_number",
              "head_sha"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "event_type": {
            "const": "check_suite.completed"
          }
        }
      },
      "then": {
        "properties": {
          "payload": {
            "required": [
              "check_run_id",
              "head_sha",
              "conclusion"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "event_type": {
            "const": "review.completed"
          }
        }
      },
      "then": {
        "properties": {
          "payload": {
            "required": [
              "reviewed_head_sha",
              "verdict"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "event_type": {
            "const": "pull_request.merged"
          }
        }
      },
      "then": {
        "properties": {
          "payload": {
            "required": [
              "repo",
              "pr_number",
              "merge_commit_sha"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "event_type": {
            "const": "publication.lease.expired"
          }
        }
      },
      "then": {
        "properties": {
          "payload": {
            "required": [
              "lease_id",
              "fencing_token"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "event_type": {
            "const": "circuit_breaker.tripped"
          }
        }
      },
      "then": {
        "properties": {
          "payload": {
            "required": [
              "fingerprint",
              "reason_code"
            ]
          }
        }
      }
    }
  ]
}
```

---

# 15. Appendix B：ContextPack JSON Schema

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://schemas.oachom0831.xyz/so-ma-hop/0.1/context-pack.schema.json",
  "title": "SO-MA-HOP ContextPack",
  "type": "object",
  "additionalProperties": false,
  "required": [
    "protocol_version",
    "hop_id",
    "work_item_id",
    "event_ref",
    "role",
    "principal",
    "capability_ref",
    "state_snapshot",
    "budget",
    "task",
    "constraints",
    "repository_anchor",
    "compiled_memory",
    "allowed_actions",
    "forbidden_actions",
    "previous_hop_summary",
    "evidence_manifest",
    "expires_at",
    "pack_hash"
  ],
  "properties": {
    "protocol_version": {
      "const": "0.1"
    },
    "hop_id": {
      "type": "string",
      "minLength": 1
    },
    "work_item_id": {
      "type": "string",
      "minLength": 1
    },
    "event_ref": {
      "type": "string",
      "minLength": 1
    },
    "role": {
      "enum": [
        "coordinator",
        "implementer",
        "reviewer",
        "merge_gate"
      ]
    },
    "principal": {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "principal_id",
        "role",
        "issuer"
      ],
      "properties": {
        "principal_id": {
          "type": "string",
          "minLength": 1
        },
        "role": {
          "enum": [
            "coordinator",
            "implementer",
            "reviewer",
            "merge_gate"
          ]
        },
        "issuer": {
          "type": "string",
          "minLength": 1
        }
      }
    },
    "capability_ref": {
      "type": "string",
      "minLength": 1
    },
    "state_snapshot": {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "state",
        "state_version",
        "fix_round",
        "error_fingerprint_count",
        "circuit_breaker_state",
        "active_lease_id",
        "fencing_token"
      ],
      "properties": {
        "state": {
          "enum": [
            "open",
            "planned",
            "implementing",
            "reviewing",
            "awaiting_merge",
            "merged",
            "escalated",
            "abandoned"
          ]
        },
        "state_version": {
          "type": "integer",
          "minimum": 0
        },
        "fix_round": {
          "type": "integer",
          "minimum": 0,
          "maximum": 3
        },
        "error_fingerprint_count": {
          "type": "integer",
          "minimum": 0
        },
        "circuit_breaker_state": {
          "enum": [
            "closed",
            "open",
            "half_open"
          ]
        },
        "active_lease_id": {
          "type": [
            "string",
            "null"
          ]
        },
        "fencing_token": {
          "type": [
            "integer",
            "null"
          ],
          "minimum": 1
        }
      }
    },
    "budget": {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "max_input_tokens",
        "max_output_tokens",
        "max_tool_calls",
        "max_execution_actions",
        "max_tool_timeout_seconds",
        "max_duration_seconds",
        "input_tokens_used",
        "output_tokens_used",
        "tool_calls_used",
        "execution_actions_used",
        "started_at",
        "deadline_at"
      ],
      "properties": {
        "max_input_tokens": {
          "type": "integer",
          "minimum": 1
        },
        "max_output_tokens": {
          "type": "integer",
          "minimum": 1
        },
        "max_tool_calls": {
          "type": "integer",
          "minimum": 1
        },
        "max_execution_actions": {
          "type": "integer",
          "minimum": 1
        },
        "max_tool_timeout_seconds": {
          "type": "integer",
          "minimum": 1
        },
        "max_duration_seconds": {
          "type": "integer",
          "minimum": 1
        },
        "input_tokens_used": {
          "type": "integer",
          "minimum": 0
        },
        "output_tokens_used": {
          "type": "integer",
          "minimum": 0
        },
        "tool_calls_used": {
          "type": "integer",
          "minimum": 0
        },
        "execution_actions_used": {
          "type": "integer",
          "minimum": 0
        },
        "started_at": {
          "type": "string",
          "format": "date-time"
        },
        "deadline_at": {
          "type": "string",
          "format": "date-time"
        }
      }
    },
    "task": {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "objective",
        "acceptance_criteria",
        "scope",
        "out_of_scope"
      ],
      "properties": {
        "objective": {
          "type": "string",
          "minLength": 1
        },
        "acceptance_criteria": {
          "type": "array",
          "minItems": 1,
          "items": {
            "type": "string",
            "minLength": 1
          }
        },
        "scope": {
          "type": "array",
          "items": {
            "type": "string"
          },
          "uniqueItems": true
        },
        "out_of_scope": {
          "type": "array",
          "items": {
            "type": "string"
          },
          "uniqueItems": true
        }
      }
    },
    "constraints": {
      "type": "array",
      "items": {
        "type": "string",
        "minLength": 1
      },
      "uniqueItems": true
    },
    "repository_anchor": {
      "type": [
        "object",
        "null"
      ],
      "additionalProperties": false,
      "required": [
        "repo",
        "base_sha",
        "head_sha",
        "pr_number",
        "ci_state",
        "anchor_id"
      ],
      "properties": {
        "repo": {
          "type": "string",
          "minLength": 1
        },
        "base_sha": {
          "type": "string",
          "pattern": "^[0-9a-fA-F]{40,64}$"
        },
        "head_sha": {
          "type": [
            "string",
            "null"
          ],
          "pattern": "^[0-9a-fA-F]{40,64}$"
        },
        "pr_number": {
          "type": [
            "integer",
            "null"
          ],
          "minimum": 1
        },
        "ci_state": {
          "enum": [
            "unknown",
            "pending",
            "success",
            "failure",
            "cancelled"
          ]
        },
        "anchor_id": {
          "type": "string",
          "minLength": 1
        }
      }
    },
    "compiled_memory": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": [
          "record_id",
          "record_type",
          "priority",
          "content",
          "anchor_id"
        ],
        "properties": {
          "record_id": {
            "type": "string",
            "minLength": 1
          },
          "record_type": {
            "type": "string",
            "minLength": 1
          },
          "priority": {
            "type": "integer",
            "minimum": 0
          },
          "content": {
            "type": "string"
          },
          "anchor_id": {
            "type": [
              "string",
              "null"
            ]
          }
        }
      }
    },
    "allowed_actions": {
      "type": "array",
      "uniqueItems": true,
      "items": {
        "enum": [
          "dispatch",
          "apply_patch_via_sandbox",
          "request_review",
          "verdict",
          "escalate",
          "stop",
          "record_progress",
          "wait_for_event",
          "request_replan"
        ]
      }
    },
    "forbidden_actions": {
      "type": "array",
      "uniqueItems": true,
      "items": {
        "enum": [
          "dispatch",
          "apply_patch_via_sandbox",
          "request_review",
          "verdict",
          "escalate",
          "stop",
          "record_progress",
          "wait_for_event",
          "request_replan"
        ]
      }
    },
    "previous_hop_summary": {
      "type": [
        "object",
        "null"
      ],
      "additionalProperties": false,
      "required": [
        "previous_hop_id",
        "terminal_result",
        "result_ref"
      ],
      "properties": {
        "previous_hop_id": {
          "type": "string",
          "minLength": 1
        },
        "terminal_result": {
          "enum": [
            "completed",
            "yielded",
            "blocked",
            "failed",
            "budget_exhausted"
          ]
        },
        "result_ref": {
          "type": "string",
          "minLength": 1
        }
      }
    },
    "evidence_manifest": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": [
          "evidence_id",
          "evidence_type",
          "source",
          "uri",
          "sha256",
          "subject_sha"
        ],
        "properties": {
          "evidence_id": {
            "type": "string",
            "minLength": 1
          },
          "evidence_type": {
            "enum": [
              "github_issue",
              "github_pull_request",
              "github_commit",
              "ci_check",
              "sandbox_execution",
              "review",
              "merge",
              "so_receipt",
              "ma_record"
            ]
          },
          "source": {
            "type": "string",
            "minLength": 1
          },
          "uri": {
            "type": "string",
            "format": "uri"
          },
          "sha256": {
            "type": [
              "string",
              "null"
            ],
            "pattern": "^[0-9a-f]{64}$"
          },
          "subject_sha": {
            "type": [
              "string",
              "null"
            ],
            "pattern": "^[0-9a-fA-F]{40,64}$"
          }
        }
      }
    },
    "expires_at": {
      "type": "string",
      "format": "date-time"
    },
    "pack_hash": {
      "type": "string",
      "pattern": "^sha256:[0-9a-f]{64}$"
    }
  }
}
```

---

# 16. Appendix C：Decision JSON Schema

Decision Schema 使用 `if/then` 约束 Action 参数。

`parameters` 的全部字段均在 Schema 中封闭定义。

未声明字段必须拒绝。

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://schemas.oachom0831.xyz/so-ma-hop/0.1/decision.schema.json",
  "title": "SO-MA-HOP Decision",
  "type": "object",
  "additionalProperties": false,
  "required": [
    "protocol_version",
    "decision_id",
    "hop_id",
    "work_item_id",
    "pack_hash",
    "action",
    "rationale",
    "input_refs",
    "expected_state_version",
    "budget_reservation",
    "parameters",
    "requested_at"
  ],
  "properties": {
    "protocol_version": {
      "const": "0.1"
    },
    "decision_id": {
      "type": "string",
      "minLength": 1
    },
    "hop_id": {
      "type": "string",
      "minLength": 1
    },
    "work_item_id": {
      "type": "string",
      "minLength": 1
    },
    "pack_hash": {
      "type": "string",
      "pattern": "^sha256:[0-9a-f]{64}$"
    },
    "action": {
      "enum": [
        "dispatch",
        "apply_patch_via_sandbox",
        "request_review",
        "verdict",
        "escalate",
        "stop",
        "record_progress",
        "wait_for_event",
        "request_replan"
      ]
    },
    "rationale": {
      "type": "string",
      "minLength": 1,
      "maxLength": 4000
    },
    "input_refs": {
      "type": "array",
      "items": {
        "type": "string",
        "minLength": 1
      },
      "uniqueItems": true
    },
    "expected_state_version": {
      "type": "integer",
      "minimum": 0
    },
    "budget_reservation": {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "input_tokens",
        "output_tokens",
        "tool_calls",
        "execution_actions"
      ],
      "properties": {
        "input_tokens": {
          "type": "integer",
          "minimum": 0
        },
        "output_tokens": {
          "type": "integer",
          "minimum": 0
        },
        "tool_calls": {
          "type": "integer",
          "minimum": 0
        },
        "execution_actions": {
          "type": "integer",
          "minimum": 0
        }
      }
    },
    "parameters": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "target_role": {
          "enum": [
            "coordinator",
            "implementer",
            "reviewer"
          ]
        },
        "task_ref": {
          "type": "string"
        },
        "context_policy": {
          "type": "string"
        },
        "repo": {
          "type": "string"
        },
        "base_sha": {
          "type": "string",
          "pattern": "^[0-9a-fA-F]{40,64}$"
        },
        "patch_ref": {
          "type": "string"
        },
        "test_plan": {
          "type": "array",
          "items": {
            "type": "string"
          },
          "minItems": 1
        },
        "lease_ref": {
          "type": "string"
        },
        "pr_number": {
          "type": "integer",
          "minimum": 1
        },
        "head_sha": {
          "type": "string",
          "pattern": "^[0-9a-fA-F]{40,64}$"
        },
        "reviewer_role": {
          "const": "reviewer"
        },
        "review_scope": {
          "type": "array",
          "items": {
            "type": "string"
          },
          "minItems": 1
        },
        "verdict": {
          "enum": [
            "approve",
            "request_changes",
            "reject"
          ]
        },
        "reviewed_head_sha": {
          "type": "string",
          "pattern": "^[0-9a-fA-F]{40,64}$"
        },
        "evidence_refs": {
          "type": "array",
          "items": {
            "type": "string"
          },
          "minItems": 1
        },
        "findings": {
          "type": "array",
          "items": {
            "type": "string"
          }
        },
        "reason_code": {
          "type": "string"
        },
        "required_authority": {
          "type": "string"
        },
        "terminal_reason": {
          "type": "string"
        },
        "terminal_evidence_refs": {
          "type": "array",
          "items": {
            "type": "string"
          }
        },
        "state_delta": {
          "type": "object",
          "additionalProperties": false,
          "properties": {
            "progress_ref": {
              "type": "string"
            },
            "phase_note": {
              "type": "string"
            }
          }
        },
        "event_filter": {
          "type": "object",
          "additionalProperties": false,
          "required": [
            "event_types",
            "correlation_id"
          ],
          "properties": {
            "event_types": {
              "type": "array",
              "items": {
                "enum": [
                  "issue.updated",
                  "execution.completed",
                  "execution.failed",
                  "execution.unknown",
                  "pull_request.updated",
                  "check_suite.completed",
                  "review.completed",
                  "publication.lease.expired"
                ]
              },
              "minItems": 1
            },
            "correlation_id": {
              "type": "string"
            }
          }
        },
        "deadline_at": {
          "type": "string",
          "format": "date-time"
        },
        "blocker_refs": {
          "type": "array",
          "items": {
            "type": "string"
          },
          "minItems": 1
        },
        "proposed_scope": {
          "type": "array",
          "items": {
            "type": "string"
          }
        }
      }
    },
    "requested_at": {
      "type": "string",
      "format": "date-time"
    }
  },
  "allOf": [
    {
      "if": {
        "properties": {
          "action": {
            "const": "dispatch"
          }
        }
      },
      "then": {
        "properties": {
          "parameters": {
            "required": [
              "target_role",
              "task_ref",
              "context_policy"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "action": {
            "const": "apply_patch_via_sandbox"
          }
        }
      },
      "then": {
        "properties": {
          "parameters": {
            "required": [
              "repo",
              "base_sha",
              "patch_ref",
              "test_plan",
              "lease_ref"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "action": {
            "const": "request_review"
          }
        }
      },
      "then": {
        "properties": {
          "parameters": {
            "required": [
              "pr_number",
              "head_sha",
              "reviewer_role",
              "review_scope"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "action": {
            "const": "verdict"
          }
        }
      },
      "then": {
        "properties": {
          "parameters": {
            "required": [
              "verdict",
              "reviewed_head_sha",
              "evidence_refs",
              "findings"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "action": {
            "const": "escalate"
          }
        }
      },
      "then": {
        "properties": {
          "parameters": {
            "required": [
              "reason_code",
              "evidence_refs",
              "required_authority"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "action": {
            "const": "stop"
          }
        }
      },
      "then": {
        "properties": {
          "parameters": {
            "required": [
              "terminal_reason",
              "terminal_evidence_refs"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "action": {
            "const": "record_progress"
          }
        }
      },
      "then": {
        "properties": {
          "parameters": {
            "required": [
              "state_delta",
              "evidence_refs"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "action": {
            "const": "wait_for_event"
          }
        }
      },
      "then": {
        "properties": {
          "parameters": {
            "required": [
              "event_filter",
              "deadline_at"
            ]
          }
        }
      }
    },
    {
      "if": {
        "properties": {
          "action": {
            "const": "request_replan"
          }
        }
      },
      "then": {
        "properties": {
          "parameters": {
            "required": [
              "blocker_refs",
              "proposed_scope"
            ]
          }
        }
      }
    }
  ]
}
```

---

# 17. Protocol Freeze Criteria

本规范进入正式冻结状态前，必须满足：

1. Event、ContextPack、Decision Schema 均通过 JSON Schema Draft 2020-12 校验。
2. 三份 Schema 的字段与正文一致。
3. 所有嵌套对象均拒绝未知字段。
4. 所有枚举均闭合。
5. 所有 Action 均有权限、预算、执行者和结果事件定义。
6. `execution.unknown` 有明确恢复路径。
7. ContextPack hash 有可复现 Golden Test。
8. Hop 生命周期有完整状态转移测试。
9. TerminalPredicate 有正向与反向测试。
10. Publication fencing 有并发故障注入测试。
11. SO 与 MA 的契约镜像一致。
12. 所有关键一致性检查断言均有可追溯验收结果。

**本规范冻结后，Driver、MA 和 so-mcp 必须以本规范为唯一协议靶子。**

任何实现偏差必须通过正式协议变更解决，不得通过 Prompt 约定、私有字段、隐式兼容或单方实现扩展来绕过。

---

**End of SO-MA-HOP/0.1 Specification**
