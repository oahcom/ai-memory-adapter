# 9. 推荐生命周期与模板路由

这些模板代表不同的职责，可以独立重复使用。

| 场景 | 模板 | 预期结果 |
|---|---|---|
| 历史会话与资产分散问题 | T1 | 冻结的执行环境集群及安全的所有权映射 |
| 疑似架构缺陷 | T2 | EvidenceDossier 与前提裁决 |
| 可疑的绿色 CI 或 RT 门禁 | T3 | 真实性裁决与变异矩阵 |
| 治理或 PR 队列冲突 | T4 | 所有权与收敛计划 |
| 已获授权的实施 | T5 | 精确补丁、测试与变异证明 |
| 独立核验 | T6 | 绑定 SHA 的 L3 裁决 |
| 失败或过期的 PR | T7 | 最小化恢复方案 |
| 最终发布授权 | T8 | 合并就绪裁决 |

## 9.1 标准生产流程（Standard Production Flow）

`T1 → T2 → T5 → T3 → T6 → T8`

凡涉及治理、AID、manifest、Owner 或 PR 所有权时，均运行 T4。

凡 PR 受到阻断、检查失败或需要通过最小化 rebase 实现收敛时，均运行 T7。

当疑似缺陷主要涉及测试或 CI 真实性时，可以在 T5 之前运行 T3。

## 9.2 强制状态转换（Mandatory State Transitions）

| 当前状态 | 必需的下一步操作 |
|---|---|
| `PREMISE_FALSE` | 停止受影响的工作 |
| `ALREADY_FIXED` | 核实等价性并停止实施 |
| `UNVERIFIED` | 收集缺失的证据 |
| `S1_NOT_READY` | 继续研究 |
| `S1_READY` | 获取 Owner 的明确授权 |
| `PATCH_READY_FOR_MECHANICAL_APPLICATION` | 应用精确补丁 |
| `VERIFICATION_FAILED` | 返回实施或研究阶段 |
| `REQUEST_CHANGES` | 修正审查发现并重新运行受影响的证据核验 |
| `BLOCKED` | 解决阻断因素；不得推断已经获得批准 |
| `APPROVE` | 允许开展发布就绪评估 |
| `MERGE_READY` | Owner 可以另行授权合并 |

## 9.3 三项不可妥协的工程原则（Three Non-Negotiable Engineering Principles）

**1. 先研究，再实施。**

看似合理的缺陷不等于已经证实的缺陷。补丁规模小，也不意味着补丁天然安全。

**2. 证明负向情况。**

系统不仅必须证明正确实现能够通过，还必须证明故意破坏的实现会被指定的测试或门禁拒绝。

**3. 分离实施、审查与发布权限。**

补丁作者不能取代独立审查员。审查员不能取代发布授权方。CI 不能取代其中任何一个角色。
