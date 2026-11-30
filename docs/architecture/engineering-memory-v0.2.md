# 工程工作记忆内核 v0.2 架构决策

状态：PROPOSED
对应契约：docs/integration/session-ops-contract-v0.2.md
基线：0c4f94a
目标仓库：oahcom/ai-memory-adapter

## 1. 架构目标

将 MA 从普通文本记忆存储升级为工程事实、决策、证据和执行经验的持久化内核。

本次升级必须满足：

1. 事实与推理分离。
2. 权威裁决与普通记录分离。
3. 历史证据与当前状态分离。
4. 不同角色之间具有强制执行的访问边界。
5. 上下文编译具有确定性。
6. 所有资源消耗具有明确上限。
7. 旧客户端不需要升级即可继续使用。

## 2. 模块划分

目标模块：

src/
  adapter/
    models.rs
    engineering.rs
    error.rs
  context/
    injector.rs
    role_compiler.rs
  storage/
    sqlite.rs
    engineering.rs
  bin/
    memory-stdio.rs

职责：

| 模块 | 职责 |
|---|---|
| adapter/engineering.rs | 类型化工程记忆模型、验证、状态转换 |
| storage/engineering.rs | 类型化持久化、幂等、权限过滤 |
| context/role_compiler.rs | 角色视图、预算、确定性渲染 |
| storage/sqlite.rs | 现有存储、事务和 schema 初始化 |
| memory-stdio.rs | v0.1/v0.2 envelope 与操作分发 |

不允许把所有业务逻辑塞进 memory-stdio.rs。

memory-stdio.rs 只负责：

- 请求帧处理；
- envelope 验证；
- 资源上限；
- 参数解析；
- 调用业务 API；
- 响应封装。

类型验证和访问控制属于核心层。

## 3. 存储结构

保留：

memories

新增：

engineering_memories

建议逻辑结构：

engineering_memories
  record_id
  work_item_id
  record_type
  schema_version
  idempotency_key
  canonical_payload
  visibility
  created_by_role
  created_at
  exact_anchor_json
  state
  first_seen_sha
  close_verification_sha
  fingerprint

唯一约束：

UNIQUE(work_item_id, record_type, idempotency_key)

检索索引：

- work_item_id + record_type + state
- work_item_id + record_type + created_at
- work_item_id + visibility + record_type
- work_item_id + fingerprint

具体索引不得代替 SQL WHERE 中的 scope 和 visibility 条件。

canonical_payload 用于稳定的重复写入比较。

不允许依赖 SQLite rowid 作为业务身份。

不允许通过覆盖 canonical_payload 实现更新。

## 4. 类型系统

采用 Rust enum + serde 的 tagged union。

RecordType：

- Invariant
- Ruling
- OpenFinding
- AttemptRecord
- AntiPattern

Role：

- Owner
- Implementer
- IndependentReviewer

Visibility：

- PublicEvidence
- ImplementerPrivate
- ReviewerPrivate
- OwnerPrivate

ExactAnchor：

- repo
- pr
- base_sha
- head_sha
- ci_state

Record 的公共 envelope 不应依赖任意 metadata JSON 来表达权限和状态。

metadata 只能用于非权威扩展。

状态字段必须使用强类型 enum，不能使用任意字符串。

## 5. 角色授权边界

角色不是客户端输入的可信事实。

必须区分：

RequestedRole:
  客户端希望使用的视图。

AuthenticatedPrincipal:
  受信任执行边界建立的身份。

AuthorizedRole:
  通过权限检查后允许使用的角色。

三者不能合并为一个 JSON 字段。

存储层接收 AuthenticatedPrincipal 或其内部 capability。

存储层不得接受未经验证的 RequestedRole 作为权限依据。

Implementer 和 IndependentReviewer 必须具有独立的授权上下文。

在 OS 级身份隔离未建立之前，不得宣称能够防御拥有 SQLite 文件直接访问权限的恶意进程。

## 6. 角色编译流程

输入：

- work_item_id
- AuthenticatedPrincipal
- AuthorizedRole
- current ExactAnchor
- query
- CharBudget

处理顺序：

1. 验证 WorkItem ID。
2. 验证 principal。
3. 验证 role capability。
4. 在 SQL 层限制 WorkItem。
5. 在 SQL 层限制 visibility。
6. 验证返回记录的 WorkItem。
7. 验证记录类型和状态。
8. 比较 ExactAnchor。
9. 对不匹配记录标记 historical。
10. 过滤不允许当前角色读取的记录。
11. 按固定排序键排序。
12. 对 mandatory records 执行预算准入。
13. mandatory 不足时返回 BUDGET_INSUFFICIENT。
14. 对 optional records 执行预算准入。
15. 使用现有上下文转义函数渲染。
16. 返回 ContextResult。

