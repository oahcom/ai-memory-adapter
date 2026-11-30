# Deterministic Loop Driver + Sandbox Broker Contract

- Contract version: `0.1`
- Implementation language: Rust 2021
- Status: Sandbox reference implementation
- Scope: Deterministic event transport, one-hop decision binding, fenced publication planning
- Network access: Forbidden
- LLM invocation: Forbidden
- Autonomous publication: Disabled

本文定义 `ai-memory-adapter` 中极薄 Loop Driver 与 Sandbox Broker 的接口契约、状态绑定规则、幂等语义和发布 fencing 边界。

本文区分三种内容：

1. 已实现：可以由当前 Rust 类型、函数和测试直接验证。
2. 契约要求：后续持久化实现必须遵守的确定性规则。
3. 未实现：当前内存模型不具备的生产能力，不得据此宣称已经获得生产授权。

---

## 1. 位置裁定与依赖边界

### 1.1 位置裁定

Loop Driver 与 Sandbox Broker 放置在 `ai-memory-adapter` 内，作为独立模块：

- `src/loop_driver.rs`
- `src/sandbox_broker.rs`

不放入 `chatgpt-session-ops`，也不在本轮创建独立 crate。

### 1.2 裁定依据

1. `src/adapter/mod.rs:16-23` 已定义 `MemoryAdapter` 的 `store`、`query`、`inject_context` 接口。Loop Driver 需要消费工作记忆能力，但不应改变其存储抽象。
2. `src/adapter/models.rs:12-24` 和 `:74-82` 已定义记忆条目与查询模型；`:86-128` 已要求查询必须具备 `work_item_id` 或 `session_id`。因此工作项上下文应继续以现有适配器模型为基础，而不是在 so-mcp 中复制记忆存储。
3. `src/context/injector.rs:152-207`、`:209-273` 已分别支持 session 与 work item 上下文注入，并在 work item 注入时对越界条目 fail-closed。新模块不应绕过该隔离边界。
4. `chatgpt-session-ops/src/session_ops/authority.py:385`、`:934`、`:1171`、`:1554` 已存在权威 WorkItem 状态和 session link 管理能力，但该仓库没有 outbox、lease、fencing 或 Publication Broker 实现。
5. `14-ai-development/ai-run-003-event-driven-owner-worker-runtime.zh-CN.md:123-146` 和 `ADR-RUN-001-durable-store-and-transaction-boundaries.md:107` 要求发布边界具备租约 fencing、幂等和不确定结果对账。这属于独立编排层，不应混入 MemoryAdapter 或现有 session 管理服务。

### 1.3 最小依赖面

允许：

- Rust 标准库。
- `serde`、`serde_json`。
- 已有的 `chrono`、`uuid`、`thiserror`。
- 通过 trait port 提供的权威状态快照和发布记录能力。
- `MemoryAdapter` 的现有公开能力作为上层上下文编译入口。

禁止：

- 从 `loop_driver` 或 `sandbox_broker` 反向依赖 `memory-stdio`。
- 将 LLM、ChatGPT 会话、提示词执行器作为模块依赖。
- 将 GitHub API client、installation token 或 GitHub 凭据引入 worker。
- 将 `MemoryAdapter` 当成 GitHub 状态或 WorkItem 状态的权威来源。
- 将内存端口实现伪装成持久化事务或分布式锁。
- 引入 `std::process::Command`、网络请求或真实等待。
- 新增 Cargo 依赖。

依赖方向：

```text
External Event Source
        |
        v
    Loop Driver
        |
        +------> MemoryAdapter / State Packet
        |
        v
 One-Hop Decision Contract
        |
        v
 Sandbox Broker
        |
        +------> WorkItemPort
        |
        +------> GitHubPort
        |
        v
 PublishDecision / PublishPlan
```

上述箭头表示数据与接口依赖，不表示本轮已经连接外部系统。

### 1.4 与六块总体设计的接口缝

| 总体设计 | 本模块接口 | 本轮边界 |
|---|---|---|
| ① 事件驱动无状态协调 | `EventEnvelope`、`parse_event`、`LoopDriver` | 事件解析和内存幂等 |
| ② 确定性执行面与 Broker | `PublishRequest`、`evaluate_publish`、`PublishDecision` | 纯函数发布校验 |
| ③ 工作记忆编译器 | `StatePacket`、`StatePacket::digest` | 状态包输入契约 |
| ④ FSM、单调棘轮、熔断器 | `ProcessingState`、`FencingToken` | 状态快照和内存 token |
| ⑤ 能力衰减和信任边界 | `Role`、`AllowedAction`、`owner_approved` | 角色与动作绑定 |
| ⑥ WorkItem DAG 和并发合并队列 | `work_idempotency_key`、`WorkItemPort` | 工作级去重接口，不实现 DAG |

---

## 2. 事件契约

### 2.1 事件名称闭集

当前 `EventType` 仅允许：

