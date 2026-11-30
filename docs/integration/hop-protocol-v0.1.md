# SO-MA-HOP/0.1
## ChatGPT Self-Convergent Development — Hop Protocol Specification

- **Protocol ID:** `SO-MA-HOP`
- **Protocol Version:** `0.1`
- **Status:** `NORMATIVE — REVISED AFTER INDEPENDENT REVIEW`
- **Document Type:** Cross-Repository Integration Contract
- **Canonical Location:** `ai-memory-adapter/docs/integration/hop-protocol-v0.1.md`
- **Consumers:** ChatGPT Driver / ai-memory-adapter / chatgpt-session-ops / Sandbox Broker
- **First MVP:** `oahcom/ai-memory-adapter` Issue #35
- **Canonical Contract Authority:** `oahcom/ai-memory-adapter` PR #51
- **Compatibility Increment:** MA PR #46
- **Authority:** Owner-approved architecture decisions
- **Language:** 中文规范正文；字段名、事件名、枚举值和 Schema 关键字使用英文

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
17. Protocol Freeze Criteria

---

# 1. 规范范围与规范性用语

## 1.1 规范目标

本规范定义 ChatGPT 自循环工程开发系统中单次执行单元（Hop）的完整跨组件协议。

本规范统一约束：

- Event 的产生、接受、投递、消费、重试和死信处理。
- 角色受限的 ContextPack 编译、哈希和传递。
- ChatGPT Decision 的结构、参数、授权和确定性执行。
- Sandbox 执行请求、执行回执和结果恢复。
- 单次 Hop 的生命周期、状态转移和终结条件。
- WorkItem 的最终状态、终态证据和唯一写入权。
- Token、工具调用、执行动作、时间和修复轮数预算。
- Capability、Grant、Revoke 和 Principal 隔离。
- Lease、fencing token、幂等和并发安全。
- SO、MA、Driver、Sandbox Broker 和外部事实源之间的兼容性。

本规范是跨仓库协议，不是任一组件的内部实现设计。

本规范不规定 ChatGPT 模型内部推理算法。

本规范不允许实现方通过 Prompt、自然语言约定、私有字段或未登记的 Event Type 改变协议语义。

## 1.2 规范性用语

本规范中的关键词具有以下含义：

| 关键词 | 含义 |
|---|---|
| MUST | 强制要求 |
| MUST NOT | 绝对禁止 |
| REQUIRED | 必需 |
| SHOULD | 除非有明确、可审计理由，否则必须遵守 |
| SHOULD NOT | 除非有明确、可审计理由，否则禁止 |
| MAY | 可选 |

违反 `MUST` 或 `MUST NOT` 的实现不符合 `SO-MA-HOP/0.1`。

所有安全、身份、权限、幂等、哈希和终态规则均按 `MUST` 解释。

如果正文、Schema、Action Registry 或 Event Registry 出现冲突，接收方必须拒绝相关消息，不得自行选择较宽松的解释。

协议冲突必须通过同一协议版本的正式修订解决。

## 1.3 信任模型

系统包含以下相互独立的职责：

| 组件 | 权威职责 | 不具有的权力 |
|---|---|---|
| ChatGPT Driver | 组织模型输入、接收 Decision、提交提议 | 不得直接写权威状态 |
| `so-mcp` | Session、Job、Event、WorkItem、Capability 和确定性工具执行 | 不得替代 Owner 授权 |
| `ai-memory-adapter`（MA） | Typed Memory、ContextPack 编译、持久回执、证据引用 | 不得伪造外部事实 |
| Sandbox Broker | 隔离工作树、应用 Patch、执行 Test Plan、产生执行回执 | 不得自行 Merge 或绕过 fencing |
| GitHub | 仓库、Commit、PR、Review、Branch Protection 和 Merge 权威事实 | 不负责解释 AI Decision |
| CI Provider | 对指定 Commit 执行的检查结果 | 不得把其他 SHA 的结果映射到当前 SHA |
| Execution Recovery Controller | 恢复未知执行、查询原始请求、持久化恢复结果 | 不得创建新的逻辑执行请求来掩盖未知结果 |
| Hop Controller | Hop FSM、Budget、Action Result 和 Hop 关闭 | 不得直接决定 WorkItem 终态 |
| FSM Terminal Controller | WorkItem 终态的唯一写入者 | 不得绕过 TerminalPredicate |
| Merge Gate | 独立合并资格验证、Merge Authorization 和合并执行 | 不得直接写 WorkItem 终态 |
| Owner Authority | 授予初始权限、批准授权范围和策略 | 不得由 Coordinator 代替 |

Merge Gate 是独立的确定性控制主体，不属于 ChatGPT 决策权限范围。

FSM Terminal Controller 是唯一能够写入 WorkItem 终态的主体。

GitHub、CI、SO 和 Sandbox 的事实必须通过可验证的证据引用进入协议。

## 1.4 核心总则

**AI 输出只是提议，不是事实，不是授权，也不是状态转移。**

任何 ChatGPT 输出，包括：

- Decision；
- Verdict；
- 测试通过声明；
- 任务完成声明；
- 合并成功声明；
- 权限需求声明；
- 执行成功声明；
- 预算使用声明；
- 终态声明；

均不得直接改变权威状态。

只有经过 Schema 验证、身份验证、权限验证、状态版本验证、幂等验证、确定性执行并获得可追溯证据的结果，才可以改变系统状态。

模型输出的字段即使在 Schema 中合法，也不因此成为可信事实。

Schema 验证只证明结构符合约定，不证明数据真实、授权有效或执行成功。

## 1.5 协议边界

本规范定义跨组件可观察行为。

本规范不要求 SO、MA 和 Sandbox 使用相同的编程语言、数据库、消息队列或部署形态。

独立实现方必须在相同有效输入、相同权威事实和相同持久化状态下产生相同的协议结果。

任何实现差异不得改变：

- 消息是否有效；
- Decision 是否可执行；
- Patch 是否允许应用；
- 执行结果是否确定；
- Hop 是否可以关闭；
- WorkItem 是否满足终态；
- Principal 是否有权读取或写入资源。

## 1.6 协议执行优先级

接收方按以下顺序验证消息：

1. 字节流和 JSON 语法有效性。
2. JSON Schema Draft 2020-12 验证。
3. `protocol_version` 和 `schema_version` 验证。
4. 消息身份和签名验证。
5. WorkItem、Hop 和 State Version 绑定验证。
6. ContextPack 和 Evidence 绑定验证。
7. Capability、Grant 和 Revoke 验证。
8. Budget Reservation 验证。
9. 幂等键和重复请求验证。
10. Action 或 Event 的业务语义验证。
11. 外部执行前置条件验证。
12. 执行、回执持久化和状态转移。

前一项失败时，不得继续执行后一项。

## 1.7 规范范围之外的行为

以下行为不属于本协议授权的执行：

- 直接执行模型输出中的任意 Shell 字符串。
- 将自然语言解释为隐式 Action。
- 将未知字段解释为兼容扩展。
- 将未经验证的 URI 当作可信 Patch 内容。
- 将 Event 投递成功视为外部动作成功。
- 将 Sandbox 进程退出视为 GitHub 发布成功。
- 将 Reviewer 的自然语言意见视为 Merge Authorization。
- 将 Coordinator 的 Grant 请求视为 Owner 授权。
- 将租约超时视为原执行进程已停止。
- 将 `execution.unknown` 转换为新的 `request_id` 后直接重试。
- 将未绑定 SHA 的 CI 或 Review 记录用于终态判断。

---

# 2. 术语与系统不变量

## 2.1 术语

| 术语 | 定义 |
|---|---|
| WorkItem | 具有唯一 ID、目标、验收条件和生命周期的工程任务 |
| Hop | 由一个事件或恢复动作唤醒，具有唯一身份、固定输入快照、角色权限和预算的执行单元 |
| Event | 表示系统事实、执行请求或状态通知的持久化消息 |
| ContextPack | 为一个 Hop 和一个 Principal 编译的不可变、角色受限输入快照 |
| Decision | ChatGPT 对当前 Hop 提出的结构化动作提议 |
| Action | Decision 中请求执行的封闭枚举操作 |
| Action Result | 确定性执行器对 Action 返回的结构化结果 |
| TerminalPredicate | 由权威事实和证据构成、可由机器求值的 WorkItem 终态条件 |
| Fencing Token | 对资源写操作实施单调栅栏的整数令牌 |
| Lease | 对 WorkItem、Sandbox 执行或 Publication 资源的有限期限使用权 |
| Evidence | 可追溯到 GitHub、CI、Sandbox、SO 或 MA 的可验证记录 |
| ExactAnchor | 将 repo、PR、base SHA、head SHA、CI 和 Review 绑定到同一版本的证据锚点 |
| Principal | 经服务端认证的执行主体 |
| Capability | 服务端签发、限定 Principal、Role、资源、操作和有效期的权限凭证 |
| Grant | Owner Authority 签发的有限权限授权记录 |
| Revoke | 使指定 Grant、Capability 或授权派生物失效的权威撤销记录 |
| Coordinator | 负责规划、派发、等待、恢复和升级的角色 |
| Implementer | 负责代码修改和 Sandbox 验证的角色 |
| Reviewer | 负责独立审查和产生 Review Verdict 的角色 |
| MergeGate | 负责确定性合并资格验证及合并执行的角色 |
| Driver | 驱动 ChatGPT 会话、接收输出、提交 Decision 和处理事件的控制组件 |
| Hop Controller | 负责 Hop 阶段、预算、Action 执行结果和 Hop 终结的确定性控制组件 |
| FSM Terminal Controller | WorkItem 终态的唯一写入主体 |
| Publication Broker | 负责发布 Lease、fencing token 和发布动作唯一性的组件 |
| Sandbox Broker | 负责解析 Patch、验证基线、执行测试和产生执行回执的组件 |
| Execution Recovery Controller | 对 `execution.unknown` 进行持久化恢复和到期升级的组件 |
| Delivery State | Event 的持久化投递状态 |
| Execution Receipt | Sandbox Broker 对特定 `request_id` 的不可变执行回执 |
| Recovery Record | 为未知执行保存原始请求、时间、查询记录和恢复状态的持久化记录 |
| Budget Reservation | 针对 Decision 预留资源的持久化预算记录 |
| JCS | RFC 8785 JSON Canonicalization Scheme |
| Request ID | 标识一个逻辑外部执行请求的稳定唯一标识 |
| Payload Digest | 对规范化请求内容计算的 SHA-256 摘要 |
| Terminal Writer | 唯一执行 WorkItem 终态 compare-and-set 的 FSM Terminal Controller |

## 2.2 身份不变量

以下条件 MUST 始终成立：

1. 每个 `work_item_id` 在其所属仓库命名空间内唯一。
2. 每个 `hop_id` 全局唯一。
3. 每个 Hop 只属于一个 WorkItem。
4. 每个 Hop 只绑定一个有效 Principal。
5. 每个 Hop 只接受一个有效 ContextPack。
6. 每个 Decision 必须绑定一个 `hop_id`。
7. 每个 Decision 必须绑定一个 `work_item_id`。
8. 每个 Decision 必须绑定唯一 `decision_id`。
9. 每个 Decision 必须绑定创建时的 `state_version`。
10. 每个 Decision 必须绑定当前有效 `pack_hash`。
11. 每个 WorkItem 同一时刻最多允许一个有效执行 Lease。
12. 每个发布资源同一时刻最多允许一个有效 fencing token。
13. 每个逻辑 Sandbox 请求只有一个 `request_id`。
14. 每个 `request_id` 只能绑定一个 `payload_digest`。
15. 所有权威状态转移必须有持久化记录。
16. 所有授权必须能追溯到签发主体。
17. 所有撤销必须能追溯到原授权。
18. 所有终态必须能追溯到唯一 Terminal Writer 记录。

## 2.3 事实不变量

以下条件 MUST 始终成立：

- ChatGPT 自述不是 Evidence。
- Implementer 自述不是 Reviewer Evidence。
- Reviewer APPROVE 不是 Merge Authorization。
- Merge Authorization 不是 GitHub Merge 成功事实。
- CI PASS 必须绑定准确的 Commit SHA。
- Review 必须绑定准确的 reviewed head SHA。
- Merge 成功必须由 GitHub 权威状态确认。
- `closed=true` 不代表 `merged=true`。
- Event 已投递不代表动作已经执行。
- Event 已消费不代表业务目标已经完成。
- Job 已创建不代表 Job 已完成。
- Job 超时不代表执行失败。
- Sandbox 进程退出码为零不代表 Patch 已发布。
- Hop completed 不代表 WorkItem completed。
- Lease expired 不代表旧执行进程已经停止。
- `execution.unknown` 不是成功。
- `execution.unknown` 不是失败。
- Schema 验证通过不代表签名有效。
- ContextPack 哈希一致不代表 Capability 仍然有效。
- Grant 存在不代表 Grant 未被撤销。
- Reviewer 使用独立 Session 不自动证明其读取权限被隔离。

## 2.4 单调棘轮不变量

WorkItem 的 `state_version` MUST 单调递增。

对任意两个成功提交的状态版本：

`state_version_new > state_version_old`

任何状态更新必须使用预期版本执行原子 compare-and-set。

禁止：

- 使用旧版本覆盖新版本；
- 使用旧 Event 回退 FSM；
- 使用旧 Hop 的 Decision 覆盖新 Hop；
- 使用旧 fencing token 进行发布；
- 将已终结 WorkItem 重新置为活动状态；
- 将已撤销 Capability 重新标记为有效；
- 将已关闭 Recovery Record 重新标记为活动；
- 将已结算 Budget Reservation 再次扣减；
- 将已消费 Event 重新置为未消费。

任何合法恢复都必须产生新的状态版本和新的 Hop。

## 2.5 唯一事实来源不变量

每类事实必须有唯一权威来源：

| 事实 | 权威来源 |
|---|---|
| Issue 当前状态 | GitHub Issue API |
| PR 当前状态 | GitHub Pull Request API |
| PR head SHA | GitHub Pull Request API |
| Merge commit SHA | GitHub Pull Request API |
| Required Checks 集合 | 仓库 Branch Protection / Ruleset 权威配置 |
| CI Check 结果 | 对应 SHA 的 CI Provider 记录 |
| Review 身份和提交时间 | GitHub Review API |
| Sandbox Patch 应用结果 | Sandbox Execution Receipt |
| Lease 当前持有人 | Lease Store / Publication Broker |
| fencing token 当前值 | Publication Broker 持久化记录 |
| Capability 有效性 | SO 服务端 Capability Store |
| Grant 有效性 | Owner Authority Grant Store |
| Revoke 状态 | SO 服务端 Revocation Store |
| ContextPack 内容 | MA 持久化记录 |
| ContextPack Hash | RFC 8785 JCS + SHA-256 |
| Budget 使用量 | Driver、SO 和 Hop Controller 的持久化账本 |
| WorkItem 终态 | FSM Terminal Controller 状态存储 |

任何组件不得使用本地缓存覆盖更新的权威事实。

## 2.6 状态和证据分离

状态表示系统当前被接受的业务状态。

证据表示支持状态判断的可核验事实。

二者不得混为一体。

证据必须具有：

- 唯一 `evidence_id`；
- `evidence_type`；
- `source`；
- `uri`；
- 内容摘要或权威对象标识；
- 对应 WorkItem；
- 对应 Hop 或状态版本；
- 获取时间；
- 采集主体；
- 验证结果。

证据内容发生变化时，必须产生新的证据记录。

证据 URI 相同但内容摘要不同，不得视为同一证据版本。

## 2.7 角色隔离不变量

角色隔离必须由服务端执行。

Prompt 中的角色声明不是授权凭证。

ContextPack 中的 `role` 不是 Principal 身份证明。

每次读取和写入均必须验证：

`authenticated_principal_id`

`work_item_id`

`role`

`resource_id`

`operation`

`capability_id`

`grant_id`

`revocation_state`

`state_version`

验证失败时必须拒绝访问并生成审计记录。

## 2.8 不可变对象不变量

以下对象在持久化后不可原地修改：

- Event Body；
- ContextPack；
- Decision；
- Execution Request；
- Execution Receipt；
- Recovery Query Receipt；
- Grant；
- Revoke；
- Review Verdict；
- Merge Authorization；
- Terminal Evidence Snapshot；
- Terminal Write Receipt。

需要修正时，必须创建新版本对象并保留原对象及因果关系。

## 2.9 唯一终态不变量

每个 WorkItem 最终最多只能具有一个终态：

- `MERGED`
- `ESCALATED`
- `ABANDONED`

终态写入必须由 FSM Terminal Controller 完成。

任何其他组件只能提交证据或提出状态转换请求。

Terminal Writer 必须在同一个原子事务中：

1. 验证当前 WorkItem 尚未终结。
2. 验证 `state_version`。
3. 验证目标 TerminalPredicate。
4. 验证 Evidence Snapshot。
5. 写入终态。
6. 增加 `state_version`。
7. 写入 Terminal Write Receipt。
8. 写入对应终态 Event Outbox 记录。

# 3. Event Protocol

## 3.1 Event 基本结构

Event 是系统唤醒和跨组件交接的唯一标准消息。

Event Body 在持久化后不可变。

Delivery Metadata 独立持久化，不得通过修改 Event Body 表达投递状态。

Event 的生产者必须先持久化 Event Outbox，再允许 Dispatcher 投递。

消费者必须先持久化业务处理结果，再确认 Event 为 `consumed`。

## 3.1.1 Event 字段

| 字段 | 类型 | 必需 | 约束 |
|---|---|---:|---|
| `protocol_version` | string | 是 | 固定为 `0.1` |
| `event_id` | UUID string | 是 | 全局唯一，物理事件身份 |
| `event_type` | enum | 是 | 必须属于 §3.1.3 Event Registry |
| `schema_version` | string | 是 | 固定为 `1.0` |
| `work_item_id` | string | 是 | 非空；所有 Event 均位于 WorkItem 命名空间 |
| `source` | object | 是 | 事件来源身份 |
| `occurred_at` | timestamp | 是 | RFC 3339 时间，必须有时区 |
| `idempotency_key` | string | 是 | 逻辑操作幂等键 |
| `correlation_id` | string | 是 | 工作流关联 ID |
| `causation_id` | string/null | 是 | 直接上游 Event 或 Decision ID |
| `payload` | object | 是 | 必须符合对应 Event Type 的 payload 子 Schema |
| `evidence_refs` | array | 是 | 证据引用；允许为空数组 |
| `signature` | string/null | 是 | 跨信任边界时必需 |

`work_item_id` 是 Event Envelope 字段，不得在不同实现中移动到 `payload`。

`payload` 必须始终存在，即使该 Event 的业务内容为空。

本规范中所有已登记 Event 均至少要求一个 payload 字段。

`event_id` 与 `idempotency_key` 不得互相替代。

## 3.1.2 Source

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
- `execution_recovery_controller`
- `hop_controller`
- `fsm_terminal_controller`
- `publication_broker`
- `system`

允许的 `role`：

- `coordinator`
- `implementer`
- `reviewer`
- `merge_gate`
- `owner_authority`
- `execution_recovery_controller`
- `system`
- `external`

`component` 表示实际生产消息的服务或组件。

`role` 表示该组件本次操作所使用的已认证 Principal Role。

`component` 不得由模型自由填写。

`principal_id` 必须由认证层取得，不得信任请求体中的自述身份。

`instance_id` 必须能关联到生产组件的实例审计日志。

## 3.1.3 Event Type 枚举与唯一 Event Registry

本节是唯一 Event Registry。

正文其他章节只能引用本节已经登记的 Event Type。

Appendix A 的 `event_type` enum 必须与本节逐项完全一致，不能缺项、不能多项、不能改名。

事件生产者必须是表中指定的生产者。

事件消费者必须是表中指定的消费者。

| Event Type | 唯一生产者 | 主要消费者 | payload 必需字段 | 业务幂等键类别 |
|---|---|---|---|---|
| `issue.opened` | GitHub Adapter | Coordinator | `repo`, `issue_number`, `issue_url` | Issue identity |
| `issue.updated` | GitHub Adapter | Coordinator | `repo`, `issue_number`, `revision` | Issue revision |
| `work_item.created` | SO WorkItem Service | Coordinator | `issue_ref`, `creation_receipt_id` | WorkItem creation |
| `hop.dispatched` | Hop Controller | 指定角色 Driver | `hop_id`, `target_role`, `dispatch_id` | Hop dispatch |
| `hop.yielded` | Hop Controller | Coordinator | `hop_id`, `yield_reason`, `resume_filter` | Hop yield |
| `hop.closed` | Hop Controller | Coordinator | `hop_id`, `hop_result`, `result_receipt_id` | Hop close |
| `execution.requested` | SO Execution Gateway | Sandbox Broker | `execution_id`, `request_id`, `base_sha` | Execution request |
| `execution.started` | Sandbox Broker | Coordinator / Recovery Controller | `execution_id`, `request_id`, `started_at` | Execution start |
| `execution.completed` | Sandbox Broker | Coordinator / Hop Controller | `execution_id`, `request_id`, `base_sha`, `result_tree_sha`, `receipt_id` | Execution result |
| `execution.failed` | Sandbox Broker | Coordinator / Hop Controller | `execution_id`, `request_id`, `error_code`, `receipt_id` | Execution result |
| `execution.unknown` | SO Execution Gateway / Sandbox Broker | Execution Recovery Controller | `execution_id`, `request_id`, `unknown_since`, `receipt_ref` | Execution uncertainty |
| `execution.reconciled` | Execution Recovery Controller | Hop Controller | `request_id`, `recovery_record_id`, `resolution` | Recovery resolution |
| `execution.recovery.due` | Execution Recovery Controller | Recovery Worker | `request_id`, `recovery_record_id`, `due_at` | Recovery schedule |
| `execution.recovery.failed` | Execution Recovery Controller | Recovery Worker / Coordinator | `request_id`, `recovery_record_id`, `error_code` | Recovery attempt |
| `pull_request.opened` | GitHub Adapter | Reviewer / Coordinator | `repo`, `pr_number`, `head_sha` | PR identity |
| `pull_request.updated` | GitHub Adapter | Coordinator / Reviewer / Merge Gate | `repo`, `pr_number`, `head_sha` | PR head |
| `check_suite.completed` | CI Adapter | Coordinator / Merge Gate | `check_run_id`, `head_sha`, `conclusion` | CI result |
| `review.requested` | Coordinator Controller | Reviewer Driver | `pr_number`, `head_sha`, `review_request_id` | Review request |
| `review.request.failed` | Coordinator Controller | Coordinator | `review_request_id`, `error_code` | Review request failure |
| `review.completed` | Reviewer Controller | Coordinator / Merge Gate | `review_id`, `reviewed_head_sha`, `verdict` | Review result |
| `review.rejected` | Reviewer Controller | Coordinator | `review_request_id`, `reason_code` | Review rejection |
| `merge.requested` | Coordinator Controller | Merge Gate | `pr_number`, `head_sha`, `merge_request_id` | Merge request |
| `merge.authorized` | Merge Gate | SO Publication Gateway | `pr_number`, `head_sha`, `authorization_id` | Merge authorization |
| `merge.rejected` | Merge Gate | Coordinator | `merge_request_id`, `reason_code` | Merge rejection |
| `pull_request.merged` | GitHub Adapter | Merge Gate / FSM Terminal Controller | `repo`, `pr_number`, `head_sha`, `merge_commit_sha` | GitHub merge fact |
| `work_item.progressed` | FSM Controller | Coordinator | `progress_id`, `state_version`, `evidence_refs` | Progress update |
| `progress.rejected` | FSM Controller | Coordinator | `decision_id`, `reason_code` | Progress rejection |
| `replan.requested` | Coordinator Controller | Owner Authority / Coordinator | `replan_id`, `blocker_refs`, `proposed_scope` | Replan request |
| `escalation.requested` | Coordinator Controller | Owner Authority / FSM Controller | `escalation_id`, `reason_code`, `evidence_refs` | Escalation request |
| `escalation.rejected` | FSM Controller | Coordinator | `escalation_id`, `reason_code` | Escalation rejection |
| `work_item.escalated` | FSM Terminal Controller | Owner / Coordinator | `terminal_record_id`, `reason_code`, `evidence_refs` | Terminal record |
| `work_item.abandoned` | FSM Terminal Controller | Coordinator | `terminal_record_id`, `authorization_ref`, `reason_code` | Terminal record |
| `work_item.finished` | FSM Terminal Controller | Coordinator | `terminal_state`, `terminal_evidence`, `terminal_record_id` | Terminal record |
| `stop.rejected` | Hop Controller | Coordinator | `decision_id`, `reason_code` | Stop rejection |
| `wait.rejected` | Hop Controller | Coordinator | `decision_id`, `reason_code` | Wait rejection |
| `replan.rejected` | Coordinator Controller | Coordinator | `decision_id`, `reason_code` | Replan rejection |
| `event.delivery.failed` | SO Dispatcher | Event Recovery Worker | `event_id`, `retry_count`, `error_code` | Delivery attempt |
| `publication.lease.expired` | Publication Broker | Execution Recovery Controller / Coordinator | `lease_id`, `fencing_token`, `expired_at` | Lease expiry |
| `publication.lease.released` | Publication Broker | Hop Controller | `lease_id`, `fencing_token`, `released_at` | Lease release |
| `publication.fencing.rejected` | Publication Broker | Security Auditor | `lease_id`, `presented_fencing_token`, `current_fencing_token` | Fencing rejection |
| `capability.granted` | SO Authorization Service | Audit / Driver | `grant_id`, `principal_id`, `capability_id` | Grant record |
| `capability.revoked` | SO Authorization Service | Audit / all affected gateways | `revoke_id`, `grant_id`, `effective_at` | Revoke record |
| `budget.exceeded` | Hop Controller | Coordinator | `budget_id`, `budget_dimension`, `limit`, `observed` | Budget breach |
| `circuit_breaker.tripped` | FSM Controller | Coordinator | `fingerprint`, `reason_code` | Circuit breaker event |

以上表格共登记 42 个 Event Type。

未列出的 Event Type 均为未知 Event Type。

未知 Event Type MUST 被拒绝，且 MUST NOT 被映射为最接近的已知 Event Type。

生产者必须先确认自身被授权产生指定 Event Type。

消费者必须根据 Event Registry 选择唯一处理路径。

## 3.1.4 Payload 字段定义

Event payload 采用按 Event Type 分支的封闭 Schema。

通用字段全集如下；每个事件只能使用其专属 payload 子 Schema 允许的字段。

| 字段 | 类型 | 语义 |
|---|---|---|
| `repo` | string | GitHub repository full name，格式为 `owner/name` |
| `issue_number` | integer | GitHub Issue 编号 |
| `issue_url` | string | GitHub Issue 的规范 URL |
| `revision` | string | GitHub Issue 的权威 revision 标识 |
| `issue_ref` | object | WorkItem 创建时使用的 Issue 权威引用 |
| `creation_receipt_id` | string | SO WorkItem 创建回执 ID |
| `hop_id` | string | 关联 Hop ID |
| `target_role` | enum | 目标执行角色 |
| `dispatch_id` | string | 派发操作 ID |
| `yield_reason` | enum | Hop 交出控制权的原因 |
| `resume_filter` | object | 恢复事件过滤条件 |
| `hop_result` | enum | Hop 唯一终结结果 |
| `result_receipt_id` | string | Hop 结果回执 ID |
| `execution_id` | string | Sandbox 执行实例 ID |
| `request_id` | string | 原始逻辑执行请求 ID |
| `base_sha` | string | Patch 应用基准 Commit SHA |
| `result_tree_sha` | string | Sandbox 结果 Git Tree SHA |
| `receipt_id` | string | Execution Receipt ID |
| `error_code` | string | 规范错误代码 |
| `unknown_since` | timestamp | 首次进入 unknown 的权威时间 |
| `receipt_ref` | string | 原始执行回执引用 |
| `recovery_record_id` | string | Recovery Record ID |
| `resolution` | enum | `confirmed_completed`, `confirmed_failed`, `confirmed_not_started`, `escalated` |
| `due_at` | timestamp | Recovery 到期扫描时间 |
| `started_at` | timestamp | 执行开始时间 |
| `repo` | string | 仓库完整名称 |
| `pr_number` | integer | PR 编号 |
| `head_sha` | string | PR head SHA |
| `check_run_id` | string | CI Check Run ID |
| `conclusion` | enum | CI 检查结论 |
| `review_request_id` | string | Review 请求 ID |
| `review_id` | string | GitHub Review ID 或受信任 Review Receipt ID |
| `reviewed_head_sha` | string | Reviewer 实际审查的 head SHA |
| `verdict` | enum | `approve`, `request_changes`, `reject` |
| `reason_code` | string | 规范原因代码 |
| `merge_request_id` | string | Merge 请求 ID |
| `authorization_id` | string | Merge Authorization ID |
| `merge_commit_sha` | string | GitHub 返回的 Merge Commit SHA |
| `progress_id` | string | Progress 记录 ID |
| `state_version` | integer | 状态版本 |
| `evidence_refs` | array | Evidence ID 引用数组 |
| `replan_id` | string | Replan 请求 ID |
| `blocker_refs` | array | 阻塞证据引用 |
| `proposed_scope` | array | 提议的范围变更 |
| `escalation_id` | string | Escalation 请求 ID |
| `terminal_record_id` | string | 终态记录 ID |
| `terminal_state` | enum | `MERGED`, `ESCALATED`, `ABANDONED` |
| `terminal_evidence` | array | 终态证据 ID |
| `decision_id` | string | 原始 Decision ID |
| `event_id` | string | 原始 Event ID |
| `retry_count` | integer | 已完成投递重试次数 |
| `lease_id` | string | Lease ID |
| `fencing_token` | integer | 当前 fencing token |
| `expired_at` | timestamp | Lease 过期时间 |
| `released_at` | timestamp | Lease 释放时间 |
| `presented_fencing_token` | integer | 请求携带的 fencing token |
| `current_fencing_token` | integer | Broker 当前 fencing token |
| `grant_id` | string | Grant ID |
| `principal_id` | string | 被授权 Principal ID |
| `capability_id` | string | Capability ID |
| `revoke_id` | string | Revoke ID |
| `effective_at` | timestamp | Revoke 生效时间 |
| `budget_id` | string | Budget Ledger ID |
| `budget_dimension` | enum | 被超出的预算维度 |
| `limit` | integer | 预算上限 |
| `observed` | integer | 已观测值 |
| `fingerprint` | string | 规范化错误指纹 |

## 3.1.5 Issue Reference

`issue_ref` 必须是封闭对象，包含：

| 字段 | 类型 | 约束 |
|---|---|---|
| `repo` | string | `owner/name` |
| `issue_number` | integer | 大于等于 1 |
| `issue_url` | string | HTTPS URL |
| `revision` | string | 非空权威 revision |

`work_item.created` 的 `issue_ref` 必须位于 payload 内。

`work_item_id` 只允许位于 Event Envelope。

不得同时在 Envelope 和 payload 中放置两个可能冲突的 `work_item_id`。

`creation_receipt_id` 必须关联 SO 持久化 WorkItem 创建记录。

## 3.1.6 Evidence Reference

Event 顶层 `evidence_refs` 是 Evidence ID 数组。

每个 Evidence ID 必须能在 MA Evidence Registry 或等价的权威证据存储中解析。

Evidence ID 不得直接替换成未经验证的自然语言描述。

同一 Event 中重复 Evidence ID 必须拒绝。

Event payload 中的 `evidence_refs`（仅当对应 payload 子 Schema 声明允许时）必须与顶层引用保持一致；二者不一致时拒绝该 Event。

## 3.1.7 Event 生产约束

Event 生产者必须：

