> **Historical / Partially Superseded (2026-12-05):** Portions of this audit (such as `V2_STORAGE_NOT_READY` or legacy `content_hash` dedup findings) reflect an earlier baseline and have since been superseded on `main`. See [`docs/integration/EXTERNAL-INTERFACE-CATALOG.md`](../integration/EXTERNAL-INTERFACE-CATALOG.md) for the verified current interface state.

# 自循环闭环缺口审计

审计基线：origin/main @ 26acf48

## A. 六块闭环判定

### A1. 动力与唤醒

**判定 = 未闭合**

**代码证据**

- `src/loop_driver.rs:parse_event`：能够校验 contract_version、事件标识、payload 类型及 repository/delivery 一致性，但属于纯函数。
- `src/loop_driver.rs:LoopDriver::accept`：仅以内存 `HashSet` 去重，源码明确指出生产实现需要持久化。
- `src/loop_driver.rs:build_decision_request`、`src/loop_driver.rs:check_timeout`、`src/loop_driver.rs:parse_receipt`：分别构造决策请求、检查超时和校验 receipt，均未形成外部调用链。
- `src/loop_closure.rs:run_dry_run`：仍只推进至 `MERGE_GATED`，没有生产调度入口。
- `src/bin/memory-stdio.rs:handle`：提供请求处理入口，但不是 Loop Driver 的事件摄取或唤醒入口。
- `scripts/loop_status.py:_pr_readiness`：增加 PR 合并准备度和 `STUCK_NO_CI` 检测，但仍是只读观测逻辑。

**具体缺失机制**

1. 没有 GitHub webhook、MCP 或其他生产事件摄取入口。
2. 没有生产调用者驱动 `LoopDriver`，没有从事件摄取到决策请求的连续执行链。
3. 没有模型调用及决策结果回传机制。
4. 没有 receipt 的生产传输、持久化和关联机制。
5. 没有周期性唤醒、超时触发和失败恢复机制。
6. `LoopDriver::accept` 的内存去重不能承担跨进程、跨重启的生产去重职责。

**结论**

事件解析、请求构造和局部校验逻辑已经存在，但生产入口、调度者和持久化机制均缺失。当前没有可持续运行的主循环，判定为未闭合。

### A2. 确定性执行面与事实锚点

**判定 = 半闭合**

**代码证据**

- `src/sandbox_broker.rs:evaluate_publish`：对 storage、clock、idempotency、work item、lease、fencing、worker、expiry、state、owner approval、prompt digest、state version、base/head、path allowlist 和 action 等条件进行有序判定。
- `src/sandbox_broker.rs:plan_with_ports`、`src/sandbox_broker.rs:record_approved_plan`：生成惰性执行计划并记录已批准计划，但不执行 Git 或 GitHub 副作用。
- `src/broker_store.rs:BrokerStore`：提供 SQLite 持久化、事务、CAS、outbox 状态机及 fencing 计数器。
- `src/broker_store.rs:unresolved_outbox`：能够查询未解决的 outbox 记录，但没有生产发送者。
- `src/loop_closure.rs:MergeReceipt`：定义包含 merge SHA、tree SHA、时间戳、目标分支、HEAD、分支包含关系和 CI 结果等观测字段的 receipt。文档注释明确指出这些字段是观测值，而不是由 loop 生成的声明。
- `src/loop_closure.rs:observe_merge_receipt`：纯函数校验 merge receipt；在全部条件一致时将 `terminal_state` 置为 `Merged`，并追加 `ArtifactKind::MergeReceiptObserved`。
- `src/loop_closure.rs:merge_gate_authorized`：现在接受 `MergeGated | Merged`。
- `src/loop_closure.rs:run_dry_run`：仍只到 `MERGE_GATED`；`FakeRemote` 未调用，`autonomous_publication` 仍为 `false`。

**具体缺失机制**