| 外部事件名称 | Rust 变体 | Payload 类型 |
|---|---|---|
| `job.terminal` | `JobTerminal` | `JobTerminalPayload` |
| `pr.check_completed` | `PrCheckCompleted` | `PrCheckCompletedPayload` |
| `review.submitted` | `ReviewSubmitted` | `ReviewSubmittedPayload` |

`EventType` 使用 `serde(rename_all = "snake_case")`，但外部事件名称由 `EventType::as_str()` 返回，必须使用上述带点号的精确名称。

未知事件必须由 `parse_event` 返回 `DriverError::UnknownEvent`。

事件版本不等于 `0.1` 时返回 `DriverError::UnsupportedContract`。

### 2.2 EventEnvelope

`EventEnvelope` 是外部事件的统一信封。

| 字段 | Rust 类型 | 必填 | 说明 |
|---|---|---|---|
| `contract_version` | `String` | 是 | 当前固定为 `0.1` |
| `repository_id` | `u64` | 是 | 仓库数值 ID |
| `delivery_id` | `String` | 是 | 原始投递 ID |
| `event_type` | `String` | 是 | 闭集事件名称 |
| `entity_number` | `u64` | 是 | issue/PR/job 所属工作对象编号 |
| `payload` | `serde_json::Value` | 是 | 对应事件 payload |

`entity_number` 必须大于零。

### 2.3 公共 Payload 字段

三个事件都包含 `CommonPayload`。

| 字段 | 类型 | 必填 | 约束 |
|---|---|---|---|
| `repository_id` | `u64` | 是 | 必须等于信封值 |
| `delivery_id` | `String` | 是 | 必须等于信封值 |
| `work_item_id` | `String` | 是 | 非空 |
| `target_revision` | `String` | 是 | 非空 |
| `work_category` | `String` | 是 | 非空 |
| `approved_prompt_digest` | `String` | 是 | 非空 |
| `occurred_at` | `DateTime<Utc>` | 是 | RFC 3339 时间，反序列化为 UTC |

公共字段在三个 payload 中使用 `#[serde(flatten)]`。

### 2.4 job.terminal

类型：`JobTerminalPayload`

除公共字段外：

| 字段 | 类型 | 必填 | 枚举 |
|---|---|---|---|
| `job_id` | `String` | 是 | 非空标识 |
| `terminal_status` | `TerminalStatus` | 是 | `completed`、`failed`、`cancelled` |

### 2.5 pr.check_completed

类型：`PrCheckCompletedPayload`

除公共字段外：

| 字段 | 类型 | 必填 | 枚举 |
|---|---|---|---|
| `pr_number` | `u64` | 是 | PR 编号 |
| `head_sha` | `String` | 是 | head revision |
| `base_sha` | `String` | 是 | base revision |
| `conclusion` | `CheckConclusion` | 是 | `success`、`failure`、`cancelled`、`neutral` |

### 2.6 review.submitted

类型：`ReviewSubmittedPayload`

除公共字段外：

| 字段 | 类型 | 必填 | 枚举 |
|---|---|---|---|
| `pr_number` | `u64` | 是 | PR 编号 |
| `review_id` | `String` | 是 | Review 标识 |
| `review_state` | `ReviewState` | 是 | `approved`、`changes_requested`、`commented`、`dismissed` |

### 2.7 时间与 payload 校验

`DateTime<Utc>` 使用 chrono 的 serde 实现。

事件解析函数：

```rust
parse_event(envelope: &EventEnvelope) -> Result<ValidatedEvent, DriverError>
```

执行以下校验：

1. `contract_version == "0.1"`。
2. `delivery_id` 非空。
3. `entity_number > 0`。
4. `event_type` 在闭集内。
5. payload 符合对应结构。
6. payload 的 `repository_id` 与 envelope 一致。
7. payload 的 `delivery_id` 与 envelope 一致。
8. `work_item_id`、`target_revision`、`work_category`、`approved_prompt_digest` 非空。

不符合条件时返回稳定的 `DriverError`。

当前 serde 结构没有配置 `deny_unknown_fields`。因此未知 payload 字段不会自动被拒绝；事件白名单限制的是事件类型，不等同于 JSON 对象的严格额外字段拒绝。

### 2.8 投递级幂等键

函数：

```rust
delivery_idempotency_key(repository_id: u64, delivery_id: &str) -> String
```

精确格式：

```text
github:<repository_id>:<delivery_id>
```

示例：

```text
github:123:delivery-1
```

这是投递级唯一标识。

### 2.9 工作级幂等键

函数：

```rust
work_idempotency_key(
    repository_id: u64,
    entity_number: u64,
    target_revision: &str,
    work_category: &str,
    approved_prompt_digest: &str,
) -> String
```

精确格式：

```text
github:<repository_id>:<entity_number>:<target_revision>:<work_category>:<approved_prompt_digest>
```

示例：

```text
github:123:1795:revision-001:implementation:prompt-001
```

工作级幂等键与 AI-RUN-003 §5.3 的口径一致：

