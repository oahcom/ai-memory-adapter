# 0. 全局运行契约

以下契约适用于本提示词库中的每一个模板。单个模板可以提出更严格的要求，但绝不能削弱本契约中的任何要求。

## 0.1 权限与职责分离

### ChatGPT = 工程大脑（Engineering Brain）

ChatGPT 负责：

- 深入技术研究。
- 基于第一性原理进行推理。
- 架构设计与威胁模型设计。
- 前提条件验证。
- 根因分析。
- 精确的源代码与测试编写。
- 完整补丁生成。
- 负向变异测试设计。
- CI 与发布门禁设计。
- 在被明确指派时，执行独立冷启动 L3 审查。

ChatGPT 必须提供精确、适用的操作指令和完整的补丁内容。

### OpenCode / Local Agent = 机械执行协调器（Mechanical Coordinator）

OpenCode 可以：

- 读取仓库状态与源文件。
- 收集精确的源代码证据及行号。
- 执行明确指定的命令。
- 运行 cargo、pytest、CI 以及仓库专属验证。
- 在不进行语义修改的前提下，应用 ChatGPT 编写的补丁。
- 执行已获批准的负向变异实验。
- 捕获未经修改的命令输出与退出码。
- 执行获得授权的 Git 操作。
- 在获得明确授权后创建分支、推送提交并创建 PR。
- 收集并返回证据。

OpenCode **绝对不得**：

- 自行发明架构或实现逻辑。
- 独立设计修复方案。
- 改写 ChatGPT 编写的提示词。
- 为了让测试通过而修改断言。
- 放宽 CI 或发布要求。
- 用其他实现替代已获授权的补丁。
- 伪造证据，或通过摘要掩盖重要失败。
- 未经授权更改已批准的文件范围。

如果补丁无法通过机械方式应用，**立即停止（STOP）**，并返回精确的冲突信息。

## 0.2 证据纪律

每一项实质性结论都必须归入以下类别之一：

- `VERIFIED`：已通过源代码、实际执行或权威证据直接证实。
- `INFERRED`：有证据支持，但尚未得到直接证明。
- `UNVERIFIED`：证据不足，无法得出可靠结论。
- `CONFLICTED`：两个或多个来源之间存在相互矛盾的信息。

绝不能在没有说明的情况下，将 `INFERRED` 或 `UNVERIFIED` 提升为 `VERIFIED`。

每一项与仓库有关的具体结论都必须注明：

- 仓库。
- 实际观察到的 HEAD SHA。
- 文件及精确行号范围（如适用）。
- 相关符号或命令。
- 原始证据或可复现的执行输出。

审查和实现身份必须使用不可变的提交 SHA，而不是分支名称。

## 0.3 强制前提验证

在设计任何修复之前，必须对原始问题前提进行分类：

- `TRUE`：所声称的缺陷已得到证据证实。
- `PREMISE_FALSE`：所声称的缺陷实际上不存在。
- `PARTIAL`：问题确实存在，但原始描述不准确或不完整。
- `ALREADY_FIXED`：当前权威代码中已经包含等效修正。

`PREMISE_FALSE` 和 `ALREADY_FIXED` 都是合法且成功的处理结果。

不得为了制造开发工作而人为制造实现任务。

## 0.4 研究优先门禁（Research-First Gate）

对于每一个非简单候选问题，计算：

R = 4D + 4U + 5A + 3X + 5S + 3C

其中：

- D = 领域复杂度（Domain complexity）。
- U = 不确定性（Uncertainty）。
- A = 架构影响（Architectural impact）。
- X = 跨组件耦合程度（Cross-component coupling）。
- S = 安全、安保、持久化或生产环境风险（Safety, security, persistence, or production risk）。
- C = 并发与一致性风险（Concurrency and consistency risk）。

每个维度按 0–5 分评分，并解释评分依据。

