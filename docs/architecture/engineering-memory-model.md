# Engineering Memory Model

- **文件路径**：`docs/architecture/engineering-memory-model.md`
- **Status**：PROPOSED — PENDING IMPLEMENTATION REVIEW
- **Model version**：1.0
- **适用系统**：`oahcom/ai-memory-adapter`
- **关联契约**：[`docs/integration/session-ops-contract-v0.2.md`](../integration/session-ops-contract-v0.2.md)
- **设计目标**：为 ChatGPT 自循环工程开发提供可追溯、可隔离、可重复编译的工程工作记忆。

---

## 1. 设计目标与非目标

### 1.1 目标

MA 从被动文本存储器升级为工程工作记忆编译器（Engineering Memory Compiler）。

它负责：

1. 保存有类型、有来源、有作用域的工程记忆。
2. 区分冻结约束、可演化工作集和事实锚点。
3. 保持同一 WorkItem 下的记忆关联和历史替代关系。
4. 根据调用角色生成不同的上下文视图。
5. 阻止 Implementer 的自述污染 Independent Reviewer 的判断。
6. 确保叙述性记录不能覆盖实际 Git、PR 和 CI 事实。
7. 在有限上下文预算内优先提供高价值工程信息。
8. 通过确定性排序和 SHA 摘要保证相同输入产生相同逻辑上下文。

### 1.2 非目标

本期 MA 不负责：

- 启动或调度 ChatGPT 会话。
- 实现 Event Loop 或 Dispatcher。
- 管理 ChatGPT Session 生命周期。
- 管理 SO WorkItem 生命周期。
- 执行 Git 命令。
- 执行单元测试或集成测试。
- 创建、更新或合并 GitHub PR。
- 持有 GitHub 写凭据。
- 实现 Fenced Publication Broker。
- 代替 Sandbox Executor。
- 直接读取 GitHub 实时状态。
- 实现分布式锁服务。
- 实现完整 WorkItem DAG 调度。
- 实现向量数据库检索。
- 引入新的网络服务。
- 依赖模型自行判断记录的权限边界。
- 将自然语言摘要当作当前工程状态。

本期只实现工程工作记忆的数据模型、持久化、隔离、读取和上下文编译。

## 2. 三类工程记忆

工程记忆必须在概念上划分为三个互不替代的类别：

<text_placeholder/>

### 2.1 冻结约束（Frozen Constraints）

冻结约束定义工程系统必须遵守的规则。

对应类型：

- `invariant`
- `ruling`

特点：

1. 不随普通实现迭代自动变化。
2. 不能被 Implementer 的普通写入覆盖。
3. 不能因为某次测试通过而自动撤销。
4. 必须有可追溯的批准来源。
5. 变更必须产生新的版本记录。
6. 必须保留旧版本及替代关系。
7. 必须能够被角色化上下文编译优先读取。

#### Invariant

Invariant 表示持续有效的工程不变量。

例如：

- 所有工程记忆必须有明确 `work_item_id`。
- Reviewer 不得读取 Implementer 的私有尝试叙述。
- Git 状态必须以真实 Git SHA 为准。
- ChatGPT 会话不能作为 CI 通过的权威证据。
- Merge 操作必须由独立的确定性权限边界控制。

Invariant 不应该是某一次修复的临时建议。

#### Ruling

Ruling 表示已经批准的工程裁决。

例如：

- 本阶段继续使用 SQLite。
- 某类存储迁移采用双表过渡。
- 某类错误必须 fail-closed。
- 某个接口的兼容策略已经冻结。

Ruling 可以被新的 Owner 决策替代，但不能被下游执行记录隐式修改。

#### 冻结约束的修改规则

```text
Active Invariant / Ruling
          |
          | 新的授权决策
          v
Create New Version
          |
          v
Validate supersedes
          |
          v
Commit New Record
          |
          v
Mark Previous Record Superseded
```

禁止：

```text
Implementer writes new opinion
          |
          v
Overwrite existing invariant
```

如果新旧规则冲突但没有授权替代关系，必须保留冲突并拒绝将新规则提升为有效冻结约束。

### 2.2 可演化工作集（Mutable Working Set）

可演化工作集记录工程推进过程中发现的问题、尝试、失败模式和处理结果。

对应类型：

- `blocker`
- `finding`
- `attempt`
- `anti_pattern`

它们可以增加、更新状态、关闭或被后续记录替代。

但可演化不等于可以无审计地覆盖历史。

#### Blocker

表示当前阻碍工程推进的问题。

必须能够回答：

- 阻碍是什么？
- 阻碍来自哪个证据？
- 当前是否仍然存在？
- 是否已经解决？
- 解决依据是什么？

#### Finding

表示发现的问题、风险或缺陷。

Finding 不一定阻止整个 WorkItem 推进。

状态变化：

```text
open
  |
  v
acknowledged
  |
  +------> resolved
  |
  +------> rejected
  |
  +------> superseded
```

关闭 Finding 不等于删除 Finding。

#### Attempt

表示一次具体执行尝试。

应记录：

- 尝试类型；
- 对应 WorkItem；
- 使用的 base SHA；
- 产生的 head SHA；
- 执行结果；
- 错误指纹；
- 相关 Finding；
- 来源证据。

Attempt 的作用是保留历史，不是声明当前状态。

例如：

```text
Attempt A:
  base_sha = A
  head_sha = B
  result = failed

Attempt B:
  base_sha = A
  head_sha = C
  result = succeeded
```

Attempt B 不会自动证明当前 PR head 为 C。

#### AntiPattern

AntiPattern 是从一次或多次可追溯失败中提取的稳定失败模式。

例如：

- 对同一错误指纹重复执行无效修复。
- 在 base SHA 改变后继续使用旧 patch。
- 只根据会话报告宣布测试通过。
- 将 Implementer 的自我审查结果作为 Independent Review。
- 在没有重新验证文件集合的情况下执行 rebase/squash。

AntiPattern 必须有来源记录。

它不能仅仅因为模型认为某种操作“可能不好”就被创建。

### 2.3 事实锚点（Exact Anchors）

事实锚点用于连接记忆与实际工程对象。

对应类型：

- `anchor`

一个 Anchor 至少包含：

```text
repo
base_sha
head_sha
pr
ci_state
checked_at
```

示例：