- 仓库；
- issue/PR 编号；
- 目标修订；
- 工作类别；
- 已批准 Prompt 摘要。

两个幂等键用途不同，不得相互替代。

### 2.10 重放、乱序和迟到

| 情况 | 确定性规则 | 禁止行为 |
|---|---|---|
| 重复投递，同一 delivery ID | 返回 `DuplicateDelivery` | 再次创建相同投递的工作 |
| 不同 delivery ID，但工作键相同 | 返回 `DuplicateWork` | 重复执行相同工作 |
| 不同 revision 的事件 | 形成不同工作键，允许进入后续状态核验 | 直接沿用旧 revision 的授权 |
| 乱序事件 | 必须以当前权威状态快照重新判断 | 仅凭事件到达顺序改变状态或获得写权限 |
| 迟到事件 | 必须重新校验 revision、状态、租约和 SHA | 使用过期事件中的旧状态执行发布 |
| 已被 supersede 的事件 | 当前 fencing token 不匹配时拒绝发布 | 旧 token 恢复授权 |

当前 `LoopDriver` 是进程内 `HashSet` 去重实现，不具备持久化去重和事件排序能力。

当前 `parse_event` 不比较 `occurred_at` 与权威状态版本。乱序和迟到事件的授权拒绝最终必须由权威状态与 Broker fencing 完成，不能将当前内存去重能力误认为完整事件排序系统。

---

## 3. 一跳决策请求契约

### 3.1 角色闭集

类型：`Role`

| Rust 变体 | Serde 值 | 逻辑身份 |
|---|---|---|
| `AOwnerArbiter` | `a_owner_arbiter` | A：Owner 裁决 |
| `BArchitectureAuthority` | `b_architecture_authority` | B：架构权威 |
| `CImplementationWorker` | `c_implementation_worker` | C：实现执行 |
| `DVerificationWorker` | `d_verification_worker` | D：验证执行 |
| `ESecurityReviewer` | `e_security_reviewer` | E：安全审查 |
| `FIntegrationWorker` | `f_integration_worker` | F：集成执行 |
| `GReleaseAuthority` | `g_release_authority` | G：发布权威 |
| `HEvidenceAuditor` | `h_evidence_auditor` | H：证据审计 |
| `IRecoveryWorker` | `i_recovery_worker` | I：恢复执行 |

本模块只定义角色标识，不实现角色身份认证或授权凭证签发。

### 3.2 允许动作闭集

类型：`AllowedAction`

| Rust 变体 | Serde 值 | 含义 |
|---|---|---|
| `Continue` | `continue` | 继续当前流程 |
| `RequestEvidence` | `request_evidence` | 请求补充证据 |
| `Block` | `block` | 阻断 |
| `Retry` | `retry` | 请求重试 |
| `Complete` | `complete` | 请求完成 |
| `Cancel` | `cancel` | 请求取消 |
| `NoOp` | `no_op` | 不采取动作 |

动作必须存在于 `DecisionRequest.allowed_actions`。

不在该列表中的动作由 `parse_receipt` 返回 `DriverError::ReceiptMismatch`。

这些动作是决策回执，不代表执行器已经执行对应操作。

### 3.3 ProcessingState

类型：`ProcessingState`

| Rust 变体 | Serde `state` 值 |
|---|---|
| `Discovered` | `DISCOVERED` |
| `Eligible` | `ELIGIBLE` |
| `Queued` | `QUEUED` |
| `Leased` | `LEASED` |
| `Running` | `RUNNING` |
| `EvidencePending` | `EVIDENCE_PENDING` |
| `Completed` | `COMPLETED` |
| `Blocked` | `BLOCKED` |
| `RetryWait` | `RETRY_WAIT` |
| `DeadLetter` | `DEAD_LETTER` |
| `Cancelled` | `CANCELLED` |
| `Superseded` | `SUPERSEDED` |
| `Failed` | `FAILED` |

当前类型使用内部标签 `state`。

它表达处理状态，不等于 so-mcp WorkItem 的 `active`、`paused`、`completed`、`cancelled` 状态。两者之间不得进行无条件同名映射。

### 3.4 StatePacket

类型：`StatePacket`

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `work_item_id` | `String` | 是 | 工作项 ID |
| `state_version` | `u64` | 是 | 状态版本 |
| `work_item_state` | `ProcessingState` | 是 | 当前处理状态 |
| `target_revision` | `String` | 是 | 目标 revision |
| `base_sha` | `String` | 是 | 预期 base SHA |
| `head_sha` | `String` | 是 | 预期 head SHA |
| `fencing_token` | `u64` | 是 | 租约 fencing token |
| `prompt_digest` | `String` | 是 | Prompt 摘要 |
| `allowed_paths` | `Vec<String>` | 是 | 允许操作的路径 |
| `owner_approved` | `bool` | 是 | Owner 批准状态 |

最大序列化体积：

```text
MAX_STATE_PACKET_BYTES = 32 * 1024
```

限制依据是 `serde_json::to_vec(self)` 的实际字节长度，而不是 Unicode 字符数量。