1. Broker 能进行授权判定和计划生成，但没有 Git push、PR 更新、merge 等真实执行适配器。
2. SQLite outbox 没有发送者、重试执行器或结果对账执行器。
3. `observe_merge_receipt` 只验证调用方提供的事实，不负责采集事实。
4. `MergeReceipt` 的字段由调用方提供；仓库内没有 GitHub adapter 获取 merge commit、目标分支、CI 状态等事实。
5. `observe_merge_receipt` 在 `src/bin`、`src/*.rs` 和 `scripts/` 中只有定义处，没有生产调用者。
6. `docs/architecture/loop-closure.md` 已声明 merge receipt validation implemented，但 external adapter pending；模块头的未实现清单仍包括 GitHub API access、webhook ingestion、Git push、PR updates、merging 和 Production MCP integration。

**具体缺失机制与终态关系**

`observe_merge_receipt` 使 `Merged` 在逻辑上不再不可达，但只对外部提供的 receipt 执行纯函数校验。它没有让自循环获得采集 merge 事实的能力。因此，`MERGED` 是外部调用方提供完整 receipt 后的可达状态，不是自循环自主完成 merge 后的终态。

**结论**

授权判定、持久化、outbox 状态机、惰性计划和 merge receipt 校验均有代码实现；但执行副作用、outbox 投递及外部事实采集仍缺失。新增 receipt 校验没有补上外部执行链，A2 仍为半闭合，不升级为已闭合。

### A3. 记忆编译器

**判定 = 未闭合**

**代码证据**

- `src/storage/structured.rs:StructuredPrincipal`：定义 role、verified、capability_valid，并提供角色校验。
- `src/storage/structured.rs:StructuredMemory`：包装 `EngineeringMemory`。
- `src/storage/structured.rs:StructuredMemoryStore::new`、`src/storage/structured.rs:StructuredMemoryStore::insert`、`src/storage/structured.rs:StructuredMemoryStore::load_for_role`：提供结构化记忆存储、插入和角色过滤读取能力。
- `src/context/compile.rs:CompileRequest`：定义 work item、role、预算、过滤选项和 base/head 锚点等编译请求字段。
- `src/context/compile.rs:CompileBudget`、`src/context/compile.rs:CompileAnchors`、`src/context/compile.rs:CompileResult`：定义预算、锚点和编译结果。
- `src/context/compile.rs:ContextCompiler::new`、`src/context/compile.rs:ContextCompiler::compile`：构成库内结构化存储到角色化上下文的编译流水线。
- `src/review_context.rs:compile_context`：旧的角色化上下文编译器仍然存在，与 `ContextCompiler::compile` 并存。
- `src/bin/memory-stdio.rs:handle_v2`：v0.2 typed-memory 请求经过校验后，`store` 无条件返回 `V2_STORAGE_NOT_READY`，消息明确指出没有记录被持久化。
- `src/bin/memory-stdio.rs:v2_capability_request`：v0.2 要求 `payload.scope.work_item_id`、`payload.memory.created_by.session_id` 等字段；缺失时 fail-closed。
- `src/bin/memory-stdio.rs:store`、`src/bin/memory-stdio.rs:retrieve`：v0.1 路径仍操作 `MemoryEntry`，不是结构化 `EngineeringMemory` 存储路径。

**具体缺失机制**

1. 结构化存储、角色过滤、预算控制和锚点哈希已经组成库内端到端流水线，但没有生产二进制或脚本构造 `ContextCompiler`。
2. `StructuredMemoryStore`、`ContextCompiler` 和 `load_for_role` 在 `src/bin`、`scripts/` 中没有生产调用者。
3. memory-stdio 的 v0.2 `store` 恒返回 `V2_STORAGE_NOT_READY`，类型化工程记忆无法经协议写入。
4. v0.1 的 `store` / `retrieve` 仍操作 `MemoryEntry`，不能替代结构化记忆写入和角色化编译。
5. `src/review_context.rs:compile_context` 与 `src/context/compile.rs:ContextCompiler::compile` 两套语义重叠的编译器并存，均没有生产调用者。
6. v0.2 的 `session_id` 缺失会被拒绝；v0.1 的 `retrieve` 仍允许省略 `session_id`，因此跨 Session 检索风险仅适用于 v0.1 路径。

