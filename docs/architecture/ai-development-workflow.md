# AI Development Workflow

> 首版：2026-11-20 · 本文档描述 AI 辅助研发闭环的架构、角色边界和证据链路。
> 本文档位置不代表治理权转移——AiMemoryBrainArchitecture 仍是治理权威。

## 1. 总览

```
需求(Issue) → 治理核验 → 任务拆解 → 执行 AI 实施 → 代码/测试
→ GitHub PR → 独立审查 → Owner 验收 → Issue 回写 → 后续规划
```

五个载体各司其职：

| 载体 | 职责 | 边界 |
|---|---|---|
| **AiMemoryBrainArchitecture** | 治理与授权权威 | 定义权限、生命周期、责任矩阵 |
| **chatgpt-session-ops** | 会话生命周期与执行协调 | 投递、收割、续接、恢复；SO MCP 是唯一 MCP-facing control plane；不替代 Owner 裁决 |
| **ai-memory-adapter** | 独立记忆组件 | 通过本地进程契约由 SO 消费；无生产 Store caller 证据；不构成 SO MCP server |
| **GitHub (Issue/PR/Commit/Review)** | 工程任务与证据载体 | 可追溯、可审计、精确 SHA 绑定 |
| **ChatGPT 会话** | 研发执行与分析 | 承担实施/审查/Owner 角色（见 §3） |

**本轮核验基线（2026-12-01）：**
- `oahcom/ai-memory-adapter` `origin/main`: `c704eb91fdb1b75f035f3a9b7fd654686c557c10`
- `oahcom/chatgpt-session-ops` HEAD: `ea303ce47921d55274d51631dd561999582cb756`
- 治理权威：`oahcom/AiMemoryBrainArchitecture`，生态治理 Issue #458；Adapter Issue #22 为同步跟踪项。
- 本文档是证据状态说明，不是治理授权文件。治理、实施、部署和试点授权仍须由治理权威按其流程明确作出。

### 1.1 工程对象与引用关系

以下四个概念不得混用：

| 概念 | 定义 | 权威边界 |
|---|---|---|
| **GitHub Issue** | 需求、验收条件、状态和讨论的系统记录 | GitHub 是需求与状态的 system of record |
| **Session Ops WorkItem** | 跨执行实例的执行连续性聚合 | 当前仅有 `work_item_id`、`status`、`created_at`、`updated_at`；不等同于 GitHub Issue |
| **Session** | 一次具体执行实例 | 记录某次执行的输入、输出及其关联证据；不等同于 WorkItem |
| **Work Unit** | 面向执行者的自包含交接包 | 描述本次任务的范围、基线、授权、验收和回执；不是持久化 WorkItem 或 Issue |

**WorkItem 主 Issue 引用建议（设计提案，尚非已实现能力）：**
- 每个 WorkItem 应有一个规范主 GitHub Issue 引用：`repository_full_name`、`issue_number`、`issue_url`。
- 相关 PR、Commit、Review 和 CI 结果作为关联证据，不取代主 Issue 引用。
- Session Ops #171 是该关联设计的跟踪项；目前属于设计跟踪，不代表结构化引用已经实现。
- 不得在记忆中复制、维护或覆盖 GitHub Issue 的标题、状态或其他权威状态。需要当前状态时读取 GitHub。

## 2. ChatGPT 研发执行会话

执行 AI 通过 ChatGPT 会话承担具体代码核验、修改、测试和文档任务。

**工作单元（Work Unit）格式：**
- GitHub Issue/PR 链接
- 当前仓库和分支、目标 Commit
- 任务范围、允许/禁止修改的文件
- 前置授权状态
- 验收条件、必须返回的证据

**结构化返回：** 执行身份 → 基线 → 修改 → 验证 → GitHub 证据 → 最终状态
（COMPLETE / BLOCKED / NEEDS_REVIEW / NEEDS_OWNER_DECISION / FAILED）