超过上限时：

```rust
DriverError::PacketTooLarge
```

### 3.5 摘要算法

函数：

```rust
deterministic_digest(bytes: &[u8]) -> String
```

以及：

```rust
StatePacket::digest() -> Result<String, DriverError>
```

当前算法为 FNV-1a 64-bit。

参数：

```text
offset_basis = 0xcbf29ce484222325
prime        = 0x100000001b3
```

计算：

```text
hash = offset_basis

for each byte:
    hash = (hash XOR byte) * prime modulo 2^64
```

输出：

```text
fnv1a64-v1:<16位小写十六进制>
```

重要安全声明：

**FNV-1a 不是密码学哈希。**

它只用于当前沙箱的确定性摘要和测试，不提供：

- 防碰撞保证；
- 数字签名；
- 来源认证；
- 防篡改证明；
- 对抗恶意输入的完整性保障。

生产实现必须采用经批准的密码学摘要和可信来源验证。不得将当前 FNV 摘要视为 Owner 签名或 Prompt 授权证明。

### 3.6 DecisionRequest

类型：`DecisionRequest`

| 字段 | 类型 | 说明 |
|---|---|---|
| `request_id` | `String` | UUID v4 |
| `role` | `Role` | 目标逻辑角色 |
| `work_item_id` | `String` | 工作项 ID |
| `event_delivery_id` | `String` | 触发事件的 delivery ID |
| `state_packet` | `StatePacket` | 绑定的状态包 |
| `state_packet_digest` | `String` | 状态包摘要 |
| `allowed_actions` | `Vec<AllowedAction>` | 本跳允许动作 |
| `created_at` | `DateTime<Utc>` | 请求创建时间 |
| `deadline` | `DateTime<Utc>` | 请求截止时间 |
| `timeout_policy` | `TimeoutPolicy` | 超时策略 |

构造函数：

```rust
build_decision_request(
    role: Role,
    event: &ValidatedEvent,
    packet: StatePacket,
    allowed_actions: Vec<AllowedAction>,
    created_at: DateTime<Utc>,
    deadline: DateTime<Utc>,
) -> Result<DecisionRequest, DriverError>
```

必须满足：

1. 状态包不超过体积上限。
2. `packet.work_item_id` 与事件的 `work_item_id` 一致。
3. `deadline > created_at`。
4. `allowed_actions` 非空。
5. 状态包摘要可成功计算。

### 3.7 超时语义

类型：

```rust
TimeoutPolicy::NoOpTimeout
```

Ser​​de 值：

```text
no_op_timeout
```

函数：

```rust
check_timeout(
    request: &DecisionRequest,
    now: DateTime<Utc>,
) -> Result<(), DriverError>
```

确定性规则：

```text
now < deadline  => Ok(())
now >= deadline => Err(DriverError::DecisionTimeout)
```

超时后的行为：

- 不接受迟到回执。
- 不推断角色默认同意。
- 不生成新的发布计划。
- 不自动重试。
- 不改变 WorkItem 状态。
- 由上层下一轮重新取得权威状态并决定是否构造新请求。

当前实现不执行 sleep，也不启动等待线程。

### 3.8 DecisionReceipt

类型：`DecisionReceipt`

| 字段 | 类型 | 说明 |
|---|---|---|
| `request_id` | `String` | 原请求 ID |
| `work_item_id` | `String` | 工作项 ID |
| `action` | `AllowedAction` | 回执动作 |
| `basis` | `String` | 决策依据，必须非空 |
| `base_sha` | `String` | 绑定的 base SHA |
| `head_sha` | `String` | 绑定的 head SHA |
| `work_item_state` | `ProcessingState` | 绑定的处理状态 |
| `state_version` | `u64` | 绑定的状态版本 |
| `issued_at` | `DateTime<Utc>` | 回执签发时间 |

解析函数：

```rust
parse_receipt(
    request: &DecisionRequest,
    receipt: DecisionReceipt,
    now: DateTime<Utc>,
) -> Result<DecisionReceipt, DriverError>
```

必须验证：

1. 请求尚未超时。
2. `request_id` 一致。
3. `work_item_id` 一致。
4. `base_sha` 一致。
5. `head_sha` 一致。
6. `work_item_state` 一致。
7. `state_version` 一致。
8. `basis` 非空。
9. `action` 属于 `allowed_actions`。

任何不一致返回：

```rust
DriverError::ReceiptMismatch
```

回执中的 `issued_at` 当前没有独立的新鲜度校验；有效性由请求截止时间和版本绑定判断。

---

## 4. Sandbox Broker Fencing 契约

### 4.1 核心原则

Broker 是唯一允许形成发布授权计划的边界。

Worker 不拥有发布权限。

事件本身不授予发布权限。

决策回执本身不授予发布权限。

`PublishPlan` 不是 GitHub 已完成变更的证据。

### 4.2 Token 来源

类型：

```rust
FencingToken
```

字段：