```json
{
  "memory_id": "anc-001",
  "work_item_id": "WI-123",
  "memory_type": "anchor",
  "repo": "oahcom/ai-memory-adapter",
  "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "pr": {
    "number": 300,
    "url": "https://github.com/oahcom/ai-memory-adapter/pull/300"
  },
  "ci_state": "passed",
  "checked_at": "2026-11-30T06:00:00Z"
}
```

Anchor 的主要用途：

1. 确认记忆对应哪个仓库。
2. 确认记忆对应哪个源码基线。
3. 确认执行结果对应哪个提交。
4. 确认 CI 结果针对哪个 head。
5. 确认 PR 的身份。
6. 判断历史结论是否仍适用于当前源码。

Anchor 是证据引用，不是实时状态服务。

MA 不得仅因为数据库中存在一条 Anchor，就声称其对应的 Git 或 CI 状态仍然有效。

## 3. 记忆权威等级

### 3.1 权威等级

工程记忆使用以下逻辑优先级：

| 等级 | 对象 | 权威范围 |
|---|---|---|
| A0 | 当前 Owner 指令及授权边界 | 工程决策和权限 |
| A1 | 当前 Git main、真实 PR、CI 状态 | 对应外部工程对象 |
| A2 | 经验证且未过期的 ExactAnchor | 历史状态及其精确关联 |
| A3 | 经验证的执行记录 | 对应执行过程和结果 |
| A4 | Invariant / Ruling | 其批准范围内的工程约束 |
| A5 | Finding / Blocker | 问题状态及证据 |
| A6 | Attempt / AntiPattern | 历史尝试和失败模式 |
| A7 | Conversation / Narrative | 历史叙述 |

这个等级不是所有数据的统一覆盖顺序。

例如：

- A1 的当前 Git head 可以覆盖 A7 中的旧 head 声称。
- A1 的 CI 状态不能自动撤销 A0 的权限约束。
- A4 的工程规则不能改变 A1 中实际存在的文件。
- A6 的失败记录不能证明 A1 中当前源码仍然存在同样缺陷。

读取时必须同时考虑权威对象的适用范围。

### 3.2 不可覆盖原则

以下操作禁止：

| 来源 | 禁止覆盖的对象 |
|---|---|
| Conversation | Git SHA、CI 状态、PR 状态 |
| Attempt | 当前源码、当前测试结果 |
| Finding | 已批准 Invariant |
| AntiPattern | 当前执行事实 |
| Implementer | Reviewer 独立结论 |
| Coordinator 模型输出 | Owner 批准的 Ruling |
| 旧 Anchor | 当前权威 Git/CI 状态 |

当两个记录存在冲突时，应保留两者，并记录冲突或触发重新验证。

不得通过简单的“最后写入优先”（Last Write Wins）解决工程事实冲突。

## 4. 角色隔离模型

### 4.1 基本原则

同一 `work_item_id` 下，角色不同，能够读取的工程记忆集合也不同。

```text
                  WorkItem WI-123
                         |
             +-----------+-----------+
             |           |           |
             v           v           v
        Implementer   Reviewer   Coordinator
             |           |           |
             v           v           v
         Context A   Context B   Context C
```

三个上下文不是同一个上下文的不同提示词版本。

它们必须是服务端独立过滤、独立编译的结果。

### 4.2 角色可见性矩阵

符号：

- `可见`：可读取完整记录。
- `不可见`：不得读取内容、ID 或叙述。
- `仅计数`：只允许获得经过聚合的数量，不允许读取单条记录。
- `受限可见`：满足指定来源和验证条件才可读取。

| 记忆类型 | Implementer | Reviewer | Coordinator |
|---|---|---|---|
| Invariant | 可见 | 可见 | 可见 |
| Ruling | 可见 | 可见 | 可见 |
| Blocker | 可见 | 受限可见 | 可见 |
| Finding | 可见 | 受限可见 | 可见 |
| Attempt | 可见 | 不可见 | 可见 |
| AntiPattern | 可见 | 不可见 | 可见 |
| Anchor | 可见 | 可见 | 可见 |
| Conversation 摘要 | 可见 | 不可见 | 可见 |
| Implementer 自述 | 可见 | 不可见 | 可见 |
| Reviewer 自身 Finding | 可见 | 可见 | 可见 |
| 未验证来源记录 | 受限可见 | 不可见 | 受限可见 |
| 权限拒绝审计记录 | 仅计数 | 仅计数 | 可见 |

这里的 `可见` 表示允许读取，不代表调用者有权修改。

### 4.3 Implementer 上下文

Implementer 需要知道：

1. 当前冻结约束。
2. 已批准的工程裁决。
3. 当前开放 Blocker。
4. 当前开放 Finding。
5. 相关历史修复尝试。
6. 已知 AntiPattern。
7. 当前有效的 base/head Anchor。

Implementer 不需要读取其他 WorkItem 的完整记录。

Implementer 不得修改：

- Invariant；
- 已批准 Ruling；
- Reviewer Finding；
- Reviewer Verdict；
- 系统生成的可信 Anchor。

Implementer 不得派生子会话或扩大自身 capability。

### 4.4 Reviewer 上下文

Reviewer 需要知道：

1. 当前适用的 Invariant。
2. 已批准的 Ruling。
3. 当前源码基线。
4. 当前 PR head。
5. 相关可信 CI 状态。
6. 已知的非 Implementer 来源 Blocker/Finding。
7. 独立审查所需的验收约束。

Reviewer 不得读取：

- Implementer 的会话摘要；
- Implementer 的自我评价；
- Implementer 的 Attempt；
- Implementer 的 AntiPattern 叙述；
- Implementer 对修复正确性的声明；
- Implementer 对 Reviewer 可能结论的预测；
- 混入上述内容的复合摘要。

Reviewer 不能通过 `include_attempts=true` 绕过隔离。

Reviewer 的身份和读取规则必须由服务端强制实施。

### 4.5 Coordinator 上下文

Coordinator 负责协调工程工作。

它可以读取：

- 冻结约束；
- 当前开放问题；
- 实施尝试；
- 历史失败模式；
- 可信 Anchor；
- 独立 Reviewer Finding；
- 工作流相关的状态摘要。

但 Coordinator 的模型判断不自动获得 Owner 批准权。

Coordinator 不能将自己的推断转换成：

- Owner 指令；
- 有效 Ruling；
- 可信执行结果；
- 已通过 CI 的声明；
- 已合并的声明。

### 4.6 隔离的实现位置

隔离必须发生在 MA 服务端。

禁止以下设计：