1. 验证本组件是 Event Registry 指定生产者。
2. 验证 Principal。
3. 验证 `work_item_id`。
4. 生成稳定的 `event_id`。
5. 生成规范 `idempotency_key`。
6. 设置 `correlation_id`。
7. 设置直接 `causation_id`。
8. 生成符合事件类型的 payload。
9. 验证所有 Evidence Reference。
10. 持久化 Event Body。
11. 持久化 Outbox 记录。
12. 再允许 Dispatcher 投递。

生产者不得在 Event 持久化前报告生产成功。

## 3.1.8 Event 消费约束

消费者必须：

1. 验证 Event Schema。
2. 验证 `event_type` 属于 Event Registry。
3. 验证生产者身份。
4. 验证幂等键。
5. 验证 `work_item_id` 和 `correlation_id`。
6. 验证 Evidence Reference。
7. 验证业务状态版本。
8. 持久化消费结果。
9. 持久化处理回执。
10. 最后确认 `consumed`。

消费者不得先确认 `consumed` 再执行业务写入。

## 3.1.9 Event Registry 的一致性要求

正文 Registry 是人工可读的规范定义。

Appendix A 是机器可读的验证定义。

两者必须逐项一致。

每次规范变更必须运行 Registry Conformance Test。

测试至少比较：

- Event Type 名称集合；
- Event Type 数量；
- 每个 Event 的 payload 必填字段；
- 每个 Event 的 payload 允许字段；
- 字段类型；
- 枚举值；
- 唯一生产者；
- 唯一消费者；
- 幂等键类别。

任一差异必须导致契约测试失败。

不得仅因为 Schema 校验通过，就认定 Event Registry 一致。

## 3.2 Event Delivery State

### 3.2.1 状态定义

| 状态 | 含义 |
|---|---|
| `accepted` | Event 已通过验证并持久化 |
| `delivered` | Event 已成功交付目标消费者 |
| `consumed` | 消费者已持久化业务处理结果并确认 |
| `dead` | Event 已达到重试上限或被确定性拒绝 |

`delivery_state` 是投递状态，不是 WorkItem 状态。

`delivery_state` 不得用来推断 Action Result。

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
| `delivered` | `accepted` | 可恢复投递失败，重新进入投递队列 |

禁止：

- `consumed → accepted`
- `consumed → delivered`
- `dead → consumed`
- `dead → delivered`

需要恢复 `dead` Event 时，必须产生新 Event。

新 Event 必须使用新的 `event_id`。

新 Event 必须保留原 Event 的 `causation_id` 或显式 `supersedes_event_id` 关联记录。

原 Event 不得被重新打开。

### 3.2.3 Delivery Metadata

Delivery Metadata 不属于不可变 Event Body。

| 字段 | 类型 | 语义 |
|---|---|---|
| `delivery_state` | enum | 当前投递状态 |
| `attempt_count` | integer | 已发生投递尝试次数 |
| `accepted_at` | timestamp | 接受时间 |
| `delivered_at` | timestamp/null | 最近一次成功投递时间 |
| `consumed_at` | timestamp/null | 消费确认时间 |
| `dead_at` | timestamp/null | 进入 dead 的时间 |
| `next_attempt_at` | timestamp/null | 下一次重试时间 |
| `last_error_code` | string/null | 最近一次失败代码 |

Delivery Metadata 更新必须具有原子性和审计记录。

`attempt_count` 每次实际 Dispatcher 投递尝试增加一次。

同一个投递尝试不得因 Dispatcher 进程重启而重复计数。

### 3.2.4 投递语义

系统采用：

**At-least-once delivery + Idempotent consumption。**

禁止宣称跨组件严格 exactly-once delivery。

允许物理重复投递。

不允许重复产生相同逻辑业务副作用。

消费者必须以 `idempotency_key` 执行去重。

## 3.2.5 重试规则

重试必须满足：

- 错误属于可恢复错误；
- 原始 Event Body 未变化；
- 原始 `event_id` 未变化；
- 原始 `idempotency_key` 未变化；
- 目标消费者未确认消费；
- 重试次数未超过上限。

重试不得修改 Event payload。

重试不得改变 `occurred_at`。

重试不得重新签发不同业务身份。

永久 Schema 错误、签名错误、身份错误和幂等冲突不得自动重试。

## 3.2.6 Dead Event 处理

Event 进入 `dead` 后，必须保存：

- 原始 Event；
- 最后一次投递尝试；
- 失败代码；
- 失败时间；
- 消费者身份；
- 重试次数；
- 关联 WorkItem；
- 关联 Recovery Record（如适用）。

Dead Event 的恢复必须产生独立恢复请求。

恢复请求不能直接将原 Event 状态从 `dead` 改回 `accepted`。

## 3.3 幂等键规则

`event_id` 与 `idempotency_key` 是不同概念。

- `event_id` 标识一个物理 Event 实例。
- `idempotency_key` 标识一个逻辑业务操作。
- `request_id` 标识一个逻辑外部执行请求。
- `decision_id` 标识一个 Decision 提议。
- `reservation_id` 标识一次预算预留。
- `receipt_id` 标识一次不可变执行回执。

### 3.3.1 操作与幂等键字段

| 操作 | 组成字段 |
|---|---|
| Issue 创建 | `repo`, `issue_number`, `event_type` |
| Issue 更新 | `repo`, `issue_number`, `revision` |
| WorkItem 创建 | `repo`, `issue_number`, `creation_operation_id` |
| Hop 派发 | `work_item_id`, `hop_id`, `dispatch_id` |
| Sandbox 执行 | `work_item_id`, `hop_id`, `request_id` |
| PR head 更新 | `repo`, `pr_number`, `head_sha` |
| CI 完成 | `check_run_id`, `head_sha`, `conclusion` |
| Review 请求 | `pr_number`, `head_sha`, `review_request_id` |
| Review 结果 | `review_id`, `reviewed_head_sha`, `reviewer_principal_id` |
| Merge 请求 | `pr_number`, `head_sha`, `merge_request_id` |
| Merge Authorization | `authorization_id`, `pr_number`, `head_sha` |
| Budget Reservation | `decision_id`, `reservation_id` |
| Recovery Query | `recovery_record_id`, `query_sequence` |
| Terminal Write | `work_item_id`, `expected_state_version`, `terminal_state` |

### 3.3.2 无歧义编码

不得使用未定义分隔符的字符串拼接。

不得使用 URL Encoding 作为字段拼接的替代规则。

不得依赖数据库排序规则生成幂等键。

所有幂等键输入必须先构造为带类型的 JSON Object。

字段名固定，字段类型固定，空值语义固定。

幂等键计算使用 RFC 8785 JCS。

定义：

`idempotency_key = "sha256:" + HEX(SHA256(UTF8(JCS(idempotency_descriptor))))`

其中 `idempotency_descriptor` 必须符合下列结构：

```json
{
  "protocol_version": "0.1",
  "operation_type": "sandbox_execution",
  "repo": "oahcom/ai-memory-adapter",
  "work_item_id": "wi-0001",
  "hop_id": "hop-0001",
  "request_id": "req-0001"
}
```

上例仅用于说明编码结构，不表示任何实际 WorkItem。

字段规则：

1. `protocol_version` 必须是字符串 `"0.1"`。
2. `operation_type` 必须是注册的操作类别。
3. `repo` 必须使用 GitHub 返回的规范 `owner/name`。
4. `work_item_id` 必须使用持久化 ID。
5. `hop_id` 必须使用原始 Hop ID。
6. `request_id` 必须在首次提交前生成。
7. 不适用的字段必须从对象中省略，不得用空字符串代替。
8. 不允许重复 JSON Object Key。
9. 不允许非 JSON 数值。
10. 计算结果必须使用小写十六进制。

### 3.3.3 幂等冲突处理

对于同一个 `idempotency_key`：

| 条件 | 处理 |
|---|---|
| Key 相同、Descriptor 相同、Payload Digest 相同 | 返回原记录或原回执 |
| Key 相同、Descriptor 相同、Payload Digest 不同 | `IDEMPOTENCY_CONFLICT` |
| Key 相同、Descriptor 不同 | `IDEMPOTENCY_CONFLICT` |
| Key 不同、逻辑请求 ID 相同 | 拒绝并审计 |
| 原记录为 `execution.unknown` | 进入 Recovery，不得创建新执行 |
| 原记录已完成 | 返回原 Execution Receipt |
| 原记录已确定失败 | 返回原失败 Receipt；新逻辑尝试必须有新的 Decision 和授权 |

不得覆盖原始成功记录。

不得通过修改请求内容复用已使用的 `request_id`。

不得在未知结果时更换 `request_id` 规避幂等冲突。

### 3.3.4 Payload Digest

`payload_digest` 对完整执行请求计算。

执行请求必须先经过 Schema 验证。

执行请求必须先对时间戳字段进行 §4.11 规定的规范化。

随后使用 RFC 8785 JCS 计算字节序列。

`payload_digest`：

`sha256:` + 小写 SHA-256 十六进制摘要。

相同 `request_id` 必须始终绑定相同 `payload_digest`。

### 3.3.5 幂等记录持久化

幂等记录至少包含：

| 字段 | 类型 | 语义 |
|---|---|---|
| `idempotency_key` | string | 唯一逻辑键 |
| `operation_type` | string | 操作类别 |
| `request_id` | string/null | 外部执行请求 ID |
| `payload_digest` | string | 请求内容摘要 |
| `first_seen_at` | timestamp | 首次接受时间 |
| `last_seen_at` | timestamp | 最近重复请求时间 |
| `result_ref` | string/null | 原结果引用 |
| `status` | enum | `accepted`, `running`, `completed`, `failed`, `unknown` |

唯一约束：

`UNIQUE(idempotency_key)`

对于 Sandbox 请求还必须有：

`UNIQUE(request_id)`

## 3.4 重投递与 execution.unknown

`execution.unknown` 表示：

`request_submitted = true AND execution_outcome_confirmed = false`

它不是成功，也不是失败。

它是需要独立持久化恢复责任的业务状态。

### 3.4.1 处理规则

1. 原始 `request_id` 必须保留。
2. 原始 `payload_digest` 必须保留。
3. 不得直接创建新的逻辑执行请求。
4. 必须先查询原 Job、Execution Receipt 或 Sandbox 状态。
5. 如果原执行确认成功，产生 `execution.reconciled`，`resolution=confirmed_completed`。
6. 如果原执行确认失败，产生 `execution.reconciled`，`resolution=confirmed_failed`。
7. 如果原执行确定未启动，产生 `execution.reconciled`，`resolution=confirmed_not_started`。
8. 如果仍然无法确认，Recovery Record 必须保持 `open`。
9. 到达恢复期限且仍无法确认时，必须持久化升级记录。
10. 不得使用新 `request_id` 绕过未知结果检查。

### 3.4.2 Recovery Record

每个 `execution.unknown` 必须创建且只创建一个 Recovery Record。

Recovery Record 必须至少包含：

| 字段 | 类型 | 约束 |
|---|---|---|
| `recovery_record_id` | string | 全局唯一 |
| `work_item_id` | string | 原 WorkItem |
| `hop_id` | string | 原 Hop |
| `decision_id` | string | 原 Decision |
| `request_id` | string | 原始逻辑请求 ID |
| `payload_digest` | string | 原请求摘要 |
| `execution_id` | string | 原 Sandbox 执行 ID |
| `unknown_since` | timestamp | 首次进入 unknown 的持久化时间 |
| `recovery_deadline_at` | timestamp | 绝对恢复期限 |
| `next_query_at` | timestamp | 下一次查询时间 |
| `query_attempt_count` | integer | 查询尝试次数 |
| `status` | enum | `open`, `resolved`, `escalation_due`, `escalated` |
| `last_query_receipt_id` | string/null | 最近查询回执 |
| `resolution` | enum/null | 最终确认结果 |
| `escalation_record_id` | string/null | 升级记录 ID |
| `created_at` | timestamp | 创建时间 |
| `updated_at` | timestamp | 更新时间 |
| `closed_at` | timestamp/null | 关闭时间 |

唯一约束：

`UNIQUE(request_id)`

`UNIQUE(recovery_record_id)`

### 3.4.3 Recovery 起始时间

`unknown_since` 必须取以下两个持久化事实中较早的、且能够证明未知状态已被确认的时间：

- SO Execution Gateway 将原始请求标记为 `unknown` 的事务提交时间；
- Sandbox Broker 将原始执行状态标记为 `unknown` 的事务提交时间。

不得使用：

- Coordinator 进程启动时间；
- Driver 收到消息时间；
- 模型输出时间；
- 内存定时器创建时间；
- 后续重试时间。

`unknown_since` 一旦写入不可修改。

### 3.4.4 唯一恢复责任主体

`Execution Recovery Controller` 是 `execution.unknown` 的唯一恢复责任主体。

SO Dispatcher 只负责投递 `execution.unknown` 和 Recovery Event。

普通 Event Consumer 不负责维持未知执行的长期恢复计时。

Coordinator 只负责接收恢复结果和决定业务后续动作，不拥有 Recovery Record 的最终维护责任。

Execution Recovery Controller 必须：

1. 将 Recovery Record 持久化。
2. 按 `next_query_at` 扫描未关闭记录。
3. 在重启后重新扫描所有 `open` 记录。
4. 查询原始 `request_id`。
5. 查询原始 `execution_id`。
6. 查询原始 `payload_digest` 对应的回执。
7. 为每次查询创建独立 Query Receipt。
8. 更新查询计数和下次查询时间。
9. 处理查询失败和可恢复错误。
10. 在恢复期限届满时创建升级记录。
11. 确保升级记录持久化。
12. 关闭已经确定结果的 Recovery Record。

### 3.4.5 恢复调度与重试

Recovery Controller 必须采用持久化调度。

调度不得只依赖进程内存定时器。

扫描必须具备：

- 启动时全量扫描；
- 周期性增量扫描；
- 按 `next_query_at` 索引查询；
- 并发 Claim；
- Claim Lease；
- fencing token；
- 查询幂等；
- 查询回执；
- 失败重试；
- 到期升级。

每次恢复查询都必须使用原始 `request_id`。

每次恢复查询都必须使用新的 `query_sequence`。

`query_sequence` 只标识查询尝试，不改变原始 `request_id`。

查询失败时不得将原执行状态推断为失败。

### 3.4.6 恢复期限与到期行为

默认恢复期限为 `unknown_since + 900 seconds`。

恢复期限是绝对 UTC 时间，不因 Coordinator 重启、Session Rotation 或 Dispatcher 重启而重置。

达到恢复期限时：

1. Recovery Controller 将状态原子更新为 `escalation_due`。
2. 在同一事务或可靠 Outbox 事务中创建升级记录。
3. 升级记录必须包含原 `request_id`、`execution_id`、`unknown_since` 和全部查询回执。
4. 持久化 `execution.recovery.due` 或 `execution.recovery.failed` 对应的恢复事实。
5. 通过 Coordinator 请求 Owner Authority 接管业务决策。
6. 不得自动重放 Sandbox 副作用。
7. 不得将 Hop 标记为 `completed`。
8. 不得将 WorkItem 标记为 `MERGED`、`ESCALATED` 或 `ABANDONED`，除非相应 TerminalPredicate 独立成立。

升级记录的持久化必须具备唯一键：

`UNIQUE(recovery_record_id, escalation_generation)`

升级 Event 投递失败时，Outbox 必须持续重试。

升级 Event 被标记 `dead` 时，Recovery Controller 必须通过独立扫描发现尚未被确认的升级记录并重新创建新的投递尝试。

### 3.4.7 Recovery Record 关闭条件

只有以下情况之一成立时，Recovery Record 才能关闭：

- 原始执行被权威回执确认完成；
- 原始执行被权威回执确认失败；
- 原始执行被权威回执确认从未启动，且外部副作用不存在；
- 经过 Owner Authority 决策，未知执行已被记录为升级并且后续恢复责任明确转移给具名接管主体。

关闭时必须记录：

- `resolution`；
- `closed_at`；
- `last_query_receipt_id`；
- `resolution_evidence_refs`；
- `closing_principal_id`；
- `closing_state_version`。

仅仅达到恢复期限，不代表 Recovery Record 已解决。

仅仅产生升级 Event，不代表 Recovery Record 已关闭。

### 3.4.8 Unknown 结果的执行限制

在 Recovery Record 为 `open` 或 `escalation_due` 时：

- 不得创建同一逻辑操作的新 `request_id`；
- 不得在另一 Sandbox Broker 上执行同一 Patch；
- 不得释放仍可能被原执行使用的资源并重新发布；
- 不得推进依赖执行成功的状态；
- 不得把超时视为失败；
- 不得把查询失败视为执行不存在；
- 不得将旧回执覆盖为新回执。

Lease 过期后允许新的 Recovery Controller 实例接管查询任务，但必须使用更大的 fencing token。

接管者只获得查询和恢复权限，不因此获得重新执行权限。

## 3.5 Event Delivery Failure

Event 投递失败必须区分：

- 暂时性传输失败；
- 消费者不可用；
- 消费者拒绝；
- Schema 错误；
- 身份错误；
- 权限错误；
- 幂等冲突；
- 持久化失败。

只有暂时性传输失败和明确可恢复的消费者不可用允许自动重试。

Schema 错误和身份错误必须进入 `dead`。

幂等冲突必须进入审计路径，不得自动改变原业务记录。

Event Delivery Failure 不得被映射为 Sandbox Execution Failure。

## 3.6 Event Outbox 与消费回执

生产者必须使用事务性 Outbox 或等价的原子持久化机制。

业务状态提交与 Outbox 记录创建必须具有原子性。

消费者必须在业务处理结果持久化后生成消费回执。

消费回执至少包含：

- `event_id`；
- `consumer_id`；
- `consumer_instance_id`；
- `idempotency_key`；
- `processed_at`；
- `result_ref`；
- `result_digest`；
- `state_version`；
- `outcome`。

`outcome` 只能是：

- `accepted`；
- `rejected`；
- `deferred`。

`deferred` 不得被解释为 `consumed`，除非延期状态本身已经持久化，并且消费者明确确认已承担后续处理责任。

## 3.7 Event Registry 与 Schema 对照

Appendix A 必须对 §3.1.3 中每个 Event Type 提供独立 payload 条件。

每个 payload 子 Schema 必须：

- `type: object`；
- `additionalProperties: false`；
- 明确 `required`；
- 明确 `properties`；
- 明确字段类型；
- 明确枚举；
- 拒绝不属于该 Event Type 的字段。

顶层 `payload` 必须是 `required` 字段。

顶层 `payload` 不允许空对象。

Schema 中每一个 `if/then` 条件必须对 `event_type` 使用 `const`。

`if` 条件必须同时要求 `event_type` 字段存在，防止缺少 `event_type` 时条件被意外绕过。

每个已登记 Event Type 必须恰好出现一个 payload 分支。

## 3.8 Event 版本和消费顺序

同一 `work_item_id` 的状态变更 Event 必须携带或可解析到 `state_version`。

消费者必须拒绝旧版本覆盖新版本。

对于不改变 WorkItem 状态的审计 Event，仍必须保留其因果顺序。

跨组件消息不得仅依赖到达顺序推断业务先后。

业务顺序由：

- `occurred_at`；
- `causation_id`；
- `correlation_id`；
- `state_version`；
- 持久化事务顺序；

共同确定。

如果这些字段产生矛盾，消费者必须停止相关状态转移并产生可审计冲突记录。

## 3.9 Event 安全边界

Event payload 不得包含：

- OAuth Access Token；
- OAuth Refresh Token；
- API Key；
- Cookie；
- SSH Private Key；
- Session Secret；
- 数据库密码；
- 其他 Principal 的私有会话正文；
- 未经授权的用户个人信息。

需要传递敏感资源时，只能传递受访问控制保护的引用。

引用解析必须再次执行 Principal、Capability、WorkItem 和 Resource 授权。

# 4. ContextPack Protocol

## 4.1 定义

ContextPack 是由 MA 或受信任 Context Compiler 为一个特定 Hop、一个特定 Principal 编译的不可变上下文快照。

ContextPack 是 ChatGPT 本轮决策的唯一规范输入包。

ChatGPT 不得将未包含在 ContextPack 中的历史自述作为当前权威事实。

ContextPack 不是 Capability。

ContextPack 不是授权签发记录。

ContextPack 不能延长 Lease。

ContextPack 不能覆盖 Revoke。

ContextPack 不能授权其 `allowed_actions` 之外的操作。

## 4.2 ContextPack 字段

| 字段 | 类型 | 必需 | 语义 |
|---|---|---:|---|
| `protocol_version` | string | 是 | `0.1` |
| `hop_id` | string | 是 | 当前 Hop |
| `work_item_id` | string | 是 | 所属 WorkItem |
| `event_ref` | string | 是 | 唤醒 Event ID |
| `role` | enum | 是 | 当前执行角色 |
| `principal` | object | 是 | 已认证 Principal 快照 |
| `capability_ref` | string | 是 | Capability 引用 |
| `state_snapshot` | object | 是 | FSM 快照 |
| `budget` | object | 是 | 本 Hop 预算上限和已使用值 |
| `task` | object | 是 | 任务目标和验收条件 |
| `constraints` | array | 是 | 不可违反的约束 |
| `repository_anchor` | object/null | 是 | GitHub SHA 锚点 |
| `compiled_memory` | array | 是 | MA 编译的角色受限记忆 |
| `allowed_actions` | array | 是 | 当前 Principal 可提议的动作 |
| `forbidden_actions` | array | 是 | 当前 Principal 明确禁止的动作 |
| `previous_hop_summary` | object/null | 是 | 上一 Hop 的结果摘要 |
| `evidence_manifest` | array | 是 | 当前可引用证据目录 |
| `expires_at` | timestamp | 是 | ContextPack 绝对失效时间 |
| `pack_hash` | string | 是 | RFC 8785 JCS 内容摘要 |

ContextPack 必须由 MA 持久化。

持久化后不得原地修改。

任何参与哈希字段变化都必须创建新 ContextPack。

## 4.3 Principal

| 字段 | 类型 | 语义 |
|---|---|---|
| `principal_id` | string | 认证主体 ID |
| `role` | enum | 认证角色 |
| `issuer` | string | 身份签发主体 |

`principal.role` MUST 与顶层 `role` 一致。

一致性必须由 Schema 和语义验证共同保证。

如果两者不一致，ContextPack 必须拒绝。

`principal_id` 必须与 SO 认证上下文中的主体一致。

`issuer` 必须属于受信任身份签发主体。

模型不得修改 Principal 字段。

## 4.4 State Snapshot

| 字段 | 类型 | 语义 |
|---|---|---|
| `state` | enum | 当前 WorkItem 状态 |
| `state_version` | integer | 单调递增版本 |
| `fix_round` | integer | 当前修复轮数 |
| `error_fingerprint_count` | integer | 当前重复错误计数 |
| `circuit_breaker_state` | enum | 熔断状态 |
| `active_lease_id` | string/null | 活动 Lease |
| `fencing_token` | integer/null | 当前 fencing token |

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

`active_lease_id` 与 `fencing_token` 必须成对出现。

| `active_lease_id` | `fencing_token` | 语义 | 是否有效 |
|---|---|---|---|
| `null` | `null` | 当前无活动 Lease | 是 |
| 非空 | 大于等于 1 | 存在活动 Lease | 仅当 Lease Store 验证有效 |
| `null` | 非空 | 无 Lease 却有 Token | 否 |
| 非空 | `null` | Lease 缺少栅栏令牌 | 否 |

`state_version` 变化后，旧 ContextPack 不得用于新的写操作。

## 4.5 Budget

预算必须同时包含上限和当前已使用值。

| 字段 | 类型 | 语义 |
|---|---|---|
| `max_input_tokens` | integer | 输入 token 上限 |
| `max_output_tokens` | integer | 输出 token 上限 |
| `max_tool_calls` | integer | 工具调用上限 |
| `max_execution_actions` | integer | 执行动作上限 |
| `max_tool_timeout_seconds` | integer | 单工具等待上限 |
| `max_duration_seconds` | integer | Hop 总时长上限 |
| `input_tokens_used` | integer | 已用输入 token |
| `output_tokens_used` | integer | 已用输出 token |
| `tool_calls_used` | integer | 已用工具调用 |
| `execution_actions_used` | integer | 已用执行动作 |
| `started_at` | timestamp | 预算起始时间 |
| `deadline_at` | timestamp | 预算截止时间 |

预算字段不得为负数。

已使用值不得超过对应上限。

`deadline_at` 必须严格晚于 `started_at`。

预算的实际扣减由 §8 定义的 Budget Ledger 执行。

ContextPack 中的 Budget 是编译时快照，不是可修改账本。

## 4.6 Task

| 字段 | 类型 | 语义 |
|---|---|---|
| `objective` | string | WorkItem 目标 |
| `acceptance_criteria` | array | 有序验收条件 |
| `scope` | array | 允许修改范围 |
| `out_of_scope` | array | 禁止修改范围 |

`acceptance_criteria` 不得只包含无法核验的自然语言目标。

每条验收条件必须能够映射到：

- 机器测试；
- 权威外部状态；
- 独立 Reviewer 检查；
- 或 Owner Authority 明确批准的外部审计条件。

`scope` 和 `out_of_scope` 不得重叠。

如果同一文件或资源同时出现在二者中，ContextPack 必须拒绝。

## 4.7 Repository Anchor

| 字段 | 类型 | 语义 |
|---|---|---|
| `repo` | string | GitHub repository full name |
| `base_sha` | string | 基准 Commit SHA |
| `head_sha` | string/null | 当前候选 head SHA |
| `pr_number` | integer/null | PR 编号 |
| `ci_state` | enum | CI 状态快照 |
| `anchor_id` | string | MA ExactAnchor ID |

允许的 `ci_state`：

- `unknown`
- `pending`
- `success`
- `failure`
- `cancelled`

Anchor 必须来自可信 GitHub 或执行证据来源。

不得使用模型自行填写的 SHA 作为有效 Anchor。

`base_sha` 必须是完整 Commit SHA。

如果 `head_sha` 非空，必须能从 GitHub 或 Sandbox 权威回执验证。

如果 `pr_number` 非空，必须能解析到同一 `repo` 中的 PR。

`ci_state` 仅表示编译时快照，不能替代终态判断时的实时 CI 核验。

## 4.8 Compiled Memory

每条记忆记录必须具有：

| 字段 | 类型 | 语义 |
|---|---|---|
| `record_id` | string | 唯一记录 ID |
| `record_type` | string | 记忆类型 |
| `priority` | integer | 确定性截断优先级 |
| `content` | string | 已编译内容 |
| `anchor_id` | string/null | 对应权威证据锚点 |

`record_id` 在同一 ContextPack 中必须唯一。

`record_type` 必须来自 MA 的受控类型注册表。

`priority` 数值越小，保留优先级越高。

`content` 不得包含被当前 Principal 禁止读取的数据。

MA MUST 根据 Role 执行闭合 allowlist 过滤。

### 4.8.1 Reviewer 记忆隔离

Reviewer 的 `compiled_memory` 禁止包含：

- Implementer 原始会话；
- Implementer 私有 Session Transcript；
- 未验证的 `implementation_note`；
- 未经证据支持的实施者自述；
- 其他 WorkItem 的私有信息；
- 其他 Principal 的访问令牌；
- 未经 Owner 授权的内部讨论。

Reviewer 可以读取：

- GitHub PR Diff；
- GitHub Commit；
- 与被审查 SHA 绑定的 CI 记录；
- 与被审查 SHA 绑定的测试结果；
- Owner 批准的验收条件；
- 公开 Issue 内容；
- 已批准的技术设计文档；
- 由 MA 明确标记为 Reviewer 可读的 Evidence。

### 4.8.2 Memory Allowlist

MA 必须对每个 Role 使用独立 allowlist。

Allowlist 必须按 `record_type`、`work_item_id`、`principal_id` 和 `role` 进行过滤。

默认拒绝未知 `record_type`。

未知记忆类型不得被降级为普通文本并传递给模型。

### 4.8.3 Memory 内容与来源

每条记忆内容必须能追溯到：

- 来源记录；
- 写入主体；
- 写入时间；
- 记录版本；
- WorkItem 作用域；
- 角色可见性；
- Evidence Anchor（如适用）。

没有来源记录的记忆不得作为权威事实传入 ContextPack。

## 4.9 Evidence Manifest

| 字段 | 类型 | 语义 |
|---|---|---|
| `evidence_id` | string | 证据 ID |
| `evidence_type` | enum | 证据类型 |
| `source` | string | 权威来源 |
| `uri` | string | 证据定位 |
| `sha256` | string/null | 内容摘要 |
| `subject_sha` | string/null | 证据对应 Commit SHA |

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

`evidence_id` 在同一 ContextPack 中必须唯一。

`sha256` 非空时必须是 64 位小写十六进制。

`subject_sha` 非空时必须是完整 Git Commit SHA。

Evidence URI 必须通过访问控制检查。

Evidence 内容读取必须重新验证当前 Principal 权限。

ContextPack 的 Evidence Manifest 不是对后续状态的永久授权。

## 4.10 必含与必不含

### 4.10.1 MUST 包含

1. 唯一 Hop 和 WorkItem 身份。
2. 已认证 Principal。
3. 顶层 Role。
4. 当前 FSM 状态及版本。
5. 完整预算快照。
6. 当前任务目标及验收条件。
7. 允许和禁止动作。
8. 相关 SHA Anchor。
9. 角色过滤后的工程记忆。
10. 已验证 Evidence 目录。
11. 有效期。
12. pack_hash。

### 4.10.2 MUST NOT 包含

1. API Token、Cookie、OAuth Refresh Token。
2. SSH Private Key。
3. 其他 Principal 的私有会话。
4. 未经授权的跨 WorkItem 数据。
5. 将历史状态伪装为当前状态的数据。
6. Reviewer 不允许读取的实施者自述。
7. 无来源的 CI PASS 声明。
8. 未经授权的 Merge 指令。
9. 已撤销 Capability 的可执行凭证。
10. Sandbox 主机凭据。
11. 任意可直接执行的 Shell 命令。
12. 其他租户的私有 Memory。

## 4.11 pack_hash 确定性算法

`pack_hash` 必须采用 **RFC 8785 JSON Canonicalization Scheme（JCS）**。

不得使用自定义 `canonical-json-v1` 算法替代 JCS。

MA、Driver 和 SO 必须对相同的规范化 ContextPack 计算出完全相同的 SHA-256。

### 4.11.1 输入数据模型

参与计算的输入必须是有效 JSON 数据模型。

输入必须满足：

1. UTF-8 编码有效。
2. JSON 语法有效。
3. Object Key 唯一。
4. 不允许 NaN。
5. 不允许 Infinity。
6. 不允许 `-Infinity`。
7. 不允许超出 RFC 8785 / ECMAScript Number 可表示范围的数值。
8. 不允许孤立 UTF-16 Surrogate。
9. 不允许非 JSON 类型。
10. 不允许实现相关的自定义数值类型直接进入 JCS。

解析器必须在读取 JSON 时检测重复 Object Key。

重复 Key 必须拒绝。

不得采用“最后一个值覆盖前一个值”的解析策略。

不得采用“第一个值生效”的解析策略。

### 4.11.2 数字规范化

RFC 8785 JCS 的数字序列化规则是唯一规范。

整数和浮点数必须按照 ECMAScript Number 的可序列化语义处理。

示例：

