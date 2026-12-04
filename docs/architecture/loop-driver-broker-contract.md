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

本项目采用最小必要依赖原则。新增依赖必须有明确的功能边界、固定版本和可审计的供应链来源。

**允许：**

- 使用 Rust 标准库实现核心协议、状态校验、同步端口及内存测试适配器。
- 使用仓库已经引入的 `sqlx` SQLite 支持实现持久化 Broker、事务、CAS 更新及 outbox。
- 使用 `sha2 = { version = "=0.10.9", default-features = false, features = ["std"] }` 实现 SHA-256 摘要及域分隔摘要计算。
- 在测试中使用仓库已经引入的测试依赖；新增测试依赖同样必须经过明确审查。

**禁止：**

- 不得引入与现有 `sqlx` SQLite 能力重复的 ORM、数据库驱动或第二套持久化框架。
- 不得引入未经裁定的通用密码学框架、摘要算法替代库或自定义密码学实现。
- 不得使用未固定版本的新增 Cargo 依赖。
- 不得为绕过现有协议、事务或校验约束而引入额外运行时、网络客户端或隐式服务依赖。
- 不得以新增依赖为由改变既有同步端口的公开语义或兼容性。

**供应链约束：**

- 新增直接依赖必须使用精确版本约束，不得使用宽松版本范围。
- `sha2` 必须固定为 `=0.10.9`，关闭默认 features，仅启用 `std`。
- `Cargo.lock` 必须纳入版本控制；依赖解析结果必须与本次变更一并审查。
- 不得提交未审查的传递依赖升级、来源替换或特性扩张。
- CI 必须执行 `cargo build`、`cargo test`、`cargo clippy --all-targets -- -D warnings` 和 `cargo fmt --all -- --check`。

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

当前 `LoopDriver` 的兼容实现仍使用进程内 `HashSet` 去重，不具备跨进程重启的持久化去重能力；生产持久化 Broker 的发布幂等性由 SQLite outbox 的唯一幂等键约束提供。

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

### 3.5 State packet digest

State packet digests MUST use SHA-256 with explicit domain separation.

The domain label is the exact byte sequence
`ai-memory-adapter/state-packet/v2\0`, including the trailing NUL byte.
The digest input is constructed by feeding the domain label to SHA-256
first, followed by the serialized state packet bytes.

The serialized digest representation MUST be
`sha256-v2:<64 lowercase hexadecimal characters>`, with a total length
of 74 characters.

The size limit `MAX_STATE_PACKET_BYTES = 32 * 1024` is unchanged and is
checked before hashing; it is never bypassed to compute a digest.

Implementations MUST use the `sha256-v2` prefix and the exact domain
label above. Unqualified SHA-256, SHA-256 without domain separation,
and `sha256-v1` are not valid state packet digest representations.

**FNV-1a is not a valid state packet digest.** It is removed from the
state packet path entirely; no compatibility branch accepts it.

```rust
pub const DIGEST_PREFIX: &str = "sha256-v2";
pub const STATE_PACKET_DOMAIN: &[u8] = b"ai-memory-adapter/state-packet/v2\0";

pub fn digest_with_domain(domain: &[u8], bytes: &[u8]) -> String;
pub fn deterministic_digest(bytes: &[u8]) -> String;
```

Security boundary: SHA-256 provides collision-resistant integrity
correlation only. It does not authenticate request origin, does not
replace HMAC or Ed25519 signing, and cannot prevent an attacker with
write access to the database from rewriting both data and digest.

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

`FencingToken` 用于阻止旧 worker 在租约轮换或并发授权后继续执行已失效的操作。Token 必须由权威 Broker 签发，不得由调用方自行生成、递增或重置。

内存测试实现 `MemoryWorkItemPort` 通过进程内状态维护单调递增的 fencing token，仅用于测试和兼容既有同步端口语义，不构成生产环境的持久化保证。

生产持久化实现由 `BrokerStore::issue_fencing_token` 提供，使用 SQLite `work_item_authority` 表保存权威状态。签发过程在 `BEGIN IMMEDIATE` 事务中读取当前 `state_version` 和 `fencing_token`，对 token 与版本执行 checked increment，并通过带有旧版本条件的更新完成 CAS。更新成功后才提交事务并返回新 token。

签发过程必须满足：