```text
MA returns all records
        |
        v
ChatGPT prompt filters private records
        |
        v
Reviewer receives filtered text
```

必须采用：

```text
Authenticated Caller
        |
        v
Capability Validation
        |
        v
WorkItem Scope Validation
        |
        v
Server-side Role Filter
        |
        v
Visibility Validation
        |
        v
Context Compilation
        |
        v
Role-specific Response
```

当服务端无法证明输出集合符合目标角色的可见性规则时，拒绝整个请求。

不能以空数组伪装成功。

## 5. SQLite 持久化映射

### 5.1 当前表结构

当前 `origin/main` 已知结构：

```sql
CREATE TABLE IF NOT EXISTS memories (
    id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL,
    work_item_id TEXT,
    content TEXT NOT NULL,
    embedding_json TEXT,
    metadata_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    access_count INTEGER NOT NULL CHECK (access_count >= 0),
    last_accessed TEXT NOT NULL
);
```

当前索引：

```text
idx_memories_work_item_last_accessed_id
idx_memories_session_created
idx_memories_created
idx_memories_session_last_accessed_id
idx_memories_last_accessed_id
```

该表是 v0.1 原始文本记忆的既有持久化基础。

不得因为引入结构化模型而直接改变其现有读写语义。

### 5.2 推荐映射策略

采用渐进式扩展：

- 保留 `memories`。
- 新增 `engineering_memories`。
- 新增 `store_receipts`，按 §5.4 定义持久化 v0.2.1 typed Store 回执。
- 视需要新增独立的来源审计或关系表。

结构化记录不应被强行塞入 `memories.content` 后再依赖每个调用方解析自然语言。

建议逻辑结构：

```text
memories
   |
   +---- v0.1 legacy text memory

engineering_memories
   |
   +---- invariant
   +---- ruling
   +---- blocker
   +---- finding
   +---- attempt
   +---- anti_pattern
   +---- anchor

store_receipts
   |
   +---- durable v0.2.1 typed Store idempotency receipts
```

### 5.3 engineering_memories 建议字段

以下为目标逻辑 Schema，不代表当前主线已经存在这些列。

```sql
CREATE TABLE engineering_memories (
    memory_id TEXT PRIMARY KEY NOT NULL,

    work_item_id TEXT NOT NULL,

    memory_type TEXT NOT NULL,

    schema_version INTEGER NOT NULL,

    content TEXT NOT NULL,

    status TEXT NOT NULL,

    source_type TEXT NOT NULL,

    source_id TEXT NOT NULL,

    author_role TEXT NOT NULL,

    captured_at TEXT NOT NULL,

    content_hash TEXT NOT NULL,

    supersedes TEXT,

    type_data_json TEXT NOT NULL,

    metadata_json TEXT NOT NULL,

    created_at TEXT NOT NULL,

    CHECK (
        memory_type IN (
            'blocker',
            'finding',
            'invariant',
            'ruling',
            'attempt',
            'anti_pattern',
            'anchor'
        )
    )
);
```

建议索引：

```sql
CREATE INDEX idx_eng_memory_work_item_type_status
ON engineering_memories(
    work_item_id,
    memory_type,
    status,
    memory_id
);
```

```sql
CREATE INDEX idx_eng_memory_work_item_captured
ON engineering_memories(
    work_item_id,
    captured_at DESC,
    memory_id
);
```

```sql
CREATE INDEX idx_eng_memory_supersedes
ON engineering_memories(
    work_item_id,
    supersedes
);
```

说明：

1. `type_data_json` 保存类型专属字段。
2. 公共字段必须独立持久化。
3. `work_item_id` 必须 `NOT NULL`。
4. `content_hash` 仅作为内容摘要与一致性核对字段，不承担持久幂等；持久幂等由回执表按 request digest 与 scope 绑定实现。
5. `supersedes` 保留业务版本关系。
6. 角色身份必须能够追溯到服务端认证来源。
7. JSON 内部字段仍须执行 Schema 验证，不能因为存储为 JSON 就取消类型检查。

OPEN: 是否将 Anchor 字段完全拆成关系列，还是在 `type_data_json` 中保存，需要根据 SQLite 查询需求和迁移成本确定。

### 5.4 store_receipts 建议字段

```sql
CREATE TABLE IF NOT EXISTS store_receipts (
    receipt_id TEXT PRIMARY KEY NOT NULL,
    request_id TEXT NOT NULL UNIQUE,
    request_digest TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    memory_id TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,

    UNIQUE(scope_key, request_id),

    FOREIGN KEY(memory_id)
        REFERENCES typed_memories(memory_id)
);
```

该表的设计目标是：

- 持久化写入结果；
- 支持重复提交；
- 支持进程重启后恢复回执；
- 避免写入记录成功但回执丢失；
- 避免失败事务产生虚假的成功响应。

The earlier PR #46 was closed unmerged and is not the implementation authority
for the v0.2.1 typed Store receipt contract. The required store_receipts
implementation remains an M0 acceptance item.

### 5.5 superseded_by 的处理

不建议同时保存可任意修改的：

```text
supersedes
superseded_by
```

两个方向字段容易产生不一致。

推荐：

- 持久化 `supersedes`。
- 读取时通过反向查询计算 `superseded_by`。
- 对每条记录验证最多只有一个有效替代者。
- 在同一事务中更新替代状态。

如果未来采用独立关系表，也必须保持相同逻辑约束。

### 5.6 迁移策略

迁移按增量方式实施。

**Migration 1：新增结构化记忆表**

- 新建 `engineering_memories`。
- 新建必要索引。
- 不修改既有 `memories` 表。
- 不重写 v0.1 原始记录。

**Migration 2：新增持久回执**

- 新建 `store_receipts`，其字段和约束遵循 §5.4。
- 增加唯一约束。
- 验证记录和回执的事务一致性。

**Migration 3：增加角色与来源验证支持**

- 统一认证身份与作者角色的映射。
- 增加服务端可见性过滤。
- 增加角色隔离测试。

**Migration 4：增加确定性上下文编译**

- 实现稳定排序。
- 实现预算分配。
- 实现上下文摘要。
- 实现 Anchor 集合摘要。

以上是建议迁移顺序，不代表已有迁移文件或具体版本编号已经存在。

### 5.7 向后兼容

v0.1 读写路径必须继续运行：

```text
v0.1 store
     |
     v
memories

v0.1 retrieve
     |
     v
memories
```

v0.2 新路径：