**结论**

记忆编译器已从单一算法升级为库内结构化存储、角色过滤、预算和锚点哈希流水线，但没有生产入口；协议侧 v0.2 typed store 又明确 fail-closed。两套编译器均无生产调用者，类型化记忆不能经协议落库或进入生产上下文编译链，判定仍为未闭合。

### A4. 收敛控制论

**判定 = 半闭合**

**代码证据**

- `src/convergence.rs:evaluate`：对单份 schema v1 JSON events 执行纯函数评估。
- `src/convergence.rs:allowed_transition`：定义 FSM 允许的状态迁移闭集。
- `src/convergence.rs:MAX_FIX_ROUNDS`：限制修复轮次；达到上限后要求 escalation artifact，并设置 `ESCALATE_SPLIT`。
- `src/convergence.rs:REPEATED_FINGERPRINT_LIMIT`：定义重复指纹限制，但没有被实际引用。
- `src/convergence.rs:EvaluationState`：评估状态仅存在于单份文档的局部计算中。
- `src/convergence.rs:Verdict::action`：将 `pending_action` 映射为输出文本，不执行对应动作。
- `src/bin/convergence-gate.rs:main`：读取证据、校验路径和 SHA256 后执行评估。
- `src/bin/convergence-intake.rs:main`：从固定的本地快照 JSON 构造事件；证据不完整时生成 fail-closed 产物。
- `src/loop_closure.rs:observe_merge_receipt`：补充 merge receipt 校验和 `Merged` 终态确认，但不负责推进收敛 FSM。

**具体缺失机制**

1. FSM 和收敛规则已经存在，但没有跨轮持久化的生产状态管理者。
2. `pending_action` 只是评估输出，没有对应的生产动作执行器。
3. `REPEATED_FINGERPRINT_LIMIT` 是未引用常量，不能作为有效的重复指纹控制门禁。
4. 重复指纹判断实际依赖恰好相邻两轮同指纹，不能覆盖任意历史重复。
5. `SESSION_ROTATE`、`CHANGE_STRATEGY`、`ESCALATE_SPLIT` 等动作没有生产执行链。
6. merge receipt 仅确认 merge 事实，不补足收敛 FSM 的跨轮状态持久化和动作执行。

**结论**

状态机、判定规则和部分 fail-closed 证据入口已经实现，但评估状态不跨轮持久化，动作只输出文本且没有执行者。判定为半闭合。

### A5. 能力衰减与安全边界

**判定 = 半闭合**

**代码证据**

- `src/capability.rs:authorize_request`：验证 HMAC-SHA256、issuer、audience、`max_spawn_depth`、`current_spawn_depth` 和 expires。
- `src/capability.rs:authorize_request`：对 `session.create`、`verdict.submit`、`merge` 恒拒。
- `src/bin/memory-stdio.rs:handle`：在请求包含 capability 字段时调用能力验证。
- `src/bin/memory-stdio.rs:handle`：是否强制 capability 取决于 CLI 的 `require_capability` 配置，默认保持 legacy-compatible。
- `src/bin/memory-stdio.rs:v2_capability_request`：将 v0.2 请求映射为 capability 请求；必要 scope 和 session 字段缺失时拒绝。
- `src/storage/structured.rs:StructuredPrincipal::validate`：提供结构化记忆访问的角色校验。

**具体缺失机制**

1. capability 验证不是默认强制路径，legacy-compatible 模式仍允许不带 capability 的请求。
2. 仓库内没有 capability 签发代码。
3. `current_spawn_depth` 没有运行时递增追踪，不能证明实际调用深度符合令牌约束。
4. v0.1 路径仍存在不要求 `session_id` 的检索行为。
5. 结构化存储的 `StructuredPrincipal` 提供角色验证，但没有生产调用者将其接入完整请求授权链。
6. v0.2 的 scope/session 缺失拒绝是协议层 fail-closed 行为，但 v0.2 `store` 本身仍未实现，不能视为类型化记忆授权和写入闭环。