| 字段 | 类型 |
|---|---|
| `work_item_id` | `String` |
| `worker_id` | `String` |
| `value` | `u64` |
| `expires_at` | `i64` |

签发接口：

```rust
WorkItemPort::issue_token(
    &mut self,
    work_item_id: &str,
    worker_id: &str,
    expires_at: i64,
) -> Result<FencingToken, BrokerPortError>
```

当前内存实现：

```rust
MemoryWorkItemPort
```

维护：

```rust
counters: HashMap<String, u64>
```

每次签发通过 `checked_add(1)` 递增。

溢出时返回：

```rust
BrokerPortError::StorageUnavailable
```

并且：

- 更新当前 worker；
- 更新当前 fencing token；
- 更新 lease expiry；
- 旧 token 不再匹配当前权威快照。

生产实现要求：

1. Token 由权威 WorkItem/Lease 存储签发。
2. 单调计数器与租约所有者更新必须处于同一原子事务。
3. 计数器必须持久化。
4. 重启不能使计数器回退。
5. 不同进程不能独立签发冲突 token。
6. Broker 每次发布授权必须重新读取权威 token。

当前 `MemoryWorkItemPort` 仅保证单实例进程内的单调性。

### 4.3 AuthoritySnapshot

类型：`AuthoritySnapshot`

| 字段 | 类型 | 说明 |
|---|---|---|
| `storage_available` | `bool` | 权威存储可用性 |
| `work_item_id` | `String` | 当前工作项 |
| `current_worker_id` | `String` | 当前租约 Worker |
| `current_fencing_token` | `u64` | 当前 fencing token |
| `lease_expires_at` | `i64` | 租约截止 Unix 时间 |
| `work_item_state` | `ProcessingState` | 当前权威处理状态 |
| `base_sha` | `String` | 当前 base SHA |
| `head_sha` | `String` | 当前 head SHA |
| `prompt_digest` | `String` | 当前批准 Prompt 摘要 |
| `owner_approved` | `bool` | Owner 批准 |
| `allowed_paths` | `Vec<String>` | 路径白名单 |
| `allowed_actions` | `Vec<PublishAction>` | 发布动作白名单 |
| `last_seen_time` | `i64` | 已知最后观察时间 |

### 4.4 PublishRequest

类型：`PublishRequest`

| 字段 | 类型 | 说明 |
|---|---|---|
| `idempotency_key` | `String` | 发布幂等键 |
| `work_item_id` | `String` | 工作项 ID |
| `worker_id` | `String` | 请求 Worker |
| `fencing_token` | `u64` | 请求 token |
| `action` | `PublishAction` | 发布动作 |
| `base_sha` | `String` | 预期 base SHA |
| `head_sha` | `String` | 预期 head SHA |
| `work_item_state` | `ProcessingState` | 请求绑定状态 |
| `prompt_digest` | `String` | 请求绑定 Prompt 摘要 |
| `owner_approved` | `bool` | Owner 批准声明 |
| `changed_paths` | `Vec<String>` | 变更路径 |

`PublishAction` 闭集：

- `Push`
- `UpdatePullRequest`
- `Merge`

对应 Serde 值：

- `push`
- `update_pull_request`
- `merge`

### 4.5 有序校验流程

函数：

```rust
evaluate_publish(
    request: &PublishRequest,
    snapshot: &AuthoritySnapshot,
    now: i64,
) -> PublishDecision
```

校验顺序不得随意调整。

| 顺序 | 检查 | 拒绝错误码 | 原因 |
|---|---|---|---|
| 1 | 权威存储可用 | `StorageUnavailable` | 存储不可用时不能授权 |
| 2 | 时钟不得早于 `last_seen_time` | `ClockRollback` | 防止回拨绕过时间判断 |
| 3 | 幂等键非空 | `PathInvalid` | 当前错误码复用，保持实现一致 |
| 4 | WorkItem ID 一致 | `WorkItemMismatch` | 防止跨工作项授权 |
| 5 | 当前租约存在 | `LeaseMissing` | 无有效 owner 不允许发布 |
| 6 | Worker 与 fencing token 一致 | `FencingSuperseded` | 先拒绝旧 owner/token |
| 7 | 租约未过期 | `LeaseExpired` | 过期租约不得继续使用 |
| 8 | 请求与权威状态均为 `Eligible` | `WorkItemNotEligible` | 非 eligible 不允许发布 |
| 9 | Owner 批准存在 | `OwnerApprovalMissing` | 缺少 Owner 批准必须拒绝 |
| 10 | Prompt digest 一致 | `PromptDigestMismatch` | 不允许使用其他 Prompt 的授权 |
| 11 | base SHA 一致 | `BaseShaMismatch` | 防止对错误基线发布 |
| 12 | head SHA 一致 | `HeadShaMismatch` | 防止对错误提交发布 |
| 13 | 变更路径非空且路径有效 | `PathNotAllowed` / `PathInvalid` | 防止空操作和路径逃逸 |
| 14 | 动作位于允许集合 | `ActionNotAllowed` | 防止未授权动作 |