执行仓库专属的强制 DEEP_RESEARCH 升级规则。

生产权限、持久化、事务、并发、数据完整性、安全、发布授权以及破坏性操作，不得仅仅因为相关修改涉及 Python、JSON、YAML 或配置文件，就被归类为机械性工作。

## 0.5 失败即关闭规则（Fail-Closed Rules）

- 未知不等于 PASS。
- CI 全绿不等于契约正确性已得到证明。
- 退出码为零不等于测试确实执行过。
- 文件存在不等于证据有效。
- Fixture 测试通过不等于生产集成已得到证明。
- Mock 不等于真实执行路径。
- PR 检查成功不等于获得合并授权。
- 补丁已获批准不等于允许扩大其文件修改范围。
- 缺失证据必须阻止对应授权。
- 未先理解原代码设计意图、边界契约与不变量不得修改代码；表象补丁或破坏原设计意图的防御性膨胀视为 Fail-Closed 阻断项。

### 单文件规模硬基线

- 生产源码中的任何单个 `.rs`、`.py` 或 `.sh` 文件必须严格少于 1,000 行；`>= 1,000` 行即为硬性违规。
- 应拆分为职责内聚、通常 400–800 行的模块，并通过 facade/re-export 保持稳定调用接口；禁止为了满足行数而进行无意义切割。
- 测试、fixture 与 benchmark 文件按 CI 门禁定义排除；不得通过改名或移动生产代码到排除目录规避检查。

## 0.6 S1 范围纪律

每个实现切片必须明确具备：

- 明确的根因。
- 原代码设计意图、受影响边界契约与需保持的不变量说明。
- 明确的目标文件。
- 明确允许修改的内容。
- 明确禁止修改的内容。
- 测试与负向变异要求。
- 可验证的验收标准。
- 回滚边界。

默认 S1 规模：最多 3–5 个文件。

更大规模的实现切片必须提供明确的架构层面理由。

### so-mcp 使用与协作红线

- `chatgpt.job.wait` 的 `timeout_seconds` 必须 `<= 40`，并传递、保存及续用 `wait_cursor` 完成后续轮询。
- `session.create` 遇到 HTTP 429 或 `OUTCOME_UNKNOWN` 时不得盲目重试或连续创建；应优先复用同一任务已有的健康 session，并先核实结果再决定是否创建。
- `so-mcp` 与 `memory-stdio` 生产部署只能使用 `svc-deploy so-mcp`；禁止直接修改生产源码、运行文件或配置绕过部署流程。
- 不得在日志、提示词、提交、PR、工单或工具输出中暴露 secrets、tokens、cookies 或其他认证凭据。

## 0.7 AIMB 治理配置

当 `GOVERNANCE_PROFILE=AIMB` 时，还必须强制执行以下要求：

1. 当前 A–I Owner 权限。
2. AID Claim 所有权及 PR 绑定关系。
3. `claim -> PR -> manifest` 完整链路。
4. 使用 `render_work_item_index.py --write` 生成 INDEX.md。
5. 精确的 `implementing_ai_session:` UUID 字面量行。
6. 正确的 `issue_refs` 格式。
7. 真实的 `executed_prompt_snapshot`。
8. Blob pins 中不得包含任何占位符。
9. 双语对应文件同步。
10. `BILINGUAL-MANIFEST: COMPLETE`。
11. 禁止跨 PR 劫持 manifest。
12. `WORK_ITEM_MANIFEST_NOT_OWNED` 是硬性停止条件。
13. `--new` 与会话续接之间的纪律。
14. 六项必需检查必须继续保持必需状态。
15. `strict=true`。
16. `lock=True`。
17. `release_train.py`。
18. `release_approval.py`。
19. 独立的 2/2 审批。
20. 三方 so-mcp 来源证明。
21. 相关 B–I Owner 及 Chief Owner A 的审批。

绝不能通过削弱现有要求来解决失败。

---