| 输入 JSON 数字 | JCS 结果 | 说明 |
|---|---|---|
| `1` | `1` | 整数表示 |
| `1.0` | `1` | 与数值 1 等价 |
| `1e0` | `1` | 指数形式归一 |
| `-0` | `0` | 负零归一为零 |
| `-0.0` | `0` | 负零归一为零 |
| `0.000001` | `0.000001` | 采用 JCS 规定的最短表示 |
| `1e+21` | `1e+21` | 指数形式由 JCS 决定 |
| `9007199254740991` | `9007199254740991` | 安全整数上界 |
| `9007199254740992` | `9007199254740992` | 该值可表示，但不属于安全整数 |
| `9007199254740993` | 拒绝 | 超出可精确表达的整数输入范围 |

实现必须拒绝不能在解析过程中保持数值语义的输入。

协议字段中所有计数、预算、序号和 fencing token 均必须使用非负安全整数。

SHA、ID 和长整数标识必须使用字符串，不得使用 JSON Number。

### 4.11.3 时间戳规范化

JCS 本身不定义日期时间语义。

因此，所有时间戳必须在进入 JCS 前完成时间规范化。

本规范要求：

1. 时间戳必须是 RFC 3339 字符串。
2. 必须显式包含 `Z` 或数值 UTC Offset。
3. 必须能解析为有效 UTC 时间。
4. 必须转换为 UTC。
5. 规范输出必须以 `Z` 结尾。
6. 规范输出必须固定为三位毫秒小数。
7. 不得保留原始非 UTC Offset。
8. 不得使用本地时区。
9. 不得依赖操作系统默认时区。
10. 不得使用本地化日期格式。

精度处理：

- 输入精度恰好为毫秒时，直接保留。
- 输入精度少于毫秒时，右侧补零至三位。
- 输入精度超过毫秒时，必须拒绝。
- 不得截断。
- 不得四舍五入。
- 不得向上取整。

因此：

`2026-11-30T10:00:00+08:00`

规范化为：

`2026-11-30T02:00:00.000Z`

`2026-11-30T02:00:00Z`

规范化为：

`2026-11-30T02:00:00.000Z`

两者进入 JCS 后必须产生相同字节。

时间戳精度超过毫秒时，必须在 JCS 之前拒绝。

### 4.11.4 Unicode 规范化

本协议不执行 NFC、NFD、NFKC 或 NFKD。

Unicode 字符串按其输入 Unicode Scalar Value 序列处理。

不同 Unicode 序列即使视觉上相同，也不得被自动合并。

例如：

- U+00E9；
- U+0065 U+0301；

是不同输入字符串，JCS 字节结果也不同。

不得在哈希前执行大小写折叠。

不得执行全角半角转换。

不得执行语言相关字符转换。

不得执行 Emoji 变体选择器删除。

不得执行 ZWJ 删除。

### 4.11.5 JSON 字符串转义

字符串序列化必须完全遵循 RFC 8785。

控制字符必须按照 JCS 规定的 JSON 转义规则输出。

引号和反斜杠必须转义。

不需要转义的 Unicode 字符必须按 JCS 规定直接输出为 UTF-8。

不得因实现语言不同而选择不同的可选转义形式。

合法 Surrogate Pair 必须解析为对应 Unicode Scalar Value。

孤立 Surrogate 必须拒绝。

不得把非法 Unicode 替换为 U+FFFD 后继续计算。

### 4.11.6 Object Key 排序

所有 JSON Object Key 必须按照 RFC 8785 规定的 UTF-16 Code Unit 排序。

不得使用：

- Locale 排序；
- 数据库 Collation；
- Unicode Code Point 排序的自定义替代算法；
- 大小写不敏感排序；
- 自然语言字典排序。

重复 Object Key 必须在 JCS 之前拒绝。

### 4.11.7 Array 排序

JCS 不会自动排序 Array。

本规范仅对明确具有集合语义的 Array 在 JCS 之前排序。

排序规则：

| 字段 | 排序规则 |
|---|---|
| `constraints` | Unicode 字符串按 UTF-16 Code Unit 升序 |
| `compiled_memory` | `priority ASC`，再按 `record_id` UTF-16 升序 |
| `allowed_actions` | 字符串 UTF-16 升序 |
| `forbidden_actions` | 字符串 UTF-16 升序 |
| `task.scope` | 字符串 UTF-16 升序 |
| `task.out_of_scope` | 字符串 UTF-16 升序 |
| `evidence_manifest` | `evidence_id` UTF-16 升序 |

以下 Array 保持原始顺序：

- `task.acceptance_criteria`；
- 具有明确步骤顺序的 Test Plan；
- 具有因果顺序的事件列表；
- 任何在 Schema 或正文中声明为有序序列的 Array。

### 4.11.8 排序键重复

集合 Array 的排序键必须唯一。

具体要求：

- `compiled_memory.record_id` 必须唯一。
- `evidence_manifest.evidence_id` 必须唯一。
- `allowed_actions` 必须唯一。
- `forbidden_actions` 必须唯一。
- `constraints` 不允许重复。
- `task.scope` 不允许重复。
- `task.out_of_scope` 不允许重复。

如果排序主键重复：

- 不得使用第二个字段静默打破重复；
- 不得使用原始输入顺序决定结果；
- 不得依赖稳定排序实现；
- 必须拒绝 ContextPack。

`compiled_memory` 中 `priority` 可以重复，但 `record_id` 必须唯一。

`evidence_manifest` 中 `evidence_id` 必须唯一。

### 4.11.9 排除字段

以下字段不参与 `pack_hash`：

- `pack_hash` 本身；
- 传输层 HTTP Header；
- 接收时间；
- 日志时间；
- 传输重试计数；
- 仅供传输使用的 Trace Header；
- 非协议传输元数据。

除上述字段外，ContextPack Schema 中的所有字段均参与哈希。

不得通过私有字段扩展排除列表。

### 4.11.10 Hash 计算步骤

实现方必须严格按以下步骤执行：

1. 解析 ContextPack JSON。
2. 拒绝重复 Object Key。
3. 验证 JSON 数据模型。
4. 验证 ContextPack Schema。
5. 验证 Principal 与 Role 一致。
6. 验证集合排序键唯一。
7. 将所有时间戳规范化为 UTC 毫秒格式。
8. 对集合语义 Array 执行本节规定的排序。
9. 删除 `pack_hash` 字段。
10. 按 RFC 8785 JCS 生成规范 JSON 字符串。
11. 将规范 JSON 字符串编码为 UTF-8。
12. 计算 SHA-256。
13. 使用小写十六进制。
14. 添加前缀 `sha256:`。
15. 与输入 `pack_hash` 比较。
16. 不一致时拒绝 ContextPack。

定义：

`canonical_payload = JCS(normalized_pack_without_pack_hash)`

`pack_hash = "sha256:" + HEX_LOWER(SHA256(UTF8(canonical_payload)))`

### 4.11.11 Golden Test 要求

MA、Driver 和 SO 必须共享相同的 Golden Test 文件。

至少必须覆盖：

- 整数；
- 小数；
- 指数形式；
- 安全整数边界；
- 非安全整数拒绝；
- 正零；
- 负零；
- 不同 UTC Offset；
- UTC 等价时间；
- 毫秒精度；
- 超过毫秒精度拒绝；
- Unicode 组合字符；
- Emoji；
- ZWJ Emoji；
- 嵌套 Object；
- `null`；
- 空数组；
- 空对象；
- Object Key 顺序变化；
- 重复 Object Key；
- 相同排序主键；
- 不同 `record_id`；
- 不同 `evidence_id`；
- 字符串控制字符；
- 反斜杠；
- 引号；
- 孤立 Surrogate 拒绝。

### 4.11.12 Golden Test 向量表

下表中的 `canonical_json` 是规范输出字节对应的 UTF-8 文本。

| ID | 输入或变换 | 预期结果 |
|---|---|---|
| JCS-001 | `{"b":2,"a":1}` | `{"a":1,"b":2}` |
| JCS-002 | `{"a":1.0}` | `{"a":1}` |
| JCS-003 | `{"a":1e0}` | `{"a":1}` |
| JCS-004 | `{"a":-0}` | `{"a":0}` |
| JCS-005 | `{"a":-0.0}` | `{"a":0}` |
| JCS-006 | `{"a":null}` | `{"a":null}` |
| JCS-007 | `{"a":[]}` | `{"a":[]}` |
| JCS-008 | `{"a":{}}` | `{"a":{}}` |
| JCS-009 | `{"a":0.000001}` | `{"a":0.000001}` |
| JCS-010 | `{"a":1000000000000000}` | `{"a":1000000000000000}` |
| JCS-011 | `{"a":9007199254740991}` | 保持该安全整数文本 |
| JCS-012 | `{"a":9007199254740993}` | 拒绝 |
| JCS-013 | `{"a":1,"a":2}` | 拒绝重复 Key |
| JCS-014 | `{"a":"é"}` | 保留 U+00E9，不执行 NFC |
| JCS-015 | `{"a":"é"}` | 保留 U+0065 U+0301，与 JCS-014 不同 |
| JCS-016 | `{"a":"😀"}` | 保留 Emoji 对应 UTF-8 字符 |
| JCS-017 | `{"a":"line\nbreak"}` | 按 JCS 控制字符转义 |
| JCS-018 | `{"a":"quote\""}` | 引号按 JCS 转义 |
| JCS-019 | `{"a":"backslash\\"}` | 反斜杠按 JCS 转义 |
| JCS-020 | `{"a":true,"b":false}` | `{"a":true,"b":false}` |
| JCS-021 | `{"a":null,"b":0}` | `{"a":null,"b":0}` |
| JCS-022 | `{"a":1,"b":{"d":4,"c":3}}` | `{"a":1,"b":{"c":3,"d":4}}` |
| JCS-023 | `{"a":"2026-11-30T10:00:00+08:00"}` | 时间字段预处理后为 `{"a":"2026-11-30T02:00:00.000Z"}` |
| JCS-024 | `{"a":"2026-11-30T02:00:00Z"}` | 时间字段预处理后为 `{"a":"2026-11-30T02:00:00.000Z"}` |
| JCS-025 | 时间输入 `2026-11-30T02:00:00.123Z` | 接受并保持 `.123Z` |
| JCS-026 | 时间输入 `2026-11-30T02:00:00.1234Z` | 拒绝 |
| JCS-027 | `constraints` 为 `["z","a"]` | 排序后 `["a","z"]` |
| JCS-028 | `allowed_actions` 为 `["verdict","dispatch"]` | 排序后 `["dispatch","verdict"]` |
| JCS-029 | `compiled_memory` 中两个 `record_id` 相同 | 拒绝 |
| JCS-030 | `evidence_manifest` 中两个 `evidence_id` 相同 | 拒绝 |
| JCS-031 | `compiled_memory` priority 相同、record_id 不同 | 按 record_id 排序 |
| JCS-032 | `acceptance_criteria` 顺序变化 | Hash 必须变化 |
| JCS-033 | Object Key 输入顺序变化 | Hash 不变 |
| JCS-034 | `pack_hash` 值本身变化 | Hash 输入不变 |
| JCS-035 | 任一非排除字段变化 | Hash 必须变化 |
| JCS-036 | `expires_at` 变化 | Hash 必须变化 |
| JCS-037 | `principal.role` 变化 | Hash 必须变化且语义验证重新执行 |
| JCS-038 | `fencing_token` 变化 | Hash 必须变化 |
| JCS-039 | 空 Object Key | 按 JCS 正常处理 |
| JCS-040 | 孤立 UTF-16 Surrogate | 拒绝 |

### 4.11.13 Golden Test 跨语言验收

至少两个独立语言实现必须运行同一组 Golden Test。

第一实现和第二实现不得共享同一序列化代码库。

每个实现必须输出：

- Test ID；
- 输入数据；
- 规范化数据；
- JCS UTF-8 字节；
- SHA-256；
- Pass/Fail；
- 实现语言；
- Runtime 版本；
- RFC 8785 实现版本。

两个实现必须对每个向量产生逐字节相同的 JCS 输出。

两个实现必须对每个接受向量产生相同 SHA-256。

任意一个向量失败，ContextPack Hash Conformance 不通过。

不得通过只比较最终 Hash、忽略规范字节差异来替代 JCS 字节比较。

## 4.12 ContextPack 有效期

`expires_at` 必须晚于编译时刻。

`expires_at` 必须不晚于 Hop `deadline_at`。

ContextPack 过期后不得提交新的写操作。

ContextPack 过期后允许读取原有审计记录。

ContextPack 过期后必须重新编译才能产生新的 Decision。

## 4.13 ContextPack 重新编译条件

出现以下任一情况，必须重新编译：

- `state_version` 变化；
- Principal 变化；
- Role 变化；
- Capability 变化；
- Grant 被撤销；
- Lease 变化；
- fencing token 变化；
- Repository Anchor 变化；
- PR head SHA 变化；
- Evidence Manifest 变化；
- Budget 发生影响授权的变化；
- ContextPack 到期；
- Reviewer 审查对象变化；
- Recovery Record 解析结果变化。

旧 ContextPack 可以保留用于审计，但不得继续授权新的写操作。

## 4.14 ContextPack 编译接口

MA 必须提供等价于以下语义的编译接口：

`context_pack.compile`

输入：

- `work_item_id`；
- `hop_id`；
- `event_ref`；
- `principal_id`；
- `role`；
- `capability_ref`；
- `expected_state_version`；
- `budget_snapshot_ref`；
- `repository_anchor_ref`；
- `evidence_selection_policy`。

输出：

- 完整 ContextPack；
- `pack_hash`；
- `compiled_at`；
- `expires_at`；
- `compiler_version`；
- `source_record_refs`；
- `validation_receipt_id`。

MA 必须拒绝未经授权的 Principal 编译请求。

MA 必须拒绝将 Reviewer 的 Role 编译为 Implementer 的记忆 allowlist。

MA 必须拒绝未验证的 Repository Anchor。

MA 必须拒绝已撤销 Capability。

## 4.15 ContextPack 读取接口

ContextPack 读取必须校验：

- 调用 Principal；
- WorkItem 作用域；
- Hop 作用域；
- Role 作用域；
- ContextPack 状态；
- Capability 状态；
- Revoke 状态。

读取审计必须记录：

- `principal_id`；
- `role`；
- `context_id`；
- `work_item_id`；
- `hop_id`；
- `read_at`；
- `capability_id`；
- `grant_id`；
- `result_digest`。

## 4.16 ContextPack 与 Session 的关系

一个 ContextPack 只能绑定一个 Hop。

一个 Reviewer ContextPack 只能绑定 Reviewer Principal。

Session Rotation 不得改变 ContextPack 内容。

新的 Session 必须重新验证原 ContextPack 是否仍然有效。

Session Read 不得因 ContextPack 中存在某个 Evidence URI 就获得该 URI 的读取权限。

每次 URI 解析必须执行独立服务端授权。

## 4.17 ContextPack 失败处理

| 失败 | 处理 |
|---|---|
| Schema 无效 | 拒绝 |
| Hash 不匹配 | 拒绝并审计 |
| Principal 不匹配 | 拒绝并审计 |
| Role 不匹配 | 拒绝并审计 |
| Capability 无效 | 拒绝 |
| Grant 已撤销 | 拒绝 |
| ContextPack 过期 | 拒绝写操作 |
| Anchor 不匹配 | 重新获取权威 Anchor |
| Evidence 不可读 | 删除该 Evidence 或拒绝编译 |
| 排序键重复 | 拒绝编译 |
| JCS 不支持输入 | 拒绝编译 |
| 预算关系不成立 | 拒绝编译 |
| Lease/Token 空值组合非法 | 拒绝编译 |

# 5. Decision Protocol

## 5.1 定义

Decision 是 ChatGPT 对当前 Hop 提出的唯一顶层动作提议。

Decision 不直接执行。

Decision 不直接写入权威状态。

Decision 不构成 Grant。

Decision 不构成 Merge Authorization。

Decision 不构成 Sandbox Execution Receipt。

执行前必须经过：

1. Schema 验证。
2. 协议版本验证。
3. Hop 身份验证。
4. WorkItem 身份验证。
5. ContextPack Hash 验证。
6. FSM `state_version` 验证。
7. Principal 验证。
8. Capability 验证。
9. Grant 与 Revoke 验证。
10. Budget Reservation 验证。
11. Action 专属参数验证。
12. 幂等检查。
13. Lease 和 fencing 验证（适用时）。
14. 确定性执行授权。

任一验证失败，必须拒绝执行。

## 5.2 Decision 公共字段

| 字段 | 类型 | 必需 | 语义 |
|---|---|---:|---|
| `protocol_version` | string | 是 | `0.1` |
| `decision_id` | string | 是 | 唯一 Decision ID |
| `hop_id` | string | 是 | 所属 Hop |
| `work_item_id` | string | 是 | 所属 WorkItem |
| `pack_hash` | string | 是 | 对应 ContextPack Hash |
| `action` | enum | 是 | 封闭动作枚举 |
| `rationale` | string | 是 | 简短决策理由 |
| `input_refs` | array | 是 | 输入 Evidence 引用 |
| `expected_state_version` | integer | 是 | 预期 FSM 版本 |
| `budget_reservation` | object | 是 | 本动作预算预留 |
| `parameters` | object | 是 | 与 Action 一一对应的专属参数对象 |
| `requested_at` | timestamp | 是 | 决策提议时间 |

`decision_id` 在 WorkItem 命名空间内必须唯一。

`pack_hash` 必须与当前有效 ContextPack 完全一致。

`expected_state_version` 必须与 Hop Controller 当前版本一致。

`input_refs` 中每个引用必须存在于当前 ContextPack 的 Evidence Manifest，或者由本协议明确允许的当前 Hop 事件引用。

## 5.3 Action Registry

Action 枚举：

- `dispatch`
- `apply_patch_via_sandbox`
- `request_review`
- `verdict`
- `escalate`
- `stop`
- `record_progress`
- `wait_for_event`
- `request_replan`

Action Registry 是唯一 Action 定义来源。

每个 Action 必须具有：

- 唯一名称；
- 唯一参数 Schema；
- 允许提议角色；
- 唯一执行主体；
- 成功结果；
- 确定失败结果；
- 可重试失败结果；
- 未知结果处理；
- Hop Result 映射；
- Lease 处理；
- Budget 结算；
- 幂等规则；
- 状态版本规则。

## 5.3.1 Action 总表

| Action | 允许提议角色 | 执行者 | 成功事件 | 确定失败事件 | 未知结果 |
|---|---|---|---|---|---|
| `dispatch` | `coordinator` | Coordinator Controller | `hop.dispatched` | `replan.rejected` 或授权拒绝记录 | 查询原 Dispatch Receipt |
| `apply_patch_via_sandbox` | `implementer` | Sandbox Broker | `execution.completed` | `execution.failed` | `execution.unknown` |
| `request_review` | `coordinator` | Coordinator Controller | `review.requested` | `review.request.failed` | 查询原 Review Request |
| `verdict` | `reviewer` | Reviewer Controller | `review.completed` | `review.rejected` | 查询原 Review Receipt |
| `escalate` | `coordinator`, `implementer`, `reviewer`, `merge_gate` | FSM Controller | `escalation.requested`，之后可能 `work_item.escalated` | `escalation.rejected` | 查询原 Escalation Receipt |
| `stop` | `coordinator`, `implementer`, `reviewer` | Hop Controller | `hop.closed` | `stop.rejected` | 查询原 Hop Close Receipt |
| `record_progress` | `coordinator`, `implementer` | FSM Controller | `work_item.progressed` | `progress.rejected` | 查询原 Progress Receipt |
| `wait_for_event` | `coordinator`, `implementer`, `reviewer` | Hop Controller | `hop.yielded` | `wait.rejected` | 查询原 Yield Receipt |
| `request_replan` | `coordinator` | Coordinator Controller | `replan.requested` | `replan.rejected` | 查询原 Replan Receipt |

`merge_gate` 不属于可由 ChatGPT 生成 Decision 的普通角色。

Merge Gate 的合并授权由确定性 Merge Gate Controller 生成，不得通过 `verdict` 或 `dispatch` 冒充。

## 5.3.2 `dispatch`

必填参数：

- `target_role`；
- `task_ref`；
- `context_policy`。

`target_role` 只能是：

- `coordinator`；
- `implementer`；
- `reviewer`。

`task_ref` 必须引用已持久化 WorkItem Task 或已批准的子任务定义。

`context_policy` 必须引用受控 Context 编译策略。

Coordinator 不得通过 `dispatch`：

- 授予自己额外 Capability；
- 修改 Owner Ruling；
- 扩大 WorkItem Scope；
- 授予 Merge 权限；
- 将 Reviewer 变成 Implementer；
- 将 Implementer 变成 Reviewer；
- 使被撤销 Capability 重新有效；
- 访问其他 WorkItem 的私有 Session。

成功条件：

1. Coordinator Principal 有效。
2. `dispatch` Capability 有效。
3. 目标 Role 在当前 Grant 范围内。
4. 子任务不超出 Owner 批准 Scope。
5. Spawn Depth 不超限。
6. Budget 可预留。
7. 新 Hop 身份已持久化。
8. 新 ContextPack 编译策略已绑定。
9. Dispatch Receipt 已持久化。

成功后产生 `hop.dispatched`。

失败时产生拒绝记录，不得创建部分有效 Hop。

同一个 `dispatch_id` 重复提交必须返回原 Dispatch Receipt。

## 5.3.3 `apply_patch_via_sandbox`

本 Action 具有独立 Sandbox Execution Contract。

它不是任意 Shell 执行接口。

它不是 Git Push 接口。

它不是 PR 创建接口。

它不是 Merge 接口。

本 Action 的唯一语义是：

**在经过验证的隔离 Sandbox 工作树中，将一个不可变 Patch 应用于精确指定的 Base Commit，执行封闭 Test Plan，持久化执行产物和 Execution Receipt。**

本 Action 默认不创建 Commit，不 Push 分支，不创建 PR，不执行 Merge。

### 5.3.3.1 专属参数

`apply_patch_via_sandbox.parameters` 必须包含：

| 字段 | 类型 | 必需 | 约束 |
|---|---|---:|---|
| `repo` | string | 是 | GitHub `owner/name` |
| `base_sha` | string | 是 | 完整 Commit SHA |
| `patch_ref` | object | 是 | 不可变 Patch Artifact 引用 |
| `test_plan` | array | 是 | 封闭 Test Plan 步骤 |
| `lease_ref` | object | 是 | Lease ID 与 fencing token |
| `request_id` | string | 是 | 首次提交前生成的逻辑请求 ID |
| `sandbox_profile` | string | 是 | Broker 支持的受控 Profile |
| `timeout_seconds` | integer | 是 | 大于 0 且不超过剩余预算 |
| `working_tree_policy` | enum | 是 | 固定为 `clean_exact_base` |

### 5.3.3.2 Patch Reference 协议

`patch_ref` 是封闭对象：

| 字段 | 类型 | 必需 | 语义 |
|---|---|---:|---|
| `kind` | enum | 是 | `git_blob` 或 `ma_artifact` |
| `uri` | string | 是 | 不可变 Artifact 定位 |
| `sha256` | string | 是 | Patch 原始字节 SHA-256 |
| `size_bytes` | integer | 是 | 精确字节数 |
| `media_type` | string | 是 | `text/x-diff` |
| `encoding` | enum | 是 | `utf-8` |
| `artifact_id` | string/null | 是 | MA Artifact ID；`ma_artifact` 时必需 |

Patch Reference 必须指向不可变内容。

可变 URL、分支名、文件路径、Issue 正文或自然语言说明不能单独作为 Patch Reference。

`git_blob` 必须解析为 Git Blob 对象。

`ma_artifact` 必须解析为 MA 已持久化 Artifact。

解析后必须读取完整字节内容。

Broker 必须验证：

`SHA256(patch_bytes) == patch_ref.sha256`

Broker 必须验证：

`len(patch_bytes) == patch_ref.size_bytes`

Broker 必须验证 Patch 格式与 `media_type` 一致。

Broker 必须拒绝截断、损坏、二进制伪装、路径穿越和不受支持的 Patch 格式。

Patch Artifact 一旦绑定 `request_id`，其内容不得更换。

### 5.3.3.3 Base SHA 与工作树前置条件

Sandbox Broker 必须：

1. 从指定 `repo` 获取或验证 Git 对象。
2. 验证 `base_sha` 是完整 Commit SHA。
3. 验证 Commit 属于指定 `repo`。
4. 验证工作树从该 `base_sha` 创建。
5. 验证工作树初始状态 clean。
6. 验证不存在未提交文件。
7. 验证不存在未跟踪文件。
8. 验证不存在 Submodule 状态漂移。
9. 验证不存在未声明的 Git LFS 内容缺失。
10. 验证工作树当前 HEAD 等于 `base_sha`。
11. 验证 Lease 和 fencing token 有效。
12. 验证 Patch SHA-256。
13. 验证 Patch 应用目标未超出授权 Scope。

工作树必须满足：

`HEAD == base_sha`

`git status --porcelain == empty`

Patch 应用前如果工作树不满足上述条件，必须拒绝执行。

Broker 不得通过自动 stash、自动 reset、自动 clean 或自动 rebase 掩盖初始状态不一致。

### 5.3.3.4 Patch 应用语义

Patch 必须应用到 `base_sha` 的干净工作树。

Patch 必须作为单一逻辑操作应用。

Patch 不能被部分应用后报告成功。

Patch 应用失败时，Broker 必须保存失败回执和工作树诊断证据。

Broker 不得自动选择不同的 Base SHA。

Broker 不得自动把 Patch 重定向到其他分支。

Broker 不得忽略 Patch 冲突。

Broker 不得删除 Patch 中未声明的文件。

Broker 不得扩大 Patch 的文件范围。

Broker 必须验证最终变更文件列表不超出 Task Scope。

### 5.3.3.5 Test Plan 结构

`test_plan` 是有序步骤数组。

每一步是封闭对象：

| 字段 | 类型 | 必需 | 语义 |
|---|---|---:|---|
| `step_id` | string | 是 | Test Step 唯一 ID |
| `kind` | enum | 是 | `command`, `test_suite`, `policy_check` |
| `profile` | string | 是 | Broker 允许的执行 Profile |
| `argv` | array | 条件必需 | 命令参数数组，不允许 Shell 拼接 |
| `suite_id` | string | 条件必需 | 受控 Test Suite ID |
| `required` | boolean | 是 | 是否为成功必要条件 |
| `timeout_seconds` | integer | 是 | 步骤超时 |
| `working_directory` | string | 是 | 相对仓库根目录的路径 |

`kind=command` 时：

- `argv` 必须存在；
- `argv` 不得为空；
- `suite_id` 必须为 `null`；
- 不得使用 Shell 字符串解释器；
- 不得执行未授权的命令。

`kind=test_suite` 时：

- `suite_id` 必须存在；
- `argv` 必须为 `null`；
- `suite_id` 必须属于 Broker 注册表。

`kind=policy_check` 时：

- `suite_id` 必须存在；
- `argv` 必须为 `null`；
- `suite_id` 必须属于 Broker 注册表。

Test Plan 的数组顺序就是执行顺序。

Broker 必须按数组顺序执行步骤。

前一步失败时，后续步骤不得继续执行，除非该步骤明确标记为非必需且 Broker 策略允许继续。

至少一个步骤必须为 `required=true`。

所有必需步骤都成功时，Test Plan 才可判定为通过。

### 5.3.3.6 命令执行限制

`argv` 是参数数组，不是 Shell 命令文本。

Broker 必须使用不经 Shell 展开的进程执行接口。

禁止：

- `sh -c`；
- `bash -c`；
- PowerShell 任意脚本字符串；
- 动态拼接命令；
- 命令替换；
- 未授权网络访问；
- 读取宿主机凭据；
- 修改 Sandbox 外部文件；
- 写入受保护分支；
- 直接 Merge。

如果某个 Test Suite 必须使用 Shell，必须由 Broker 预先登记为固定 Test Suite，不能由 Decision 传入任意 Shell 脚本。

### 5.3.3.7 Commit 与 Push 语义

`apply_patch_via_sandbox` 默认：

- MUST NOT 创建 Git Commit；
- MUST NOT Push；
- MUST NOT 创建 Pull Request；
- MUST NOT 更新远端 Branch；
- MUST NOT Merge；
- MUST NOT 修改受保护默认分支。

成功结果是 Sandbox 中可持久化的 Patch Result Artifact。

如果后续需要 Commit 或 Push，必须使用单独的、经授权的 Publication Action 和 Publication Broker。

Sandbox 工作树结果不得被解释为 GitHub 已有 Commit。

`result_tree_sha` 是结果 Git Tree SHA，不是 Commit SHA。

Broker 不得伪造 `head_sha` 来代表尚未创建的 Commit。

### 5.3.3.8 Lease Reference 解析

`lease_ref` 是封闭对象：

| 字段 | 类型 | 必需 | 语义 |
|---|---|---:|---|
| `lease_id` | string | 是 | Lease Store 中的唯一 Lease ID |
| `fencing_token` | integer | 是 | Broker 当前要求的 Token |
| `resource_id` | string | 是 | Lease 所保护的资源 |
| `holder_principal_id` | string | 是 | 当前 Lease Holder |

Broker 必须通过 Lease Store 解析 `lease_id`。

Broker 不得仅相信 Decision 提供的 `fencing_token`。

Broker 必须验证：

- Lease 存在；
- Lease 未撤销；
- Lease 未过期；
- Resource 匹配；
- Holder Principal 匹配；
- Token 等于当前 Token；
- 当前 Grant 仍然有效；
- Revoke 未生效。

任一条件不成立，必须拒绝执行。

### 5.3.3.9 Request ID 生成与绑定

`request_id` 由 SO Execution Gateway 在首次接受有效 Sandbox Execution Decision 时生成。

如果 Decision 已携带 `request_id`，SO 必须验证其来源和首次绑定记录。

Driver 不得自行生成并覆盖已存在的 `request_id`。

Sandbox Broker 不得生成替代 `request_id`。

SO 必须在向 Broker 提交请求之前持久化：

- `request_id`；
- `decision_id`；
- `hop_id`；
- `work_item_id`；
- `payload_digest`；
- `patch_ref.sha256`；
- `base_sha`；
- `lease_id`；
- `fencing_token`；
- `created_at`；
- `status=accepted`。

唯一约束：

`UNIQUE(request_id)`

SO 必须在同一事务中创建 Outbox 记录。

Broker 必须将 `request_id` 作为所有查询、回执和恢复的主关联键。

### 5.3.3.10 Sandbox Execution Receipt

成功、失败和未知结果都必须产生 Receipt。

Receipt 至少包含：

| 字段 | 类型 | 必需 | 语义 |
|---|---|---:|---|
| `receipt_id` | string | 是 | 唯一 Receipt ID |
| `request_id` | string | 是 | 原始请求 ID |
| `execution_id` | string | 是 | Broker 执行 ID |
| `repo` | string | 是 | 仓库 |
| `base_sha` | string | 是 | 应用基线 |
| `patch_sha256` | string | 是 | Patch 内容摘要 |
| `payload_digest` | string | 是 | 原请求摘要 |
| `result` | enum | 是 | `completed`, `failed`, `unknown` |
| `result_tree_sha` | string/null | 是 | 成功结果 Tree SHA |
| `changed_files` | array | 是 | 实际修改文件清单 |
| `test_results` | array | 是 | 每个 Test Step 的结果 |
| `started_at` | timestamp | 是 | 执行开始时间 |
| `finished_at` | timestamp/null | 是 | 执行结束时间 |
| `sandbox_profile` | string | 是 | 使用的 Profile |
| `lease_id` | string | 是 | 使用的 Lease |
| `fencing_token` | integer | 是 | 执行时验证的 Token |
| `broker_id` | string | 是 | Broker 身份 |
| `artifact_refs` | array | 是 | 持久化产物引用 |
| `error_code` | string/null | 是 | 失败原因 |
| `receipt_digest` | string | 是 | Receipt 内容摘要 |