- 对同一 `work_item_id`，成功签发的 fencing token 严格单调递增。
- token 和 `state_version` 均不得发生整数溢出；无法安全递增时返回 `FencingTokenExhausted`。
- 并发签发不得产生相同 token；CAS 未命中时不得返回未成功提交的 token。
- 事务失败或提交失败时不得向调用方报告签发成功。
- 持久化记录必须在进程重启后继续生效，不得因 Broker 重建而重置 token。
- 旧 token 在新 token 签发后不得重新获得授权。

`MemoryWorkItemPort` 与 `BrokerStore` 的实现边界必须保持明确：前者是同步内存测试适配器，后者是生产持久化签发入口。生产授权不得依赖内存适配器中的计数器。

### 4.3 AuthoritySnapshot

`AuthoritySnapshot` 是 Broker 对指定 work item 当前权威状态的一次快照。授权判断必须基于 Broker 读取到的权威快照，不得以调用方提交的字段替代权威数据。

生产持久化实现从 SQLite `work_item_authority` 表读取快照。`state_version` 与 `fencing_token` 均以该表中的持久化列为准；反序列化快照内容时，不得使用 JSON 中可能陈旧的版本或 token 覆盖表列中的权威值。

字段定义：

| 字段 | 类型 | 含义 |
|---|---|---|
| `storage_available` | `bool` | 权威存储是否可用；不可用时必须拒绝授权 |
| `work_item_id` | `String` | 快照对应的 work item 标识 |
| `current_worker_id` | `String` | 当前持有有效租约的 worker 标识 |
| `current_fencing_token` | `FencingToken` | 当前权威 fencing token |
| `state_version` | `u64` | work item 权威状态版本，来自 `work_item_authority.state_version` |
| `lease_expires_at` | `i64` | 当前租约的到期时间 |
| `work_item_state` | `String` | 当前权威 work item 状态 |
| `base_sha` | `String` | 当前授权基线 commit SHA |
| `head_sha` | `String` | 当前授权目标 commit SHA |
| `prompt_digest` | `String` | 当前权威 prompt 摘要 |
| `owner_approved` | `bool` | 当前状态是否具有 owner approval |
| `allowed_paths` | `Vec<String>` | 当前允许变更的路径集合 |
| `allowed_actions` | `Vec<String>` | 当前允许执行的动作集合 |
| `last_seen_time` | `i64` | 权威记录最后更新时间 |

`state_version` 是授权并发控制的权威版本号。每次会改变权威授权状态或 fencing token 的成功持久化更新，都必须递增该版本。读取快照时，必须将数据库列中的 `state_version` 映射到返回的 `AuthoritySnapshot.state_version`。

快照读取失败、记录不存在、版本无效或权威存储不可用时，Broker 必须 fail closed，不得使用缓存快照或调用方提供的快照继续授权。

### 4.4 PublishRequest

`PublishRequest` 表示调用方请求 Broker 对一次发布操作进行授权。请求字段仅表达调用方意图和其观察到的状态，不构成权威状态来源。

字段定义：

| 字段 | 类型 | 含义 |
|---|---|---|
| `idempotency_key` | `String` | 本次发布操作的幂等键 |
| `work_item_id` | `String` | 目标 work item 标识 |
| `worker_id` | `String` | 发起请求的 worker 标识 |
| `fencing_token` | `FencingToken` | 请求方持有的 fencing token |
| `expected_state_version` | `u64` | 请求方基于权威快照观察到的预期状态版本 |
| `action` | `String` | 请求执行的发布动作 |
| `base_sha` | `String` | 请求方观察到的基线 commit SHA |
| `head_sha` | `String` | 请求方请求发布的目标 commit SHA |
| `work_item_state` | `String` | 请求方观察到的 work item 状态 |
| `prompt_digest` | `String` | 请求方绑定的 prompt 摘要 |
| `owner_approved` | `bool` | 请求方观察到的 owner approval 状态 |
| `changed_paths` | `Vec<String>` | 本次发布请求涉及的变更路径 |

`expected_state_version` 必须来自请求方此前读取的 `AuthoritySnapshot.state_version`，不得由调用方自行猜测、递增或从非权威缓存构造。Broker 在授权事务内重新读取 `work_item_authority`，将请求中的 `expected_state_version` 与数据库中的当前 `state_version` 比较；不一致时返回 `StateVersionMismatch` 并拒绝授权。