**结论**

能力令牌验证和角色矩阵已经存在，但强制执行依赖配置，缺少签发和运行时深度追踪，且新结构化存储授权路径没有生产接入。判定为半闭合。

### A6. WorkItem DAG 与并发合并队列

**判定 = 半闭合（Track 7 实现后；真实 DAG 负载与外部 merge 事件来源仍缺失）**

**代码证据**

- `scripts/workitem_scheduler.py:validate_dag`：执行 DAG 环检测。
- `scripts/workitem_scheduler.py:dependencies_ready`：要求父 WorkItem 状态为 `MERGED`。
- `scripts/workitem_scheduler.py:apply_event`：接受带有严格 `merge_sha` 的 `WORK_ITEM_MERGED` 事件，并将子项标记为 `REBASE_REQUIRED`。
- `scripts/workitem_scheduler.py:verify`：按 §4 比较原 PR 三点文件集与 rebase 后两点文件集，保留新增/缺失差集；同时记录逐 commit diff、`git cherry` 与 `git range-diff`，对未匹配或改写且未进入 base 的原 commit fail closed，并区分 `ALREADY_IN_BASE`、`INTENTIONALLY_DROPPED` 和 `UNEXPECTEDLY_MISSING`。
- `scripts/workitem_scheduler.py:save_state`：执行有界 `CAS_RETRIES = 3` 重读、退避与可安全合并的 revision 冲突恢复；重叠写入或耗尽时精确返回 `EXIT_CONFLICT(7)`，事件消费与 dead-letter 历史不做覆盖式合并。
- `scripts/workitem_scheduler.py:rebase`：默认 dry-run；显式 `--execute` 才在指定工作树执行 `git rebase`，随后调用 `verify` 核对原 PR 变更集。
- `scripts/workitem_scheduler.py:tick`：扫描依赖就绪节点、回收过期租约并汇报 `REBASE_REQUIRED`；`.github/workflows/workitem-scheduler-tick.yml` 提供 cron 与手动入口。
- `.github/workflows/ci.yml`：`test` job 执行 `protection_guard.py --self-test`，目标仓库内使用 `GITHUB_TOKEN` 执行只读保护漂移检查。
- `scheduler/work-items.json`：当前包含 `AID-2026-002`（PR #122，状态 `MERGED`），不是空队列；tick 在此基线上返回无就绪节点。
- `scheduler/state.json`：revision 5；无 lease、一个已消费 `WORK_ITEM_MERGED` 事件、无 dead letter、一个历史 verify report。空队列行为由独立回归测试覆盖。
- `scheduler/EVENTS.md`：明确其 CAS 说明仅描述 state-revision CAS，不描述事件投递重试。

**具体缺失机制**

1. DAG 当前没有任何 WorkItem，无法形成实际依赖关系或调度负载。
2. scheduler state 没有 lease、event 或 report 记录。
3. 已有 cron / workflow 调用 tick，但空 DAG 下不会产生实际执行负载；tick 只扫描与回收租约，不自动 acquire、push 或 merge。
4. 已有受控 rebase 执行器和 verify 防丢失门禁，但仍需真实 PR/merge 事件来源及工作项执行者。
5. `verify` 仍是变更集核验，不代表真实队列已完成合并。
6. CAS 冲突可安全重读合并不冲突的变更；同一键冲突与耗尽仍 fail closed 为 exit 7。
7. 父项状态仍依赖 `WORK_ITEM_MERGED` 事件，外部事件采集与生产投递闭环尚未接入。

**结论**

DAG 校验、租约、CAS 冲突恢复、周期 tick 与受控 rebase/verify 已具备可调用实现；但当前队列为空，且无外部 merge 事件采集、真实执行者及 merge 闭环。因此仅判半闭合，不将空队列或 dry-run 误报为生产执行闭环。

---

## B. 断点表