**会话管理：**
- `--new` 创建新会话投递工作单元
- `<conv_id> <prompt>` 续接已有会话
- `--tail <conv_id>` 收割末条回复
- 失败重试：413 → 精简包 + 新会话；thinking 失控 → 纯文本模式

**传输与授权边界：**
- 本文档描述的合规 Agent 工作流，不等同于历史 ChatGPT 账号/会话传输自动化能力。
- 账号轮转、匿名 Session fallback/recovery，以及 ChatGPT transport、authentication、challenge 内部机制，均属于排除项。
- 上述排除项不得作为 MCP 能力、合规工作流能力或试点验收能力进行宣传或调用。
- 如未来确需使用，必须另行取得明确授权并独立评估；本文件不授予该授权。

## 3. 角色分工与授权

| 角色 | 承担者 | 职责 | 失败策略 |
|---|---|---|---|
| **Session Ops Owner** | ChatGPT 会话 | 授权裁决、验收、合并批准 | NEEDS_REVISION / REJECT |
| **实施者** | ChatGPT 会话 | 代码修改、测试编写 | BLOCKED 范围外改动 |
| **独立 Reviewer** | 独立 ChatGPT 会话 | 读 diff、对照范围、审查结论 | REQUEST_CHANGES / NEEDS_MORE_EVIDENCE |
| **协调 AI** | WorkBuddy | 拆解任务、投递/收割、GitHub 回写、证据核验 | 核验失败不接受文字汇报 |

**关键约束：**
- 实施者不能自兼独立 Reviewer
- 所有裁决绑定精确 Commit SHA
- Issue #2 的规划建议不构成实施授权
- 跨仓库/跨工作项授权不可继承
- 一个经授权的 principal/session 可以承担多个彼此不同的 Owner 职责；职责合并本身不扩大权限，也不豁免各项职责的独立证据与授权要求。
- Reviewer 必须与被审查的实施者保持独立；Owner 职责合并不得合并或绕过独立 Reviewer。
- Owner authorization 是明确的授权/验收记录，不得从实施者身份、测试通过、PR 合并或协调 AI 的文字报告推定。

## 4. GitHub 证据闭环

```
Issue（需求+状态，GitHub system of record）
  ├── PR（实施差异，关联 Issue）
  │     ├── Commit SHA（精确代码版本）
  │     ├── 测试结果（可追溯到 Commit）
  │     ├── Review（绑定实际审查的 SHA）
  │     └── Acceptance（Owner 裁决记录）
  └── Comment（阻塞原因、解除条件、后续建议）
```

证据链必须区分以下独立关系，不得将其合并描述为已经实现的端到端可追溯性：

1. **Prompt provenance：** 原始任务输入、版本或内容摘要，以及来源；当前测量尚未证明全部 Prompt 均可追溯到 Commit。
2. **WorkItem/session linkage：** WorkItem、Session 和 Work Unit 的关联；它证明执行连续性，不单独证明 Prompt 来源或代码因果关系。
3. **Commit/test/CI：** 精确 Commit SHA 与测试、CI 运行结果的关联；结果必须可定位到实际验证的版本。
4. **Independent review：** Reviewer 身份/会话与实际审查 SHA、逐项结论的关联；不得由实施者自我审查替代。
5. **Owner authorization：** 明确的授权、验收或拒绝记录及其适用范围；不得由前述任一证据自动推定。

**规则：**
- 需求留在原 Issue；实施用窄范围 PR
- PR 描述关联 Issue；测试结果可追溯
- Review 绑定实际审查版本；PR 更新后确认审查是否仍适用
- 不因 PR 创建关闭需求；不因提交认定验收；不因测试通过认定生产可用
- 目前没有证据支持将上述五段描述为已经测得的完整端到端 traceability。

**Rebase / squash 变更清单核对：**

rebase 和 squash 后，必须核对原 PR 变更是否完整保留。无冲突不代表已纳入目标分支。