不能先把所有私有记录读取到通用 ContextResult，再通过字符串过滤删除。

## 7. 确定性要求

确定性不只要求排序。

还必须固定：

- JSON 规范化方式；
- enum 序列化形式；
- 时间格式；
- Unicode 计数方式；
- record header 格式；
- escaping 规则；
- 同分记录的最终排序键；
- anchor 比较规则；
- omission 计数规则。

禁止在编译输出中使用当前系统时间。

禁止把数据库访问顺序当作稳定顺序。

禁止使用 HashMap 的随机迭代顺序直接生成输出。

## 8. 错误指纹

错误指纹必须与原始日志分开存储。

原始日志用于审计和重新分析。

规范化文本用于跨运行去重。

指纹必须带 normalization version。

升级规范化算法时：

- 旧指纹不得被静默改写；
- 新算法使用新的版本标识；
- 新旧指纹可通过显式迁移关联；
- 不得把两个不同的稳定错误原因合并。

## 9. 单调棘轮

所有权威状态采用只增不减语义。

OpenFinding：

open -> closed

open -> superseded

closed 不允许返回 open。

Invariant：

active -> superseded

Ruling：

只追加，不原地修改。

AntiPattern：

active -> invalidated

active -> superseded

历史记录始终保留。

任何撤销或纠正必须新增记录，并明确引用旧记录。

数据库事务必须保证状态转换和对应证据同时提交。

## 10. 幂等

幂等键由业务调用方提供。

request_id 不承担持久去重职责。

唯一键：

(work_item_id, record_type, idempotency_key)

事务内处理：

1. 查询唯一键。
2. 不存在：插入并返回新 ID。
3. 存在且 canonical payload 相同：返回旧 ID。
4. 存在但 canonical payload 不同：返回 IDEMPOTENCY_CONFLICT。

不能采用：

SELECT -> 释放事务 -> INSERT

这种非原子流程。

必须由 SQLite 唯一约束兜底并处理并发竞争。

## 11. 预算语义

继续使用 CharBudget。

每条记录包含：

- header；
- escaped content；
- separator。

预算计算必须包含完整渲染文本。

mandatory records 不允许被普通截断策略静默排除。

预算不足：

BUDGET_INSUFFICIENT

不得返回看起来完整但实际缺少关键事实的上下文。

optional records：

整条准入或整条丢弃。

entries_omitted 只计预算导致的省略。

## 12. v0.1 数据兼容

旧 memories 表不进行自动类型推断。

旧 metadata 不自动转换成工程事实。

旧 provenance 保持原样。

旧 store/retrieve 不查询 engineering_memories。

旧数据只能作为 legacy evidence。

需要类型化时，调用方必须显式提交新的 typed record，并保留对原始证据的引用。

## 13. 迁移事务

所有新 DDL 必须追加到 initialize_schema 的现有事务。

不得创建独立的、绕过现有 BEGIN IMMEDIATE 的迁移入口。

迁移要求：

- 事务内 schema inspection；
- 幂等 CREATE；
- 幂等索引创建；
- 必要时先检查再 ALTER；
- 任一迁移步骤失败时 ROLLBACK；
- 保留现有两个 ignored rollback tests；
- 增加 typed schema 故障注入测试。

## 14. 实施边界

Step 2 不实现：

- WorkItem 生命周期管理；
- 自主任务调度；
- 自动 PR 合并；
- 自动发布；
- 模型自主授权；
- 跨仓库写操作；
- 自动修改 SO 权威状态。

这些属于后续协调和执行层。

MA 只负责把可验证的工程记忆持久化并按权限编译。

## 15. 验收原则

以下任一情况均判定 Step 2 未完成：

- v0.1 行为发生回归；
- Implementer 可以通过普通 retrieve 读取 Reviewer 私有内容；
- 角色权限来自未经验证的 JSON 字段；
- Finding 可以被发现者自行关闭；
- ExactAnchor 不匹配却仍被当作当前事实；
- 幂等竞争产生重复记录；
- mandatory records 被静默丢弃；
- 同输入生成不同字节输出；
- schema 迁移失败留下部分 DDL；
- 任何既有 CI 门禁被删除或放宽。