```text
v0.2 store (typed envelope)
     |
     v
engineering_memories
     |
     v
store_receipts

v0.2 retrieve
     |
     v
engineering_memories

internal MA Rust API: compile_context_for_role(records, role, budget)
     |
     v
Role Filter
     |
     v
Deterministic Compiler

编译不是 memory-stdio operation，没有协议层请求/响应信封。
```

禁止：

- 为了统一表结构而强制迁移全部历史文本。
- 把原始会话文本自动提升为 Invariant。
- 把旧 metadata 自动认定为可信 Anchor。
- 将没有 `work_item_id` 的旧记录自动归属到某个 WorkItem。
- 因新表迁移失败而破坏 v0.1 读取路径。

### 5.8 本地 B2 分支边界

已知本地 `main` 存在尚未推送的 B2 相关提交，包括：

- `content_hash` 列；
- `(work_item_id, content_hash)` 唯一索引；
- 写入去重；
- 只读审计子命令；
- NULL WorkItem 后续修正。

这些内容属于本地分支实现进展。

本设计以 `origin/main=0c4f94a` 为已知主线基线。

不能把本地提交等同于已合并、已发布或已通过主线验收。

未来正式迁移应先检查 B2 合并情况，避免重复添加列和索引。

## 6. 防幻觉共振（Anti-Hallucination Resonance）

### 6.1 问题定义

当多个会话反复读取和引用先前生成的叙述时，未经验证的推断可能逐步变成看似确定的工程事实。

典型路径：

```text
Session A:
  "The tests passed."

       |
       v

Session B:
  "Previous session confirmed tests passed."

       |
       v

Session C:
  "Tests are already verified."

       |
       v

Coordinator:
  "Ready to merge."
```

如果原始信息没有可信执行证据，这种重复引用不会提高真实性。

记忆系统必须防止：

- 叙述重复被误认为独立证据；
- 模型自述被提升为执行事实；
- 旧 SHA 被误认为当前 SHA；
- 历史 CI 结果被误认为当前 CI 结果；
- 实施者自我判断被误认为独立审查结论。

### 6.2 读取规则

读取必须执行以下顺序：

```text
1. Resolve WorkItem Scope
2. Load Frozen Constraints
3. Load Candidate Anchors
4. Validate Anchor Provenance
5. Resolve Anchor Freshness
6. Load Findings and Blockers
7. Load Role-visible Attempts
8. Compile Context
```

不能先把所有叙述拼接起来，再在最终提示词中附加一段“注意核实事实”。

### 6.3 叙述与锚点冲突

例如：

```text
Attempt:
  "The PR has head SHA A."

Anchor:
  head_sha = B

Current PR:
  head_sha = C
```

处理规则：

1. Attempt 保留为历史叙述。
2. 旧 Anchor 如果不再匹配当前 PR，标记为过期。
3. 当前 PR 的 C 是当前 PR head 的权威值。
4. 不允许把 A 或 B 当作当前 head。
5. 必须重新建立与 C 对应的执行和 CI 证据。
6. 如果无法重新验证，则当前状态为未知或过期。

### 6.4 Anchor 过期规则

Anchor 可能因为以下原因失效：

- base SHA 漂移；
- head SHA 漂移；
- PR 更新；
- CI 新运行；
- PR 关闭或合并；
- 仓库状态改变；
- 事实采集时间超过适用有效期。

必须区分：

**历史有效：**

Anchor 正确描述了过去某个时刻的状态。

**当前有效：**

Anchor 已经通过当前基线和目标对象的重新验证。

历史有效不等于当前有效。

### 6.5 降级与拒绝

| 情况 | 处理 |
|---|---|
| Anchor 与请求 head SHA 一致 | 可继续，但仍须符合来源可信要求 |
| Anchor head SHA 不一致 | 标记 stale |
| Anchor base SHA 不一致 | 标记 stale |
| PR 发生更新 | 重新采集 Anchor |
| CI 对应旧 head | 不得声明新 head CI 通过 |
| 无可信 Anchor | 当前状态 unknown |
| Reviewer 要求精确 head，但无法验证 | 拒绝编译 |
| Coordinator 仅进行历史调查 | 可以提供历史记录，但必须标记其历史属性 |

不能以“最近写入的 Anchor”代替“当前有效的 Anchor”。

### 6.6 事实锚定输出

上下文包应明确区分：

```text
CURRENT_FACT
HISTORICAL_FACT
UNVERIFIED_NARRATIVE
STALE_ANCHOR
UNKNOWN
```

如果 v0.2 初始响应 Schema 尚未实现全部标签，至少必须通过 Anchor 状态和元数据表达等价语义。

OPEN: 当前权威事实的在线重新验证依赖后续 Loop Driver 与 Sandbox Broker。MA 独立运行时只能对已有记录执行一致性检查，不能假装执行了在线校验。

## 7. 防上下文膨胀（Context Budget Control）

### 7.1 设计目标

上下文编译不是简单地按相似度选取若干条记忆。

工程场景中，信息的重要性具有不同层级。

例如：

- 一条禁止越权的 Invariant；
- 一个当前阻塞 CI 的 Finding；
- 一条历史失败 Attempt。

三者不能仅根据文本相似度竞争同一个 Top-K 排名。

因此采用分类优先级和不可拆分预算。

### 7.2 编译阶段

```text
Input
  |
  v
Validate Request
  |
  v
Resolve WorkItem
  |
  v
Apply Role Isolation
  |
  v
Apply Status Filters
  |
  v
Resolve Supersession
  |
  v
Validate Anchor Freshness
  |
  v
Classify Memory Types
  |
  v
Stable Sorting
  |
  v
Allocate Character Budget
  |
  v
Build Context Envelope
  |
  v
Compute SHA-256
  |
  v
Return
```

### 7.3 确定性排序键

排序必须不依赖数据库默认返回顺序。

优先级：

| 顺序 | 分类 |
|---:|---|
| 1 | Invariant |
| 2 | Ruling |
| 3 | Blocker |
| 4 | Finding |
| 5 | Anchor |
| 6 | Attempt |
| 7 | AntiPattern |

分类内部：

| 类型 | 排序键 |
|---|---|
| Invariant | priority DESC, effective_at ASC, memory_id ASC |
| Ruling | priority DESC, effective_at ASC, memory_id ASC |
| Blocker | severity DESC, status priority ASC, captured_at ASC, memory_id ASC |
| Finding | severity DESC, status priority ASC, captured_at ASC, memory_id ASC |
| Anchor | checked_at DESC, memory_id ASC |
| Attempt | captured_at DESC, memory_id ASC |
| AntiPattern | occurrence_count DESC, captured_at DESC, memory_id ASC |