- rebase 完成后，对比原 PR head 与 rebase 后 head 的变更文件清单。分别列出原 PR 相对原目标分支的文件集，以及 rebase 后相对新目标分支的文件集，并检查双方差集：

  ```bash
  git diff --name-only "$ORIGINAL_BASE...$ORIGINAL_PR_HEAD" | LC_ALL=C sort -u
  git diff --name-only "$TARGET_BASE..$REBASED_HEAD" | LC_ALL=C sort -u

  # 原 PR 有、rebase 后没有
  comm -23 \
    <(git diff --name-only "$ORIGINAL_BASE...$ORIGINAL_PR_HEAD" | LC_ALL=C sort -u) \
    <(git diff --name-only "$TARGET_BASE..$REBASED_HEAD" | LC_ALL=C sort -u)

  # rebase 后新增、原 PR 没有
  comm -13 \
    <(git diff --name-only "$ORIGINAL_BASE...$ORIGINAL_PR_HEAD" | LC_ALL=C sort -u) \
    <(git diff --name-only "$TARGET_BASE..$REBASED_HEAD" | LC_ALL=C sort -u)
  ```

- 对原 PR 的每个 commit，逐一核对其变更是否已由目标分支包含，或由 rebase 后的提交等价保留。列出原 PR commit，并使用 `git cherry` 和 `git range-diff` 辅助比对：

  ```bash
  git log --reverse --format='%H' "$ORIGINAL_BASE..$ORIGINAL_PR_HEAD"
  git cherry -v "$TARGET_BASE" "$ORIGINAL_PR_HEAD"
  git range-diff \
    "$ORIGINAL_BASE..$ORIGINAL_PR_HEAD" \
    "$TARGET_BASE..$REBASED_HEAD"
  ```

  对每个原始 commit 检查其实际 diff 和对应保留结果。工具标记或 patch-id 相同只能作为比对线索，不能替代对变更内容和行为的核验。

- 对纯 CI、文档、配置等与产品代码无冲突的提交，单独记录是否保留及其依据。不能以「无冲突」推定「已纳入」，也不能因产品代码变更已 rebase 就推定这些独立文件变更一并保留。

- squash 前，对比最终 diff 文件清单与预期变更清单：

  ```bash
  git diff --name-status "$TARGET_BASE..$SQUASH_HEAD"
  git diff --name-only "$TARGET_BASE..$SQUASH_HEAD" -- .github/workflows/ci.yml
  ```

  第二条命令用于检查指定文件是否出现在最终 diff 中；无输出表示该文件没有相对目标分支形成最终差异。对原 PR 中存在、但未出现在最终 diff 的文件，必须检查目标分支与 squash head 中的实际文件内容，并明确归类为：变更已存在于 base、经确认有意舍弃，或意外丢失。不得仅凭文件路径相同或文件清单相同认定语义等价。

- 将原 PR 文件集、rebase 后文件集、差集、逐 commit 核对结果、最终 squash diff 清单及未保留文件的归类写入合并证据记录。差集中的每个文件必须逐项给出处置结果：保留、已存在于 base、经确认有意舍弃，或意外丢失，并附对应 diff 或内容核验依据。核对证据不完整时，状态保持阻塞，不得进入合并裁决。

本规则来自 `eb43519` 的实际遗漏：该提交只修改 `.github/workflows/ci.yml`，包含三个需要 `--ignored --test-threads=1` 串行执行的 SQLite 回滚测试 CI 覆盖。它是 PR 分支祖先，但不是 main 的祖先。rebase 到 `02e40d2` 时，该文件与 main 无冲突，却没有被带入 rebase 后的变更；squash `1e55508` 沿用了丢失后的文件树，后续 `83610a9` 也未恢复该覆盖。squash 消息列出的 12 个文件中没有 `.github/workflows/ci.yml`，这一证据当时已经存在，却未被核对。该缺陷最终由 `c7f7d57` 修复。

这项检查是防止静默丢弃的流程门禁，不要求改变产品代码。文件清单用于发现遗漏，不构成语义等价证明。

## 5. 跨会话任务交接