### PublishPlan

`PublishPlan` 表示 Broker 已完成授权校验后生成、供后续发布记录使用的计划。它必须绑定授权时使用的 work item、worker、fencing token 和状态版本，不能在生成后重新解释为新的授权。

字段定义：

| 字段 | 类型 | 含义 |
|---|---|---|
| `idempotency_key` | `String` | 与原始 `PublishRequest` 相同的幂等键 |
| `work_item_id` | `String` | 已授权的 work item 标识 |
| `worker_id` | `String` | 已授权的 worker 标识 |
| `fencing_token` | `FencingToken` | 授权时验证通过的 fencing token |
| `expected_state_version` | `u64` | 授权时验证通过的权威状态版本 |
| `action` | `String` | 已授权的发布动作 |
| `base_sha` | `String` | 已授权的基线 commit SHA |
| `head_sha` | `String` | 已授权的目标 commit SHA |
| `prompt_digest` | `String` | 已授权的 prompt 摘要 |
| `changed_paths` | `Vec<String>` | 已授权的变更路径集合 |

`PublishPlan.expected_state_version` 必须直接继承对应 `PublishRequest.expected_state_version`，且该值必须已与授权事务内读取的 `work_item_authority.state_version` 相等。Broker 不得从调用方重新提供的值、后续快照或计划生成后的状态推导该字段。

持久化授权必须在同一个 SQLite `BEGIN IMMEDIATE` 事务中完成权威快照读取、`work_item_id + state_version + fencing_token` 条件更新及 outbox 幂等记录写入。任一校验、条件更新或 outbox 写入失败时，整个事务必须回滚，不得产生可供发布的 `PublishPlan`。

### 4.5 有序校验流程

纯函数入口：

```rust
evaluate_publish(
    request: &PublishRequest,
    snapshot: &AuthoritySnapshot,
    now: i64,
) -> PublishDecision
```

校验顺序是契约，不得随意调整。

| 顺序 | 检查 | 拒绝错误码 | 原因 |
|---|---|---|---|
| 1 | 权威存储可用 | `StorageUnavailable` | 存储不可用时不能授权 |
| 2 | 时钟不得早于 `last_seen_time` | `ClockRollback` | 防止回拨绕过时间判断 |
| 3 | 幂等键非空 | `PathInvalid` | 保持既有错误码兼容 |
| 4 | WorkItem ID 一致 | `WorkItemMismatch` | 防止跨工作项授权 |
| 5 | 当前租约存在 | `LeaseMissing` | 无有效 owner 不允许发布 |
| 6 | Worker 与 fencing token 一致 | `FencingSuperseded` | 先拒绝旧 owner/token |
| 7 | 租约未过期 | `LeaseExpired` | 过期租约不得继续使用 |
| 8 | 请求与权威状态均为 `Eligible` | `WorkItemNotEligible` | 非 eligible 不允许发布 |
| 9 | Owner 批准存在 | `OwnerApprovalMissing` | 缺少 Owner 批准必须拒绝 |
| 10 | Prompt digest 一致 | `PromptDigestMismatch` | 不允许使用其他 Prompt 的授权 |
| 11 | 请求期望状态版本等于权威状态版本 | `StateVersionMismatch` | 拒绝基于旧状态版本的请求 |
| 12 | base SHA 一致 | `BaseShaMismatch` | 防止对错误基线发布 |
| 13 | head SHA 一致 | `HeadShaMismatch` | 防止对错误提交发布 |
| 14 | 变更路径非空且路径有效 | `PathNotAllowed` / `PathInvalid` | 防止空操作和路径逃逸 |
| 15 | 动作位于允许集合 | `ActionNotAllowed` | 防止未授权动作 |

`StateVersionMismatch` 位于 Prompt digest 检查之后、base/head SHA 检查之前。状态版本是本次授权读取的权威状态代数；SHA 是该状态中的具体 Git 对象绑定。版本不一致时，不继续比较 SHA，也不尝试使用旧快照。

全部通过时返回：

```rust
PublishDecision::Approved(PublishPlan)
```

否则返回：

```rust
PublishDecision::Rejected(BrokerErrorCode)
```

`PublishRequest.expected_state_version` 必须来自产生该请求时读取的状态包。`AuthoritySnapshot.state_version` 必须来自权威存储。二者不得由调用方自行同步覆盖。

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