全部通过时返回：

```rust
PublishDecision::Approved(PublishPlan)
```

否则：

```rust
PublishDecision::Rejected(BrokerErrorCode)
```

### 4.6 路径规则

函数：

```rust
validate_relative_path(path: &str) -> Result<(), BrokerErrorCode>
```

拒绝：

- 空路径；
- `/` 开头；
- `\` 开头；
- 任意反斜杠；
- 包含 `:`；
- 包含 NUL；
- 空路径段；
- `.` 路径段；
- `..` 路径段。

白名单匹配由 `path_allowed` 执行。

允许：

- 与白名单路径完全相同；
- 位于白名单目录之下的路径。

例如白名单 `src`：

```text
src/lib.rs      allowed
src/main.rs     allowed
src-old/a.rs    rejected
../secret       rejected
```

当前实现不访问文件系统，因此不能检查实际符号链接、文件类型、文件大小或真实路径解析结果。这些是生产 Broker 必须补充的检查，不得声称当前实现已经验证了符号链接安全。

### 4.7 Fail-closed 判定表

下表区分纯函数拒绝与端口层拒绝。

| 输入条件 | 判定 | 错误码 | 是否产生副作用 |
|---|---|---|---|
| `storage_available == false` | 拒绝 | `StorageUnavailable` | 否 |
| `now < last_seen_time` | 拒绝 | `ClockRollback` | 否 |
| 幂等键为空 | 拒绝 | `PathInvalid` | 否 |
| WorkItem ID 不一致 | 拒绝 | `WorkItemMismatch` | 否 |
| Worker ID 为空或 token 为 0 | 拒绝 | `LeaseMissing` | 否 |
| Worker ID 不一致 | 拒绝 | `FencingSuperseded` | 否 |
| fencing token 过期或被替换 | 拒绝 | `FencingSuperseded` | 否 |
| `now >= lease_expires_at` | 拒绝 | `LeaseExpired` | 否 |
| 请求状态不是 `Eligible` | 拒绝 | `WorkItemNotEligible` | 否 |
| 权威状态不是 `Eligible` | 拒绝 | `WorkItemNotEligible` | 否 |
| 缺少 Owner 批准 | 拒绝 | `OwnerApprovalMissing` | 否 |
| Prompt digest 不匹配 | 拒绝 | `PromptDigestMismatch` | 否 |
| base SHA 漂移 | 拒绝 | `BaseShaMismatch` | 否 |
| head SHA 漂移 | 拒绝 | `HeadShaMismatch` | 否 |
| 文件不在白名单 | 拒绝 | `PathNotAllowed` | 否 |
| 路径包含 `..` 等非法段 | 拒绝 | `PathInvalid` | 否 |
| changed_paths 为空 | 拒绝 | `PathNotAllowed` | 否 |
| 动作不在允许集合 | 拒绝 | `ActionNotAllowed` | 否 |
| `GitHubPort.contains_idempotency_key` 返回重复 | 拒绝 | `IdempotencyDuplicate` | 否 |
| 权威快照不存在 | 端口错误 | `BrokerPortError::NotFound` | 否 |
| GitHub 端口查询失败 | 端口错误 | `BrokerPortError::StorageUnavailable` | 否 |
| WorkItem 端口查询失败 | 端口错误 | `BrokerPortError::StorageUnavailable` 或 `NotFound` | 否 |
| token 计数器溢出 | 端口错误 | `BrokerPortError::StorageUnavailable` | 否 |

说明：

1. `evaluate_publish` 本身没有持久化访问能力。
2. `IdempotencyDuplicate` 由 `plan_with_ports` 在调用纯函数前检查。
3. `record_approved_plan` 只在内存 GitHub 端口中记录计划，不执行真实 GitHub mutation。
4. `BrokerPortError` 与 `BrokerErrorCode` 是不同错误层次，不得混淆。
5. 所有拒绝路径都不应记录发布计划。

### 4.8 并发和竞态用例

#### 用例 A：同一租约两个 Worker 同时发布

初始状态：

```text
worker_id = worker-A
fencing_token = 10
```

两个请求：

```text
request-A: worker-A / token 10
request-B: worker-B / token 10
```

确定性期望：

- 只有当前 `worker-A` 身份匹配。
- `request-B` 返回 `FencingSuperseded`。
- 即使两个请求同时到达，生产实现也必须由权威存储原子串行化校验与授权。
- 当前内存实现只模拟顺序校验，不提供并发事务保证。

#### 用例 B：发布超时后重试

初始状态：

```text
idempotency_key = publish:WI-001:revision-001
```

第一次请求的外部发布结果无法确定。

确定性期望：

- 不把超时直接认定为成功。
- 不把超时直接认定为失败。
- 相同幂等键不能产生第二次独立发布授权。
- 必须先对账外部事实。
- 未确认前保持结果不确定。

当前实现只检查已记录计划的重复键，不具备真实外部发布对账。

#### 用例 C：Merge 与 Push 竞态

假设：

```text
push_request: token 10 / head A
merge_request: token 10 / head A
```

如果其中一个动作改变了权威 head、base 或 WorkItem 状态：

- 另一个请求必须重新读取权威快照。
- SHA 漂移时返回 `BaseShaMismatch` 或 `HeadShaMismatch`。
- 状态不再为 `Eligible` 时返回 `WorkItemNotEligible`。
- 不允许使用旧快照继续发布。

生产实现必须保证 compare-and-set 覆盖动作授权与状态变化之间的竞态窗口。

当前实现不执行 Push 或 Merge。

#### 用例 D：旧事件重放

旧事件绑定：

```text
delivery_id = delivery-old
target_revision = revision-old
fencing_token = 8
```

当前权威状态：

```text
target_revision = revision-new
fencing_token = 9
```

确定性期望：

- 相同 delivery ID 被 `LoopDriver` 拒绝。
- 即使事件通过其他入口重新进入，旧 token 仍被 Broker 拒绝。
- 不能由旧事件恢复旧租约。
- 不能因为事件的 occurred_at 较早而跳过当前状态校验。

### 4.9 「结果不确定」语义

ADR-RUN-001 §107 指出，数据库提交和 GitHub mutation 无法组成一个分布式事务，因此必须具有 outbox、reconciliation、幂等键和显式不确定结果处理。

逻辑语义：

```text
NOT_STARTED
    |
    v