工作单元设计为**自包含**：接收方不依赖当前对话上下文。

交接内容：事实基线（GitHub 实测数据）、授权状态、精确范围、验收条件、返回格式。

跨会话记忆：workspace memory（日志+MEMORY.md）+ GitHub Issue/PR 证据 + conversation_search。

## 6. 失败处理与恢复

| 故障 | 检测 | 处置 |
|---|---|---|
| 413 conversation_too_large | 流大小 + 413 状态码 | 精简 prompt（≤2KB）+ 新会话 |
| thinking 模型失控生成 | respLen 异常（>10MB） | 纯文本模式（不带 `--thinking`） |
| 代理不可用 | `--proxy-check` / curl 探测 | 切换可用端口（7890/7001/7000） |
| requirements token 失败 | st=0 | 定性网络/代理，不盲等 |
| 锁获取失败 | TimeoutError / OSError | fail-closed（P1-01），调用方决定重试 |
| 执行 AI 回报不可信 | GitHub 实测 | 核验 Commit/PR/测试，不接受纯文字 |

## 7. 能力状态

状态定义：
- **SUPPORTED：** 有可核验的实现及适用范围内的直接证据。
- **PARTIAL：** 有部分实现或测量证据，但验收条件未全部满足。
- **MISSING：** 已知缺失，或测量明确显示未达到要求。
- **NOT_VERIFIED：** 现有证据不足以确认能力或结果；不得表述为已实现。
- **NOT_APPLICABLE / OUT_OF_SCOPE：** 不属于本架构的职责或批准范围。

| 能力 / 要求 | 状态 | 可观察证据与边界 |
|---|---|---|
| P1-01 文件锁 fail-closed | **NOT_VERIFIED** | 历史记录：`oahcom/chatgpt-session-ops` 的 Commit `f6a04347d24ec92b73fbfbc2dc9d0b2d4be76069` 曾报告 104/104 测试通过；这是 Session Ops 仓库的历史测试结果，不是当前基线验证。对本轮 `oahcom/chatgpt-session-ops` HEAD `ea303ce47921d55274d51631dd561999582cb756`，该能力尚无本轮独立复测证据；亦无生产环境验证证据。不得将历史测试结果表述为当前基线或生产状态已验证。 |
| ChatGPT 会话投递/收割 | **PARTIAL** | `--new`、续接、`--tail` 属于已记录的会话操作能力；账号轮转属于排除的旧传输能力，不计入合规 Agent 工作流。当前部署和端到端验收未由此证明。 |
| GitHub 证据闭环 | **PARTIAL** | Issue、PR、Commit、Review 和验收具有可关联的证据载体；REQ-04 AC6 Prompt→Commit 测量为 0/133 TRACEABLE，不能宣称完整闭环。 |
| REQ-04 #265 AC6：Prompt→Commit traceability | **PARTIAL** | 按 REQ-04 #265 的需求级状态记录为 PARTIAL；最新测量为 0/133 TRACEABLE，表示当前测量样本中没有任何 Prompt 达到端到端 Prompt→Commit 可追溯标准。因此该端到端能力目前尚未实现/证实，PARTIAL 是需求跟踪分类，不表示已有样本达到 TRACEABLE。 |
| REQ-04 #265 AC8：attention/context-switch cost | **MISSING** | 现有测量记录为 ABSENT；尚无可观察的验收证据。 |
| 独立 Reviewer 分离 | **SUPPORTED** | 工作流定义独立 Reviewer 会话及 SHA 绑定；REQ-12 #345 记录了 Reviewer session separation。SUPPORTED 仅指该分离机制有证据，不表示全部 REQ-12 验收已满足。 |
| REQ-12 #345 总体验收 | **PARTIAL** | 记录为 1 SATISFIED、10 PARTIALLY-SATISFIED、1 NOT-DEMONSTRATED；prompt-pair provenance 尚未验证。 |
| Owner 授权裁决 | **PARTIAL** | 已定义 Owner 职责、授权边界和结构化裁决要求；当前证据不证明每个执行实例均具有完整授权记录。 |
| 多 Owner 职责合并 | **SUPPORTED** | 2026-11-28 治理澄清允许同一已授权 principal/session 承担多个不同 Owner duties，不扩大权限；独立 Reviewer 分离仍是强制要求。 |
| Session 续接 | **PARTIAL** | `conv_id` 续接是已描述的操作能力；不据此推定匿名 fallback/recovery 属于获批工作流。 |
| 匿名 Session fallback/recovery | **NOT_APPLICABLE / OUT_OF_SCOPE** | 排除于合规 MCP 与 Agent 工作流；除非另行明确授权，不得用于试点能力声明。 |
| 账号轮转及 ChatGPT transport/auth/challenge internals | **NOT_APPLICABLE / OUT_OF_SCOPE** | 属于旧传输实现，不是获批 MCP 能力或本工作流的验收范围。 |
| Adapter MCP server | **NOT_APPLICABLE / OUT_OF_SCOPE** | Adapter 是独立项目，SO 是其唯一消费者并通过本地进程契约集成；SO MCP 是唯一 MCP-facing control plane。 |
| Adapter 生产 Store caller | **MISSING** | Session Ops 当前没有生产 Store caller 的证据；不得宣称 Adapter 已投入生产记忆写入。 |
| Session A/B 真实试点 | **NOT_VERIFIED** | 没有获批的真实 Session A/B pilot 证据；不得把测试或文档方案表述为试点。 |
| WorkItem→GitHub Issue 结构化引用 | **MISSING** | Session Ops #171 仍为 design-only；规范主 Issue 引用尚未由此证明已实现。 |
| 跨仓库记忆共享 | **NOT_VERIFIED** | Adapter 的实验性能力不等于跨仓库生产共享；没有生产验证证据。 |
| 工作流架构文档 | **SUPPORTED** | 本文档记录角色、证据关系和状态分类；文档存在不代表其中所有能力均已实现。 |
| P1-02 中文检索优化 | **NOT_VERIFIED** | 缺少当前基线下的验收证据；如需推进，须另有 Owner 决策。 |
| P1-03 时间偏置基准 | **NOT_VERIFIED** | 缺少当前基线下的验收证据；如需推进，须另有 Owner 决策。 |
| 生产部署 | **NOT_VERIFIED** | 没有足以证明目标生产环境已部署并通过生产验收的证据；测试通过不等于生产可用。 |