| 断点 | 触发条件 | 当前后果 | 最小修复点（文件/符号，不写代码） |
|---|---|---|---|
| B1：主循环无生产事件入口 | GitHub、MCP 或其他来源产生新事件 | 事件无法进入 `LoopDriver`，主循环不能被唤醒 | `src/loop_driver.rs:LoopDriver::accept`；外部事件摄取适配器缺失 |
| B2：事件去重仅在内存中 | 进程重启或多实例并发接收同一事件 | 去重状态丢失，无法保证生产级幂等 | `src/loop_driver.rs:LoopDriver::accept` |
| B3：决策请求没有模型调用链 | 事件通过解析和接收 | 只能构造请求，不能获得并提交真实决策结果 | `src/loop_driver.rs:build_decision_request` |
| B4：Broker 只有授权与惰性计划 | 获得批准的发布请求 | 无法执行 Git/GitHub 发布副作用 | `src/sandbox_broker.rs:evaluate_publish`；`src/sandbox_broker.rs:plan_with_ports` |
| B5：outbox 无发送者 | outbox 出现未解决记录 | 记录可查询但不会自动投递、重试或对账 | `src/broker_store.rs:unresolved_outbox`；外部 outbox sender 缺失 |
| B6：merge receipt 无外部适配器 | merge 已发生，需要确认终态 | receipt 只能由外部调用方提供；自循环自身不能采集 merge 事实，无法自主从 `MERGE_GATED` 推进到 `MERGED` | `src/loop_closure.rs:observe_merge_receipt`；外部 GitHub adapter 缺失 |
| B7：v0.2 typed store 恒失败 | 任意 v0.2 `store` 请求 | 请求校验后仍返回 `V2_STORAGE_NOT_READY`，没有记录被持久化 | `src/bin/memory-stdio.rs:handle_v2` |
| B8：结构化记忆流水线无生产入口 | 需要从工程记忆编译角色化上下文 | 库内流水线存在，但生产二进制和脚本均不调用 | `src/context/compile.rs:ContextCompiler::compile`；`src/storage/structured.rs:StructuredMemoryStore` |
| B9：两套编译器并存且均无生产调用者 | 生产流程需要编译上下文 | 旧 `compile_context` 与新 `ContextCompiler::compile` 并存，无法形成唯一生产编译入口 | `src/review_context.rs:compile_context`；`src/context/compile.rs:ContextCompiler::compile` |
| B10：v0.1 检索允许省略 session_id | v0.1 retrieve 请求未提供 session_id | 仍允许 WorkItem 内跨 Session 检索；该断点不适用于 v0.2 的必填 session 约束 | `src/bin/memory-stdio.rs:retrieve`；`src/bin/memory-stdio.rs:v2_capability_request` |
| B11：收敛状态不跨轮持久化 | 新一轮收敛评估开始 | 评估只基于单份事件文档，无法由生产状态管理者连续推进 | `src/convergence.rs:EvaluationState` |
| B12：收敛动作没有执行者 | 评估结果要求 `SESSION_ROTATE`、`CHANGE_STRATEGY` 或 `ESCALATE_SPLIT` | 动作只体现在 verdict 输出中，不会触发真实执行 | `src/convergence.rs:Verdict::action` |
| B13：重复指纹限制常量未生效 | 历史出现重复 failure fingerprint | `REPEATED_FINGERPRINT_LIMIT` 没有被引用，不能形成独立门禁 | `src/convergence.rs:REPEATED_FINGERPRINT_LIMIT` |
| B14：capability 非默认强制 | 请求未提供 capability，且运行在 legacy-compatible 配置 | 请求可能绕过 capability 验证 | `src/bin/memory-stdio.rs:handle` |
| B15：spawn depth 无运行时追踪 | 发生子任务或多层调用 | 令牌字段可被校验，但无法证明运行时深度被正确递增 | `src/capability.rs:authorize_request` |
| B16：DAG 没有实际工作负载 | scheduler 被运行 | `scheduler/work-items.json` 为空，不能形成有效依赖调度 | `scheduler/work-items.json`；`scripts/workitem_scheduler.py:validate_dag` |
| B17：scheduler 无生产调度者 | 有待处理 WorkItem 或 lease | 没有 cron/workflow 等生产调用者推进队列 | `scripts/workitem_scheduler.py:main`；生产调度入口缺失 |
| B18：rebase 只有标记和核验 | 父 WorkItem 已 merge，子 WorkItem 进入 `REBASE_REQUIRED` | 不会自动执行 rebase，也不会自动推进子项状态 | `scripts/workitem_scheduler.py:apply_event`；`scripts/workitem_scheduler.py:verify` |
| B19：CAS 冲突没有重试 | scheduler state revision 与预期不一致 | 单次写入失败并返回 `EXIT_CONFLICT(7)`，没有自动重试或恢复 | `scripts/workitem_scheduler.py:save_state` |
| B20：只读观测不负责修复 | PR、CI、lease 或 rebase 状态出现漂移 | 能发现 `DRIFT`、`UNKNOWN` 或 `STUCK_NO_CI`，但不会执行修复 | `scripts/loop_status.py:Audit.audit`；`scripts/loop_status.py:_pr_readiness` |