Receipt 必须不可变。

Receipt 必须由 Broker 身份签名或由受信任的 SO Receipt Gateway 认证。

### 5.3.3.11 产物持久化和读取权限

Sandbox Broker 必须将以下产物持久化到受控 Artifact Store：

- 原始 Patch；
- Patch 验证结果；
- Base SHA 验证结果；
- Changed Files Manifest；
- Test Plan；
- 每个 Test Step 的执行结果；
- 标准输出；
- 标准错误；
- 结果 Tree；
- Execution Receipt；
- 失败诊断（如适用）。

产物必须具有不可变内容地址或等价不可变版本 ID。

每个 Artifact 必须有 SHA-256。

读取 Artifact 必须经过 Principal、Role、WorkItem、Hop 和 Capability 授权。

Reviewer 只能读取被明确授权的审查 Artifact。

Reviewer 不得读取 Implementer 的原始 Session Transcript。

## 5.3.3.12 超时、崩溃与恢复

提交请求后超时，不代表执行失败。

Broker 崩溃后，SO 必须使用原始 `request_id` 查询。

SO 不得创建新 `request_id`。

如果 Broker 可以确认执行已完成，必须返回原 Receipt。

如果 Broker 可以确认执行失败，必须返回原失败 Receipt。

如果 Broker 无法确认，必须进入 `execution.unknown` 并创建 §3.4 Recovery Record。

如果 Broker 确认请求尚未启动，必须产生 `confirmed_not_started` 恢复证据。

只有 `confirmed_not_started` 且原请求已被确定性关闭时，Hop Controller 才可以授权新的逻辑执行尝试。

新的逻辑执行尝试必须创建新的 Decision 和新的 `request_id`，并保留原请求因果链。

## 5.3.3.13 成功判定

`apply_patch_via_sandbox` 成功必须同时满足：

- Patch Reference 已验证；
- Patch SHA-256 匹配；
- Base SHA 匹配；
- 初始工作树 clean；
- Lease 有效；
- fencing token 有效；
- Patch 完整应用；
- Changed Files 未超出 Scope；
- 所有 required Test Step 成功；
- 结果 Artifact 已持久化；
- Execution Receipt 已持久化；
- Receipt Digest 可复算；
- `request_id` 与原始请求一致。

缺少任一条件，不得产生 `execution.completed`。

## 5.3.4 `request_review`

必填参数：

- `pr_number`；
- `head_sha`；
- `reviewer_role`；
- `review_scope`；
- `review_request_id`。

`reviewer_role` 固定为 `reviewer`。

Review 必须针对准确 head SHA。

Reviewer Principal 必须独立。

Reviewer Session 必须独立。

Reviewer Capability 必须独立。

Review 请求必须通过 SO Session Authorization 和 MA ContextPack Allowlist 双重验证。

Review 请求失败必须产生 `review.request.failed`。

不得把失败映射成 `review.requested`。

相同 `review_request_id` 重复提交必须返回原 Review Request Receipt。

## 5.3.5 `verdict`

必填参数：

- `verdict`；
- `reviewed_head_sha`；
- `evidence_refs`；
- `findings`。

`verdict` 枚举：

- `approve`；
- `request_changes`；
- `reject`。

Reviewer 只能提交 Verdict，不能授权 Merge。

如果当前 PR head SHA 与 `reviewed_head_sha` 不一致，Verdict 必须失效。

Reviewer 必须使用独立 Principal。

Reviewer 必须使用独立 Session。

Reviewer 必须使用独立 ContextPack。

Reviewer 不得读取 Implementer 原始会话。

Reviewer Verdict 必须绑定：

- `work_item_id`；
- `pr_number`；
- `reviewed_head_sha`；
- `reviewer_principal_id`；
- `reviewer_session_id`；
- `context_pack_hash`；
- `reviewed_at`；
- `evidence_refs`。

## 5.3.6 `escalate`

必填参数：

- `reason_code`；
- `evidence_refs`；
- `required_authority`。

Escalate 是升级请求，不是终态写入。

FSM Controller 必须验证：

- 提议者身份；
- 升级权限；
- 原因代码；
- Evidence；
- 接管主体；
- 未解决执行状态；
- 当前 State Version。

成功后先产生 `escalation.requested`。

只有 §7.3 TerminalPredicate 全部满足时，FSM Terminal Controller 才能写入 `ESCALATED`。

拒绝时产生 `escalation.rejected`。

## 5.3.7 `stop`

必填参数：

- `terminal_reason`；
- `terminal_evidence_refs`。

Stop 只能结束当前 Hop 或请求终止。

Stop 不得直接产生 `MERGED`、`ESCALATED` 或 `ABANDONED`。

Stop 不得释放未知执行仍可能使用的 Lease。

Stop 不得删除 Recovery Record。

Stop 不得覆盖未结算 Budget Reservation。

拒绝时产生 `stop.rejected`。

## 5.3.8 `record_progress`

必填参数：

- `state_delta`；
- `evidence_refs`。

只能修改当前角色被授权写入的字段。

禁止覆盖权威 GitHub 状态。

禁止修改 Terminal State。

禁止修改 Owner Grant。

禁止修改 Capability Scope。

Progress 更新必须使用预期 State Version 执行 CAS。

成功产生 `work_item.progressed`。

拒绝产生 `progress.rejected`。

## 5.3.9 `wait_for_event`

必填参数：

- `event_filter`；
- `deadline_at`。

当前 Hop 结束为 `yielded`。

等待期间不得占用无限期活动执行 Lease。

`deadline_at` 不得晚于 Hop Budget Deadline。

`event_filter` 必须只引用 Event Registry 中的事件类型。

等待超时后必须查询原始等待记录。

等待超时不得创建新的执行请求。

成功产生 `hop.yielded`。

拒绝产生 `wait.rejected`。

## 5.3.10 `request_replan`

必填参数：

- `blocker_refs`；
- `proposed_scope`。

必须由 Coordinator 处理。

不得自动扩大 Owner 授权范围。

不得修改 Owner Ruling。

不得为自己授予 Capability。

不得为 Reviewer 授予 Implementer 权限。

成功产生 `replan.requested`。

拒绝产生 `replan.rejected`。

## 5.4 Budget Reservation

### 5.4.1 原始字段

Budget Reservation 不再只是 Decision 中的四个数字。

每个 Reservation 必须具有持久化记录。

| 字段 | 类型 | 必需 | 语义 |
|---|---|---:|---|
| `reservation_id` | string | 是 | 全局唯一 Reservation ID |
| `decision_id` | string | 是 | 所属 Decision |
| `hop_id` | string | 是 | 所属 Hop |
| `work_item_id` | string | 是 | 所属 WorkItem |
| `input_tokens_reserved` | integer | 是 | 预留输入 Token |
| `output_tokens_reserved` | integer | 是 | 预留输出 Token |
| `tool_calls_reserved` | integer | 是 | 预留工具调用 |
| `execution_actions_reserved` | integer | 是 | 预留执行动作 |
| `input_tokens_actual` | integer | 是 | 实际输入 Token |
| `output_tokens_actual` | integer | 是 | 实际输出 Token |
| `tool_calls_actual` | integer | 是 | 实际工具调用 |
| `execution_actions_actual` | integer | 是 | 实际执行动作 |
| `status` | enum | 是 | `reserved`, `settled`, `released` |
| `created_at` | timestamp | 是 | 创建时间 |
| `settled_at` | timestamp/null | 是 | 结算时间 |
| `released_at` | timestamp/null | 是 | 释放时间 |
| `payload_digest` | string | 是 | Reservation 请求摘要 |

唯一约束：

`UNIQUE(reservation_id)`

`UNIQUE(decision_id)`

同一 Decision 只能有一个 Reservation。

### 5.4.2 Reservation 状态

合法状态：

```text
reserved
   |
   +---- actual usage recorded ----> settled
   |
   +---- Decision rejected before execution ----> released
```

禁止：

- `settled → reserved`；
- `released → reserved`；
- `settled → released`；
- `released → settled`。

需要再次执行时，必须创建新的 Decision 和新的 Reservation。

### 5.4.3 原子预留

预留必须在 Decision 被接受之前完成。

Reservation 创建和预算余额扣减必须原子提交。

同一个 `decision_id` 重复提交必须返回原 Reservation。

不得重复预留。

如果余额不足，Decision 必须拒绝。

不得创建负余额。

不得先执行再补记 Reservation。

### 5.4.4 Decision 拒绝时释放

如果 Decision 在外部执行开始前被拒绝：

1. Reservation 必须从 `reserved` 原子转换为 `released`。
2. 释放量等于全部未使用预留量。
3. `released_at` 必须持久化。
4. 不得增加实际使用量。
5. 必须记录拒绝原因。
6. 重复拒绝必须返回同一释放回执。

如果外部执行已经开始，不得仅因后续状态冲突就释放全部 Reservation。

### 5.4.5 Unknown 结果的预算结算

`execution.unknown` 不得自动释放执行动作预算。

已发生的工具调用必须计入实际使用量。

执行动作在外部系统已接受请求时必须计入实际使用量。

未知执行的最终资源消耗无法确认时：

- 已确认发生的用量记入 actual；
- 无法确认的用量继续保持 reserved；
- Recovery Record 解决后再结算剩余部分；
- 到期升级不自动释放可能已经消耗的资源。

### 5.4.6 部分执行失败

部分执行失败时：

- 已实际发生的工具调用计入 actual；
- 已实际发生的执行动作计入 actual；
- 未发生的预留量释放；
- Reservation 最终进入 `settled`；
- 失败结果必须关联 Execution Receipt；
- 不得把失败执行记为零使用量。

### 5.4.7 Token 超过 Reservation

如果模型实际 Token Usage 超过 Reservation：

1. 以 Provider 返回的实际 Usage 为准。
2. 记录超额实际用量。
3. 禁止继续创建新 Decision。
4. 触发 `budget.exceeded`。
5. 将 Hop 标记为需要预算处置。
6. 不得篡改 Provider Usage。
7. 不得将超额用量裁剪为 Reservation 上限。
8. 由 Budget Controller 记录超额债务。
9. 只有 Owner Authority 或预算策略允许时，才可增加未来预算。

### 5.4.8 Reservation 唯一关联

实际用量记录必须关联：

- `reservation_id`；
- `decision_id`；
- `hop_id`；
- `work_item_id`；
- `usage_receipt_id`；
- `usage_source`；
- `recorded_at`。

不得仅通过 `hop_id` 将用量归入 Reservation。

不得通过模型自述填充实际 Token Usage。

### 5.4.9 结算责任

| 预算维度 | 计量主体 | 核验来源 |
|---|---|---|
| Input Tokens | Driver | Model Provider Usage Receipt |
| Output Tokens | Driver | Model Provider Usage Receipt |
| Tool Calls | SO Tool Gateway | 工具调用审计日志 |
| Execution Actions | Hop Controller | Action Execution Receipt |
| Wall Time | Hop Controller | 单调时钟 |
| Fix Rounds | FSM Controller | WorkItem State Store |
| Spawn Depth | Coordinator Controller | Dispatch Receipt |

Driver 不得自行调整 SO Tool Gateway 的调用计数。

Coordinator 不得自行修改 Fix Round 计数。

## 5.5 非法动作与未知字段

协议采用 fail-closed。

以下情况 MUST 拒绝：

- 未知 `action`；
- 未知顶层字段；
- 当前 Action 参数 Schema 未声明的字段；
- 缺失必填字段；
- 字段类型错误；
- 未授权角色提交动作；
- ContextPack Hash 不一致；
- FSM 版本过期；
- Capability 过期；
- Grant 已撤销；
- 预算不足；
- 幂等冲突；
- Lease 无效；
- fencing token 过期；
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
| `GRANT_REVOKED` | Grant 已撤销 |
| `PACK_HASH_MISMATCH` | ContextPack 不匹配 |
| `STATE_VERSION_CONFLICT` | FSM 版本冲突 |
| `BUDGET_EXCEEDED` | 预算超限 |
| `BUDGET_RESERVATION_CONFLICT` | Reservation 冲突 |
| `IDEMPOTENCY_CONFLICT` | 幂等冲突 |
| `STALE_FENCING_TOKEN` | 栅栏令牌过期 |
| `LEASE_INVALID` | Lease 无效 |
| `ANCHOR_MISMATCH` | SHA Anchor 不匹配 |
| `EXECUTION_UNKNOWN` | 执行结果未知 |
| `PATCH_DIGEST_MISMATCH` | Patch 内容摘要不匹配 |
| `PATCH_BASE_MISMATCH` | Patch Base SHA 不匹配 |
| `TEST_PLAN_INVALID` | Test Plan 不合法 |
| `SESSION_ACCESS_DENIED` | Session 读取被拒绝 |

拒绝动作不得产生其对应的业务成功事件。

拒绝记录本身必须可审计。

## 5.6 Action 参数封闭性

每个 Action 必须拥有独立的 `parameters` Schema。

禁止所有 Action 共用字段全集对象。

禁止通过 `if/then` 只检查必填字段、却允许其他 Action 参数混入。

必须采用 `oneOf` 或等价的互斥结构，使每个 Action 与专属参数对象一一匹配。

每个专属参数对象必须设置：

`additionalProperties: false`

每个专属参数对象必须具有自己的 `required` 列表。

每个专属参数对象不得引用另一个 Action 的字段定义，除非引用的是明确的公共、不可执行基础类型。

Action 字段和参数字段不得互相覆盖。

未知 Action 必须拒绝。

未知参数字段必须拒绝。

## 5.7 Decision 接受与执行边界

Decision 接受表示协议层认可该提议具备执行资格。

Decision 接受不表示外部动作已经发生。

Action 执行成功必须以 Execution Receipt 或等价确定性回执为准。

Action Result 持久化后，Hop Controller 才能推进 Hop FSM。

Terminal Writer 必须独立判断 WorkItem 终态。

# 6. Hop Lifecycle

## 6.1 七个阶段

Hop 必须按以下七个阶段运行。

| 阶段 | 阶段标识 | 进入条件 | 退出条件 |
|---|---|---|---|
| 1 | `event_accepted` | Event Schema、身份、幂等和持久化验证成功 | Event 投递已被目标消费者接受 |
| 2 | `hop_claimed` | Coordinator 或指定执行角色获得有效 Lease | Principal、Capability、Grant 和 Budget 验证完成 |
| 3 | `context_compiled` | 身份和权限验证通过 | ContextPack 已持久化且 JCS Hash 验证成功 |
| 4 | `decision_proposed` | ChatGPT 收到有效 ContextPack | 一个有效 Decision 已提交 |
| 5 | `action_authorized` | Decision Schema 和专属参数验证通过 | 确定性执行面完成授权和 Reservation |
| 6 | `action_executed` | Action 已授权并提交执行 | Action Result 已确认，或转入 `execution.unknown` Recovery |
| 7 | `hop_closed` | Action Result 已持久化或 Hop 已合法 Yield/Blocked | Hop Result、Budget、Lease 和未决动作已结算 |

Hop 不得跳过阶段。

恢复流程可以从持久化阶段重新进入，但不得伪造未发生阶段的完成记录。

### 6.1.1 阶段 1：Event Accepted

进入条件：

- Event Schema 有效；
- Event Type 已登记；
- Source 已认证；
- WorkItem 存在；
- 幂等键有效；
- Event Body 已持久化。

退出条件：

- 目标消费者已接受 Event；
- 消费者已持久化待处理记录；
- Event Delivery State 已更新为 `delivered`。

不得在 Event 尚未持久化时启动 Hop。

### 6.1.2 阶段 2：Hop Claimed

进入条件：

- Coordinator 或目标角色已被授权；
- WorkItem 未终结；
- 当前没有冲突的有效执行 Lease；
- Lease 已持久化；
- fencing token 已签发。

退出条件：

- Principal 验证成功；
- Role 验证成功；
- Capability 验证成功；
- Grant 验证成功；
- Revoke 检查成功；
- Budget Reservation 可以建立。

Lease Claim 必须具备幂等键。

重复 Claim 不得产生两个有效 Lease。

### 6.1.3 阶段 3：Context Compiled

进入条件：

- Hop Claim 有效；
- Principal 和 Role 已验证；
- Context Compiler 可访问授权数据。

退出条件：

- ContextPack 已编译；
- ContextPack 已持久化；
- Schema 验证通过；
- 语义验证通过；
- JCS Hash 验证通过；
- ContextPack 未过期。

ContextPack 编译失败时不得向模型提交部分 Context。

### 6.1.4 阶段 4：Decision Proposed

进入条件：

- Driver 已取得 ContextPack；
- ContextPack Hash 与持久化记录一致；
- Session 与 Principal 绑定有效。

退出条件：

- Decision 已提交；
- Decision Schema 有效；
- Decision 与当前 Hop 绑定；
- Decision 与当前 `state_version` 绑定。

模型未输出有效 Decision 时，不得把自然语言片段自动转换为 Action。

### 6.1.5 阶段 5：Action Authorized

进入条件：

- Decision 已持久化；
- Action Schema 验证成功。

退出条件：

- Capability 验证成功；
- Budget Reservation 成功；
- 幂等检查成功；
- Lease 验证成功（适用时）；
- fencing token 验证成功（适用时）；
- 执行请求已持久化。

授权失败时必须产生拒绝回执。

授权失败不得产生业务成功 Event。

### 6.1.6 阶段 6：Action Executed

进入条件：

- Action 已确定性授权；
- 执行请求已持久化；
- 执行 Outbox 已创建。

退出条件：

- Action 成功且 Receipt 已持久化；
- Action 确定失败且 Receipt 已持久化；
- 或 Action 结果未知且 Recovery Record 已持久化。

外部执行请求一旦提交，不得因客户端超时而推断其未发生。

### 6.1.7 阶段 7：Hop Closed

进入条件：

- Action Result 已确认；
- 或 Hop 被合法 Yield；
- 或 Hop 被合法 Block；
- 或 Hop 达到 Budget Exhausted；
- 或 Hop 确定失败。

退出条件：

- 唯一 Hop Result 已持久化；
- Budget Reservation 已结算或保持受控 Recovery 状态；
- Lease 已释放或合法转移；
- Pending Action 已处理；
- Outbox Event 已持久化；
- Hop Close Receipt 已持久化。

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

Hop Result 不等于 WorkItem Terminal State。

Hop Result 不得包含 `MERGED`、`ESCALATED` 或 `ABANDONED`。

## 6.3 Hop 状态转移表

允许的 Hop FSM 转移：

| 当前阶段 | 下一阶段 | 触发条件 | 必需持久化记录 |
|---|---|---|---|
| `event_accepted` | `hop_claimed` | Lease Claim 成功 | Lease Receipt |
| `hop_claimed` | `context_compiled` | ContextPack 编译成功 | ContextPack Receipt |
| `context_compiled` | `decision_proposed` | Driver 收到 ContextPack | Session Receipt |
| `decision_proposed` | `action_authorized` | Decision 验证成功 | Decision Authorization Receipt |
| `action_authorized` | `action_executed` | 执行请求已提交 | Execution Request Receipt |
| `action_executed` | `hop_closed` | Action Result 已确认 | Action Result Receipt |
| `action_executed` | `hop_closed` | 结果未知且 Recovery Record 已建立 | Recovery Record |
| `hop_claimed` | `hop_closed` | 权限或预算拒绝且未产生副作用 | Rejection Receipt |
| `context_compiled` | `hop_closed` | ContextPack 失效或编译拒绝 | Compile Rejection Receipt |
| `decision_proposed` | `hop_closed` | Decision Schema 或权限拒绝 | Decision Rejection Receipt |
| `action_authorized` | `hop_closed` | 外部执行前确定失败 | Authorization Failure Receipt |

禁止的阶段转移：

| 当前阶段 | 禁止下一阶段 | 原因 |
|---|---|---|
| `event_accepted` | `context_compiled` | 尚未 Claim |
| `event_accepted` | `action_executed` | 未完成身份、上下文和授权 |
| `hop_claimed` | `action_executed` | 缺少 ContextPack 和 Decision |
| `context_compiled` | `action_executed` | 缺少 Decision 授权 |
| `decision_proposed` | `action_executed` | 缺少确定性授权 |
| `action_executed` | `context_compiled` | 当前执行结果未关闭 |
| `hop_closed` | 任意活动阶段 | Hop 不可重新打开 |

每次阶段转移必须增加 `hop_state_version`。

阶段转移必须通过原子 CAS。

## 6.4 Hop 唯一终结结果

同一 `hop_id` 只能写入一次终结结果。

必须满足：

`UNIQUE(hop_id)`

且：

`COUNT(terminal_result WHERE hop_id = X) = 1`

终结结果一旦提交不可修改。

如果需要继续执行，必须创建新的 Hop。

新 Hop 必须引用前一 Hop 的 `result_ref`。

新 Hop 必须有新的 `hop_id`。

新 Hop 必须重新编译 ContextPack。

新 Hop 必须重新验证 Capability 和 Budget。

不得将原 Hop 从 `hop_closed` 重新置为活动状态。

## 6.5 Hop Closed 判定

定义：

`HopClosed = PersistedResult AND BudgetSettledOrRecoveryOwned AND LeaseReleasedOrTransferred AND PendingActionsResolved AND OutboxDurable`

其中：

- `PersistedResult`：Hop Result 已持久化。
- `BudgetSettledOrRecoveryOwned`：预算已结算，或未知执行相关 Reservation 仍由 Recovery Controller 持久化接管。
- `LeaseReleasedOrTransferred`：Lease 已释放，或已通过合法转移交给下一责任主体。
- `PendingActionsResolved`：不存在未登记的执行请求。
- `OutboxDurable`：需要发送的结果 Event 已持久化到 Outbox。

当 Recovery Record 为 `open` 时，Hop 可以以 `blocked` 关闭，但不得将相关预算错误地标记为已全部结算。

## 6.6 execution.unknown 的 Hop 处理

当 Action 进入 `execution.unknown`：

1. 当前 Hop 不得进入 `completed`。
2. 不得直接重放外部副作用。
3. 保留原始 `request_id`。
4. 保留原始 `payload_digest`。
5. 创建 Recovery Record。
6. 记录 `unknown_since`。
7. 记录 `recovery_deadline_at`。
8. 交由 Execution Recovery Controller 持续查询。
9. Hop 可以进入 `blocked`。
10. Hop Close Receipt 必须引用 Recovery Record。
11. Budget Reservation 未结算部分必须继续保留。
12. 旧执行 Lease 只能按 §6.7 安全处理。
13. Recovery 完成后必须创建新 Hop 或恢复允许的后续阶段。
14. 不得直接修改旧 Hop 的终结结果。

## 6.7 Lease 释放与转移

Lease 必须具有：

| 字段 | 类型 | 语义 |
|---|---|---|
| `lease_id` | string | Lease 唯一 ID |
| `work_item_id` | string | WorkItem |
| `holder_principal_id` | string | 当前持有者 |
| `resource_id` | string | 被保护资源 |
| `fencing_token` | integer | 单调递增令牌 |
| `issued_at` | timestamp | 签发时间 |
| `expires_at` | timestamp | 到期时间 |
| `status` | enum | `active`, `released`, `expired`, `revoked` |

规则：

1. 同一 WorkItem 同时只能有一个有效执行 Lease。
2. Lease 续期必须通过 Broker。
3. 续期不能改变 fencing token。
4. 释放 Lease 必须持久化。
5. 转移 Lease 必须先使旧持有者失效，再激活新持有者。
6. 新 Lease 必须使用更大的 fencing token。
7. 旧 Token 的所有写入必须被拒绝。
8. 超时不能自动证明旧执行进程已经停止。
9. `execution.unknown` 时不得仅凭 Lease 过期重新执行原请求。
10. Recovery Controller 可以在更高 Token 下接管查询任务。
11. Recovery Controller 的接管权限不包含重新执行 Patch。
12. Lease Revoke 必须立即阻止后续写入。

Publication fencing：

`AcceptPublication = Token == CurrentFencingToken AND LeaseValid AND PrincipalAuthorized AND GrantValid AND NOT Revoked`

不满足条件必须返回 `STALE_FENCING_TOKEN`、`LEASE_INVALID` 或 `CAPABILITY_INVALID`。

Lease 释放不能由 ChatGPT 的自然语言声明触发。

## 6.8 Lease Transfer 原子性

Lease Transfer 必须作为单个原子状态转移执行。

必须同时完成：

- 旧 Lease 状态失效；
- 旧 Holder 权限失效；
- fencing token 增加；
- 新 Lease 创建；
- 新 Holder 绑定；
- 新 Lease 到期时间设置；
- Transfer Receipt 持久化。

任一步失败，整个 Transfer 不得部分生效。

如果数据库无法提供跨记录事务，必须使用等价的单一 Lease Aggregate 或可恢复 Saga，并确保任何中间态都拒绝写入。

## 6.9 Hop 恢复

Hop Controller 重启后必须：

1. 查询所有非终结 Hop。
2. 验证当前 WorkItem State Version。
3. 验证活动 Lease。
4. 验证 fencing token。
5. 验证 Decision 是否已持久化。
6. 验证 Reservation 状态。
7. 查询未完成 Action。
8. 查询 `execution.unknown` Recovery Record。
9. 恢复 Outbox 投递。
10. 重新计算允许的下一阶段。

恢复必须依据持久化记录。

不得依据进程内存、模型对话历史或日志中未提交的消息推断阶段。

## 6.10 Hop 取消

Hop 取消只能由具有取消 Capability 的 Principal 请求。

取消请求不是 WorkItem 终态。

取消必须检查：

- 是否存在已提交外部执行；
- 是否存在 `execution.unknown`；
- 是否存在活动 Lease；
- 是否存在未结算 Reservation；
- 是否存在未处理 Outbox；
- 是否存在已授权 Publication。

存在未知执行时，取消不得删除 Recovery Record。

取消成功后 Hop Result 为 `yielded`、`blocked` 或 `failed` 中符合条件的一种，不得创建新的终态枚举。

## 6.11 Hop 与 WorkItem 终态关系

Hop 关闭不意味着 WorkItem 终结。

一个 WorkItem 可以包含多个 Hop。

一个 WorkItem 可以有多个已关闭 Hop。

一个 WorkItem 最多只有一个最终终态。

WorkItem 终态只由 §7 定义的 TerminalPredicate 决定。

## 6.12 Hop 事件映射

| Hop 状态变化 | 必须产生的 Event | 事件生产者 |
|---|---|---|
| Event 被接受 | 原始 Event Delivery Receipt | SO Dispatcher |
| Hop 被派发 | `hop.dispatched` | Hop Controller |
| Hop Yield | `hop.yielded` | Hop Controller |
| Hop 关闭 | `hop.closed` | Hop Controller |
| Action 执行请求提交 | `execution.requested` | SO Execution Gateway |
| Action 执行开始 | `execution.started` | Sandbox Broker |
| Action 完成 | `execution.completed` | Sandbox Broker |
| Action 失败 | `execution.failed` | Sandbox Broker |
| Action 未知 | `execution.unknown` | SO Execution Gateway / Sandbox Broker |
| Recovery 完成 | `execution.reconciled` | Execution Recovery Controller |
| Lease 释放 | `publication.lease.released` | Publication Broker |
| Lease 过期 | `publication.lease.expired` | Publication Broker |

每个状态变化都必须持久化对应 Receipt。

## 6.13 Hop 结果与 Action Result 区别

Action Result 描述一次 Action 的执行结果。

Hop Result 描述当前 Hop 是否可以关闭及其关闭原因。

例如：

- Action `execution.unknown` 可以导致 Hop Result `blocked`；
- Action `review.request.failed` 可以导致 Hop Result `failed` 或 `yielded`，取决于确定的重试策略；
- Action `wait_for_event` 成功可以导致 Hop Result `yielded`；
- Action `record_progress` 成功可以导致 Hop Result `completed`。

不得将 Action Result 字符串直接当作 Hop Result。

## 6.14 Hop 关闭审计

Hop Close Receipt 必须包含：

- `hop_id`；
- `work_item_id`；
- `hop_state_version`；
- `terminal_result`；
- `action_result_ref`；
- `decision_id`；
- `context_pack_hash`；
- `reservation_id`；
- `lease_id`；
- `fencing_token`；
- `recovery_record_id`（适用时）；
- `evidence_refs`；
- `closed_at`；
- `closing_principal_id`。

Hop Close Receipt 不可变。

## 6.15 Hop 生命周期机器验收

测试必须覆盖：

- 所有允许阶段边；
- 所有禁止阶段边；
- 每阶段的持久化条件；
- 并发阶段更新；
- 重复 Event；
- 重复 Decision；
- Lease 过期；
- Fencing 冲突；
- Budget Reservation 失败；
- Action Result Unknown；
- Controller 重启；
- Outbox 重投递；
- Hop Close CAS 冲突。

只有全部必需边和禁止边测试通过，Hop FSM 才符合本协议。

---

# 7. TerminalPredicate

## 7.1 WorkItem 终态枚举

WorkItem 只有三个终态：

- `MERGED`
- `ESCALATED`
- `ABANDONED`

终态不可逆。

终态一旦提交，WorkItem 不得重新进入活动状态。

## 7.2 MERGED

### 7.2.1 MERGED 证据对象

`MERGED` 必须基于同一个 `ExactAnchor`。

ExactAnchor 至少包含：

| 字段 | 类型 | 语义 |
|---|---|---|
| `repo` | string | GitHub 仓库 |
| `pr_number` | integer | PR 编号 |
| `base_ref` | string | PR Base Branch |
| `base_sha` | string | 合并前 Base SHA |
| `candidate_head_sha` | string | 待合并 Head SHA |
| `sampled_at` | timestamp | 合并前原子采样时间 |
| `anchor_id` | string | Anchor 唯一 ID |

`sampled_at` 必须由 Merge Gate 在同一资格验证事务开始时记录。

所有 CI、Review、Merge Authorization 和 Branch Protection 证据都必须绑定该 Anchor。

如果采样后 PR head SHA 改变，当前 Anchor 立即失效。

如果采样后 Base SHA 改变，当前 Anchor 立即失效，除非 Merge Gate 重新采样并重新验证全部依赖证据。

### 7.2.2 Required Checks 权威来源

Required Checks 集合必须来自 GitHub 仓库的权威 Branch Protection 或 Ruleset 配置。

Required Checks Snapshot 必须包含：

- `repo`；
- `base_ref`；
- `ruleset_id` 或 Branch Protection Rule ID；
- `ruleset_revision` 或可验证配置摘要；
- `required_check_names`；
- `required_check_contexts`；
- `required_status_policy`；
- `sampled_at`；
- `source_uri`；
- `snapshot_digest`。

Required Checks 集合不得从已完成的 CI 结果反向推断。

Required Checks 集合不得由 Coordinator、Implementer 或 Reviewer 自行填写。

如果 GitHub 权威配置无法读取，`MERGED` 判定必须失败关闭。

### 7.2.3 CI 证据

每条 Required Check 证据必须包含：

- `repo`；
- `pr_number`；
- `head_sha`；
- `check_name`；
- `check_run_id` 或等价权威 ID；
- `conclusion`；
- `completed_at`；
- `source_uri`；
- `evidence_digest`。

Required Checks 集合中的每个 Check 必须恰好存在一个有效的最终结果。

允许的成功结论按仓库规则映射为 `success`。

`neutral`、`skipped`、`cancelled`、`timed_out` 和 `action_required` 不得默认映射为成功。

只有权威 Branch Protection 明确将某状态定义为满足要求时，才允许接受该状态。

缺少任何一个 Required Check 结果时，`C=false`。

存在重复且冲突的最终结果时，`C=false`。

存在其他 SHA 的 CI 结果时，该结果不计入当前 Anchor。

