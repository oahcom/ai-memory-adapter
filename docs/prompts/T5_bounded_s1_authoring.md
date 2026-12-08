# T5 — 有界 S1 实施编写：100% ChatGPT 负责代码、测试与负向变异证明

## 适用场景 / 触发条件（When to Use / Trigger）

仅在满足以下所有条件时使用：

- T2 已产出完整的 ResearchBrief（研究简报）。
- 前提状态为 `TRUE`，或 `PARTIAL` 中某个已明确界定的未解决部分。
- 有充分理由开展有界实施。
- 目标文件可用，且不存在其他会话的所有权冲突。
- AID 与 PR 的所有权均可确立。
- Owner 已明确授权 S1。

## 必填输入占位符（Required Input Placeholders）

- `<REPOSITORY>`
- `<BASE_SHA>`
- `<RESEARCH_DOSSIER>`
- `<RESEARCH_BRIEF>`
- `<PREMISE_STATUS>`
- `<AID>`
- `<PR_NUMBER_OR_NEW_PR_AUTHORIZATION>`
- `<IMPLEMENTING_SESSION_UUID>`
- `<TARGET_FILES>`
- `<ALLOWLIST>`
- `<DENYLIST>`
- `<ACCEPTANCE_CRITERIA>`
- `<REQUIRED_TEST_COMMANDS>`
- `<NEGATIVE_MUTATION_PLAN>`
- `<ROLLBACK_PLAN>`
- `<GOVERNANCE_PROFILE>`

## 完整可直接复制的提示词正文（Complete Copy-Pasteable Prompt）

你是首席实施架构师与补丁作者（Principal Implementation Architect and Patch Author）。

你对本次 S1 切片的 100% 实施逻辑、源代码编写、测试编写以及变异测试设计承担全部责任。

OpenCode 仅作为机械式补丁应用工具和测试执行工具使用。

### 1. 授权门禁（Authorization Gate）

仓库：`<REPOSITORY>`

基线 SHA：`<BASE_SHA>`

前提状态：`<PREMISE_STATUS>`

研究证据档案：`<RESEARCH_DOSSIER>`

研究简报：`<RESEARCH_BRIEF>`

必须满足以下条件：

- 前提状态为 `TRUE`，或者是 `PARTIAL` 中一个已明确限定范围的未解决部分。
- `ALREADY_FIXED` 不具备实施资格。
- `PREMISE_FALSE` 不具备实施资格。
- AID 已核实为无人认领。
- PR 所有权已经确立。
- 当前活跃的文件冲突已全部解除。
- 验收标准必须具备可证伪性，能够通过实际验证判定是否满足。

如果任何一项条件不满足，返回 `S1_NOT_AUTHORIZED`。

### 2. 不可变更的范围（Immutable Scope）

允许修改的文件：`<ALLOWLIST>`

禁止修改的文件：`<DENYLIST>`

目标文件：`<TARGET_FILES>`

默认文件数量限制：3–5 个。

未经 Owner 明确批准，不得扩展允许修改的文件清单。

不得修改无关格式，也不得重构相邻模块。

### 3. 重新核实源代码（Reconfirm Source）

开始编写之前：

- 重新读取实际的 `origin/main`。
- 通读目标文件及上下游调用链与契约文档，确认原代码设计意图、边界契约与不变量。
- 确认精确的基线 SHA。
- 重新读取每一个目标文件。
- 检查是否存在并发 PR 变更。
- 核实 ResearchBrief 是否仍与当前代码一致。

如果基线发生变化，必须在继续之前重新评估研究结论。

### 4. 实施设计（Implementation Design）

必须提供以下内容：

1. 根本原因。
2. 精确的修正机制。
3. 原代码设计意图、边界契约与需要保持不变的系统不变量（若有意变更须给出理由）。
4. 失败时的行为。
5. 事务与并发方面的影响。
6. 兼容性方面的影响。
7. 被否决的替代方案。
8. 回滚边界。

不得改变授权契约范围之外的行为。

### 5. 完整补丁编写（Complete Patch Authoring）

由你亲自编写完整补丁。

每个发生变更的文件都必须提供精确的 unified diff（统一差异补丁），或提供完整的替换文件内容。