**治理同步与授权边界：**
- 本节状态应与 `AiMemoryBrainArchitecture` #458 的生态治理记录及 Adapter #22 保持同步；如发生冲突，以治理权威的正式裁决为准。
- #458 的治理地位不因本文件或 Adapter 文档变更而转移。
- 本次文档修订不构成实现授权、生产部署授权、Store 写入授权、真实 Session A/B 试点授权或 MCP 职责扩张。
- 任何从 PARTIAL、MISSING、NOT_VERIFIED 转为 SUPPORTED 的变更，必须附带对应验收条件、精确基线和可复核证据。

## 8. 变更记录

| 日期 | 变更 | Commit |
|---|---|---|
| 2026-11-20 | 首版文档创建 | — |
| 2026-11-20 | 增加 rebase / squash 变更清单核对门禁 | — |
| 2026-12-01 | 对齐治理基线、对象定义、证据链和能力状态；明确旧传输排除项及授权边界 | Adapter `c704eb91` / Session Ops `ea303ce4` |

## 9. MA-R1：Research Evidence Readiness Gate（规范性）

MA-R1 在既有递归工程循环中增加证据就绪门禁，不建立第二套生命周期授权或角色分派机制。SO-MCP 仍是唯一工程生命周期与 publication authority；研究完成、CI 通过或 Reviewer 的研究证据均不能替代 SO-MCP 授权。

### 9.1 `ShouldResearch?` 分类