---

## C. 下一刀排序

排序原则：优先补齐主循环启动与真实执行链，其次补齐记忆写入和编译入口，再处理收敛、安全和并发调度。每个切点只描述最小闭环目标，不将局部纯函数实现误判为生产闭环。

| 排序 | 切点 | 切完之后的块判定变化 | 验收证据（可执行命令/测试文件） |
|---|---|---|---|
| **C1 — P0：主循环启动阻塞** | 为 `src/loop_driver.rs:LoopDriver::accept` 建立生产事件摄取、持久化去重、决策请求调度和 receipt 回传入口 | A1：未闭合 → 半闭合。只有事件入口、持久化和可验证的决策调用链同时存在，才可升级 | `cargo test --test loop_driver_broker`；新增生产入口集成测试；`git grep` 验证生产二进制确实调用 `LoopDriver::accept` |
| **C2 — P0：工程动作执行阻塞** | 建立 Broker 发布计划到真实 Git/GitHub 操作的受控执行器；接通 outbox sender、结果对账和外部 merge receipt adapter | A2：半闭合 → 已闭合，前提是发布、结果确认、失败对账及 receipt 采集均形成可审计生产链 | `cargo test --test loop_driver_broker`、`cargo test --test broker_persistence`、`cargo test --test loop_closure`；集成测试证明 outbox 实际投递、远端操作及 receipt 事实采集 |
| **C3 — P1：收敛控制阻塞** | 为 `src/convergence.rs:EvaluationState` 建立跨轮持久化和动作执行者；使重复指纹限制进入实际判定 | A4：半闭合 → 已闭合，前提是状态、动作和轮次限制均可跨进程恢复并验证 | `cargo test --test convergence_gate`；新增跨进程状态恢复、重复指纹和 action dispatch 集成测试（新增目标：`cargo test --test <新增目标>`） |
| **C4 — P1：记忆闭环阻塞** | 为 `src/bin/memory-stdio.rs:handle_v2` 实现真实 typed store；统一生产编译入口并接入 `StructuredMemoryStore` 与 `ContextCompiler` | A3：未闭合 → 已闭合，前提是 v0.2 可持久化写入、角色化读取、上下文编译均由生产入口调用 | `cargo test --test stdio_protocol`、`cargo test --test typed_memory`、`cargo test --test review_context`；新增 v0.2 写入—读取—编译端到端测试（新增目标：`cargo test --test <新增目标>`）；`git grep` 验证生产调用点 |
| **C5 — P1：安全边界阻塞** | 将 capability 强制要求收敛为生产默认策略；建立签发、运行时 spawn-depth 追踪，并明确 v0.1 兼容边界 | A5：半闭合 → 已闭合，前提是所有生产入口均受强制授权和深度约束 | `cargo test --test capability_security`；新增无 capability 拒绝、过期拒绝、越权拒绝和 spawn-depth 递增集成测试 |
| **C6 — P2：并发执行阻塞** | 为 scheduler 提供真实 WorkItem 数据源、生产调度者、事件来源、rebase 执行器和 CAS 冲突恢复机制 | A6：未闭合 → 半闭合；待 DAG 负载、队列执行、并发恢复和 merge 依赖推进均可验证后，才可升级 | `python scripts/test_workitem_scheduler.py`；新增非空 DAG、lease 竞争、事件推进、rebase 执行和 CAS 冲突恢复测试；验证生产 workflow/cron 调用入口 |