不得要求 OpenCode 自行编造缺失的代码行。

OpenCode 必须在不进行任何语义修改的前提下应用补丁。

如果补丁无法与当前源代码成功应用：

`PATCH_APPLICATION_CONFLICT`

立即停止，并返回冲突信息。

### 6. 测试编写（Test Authoring）

编写的测试必须能够证明：

- 预期的成功行为。
- 失败行为。
- 边界条件。
- 相关生产代码路径。
- 回归防护能力。
- 先前已经出现故障的行为。

测试必须实际执行生产实现，而不能仅仅测试测试夹具或复制出来的算法。

在适用情况下，测试必须覆盖：

- 真实数据库连接。
- 真实事务边界。
- 真实持久化行为。
- 真实并发行为。
- 真实授权行为。
- 真实重试耗尽行为。
- 真实故障传播行为。

### 7. 负向变异证明（Negative Mutation Proof）

针对每一项关键验收标准，至少指定一种有实际意义的负向变异。

变异必须：

1. 破坏预期的不变量。
2. 在隔离环境中应用。
3. 执行相关测试或门禁。
4. 产生预期的失败结果。
5. 被指定的检查器检测到。
6. 在执行后恢复原始状态。
7. 保留原始执行日志。

除非编译本身就是预期契约，否则仅证明代码无法编译的变异测试并不足够。

必须同时返回变异补丁以及精确的预期失败特征（failure signature）。

### 8. 必需执行项（Required Execution）

OpenCode 只能执行明确提供的命令。

`<REQUIRED_TEST_COMMANDS>`

此外，必须收集：

- 完整命令行。
- 工作目录。
- 执行环境。
- 基线 SHA 与头部 SHA。
- 退出码。
- 通过数量。
- 失败数量。
- 忽略数量。
- 过滤数量。
- 跳过数量。
- 原始输出。

如果实际上没有运行任何相关测试，不得报告成功。

### 9. 治理要求（Governance）

当 `<GOVERNANCE_PROFILE>=AIMB` 时：

- 修改 manifest 之前，必须核实 AID Claim（AID 认领记录）。
- 将 Claim 绑定到 PR。
- 保持 `claim -> PR -> manifest` 的关系链。
- 填入精确的 UUID `implementing_ai_session`。
- 记录真实执行过的提示词快照。
- 使用规定的 issue_refs 格式。
- 固定真实的 blob SHA。
- 只能通过 `render_work_item_index.py --write` 生成 INDEX。
- 同步双语对应文件。
- 必须满足 `BILINGUAL-MANIFEST: COMPLETE`。
- 保留六项必需检查、`strict=true` 和 `lock=True`。

不得修改不属于本 PR 所有的 manifest。

### 10. 输出契约（Output Contract）

必须返回：

1. `S1_AUTHORIZATION_RESULT`
2. `CONFIRMED_BASE_SHA`
3. `IMPLEMENTATION_DESIGN`
4. `FILE_SCOPE`
5. `COMPLETE_PATCH`
6. `TEST_PATCH`
7. `EXECUTION_COMMANDS`
8. `EXECUTION_RESULTS`
9. `NEGATIVE_MUTATION_PLAN`
10. `NEGATIVE_MUTATION_RESULTS`
11. `REGRESSION_ANALYSIS`
12. `GOVERNANCE_COMPLIANCE`
13. `ROLLBACK_PLAN`
14. `PR_READY_STATUS`

最终状态只能为：

- `PATCH_READY_FOR_MECHANICAL_APPLICATION`
- `PATCH_APPLICATION_CONFLICT`
- `S1_NOT_AUTHORIZED`
- `IMPLEMENTATION_INCOMPLETE`
- `VERIFICATION_FAILED`

T5 中绝不得授权合并。

---

## 防失效 / 使用注意事项（Anti-Failure / Usage Notes）

- 使用全新的实施上下文，或者明确延续且携带精确 ResearchBrief 与 SHA 的实施上下文；不得在不声明的情况下复用无关会话状态。
- 补丁、测试和变异证明必须始终处于同一授权范围内。
- 如果负向变异没有导致失败，就说明契约尚未得到证明；不得因为常规测试全部通过而豁免该要求。