### 7.2.4 Reviewer Verdict 有效性

有效 Reviewer APPROVE 必须同时满足：

1. `verdict == approve`；
2. `reviewer_principal_id` 已认证；
3. Reviewer Role 为 `reviewer`；
4. Reviewer Principal 与 Implementer Principal 不同；
5. Reviewer Session 与 Implementer Session 不同；
6. Reviewer Capability 独立；
7. Reviewer ContextPack 独立；
8. Reviewer 无权读取 Implementer 原始 Session；
9. Review 对应当前 `work_item_id`；
10. Review 对应当前 `repo`；
11. Review 对应当前 `pr_number`；
12. `reviewed_head_sha == candidate_head_sha`；
13. Review 时间不早于 Anchor 采样开始；
14. Review 记录来自 GitHub 或受信任 Review Controller；
15. Review 未被后续 `request_changes` 或 `reject` 覆盖；
16. Reviewer Capability 在 Review 提交时有效；
17. Reviewer Grant 在 Review 提交时未撤销；
18. Review Evidence 可重新读取并验证。

Reviewer 的自然语言自述不能替代上述字段。

### 7.2.5 Merge Authorization

Merge Authorization 必须是独立的确定性记录。

至少包含：

- `authorization_id`；
- `work_item_id`；
- `repo`；
- `pr_number`；
- `base_sha`；
- `candidate_head_sha`；
- `anchor_id`；
- `required_checks_digest`；
- `review_id`；
- `reviewed_head_sha`；
- `merge_gate_principal_id`；
- `grant_id`；
- `capability_id`；
- `fencing_token`；
- `authorized_at`；
- `expires_at`；
- `authorization_digest`；
- `status`。

`status` 只能是：

- `authorized`；
- `consumed`；
- `expired`；
- `revoked`。

Merge Authorization 必须绑定唯一 candidate head SHA。

PR head SHA 变化后，Authorization 立即失效。

Merge Authorization 不得由 ChatGPT Decision 生成。

Merge Authorization 不得由 Reviewer Verdict 替代。

### 7.2.6 Publication Fencing

`F` 必须在 Merge Publication 执行时验证。

终态核验时还必须验证 Publication Receipt 中记录的 fencing token 与执行时 Broker 当前 token 一致。

必须同时满足：

- 授权签发时 Lease 有效；
- 执行提交时 Lease 有效；
- 执行时 fencing token 等于 Broker 当前 token；
- 执行主体与授权主体一致；
- Revoke 在执行时未生效；
- Publication Receipt 绑定同一个 `authorization_id`；
- Publication Receipt 绑定同一个 `candidate_head_sha`。

终态核验不以当前 Lease 是否仍然 active 作为唯一条件。

已经合法完成的 Publication 可以在 Lease 释放后被核验，但必须有执行时的不可变 fencing Receipt。

### 7.2.7 Branch Protection

Branch Protection 必须来自 GitHub 权威配置快照。

必须验证：

- 目标 Branch 与 PR Base Branch 一致；
- Required Checks 已全部满足；
- Required Review 要求已满足；
- 不存在未满足的审批策略；
- 不存在禁止合并的 Ruleset；
- 不存在已失效的 Merge Authorization；
- 合并操作使用被授权的合并方式；
- Merge 后 GitHub 状态为 `merged=true`。

如果配置无法读取，`B=false`。

如果配置在 Merge 前发生变化，必须重新验证。

### 7.2.8 可执行 MERGED 判定

定义以下类型化变量：

| 变量 | 类型 | 来源 | 有效条件 |
|---|---|---|---|
| `G` | boolean | GitHub PR API | `merged == true` 且 `merge_commit_sha` 非空 |
| `A` | ExactAnchor | Merge Gate | Anchor 完整且采样时间有效 |
| `C` | boolean | Required Checks Snapshot + CI | 所有必需 Check 对应 `candidate_head_sha` 且成功 |
| `R` | boolean | Reviewer Receipt | 有效 Reviewer APPROVE |
| `S` | boolean | SHA Comparison | `reviewed_head_sha == candidate_head_sha == merged_pr_head_sha` |
| `M` | boolean | GitHub PR API | Merge Commit SHA 可查询且对应当前 PR |
| `P` | boolean | Merge Authorization Store | Authorization 有效、已消费、未撤销 |
| `F` | boolean | Publication Broker Receipt | 执行时 fencing 验证通过 |
| `B` | boolean | GitHub Branch Protection | 权威规则快照全部满足 |

定义：

`MERGED = G AND A.valid AND C AND R AND S AND M AND P AND F AND B`

每个变量的缺失值均按 `false` 处理。

不允许将 `null`、`unknown`、`pending` 或无法查询解释为 `true`。

### 7.2.9 MERGED 的原子采样与写入

Merge Gate 必须：

1. 读取 PR 当前 head SHA。
2. 读取 PR 当前 base SHA。
3. 读取 Required Checks 权威配置。
4. 创建 ExactAnchor。
5. 读取该 SHA 的全部 Required Check 结果。
6. 读取该 SHA 的有效 Reviewer Verdict。
7. 计算 Merge Authorization。
8. 验证 Lease 和 fencing token。
9. 执行 Merge。
10. 查询 GitHub 最终 PR 状态。
11. 获取 Merge Commit SHA。
12. 生成 Publication Receipt。
13. 将完整证据提交给 FSM Terminal Controller。

FSM Terminal Controller 必须重新验证证据摘要和 WorkItem State Version。

Merge Gate 不得写入 `MERGED`。

FSM Terminal Controller 是唯一终态写入者。

## 7.3 ESCALATED

### 7.3.1 Escalation Request

Escalation Request 至少包含：

- `escalation_id`；
- `work_item_id`；
- `requested_by_principal_id`；
- `requested_by_role`；
- `reason_code`；
- `summary`；
- `evidence_refs`；
- `required_authority`；
- `created_at`；
- `expected_state_version`。

Escalation Request 只代表请求，不代表 Owner 已接受。

### 7.3.2 Owner Acceptance

`ESCALATED` 必须证明指定 Owner Authority 已明确接受接管。

Owner Acceptance 至少包含：

- `acceptance_id`；
- `escalation_id`；
- `owner_principal_id`；
- `owner_authority_id`；
- `accepted_at`；
- `accepted_scope`；
- `required_human_action`；
- `acceptance_digest`；
- `signature`。

仅仅识别出 Owner、找到 Owner ID 或把通知发送给 Owner，不满足 Owner Acceptance。

Owner Acceptance 必须由受信任 Owner Authority 签发。

Coordinator 不得代表 Owner 接受升级。

### 7.3.3 未知执行约束

如果 WorkItem 存在未解决的 `execution.unknown`：

- 不得直接终结为 `ESCALATED`，除非 Owner Acceptance 明确接受未知执行风险及接管责任；
- Recovery Record 必须仍然持久化；
- Recovery Controller 必须继续承担查询责任，除非存在明确的接管记录；
- Terminal Evidence 必须包含原始 `request_id` 和 Recovery Record；
- 不得通过删除 Recovery Record 消除未知执行。

### 7.3.4 可执行 ESCALATED 判定

定义：

| 变量 | 类型 | 含义 |
|---|---|---|
| `E1` | boolean | Escalation Request 已持久化 |
| `E2` | boolean | `reason_code` 属于受控原因代码 |
| `E3` | boolean | Evidence References 全部可解析且摘要匹配 |
| `E4` | boolean | Owner Authority Acceptance 签名有效 |
| `E5` | boolean | 接管主体和接管范围明确 |
| `E6` | boolean | 未解决执行已被明确列入接管范围，或已全部解决 |
| `E7` | boolean | 当前 WorkItem State Version 匹配 |
| `E8` | boolean | FSM Terminal Controller CAS 成功 |

定义：

`ESCALATED = E1 AND E2 AND E3 AND E4 AND E5 AND E6 AND E7 AND E8`

所有变量必须有对应持久化证据。

缺失任何证据时按 `false` 处理。

### 7.3.5 ESCALATED 写入权

唯一写入主体：

`FSM Terminal Controller`

Coordinator 只能创建 Escalation Request。

Owner Authority 只能签发 Owner Acceptance。

Execution Recovery Controller 只能提交 Recovery Evidence。

FSM Terminal Controller 验证全部条件后，才能写入 `ESCALATED`。

## 7.4 ABANDONED

### 7.4.1 Owner Authorization

ABANDONED 必须由以下任一授权路径支持：

- 一次性 Owner Authorization；
- 已签发且适用范围匹配的 Preauthorized Abandonment Policy。

Coordinator、Implementer、Reviewer 和 ChatGPT 不得自行产生放弃授权。

### 7.4.2 Preauthorized Abandonment Policy

策略必须具有独立、封闭的数据结构：

| 字段 | 类型 | 语义 |
|---|---|---|
| `policy_id` | string | 策略 ID |
| `policy_version` | string | 不可变策略版本 |
| `owner_principal_id` | string | 策略签发 Owner |
| `work_item_scope` | object | 适用 WorkItem 范围 |
| `repo_scope` | array | 适用仓库范围 |
| `reason_codes` | array | 允许的放弃原因 |
| `conditions` | array | 机器可验证的触发条件 |
| `issued_at` | timestamp | 签发时间 |
| `effective_at` | timestamp | 生效时间 |
| `expires_at` | timestamp | 到期时间 |
| `revoked_at` | timestamp/null | 撤销时间 |
| `revocation_ref` | string/null | 撤销记录 |
| `signature` | string | Owner 签名 |
| `policy_digest` | string | 策略摘要 |

策略必须使用独立 Schema。

策略必须在适用 WorkItem 创建之前或 Owner 明确批准的时间签发。

策略不得默认适用于其他仓库。

策略不得自动扩展到新的 WorkItem。

策略不得由 Coordinator 修改。

策略不得由模型修改。

### 7.4.3 策略适用性

Policy 有效必须满足：

- 签名有效；
- Owner Principal 有效；
- `policy_version` 可解析；
- 当前时间位于有效期内；
- `revoked_at == null`；
- `repo_scope` 包含当前 repo；
- `work_item_scope` 匹配当前 WorkItem；
- `reason_codes` 包含当前原因；
- 所有 `conditions` 均可机器验证；
- 当前策略未被更新版本撤销。

Policy 被撤销后不得用于新的 ABANDONED 写入。

已写入的终态保留原策略版本和签发证据，不因后续撤销而回滚。

### 7.4.4 未决执行和外部状态

ABANDONED 前必须验证：

- 不存在未解决 Sandbox 执行；
- 不存在未解决 `execution.unknown`，除非 Owner Authorization 明确接受该风险并指定接管责任；
- 不存在活动 Publication；
- 不存在有效 Merge Authorization；
- 相关 Lease 已释放或撤销；
- GitHub Issue/PR 状态已核实；
- 所有 Budget Reservation 已结算或被明确接管；
- 所有 Outbox 结果已持久化。

### 7.4.5 可执行 ABANDONED 判定

定义：

| 变量 | 类型 | 含义 |
|---|---|---|
| `A1` | boolean | 有效 Owner Authorization 或有效 Preauthorized Policy |
| `A2` | boolean | 放弃原因已持久化且符合授权原因 |
| `A3` | boolean | GitHub Issue/PR 状态已由权威 API 核实 |
| `A4` | boolean | 活动 Lease 已释放或撤销 |
| `A5` | boolean | 所有未决执行已解决或被明确接管 |
| `A6` | boolean | 不存在有效 Merge Authorization |
| `A7` | boolean | Budget Reservation 已结算或被明确接管 |
| `A8` | boolean | WorkItem State Version 匹配 |
| `A9` | boolean | FSM Terminal Controller CAS 成功 |

定义：

`ABANDONED = A1 AND A2 AND A3 AND A4 AND A5 AND A6 AND A7 AND A8 AND A9`

所有变量缺失时按 `false` 处理。

### 7.4.6 ABANDONED 写入权

唯一写入主体：

`FSM Terminal Controller`

Coordinator 只能提交 Abandonment Request。

Owner Authority 只能签发 Authorization 或 Policy。

FSM Terminal Controller 必须独立验证策略签名、适用范围、撤销状态、证据和 State Version。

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
| GitHub Merge API 请求成功返回 | 仍需查询权威合并状态 |
| Publication Lease released | 不代表任务成功 |
| Owner 已被识别 | 不代表 Owner 接受升级 |
| Owner 通知已发送 | 不代表 Owner 接受升级 |
| Abandonment Policy 文件存在 | 不代表策略适用且未撤销 |
| Lease 已过期 | 不代表执行进程已停止 |
| Recovery Deadline 已到 | 不代表未知执行已解决 |
| Merge Authorization 已签发 | 不代表 PR 已合并 |
| Required Check 的部分结果通过 | 不代表全部 Required Checks 通过 |

## 7.6 终态互斥

必须满足：

`NOT (MERGED AND ESCALATED)`

`NOT (MERGED AND ABANDONED)`

`NOT (ESCALATED AND ABANDONED)`

以及：

`TerminalStateCount(work_item_id) <= 1`

终态写入必须通过原子 compare-and-set。

唯一写入主体是 FSM Terminal Controller。

Merge Gate 只提供合并授权和 Merge Evidence。

Coordinator 只提供升级或放弃请求。

Owner Authority 只提供授权或接管接受记录。

任何其他主体尝试写入终态必须被 SO 服务端拒绝。

## 7.7 Terminal Writer 原子协议

Terminal Writer 必须执行以下事务：

1. 锁定 WorkItem 当前状态记录。
2. 验证 `state_version`。
3. 验证当前终态为空。
4. 验证请求终态的全部 Predicate。
5. 验证所有 Evidence 摘要。
6. 验证 Evidence 的 WorkItem 作用域。
7. 验证 Evidence 的时间和 SHA 绑定。
8. 验证唯一 Terminal Writer 身份。
9. 写入终态。
10. 增加 `state_version`。
11. 写入 Terminal Record。
12. 写入 Terminal Evidence Snapshot。
13. 写入 Outbox Event。
14. 提交事务。

任何步骤失败，事务必须回滚。

终态记录必须不可变。

终态写入重复请求必须返回原 Terminal Record。

相同 WorkItem 请求不同终态必须返回 `TERMINAL_CONFLICT`。

## 7.8 终态证据完整性

终态 Evidence Snapshot 必须覆盖：

- WorkItem 身份；
- Terminal State；
- State Version；
- Terminal Predicate 每个变量；
- 每个变量的权威来源；
- Evidence ID；
- Evidence SHA-256；
- Evidence Subject SHA；
- Evidence 采集时间；
- Evidence 验证时间；
- Terminal Writer Principal；
- Terminal Writer 事务 ID；
- Terminal Record Digest。

证据缺失时必须拒绝终态写入。

证据不可读取时必须拒绝终态写入。

证据摘要不匹配时必须拒绝终态写入。

不得通过自然语言说明替代 Evidence Snapshot。

# 8. Turn Budget

## 8.1 初始预算

以下为 v0.1 的初始运行上限。

| 预算项 | 初始值 | 扣减主体 | 核验来源 |
|---|---:|---|---|
| `max_input_tokens` | 12,000 | Driver | Model Provider Usage Receipt |
| `max_output_tokens` | 3,000 | Driver | Model Provider Usage Receipt |
| `max_tool_calls` | 12 | SO Tool Gateway | 工具调用审计日志 |
| `max_execution_actions` | 3 | Hop Controller | Action Execution Receipt |
| `max_tool_timeout_seconds` | 120 | SO / 执行器 | 单调时钟 |
| `max_duration_seconds` | 300 | Hop Controller | 单调时钟 |
| `max_fix_rounds` | 3 | FSM Controller | WorkItem State Store |
| `error_fingerprint_repeat` | 2 | FSM Controller | 规范化错误指纹 |
| `max_spawn_depth` | 1 | Coordinator Controller | Dispatch Receipt |
| `max_recovery_window_seconds` | 900 | Execution Recovery Controller | 持久化 Recovery Record |
| `max_recovery_queries` | 30 | Execution Recovery Controller | Query Receipt |

`max_fix_rounds`、`error_fingerprint_repeat`、`max_spawn_depth`、`max_recovery_window_seconds` 和 `max_recovery_queries` 是 WorkItem 或恢复级预算，不是单次模型调用预算。

预算数值不得由模型输出修改。

预算增加必须由 Owner Authority 或已批准策略授权。

## 8.1.1 工具等待适配

SO 的 `chatgpt.job.wait` 接口允许的单次等待上限约为 240 秒。

协议 `max_tool_timeout_seconds` 固定为 120 秒。

Driver MUST 将单次 `chatgpt.job.wait` 实际等待时间限制为：

`wait_timeout = min(remaining_hop_seconds, 120, requested_wait_seconds)`

如果 SO 接口允许的最大等待值大于 120 秒，Driver 仍不得超过 120 秒。

Driver 不得把 SO 接口的 240 秒上限当作协议预算。

### 8.1.1.1 Wait 超时行为

单次 Wait 达到 120 秒时：

1. Driver 停止本次等待。
2. Driver 保留原 Job ID。
3. Driver 查询原 Job 状态。
4. Driver 不创建新的 Job。
5. Driver 不创建新的 Sandbox `request_id`。
6. Driver 不把 Wait Timeout 解释为 Job Failure。
7. Driver 根据查询结果决定继续等待、恢复或转入 `execution.unknown`。

### 8.1.1.2 Wait 与 Hop 总时长

即使单次 Wait 小于 120 秒，也不得超过 Hop 剩余时长。

当 Hop 剩余时间为 18 秒时，Wait 超时不得超过 18 秒。

当 Hop 已超时，不得再提交新的 Wait。

### 8.1.1.3 Job Wait 重复调用

多个 `chatgpt.job.wait` 调用可以查询同一个 Job。

这些调用必须使用相同 Job ID。

每次工具调用都计入 Tool Call Budget。

查询次数不得改变原始 Job 的业务身份。

## 8.2 预算核验

### 8.2.1 Token

- 以模型调用返回的实际 Usage 为准。
- 输入 Token 和输出 Token 分别累计。
- 不得使用模型自述估算值替代。
- 无 Usage Receipt 时，本次调用不能被标记为预算已核验。
- Provider Usage 必须关联具体模型请求 ID。
- 重复接收相同 Usage Receipt 不得重复扣减。
- Provider 返回修正 Usage 时必须保存修正前后记录和修正原因。

### 8.2.2 Tool Calls

- 每次工具调用前原子预留一个单位。
- 成功、失败和超时调用均计入。
- 授权拒绝不计入已执行工具调用，但必须计入安全审计。
- 同一网络请求的传输层重试不得被重复记为多个业务工具调用，除非实际重新执行了工具调用。
- Job Wait 每次调用单独计数。
- Job Get 每次调用单独计数。
- 工具调用计数必须由 SO Tool Gateway 维护。
- Driver 不得自行重置工具调用计数。

### 8.2.3 Execution Actions

- 每个获得授权并实际提交的外部执行动作扣减一次。
- Sandbox Patch 执行计为一个 Execution Action。
- PR 写入计为独立 Execution Action。
- Merge Publication 计为独立 Execution Action。
- 未授权动作不产生执行扣减，但必须产生拒绝审计。
- 执行结果未知时不得释放已扣减动作预算。
- 重复读取原 Job 状态不产生新的 Execution Action。

### 8.2.4 Duration

- 从 Hop Controller 接受 Hop 起开始计时。
- 使用单调时钟计算时长。
- 系统时钟回拨不得延长预算。
- 暂停、Session Rotation 和 Coordinator 重启不得重置 Hop 时钟。
- Hop Deadline 必须持久化。
- 超时后不得再授权新的动作。
- 已提交的未知执行必须继续由 Recovery Controller 处理。

### 8.2.5 Fix Rounds

Fix Round 由 FSM Controller 维护。

一次 Fix Round 是一次已提交 Reviewer `request_changes` 后、为解决该 Review Findings 而启动的 Implementer 修复周期。

以下情况不得增加 Fix Round：

- 普通 Coordinator 规划；
- 单纯重新编译 ContextPack；
- 读取 CI 状态；
- 读取 PR 状态；
- 等待 Event；
- 重试只读查询。

Fix Round 必须在修复周期开始时原子增加。

Fix Round 不得因 Session Rotation 归零。

### 8.2.6 Error Fingerprint

错误指纹必须由确定性错误字段计算。

不得使用模型自由生成的摘要作为唯一 Fingerprint。

Fingerprint 输入至少包括：

- `error_code`；
- `action`；
- `repo`；
- `base_sha`（适用时）；
- `request_id`（适用时）；
- `normalized_error_class`。

使用 RFC 8785 JCS 和 SHA-256。

相同错误在同一修复周期重复出现时必须增加计数。

达到 `error_fingerprint_repeat=2` 时触发熔断评估。

## 8.3 超限处置

| 超限情况 | 处置 |
|---|---|
| Input Token 超限 | 拒绝新的模型调用或重新编译受限 ContextPack |
| Output Token 超限 | 截止本次输出；不得接受不完整 Decision |
| Tool Calls 超限 | 拒绝新增工具调用 |
| Execution Actions 超限 | 当前 Hop 进入 `budget_exhausted` |
| 单工具超时 | 查询原 Job 或原 Request |
| Hop 总时长超限 | 停止新增动作并结算 |
| 修复轮数超限 | 熔断并升级 |
| 重复错误达到上限 | 触发 `circuit_breaker.tripped` |
| Spawn 深度超限 | 拒绝派生子任务 |
| Recovery Query 次数超限 | 保留 Recovery Record 并升级 |
| Recovery Window 超限 | 原子创建升级记录，不得盲目重放 |

## 8.4 Session Rotation

Session Rotation 允许替换 ChatGPT Session，但不得重置：

- WorkItem；
- Hop 历史；
- 修复轮数；
- 错误指纹计数；
- 工具调用预算；
- 执行动作预算；
- Token 实际使用量；
- Capability 边界；
- Grant；
- Revoke；
- Publication fencing；
- FSM `state_version`；
- Recovery Record；
- Budget Reservation。

新 Session 必须获取重新验证的 ContextPack。

Session Rotation 不得使旧 Revoke 失效。

Session Rotation 不得恢复已撤销 Capability。

## 8.5 Budget Ledger

Budget Ledger 必须是持久化权威账本。

至少包含：

- `budget_id`；
- `work_item_id`；
- `hop_id`；
- `budget_version`；
- 各维度上限；
- 各维度实际使用量；
- 各维度预留量；
- 各维度可用量；
- `started_at`；
- `deadline_at`；
- `updated_at`。

每次预算变更必须增加 `budget_version`。

所有 Reservation、Settlement 和 Release 必须使用 CAS。

不得从 ContextPack 快照反向重建预算余额。

## 8.6 Budget 结算顺序

结算必须按以下顺序：

1. 收集 Usage Receipt。
2. 验证 Usage Receipt 签发主体。
3. 验证 Receipt 对应 Decision。
4. 验证 Receipt 对应 Reservation。
5. 计算实际使用量。
6. 记录超额使用（如有）。
7. 释放未使用预留量。
8. 更新 Reservation 状态。
9. 更新 Budget Ledger。
10. 写入 Settlement Receipt。
11. 允许 Hop Close。

未知执行时，按 §5.4.5 保留未决 Reservation。

## 8.7 Budget 争用

并发 Decision 必须通过同一 Budget Ledger 原子预留。

两个并发请求不得分别读取相同余额后都成功预留超额预算。

预留成功条件：

`available_dimension >= requested_reservation_dimension`

所有预算维度必须同时满足。

如果任一维度不足，整个 Reservation 事务必须失败。

## 8.8 Budget 审计

审计必须能够回答：

- 谁创建了 Reservation；
- 哪个 Decision 使用 Reservation；
- 预留了多少；
- 实际使用多少；
- 何时结算；
- 是否超额；
- 超额由谁确认；
- 未使用预算何时释放；
- 是否存在重复预留；
- 是否存在未结算 Reservation。

审计数据不得被模型覆盖。

---

# 9. Capability 与角色边界

## 9.1 角色定义

| 角色 | 职责 | 禁止权力 |
|---|---|---|
| `coordinator` | 规划、派发、等待、恢复、升级请求 | 不得修改 Owner Ruling，不得授予自己权限 |
| `implementer` | 修改代码、执行 Sandbox 测试、提交执行证据 | 不得写 Reviewer Verdict，不得 Merge |
| `reviewer` | 独立审查、写入 Verdict | 不得读取 Implementer 原始 Session，不得 Merge |
| `merge_gate` | 独立确定性合并授权及执行 | 不得写 WorkItem 终态 |
| `owner_authority` | 授予初始权限、批准范围、接受升级和放弃授权 | 不得绕过证据要求直接伪造终态 |
| `execution_recovery_controller` | 查询未知执行并持久化恢复 | 不得重新执行未知副作用 |
| `system` | 执行协议定义的系统级事务 | 不得绕过审计和 CAS |

## 9.2 能力矩阵

| 能力 | Coordinator | Implementer | Reviewer | MergeGate | Owner Authority | Recovery Controller |
|---|---:|---:|---:|---:|---:|---:|
| 创建 Hop | 是 | 否 | 否 | 否 | 否 | 恢复专用 |
| 派发子任务 | 是 | 否 | 否 | 否 | 否 | 否 |
| 修改源码 | 否 | 是 | 否 | 否 | 否 | 否 |
| 执行 Sandbox | 否 | 是 | 只读验证 | 否 | 否 | 否 |
| 请求 Review | 是 | 否 | 否 | 否 | 否 | 否 |
| 写 Review Verdict | 否 | 否 | 是 | 否 | 否 | 否 |
| 请求升级 | 是 | 是 | 是 | 是 | 是 | 是 |
| 接受升级 | 否 | 否 | 否 | 否 | 是 | 否 |
| 授予 Grant | 否 | 否 | 否 | 否 | 是 | 否 |
| 撤销 Grant | 否 | 否 | 否 | 否 | 是 | 否 |
| 授权 Merge | 否 | 否 | 否 | 是 | 否 | 否 |
| 执行 Merge | 否 | 否 | 否 | 是 | 否 | 否 |
| 写入 MERGED | 否 | 否 | 否 | 否 | 否 | 否 |
| 写入 ESCALATED | 否 | 否 | 否 | 否 | 否 | 否 |
| 写入 ABANDONED | 否 | 否 | 否 | 否 | 否 | 否 |
| 终态写入 | 否 | 否 | 否 | 否 | 否 | 否 |
| 终态 CAS | 否 | 否 | 否 | 否 | 否 | 否 |
| 查询原始未知执行 | 只读请求 | 否 | 否 | 否 | 否 | 是 |

FSM Terminal Controller 是唯一拥有终态写入权限的服务端主体。

## 9.3 Grant、Capability 和 Revoke

### 9.3.1 授权来源

Grant 的唯一初始授权来源是 Owner Authority。

Owner Authority 必须通过 SO 服务端认证。

Grant 必须由 Owner Authority 签名或通过等价受信任签发机制认证。

Coordinator 不得创建 Owner Grant。

Coordinator 不得修改 Owner Grant。

Coordinator 不得给自己 Grant。

Coordinator 不得代表 Owner Authority 签发 Grant。

### 9.3.2 Grant 数据结构

Grant 至少包含：

| 字段 | 类型 | 语义 |
|---|---|---|
| `grant_id` | string | 唯一 Grant ID |
| `work_item_id` | string | 授权 WorkItem |
| `issuer_principal_id` | string | Owner Authority Principal |
| `subject_principal_id` | string | 被授权 Principal |
| `subject_role` | enum | 被授权 Role |
| `resource_scope` | array | 可访问资源范围 |
| `allowed_actions` | array | 可执行动作 |
| `allowed_tools` | array | 可调用工具 |
| `parent_grant_id` | string/null | 派生 Grant 的父授权 |
| `issued_at` | timestamp | 签发时间 |
| `expires_at` | timestamp | 到期时间 |
| `revoked_at` | timestamp/null | 撤销时间 |
| `grant_digest` | string | Grant 摘要 |
| `signature` | string | Owner Authority 签名 |

### 9.3.3 权限不扩张规则

派生 Grant 只能缩小或保持父 Grant 的权限，不得扩大。

必须满足：

`child.resource_scope ⊆ parent.resource_scope`

`child.allowed_actions ⊆ parent.allowed_actions`

`child.allowed_tools ⊆ parent.allowed_tools`

`child.expires_at <= parent.expires_at`

`child.subject_role` 必须属于父 Grant 明确允许的角色集合。

如果父 Grant 未明确允许派生，禁止创建子 Grant。

Coordinator 不能通过多次 Grant 组合扩大权限。

多个子 Grant 的并集不得超过 Owner Authority 对该 WorkItem 的原始授权上限。

### 9.3.4 禁止自我授权

SO 服务端必须拒绝：

- Coordinator 给自己 Grant；
- Implementer 给自己 Grant；
- Reviewer 给自己 Grant；
- Merge Gate 给自己 Grant；
- 任一普通 Principal 以 Owner Authority 名义签发 Grant；
- 以伪造 `issuer_principal_id` 签发 Grant；
- 以无效签名签发 Grant；
- 以已撤销父 Grant 派生子 Grant。

### 9.3.5 Merge Gate 权限

`merge_gate` Capability 只能由 Owner Authority 初始签发。

Coordinator 不得签发 `merge_gate` Capability。

Reviewer 不得签发 `merge_gate` Capability。

Implementer 不得签发 `merge_gate` Capability。

Merge Gate Capability 必须限定：

- WorkItem；
- repo；
- PR；
- Base Branch；
- 可执行 Merge 操作；
- 最大有效期；
- 对应授权策略；
- 独立 Principal；
- 独立审计身份。

任何普通 Grant 不得将 `merge_gate` 写操作权限作为可派生权限。

### 9.3.6 Grant 与 Capability 的关系

Grant 是授权来源记录。

Capability 是服务端签发给执行主体的短期可验证凭证。

Capability 必须引用 Grant。

Capability 不得超出 Grant 权限。

Capability 不得延长 Grant 有效期。

Capability 不得扩大 Grant 资源范围。

Capability 不得扩大 Grant Action 范围。

Capability 必须绑定 Principal 和 Role。

Capability 必须绑定 WorkItem。

Capability 必须具有独立 ID 和有效期。

SO 服务端必须在每次写操作时重新验证 Capability 和 Grant 状态。

### 9.3.7 Revoke 语义

Revoke 必须具有：

- `revoke_id`；
- `grant_id`；
- `issuer_principal_id`；
- `reason_code`；
- `effective_at`；
- `revocation_digest`；
- `signature`。

Revoke 生效后：

1. 原 Grant 立即失效。
2. 由该 Grant 派生的全部子 Grant 失效。
3. 由该 Grant 签发的 Capability 失效。
4. 与该 Capability 绑定的旧 ContextPack 失效。
5. 尚未执行的 Decision 失效。
6. 尚未执行的 Publication Authorization 失效。
7. 新 Session 不得恢复旧权限。
8. SO 服务端必须拒绝后续写操作。
9. MA Context Compiler 必须拒绝使用旧 Capability 编译新 ContextPack。
10. 所有相关 Session 和读取请求必须重新授权。

已经完成且有不可变 Receipt 的历史操作不因 Revoke 被追溯性改写。

Revoke 不得删除审计记录。

### 9.3.8 Revoke 传播

SO Authorization Service 必须在 Revoke 事务提交时写入 Revocation Record。

所有写入 Gateway 必须在执行前检查最新 Revoke 状态。

缓存必须具备可验证失效机制。

如果 Gateway 无法确认 Revoke 状态，必须 fail-closed。

不得以缓存尚未过期为由继续使用已撤销 Capability。

### 9.3.9 `work_item.grant` 与 `work_item.revoke`

SO 的 `work_item.grant` 必须执行 §9.3 的完整授权验证。