风险维度均为 0–5：difficulty（D）、uncertainty（U）、authority impact（A）、cross-repository impact（X）、security/data-integrity risk（S）、concurrency/state-machine complexity（C）。评分为 `R = 4D + 4U + 5A + 3X + 5S + 3C`。`0–19` 为 `SKIP_RESEARCH`，`20–44` 为 `LIGHT_RESEARCH`，`45–120` 为 `DEEP_RESEARCH`。

Frozen Contract、跨仓库、authority/lifecycle/publication、schema/persistence、security/provenance/declassification、并发/replay/dedup/state-machine、规范语义冲突以及无法可靠分类的困难或不确定性，均强制升级为 `DEEP_RESEARCH`。风险元数据缺失也按 `DEEP_RESEARCH` 处理。`SKIP_RESEARCH` 必须逐项证明机械性、单模块、无 schema/authority/cross-repository/concurrency/semantic-contract 影响，符号/调用方/契约均已核验且无未解决假设。

### 9.2 EvidenceDossier / ResearchBrief

研究材料按 research ID、WorkItem、仓库、baseline commit 和 scope digest 绑定。Dossier 记录符号定义与调用方、文件及行范围、数据库不变量、跨仓库与 Frozen Contract 兼容矩阵、失败模式、语义冲突、带权衡的备选项及带独立 source reference 的可证伪验收标准。数据库、跨仓库或 Frozen Contract 不适用时，必须显式记录带理由的 `NotApplicable`，不得静默省略。

证据等级 `VERIFIED`、`INFERRED`、`UNVERIFIED`、`CONFLICTED` 不得相互提升。Deep research 的 mandatory evidence 必须 verified；缺少兼容矩阵、验收标准、符号图、当前 baseline、正确 WorkItem，或存在未解决 authority/semantic conflict 时，ResearchBrief 必须保持 `BLOCKED`。Light research 必须记录范围、verified symbols、结论及 residual unknowns。预算耗尽或超时永远不能产生 `READY`，即使其他材料表面完整也必须保持 `BLOCKED`。

### 9.3 执行顺序与拒绝语义

Webhook event payload 携带 `repository_full_name`、`changed_paths` 和 `research_gate`。`loop-dispatcher` 先读取权威 WorkItem snapshot，再验证 research gate；验证失败时将事件标记为 `REJECTED` 并增加 rejected 计数，不创建 DecisionRequest。显式 `--role` 与 `--role auto` 完全遵循同一门禁。

`loop-driver` 在规划后续动作、claim delivery ledger 或调用 delivery command 之前，读取同一权威 snapshot 并验证 gate。直接 prompt-file、替代 delivery command、dry-run、retry 和 recovery 路径均不能绕过门禁。Dry-run 只允许读取已存在数据库，不执行 ledger 写入或 delivery side effect，并输出 readiness 结果。

Loop closure 只有在研究完成符合分类、无 mandatory blocker 时才能继续。缺少 research 的旧闭合入口 fail closed。Research readiness 不改变 `AuthorityGrantRequired`、broker rejection 或 merge receipt 语义。

### 9.4 Independent Reviewer

Research dossier/brief 通过现有 schema-v3 `DeterministicCheck` channel 以 `ResearchArtifact` 提供给 Reviewer，且 `trusted_executor=false`。该记录是 Implementer 的待核验声明，不是独立执行证据。上下文编译绑定 WorkItem、repository、base/head 和 context hash；Verdict validator 独立拒绝缺失、过期、BLOCKED、冲突的 deep artifact，并要求 deep acceptance criteria 具有非 research 来源的独立证据引用。Reviewer isolation、session attestation、head binding、`Untrusted` 拒绝及 schema-v3 不变量保持不变。

MA-R1 不改变 public stdio：v0.1 仍仅 `store`/`retrieve`；v0.2 仍仅 `store`/`retrieve`/`compile_context`/`get_store_status`，不改变 #169 引入的 `cross_session` capability 要求（必须具备签名的 `memory.retrieve_cross_session`）；v0.1/v0.2 操作集与校验路径未被 MA-R1 修改。