白名单匹配由 `path_allowed` 执行。允许与白名单路径完全相同，或位于白名单目录之下的路径。例如白名单 `src` 时，`src/lib.rs` 允许，`src-old/a.rs` 和 `../secret` 拒绝。

当前纯函数不访问文件系统，因此不能检查实际符号链接、文件类型、文件大小或真实路径解析结果。生产发布执行层仍须在执行前完成这些检查；不得把纯函数的路径检查描述为符号链接安全保证。

### 4.7 Fail-closed 判定表

| 输入条件 | 判定 | 错误码 / 端口错误 | 是否产生副作用 |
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
| 期望状态版本不匹配 | 拒绝 | `StateVersionMismatch` | 否 |
| base SHA 漂移 | 拒绝 | `BaseShaMismatch` | 否 |
| head SHA 漂移 | 拒绝 | `HeadShaMismatch` | 否 |
| 文件不在白名单 | 拒绝 | `PathNotAllowed` | 否 |
| 路径包含 `..` 等非法段 | 拒绝 | `PathInvalid` | 否 |
| changed_paths 为空 | 拒绝 | `PathNotAllowed` | 否 |
| 动作不在允许集合 | 拒绝 | `ActionNotAllowed` | 否 |
| outbox 已存在相同幂等键 | 拒绝 | `IdempotencyDuplicate` | 否 |
| 权威快照不存在 | 端口错误 | `BrokerStoreError::NotFound` | 否 |
| SQLite 查询或写入失败 | 端口错误 | `BrokerStoreError::Sql` | 否 |
| CAS 更新影响行数不是 1 | 端口错误 | `ConcurrentModification` | 事务回滚 |
| fencing token 计数器溢出 | 端口错误 | `FencingTokenExhausted` | 否 |
| 非法 outbox 状态迁移 | 端口错误 | `InvalidOutboxTransition` | 否 |
| outbox 记录不存在 | 端口错误 | `OutboxNotFound` | 否 |

`BrokerErrorCode` 是业务授权拒绝闭集。`BrokerPortError` 是旧同步内存端口错误。`BrokerStoreError` 是持久化存储错误。三者不得混淆。

旧同步 `WorkItemPort` / `GitHubPort` 原样保留；`record_approved_plan` / `plan_with_ports` 语义不变。二者仍仅用于内存兼容和测试，不是生产权威状态来源。

`BrokerStore::authorize_publish` 使用 SQLite `BEGIN IMMEDIATE`，在同一事务中读取权威快照、执行纯函数、按 `work_item_id + state_version + fencing_token` 执行条件更新，并插入唯一幂等键 outbox。CAS 或 outbox 插入失败时回滚整个事务。

### 4.8 并发和竞态用例

#### 用例 A：同一租约两个 Worker 同时发布

只有当前 worker 身份、token 和期望状态版本均匹配的请求可以进入授权事务。SQLite `BEGIN IMMEDIATE` 串行化写事务；CAS 条件更新确保版本或 token 已变化时不能继续插入 outbox。

#### 用例 B：发布超时后重试

相同幂等键只能对应一条 outbox 记录。提交结果未知时必须保留 `OUTCOME_UNKNOWN`，不能把超时认定为成功或失败，也不能产生第二条授权。必须先按原幂等键对账外部事实。

#### 用例 C：Merge 与 Push 竞态

任一动作导致状态版本、base SHA、head SHA 或 WorkItem 状态变化，另一请求必须重新读取权威快照。旧版本返回 `StateVersionMismatch`；SHA 漂移返回对应 SHA 错误；状态不再 Eligible 时返回 `WorkItemNotEligible`。

当前代码只授权并记录 outbox，不执行 Push、Merge 或 PR mutation。

#### 用例 D：旧事件重放

LoopDriver 拒绝重复 delivery ID。即使旧事件从其他入口重新进入，Broker 仍检查当前 worker、fencing token、状态版本、SHA 和租约。旧事件不能恢复旧租约，也不能以 `occurred_at` 替代当前权威状态校验。

### 4.9 「结果不确定」语义

持久化 outbox 状态闭集：

```text
AUTHORIZED
SUBMISSION_ATTEMPTED
OUTCOME_UNKNOWN
RECONCILING
CONFIRMED
REJECTED
```