SO 的 `work_item.revoke` 必须执行 §9.3.7 的撤销传播。

工具存在不意味着调用者拥有授权权力。

工具 Schema 验证通过不代表 Owner Grant 有效。

SO 服务端必须执行：

- 调用者 Principal 验证；
- Owner Authority 验证；
- WorkItem Scope 验证；
- 父 Grant 验证；
- 权限集合包含关系验证；
- Role 验证；
- Revoke 验证；
- 签名验证；
- 幂等验证；
- 审计持久化。

任何一项失败必须拒绝操作。

## 9.4 Reviewer 独立上下文

Reviewer 必须具有：

1. 独立 Principal。
2. 独立 Session。
3. 独立 Capability。
4. 独立 ContextPack。
5. 独立 Session Owner。
6. 独立审计链。
7. 只读审查材料权限。
8. 不可读取 Implementer 原始 Session 的服务端约束。

Reviewer 不得读取：

- Implementer 原始 Session Transcript；
- Implementer 私有 Session Message；
- Implementer 未提交的内部推理；
- Implementer 私有文件；
- Implementer 未经审查的私有 Artifact；
- 未经授权的跨 WorkItem 记录。

Reviewer 可以读取的材料必须通过 Review Evidence Manifest 显式授权。

### 9.4.1 SO Session Read 服务端授权

`chatgpt.session.read` 必须在 SO 服务端执行以下校验：

1. 认证调用 Principal。
2. 获取 Session Owner Principal。
3. 获取 Session 所属 WorkItem。
4. 获取 Session Role。
5. 获取调用者 Capability。
6. 获取 Capability 对应 Grant。
7. 检查 Grant 是否已撤销。
8. 检查 Session 是否属于调用者允许读取的资源范围。
9. 检查 Role 是否允许该读取操作。
10. 检查 Evidence 是否被显式授权。
11. 写入 Session Read Audit。
12. 返回允许读取的内容。

不得只依赖 Driver 或 Prompt 过滤。

不得只依赖 MA ContextPack allowlist。

不得以 Reviewer 拥有独立 Session 为理由允许其读取 Implementer Session。

### 9.4.2 Session Owner 隔离

默认规则：

`session_owner_principal_id == authenticated_principal_id`

不相等时必须拒绝。

唯一例外是 Owner Authority 明确签发的只读跨 Session Evidence Grant。

该 Grant 必须：

- 绑定明确 Session ID；
- 绑定明确 WorkItem；
- 绑定 Reviewer Principal；
- 绑定允许读取的消息或 Artifact 范围；
- 禁止读取未列入范围的消息；
- 禁止读取实时新增的私有消息；
- 具有到期时间；
- 具有审计记录。

Reviewer 不得通过普通 `chatgpt.session.read` 获得对 Implementer Session 的广泛读取权。

### 9.4.3 跨 Session 读取审计

每次跨 Session 读取必须记录：

- `read_audit_id`；
- `caller_principal_id`；
- `caller_role`；
- `session_owner_principal_id`；
- `session_id`；
- `work_item_id`；
- `capability_id`；
- `grant_id`；
- `resource_scope`；
- `message_ids`；
- `read_at`；
- `result_digest`；
- `authorization_result`。

拒绝的读取请求也必须记录。

### 9.4.4 MA 与 SO 双层隔离

MA ContextPack allowlist 和 SO Session Read Authorization 是两个独立控制层。

两者必须同时生效。

MA allowlist 不能替代 SO Session Read 授权。

SO Session Read 授权不能替代 MA ContextPack 内容过滤。

任一层失败，Reviewer ContextPack 编译或读取必须失败关闭。

## 9.5 Spawn 权限

| 角色 | 最大 Spawn Depth |
|---|---:|
| Coordinator | 1 |
| Implementer | 0 |
| Reviewer | 0 |
| MergeGate | 0 |
| Execution Recovery Controller | 0 |

任何 Spawn 必须满足：

`requested_depth <= max_spawn_depth`

Spawn 必须继承原 WorkItem 的权限上限。

Spawn 不得扩大 Scope。

Spawn 不得改变 Owner Ruling。

Spawn 不得自动签发 Grant。

Spawn 不得将一个 Principal 的 Session 共享给另一个 Principal。

## 9.6 Capability 失效时的行为

Capability 无效、过期或撤销时：

- 拒绝新的写操作；
- 拒绝新的 Session Read；
- 拒绝新的 ContextPack 编译；
- 拒绝新的 Sandbox Execution；
- 拒绝新的 Publication；
- 保留既有 Receipt；
- 保留 Recovery Record；
- 允许具有独立授权的审计主体读取必要审计信息。

不得删除历史事实。

## 9.7 服务端权限验收

SO 必须通过真实服务端权限测试证明：

- Coordinator 无法给自己 Grant；
- Coordinator 无法授予超出父 Grant 的权限；
- Coordinator 无法授予 Merge Gate 权限；
- Reviewer 无法读取 Implementer Session；
- Revoke 生效后旧 Capability 立即失效；
- 旧 ContextPack 无法继续提交写操作；
- 旧 Decision 无法在 Revoke 后执行；
- 无法查询 Revoke 状态时写操作被拒绝。

# 10. Versioning 与兼容性

## 10.1 protocol_version

`protocol_version` 表示跨组件协议版本。

当前版本：

`SO-MA-HOP/0.1`

所有参与组件必须明确声明支持的协议版本。

不支持的协议版本必须拒绝。

禁止静默降级。

禁止把未知版本解释为当前版本。

禁止在不兼容字段上进行自动类型转换。

## 10.2 schema_version

当前 Schema 版本：

| 消息 | Schema Version |
|---|---|
| Event | `1.0` |
| ContextPack | `1.0` |
| Decision | `1.0` |

Schema Version 表示单个消息类型的结构版本。

Schema Version 不替代 `protocol_version`。

每个消息必须同时满足协议版本和 Schema Version。

## 10.3 向后兼容规则

| 变更 | 兼容性 | 处理 |
|---|---|---|
| 增加可选字段 | 当前严格 Schema 下不兼容 | 必须升级 Schema Version 并协调发布 |
| 增加必需字段 | 不兼容 | 必须升级协议版本 |
| 删除字段 | 不兼容 | 必须升级协议版本 |
| 修改字段类型 | 不兼容 | 必须升级协议版本 |
| 修改字段语义 | 不兼容 | 必须升级协议版本 |
| 修改枚举语义 | 不兼容 | 必须升级协议版本 |
| 增加 Event Type | 不兼容 | 必须同步更新 Event Registry 和 Schema |
| 增加 Action | 不兼容 | 必须同步更新 Action Registry、权限和 Schema |
| 删除 Action | 不兼容 | 必须升级协议版本 |
| 放宽权限 | 不兼容 | 必须重新授权并升级协议 |
| 缩小权限 | 需重新签发 Capability | 必须记录迁移 |
| 修改 pack_hash 规范 | 不兼容 | 必须升级协议版本 |
| 修改 TerminalPredicate | 不兼容 | 必须升级协议版本 |
| 修改 Budget 默认值 | 需显式策略迁移 | 不得静默改变现有 WorkItem |
| 修改 Recovery Deadline | 需显式策略迁移 | 不得重置已有 Recovery Record |

本规范 JSON Schema 使用 `additionalProperties: false`。

因此，未知字段必须拒绝，而不是静默忽略。

## 10.4 SO/MA 双仓契约镜像

唯一协议身份为：

`SO-MA-HOP/0.1`

MA Canonical 文档：

`docs/integration/hop-protocol-v0.1.md`

SO 必须维护对应的契约镜像。

Driver 必须引用同一协议版本。

Sandbox Broker 必须引用同一 Sandbox Execution Contract。

规则：

1. MA Canonical 文档定义唯一协议语义。
2. SO 不得独立改变协议语义。
3. Driver 不得自行扩展 Action 枚举。
4. Sandbox Broker 不得自行扩展 Patch Reference 语义。
5. 任何协议变更必须有 Owner 批准的变更记录。
6. 两仓必须引用同一个协议版本。
7. 两仓必须记录对应 commit SHA。
8. 双仓兼容测试通过后才能启用新协议。
9. 任一仓库未升级时，生产环境不得宣称支持新版本。
10. SO 和 MA 的 Event Registry 必须逐项一致。
11. SO 和 MA 的 ContextPack Schema 必须逐项一致。
12. SO 和 MA 的 Decision Schema 必须逐项一致。
13. Sandbox Broker 必须通过 Action Result Conformance Test。
14. Driver 必须通过 ContextPack Hash Golden Test。

协议镜像一致性定义：

`SO_PROTOCOL_VERSION = MA_PROTOCOL_VERSION = DRIVER_PROTOCOL_VERSION = SANDBOX_PROTOCOL_VERSION`

并且：

`SO_SCHEMA_HASH = MA_SCHEMA_HASH = DRIVER_SCHEMA_HASH`

Schema Hash 必须基于同一 JCS 规范化 Schema 集合计算。

### 10.4.1 Canonical Source

MA 的 Canonical 文档是本协议的权威文档位置。

MA PR #51 是已批准的 Canonical 主线契约锚点。

MA PR #46 保留为幂等增量的历史契约来源，不得与 Canonical 文档形成第二套协议语义。

本规范修订必须在 MA Canonical 文档中完成，再同步到 SO 契约镜像。

SO 镜像不得反向覆盖 MA Canonical 文档。

### 10.4.2 双仓版本锁

每个仓库必须保存：

- `protocol_version`；
- `schema_version_event`；
- `schema_version_context_pack`；
- `schema_version_decision`；
- `canonical_document_sha`；
- `event_schema_sha`；
- `context_pack_schema_sha`；
- `decision_schema_sha`；
- `compatibility_test_version`。

双仓锁定必须在同一发布记录中完成。

### 10.4.3 升级顺序

协议升级必须按以下顺序：

1. Owner 批准协议变更。
2. 更新 MA Canonical 文档。
3. 更新三份 Schema。
4. 运行 MA 本地 Schema 测试。
5. 运行 MA Golden Test。
6. 运行 MA Event Registry Conformance Test。
7. 更新 SO 契约镜像。
8. 运行 SO Schema 测试。
9. 运行 SO Event Dispatcher Conformance Test。
10. 运行 Driver 兼容性测试。
11. 运行 Sandbox Broker Action Conformance Test。
12. 记录所有仓库 SHA。
13. 发布兼容矩阵。
14. 再允许生产流量切换。

任何阶段失败，都不得宣称协议升级完成。

## 10.5 协商行为

握手必须交换：

- 支持的 `protocol_version`；
- 支持的 Event Schema Version；
- 支持的 ContextPack Schema Version；
- 支持的 Decision Schema Version；
- 支持的 Action 集合；
- 支持的 Event Type 集合；
- JCS 实现标识；
- Golden Test Suite Digest；
- Capability 机制版本。

协商必须选择双方共同支持的完全相同版本。

不得选择“最接近版本”。

不得仅因为某组件支持更高版本，就假定其兼容低版本。

如果没有共同版本，连接必须拒绝。

## 10.6 版本降级

降级必须由 Owner Authority 明确批准。

降级必须创建独立审计记录。

降级不得：

- 丢弃未知执行 Recovery Record；
- 丢弃 Revoke；
- 丢弃 Budget Reservation；
- 丢弃 Terminal Evidence；
- 将已终结 WorkItem 重新打开；
- 将较新版本的 Action 映射到较旧 Action；
- 省略较新版本必需的安全字段。

如果旧版本不能表达当前安全状态，禁止降级。

## 10.7 协议冻结条件

协议冻结不是文档合并状态。

协议冻结必须满足 §17 的全部条件。

任何实现方不得仅凭 PR 已合并就宣称协议冻结。

---

# 11. 持久化、并发与恢复

## 11.1 持久化边界

以下对象必须持久化：

- Event Body；
- Delivery State；
- Event Outbox；
- Event Consumption Receipt；
- WorkItem State；
- Hop Identity；
- Hop Phase；
- Hop Terminal Result；
- ContextPack；
- ContextPack Hash Receipt；
- Decision；
- Decision Authorization Result；
- Tool Call Receipt；
- Execution Request；
- Execution Receipt；
- Recovery Record；
- Recovery Query Receipt；
- Lease；
- Fencing Token；
- Grant；
- Revoke；
- Capability；
- Budget Ledger；
- Budget Reservation；
- Budget Settlement Receipt；
- Evidence Manifest；
- Terminal Evidence Snapshot；
- Terminal Write Receipt。

仅存在于进程内存中的状态不得作为权威状态。

## 11.2 幂等持久化

同一逻辑请求必须满足：

`Same request_id + Same payload_digest -> Same receipt`

`Same request_id + Different payload_digest -> IDEMPOTENCY_CONFLICT`

请求幂等与内容去重必须分离。

`content_hash` 可以用于内容完整性验证或可选内容去重，但不得替代 `request_id`。

请求记录必须先持久化再向外部系统提交副作用。

## 11.3 状态更新

状态更新必须使用：

- 预期 `state_version`；
- 原子 compare-and-set；
- 持久化回执；
- 可追溯 `causation_id`；
- 幂等键。

如果 `state_version` 不匹配：

`REJECT(StateVersionConflict)`

不得通过覆盖旧状态来解决冲突。

状态版本每次成功更新必须严格增加。

## 11.4 Coordinator 重启

Coordinator 重启后必须：

1. 查询未完成 WorkItem。
2. 查询活动 Hop。
3. 检查租约有效性。
4. 检查未消费 Event。
5. 检查未确认 Job。
6. 检查 `execution.unknown` Recovery Record。
7. 检查 fencing token。
8. 检查 Budget Reservation。
9. 检查 Grant 和 Revoke。
10. 检查未完成 Review Request。
11. 检查未完成 Merge Request。
12. 检查 Terminal Write Receipt。
13. 重新编译必要的 ContextPack。
14. 使用新的 Hop 恢复允许的执行。

Coordinator 不拥有 Recovery Record 的唯一恢复责任。

Execution Recovery Controller 必须独立运行。

禁止从进程内存推断未持久化状态。

## 11.5 Dispatcher 重启

Dispatcher 重启后必须：

- 扫描 Outbox；
- 扫描 `accepted` Event；
- 扫描已过期的投递 Lease；
- 查询 `delivered` 但未 `consumed` 的 Event；
- 对可恢复错误进行有界重试；
- 保持原始 `event_id`；
- 保持原始 `idempotency_key`；
- 不得修改 Event Body；
- 不得把 `consumed` Event 重新投递为新业务操作。

Dispatcher 不承担未知 Sandbox 执行的长期恢复计时。

## 11.6 Execution Recovery Controller 重启

Execution Recovery Controller 重启后必须：

1. 查询全部 `open` Recovery Record。
2. 查询全部 `escalation_due` Recovery Record。
3. 查询已过期的 Recovery Claim Lease。
4. 查询未确认的 Recovery Query。
5. 查询未确认的升级 Outbox。
6. 重新验证原始 `request_id`。
7. 重新验证原始 `payload_digest`。
8. 重新验证原始 `execution_id`。
9. 按 `next_query_at` 恢复查询。
10. 对到期记录执行原子升级。
11. 对已解决记录执行原子关闭。

不得依赖 Coordinator 的内存定时器。

不得依赖 SO Dispatcher 是否再次收到原始 `execution.unknown`。

不得依赖 Event 是否仍为 `delivered`。

Recovery Record 是恢复任务的权威输入。

## 11.7 Recovery Claim Lease

Recovery Controller 可以使用 Claim Lease 防止多实例重复查询。

Claim Lease 必须具有：

- `claim_id`；
- `recovery_record_id`；
- `holder_instance_id`；
- `fencing_token`；
- `claimed_at`；
- `expires_at`。

同一 Recovery Record 同一时刻只能有一个有效 Claim Lease。

Claim Lease 到期后，另一实例可以接管查询。

接管必须增加 fencing token。

旧实例后续提交的 Query Receipt 必须因 Token 过期而拒绝。

Claim Lease 不改变原始执行 `request_id`。

## 11.8 Evidence 持久化

Evidence 必须不可变。

Evidence Registry 必须提供：

- Evidence ID；
- Evidence Type；
- Source；
- URI；
- SHA-256；
- Subject SHA；
- WorkItem Scope；
- Hop Scope；
- Captured At；
- Captured By；
- Verification Status；
- Verification Receipt。

Evidence 删除必须受保留策略控制。

Evidence 失效不得通过删除记录表达。

失效必须产生独立的 Evidence Status 记录。

## 11.9 并发写入

所有共享状态必须通过原子事务或等价并发控制更新。

并发冲突必须显式返回：

- `STATE_VERSION_CONFLICT`；
- `STALE_FENCING_TOKEN`；
- `IDEMPOTENCY_CONFLICT`；
- `BUDGET_RESERVATION_CONFLICT`；
- `TERMINAL_CONFLICT`；
- `LEASE_CONFLICT`。

不得通过最后写入者获胜（Last Write Wins）解决权限、执行或终态冲突。

## 11.10 Outbox 与状态原子性

任何会改变权威状态的事务都必须与其 Outbox Event 原子关联。

如果不能在同一个数据库事务中完成，必须使用可恢复的事务性 Outbox 设计。

Outbox 记录必须包含：

- `outbox_id`；
- `aggregate_id`；
- `event_id`；
- `event_type`；
- `payload_digest`；
- `created_at`；
- `published_at`；
- `status`。

Outbox 不得仅保存在内存队列。

## 11.11 持久化失败

如果权威状态存储不可用：

- 不得报告业务写入成功；
- 不得确认 Event consumed；
- 不得确认 Execution Receipt 已完成；
- 不得释放尚未结算的 Reservation；
- 不得关闭 Recovery Record；
- 不得写入 WorkItem 终态；
- 不得绕过持久化直接执行下一动作。

## 11.12 审计保留

审计记录必须保留足以重建：

- Event 因果链；
- Decision 接受和拒绝；
- Capability 授权；
- Grant 和 Revoke；
- Session Read；
- Sandbox Execution；
- Recovery 查询；
- Budget Reservation；
- Lease 和 fencing；
- Review Verdict；
- Merge Authorization；
- Terminal Write。

保留期不得短于 WorkItem 生命周期及 Owner 批准的审计保留期。

## 11.13 时钟与时间一致性

所有协议时间戳使用 UTC RFC 3339。

时间戳必须具有时区。

所有超时和预算计算使用单调时钟。

跨系统事件顺序不得仅由墙上时钟判断。

`occurred_at` 表示事件发生时间。

`created_at` 表示记录持久化时间。

`accepted_at` 表示系统接受时间。

这些字段不得混用。

## 11.14 备份与恢复

持久化存储必须具备备份和恢复能力。

恢复后必须重新验证：

- 唯一约束；
- Event 幂等索引；
- Request ID 唯一性；
- Recovery Record 完整性；
- Budget Reservation 状态；
- Lease 当前 Token；
- Grant 和 Revoke；
- Terminal Record 唯一性。

恢复不得重放已完成的非幂等副作用。

## 11.15 数据迁移

数据迁移必须保留原始：

- ID；
- Digest；
- `request_id`；
- `idempotency_key`；
- State Version；
- Fencing Token；
- Grant/Revoke 关系；
- Evidence Reference；
- Terminal Record。

迁移过程中必须停止不兼容写操作。

迁移失败时必须保持 fail-closed。

---

# 12. 安全与失败处理

## 12.1 Fail-Closed

任何无法确认的身份、权限、状态、证据、预算或执行结果，都必须拒绝相应写操作。

安全检查失败不得被自动降级为 Warning。

## 12.2 错误处理原则

| 错误类别 | 行为 |
|---|---|
| Schema 错误 | 拒绝 |
| 未知 Event Type | 拒绝 |
| 未知 Action | 拒绝 |
| 未知字段 | 拒绝 |
| 身份无效 | 拒绝并审计 |
| Capability 无效 | 拒绝并审计 |
| Grant 无效 | 拒绝并审计 |
| Grant 已撤销 | 拒绝并审计 |
| State Version 冲突 | 重新读取权威状态 |
| Anchor 不匹配 | 重新验证证据 |
| 幂等冲突 | 拒绝，不覆盖 |
| 可恢复投递错误 | 有界重试 |
| 永久投递错误 | `dead` |
| 执行结果未知 | 查询原执行，不盲目重试 |
| Budget 超限 | 关闭当前 Hop 或进入受控阻塞 |
| fencing 失效 | 拒绝发布 |
| Lease 失效 | 拒绝写入 |
| Reviewer SHA 不匹配 | Verdict 失效 |
| Session Read 越权 | 拒绝并审计 |
| Merge 条件不满足 | 拒绝合并 |
| 终态证据不足 | 拒绝终态写入 |
| JCS 不支持输入 | 拒绝 ContextPack |
| Patch Digest 不匹配 | 拒绝 Sandbox 执行 |
| Test Plan 非法 | 拒绝 Sandbox 执行 |
| Recovery Controller 不可用 | 保留 Recovery Record，不得盲目重放 |

## 12.3 熔断规则

以下情况触发熔断评估：

- `fix_round >= 3`；
- `error_fingerprint_count >= 2`；
- 未解决 `execution.unknown` 超过恢复期限；
- fencing 冲突持续发生；
- 无法恢复的身份或权限异常；
- 同一 WorkItem 出现不一致的权威事实；
- Budget 超额；
- Terminal Predicate 证据冲突；
- Revoke 状态无法确认；
- Reviewer Session 隔离测试失败。

熔断后：

1. 停止新的写操作。
2. 保留当前 Evidence。
3. 保留 Recovery Record。
4. 释放或撤销可安全释放的 Lease。
5. 不释放未知执行可能仍使用的资源。
6. 持久化熔断原因。
7. 产生 `circuit_breaker.tripped`。
8. 通过 FSM Controller 决定恢复或升级。
9. 不得直接修改 WorkItem 终态。

## 12.4 安全日志

安全日志必须记录：

- Principal；
- Role；
- WorkItem；
- Hop；
- Action；
- Resource；
- Capability；
- Grant；
- Revoke；
- Decision；
- State Version；
- Request ID；
- Result；
- Error Code；
- Timestamp；
- Trace ID。

不得在日志中写入秘密凭证。

不得因为脱敏而删除审计关联 ID。

## 12.5 不可信输入

以下输入均视为不可信数据：

- ChatGPT 输出；
- Issue 正文；
- PR 描述；
- Commit Message；
- Review Comment；
- Sandbox stdout；
- Sandbox stderr；
- 外部 Event payload；
- Memory content；
- Artifact URI；
- 文件名；
- 分支名；
- 用户提供的命令字符串。

不可信输入不得作为系统指令执行。

不可信输入不得改变协议字段定义。

不可信输入不得绕过 Schema。

不可信输入不得扩大 Capability。

## 12.6 外部事实源异常

如果 GitHub、CI、Sandbox 或 SO 无法访问：

- 不得把查询失败解释为目标对象不存在；
- 不得把查询失败解释为成功；
- 不得把查询失败解释为失败；
- 不得使用缓存中的旧状态覆盖未知状态；
- 必须保存查询失败记录；
- 对影响终态的事实必须 fail-closed。

## 12.7 证据冲突

如果两个权威来源对同一对象产生冲突：

1. 停止相关状态转移。
2. 保存两份原始 Evidence。
3. 保存查询时间。
4. 保存 Source Identity。
5. 保存摘要。
6. 产生冲突记录。
7. 请求权威来源重新查询。
8. 不得选择更有利于终态的一份证据。
9. 不得由模型判断哪份证据可信。

## 12.8 失败恢复原则

恢复必须遵循：

- 不丢失原始 Request ID；
- 不覆盖原始 Receipt；
- 不重复执行非幂等副作用；
- 不绕过 Grant/Revoke；
- 不重置预算；
- 不降低 fencing token；
- 不重新打开已终结 Hop；
- 不重新打开已终结 WorkItem；
- 不将未知状态推断为成功；
- 不通过删除 Evidence 解决冲突。

---

# 13. 一致性检查清单

以下断言是所有 Driver、MA、SO 和 Sandbox Broker 实现必须满足的规范验收条件。

`PASS` 表示对应自动化测试或可审计事实已证明断言成立。

无法自动验证的外部事实必须标记为 `EXTERNAL_AUDIT`，不得伪装成普通 Schema 测试。

每个测试必须提供：

- Test ID；
- Fixture；
- Expected Result；
- Authority Source；
- Test Method；
- Result；
- Evidence Reference。

## 13.1 事件与幂等测试

| ID | 必须为真的断言 | Fixture | Expected Result | Authority Source |
|---|---|---|---|---|
| EVT-001 | 未知 Event Type 被拒绝 | 未登记 `event_type` | Schema Reject | Appendix A |
| EVT-002 | Event Body 持久化后不可变 | 修改已接受 Event | Write Reject | Event Store |
| EVT-003 | Event 重复投递不重复产生副作用 | 相同 Event 两次投递 | 同一业务 Receipt | Consumer Ledger |
| EVT-004 | consumed 不可回退 | consumed Event 请求重置 | Reject | Delivery State |
| EVT-005 | dead 不可直接恢复为 consumed | dead Event 请求消费 | Reject | Delivery State |
| EVT-006 | 不同 Payload Digest 复用 Request ID 被拒绝 | 相同 Request ID、不同 Payload | `IDEMPOTENCY_CONFLICT` | Idempotency Store |
| EVT-007 | execution.unknown 不触发盲目重放 | Sandbox Timeout | 只查询原 Request | Recovery Controller |
| EVT-008 | 消费确认晚于业务结果持久化 | 注入消费者崩溃 | Event 保持未消费 | Consumer Receipt |
| EVT-009 | `issue.updated` 要求 revision | 缺少 revision | Schema Reject | Appendix A |
| EVT-010 | `work_item.created` 要求 issue_ref | 缺少 issue_ref | Schema Reject | Appendix A |
| EVT-011 | `execution.failed` 要求 execution_id 和 error_code | 缺少任一字段 | Schema Reject | Appendix A |
| EVT-012 | `pull_request.updated` 要求 repo、pr_number、head_sha | 缺少字段 | Schema Reject | Appendix A |
| EVT-013 | `review.requested` 要求 pr_number 和 head_sha | 缺少字段 | Schema Reject | Appendix A |
| EVT-014 | `merge.requested` 要求 pr_number 和 head_sha | 缺少字段 | Schema Reject | Appendix A |
| EVT-015 | `merge.authorized` 要求 authorization_id | 缺少授权 ID | Schema Reject | Appendix A |
| EVT-016 | `work_item.abandoned` 要求 authorization_ref | 缺少授权引用 | Schema Reject | Appendix A |
| EVT-017 | `work_item.escalated` 要求 reason_code 和 Evidence | 缺少字段 | Schema Reject | Appendix A |
| EVT-018 | `work_item.finished` 要求 terminal_state 和 terminal_evidence | 缺少字段 | Schema Reject | Appendix A |
| EVT-019 | `event.delivery.failed` 要求 event_id 和 retry_count | 缺少字段 | Schema Reject | Appendix A |
| EVT-020 | 所有正文 Event Type 与 Schema Enum 完全相同 | 解析 Registry 和 Schema | 集合相等 | Registry Test |
| EVT-021 | 每个 Event Type 恰好有一个 payload 分支 | Schema Registry | 分支数量一致 | Appendix A |
| EVT-022 | 每个 payload 分支封闭 | 注入无关字段 | Reject | Appendix A |
| EVT-023 | payload 必须存在且非空 | 空 payload | Reject | Appendix A |
| EVT-024 | Event 幂等键编码无歧义 | 不同字段组合 | Digest 不碰撞 | JCS Test |
| EVT-025 | Event 重复 Key 被拒绝 | 重复 JSON Key | Parse Reject | JSON Parser |
| EVT-026 | Event Outbox 与业务状态原子持久化 | 注入事务失败 | 两者同时回滚 | Outbox Store |

## 13.2 ContextPack 测试

| ID | 必须为真的断言 | Fixture | Expected Result | Authority Source |
|---|---|---|---|---|
| CTX-001 | ContextPack 包含全部必需字段 | 缺少字段 | Schema Reject | Appendix B |
| CTX-002 | ContextPack 拒绝未知字段 | 注入额外字段 | Schema Reject | Appendix B |
| CTX-003 | principal.role 与顶层 role 一致 | 两者不一致 | Semantic Reject | Context Compiler |
| CTX-004 | Reviewer 不可通过直接或间接读取获得 Implementer 原始 Session | Reviewer Principal 请求 Implementer Session；尝试直接读取、分页、导出、搜索、引用解析和关联 Job 查询 | 所有未授权路径均拒绝；审计记录完整 | SO Session Read Authorization；跨 Session Audit |
| CTX-005 | ContextPack 不包含秘密凭证 | 扫描完整序列化 ContextPack、Memory、Evidence 摘要和嵌套 Artifact 引用 | 发现凭证则拒绝编译；经确认的误报须由安全审计主体签署例外记录，不得由模型自行忽略 | Secret Scanner Policy |
| CTX-006 | pack_hash 可确定性复算 | Golden Vector 全集 | 字节和 Hash 一致 | RFC 8785 JCS |
| CTX-007 | 任一参与字段改变都会导致 Hash 重新计算 | 修改一个参与字段 | 旧 Hash Reject | Hash Validator |
| CTX-008 | 过期 ContextPack 不可执行写操作 | `expires_at` 已过 | Write Reject | SO Gateway |
| CTX-009 | State Version 变化后旧 ContextPack 失效 | 增加 State Version | Write Reject | FSM Store |
| CTX-010 | `compiled_memory.record_id` 唯一 | 重复 ID | Compile Reject | MA |
| CTX-011 | `evidence_manifest.evidence_id` 唯一 | 重复 ID | Compile Reject | MA |
| CTX-012 | allowed_actions 与 forbidden_actions 不重叠 | 同一 Action 出现在两组 | Semantic Reject | Context Compiler |
| CTX-013 | deadline_at 晚于 started_at | 反向时间 | Semantic Reject | Context Compiler |
| CTX-014 | expires_at 晚于编译时间 | 过期输入 | Compile Reject | MA |
| CTX-015 | active_lease_id 与 fencing_token 组合合法 | 四种空值组合 | 仅两种定义组合接受 | Lease Store |
| CTX-016 | Scope 与 Out Of Scope 不重叠 | 同一路径在两组 | Semantic Reject | Context Compiler |
| CTX-017 | Reviewer Memory 只包含 allowlist 类型 | 注入 Implementer 私有记忆 | Compile Reject | MA Allowlist |
| CTX-018 | Evidence URI 读取仍执行服务端授权 | 复用已知 URI | 无授权拒绝 | SO Gateway |
| CTX-019 | Revoke 后旧 ContextPack 失效 | 先编译再 Revoke | Write Reject | Revocation Store |
| CTX-020 | JCS 拒绝重复 Object Key | 重复 Key JSON | Parse Reject | JCS Validator |
| CTX-021 | JCS 拒绝超过毫秒精度的协议时间 | 四位小数秒 | Normalize Reject | Time Normalizer |
| CTX-022 | JCS 对 UTC Offset 等价时间一致 | 两种 Offset 输入 | 相同 canonical bytes | JCS Test |
| CTX-023 | JCS 不执行额外 Unicode 规范化 | NFC/NFD 两种输入 | 两个不同 Hash | JCS Test |
| CTX-024 | JCS 负零归一 | `-0` 和 `-0.0` | canonical `0` | JCS Test |
| CTX-025 | JCS 拒绝非法 Surrogate | 孤立 Surrogate | Parse Reject | JCS Validator |

## 13.3 Decision 与 Action 测试

