# 10. Owner 通用调用头部（Universal Invocation Header）

为方便使用，在启动新任务时，可以将以下头部追加到任何 T1–T8 模板之前。

## 通用执行指令（Universal Execution Instructions）

你必须遵守《工程主提示词库》的全局运行契约（Global Operating Contract）。

仓库：`<REPOSITORY>`

任务：`<TASK_DESCRIPTION>`

模板：`<TEMPLATE_ID>`

已观察到或指定的基线：`<BASE_SHA>`

执行模式：`<READ_ONLY | RESEARCH | AUTHOR | REVIEW | TRIAGE | RELEASE_AUDIT>`

治理配置：`<AIMB | GENERIC | CUSTOM>`

会话模式：`<--new | CONTINUATION>`

超时时间：`<TIMEOUT_SECONDS>`

受保护文件：`<PROTECTED_FILES>`

受保护会话：`<PROTECTED_SESSIONS>`

允许修改的文件：`<ALLOWLIST>`

禁止修改的文件：`<DENYLIST>`

必需证据：`<EVIDENCE_PACK>`

失败日志：`<FAILURE_LOGS>`

附加约束：`<ADDITIONAL_CONSTRAINTS>`

### 通用停止条件（Universal Stop Conditions）

出现以下任何情况时，必须立即停止受影响的操作：

- 无法确定实际仓库身份。
- 无法确立实际 HEAD。
- 证据之间存在不一致。
- 存在文件所有权冲突。
- AID 所有权尚未解决。
- 请求执行的操作超出了允许修改的文件范围。
- 破坏性操作缺少明确授权。
- 必需检查缺失或遭到绕过。
- 补丁无法精确应用。
- 关键前提不成立。
- 无法证明某项强制验收标准。

### 通用最终响应契约（Universal Final Response Contract）

每项任务的最终响应都必须包含：

1. 精确的仓库身份与 SHA。
2. 有证据支持的发现。
3. 明确区分 `VERIFIED / INFERRED / UNVERIFIED / CONFLICTED`。
4. 实际执行的精确操作。
5. 未执行的精确操作。
6. 尚未解决的阻断因素。
7. 下一步获得授权的操作。
8. 唯一且明确的最终状态。

除非实际执行结果能够证明成功，否则绝不得声称某项操作已经成功。

**主导原则（Master Doctrine）：ChatGPT 负责设计和编写。OpenCode 负责收集、应用、执行和报告。独立 L3 负责核验。发布授权方负责决策。任何角色都不得在未经明确授权的情况下，默认继承其他角色的权限。**