允许迁移：

```text
AUTHORIZED -> SUBMISSION_ATTEMPTED
SUBMISSION_ATTEMPTED -> CONFIRMED
SUBMISSION_ATTEMPTED -> REJECTED
SUBMISSION_ATTEMPTED -> OUTCOME_UNKNOWN
OUTCOME_UNKNOWN -> RECONCILING
RECONCILING -> CONFIRMED
RECONCILING -> REJECTED
RECONCILING -> OUTCOME_UNKNOWN
```

不允许从 `OUTCOME_UNKNOWN` 或 `RECONCILING` 迁移回 `SUBMISSION_ATTEMPTED`。不允许 `AUTHORIZED` 直接迁移到终态。

约束：

- `OUTCOME_UNKNOWN` 不等于 `FAILED`。
- `OUTCOME_UNKNOWN` 不等于 `COMPLETED`。
- 未完成对账不得盲目重试。
- 对账必须使用原幂等键。
- 不能确认时保持不确定状态，不得猜测。
- unresolved 查询只暴露待对账记录，不执行外部提交。

当前 BrokerStore 实现 outbox 持久化、唯一幂等键、状态迁移校验和 unresolved 查询；它不执行 GitHub mutation，也不自动重试任何记录。

### 4.10 GitHubPort、WorkItemPort 与 BrokerStore

旧同步接口保持不变：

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

内存实现：

- `MemoryWorkItemPort`
- `MemoryGitHubPort`

旧流程：

```rust
plan_with_ports(request, work_items, github, now)
record_approved_plan(decision, github)
```

旧流程不变，不执行真实发布。

新增持久化入口：

```rust
BrokerStore::new(pool)
BrokerStore::put_authority_snapshot(snapshot)
BrokerStore::authorize_publish(request, now)
BrokerStore::get_outbox(idempotency_key)
BrokerStore::transition_outbox(idempotency_key, expected, next)
BrokerStore::unresolved_outbox()
```

BrokerStore 是 SQLite 持久化授权与 outbox 边界，不是 GitHub API 客户端。`authorize_publish` 只原子授权并创建 `AUTHORIZED` outbox 记录；后续发布执行器和 reconciliation worker 不属于本轮实现范围。

---

## 5. 治理映射与验收对应关系

| 治理依据 | 具体约束 | 本模块符号 | 测试 |
|---|---|---|---|
| AI-RUN-003 §5.3 | 事件白名单 | `EventType`、`parse_event` | `event_schema_and_closed_event_registry_are_enforced` |
| AI-RUN-003 §5.3 | 投递级幂等键 | `delivery_idempotency_key` | `event_delivery_and_work_idempotency_are_distinct` |
| AI-RUN-003 §5.3 | 工作级幂等键 | `work_idempotency_key` | `event_delivery_and_work_idempotency_are_distinct` |
| AI-RUN-003 §5.3 | 状态包和角色上下文 | `StatePacket`、`Role`、`DecisionRequest` | `state_packet_digest_is_deterministic_and_size_limited`、`decision_request_enforces_deadline_and_receipt_binding` |
| AI-RUN-003 §5.3 | 状态包密码学摘要 | SHA-256 `deterministic_digest` | `state_packet_digest_is_deterministic_and_size_limited` |
| AI-RUN-003 §6 | Worker 与发布权限分离 | `PublishRequest`、`PublishDecision` | `broker_approves_only_a_fully_fenced_request` |
| AI-RUN-003 §6.1 | 当前租约所有者验证 | `AuthoritySnapshot.current_worker_id` | `broker_fail_closed_matrix_covers_all_rejection_conditions` |
| AI-RUN-003 §6.1 | 单调 fencing token | `FencingToken`、`MemoryWorkItemPort::issue_token` | `broker_ports_issue_monotonic_tokens_and_preserve_old_token_fencing` |
| AI-RUN-003 §6.1 | 状态版本 CAS | `expected_state_version`、`state_version` | `threat_03_stale_state_version_is_rejected` |
| AI-RUN-003 §6.1 | 文件路径白名单 | `validate_relative_path`、`path_allowed` | `broker_fail_closed_matrix_covers_all_rejection_conditions` |
| AI-RUN-003 §6.1 | base/head SHA 绑定 | `PublishRequest`、`AuthoritySnapshot` | `broker_fail_closed_matrix_covers_all_rejection_conditions`、`threat_05_base_sha_drift_is_rejected`、`threat_06_head_sha_drift_is_rejected` |
| ADR-RUN-003 §7 | 原子 fencing 与授权 | `BrokerStore::authorize_publish` | `threat_01_authorization_and_outbox_are_committed_together`、`threat_12_concurrent_duplicate_authorization_has_one_winner` |
| ADR-RUN-001 DB-07 | 旧 token 拒绝 | `FencingSuperseded` | `broker_ports_issue_monotonic_tokens_and_preserve_old_token_fencing`、`threat_04_superseded_fencing_token_is_rejected` |
| ADR-RUN-001 §107 | 外部 mutation 结果不确定 | `OutboxState` | `threat_10_unknown_outcome_is_reconcilable_but_not_resubmittable`、`threat_11_unresolved_outbox_is_exposed_for_reconciliation_only` |