严重程度排序固定：

```text
blocker > critical > major > minor
```

状态排序固定：

```text
open > acknowledged > resolved > rejected > superseded
```

比较规则：

- 时间按 UTC 标准化后比较。
- ID 按 UTF-8 字节序比较。
- 空值有固定排序位置。
- 同样输入不能因为 SQLite 查询计划变化而产生不同排序。

### 7.4 预算分配

总体预算为：

```text
max_chars
```

分配优先级：

```text
Frozen Constraints
       |
       v
Open Findings / Blockers
       |
       v
Exact Anchors
       |
       v
Attempts / AntiPatterns
```

不采用无条件固定百分比。

原因：

某些 WorkItem 可能有大量冻结约束但没有历史尝试；另一些 WorkItem 可能只有少量约束，却有多个需要分析的失败记录。

固定百分比可能导致重要约束被浪费的配额挤出。

采用顺序填充：

1. 按排序顺序尝试放入冻结约束。
2. 使用剩余预算放入开放 Blocker/Finding。
3. 使用剩余预算放入 Anchor。
4. 最后放入 Attempt/AntiPattern。
5. 不足以放入完整记录时，跳过该记录，继续处理后续记录。

冻结约束不能因为普通 Attempt 数量很多而失去优先级。

### 7.5 伪代码

以下为算法规范，不是要求复制到生产代码的具体实现。

```text
function compile_context_for_role(records, role, budget):  # internal MA API, not a memory-stdio operation

    validate_work_item_id(request.work_item_id)
    validate_role_capability(request.role)

    records = load_by_work_item(
        request.work_item_id
    )

    records = apply_server_side_visibility(
        records,
        request.role
    )

    records = apply_status_filters(
        records,
        request.findings_open_only
    )

    records = resolve_supersession(records)

    records = validate_anchor_states(
        records,
        request.base_sha,
        request.head_sha
    )

    groups = classify(records)

    ordered = []

    ordered += sort_invariants(groups.invariants)
    ordered += sort_rulings(groups.rulings)
    ordered += sort_blockers(groups.blockers)
    ordered += sort_findings(groups.findings)
    ordered += sort_anchors(groups.anchors)

    if request.role != reviewer:
        ordered += sort_attempts(groups.attempts)
        ordered += sort_anti_patterns(groups.anti_patterns)

    output = []
    used_chars = 0
    entries_omitted = 0

    for record in ordered:

        encoded = deterministic_encode(record)

        required_chars = unicode_scalar_count(encoded)

        if used_chars + required_chars <= request.max_chars:

            output.append(record)
            used_chars += required_chars

        else:

            entries_omitted += 1

    context_hash = sha256(
        canonical_context(output)
    )

    return {
        work_item_id: request.work_item_id,
        role: request.role,
        entries: output,
        entries_returned: length(output),
        entries_omitted: entries_omitted,
        used_chars: used_chars,
        context_hash: context_hash
    }
```

实现时还必须考虑：

- 最大结果数量；
- 最终 JSON 序列化大小；
- 单条记录的最大字节数；
- JSON 深度；
- Anchor 状态；
- Reviewer 隔离；
- 响应完整性。

### 7.6 entries_omitted 定义

`entries_omitted` 只计算：

已通过作用域、身份、权限、角色和状态过滤，但因为上下文预算不足而没有被放入最终结果的记录。

不包括：

- 因 `limit` 被排除的记录；
- 因角色权限不可见的记录；
- 因 WorkItem 作用域不匹配被拒绝的记录；
- 因状态过滤排除的记录；
- 因替代关系而不再作为当前版本展示的记录。

不得通过 `entries_omitted` 暴露 Reviewer 不可见的记录数量。

### 7.7 不截断原则

禁止：

```text
Original:
"The integration test fails when the work item has no parent..."

Truncated:
"The integration test fails when..."
```

这种内容不能继续作为完整工程证据。

必须：

```text
Record A: Fits -> Include
Record B: Does not fit -> Omit
Record C: Fits -> Include
```

最终上下文中的每一条记录必须完整。

### 7.8 SHA 锚定

编译器必须提供：

```text
compiler_version
policy_version
context_hash
anchor_set_hash
```

摘要应覆盖：

- WorkItem 作用域；
- 角色；
- 实际输出记录；
- 记录顺序；
- Anchor 摘要；
- 预算参数；
- 编译器及策略版本。

建议将预算参数和版本纳入上下文摘要的规范化输入，以便识别不同编译策略产生的上下文差异。

`compiled_at`、`request_id` 不进入确定性内容摘要。

相同输入和相同编译策略必须产生相同摘要。

OPEN: 最终 SHA-256 规范化输入结构必须与契约 v0.2 §9.8 一致，不允许两份文档分别定义不同算法。

## 8. 记忆生命周期与状态一致性

### 8.1 Finding 生命周期

```text
CREATE
  |
  v
OPEN
  |
  v
ACKNOWLEDGED
  |
  +------> RESOLVED
  |
  +------> REJECTED
  |
  +------> SUPERSEDED
```

状态转换必须有记录。

不允许通过覆盖 content 抹掉原始 Finding。

### 8.2 Attempt 生命周期

```text
STARTED
   |
   +------> COMPLETED
   |
   +------> ABORTED
```

Attempt 是追加型历史记录。

已完成 Attempt 不应被修改成另一个执行结果。

新的尝试应创建新的 Attempt。

### 8.3 Anchor 生命周期

```text
CURRENT
   |
   +------> STALE
   |
   +------> SUPERSEDED
```

Anchor 的过期应由新的事实采集或明确的漂移检测触发。

不允许因为创建了新记录就自动推断旧 Anchor 仍然有效。

### 8.4 替代关系

采用追加式版本管理：

```text
Finding V1
    |
    | supersedes
    v
Finding V2
    |
    | supersedes
    v
Finding V3
```

旧记录必须保留。

历史读取可以返回全部版本；默认工作上下文优先使用有效版本。

如果替代关系不完整、存在循环或跨 WorkItem，必须拒绝将其作为有效替代链。

## 9. 幂等与数据完整性

### 9.1 幂等键

逻辑唯一键：

```text
(work_item_id, content_hash)
```

不能使用：

```text
request_id
```

作为唯一幂等依据。

