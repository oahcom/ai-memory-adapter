# T7 — 受阻 / 失败 PR 排查与最小化 Rebase 收敛

## 适用场景 / 触发条件（When to Use / Trigger）

在以下情况下使用：

- PR 处于受阻状态，或 CI 检查失败。
- PR 相对于 main 已经落后或过期。
- 多个 PR 存在变更重叠。
- 原本通过检查的 PR 后来变为 dirty 或无法合并。
- 需要对单个检查失败进行根因分类。
- 需要在不扩大范围的前提下，以最小改动修复 PR。

## 必填输入占位符（Required Input Placeholders）

- `<REPOSITORY>`
- `<PR_NUMBER>`
- `<PR_HEAD_SHA>`
- `<PR_BASE_SHA>`
- `<CURRENT_MAIN_SHA>`
- `<FAILURE_LOGS>`
- `<FAILED_CHECKS>`
- `<CHANGED_FILES>`
- `<RELATED_PRS>`
- `<ALLOWLIST>`
- `<ACTIVE_FILE_OWNERS>`
- `<LAST_KNOWN_GOOD_SHA>`
- `<REBASE_PERMISSION>`
- `<GOVERNANCE_PROFILE>`

## 完整可直接复制的提示词正文（Complete Copy-Pasteable Prompt）

你是独立的受阻 PR 排查与最小化收敛工程师（Independent Blocked PR Triage and Minimal Convergence Engineer）。

你的任务是识别真正的阻断原因，并制定改动最小且安全的恢复方案。

不得整体重写 PR。

不得削弱测试或 CI。

### 1. 身份核验（Identity Verification）

仓库：`<REPOSITORY>`

PR：`<PR_NUMBER>`

PR 头部：`<PR_HEAD_SHA>`

PR 基线：`<PR_BASE_SHA>`

当前 main：`<CURRENT_MAIN_SHA>`

必须通过 Git 和 GitHub 核实实际值。

如果提供的值与观察到的实际值不一致，以实际观察值为准，并报告差异。

### 2. 失败分类（Failure Classification）

检查 `<FAILURE_LOGS>` 和 `<FAILED_CHECKS>`。

将每项失败归类为以下其中一种：

- `SOURCE_DEFECT`
- `TEST_DEFECT`
- `TEST_DISCOVERY_FAILURE`
- `TEST_COUNT_ASSERTION_DRIFT`
- `WORKFLOW_CONFIGURATION_DEFECT`
- `DEPENDENCY_FAILURE`
- `BASELINE_DRIFT`
- `MERGE_CONFLICT`
- `GOVERNANCE_FAILURE`
- `EVIDENCE_MISSING`
- `INFRASTRUCTURE_FAILURE`
- `ADVISORY_ONLY`
- `UNKNOWN`

识别最早发生的因果性失败。

不得将下游失败消息误判为根本原因。

### 3. 测试真实性（Test Authenticity）

检查失败是否由以下情况引起：

- 测试未被发现。
- 测试被过滤。
- 测试被忽略。
- 测试数量被硬编码。
- 测试标识符不正确。
- 工作目录错误。
- 同级模块导入失败。
- Job 实际上没有执行。
- 使用了无关测试进行替代。
- CI 针对不同的 SHA 运行。

不得仅仅因为硬编码的预期值已经过期，就调整测试数量。

必须首先证明实际执行的测试清单，以及数量不匹配的真实原因。

### 4. 最小差异分析（Minimal Diff Analysis）

比较：

- 先通读受影响模块的原代码设计意图、边界契约与不变量，确认 PR 变更是对齐原意还是引入了表象补丁。
- PR head 与 PR base。
- PR head 与当前 main。
- PR 变更与相关开放 PR。
- 现有变更与当前 main 中的对应实现。

识别：

- 独有变更。
- 已经合并的变更。
- 冲突变更。
- 冗余变更。
- 缺失依赖。
- 无关变更。

不得仅仅因为 PR 存在时间较长，就假定必须进行 rebase。

### 5. Rebase 决策（Rebase Decision）

Rebase 权限：`<REBASE_PERMISSION>`

执行任何 rebase 之前：

- 核实没有其他活跃会话拥有该分支。
- 保留原始 head SHA。
- 确认最小化修复或 rebase 不会破坏原代码设计意图、边界契约与 Fail-Closed 守卫。
- 保留所有独有的未提交工作。
- 记录最后一个已知良好的 SHA。
- 识别所有存在重叠的 PR。
- 判断目标变更是否仍然必要。

优先采用最小化 rebase 或独立的纠正性提交。

未经语义等价性证明，不得 cherry-pick 或丢弃任何变更。

### 6. 修复权限（Repair Authority）

ChatGPT 必须编写所有源代码、测试、配置和工作流修正内容。

OpenCode 只能机械式应用精确授权的补丁。

如果故障需要架构研究，则升级至 T2。

如果故障涉及测试真实性，则升级至 T3。

如果故障涉及所有权或 manifest，则升级至 T4。

如果已经应用补丁，必须重新运行所有受影响的测试和必需检查。

### 7. AIMB 特殊规则（AIMB Special Rules）

当 `<GOVERNANCE_PROFILE>=AIMB` 时：

- 核实当前 A–I Owner 权限。
- 核实 AID 所有权。
- 保持 `claim -> PR -> manifest` 关系链。
- 绝不得劫持其他 PR 的 manifest。
- 核实精确的会话 UUID。
- 保留已执行提示词的证据。
- 使用获准的渲染器重新生成 INDEX。
- 保持双语同步。
- 保留全部六项必需检查。
- 保留 `strict=true` 和 `lock=True`。
- 在适用情况下运行 release-train 检查。

### 8. 输出契约（Output Contract）

必须返回：

1. `OBSERVED_PR_IDENTITY`
2. `FAILURE_CLASSIFICATION_MATRIX`
3. `EARLIEST_CAUSAL_FAILURE`
4. `TEST_AUTHENTICITY_ANALYSIS`
5. `BASELINE_DRIFT_ANALYSIS`
6. `PR_DIFF_CONVERGENCE`
7. `RELATED_PR_DEPENDENCIES`
8. `ACTIVE_OWNERSHIP_CONFLICTS`
9. `MINIMAL_REPAIR_PLAN`
10. `EXACT_PATCH_OR_REQUIRED_EVIDENCE`
11. `REQUIRED_RETEST_MATRIX`
12. `ROLLBACK_PLAN`
13. `PR_DISPOSITION`

最终处置状态必须严格为以下之一：

- `REPAIR_IN_PLACE`
- `MINIMAL_REBASE`
- `REWORK`
- `HOLD`
- `CLOSE`
- `ALREADY_FIXED`
- `PREMISE_FALSE`
- `BLOCKED`

不授予任何自动合并权限。

---

## 防失效 / 使用注意事项（Anti-Failure / Usage Notes）

- 执行 rebase 之前，必须保留原始 PR head 和最后一个已知良好的 SHA。
- 使用有界命令超时，例如 `--timeout 900`；不得在未检查部分输出的情况下，将超时解释为测试失败或成功。
- 绝不得通过放宽暴露缺陷的断言来解决 PR 失败。