### 5.1 测试覆盖清单

原有 8 个 `loop_driver_broker` 测试名称和数量保持不变。新增 12 个 `broker_persistence` 威胁测试：

| 测试 | 证明内容 |
|---|---|
| `threat_01_authorization_and_outbox_are_committed_together` | 授权与 outbox 一起提交 |
| `threat_02_duplicate_idempotency_key_cannot_create_second_plan` | 唯一幂等键 |
| `threat_03_stale_state_version_is_rejected` | 旧状态版本拒绝 |
| `threat_04_superseded_fencing_token_is_rejected` | 旧 fencing token 拒绝 |
| `threat_05_base_sha_drift_is_rejected` | base SHA 漂移拒绝 |
| `threat_06_head_sha_drift_is_rejected` | head SHA 漂移拒绝 |
| `threat_07_expired_lease_is_rejected` | 过期租约拒绝 |
| `threat_08_clock_rollback_is_rejected` | 时钟回拨拒绝 |
| `threat_09_outbox_rejects_invalid_state_transitions` | 非法状态迁移拒绝 |
| `threat_10_unknown_outcome_is_reconcilable_but_not_resubmittable` | 未知结果不得重发 |
| `threat_11_unresolved_outbox_is_exposed_for_reconciliation_only` | 未决记录只进入对账 |
| `threat_12_concurrent_duplicate_authorization_has_one_winner` | 并发重复授权仅一个成功 |

另有 `broker_error_code_closed_set_contains_all_rejections` 验证业务错误码闭集。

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
- 不实现 GitHub 外部 mutation 执行器。
- 不实现自动 reconciliation worker。
- 不自动重试 `OUTCOME_UNKNOWN`。
- 不宣称 SQLite 事务与 GitHub mutation 构成分布式事务。
- 不宣称内存 token 具有跨进程原子性。
- 不把内存端口记录作为 GitHub 事实来源。
- 不宣称纯函数路径校验已经验证真实文件系统符号链接。

### 6.2 发布授权限制

**BrokerStore 是持久化授权与 outbox 边界，不是发布执行器。**

本轮实现证明：

1. 事件可以被确定性解析。
2. 状态包使用 SHA-256 摘要并受 32 KiB 上限约束。
3. 工作级与投递级幂等可在单进程模型中验证。
4. 决策请求可以绑定状态包和版本。
5. 纯函数根据权威快照执行 fencing 和状态版本检查。
6. SQLite `BEGIN IMMEDIATE` 事务中执行 CAS 并写入唯一幂等键 outbox。
7. outbox 状态迁移受到闭集约束。
8. 未知结果可被查询和显式对账，不会被自动重发。

本轮实现不能证明：

- 数据库事务与 GitHub mutation 原子提交；
- 外部 GitHub 状态与本地快照实时一致；
- reconciliation 已自动执行；
- 文件系统符号链接安全；
- 多主数据库部署下的 fencing 安全；
- GitHub API 调用的实际成功或失败。

在发布执行器、外部事实对账、身份验证和独立安全验收完成前：

```text
AUTONOMOUS_PUBLICATION = DISABLED
```

不得因为 `PublishDecision::Approved`、outbox 存在或测试通过而开启真实发布权限。

## MA-R1 Research readiness gate (normative)

Before a pending event can produce a `DecisionRequest`, `dispatch_pending` MUST validate its WorkItem-bound `research_gate` against the authoritative snapshot base SHA, repository full name, and a domain-separated scope digest.