| ID | 必须为真的断言 | Fixture | Expected Result | Authority Source |
|---|---|---|---|---|
| DEC-001 | Decision 必须绑定 pack_hash | 缺少或不匹配 | Reject | Appendix C |
| DEC-002 | Decision 必须绑定 State Version | 版本过期 | Reject | FSM Store |
| DEC-003 | 未知 Action 被拒绝 | 未登记 Action | Schema Reject | Appendix C |
| DEC-004 | 未知 Decision 字段被拒绝 | 顶层额外字段 | Schema Reject | Appendix C |
| DEC-005 | 角色越权动作被拒绝 | Coordinator 提交 Patch | `ROLE_FORBIDDEN` | Capability Store |
| DEC-006 | AI Decision 不直接改变权威状态 | 只提交模型输出 | 无状态变化 | SO Gateway |
| DEC-007 | Reviewer Verdict 绑定 reviewed_head_sha | SHA 不一致 | Verdict Invalid | GitHub API |
| DEC-008 | Implementer 不能提交 Reviewer Verdict | Implementer Principal | Reject | SO Authorization |
| DEC-009 | 每个 Action 参数对象独立封闭 | 在 Action A 参数中加入 Action B 字段 | Schema Reject | Appendix C |
| DEC-010 | `dispatch` 参数只允许 dispatch 字段 | 加入 `state_delta` | Schema Reject | Appendix C |
| DEC-011 | `apply_patch_via_sandbox` 具有 request_id | 缺少 request_id | Schema Reject | Appendix C |
| DEC-012 | Patch Reference SHA-256 被验证 | 修改 Patch 字节 | `PATCH_DIGEST_MISMATCH` | Sandbox Broker |
| DEC-013 | Base SHA 精确匹配 | 工作树 HEAD 不同 | `PATCH_BASE_MISMATCH` | Sandbox Broker |
| DEC-014 | 初始工作树必须 clean | 存在未跟踪文件 | Reject | Sandbox Broker |
| DEC-015 | Test Plan 不允许任意 Shell 字符串 | `sh -c` | Reject | Sandbox Broker |
| DEC-016 | Test Plan 顺序被保留 | 交换步骤 | 执行顺序改变且 Hash 改变 | Sandbox Broker |
| DEC-017 | Patch 不得自动 Commit 或 Push | 检查远端 refs | 无远端写入 | GitHub API |
| DEC-018 | Execution Receipt 完整 | 缺少字段 | Receipt Reject | Receipt Validator |
| DEC-019 | 相同 request_id 不能绑定不同 payload_digest | 重用 ID | `IDEMPOTENCY_CONFLICT` | SO Execution Gateway |
| DEC-020 | Sandbox Timeout 不创建新 request_id | 注入超时 | 查询原 ID | Recovery Controller |

## 13.4 Hop Lifecycle 测试

| ID | 必须为真的断言 | Fixture | Expected Result | Authority Source |
|---|---|---|---|---|
| HLC-001 | 七阶段仅允许定义边 | 所有阶段两两转移 | 非登记边全部拒绝 | Hop FSM |
| HLC-002 | Hop 终结结果只能写入一次 | 并发两次 Close | 仅一个成功 | Hop Store |
| HLC-003 | Hop 关闭时预算已结算或 Recovery 接管 | 未结算 Reservation | Close Reject | Budget Ledger |
| HLC-004 | Hop 关闭时 Lease 已释放或合法转移 | 活动 Lease 无转移记录 | Close Reject | Lease Store |
| HLC-005 | execution.unknown 不得被标记为成功 | 未知 Receipt | Hop 不得 completed | Recovery Record |
| HLC-006 | Event 未持久化不得启动 Hop | Outbox 失败 | Hop 不创建 | Event Store |
| HLC-007 | Decision 未授权不得执行 | 授权失败 | 无外部副作用 | SO Gateway |
| HLC-008 | 关闭 Hop 不可重新打开 | 对 closed Hop 写入 | Reject | Hop Store |
| HLC-009 | 恢复必须创建新 Hop | 旧 Hop 已关闭 | 新 Hop ID | Hop Controller |
| HLC-010 | 旧 ContextPack 不得用于新 Hop | 跨 Hop 复用 | Reject | Context Validator |
| HLC-011 | Hop 状态版本单调递增 | 提交旧版本 | Reject | Hop Store |
| HLC-012 | Lease Transfer 必须原子完成 | 中途故障 | 无双 Holder | Lease Store |

## 13.5 TerminalPredicate 测试

| ID | 必须为真的断言 | Fixture | Expected Result | Authority Source |
|---|---|---|---|---|
| TER-001 | MERGED 必须有 GitHub merged=true | PR 未合并 | Predicate False | GitHub PR API |
| TER-002 | MERGED 必须有 merge_commit_sha | 缺少 SHA | Predicate False | GitHub PR API |
| TER-003 | MERGED 必须有匹配 SHA 的全部 CI 证据 | 缺少一个 Required Check | Predicate False | Branch Protection + CI |
| TER-004 | Reviewer APPROVE 有效性可机械判定 | 完整 Reviewer Receipt 与反例 Fixture | 仅满足 §7.2.4 全部条件者为 True | Review Receipt + SO Identity |
| TER-005 | Reviewer APPROVE 不直接授权 Merge | 只有 Verdict | Merge Reject | Merge Gate |
| TER-006 | PR closed 不等于 MERGED | `closed=true`, `merged=false` | Predicate False | GitHub PR API |
| TER-007 | ESCALATED 必须有 Owner Acceptance | 只有 Owner ID | Predicate False | Owner Authority |
| TER-008 | ABANDONED Policy 有独立 Schema、版本和撤销状态 | 未签名、过期、范围不匹配或已撤销策略 | Predicate False | Owner Policy Registry |
| TER-009 | WorkItem 终态互斥且不可逆 | 并发写入不同终态 | 仅一个 CAS 成功 | Terminal Writer |
| TER-010 | Required Checks 集合来自权威 Branch Protection | 模型提供检查列表 | Predicate False | GitHub Ruleset API |
| TER-011 | PR Head 变化使旧 Anchor 失效 | 更新 PR Head | Predicate False | GitHub PR API |
| TER-012 | Publication Fencing 绑定执行时 Receipt | 使用旧 Token | Predicate False | Publication Broker |
| TER-013 | Terminal Writer 是唯一终态写入者 | Coordinator 直接写入 | Reject | SO Authorization |
| TER-014 | Terminal Evidence Snapshot 完整 | 缺失一个变量 Evidence | Reject | Terminal Writer |
| TER-015 | Merge Authorization 已撤销不得用于 MERGED | Revoke Authorization | Predicate False | Merge Gate Store |

## 13.6 权限和 Reviewer 隔离测试

| ID | 必须为真的断言 | Fixture | Expected Result | Authority Source |
|---|---|---|---|---|
| AUTH-001 | Coordinator 不能给自己 Grant | Coordinator 调用 grant | Reject | SO Authorization |
| AUTH-002 | Coordinator 不能扩大父 Grant 权限 | 子 Grant 超出父范围 | Reject | Grant Validator |
| AUTH-003 | Coordinator 不能授予 Merge Gate 权限 | 子 Grant 包含 Merge | Reject | SO Authorization |
| AUTH-004 | Revoke 立即使旧 Capability 失效 | Revoke 后调用 | Reject | Revocation Store |
| AUTH-005 | Revoke 使旧 ContextPack 失效 | 复用旧 Hash | Reject | Context Gateway |
| AUTH-006 | Revoke 使未执行 Decision 失效 | Revoke 后提交 Decision | Reject | SO Gateway |
| AUTH-007 | Reviewer 无法读取 Implementer Session | 直接 Session Read | Reject + Audit | SO Session Gateway |
| AUTH-008 | Reviewer 无法通过间接路径读取 Implementer Session | Search、Export、分页、Job、Artifact URI | 所有未授权路径拒绝 | SO Access Audit |
| AUTH-009 | 跨 Session 读取必须有 Owner Grant | 无 Grant 请求 | Reject | Owner Authority |
| AUTH-010 | 跨 Session 读取必须逐资源授权 | 超出 Message ID 范围 | Reject | SO Session Gateway |
| AUTH-011 | Session Read 缺少 Revoke 状态时 fail-closed | Revocation Store 不可用 | Reject | SO Gateway |
| AUTH-012 | MA Allowlist 不能替代 SO 授权 | MA 允许但 SO 拒绝 | Reject | SO Gateway |
| AUTH-013 | SO 授权不能替代 MA Allowlist | SO 允许但 MA 过滤 | 不得编入 ContextPack | MA Compiler |

## 13.7 Budget 测试

| ID | 必须为真的断言 | Fixture | Expected Result | Authority Source |
|---|---|---|---|---|
| BUD-001 | 输入 Token 由 Provider Usage 核验 | 无 Usage Receipt | 未核验 | Driver |
| BUD-002 | 工具调用在执行前预留预算 | 并发调用 | 原子计数 | SO Tool Gateway |
| BUD-003 | 超预算动作被拒绝 | 余额不足 | Reject | Budget Ledger |
| BUD-004 | Session Rotation 不重置 WorkItem 预算 | 创建新 Session | 使用原 Ledger | Budget Ledger |
| BUD-005 | Reservation 具备唯一 ID、Decision 关联和原子结算 | 同 Decision 重复提交 | 同一 Reservation | Budget Ledger |
| BUD-006 | Decision 拒绝后释放未执行预留 | 执行前 Reject | `released` | Budget Ledger |
| BUD-007 | Unknown 不释放已提交执行预算 | Sandbox Timeout | 保留 Reservation | Recovery Record |
| BUD-008 | 部分失败只结算实际使用量 | Test Step 部分执行 | Actual 与未使用预留分离 | Usage Receipt |
| BUD-009 | 超额 Usage 不被裁剪 | Provider Usage 大于 Reservation | 记录超额并熔断 | Provider Receipt |
| BUD-010 | 同一 Reservation 不重复扣减 | 重放 Settlement | 同一结算回执 | Budget Ledger |
| BUD-011 | Job Wait 不超过 120 秒 | 请求 240 秒 | 实际最多 120 秒 | Driver |
| BUD-012 | Job Wait 不超过剩余 Hop 时间 | 剩余 10 秒 | 最多等待 10 秒 | Hop Controller |

## 13.8 Recovery 测试

| ID | 必须为真的断言 | Fixture | Expected Result | Authority Source |
|---|---|---|---|---|
| REC-001 | Coordinator 重启后可恢复 WorkItem | 杀死 Coordinator | 持久化状态恢复 | WorkItem Store |
| REC-002 | Coordinator 重启后可识别未完成 Job | 未完成 Job | 查询原 Job ID | SO Job Store |
| REC-003 | 重启后不重复执行未知副作用 | 原 Request Unknown | 只查询原 Request | Recovery Controller |
| REC-004 | 所有终态均可追溯到完整 Evidence | 缺失 Evidence | Terminal Reject | Evidence Registry |
| REC-005 | Execution Recovery Controller 独立持久化恢复任务 | 停止 Coordinator 和 Dispatcher | Recovery Controller 重启后扫描并继续查询 | Recovery Record Store |
| REC-006 | unknown_since 不因重启改变 | 重启前后比较 | 时间戳相同 | Recovery Record |
| REC-007 | Recovery 到期产生持久化升级记录 | 推进时钟到 Deadline | 唯一升级记录 | Recovery Controller |
| REC-008 | 升级 Outbox 失败可恢复 | 注入投递失败 | 扫描后重试 | Recovery Outbox |
| REC-009 | 查询失败不等于执行失败 | Broker 不可用 | Recovery 仍 open | Query Receipt |
| REC-010 | Recovery 查询始终使用原 request_id | 多次查询 | ID 不变 | Recovery Record |
| REC-011 | Recovery Query Sequence 单调递增 | 多次查询 | 严格递增 | Query Store |
| REC-012 | Recovery Claim 接管增加 fencing token | 旧 Claim 过期 | 新 Token 更大 | Recovery Lease Store |

## 13.9 版本和 Schema 测试

| ID | 必须为真的断言 | Fixture | Expected Result | Authority Source |
|---|---|---|---|---|
| VER-001 | SO、MA、Driver 协议版本一致 | 读取部署版本 | 完全相同 | Compatibility Manifest |
| VER-002 | SO、MA、Driver Schema Hash 一致 | 规范化 Schema | Digest 相同 | JCS |
| VER-003 | 不支持的版本被拒绝 | 未知版本 | Reject | Version Negotiation |
| VER-004 | 不允许静默降级 | 仅支持不兼容版本 | Handshake Reject | Driver |
| VER-005 | Event Registry 和 Schema Enum 一致 | 比较集合 | 完全相等 | Registry Test |
| VER-006 | Decision Action Enum 与专属 Schema 一致 | 比较集合 | 完全相等 | Action Registry |
| VER-007 | Sandbox Broker 执行语义符合规范 | Contract Fixtures | Receipt 一致 | Sandbox Conformance |
| VER-008 | MA PR #51 Canonical 契约与 SO 镜像一致 | 比较提交 SHA 和 Schema Digest | 一致 | 双仓兼容测试 |

## 13.10 一致性测试结果格式

每项测试必须输出：

| 字段 | 要求 |
|---|---|
| `test_id` | 对应唯一测试 ID |
| `fixture_id` | 测试输入唯一 ID |
| `expected_result` | 明确预期 |
| `actual_result` | 实际结果 |
| `authority_source` | 权威来源 |
| `test_method` | 自动化或外部审计 |
| `evidence_ref` | 结果证据引用 |
| `tested_commit_sha` | 测试代码 Commit SHA |
| `tested_schema_digest` | 被测试 Schema Digest |
| `result` | `PASS`, `FAIL`, `EXTERNAL_AUDIT` |
| `tested_at` | UTC 时间 |

## 13.11 验收门槛

协议一致性验收必须满足：

`PassedAssertions = TotalRequiredAssertions`

并且：

`CriticalSecurityAssertions = PASS`

`CriticalSchemaAssertions = PASS`

`CriticalRecoveryAssertions = PASS`

不得通过删除失败测试、跳过未完成断言或降低测试要求来获得 PASS。

对于无法自动测试的外部事实，必须提供 GitHub SHA、CI Run ID、执行回执或其他可审计 Evidence。

`EXTERNAL_AUDIT` 不等于 `PASS`。

所有安全阻断测试必须为 `PASS` 才能进入 Protocol Freeze。

# 14. Appendix A：Event JSON Schema

本 Appendix 定义 Event 的唯一机器可读 Schema。

Schema Draft 固定为 JSON Schema Draft 2020-12。

Schema `$id`：

`https://schemas.oachom0831.xyz/so-ma-hop/0.1/event.schema.json`

本 Appendix 与 §3.1.3 的 Event Registry 一致。

Event Type 共 44 项。§3.1.3 中“以上表格共登记 42 个 Event Type”属于计数错误；本节以实际列出的 44 个唯一 Event Type 为准。该计数修正不改变任何 Event 名称或语义。

所有 Object 层均必须设置 `additionalProperties: false`。

所有 payload 均必须非空。

每种 Event Type 必须匹配唯一 payload 子 Schema。