AUTHORIZED
    |
    v
SUBMISSION_ATTEMPTED
    |
    +---- confirmed success ----> CONFIRMED
    |
    +---- confirmed rejection --> REJECTED
    |
    +---- timeout / lost result -> OUTCOME_UNKNOWN
                                     |
                                     v
                                  RECONCILING
                                     |
                       +-------------+-------------+
                       |                           |
                       v                           v
                   CONFIRMED                    REJECTED
```

约束：

- `OUTCOME_UNKNOWN` 不等于 `FAILED`。
- `OUTCOME_UNKNOWN` 不等于 `COMPLETED`。
- 未完成对账不得盲目重试。
- 对账必须使用原幂等键。
- 不能确认时保持不确定状态，不得猜测。

当前代码没有 `OUTCOME_UNKNOWN` 枚举、持久化 outbox 或 reconciliation 实现。

`PublishDecision` 只有：

```rust
Approved(PublishPlan)
Rejected(BrokerErrorCode)
```

因此，不确定结果必须由未来持久化发布执行层增加独立的结果记录类型表达，不能伪装成当前 `PublishDecision` 的现有变体。

### 4.10 GitHubPort 与 WorkItemPort

WorkItem 接口：

```rust
pub trait WorkItemPort {
    fn snapshot(
        &self,
        work_item_id: &str,
    ) -> Result<AuthoritySnapshot, BrokerPortError>;

    fn issue_token(
        &mut self,
        work_item_id: &str,
        worker_id: &str,
        expires_at: i64,
    ) -> Result<FencingToken, BrokerPortError>;
}
```

GitHub 接口：

```rust
pub trait GitHubPort {
    fn contains_idempotency_key(
        &self,
        key: &str,
    ) -> Result<bool, BrokerPortError>;