### 9.2 重复写入

第一次：

```text
write_status = created
```

重复：

```text
write_status = duplicate
```

重复写入必须返回原有逻辑记录及回执。

不能因客户端重试而重复增加同一条记忆。

### 9.3 数据库事务

记录写入和回执创建应处于同一个 SQLite 事务。

```text
BEGIN

  Check Existing Content Hash

  IF Existing:
      Return Existing Receipt

  ELSE:
      Insert Engineering Memory
      Insert Durable Receipt

COMMIT
```

任何失败都必须回滚整个业务写入。

### 9.4 内容哈希稳定性

内容哈希应覆盖具有业务意义的字段。

不应包含：

- 请求 ID；
- 访问计数；
- 最后访问时间；
- 服务端生成的回执 ID；
- 非业务性写入时间。

否则，相同工程记忆的重试可能因为元数据变化而失去幂等性。

### 9.5 并发冲突

两个调用方同时提交同一 WorkItem 下的相同内容时：

- SQLite 唯一约束必须作为最终防线；
- 不能仅依赖应用层先查询后插入；
- 冲突后重新读取既有记录；
- 返回原有记录 ID 和回执；
- 不允许重复创建。

## 10. 与自循环开发架构的关系

### 10.1 MA 在总体架构中的位置

```text
                 GitHub
                   |
                   |
            SO WorkItem State
                   |
                   v
           Event Loop / Dispatcher
                   |
                   v
               MA Kernel
                   |
          +--------+--------+
          |        |        |
          v        v        v
      Implementer Reviewer Coordinator
          |        |        |
          +--------+--------+
                   |
                   v
             SO Session Ops
                   |
                   v
             ChatGPT Sessions
                   |
                   v
             Deterministic Actions
                   |
                   v
            Sandbox Executor
                   |
                   v
           Fenced Publication Broker
                   |
                   v
                 GitHub
```

该图表示目标架构关系，不代表 Step 3 已经实现。

### 10.2 Step 2 的职责边界

本期 MA 只负责：

```text
Persist Engineering Memory
        |
        v
Validate WorkItem Scope
        |
        v
Validate Record Schema
        |
        v
Apply Role Isolation
        |
        v
Compile Context
        |
        v
Return Anchored Memory Package
```

不负责：

- 决定何时唤醒 Coordinator；
- 创建 SO Job；
- 轮询 PR；
- 执行 CI；
- 执行 Git；
- 判断是否可以合并；
- 实际发布代码。

### 10.3 与收敛 FSM 的关系

目标工作流 FSM：

```text
INTAKE
   |
   v
SPEC_FROZEN
   |
   v
IMPLEMENTING
   |
   v
CI_VERIFYING
   |
   v
INDEPENDENT_REVIEW
   |
   v
BOUNDED_FIX
   |
   v
MERGE_GATED
   |
   v
MERGED
```

MA 不负责驱动 FSM。

MA 负责为 FSM 的决策节点提供历史证据和当前可验证的记忆集合。

例如：

| FSM 阶段 | MA 提供的信息 |
|---|---|
| INTAKE | 初始约束、相关历史记忆 |
| SPEC_FROZEN | Invariant、Ruling |
| IMPLEMENTING | 开放 Findings、AntiPattern、历史 Attempts |
| CI_VERIFYING | 对应 head SHA 的 Anchor 和执行证据 |
| INDEPENDENT_REVIEW | 硬隔离的 Reviewer Context |
| BOUNDED_FIX | 新旧 Finding、失败指纹、历史 Attempts |
| MERGE_GATED | 最新可信 Anchor、开放 Blocker、审查证据 |
| MERGED | 合并后事实锚点（由可信外部采集主体写入） |

FSM 状态仍由权威工作流控制面管理。

不得通过 MA 中存在一条 `MERGED` 叙述，就认为 WorkItem 已经合并。

### 10.4 缺陷向量

目标系统可以使用：

```text
V(t) = (
    ci_failures,
    blockers,
    majors
)
```

MA 为计算该向量提供结构化 Finding 和 Blocker。

但 MA 不负责决定向量是否满足单调收敛约束。

统计时必须：

- 排除已经 superseded 的重复版本；
- 明确采用的状态过滤规则；
- 以当前有效记录为基础；
- 区分未验证叙述和可信执行结果；
- 保留计数所依据的记录集合。

## 11. 并发与 WorkItem DAG

### 11.1 本期关系

WorkItem DAG 是目标工程调度模型的一部分，不属于本期 MA 生命周期管理范围。

MA 只使用 `work_item_id` 作为强制数据作用域。

### 11.2 父子 WorkItem

未来可通过明确关系记录表达：

```text
Parent WorkItem
       |
       +------ Child A
       |
       +------ Child B
       |
       +------ Child C
```

但不能因为两个 WorkItem 有父子关系，就允许彼此任意读取记忆。

跨 WorkItem 读取必须由明确授权策略决定。

默认：

```text
work_item_id = exact match
```

### 11.3 并发写入

本期依靠 SQLite 事务和唯一约束维护 MA 内部一致性。

不负责：

- crate 级写锁；
- owner 域租约；
- 跨仓库锁；
- PR 合并队列；
- 自动 rebase；
- 自动 squash；
- 合并后的基线重建。

这些能力由后续 Loop Driver、Sandbox Broker 和 Publication Broker 设计。

### 11.4 基线重建

父 PR 合并后，子 WorkItem 的旧 base SHA 可能失效。

MA 不应自动把子 WorkItem 的旧 Anchor 改写成新 base。

正确过程：

1. 外部权威主体发现基线变化。
2. 旧 Anchor 标记为 stale。
3. 新建基于新 base SHA 的 Anchor。
4. 对原有 Attempt 和 Finding 保留历史。
5. 由工作流控制面决定是否需要重新执行或 rebase。

## 12. 信任边界与能力约束

### 12.1 角色与能力

| 角色 | 能力 |
|---|---|
| Coordinator | 读取工作流所需上下文；在授权范围内写入协调记录 |
| Implementer | 读取实现上下文；写入实施证据和 Attempt |
| Reviewer | 读取隔离上下文；写入独立审查 Finding |
| MergeGate | 读取合并门禁证据；不能直接把模型判断作为合并事实 |
| System | 写入经验证的执行记录和 Anchor |

### 12.2 Capability 最小化

Capability 必须遵循最小权限原则：