The following fields are mandatory. `repository_id` is the numeric GitHub repository identifier in the envelope and flattened common payload; `repository_full_name` is the canonical `owner/name` binding in the payload.

| Field | Location / type | Required validation |
|---|---|---|
| `repository_id` | envelope and common payload: unsigned integer | Present and equal in both locations; must match the authoritative repository binding |
| `repository_full_name` | payload: non-empty string | Must identify the repository bound to the research dossier |
| `work_item_id` | flattened common payload: non-empty string | Must match the authoritative WorkItem snapshot and artifact |
| `target_revision` | flattened common payload: non-empty string | Included in the independently computed research scope |
| `work_category` | flattened common payload: non-empty string | Required common-event identity field |
| `approved_prompt_digest` | flattened common payload: non-empty string | Must select the authoritative snapshot and is included in the scope |
| `changed_paths` | payload: array of non-empty strings | Required even when empty; every entry must be a string; participates in sorted scope serialization |
| `research_gate` | payload: `ResearchGateArtifact` object | Required; must parse and validate as READY for its classification, WorkItem, repository, base SHA, and independently computed scope |

The `research_gate` object has the exact Rust/JSON shape `{ risk_metadata, decision, dossier, brief }`. `decision` is mandatory and contains mandatory `classification`, `score`, and `override_reasons`. `risk_metadata` is optional; when present, all `ResearchRiskMetadata` fields are required. `dossier` and `brief` are optional at the artifact type boundary, but when present must contain every field in `EvidenceDossier` and `ResearchBrief`, respectively. Readiness validation requires a valid brief; `DEEP_RESEARCH` additionally requires a dossier. The dossier's scope and the brief's scope must both match the independently computed digest. No nested value may supply a missing top-level event binding.

A missing field, wrong type, empty required scalar, empty path entry, malformed artifact, or binding/readiness mismatch MUST reject the event. The event is durably transitioned to `REJECTED`, and the rejection increments `DispatchReport.rejected`; it does not create a new role or lifecycle state. Explicit role selection and `--role auto` are subject to identical checks. Missing fields are not defaulted or inferred from artifact contents. This is an intentional strict-compatibility change: older event producers that omit any required field are incompatible and must be upgraded; the consumer MUST reject rather than silently accept or synthesize the missing value.

The direct `loop-driver` execution path MUST repeat validation against the authoritative `work_item_authority` snapshot before delivery-ledger claim and before `execute_delivery`. A retry is a new attempt at the same gate, not an exemption. Dry-run uses a read-only connection and reports the gate result without claiming or mutating ledger state. A missing snapshot is not a reason to trust event-supplied baseline metadata.

The event research artifact is retained in the existing durable event payload and is addressable through the `DecisionRequest.event_delivery_id`; dispatch does not copy it into `StatePacket`, preserving the existing StatePacket serialization, `sha256-v2` digest, deduplication, and timeout contracts. The artifact is transient input, not lifecycle authority or a public stdio operation. `SKIP_RESEARCH` requires a complete explicit justification; `LIGHT_RESEARCH` requires bounded verified symbol evidence and residual unknowns; `DEEP_RESEARCH` requires a complete dossier, explicit applicability matrix, acceptance criteria, and a `READY` brief. Budget exhaustion never changes readiness. Scope or contract-impact changes invalidate the scope digest and require reclassification.

The loop-closure API requires the same readiness proof before producing closure artifacts. Missing research blocks at `INTAKE`; existing `AuthorityGrantRequired`, broker authorization, deduplication, replay, and merge-receipt semantics remain authoritative and unchanged. Research evidence in Reviewer context is explicitly untrusted (`ResearchArtifact`, `trusted_executor=false`); it cannot be counted as an independent CI/test execution result or authorize publication. SO-MCP remains the sole lifecycle/publication authority.

The v0.1 public stdio surface remains exactly `store` and `retrieve`; v0.2 remains exactly `store`, `retrieve`, `compile_context`, and `get_store_status`, MA-R1 does not change the `cross_session` capability requirement introduced by #169 (a signed `memory.retrieve_cross_session` capability is required); the v0.1/v0.2 operation sets and validation paths are not modified by MA-R1. No lifecycle authority, provenance trust class, or publication capability is added by this gate.