    fn record_plan(
        &mut self,
        plan: PublishPlan,
    ) -> Result<(), BrokerPortError>;
}
```

当前内存实现：

- `MemoryWorkItemPort`
- `MemoryGitHubPort`

计划流程：

```rust
plan_with_ports(
    request,
    work_items,
    github,
    now,
)
```

计划记录：

```rust
record_approved_plan(
    decision,
    github,
)
```

两者都不执行真实发布操作。

---

## 5. 治理映射与验收对应关系

| 治理依据 | 具体约束 | 本模块符号 | 测试 |
|---|---|---|---|
| AI-RUN-003 §5.3 | 事件白名单 | `EventType`、`parse_event` | `event_schema_and_closed_event_registry_are_enforced` |
| AI-RUN-003 §5.3 | Durable-before-ACK 的持久化边界 | `LoopDriver` 的内存去重模型 | `event_delivery_and_work_idempotency_are_distinct`；生产持久化尚未实现 |
| AI-RUN-003 §5.3 | 投递级幂等键 `github:<repository_id>:<delivery_id>` | `delivery_idempotency_key` | `event_delivery_and_work_idempotency_are_distinct` |
| AI-RUN-003 §5.3 | 工作级幂等键 | `work_idempotency_key` | `event_delivery_and_work_idempotency_are_distinct` |
| AI-RUN-003 §5.3 | 状态包与角色上下文 | `StatePacket`、`Role`、`DecisionRequest` | `state_packet_digest_is_deterministic_and_size_limited`、`decision_request_enforces_deadline_and_receipt_binding` |
| AI-RUN-003 §5.3 | 乱序不得授权写入 | `parse_receipt`、`evaluate_publish` | `decision_request_enforces_deadline_and_receipt_binding`、`broker_fail_closed_matrix_covers_all_rejection_conditions` |
| AI-RUN-003 §6 | Worker 与发布权限分离 | `PublishRequest`、`PublishDecision` | `broker_approves_only_a_fully_fenced_request` |
| AI-RUN-003 §6.1 | Broker 验证当前租约所有者 | `AuthoritySnapshot.current_worker_id` | `broker_fail_closed_matrix_covers_all_rejection_conditions` |
| AI-RUN-003 §6.1 | 单调 fencing token | `FencingToken`、`MemoryWorkItemPort::issue_token` | `broker_ports_issue_monotonic_tokens_and_preserve_old_token_fencing` |
| AI-RUN-003 §6.1 | 工作项状态验证 | `ProcessingState::Eligible` | `broker_fail_closed_matrix_covers_all_rejection_conditions` |
| AI-RUN-003 §6.1 | 文件路径白名单 | `validate_relative_path`、`path_allowed` | `broker_fail_closed_matrix_covers_all_rejection_conditions` |
| AI-RUN-003 §6.1 | base/head SHA 绑定 | `PublishRequest`、`AuthoritySnapshot` | `broker_fail_closed_matrix_covers_all_rejection_conditions` |
| ADR-RUN-003 §7 | 拒绝路径逃逸 | `validate_relative_path` | `broker_fail_closed_matrix_covers_all_rejection_conditions` |
| ADR-RUN-003 §7 | 拒绝过期和被替换 token | `evaluate_publish` | `broker_ports_issue_monotonic_tokens_and_preserve_old_token_fencing` |
| ADR-RUN-003 §7 | 不允许无原子 fencing 的自主回写 | `PublishDecision` 仅生成计划 | `approved_plan_recording_is_inert_and_idempotent` |
| ADR-RUN-001 DB-07 | 租约过期后旧 token 被拒绝 | `FencingToken`、`BrokerErrorCode::FencingSuperseded`、`BrokerErrorCode::LeaseExpired` | `broker_ports_issue_monotonic_tokens_and_preserve_old_token_fencing`、`broker_fail_closed_matrix_covers_all_rejection_conditions` |
| ADR-RUN-001 §107 | DB commit 与外部 mutation 的不确定结果 | `PublishPlan` 的非执行语义 | `approved_plan_recording_is_inert_and_idempotent`；持久化对账尚未实现 |

### 5.1 测试覆盖清单

| 测试名称 | 证明内容 |
|---|---|
| `event_schema_and_closed_event_registry_are_enforced` | 事件版本、未知事件、信封一致性、枚举校验 |
| `event_delivery_and_work_idempotency_are_distinct` | 两级幂等键与重复事件拒绝 |
| `state_packet_digest_is_deterministic_and_size_limited` | 摘要确定性和 32 KiB 上限 |
| `decision_request_enforces_deadline_and_receipt_binding` | 超时和回执绑定 |
| `broker_approves_only_a_fully_fenced_request` | 完整合法请求可以生成计划 |
| `broker_fail_closed_matrix_covers_all_rejection_conditions` | Broker 错误矩阵 |
| `broker_ports_issue_monotonic_tokens_and_preserve_old_token_fencing` | Token 单调递增和旧 token 拒绝 |
| `approved_plan_recording_is_inert_and_idempotent` | 计划记录不等于真实发布，重复计划拒绝 |

---

## 6. 本轮不做与生产边界

### 6.1 明确不做

本轮不做：

- 不接真实 GitHub API。
- 不申请或读取 GitHub App installation token。
- 不调用 LLM 或 ChatGPT。
- 不执行 Worker 子进程。
- 不执行真实 git push。
- 不修改真实 Pull Request。
- 不执行真实 merge。
- 不启用自主发布。
- 不新增持久化 outbox。
- 不新增持久化 lease 表。
- 不宣称内存 token 具有跨进程原子性。
- 不宣称 FNV-1a 具有密码学安全性。
- 不宣称已经实现外部发布结果对账。
- 不将内存端口记录作为 GitHub 事实来源。

### 6.2 发布授权限制

**内存 Broker 不是生产发布授权器。**

当前实现只证明：

1. 事件可以被确定性解析。
2. 工作级与投递级幂等可以在单进程内模拟。
3. 决策请求可以绑定状态包和版本。
4. Broker 可以根据输入快照执行纯函数 fencing。
5. 合法请求可以生成不执行副作用的发布计划。
6. 不合法请求可以返回稳定错误码。

当前实现不能证明：

- 多进程租约竞争安全；
- 跨重启 token 单调性；
- 数据库事务与 GitHub mutation 原子性；
- 真实文件系统路径安全；
- GitHub 状态与本地快照实时一致；
- 发布结果可以可靠对账。

在持久化权威状态、原子 fencing、密码学身份验证、outbox 和 reconciliation 完成并经过独立验收之前：

```text
AUTONOMOUS_PUBLICATION = DISABLED
```

不得因为 `PublishDecision::Approved` 或测试通过而开启真实发布权限。