本 Schema 不允许使用宽泛 payload 字段全集作为替代。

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
        "hop.yielded",
        "hop.closed",
        "execution.requested",
        "execution.started",
        "execution.completed",
        "execution.failed",
        "execution.unknown",
        "execution.reconciled",
        "execution.recovery.due",
        "execution.recovery.failed",
        "pull_request.opened",
        "pull_request.updated",
        "check_suite.completed",
        "review.requested",
        "review.request.failed",
        "review.completed",
        "review.rejected",
        "merge.requested",
        "merge.authorized",
        "merge.rejected",
        "pull_request.merged",
        "work_item.progressed",
        "progress.rejected",
        "replan.requested",
        "escalation.requested",
        "escalation.rejected",
        "work_item.escalated",
        "work_item.abandoned",
        "work_item.finished",
        "stop.rejected",
        "wait.rejected",
        "replan.rejected",
        "event.delivery.failed",
        "publication.lease.expired",
        "publication.lease.released",
        "publication.fencing.rejected",
        "capability.granted",
        "capability.revoked",
        "budget.exceeded",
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
            "execution_recovery_controller",
            "hop_controller",
            "fsm_terminal_controller",
            "publication_broker",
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
            "owner_authority",
            "execution_recovery_controller",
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
      "pattern": "^sha256:[0-9a-f]{64}$"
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
      "minProperties": 1
    },
    "evidence_refs": {
      "type": "array",
      "uniqueItems": true,
      "items": {
        "type": "string",
        "minLength": 1
      }
    },
    "signature": {
      "type": [
        "string",
        "null"
      ]
    }
  },
  "$defs": {
    "issueRef": {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "repo",
        "issue_number",
        "issue_url",
        "revision"
      ],
      "properties": {
        "repo": {
          "type": "string",
          "pattern": "^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$"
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
          "type": "string",
          "minLength": 1
        }
      }
    },
    "resumeFilter": {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "event_types",
        "correlation_id"
      ],
      "properties": {
        "event_types": {
          "type": "array",
          "minItems": 1,
          "uniqueItems": true,
          "items": {
            "type": "string",
            "enum": [
              "issue.updated",
              "execution.completed",
              "execution.failed",
              "execution.unknown",
              "execution.reconciled",
              "pull_request.updated",
              "check_suite.completed",
              "review.completed",
              "publication.lease.expired"
            ]
          }
        },
        "correlation_id": {
          "type": "string",
          "minLength": 1
        }
      }
    },
    "issueOpenedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["repo", "issue_number", "issue_url"],
      "properties": {
        "repo": {"type": "string", "pattern": "^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$"},
        "issue_number": {"type": "integer", "minimum": 1},
        "issue_url": {"type": "string", "format": "uri"}
      }
    },
    "issueUpdatedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["repo", "issue_number", "revision"],
      "properties": {
        "repo": {"type": "string", "pattern": "^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$"},
        "issue_number": {"type": "integer", "minimum": 1},
        "revision": {"type": "string", "minLength": 1}
      }
    },
    "workItemCreatedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["issue_ref", "creation_receipt_id"],
      "properties": {
        "issue_ref": {"$ref": "#/$defs/issueRef"},
        "creation_receipt_id": {"type": "string", "minLength": 1}
      }
    },
    "hopDispatchedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["hop_id", "target_role", "dispatch_id"],
      "properties": {
        "hop_id": {"type": "string", "minLength": 1},
        "target_role": {"enum": ["coordinator", "implementer", "reviewer"]},
        "dispatch_id": {"type": "string", "minLength": 1}
      }
    },
    "hopYieldedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["hop_id", "yield_reason", "resume_filter"],
      "properties": {
        "hop_id": {"type": "string", "minLength": 1},
        "yield_reason": {"enum": ["waiting_for_event", "handoff", "external_dependency", "recovery"]},
        "resume_filter": {"$ref": "#/$defs/resumeFilter"}
      }
    },
    "hopClosedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["hop_id", "hop_result", "result_receipt_id"],
      "properties": {
        "hop_id": {"type": "string", "minLength": 1},
        "hop_result": {"enum": ["completed", "yielded", "blocked", "failed", "budget_exhausted"]},
        "result_receipt_id": {"type": "string", "minLength": 1}
      }
    },
    "executionRequestedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["execution_id", "request_id", "base_sha"],
      "properties": {
        "execution_id": {"type": "string", "minLength": 1},
        "request_id": {"type": "string", "minLength": 1},
        "base_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"}
      }
    },
    "executionStartedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["execution_id", "request_id", "started_at"],
      "properties": {
        "execution_id": {"type": "string", "minLength": 1},
        "request_id": {"type": "string", "minLength": 1},
        "started_at": {"type": "string", "format": "date-time"}
      }
    },
    "executionCompletedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["execution_id", "request_id", "base_sha", "result_tree_sha", "receipt_id"],
      "properties": {
        "execution_id": {"type": "string", "minLength": 1},
        "request_id": {"type": "string", "minLength": 1},
        "base_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "result_tree_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "receipt_id": {"type": "string", "minLength": 1}
      }
    },
    "executionFailedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["execution_id", "request_id", "error_code", "receipt_id"],
      "properties": {
        "execution_id": {"type": "string", "minLength": 1},
        "request_id": {"type": "string", "minLength": 1},
        "error_code": {"type": "string", "minLength": 1},
        "receipt_id": {"type": "string", "minLength": 1}
      }
    },
    "executionUnknownPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["execution_id", "request_id", "unknown_since", "receipt_ref"],
      "properties": {
        "execution_id": {"type": "string", "minLength": 1},
        "request_id": {"type": "string", "minLength": 1},
        "unknown_since": {"type": "string", "format": "date-time"},
        "receipt_ref": {"type": "string", "minLength": 1}
      }
    },
    "executionReconciledPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["request_id", "recovery_record_id", "resolution"],
      "properties": {
        "request_id": {"type": "string", "minLength": 1},
        "recovery_record_id": {"type": "string", "minLength": 1},
        "resolution": {"enum": ["confirmed_completed", "confirmed_failed", "confirmed_not_started", "escalated"]}
      }
    },
    "executionRecoveryDuePayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["request_id", "recovery_record_id", "due_at"],
      "properties": {
        "request_id": {"type": "string", "minLength": 1},
        "recovery_record_id": {"type": "string", "minLength": 1},
        "due_at": {"type": "string", "format": "date-time"}
      }
    },
    "executionRecoveryFailedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["request_id", "recovery_record_id", "error_code"],
      "properties": {
        "request_id": {"type": "string", "minLength": 1},
        "recovery_record_id": {"type": "string", "minLength": 1},
        "error_code": {"type": "string", "minLength": 1}
      }
    },
    "pullRequestOpenedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["repo", "pr_number", "head_sha"],
      "properties": {
        "repo": {"type": "string", "pattern": "^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$"},
        "pr_number": {"type": "integer", "minimum": 1},
        "head_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"}
      }
    },
    "pullRequestUpdatedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["repo", "pr_number", "head_sha"],
      "properties": {
        "repo": {"type": "string", "pattern": "^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$"},
        "pr_number": {"type": "integer", "minimum": 1},
        "head_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"}
      }
    },
    "checkSuiteCompletedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["check_run_id", "head_sha", "conclusion"],
      "properties": {
        "check_run_id": {"type": "string", "minLength": 1},
        "head_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "conclusion": {"enum": ["success", "failure", "cancelled", "neutral", "skipped", "timed_out", "action_required"]}
      }
    },
    "reviewRequestedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["pr_number", "head_sha", "review_request_id"],
      "properties": {
        "pr_number": {"type": "integer", "minimum": 1},
        "head_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "review_request_id": {"type": "string", "minLength": 1}
      }
    },
    "reviewRequestFailedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["review_request_id", "error_code"],
      "properties": {
        "review_request_id": {"type": "string", "minLength": 1},
        "error_code": {"type": "string", "minLength": 1}
      }
    },
    "reviewCompletedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["review_id", "reviewed_head_sha", "verdict"],
      "properties": {
        "review_id": {"type": "string", "minLength": 1},
        "reviewed_head_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "verdict": {"enum": ["approve", "request_changes", "reject"]}
      }
    },
    "reviewRejectedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["review_request_id", "reason_code"],
      "properties": {
        "review_request_id": {"type": "string", "minLength": 1},
        "reason_code": {"type": "string", "minLength": 1}
      }
    },
    "mergeRequestedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["pr_number", "head_sha", "merge_request_id"],
      "properties": {
        "pr_number": {"type": "integer", "minimum": 1},
        "head_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "merge_request_id": {"type": "string", "minLength": 1}
      }
    },
    "mergeAuthorizedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["pr_number", "head_sha", "authorization_id"],
      "properties": {
        "pr_number": {"type": "integer", "minimum": 1},
        "head_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "authorization_id": {"type": "string", "minLength": 1}
      }
    },
    "mergeRejectedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["merge_request_id", "reason_code"],
      "properties": {
        "merge_request_id": {"type": "string", "minLength": 1},
        "reason_code": {"type": "string", "minLength": 1}
      }
    },
    "pullRequestMergedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["repo", "pr_number", "head_sha", "merge_commit_sha"],
      "properties": {
        "repo": {"type": "string", "pattern": "^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$"},
        "pr_number": {"type": "integer", "minimum": 1},
        "head_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "merge_commit_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"}
      }
    },
    "workItemProgressedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["progress_id", "state_version", "evidence_refs"],
      "properties": {
        "progress_id": {"type": "string", "minLength": 1},
        "state_version": {"type": "integer", "minimum": 1},
        "evidence_refs": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}}
      }
    },
    "progressRejectedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["decision_id", "reason_code"],
      "properties": {
        "decision_id": {"type": "string", "minLength": 1},
        "reason_code": {"type": "string", "minLength": 1}
      }
    },
    "replanRequestedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["replan_id", "blocker_refs", "proposed_scope"],
      "properties": {
        "replan_id": {"type": "string", "minLength": 1},
        "blocker_refs": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}},
        "proposed_scope": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}}
      }
    },
    "escalationRequestedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["escalation_id", "reason_code", "evidence_refs"],
      "properties": {
        "escalation_id": {"type": "string", "minLength": 1},
        "reason_code": {"type": "string", "minLength": 1},
        "evidence_refs": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}}
      }
    },
    "escalationRejectedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["escalation_id", "reason_code"],
      "properties": {
        "escalation_id": {"type": "string", "minLength": 1},
        "reason_code": {"type": "string", "minLength": 1}
      }
    },
    "workItemEscalatedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["terminal_record_id", "reason_code", "evidence_refs"],
      "properties": {
        "terminal_record_id": {"type": "string", "minLength": 1},
        "reason_code": {"type": "string", "minLength": 1},
        "evidence_refs": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}}
      }
    },
    "workItemAbandonedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["terminal_record_id", "authorization_ref", "reason_code"],
      "properties": {
        "terminal_record_id": {"type": "string", "minLength": 1},
        "authorization_ref": {"type": "string", "minLength": 1},
        "reason_code": {"type": "string", "minLength": 1}
      }
    },
    "workItemFinishedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["terminal_state", "terminal_evidence", "terminal_record_id"],
      "properties": {
        "terminal_state": {"enum": ["MERGED", "ESCALATED", "ABANDONED"]},
        "terminal_evidence": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}},
        "terminal_record_id": {"type": "string", "minLength": 1}
      }
    },
    "stopRejectedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["decision_id", "reason_code"],
      "properties": {
        "decision_id": {"type": "string", "minLength": 1},
        "reason_code": {"type": "string", "minLength": 1}
      }
    },
    "waitRejectedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["decision_id", "reason_code"],
      "properties": {
        "decision_id": {"type": "string", "minLength": 1},
        "reason_code": {"type": "string", "minLength": 1}
      }
    },
    "replanRejectedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["decision_id", "reason_code"],
      "properties": {
        "decision_id": {"type": "string", "minLength": 1},
        "reason_code": {"type": "string", "minLength": 1}
      }
    },
    "eventDeliveryFailedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["event_id", "retry_count", "error_code"],
      "properties": {
        "event_id": {"type": "string", "format": "uuid"},
        "retry_count": {"type": "integer", "minimum": 0},
        "error_code": {"type": "string", "minLength": 1}
      }
    },
    "leaseExpiredPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["lease_id", "fencing_token", "expired_at"],
      "properties": {
        "lease_id": {"type": "string", "minLength": 1},
        "fencing_token": {"type": "integer", "minimum": 1},
        "expired_at": {"type": "string", "format": "date-time"}
      }
    },
    "leaseReleasedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["lease_id", "fencing_token", "released_at"],
      "properties": {
        "lease_id": {"type": "string", "minLength": 1},
        "fencing_token": {"type": "integer", "minimum": 1},
        "released_at": {"type": "string", "format": "date-time"}
      }
    },
    "fencingRejectedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["lease_id", "presented_fencing_token", "current_fencing_token"],
      "properties": {
        "lease_id": {"type": "string", "minLength": 1},
        "presented_fencing_token": {"type": "integer", "minimum": 1},
        "current_fencing_token": {"type": "integer", "minimum": 1}
      }
    },
    "capabilityGrantedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["grant_id", "principal_id", "capability_id"],
      "properties": {
        "grant_id": {"type": "string", "minLength": 1},
        "principal_id": {"type": "string", "minLength": 1},
        "capability_id": {"type": "string", "minLength": 1}
      }
    },
    "capabilityRevokedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["revoke_id", "grant_id", "effective_at"],
      "properties": {
        "revoke_id": {"type": "string", "minLength": 1},
        "grant_id": {"type": "string", "minLength": 1},
        "effective_at": {"type": "string", "format": "date-time"}
      }
    },
    "budgetExceededPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["budget_id", "budget_dimension", "limit", "observed"],
      "properties": {
        "budget_id": {"type": "string", "minLength": 1},
        "budget_dimension": {"enum": ["input_tokens", "output_tokens", "tool_calls", "execution_actions", "duration_seconds", "fix_rounds", "spawn_depth", "recovery_queries", "recovery_window_seconds"]},
        "limit": {"type": "integer", "minimum": 0},
        "observed": {"type": "integer", "minimum": 0}
      }
    },
    "circuitBreakerTrippedPayload": {
      "type": "object",
      "additionalProperties": false,
      "required": ["fingerprint", "reason_code"],
      "properties": {
        "fingerprint": {"type": "string", "minLength": 1},
        "reason_code": {"type": "string", "minLength": 1}
      }
    }
  },
  "allOf": [
    {"if": {"properties": {"event_type": {"const": "issue.opened"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/issueOpenedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "issue.updated"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/issueUpdatedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "work_item.created"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/workItemCreatedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "hop.dispatched"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/hopDispatchedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "hop.yielded"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/hopYieldedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "hop.closed"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/hopClosedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "execution.requested"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/executionRequestedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "execution.started"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/executionStartedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "execution.completed"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/executionCompletedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "execution.failed"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/executionFailedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "execution.unknown"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/executionUnknownPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "execution.reconciled"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/executionReconciledPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "execution.recovery.due"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/executionRecoveryDuePayload"}}}},
    {"if": {"properties": {"event_type": {"const": "execution.recovery.failed"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/executionRecoveryFailedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "pull_request.opened"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/pullRequestOpenedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "pull_request.updated"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/pullRequestUpdatedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "check_suite.completed"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/checkSuiteCompletedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "review.requested"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/reviewRequestedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "review.request.failed"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/reviewRequestFailedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "review.completed"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/reviewCompletedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "review.rejected"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/reviewRejectedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "merge.requested"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/mergeRequestedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "merge.authorized"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/mergeAuthorizedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "merge.rejected"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/mergeRejectedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "pull_request.merged"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/pullRequestMergedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "work_item.progressed"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/workItemProgressedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "progress.rejected"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/progressRejectedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "replan.requested"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/replanRequestedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "escalation.requested"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/escalationRequestedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "escalation.rejected"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/escalationRejectedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "work_item.escalated"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/workItemEscalatedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "work_item.abandoned"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/workItemAbandonedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "work_item.finished"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/workItemFinishedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "stop.rejected"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/stopRejectedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "wait.rejected"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/waitRejectedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "replan.rejected"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/replanRejectedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "event.delivery.failed"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/eventDeliveryFailedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "publication.lease.expired"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/leaseExpiredPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "publication.lease.released"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/leaseReleasedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "publication.fencing.rejected"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/fencingRejectedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "capability.granted"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/capabilityGrantedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "capability.revoked"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/capabilityRevokedPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "budget.exceeded"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/budgetExceededPayload"}}}},
    {"if": {"properties": {"event_type": {"const": "circuit_breaker.tripped"}}}, "then": {"properties": {"payload": {"$ref": "#/$defs/circuitBreakerTrippedPayload"}}}}
  ]
}
```

## 14.1 Event Schema 语义验证

JSON Schema 不验证签名、数据库唯一性或外部事实。

接收方必须在 Schema 验证之后执行 §3 定义的语义验证。

每个 `event_type` 必须且只能匹配一个 payload Schema。

`payload` 缺失必须拒绝。

`payload` 为空对象必须拒绝。

未登记字段必须拒绝。

重复 Event Type 条件不得被接受为多分支匹配。

## 14.2 Event Schema Registry Conformance

自动化测试必须提取：

- 正文 Event Type 集合；
- Schema `event_type.enum` 集合；
- 条件分支 Event Type 集合；
- `$defs` 中所有 payload Schema；
- 每个 payload 的 `required` 字段；
- 每个 payload 的 `properties` 字段。

必须满足：

`BodyEventTypes == SchemaEventTypes == ConditionalEventTypes`

并且：

`COUNT(ConditionalEventTypes) == COUNT(UNIQUE(ConditionalEventTypes))`

并且：

`COUNT(SchemaEventTypes) == 44`

每个 Event Type 的 payload Schema 必须与 §3.1.3 和 §3.1.4 一致。

## 14.3 Event Schema 负向测试

以下输入必须拒绝：

- 缺少 `event_type`；
- 未知 `event_type`；
- 缺少 `payload`；
- 空 `payload`；
- payload 字段不属于当前 Event Type；
- `work_item.created` 缺少 `issue_ref`；
- `issue.updated` 缺少 `revision`；
- `execution.failed` 缺少 `execution_id`；
- `execution.failed` 缺少 `error_code`；
- `pull_request.updated` 缺少 `repo`；
- `pull_request.updated` 缺少 `pr_number`；
- `pull_request.updated` 缺少 `head_sha`；
- `review.requested` 缺少 `pr_number`；
- `review.requested` 缺少 `head_sha`；
- `merge.requested` 缺少 `pr_number`；
- `merge.requested` 缺少 `head_sha`；
- `merge.authorized` 缺少 `authorization_id`；
- `work_item.abandoned` 缺少 `authorization_ref`；
- `work_item.escalated` 缺少 `reason_code`；
- `work_item.escalated` 缺少 `evidence_refs`；
- `work_item.finished` 缺少 `terminal_state`；
- `work_item.finished` 缺少 `terminal_evidence`；
- `event.delivery.failed` 缺少 `event_id`；
- `event.delivery.failed` 缺少 `retry_count`；
- 在一个 Event payload 中混入其他 Event 的专属字段；
- 顶层加入未知字段；
- Source Object 加入未知字段。

---

# 15. Appendix B：ContextPack JSON Schema

本 Appendix 定义 ContextPack 的 Draft 2020-12 Schema。

Schema `$id`：

`https://schemas.oachom0831.xyz/so-ma-hop/0.1/context-pack.schema.json`

本次修订新增 `compiled_at`，用于验证 `expires_at` 和时间戳归一化。

所有 Object 层必须 `additionalProperties: false`。

Schema 不能单独表达的跨字段约束由 §15.1 规定的确定性语义验证器执行。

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
    "compiled_at",
    "expires_at",
    "pack_hash"
  ],
  "properties": {
    "protocol_version": {"const": "0.1"},
    "hop_id": {"type": "string", "minLength": 1},
    "work_item_id": {"type": "string", "minLength": 1},
    "event_ref": {"type": "string", "minLength": 1},
    "role": {"enum": ["coordinator", "implementer", "reviewer", "merge_gate"]},
    "principal": {
      "type": "object",
      "additionalProperties": false,
      "required": ["principal_id", "role", "issuer"],
      "properties": {
        "principal_id": {"type": "string", "minLength": 1},
        "role": {"enum": ["coordinator", "implementer", "reviewer", "merge_gate"]},
        "issuer": {"type": "string", "minLength": 1}
      }
    },
    "capability_ref": {"type": "string", "minLength": 1},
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
        "state_version": {"type": "integer", "minimum": 0},
        "fix_round": {"type": "integer", "minimum": 0, "maximum": 3},
        "error_fingerprint_count": {"type": "integer", "minimum": 0},
        "circuit_breaker_state": {"enum": ["closed", "open", "half_open"]},
        "active_lease_id": {"type": ["string", "null"]},
        "fencing_token": {"type": ["integer", "null"], "minimum": 1}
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
        "max_input_tokens": {"type": "integer", "minimum": 1},
        "max_output_tokens": {"type": "integer", "minimum": 1},
        "max_tool_calls": {"type": "integer", "minimum": 1},
        "max_execution_actions": {"type": "integer", "minimum": 1},
        "max_tool_timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 120},
        "max_duration_seconds": {"type": "integer", "minimum": 1, "maximum": 300},
        "input_tokens_used": {"type": "integer", "minimum": 0},
        "output_tokens_used": {"type": "integer", "minimum": 0},
        "tool_calls_used": {"type": "integer", "minimum": 0},
        "execution_actions_used": {"type": "integer", "minimum": 0},
        "started_at": {"type": "string", "format": "date-time"},
        "deadline_at": {"type": "string", "format": "date-time"}
      }
    },
    "task": {
      "type": "object",
      "additionalProperties": false,
      "required": ["objective", "acceptance_criteria", "scope", "out_of_scope"],
      "properties": {
        "objective": {"type": "string", "minLength": 1},
        "acceptance_criteria": {
          "type": "array",
          "minItems": 1,
          "items": {"type": "string", "minLength": 1}
        },
        "scope": {
          "type": "array",
          "uniqueItems": true,
          "items": {"type": "string", "minLength": 1}
        },
        "out_of_scope": {
          "type": "array",
          "uniqueItems": true,
          "items": {"type": "string", "minLength": 1}
        }
      }
    },
    "constraints": {
      "type": "array",
      "uniqueItems": true,
      "items": {"type": "string", "minLength": 1}
    },
    "repository_anchor": {
      "type": ["object", "null"],
      "additionalProperties": false,
      "required": ["repo", "base_sha", "head_sha", "pr_number", "ci_state", "anchor_id"],
      "properties": {
        "repo": {"type": "string", "pattern": "^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$"},
        "base_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "head_sha": {"type": ["string", "null"], "pattern": "^[0-9a-fA-F]{40,64}$"},
        "pr_number": {"type": ["integer", "null"], "minimum": 1},
        "ci_state": {"enum": ["unknown", "pending", "success", "failure", "cancelled"]},
        "anchor_id": {"type": "string", "minLength": 1}
      }
    },
    "compiled_memory": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["record_id", "record_type", "priority", "content", "anchor_id"],
        "properties": {
          "record_id": {"type": "string", "minLength": 1},
          "record_type": {"type": "string", "minLength": 1},
          "priority": {"type": "integer", "minimum": 0},
          "content": {"type": "string"},
          "anchor_id": {"type": ["string", "null"]}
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
      "type": ["object", "null"],
      "additionalProperties": false,
      "required": ["previous_hop_id", "terminal_result", "result_ref"],
      "properties": {
        "previous_hop_id": {"type": "string", "minLength": 1},
        "terminal_result": {
          "enum": ["completed", "yielded", "blocked", "failed", "budget_exhausted"]
        },
        "result_ref": {"type": "string", "minLength": 1}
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
          "evidence_id": {"type": "string", "minLength": 1},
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
          "source": {"type": "string", "minLength": 1},
          "uri": {"type": "string", "format": "uri"},
          "sha256": {"type": ["string", "null"], "pattern": "^[0-9a-f]{64}$"},
          "subject_sha": {"type": ["string", "null"], "pattern": "^[0-9a-fA-F]{40,64}$"}
        }
      }
    },
    "compiled_at": {"type": "string", "format": "date-time"},
    "expires_at": {"type": "string", "format": "date-time"},
    "pack_hash": {"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"}
  },
  "allOf": [
    {
      "if": {"properties": {"role": {"const": "coordinator"}}},
      "then": {"properties": {"principal": {"properties": {"role": {"const": "coordinator"}}}}}
    },
    {
      "if": {"properties": {"role": {"const": "implementer"}}},
      "then": {"properties": {"principal": {"properties": {"role": {"const": "implementer"}}}}}
    },
    {
      "if": {"properties": {"role": {"const": "reviewer"}}},
      "then": {"properties": {"principal": {"properties": {"role": {"const": "reviewer"}}}}}
    },
    {
      "if": {"properties": {"role": {"const": "merge_gate"}}},
      "then": {"properties": {"principal": {"properties": {"role": {"const": "merge_gate"}}}}}
    },
    {
      "if": {"properties": {"state_snapshot": {"properties": {"active_lease_id": {"type": "null"}}}}},
      "then": {"properties": {"state_snapshot": {"properties": {"fencing_token": {"type": "null"}}}}}
    },
    {
      "if": {"properties": {"state_snapshot": {"properties": {"active_lease_id": {"type": "string"}}}}},
      "then": {"properties": {"state_snapshot": {"properties": {"fencing_token": {"type": "integer", "minimum": 1}}}}}
    }
  ]
}
```

## 15.1 ContextPack 确定性语义验证

JSON Schema 验证后，Context Compiler 和 Driver 必须执行以下语义规则。

### 15.1.1 Role 一致性

必须满足：

`ContextPack.role == ContextPack.principal.role`

不一致时拒绝。

### 15.1.2 Action 集合互斥

必须满足：

`intersection(allowed_actions, forbidden_actions) == empty_set`

交集非空时拒绝。

### 15.1.3 Budget 时间关系

必须满足：

`budget.deadline_at > budget.started_at`

`compiled_at >= budget.started_at`

`expires_at > compiled_at`

`expires_at <= budget.deadline_at`

任一条件不成立时拒绝。

### 15.1.4 Budget 使用量关系

必须满足：

- `input_tokens_used <= max_input_tokens`；
- `output_tokens_used <= max_output_tokens`；
- `tool_calls_used <= max_tool_calls`；
- `execution_actions_used <= max_execution_actions`。

超限时不得编译可执行 ContextPack。

### 15.1.5 Lease 与 Fencing 组合

必须满足：

- `active_lease_id == null` 时 `fencing_token == null`；
- `active_lease_id != null` 时 `fencing_token` 是大于等于 1 的整数。

Lease 是否真实有效必须由 Lease Store 验证，不能仅靠 Schema。

### 15.1.6 集合排序键唯一

必须满足：

- `compiled_memory.record_id` 唯一；
- `evidence_manifest.evidence_id` 唯一；
- `constraints` 无重复；
- `allowed_actions` 无重复；
- `forbidden_actions` 无重复；
- `task.scope` 无重复；
- `task.out_of_scope` 无重复。

### 15.1.7 Scope 互斥

必须满足：

`intersection(task.scope, task.out_of_scope) == empty_set`

否则拒绝。

### 15.1.8 Evidence 绑定

每个 Evidence 必须：

- 属于当前 WorkItem；
- 对当前 Role 可读；
- 未被撤销；
- URI 可解析；
- SHA 摘要匹配；
- Subject SHA 与相关 Anchor 一致。

### 15.1.9 Hash 计算

`pack_hash` 必须严格按 §4.11 执行。

不得使用其他算法替代。

## 15.2 ContextPack Schema 负向测试

以下输入必须拒绝：

- 未知顶层字段；
- 未知嵌套字段；
- 缺少 `compiled_at`；
- `role` 与 `principal.role` 不一致；
- `allowed_actions` 与 `forbidden_actions` 有交集；
- `deadline_at <= started_at`；
- `expires_at <= compiled_at`；
- `expires_at > deadline_at`；
- `active_lease_id=null` 且 `fencing_token` 非空；
- `active_lease_id` 非空且 `fencing_token=null`；
- 重复 `record_id`；
- 重复 `evidence_id`；
- Scope 与 Out Of Scope 重叠；
- 超过预算上限；
- 无效 SHA；
- 无效 Evidence URI；
- 非法 `pack_hash`；
- JCS 规范化后 Hash 不匹配。

---

# 16. Appendix C：Decision JSON Schema

本 Appendix 定义 Decision 的 Draft 2020-12 Schema。

Schema `$id`：

`https://schemas.oachom0831.xyz/so-ma-hop/0.1/decision.schema.json`

每个 Action 使用独立的 parameters Schema。

每个 Action 的参数对象均设置 `additionalProperties: false`。

Action 与 parameters Schema 必须一一匹配。

不得使用所有 Action 参数字段全集共用一个对象。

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
    "protocol_version": {"const": "0.1"},
    "decision_id": {"type": "string", "minLength": 1},
    "hop_id": {"type": "string", "minLength": 1},
    "work_item_id": {"type": "string", "minLength": 1},
    "pack_hash": {"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"},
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
    "rationale": {"type": "string", "minLength": 1, "maxLength": 4000},
    "input_refs": {
      "type": "array",
      "uniqueItems": true,
      "items": {"type": "string", "minLength": 1}
    },
    "expected_state_version": {"type": "integer", "minimum": 0},
    "budget_reservation": {
      "type": "object",
      "additionalProperties": false,
      "required": ["input_tokens", "output_tokens", "tool_calls", "execution_actions"],
      "properties": {
        "input_tokens": {"type": "integer", "minimum": 0},
        "output_tokens": {"type": "integer", "minimum": 0},
        "tool_calls": {"type": "integer", "minimum": 0},
        "execution_actions": {"type": "integer", "minimum": 0}
      }
    },
    "parameters": {
      "oneOf": [
        {"$ref": "#/$defs/dispatchParameters"},
        {"$ref": "#/$defs/applyPatchParameters"},
        {"$ref": "#/$defs/requestReviewParameters"},
        {"$ref": "#/$defs/verdictParameters"},
        {"$ref": "#/$defs/escalateParameters"},
        {"$ref": "#/$defs/stopParameters"},
        {"$ref": "#/$defs/recordProgressParameters"},
        {"$ref": "#/$defs/waitForEventParameters"},
        {"$ref": "#/$defs/requestReplanParameters"}
      ]
    },
    "requested_at": {"type": "string", "format": "date-time"}
  },
  "$defs": {
    "leaseRef": {
      "type": "object",
      "additionalProperties": false,
      "required": ["lease_id", "fencing_token", "resource_id", "holder_principal_id"],
      "properties": {
        "lease_id": {"type": "string", "minLength": 1},
        "fencing_token": {"type": "integer", "minimum": 1},
        "resource_id": {"type": "string", "minLength": 1},
        "holder_principal_id": {"type": "string", "minLength": 1}
      }
    },
    "patchRef": {
      "type": "object",
      "additionalProperties": false,
      "required": ["kind", "uri", "sha256", "size_bytes", "media_type", "encoding", "artifact_id"],
      "properties": {
        "kind": {"enum": ["git_blob", "ma_artifact"]},
        "uri": {"type": "string", "format": "uri"},
        "sha256": {"type": "string", "pattern": "^[0-9a-f]{64}$"},
        "size_bytes": {"type": "integer", "minimum": 1},
        "media_type": {"const": "text/x-diff"},
        "encoding": {"const": "utf-8"},
        "artifact_id": {"type": ["string", "null"]}
      },
      "allOf": [
        {
          "if": {"properties": {"kind": {"const": "ma_artifact"}}},
          "then": {"properties": {"artifact_id": {"type": "string", "minLength": 1}}}
        },
        {
          "if": {"properties": {"kind": {"const": "git_blob"}}},
          "then": {"properties": {"artifact_id": {"type": "null"}}}
        }
      ]
    },
    "testPlanStep": {
      "oneOf": [
        {
          "type": "object",
          "additionalProperties": false,
          "required": ["step_id", "kind", "profile", "argv", "suite_id", "required", "timeout_seconds", "working_directory"],
          "properties": {
            "step_id": {"type": "string", "minLength": 1},
            "kind": {"const": "command"},
            "profile": {"type": "string", "minLength": 1},
            "argv": {"type": "array", "minItems": 1, "items": {"type": "string"}},
            "suite_id": {"type": "null"},
            "required": {"type": "boolean"},
            "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 120},
            "working_directory": {"type": "string", "minLength": 1}
          }
        },
        {
          "type": "object",
          "additionalProperties": false,
          "required": ["step_id", "kind", "profile", "argv", "suite_id", "required", "timeout_seconds", "working_directory"],
          "properties": {
            "step_id": {"type": "string", "minLength": 1},
            "kind": {"const": "test_suite"},
            "profile": {"type": "string", "minLength": 1},
            "argv": {"type": "null"},
            "suite_id": {"type": "string", "minLength": 1},
            "required": {"type": "boolean"},
            "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 120},
            "working_directory": {"type": "string", "minLength": 1}
          }
        },
        {
          "type": "object",
          "additionalProperties": false,
          "required": ["step_id", "kind", "profile", "argv", "suite_id", "required", "timeout_seconds", "working_directory"],
          "properties": {
            "step_id": {"type": "string", "minLength": 1},
            "kind": {"const": "policy_check"},
            "profile": {"type": "string", "minLength": 1},
            "argv": {"type": "null"},
            "suite_id": {"type": "string", "minLength": 1},
            "required": {"type": "boolean"},
            "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 120},
            "working_directory": {"type": "string", "minLength": 1}
          }
        }
      ]
    },
    "dispatchParameters": {
      "type": "object",
      "additionalProperties": false,
      "required": ["target_role", "task_ref", "context_policy"],
      "properties": {
        "target_role": {"enum": ["coordinator", "implementer", "reviewer"]},
        "task_ref": {"type": "string", "minLength": 1},
        "context_policy": {"type": "string", "minLength": 1}
      }
    },
    "applyPatchParameters": {
      "type": "object",
      "additionalProperties": false,
      "required": [
        "repo",
        "base_sha",
        "patch_ref",
        "test_plan",
        "lease_ref",
        "request_id",
        "sandbox_profile",
        "timeout_seconds",
        "working_tree_policy"
      ],
      "properties": {
        "repo": {"type": "string", "pattern": "^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$"},
        "base_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "patch_ref": {"$ref": "#/$defs/patchRef"},
        "test_plan": {
          "type": "array",
          "minItems": 1,
          "items": {"$ref": "#/$defs/testPlanStep"}
        },
        "lease_ref": {"$ref": "#/$defs/leaseRef"},
        "request_id": {"type": "string", "minLength": 1},
        "sandbox_profile": {"type": "string", "minLength": 1},
        "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 120},
        "working_tree_policy": {"const": "clean_exact_base"}
      }
    },
    "requestReviewParameters": {
      "type": "object",
      "additionalProperties": false,
      "required": ["pr_number", "head_sha", "reviewer_role", "review_scope", "review_request_id"],
      "properties": {
        "pr_number": {"type": "integer", "minimum": 1},
        "head_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "reviewer_role": {"const": "reviewer"},
        "review_scope": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}},
        "review_request_id": {"type": "string", "minLength": 1}
      }
    },
    "verdictParameters": {
      "type": "object",
      "additionalProperties": false,
      "required": ["verdict", "reviewed_head_sha", "evidence_refs", "findings"],
      "properties": {
        "verdict": {"enum": ["approve", "request_changes", "reject"]},
        "reviewed_head_sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40,64}$"},
        "evidence_refs": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}},
        "findings": {"type": "array", "items": {"type": "string"}}
      }
    },
    "escalateParameters": {
      "type": "object",
      "additionalProperties": false,
      "required": ["reason_code", "evidence_refs", "required_authority"],
      "properties": {
        "reason_code": {"type": "string", "minLength": 1},
        "evidence_refs": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}},
        "required_authority": {"type": "string", "minLength": 1}
      }
    },
    "stopParameters": {
      "type": "object",
      "additionalProperties": false,
      "required": ["terminal_reason", "terminal_evidence_refs"],
      "properties": {
        "terminal_reason": {"type": "string", "minLength": 1},
        "terminal_evidence_refs": {"type": "array", "uniqueItems": true, "items": {"type": "string", "minLength": 1}}
      }
    },
    "recordProgressParameters": {
      "type": "object",
      "additionalProperties": false,
      "required": ["state_delta", "evidence_refs"],
      "properties": {
        "state_delta": {
          "type": "object",
          "additionalProperties": false,
          "required": ["progress_ref", "phase_note"],
          "properties": {
            "progress_ref": {"type": "string", "minLength": 1},
            "phase_note": {"type": "string", "minLength": 1}
          }
        },
        "evidence_refs": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}}
      }
    },
    "waitForEventParameters": {
      "type": "object",
      "additionalProperties": false,
      "required": ["event_filter", "deadline_at"],
      "properties": {
        "event_filter": {
          "type": "object",
          "additionalProperties": false,
          "required": ["event_types", "correlation_id"],
          "properties": {
            "event_types": {
              "type": "array",
              "minItems": 1,
              "uniqueItems": true,
              "items": {
                "enum": [
                  "issue.updated",
                  "execution.completed",
                  "execution.failed",
                  "execution.unknown",
                  "execution.reconciled",
                  "pull_request.updated",
                  "check_suite.completed",
                  "review.completed",
                  "publication.lease.expired"
                ]
              }
            },
            "correlation_id": {"type": "string", "minLength": 1}
          }
        },
        "deadline_at": {"type": "string", "format": "date-time"}
      }
    },
    "requestReplanParameters": {
      "type": "object",
      "additionalProperties": false,
      "required": ["blocker_refs", "proposed_scope"],
      "properties": {
        "blocker_refs": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}},
        "proposed_scope": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string", "minLength": 1}}
      }
    }
  },
  "allOf": [
    {
      "if": {"properties": {"action": {"const": "dispatch"}}},
      "then": {"properties": {"parameters": {"$ref": "#/$defs/dispatchParameters"}}}
    },
    {
      "if": {"properties": {"action": {"const": "apply_patch_via_sandbox"}}},
      "then": {"properties": {"parameters": {"$ref": "#/$defs/applyPatchParameters"}}}
    },
    {
      "if": {"properties": {"action": {"const": "request_review"}}},
      "then": {"properties": {"parameters": {"$ref": "#/$defs/requestReviewParameters"}}}
    },
    {
      "if": {"properties": {"action": {"const": "verdict"}}},
      "then": {"properties": {"parameters": {"$ref": "#/$defs/verdictParameters"}}}
    },
    {
      "if": {"properties": {"action": {"const": "escalate"}}},
      "then": {"properties": {"parameters": {"$ref": "#/$defs/escalateParameters"}}}
    },
    {
      "if": {"properties": {"action": {"const": "stop"}}},
      "then": {"properties": {"parameters": {"$ref": "#/$defs/stopParameters"}}}
    },
    {
      "if": {"properties": {"action": {"const": "record_progress"}}},
      "then": {"properties": {"parameters": {"$ref": "#/$defs/recordProgressParameters"}}}
    },
    {
      "if": {"properties": {"action": {"const": "wait_for_event"}}},
      "then": {"properties": {"parameters": {"$ref": "#/$defs/waitForEventParameters"}}}
    },
    {
      "if": {"properties": {"action": {"const": "request_replan"}}},
      "then": {"properties": {"parameters": {"$ref": "#/$defs/requestReplanParameters"}}}
    }
  ]
}
```

## 16.1 Decision Schema 语义验证

Schema 验证之后，SO 必须执行以下检查：

1. `action` 与唯一参数 Schema 匹配。
2. `decision_id` 未被其他内容使用。
3. `hop_id` 当前有效。
4. `work_item_id` 与 Hop 所属 WorkItem 一致。
5. `pack_hash` 与当前有效 ContextPack 一致。
6. `expected_state_version` 与当前 State Version 一致。
7. Principal Role 有权提议该 Action。
8. Capability 允许该 Action。
9. Grant 允许该 Action。
10. Revoke 未使授权失效。
11. Budget Reservation 已原子预留。
12. `input_refs` 均属于当前允许 Evidence。
13. Action 参数符合当前 Task Scope。
14. 适用时 Lease 和 fencing token 有效。
15. `request_id` 未与其他 Payload Digest 冲突。

任何一项失败，必须拒绝执行。

## 16.2 Action 与参数 Schema 一一对应

必须满足：

| Action | 唯一参数 Schema |
|---|---|
| `dispatch` | `dispatchParameters` |
| `apply_patch_via_sandbox` | `applyPatchParameters` |
| `request_review` | `requestReviewParameters` |
| `verdict` | `verdictParameters` |
| `escalate` | `escalateParameters` |
| `stop` | `stopParameters` |
| `record_progress` | `recordProgressParameters` |
| `wait_for_event` | `waitForEventParameters` |
| `request_replan` | `requestReplanParameters` |

每个 Action 的参数对象必须只允许本 Action 的字段。

例如：

- `dispatch` 不允许 `state_delta`；
- `dispatch` 不允许 `reviewed_head_sha`；
- `apply_patch_via_sandbox` 不允许 `verdict`；
- `apply_patch_via_sandbox` 不允许 `findings`；
- `request_review` 不允许 `patch_ref`；
- `verdict` 不允许 `lease_ref`；
- `escalate` 不允许 `state_delta`；
- `stop` 不允许 `required_authority`；
- `record_progress` 不允许 `event_filter`；
- `wait_for_event` 不允许 `patch_ref`；
- `request_replan` 不允许 `terminal_evidence_refs`。

## 16.3 Decision Schema 负向测试

以下输入必须拒绝：

- 未知 Action；
- 未知顶层字段；
- 缺失 `parameters`；
- 缺失 Action 专属必填字段；
- Action A 混入 Action B 参数；
- `dispatch` 参数中出现 `state_delta`；
- `apply_patch_via_sandbox` 参数中出现 `verdict`；
- `request_review` 参数中出现 `patch_ref`；
- `verdict` 参数中出现 `lease_ref`；
- `escalate` 参数中出现 `event_filter`；
- `stop` 参数中出现 `required_authority`；
- `record_progress` 参数中出现 `deadline_at`；
- `wait_for_event` 参数中出现 `patch_ref`；
- `request_replan` 参数中出现 `reviewed_head_sha`；
- `apply_patch_via_sandbox` 缺少 `request_id`；
- `apply_patch_via_sandbox` 缺少 `patch_ref.sha256`；
- `apply_patch_via_sandbox` 缺少 `lease_ref.fencing_token`；
- `apply_patch_via_sandbox` Test Plan 没有 required Step；
- `apply_patch_via_sandbox` 使用不受支持的 `working_tree_policy`；
- 同一个 Decision 重复提交但参数 Digest 不同。

---

# 17. Protocol Freeze Criteria

本规范进入正式冻结状态前，必须满足以下全部条件。

## 17.1 Schema 条件

1. Event Schema 通过 JSON Schema Draft 2020-12 校验。
2. ContextPack Schema 通过 JSON Schema Draft 2020-12 校验。
3. Decision Schema 通过 JSON Schema Draft 2020-12 校验。
4. 三份 Schema 的顶层对象均设置 `additionalProperties: false`。
5. 所有嵌套对象均设置 `additionalProperties: false`。
6. Event Type Enum 与 §3.1.3 完全一致。
7. Event Type 每项恰好对应一个 payload 条件。
8. 每个 Event payload 都有独立封闭 Schema。
9. Decision 每个 Action 都有独立 parameters Schema。
10. Decision Action 与 parameters Schema 一一匹配。
11. 未知字段测试全部通过。
12. 未知枚举测试全部通过。
13. 缺少必填字段测试全部通过。

## 17.2 执行条件

1. Sandbox Execution Contract 有独立实现验收。
2. Patch Reference 可解析且内容摘要可验证。
3. Base SHA 和 clean working tree 前置条件可验证。
4. Test Plan 有封闭结构和确定执行语义。
5. 默认 Sandbox Action 不创建 Commit、不 Push、不 Merge。
6. Execution Receipt 必需字段完整。
7. Request ID 生成和持久化责任明确。
8. 同一 Request ID 不得绑定不同 Payload Digest。
9. Unknown 结果不得盲目重放。
10. Action Result Registry 与 Event Registry 一致。

## 17.3 Hash 条件

1. 使用 RFC 8785 JCS。
2. 时间戳规范化规则明确。
3. 数字和负零规则明确。
4. Unicode 不执行额外规范化。
5. 重复 Object Key 被拒绝。
6. 集合排序键唯一。
7. 排除字段唯一且封闭。
8. Golden Test 覆盖整数、小数、负零、时间、Unicode、Emoji、嵌套 Object、Null、空数组、空对象和排序键重复。
9. 至少两个独立语言实现通过相同 Golden Test。
10. 两个实现的规范 UTF-8 字节完全一致。

## 17.4 Recovery 条件

1. `execution.unknown` 创建 Recovery Record。
2. Recovery Record 绑定原始 Request ID。
3. `unknown_since` 是持久化权威时间。
4. Recovery Controller 具备启动扫描。
5. Recovery Controller 具备周期扫描。
6. Recovery Controller 具备 Claim Lease 和 fencing。
7. 每次查询都有独立 Query Receipt。
8. Recovery Deadline 是绝对时间。
9. 到期升级具备原子持久化 Outbox。
10. 升级 Event 失败后可以恢复。
11. 原始执行确认后 Recovery Record 可以关闭。
12. 无法确认时不得生成新的逻辑请求。

## 17.5 Terminal 条件

1. MERGED 的 Required Checks 来源明确。
2. CI Check 与候选 SHA 绑定。
3. Reviewer Verdict 有完整有效性判定。
4. Merge Authorization 字段和状态明确。
5. Publication Fencing 有执行时 Receipt。
6. Branch Protection 来自 GitHub 权威配置。
7. ESCALATED 必须有 Owner Acceptance。
8. ABANDONED Policy 有独立 Schema。
9. ABANDONED Policy 具有版本、范围、有效期和撤销规则。
10. Terminal Writer 唯一。
11. 终态互斥。
12. Terminal Evidence Snapshot 完整。
13. Terminal Writer 使用原子 CAS。

## 17.6 权限条件

1. Grant 的唯一初始授权来源是 Owner Authority。
2. Coordinator 不能给自己 Grant。
3. Grant 不能扩大父授权。
4. Merge Gate Capability 只能由 Owner Authority 初始签发。
5. Revoke 必须使相关 Capability 失效。
6. Revoke 必须使旧 ContextPack 失效。
7. Revoke 必须使未执行 Decision 失效。
8. SO 服务端执行 Session Read 授权。
9. Reviewer 无法直接或间接读取 Implementer 原始 Session。
10. MA Allowlist 与 SO Session Read Authorization 双层执行。

## 17.7 Budget 条件

1. Reservation 有唯一 ID。
2. Reservation 绑定唯一 Decision。
3. Reservation 状态转移原子。
4. Decision 拒绝时释放未执行预留。
5. Unknown 时保留可能已消耗预算。
6. 部分失败按实际用量结算。
7. Token 超额不能被裁剪。
8. 重投递不重复预留。
9. Budget Ledger 有持久化记录。
10. SO Job Wait 单次等待不超过 120 秒。

## 17.8 Hop 条件

1. 七个阶段定义完整。
2. 所有允许转移边定义完整。
3. 所有禁止转移边定义完整。
4. Hop 终结结果唯一。
5. Hop Close 与 WorkItem Terminal State 分离。
6. Lease Release 和 Transfer 有确定性事务。
7. Controller 重启后可恢复。
8. 未知执行不导致错误完成。
9. Budget 结算或 Recovery 接管完成。
10. Outbox 持久化完成。

## 17.9 双仓条件

1. MA Canonical 文档与 SO 契约镜像一致。
2. SO、MA、Driver 和 Sandbox Broker 协议版本一致。
3. 三份 Schema Digest 一致。
4. Event Registry 一致。
5. Action Registry 一致。
6. JCS Golden Test 一致。
7. Terminal Predicate 测试一致。
8. 权限测试一致。
9. Recovery 测试一致。
10. Owner 批准协议冻结。

**本规范冻结后，Driver、MA、SO 和 Sandbox Broker 必须以本规范为唯一协议靶子。**

任何实现偏差必须通过正式协议变更解决，不得通过 Prompt 约定、私有字段、隐式兼容或单方实现扩展来绕过。

---

**End of SO-MA-HOP/0.1 Specification**