- 不授予无关写权限。
- 不允许 Implementer 派生更高权限会话。
- 不允许 Reviewer 写实现结果。
- 不允许 Coordinator 自行授予 Owner 权限。
- 不允许 ChatGPT 直接合并 PR。
- 不允许 MA 自己执行代码发布。

`max_spawn_depth` 由会话控制面实施，不属于 MA 存储层可以独立保证的能力。

### 12.3 MergeGate

MergeGate 只负责验证是否满足合并条件。

实际合并必须经过持有写凭据的确定性发布组件。

MA 可以提供：

- 当前约束；
- 最新 Anchor；
- 已关闭和开放的问题；
- 独立 Reviewer 证据；
- 对应 WorkItem 的历史执行记录。

MA 不能返回一个未经验证的布尔值，并将其作为最终合并授权。

## 13. 测试策略

本模型的测试必须覆盖四个层次。

### 13.1 数据模型测试

- 类型 Schema 正确。
- 必填字段正确。
- 状态转换正确。
- 替代关系正确。
- WorkItem 作用域正确。
- 内容哈希稳定。
- 持久回执一致。

### 13.2 角色隔离测试

必须采用对抗性测试。

例如：

```text
Given:
  Implementer stores a secret implementation narrative.

When:
  Reviewer requests role-scoped compilation through the internal MA API.

Then:
  The narrative must not appear in:
    - entries
    - content
    - metadata
    - derived summaries
    - hashes of returned private content
```

测试不能仅验证普通的 `Attempt` 没有返回。

还必须验证：

- 复制后的摘要；
- metadata 中的嵌入内容；
- 由 Coordinator 转述的 Implementer 自述；
- 未认证 author_role；
- 混合来源记录；
- 重复写入后的权限变化。

### 13.3 确定性测试

相同数据库快照和相同编译请求：

```text
Compile A
Compile B
```

必须满足：

```text
A.entries == B.entries

A.context_hash == B.context_hash

A.anchor_set_hash == B.anchor_set_hash
```

允许：

```text
A.compiled_at != B.compiled_at
```

### 13.4 事实锚定测试

必须测试：

- base SHA 漂移；
- head SHA 漂移；
- PR 更新；
- CI 结果对应旧 head；
- 未验证来源；
- Attempt 与 Anchor 冲突；
- 旧 Anchor 与当前状态冲突。

所有事实冲突都必须保留来源，不得简单地选择最后写入的一条。

## 14. 实施阶段与交付边界

### Step 1：SO 收口

输入前提：SO 已在 PR #279 补齐所述 WorkItem、Session、Job 和 Event Outbox 通道能力。

该阶段属于已确定的演进路径。

MA 不重新实现 SO 的会话控制能力。

### Step 2：MA 工程工作记忆内核

本文件及关联契约定义的目标。

交付：

1. 结构化工程记忆 Schema。
2. SQLite 持久化。
3. 内容幂等和回执。
4. Finding/Blocker 生命周期。
5. Invariant/Ruling 冻结规则。
6. Anchor 事实引用。
7. Reviewer 硬隔离。
8. 确定性上下文编译。
9. SHA 摘要。
10. 完整验收测试。

### Step 3：Loop Driver + Sandbox Broker

本期不实施。

目标包括：

- 无智能 Event Loop；
- 事件驱动唤醒；
- 一跳决策请求；
- 结构化动作验证；
- Sandbox Executor；
- `head_sha` 执行证据；
- Fenced Publication Broker；
- `fencing_token` 校验；
- `base_sha` / `head_sha` 校验；
- 文件白名单；
- fail-closed 发布。

### Step 4：先在 MA 自身跑通闭环

先让 MA 自身成为受控的自循环工程开发对象。

验证：

- 约束不会被下游覆盖；
- Reviewer 不会受到 Implementer 叙述污染；
- CI 事实有 SHA 锚点；
- 失败可以通过 Attempt 和 AntiPattern 被记录；
- 重复修复受到熔断控制；
- 代码发布必须通过确定性权限边界。

通过后，再移师 AIMB。

## 15. 本期明确不做的事情

为了防止范围蠕变，本期明确排除：

| 项目 | 本期决定 | 原因 |
|---|---|---|
| Qdrant | 不做 | 默认不需要向量数据库 |
| FAISS | 不做 | 不引入新的检索后端依赖 |
| Embedding 生成服务 | 不做 | 本期优先建立确定性结构化记忆 |
| 全局无作用域检索 | 不做 | 违反 WorkItem 隔离 |
| WorkItem 生命周期管理 | 不做 | 属于 SO 控制面 |
| Event Loop | 不做 | Step 3 |
| Dispatcher | 不做 | Step 3 |
| ChatGPT 会话调度 | 不做 | SO 已承担通道职责 |
| Sandbox Executor | 不做 | Step 3 |
| Git 写操作 | 不做 | 不属于 MA 权限 |
| GitHub PR 写操作 | 不做 | 不属于 MA 权限 |
| PR 自动合并 | 不做 | 必须经过独立发布权限边界 |
| Publication Broker | 不做 | Step 3 |
| 分布式写锁 | 不做 | 后续并发调度阶段 |
| WorkItem DAG 调度 | 不做 | 后续工作流阶段 |
| 自动 rebase/squash | 不做 | 必须由确定性执行组件处理 |
| 实时 GitHub 状态同步 | 不做 | MA 只保存外部提供的事实证据 |
| 自动生成 Owner 决策 | 不做 | 模型输出不是 Owner 授权 |
| 自动生成 Reviewer Verdict | 不做 | Reviewer 必须保持独立判断 |
| 多租户网络 API | 不做 | 保持现有 stdio 运行边界 |

任何新增范围必须经过 Owner 明确批准，并更新对应契约。

## 16. 验收完成标准

MA v0.2 只有同时满足以下条件，才可以认为工程工作记忆内核完成。

### 16.1 数据正确性

- [ ] 七种工程记忆类型具有明确 Schema。
- [ ] 每条结构化记忆具有明确 WorkItem 作用域。
- [ ] Finding/Blocker 生命周期可验证。
- [ ] Invariant/Ruling 不能被普通实现写入覆盖。
- [ ] Attempt/AntiPattern 保留历史。
- [ ] Anchor 包含完整事实引用字段。

### 16.2 持久化正确性

- [ ] v0.1 数据路径未破坏。
- [ ] 结构化记录可持久化。
- [ ] 内容哈希去重可验证。
- [ ] 重复写入返回原回执。
- [ ] 进程重启不丢失已提交回执。
- [ ] 替代关系没有跨 WorkItem 污染。