**优先级说明**

1. C1 和 C2 是主循环从“可校验、可规划”走向“可运行、可执行”的前置条件。
2. C2 中的 merge receipt 校验不能替代 GitHub adapter；只有外部事实采集和生产调用链接通，`MERGED` 才能成为自循环可验证的终态。
3. C4 必须同时解决 typed store 和编译器生产入口。只实现其中一项，仍不能形成记忆写入到角色化上下文的闭环。
4. C5 是安全强制面，不能因 v0.2 的 fail-closed 行为就认为所有生产入口均已强制授权。
5. C6 依赖真实 WorkItem 和调度者。仅恢复 CAS 重试或增加 DAG 测试数据，不构成生产队列闭环。

---

## D. F1–F12 事实对照表

| 事实编号 | 文件:符号 | 声称的能力 | 代码实际执行点 | 判定 |
|---|---|---|---|---|
| F1 | `src/loop_driver.rs:parse_event`；`src/loop_driver.rs:LoopDriver::accept`；`src/loop_driver.rs:build_decision_request`；`src/loop_driver.rs:check_timeout`；`src/loop_driver.rs:parse_receipt` | 事件摄取、去重、决策请求、超时检查和 receipt 校验 | 事件解析及校验为纯函数；去重仅内存；请求构造和 receipt 解析没有生产调用链 | **部分机制已实现，生产主循环未实现** |
| F2 | `src/sandbox_broker.rs:evaluate_publish`；`src/sandbox_broker.rs:plan_with_ports`；`src/sandbox_broker.rs:record_approved_plan` | 发布授权、路径约束、确定性执行计划 | 完成有序授权判定和惰性计划生成；没有 Git/GitHub 副作用执行器 | **授权与计划已实现，真实执行未实现** |
| F3 | `src/broker_store.rs:BrokerStore`；`src/broker_store.rs:unresolved_outbox` | 持久化、CAS、outbox 和 fencing | SQLite 事务和 outbox 状态机已实现；没有 outbox sender | **持久化已实现，投递闭环未实现** |
| F4 | `src/convergence.rs:evaluate`；`src/convergence.rs:allowed_transition`；`src/convergence.rs:EvaluationState`；`src/convergence.rs:REPEATED_FINGERPRINT_LIMIT`；`src/convergence.rs:Verdict::action` | FSM、收敛评估、重复指纹控制和动作决策 | 单文档纯函数评估；状态不跨轮持久化；重复限制常量未引用；action 只输出文本 | **规则部分已实现，跨轮控制与动作执行未实现** |
| F5 | `src/capability.rs:authorize_request`；`src/bin/memory-stdio.rs:handle`；`src/bin/memory-stdio.rs:v2_capability_request` | capability 签名验证、scope/role 限制和 session 隔离 | HMAC 验证和角色矩阵存在；强制验证依赖配置；v0.2 请求补充必填 scope/session 校验 | **验证机制部分已实现，生产强制边界未闭合** |
| F6 | `src/bin/convergence-gate.rs:main`；`src/bin/convergence-intake.rs:main`；`src/bin/ma-rotate.rs:main` | 收敛证据门禁、事件 intake 和 session rotation | 处理本地快照、证据路径、SHA256 和 StatePack；没有网络摄取或生产调度 | **本地工具已实现，自动化生产链未实现** |
| F7 | `scripts/workitem_scheduler.py:validate_dag`；`scripts/workitem_scheduler.py:dependencies_ready`；`scripts/workitem_scheduler.py:apply_event`；`scripts/workitem_scheduler.py:verify`；`scripts/workitem_scheduler.py:save_state` | WorkItem DAG、租约、事件推进、rebase 验证和并发 CAS | DAG/租约/状态及只读核验逻辑存在；WorkItem 和 state 为空；无生产调度者；CAS 冲突立即失败 | **局部调度机制已实现，生产队列未实现** |
| F8 | `scripts/loop_status.py:Audit.audit`；`scripts/loop_status.py:_pr_readiness`；`scripts/loop_status.py:UrllibTransport.get` | PR、CI、lease、circuit、rebase 和合并准备度观测 | 通过 HTTP GET 和本地状态执行只读对账；可识别 `STUCK_NO_CI`，但不执行修复 | **只读观测已实现，自动修复未实现** |
| F9 | `docs/architecture/loop-driver-broker-contract.md:§6.1`；`docs/architecture/loop-driver-broker-contract.md:§6.2`；`docs/architecture/convergence-control.md:§10`；`docs/security/ma-capability-enforcement-v0.md`；`docs/integration/session-ops-contract-v0.2.md:§6`；`docs/integration/session-ops-contract-v0.2.md:§8`；`docs/integration/session-ops-contract-v0.2.md:§13`；`docs/integration/hop-protocol-v0.1.md`；`docs/architecture/self-loop-runbook.md:§1.2` | 协议、权限、上下文隔离、Hop 生命周期和自循环能力声明 | 文档定义了规范和边界，但部分能力明确未实现；Hop 协议关键符号在 `src`、`scripts` 中无对应生产引用；runbook 声称 implemented 的范围超过生产调用链 | **规范与实现存在差距，不作为生产闭环证据** |
| F10 | `src/loop_closure.rs:run_dry_run`；`src/loop_closure.rs:MergeReceipt`；`src/loop_closure.rs:observe_merge_receipt`；`src/loop_closure.rs:merge_gate_authorized` | Loop Closure 生命周期、merge gate 和 merge 终态确认 | dry-run 仍只到 `MERGE_GATED`；新增纯函数可验证外部 receipt 并将状态推进到 `Merged`；没有生产 receipt 采集者或调用者；`FakeRemote` 未调用，`autonomous_publication` 为 `false` | **merge receipt 校验已实现，外部执行和事实采集未实现** |
| F11 | `src/review_context.rs:compile_context`；`src/storage/structured.rs:StructuredMemoryStore`；`src/storage/structured.rs:StructuredPrincipal`；`src/context/compile.rs:ContextCompiler::compile`；`src/bin/memory-stdio.rs:handle_v2`；`src/bin/memory-stdio.rs:retrieve` | 结构化工程记忆、角色化上下文编译、预算和锚点哈希 | 新结构化存储与编译器构成库内流水线但无生产调用者；旧编译器也无生产调用者；v0.2 typed store 恒失败；v0.1 retrieve 仍允许省略 session_id | **库内流水线已实现，协议落库和生产编译入口未实现** |
| F12 | `src/bin/memory-stdio.rs:handle`；`scripts/loop_status.py:UrllibTransport.get` | 外部网络访问、GitHub/MCP 集成 | Rust 侧无 HTTP client；Python 侧唯一网络调用为 GET，只读观测；没有 POST/PUT/PATCH/DELETE 或远端 mutation 执行 | **生产外部执行适配器未实现** |

**最终判定**

| 闭环块 | 判定 |
|---|---|
| A1 动力与唤醒 | **未闭合** |
| A2 确定性执行面与事实锚点 | **半闭合** |
| A3 记忆编译器 | **未闭合** |
| A4 收敛控制论 | **半闭合** |
| A5 能力衰减与安全边界 | **半闭合** |
| A6 WorkItem DAG 与并发合并队列 | **半闭合** |

**自循环闭环尚未闭合。**

关键变化已纳入基线：`observe_merge_receipt` 使 `Merged` 具备纯函数验证路径，但缺少 receipt 外部采集和生产调用者，因此 A2 不升级；结构化记忆和新编译器形成库内流水线，但 v0.2 store 恒失败且无生产调用者，因此 A3 仍未闭合。