### 16.3 角色安全性

- [ ] Reviewer 读取在服务端过滤。
- [ ] Implementer Attempt 不进入 Reviewer Context。
- [ ] Implementer 对话摘要不进入 Reviewer Context。
- [ ] 未认证作者身份 fail-closed。
- [ ] 混合来源摘要不能绕过隔离。
- [ ] 隔离失败不会返回部分上下文。

### 16.4 编译正确性

- [ ] 排序键稳定。
- [ ] 平局规则稳定。
- [ ] 预算按 Unicode scalar values 计算。
- [ ] 不截断记录。
- [ ] `entries_omitted` 语义准确。
- [ ] `context_hash` 稳定。
- [ ] `anchor_set_hash` 稳定。
- [ ] 输出包含编译器和策略版本。

### 16.5 事实可信性

- [ ] Attempt 不能覆盖 Anchor。
- [ ] 旧 Anchor 不能冒充当前事实。
- [ ] Base/Head 漂移能够被识别。
- [ ] CI 结果与对应 head SHA 绑定。
- [ ] 无法验证的事实不能提升为当前权威状态。

### 16.6 跨仓库一致性

- [ ] MA v0.2 契约完成。
- [ ] SO 镜像文档完成。
- [ ] 双方 Protocol version 一致。
- [ ] 跨仓库兼容测试通过。
- [ ] Reviewer 身份和隔离规则获得 SO 侧支持。
- [ ] 未实现的 SO 能力明确标记 OPEN。

## 17. 设计决策记录

| ID | 决策 | 理由 |
|---|---|---|
| EM-001 | 保留 v0.1 `memories` 表 | 兼容既有读写路径 |
| EM-002 | 新增类型化工程记忆 | 避免把工程约束埋在自由文本中 |
| EM-003 | `work_item_id` 强制非空 | 避免全局作用域污染 |
| EM-004 | Invariant/Ruling 冻结管理 | 防止下游叙述覆盖上游约束 |
| EM-005 | Finding/Attempt 追加式历史 | 保留工程演进证据 |
| EM-006 | Anchor 独立于叙述 | 建立源码和 CI 事实边界 |
| EM-007 | Reviewer 服务端硬隔离 | 防止自我审查和叙述污染 |
| EM-008 | 确定性排序 | 使相同输入产生相同上下文 |
| EM-009 | 整条省略而非截断 | 保留证据完整性 |
| EM-010 | SHA-256 上下文锚定 | 支持上下文可追溯和复现 |
| EM-011 | 内容哈希持久幂等 | 防止重试制造重复记录 |
| EM-012 | 保留独立发布权限边界 | 避免 ChatGPT 会话成为物理执行权威 |
| EM-013 | 本期不做向量检索 | 控制范围和运行时复杂度 |
| EM-014 | 本期不做 WorkItem 生命周期 | 保持 SO/MA 职责边界 |

## 18. 关联文档与变更控制

### 18.1 关联文档

核心协议：

`docs/integration/session-ops-contract-v0.2.md`

该文件定义：

- `store`（v0.2 typed envelope）
- `retrieve`

本文件定义这两个 operation 背后的工程记忆模型、角色语义、存储映射和编译规则。上下文编译属于 MA 内部 Rust API，不是 memory-stdio operation。

两份文档必须保持一致。

### 18.2 双仓库同步

SO 镜像契约必须与 MA 契约同步。

任何涉及以下内容的变化，必须同时审查两份文档：

- 角色；
- WorkItem 作用域；
- 字段 Schema；
- 错误码；
- 角色隔离；
- Anchor；
- 内容幂等；
- 编译器版本；
- 上下文摘要；
- 预算语义。

不得出现：

```text
MA implements one visibility policy
SO assumes another visibility policy
```

SO 不得因为 MA 返回了一条记录，就跳过 WorkItem 作用域二次验证。

### 18.3 变更升级

以下情况必须更新 Model version 或契约版本：

- 新增记忆类型；
- 修改角色可见性；
- 修改冻结约束的修改权限；
- 修改 Anchor 权威性规则；
- 修改内容哈希定义；
- 修改排序键；
- 修改预算分配规则；
- 修改上下文摘要算法；
- 修改跨 WorkItem 引用语义。

仅修改文字且不改变语义时，可以不升级版本。

---

## NOTES

1. OPEN: `engineering_memories` 是本文档描述的结构化记忆表；`store_receipts` 是 v0.2.1 typed Store 回执表。§5.4 定义了 `store_receipts` 的目标字段和约束，但当前 `origin/main` 尚未证明该回执 Schema 已完成持久化实现。结构化记忆表与契约中 `typed_memories` 的表名映射仍须在实现迁移中统一。
2. OPEN: 最终 SQLite DDL 和迁移编号需要检查 B2 本地提交是否已经合并，避免重复迁移。
3. CLOSED UNMERGED: MA PR #46 was closed without merge and is not evidence that durable v0.2.1 typed Store receipt persistence has been delivered.
4. OPEN: SHA-256 和规范化 JSON 的具体 Rust 实现方式需要基于现有依赖评估。
5. OPEN: Reviewer 身份认证及独立账号绑定必须由 SO/MA 双方确定。
6. OPEN: Coordinator、Implementer、Reviewer、MergeGate 的 capability 实际签发机制尚未在本期事实中得到证明。
7. OPEN: Sandbox Executor 的可信来源身份、执行日志签名和 head SHA 绑定由 Step 3 定义。
8. OPEN: Anchor 的在线过期检查需要外部权威事实采集能力；MA 本身不能保证实时 GitHub 状态。
9. OPEN: 全局 Invariant 的继承、读取和授权策略待 Owner 确认。
10. OPEN: Blocker/Finding 的状态转换是否需要独立审计事件表，待实现评审。
11. OPEN: Reviewer 可见的 Coordinator Finding 必须保留其非独立审查来源标记。
12. OPEN: 复合摘要的来源追踪及防止 Implementer 内容间接泄漏，需要专项对抗性测试。
13. OPEN: SO 镜像文档路径、Protocol version 和跨仓库兼容测试尚待核实。
14. OPEN: 本模型不声明 SO 已实现 FSM、Event Loop、Broker、分布式锁或自动合并能力。
15. OPEN: 本期完成标准必须以合并代码和实际测试证据为准，不能仅凭文档冻结或 PR 描述判定交付。
