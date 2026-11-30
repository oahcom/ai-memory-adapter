# AI Memory Adapter — Self-Loop Operations Runbook

Language: zh-CN
Status: ACTIVE — Operational procedure for implemented capabilities; unimplemented automation explicitly identified.

## 1. 目的与适用范围

本手册定义 `oahcom/ai-memory-adapter`（以下简称 MA）的自循环运行规程，覆盖：

- 工作项接收、规格冻结、实现、CI 验证和独立审查。
- 有界缺陷修复与收敛控制。
- DAG 调度、租约和事务事件账本。
- Loop Driver 与 Sandbox Broker 的发布授权边界。
- MERGE_GATED 阶段的人工合并门禁。
- 失败处理、升级和 Owner 权限边界。

本手册以远端 `origin/main` 当前权威 HEAD 为代码事实基准，适用范围为该基线已经实现的代码、测试、脚本和文档。具体提交以执行时读取的 `origin/main` 为准，不将历史快照 SHA 视为永久基线。本手册涉及的 main 分支保护状态，以 `.github/protection-baseline.json` 和 GitHub 实际保护配置为准，并由 `tools/protection_guard.py` 校验。

本手册不授予任何角色超出现有代码能力的权限，也不将人工流程描述为已经实现的自动化。

### 1.1 能力状态定义

| 标记 | 含义 |
|---|---|
| IMPLEMENTED | 已有代码、脚本或可执行契约支持 |
| MANUAL | 可以执行，但必须由授权角色人工操作或通过独立会话完成 |
| NOT IMPLEMENTED | 尚未实现，不得假定存在相应自动化或执行能力 |
| UNKNOWN | 当前事实不足以支持判断，必须取得指定证据 |

### 1.2 当前能力边界

| 能力 | 状态 | 权威依据 |
|---|---|---|
| DAG 写锁与租约 | IMPLEMENTED | `scripts/workitem_scheduler.py` |
| 调度状态账本 | IMPLEMENTED | `scheduler/state.json` |
| 事务事件应用与查询 | IMPLEMENTED | `scheduler/EVENTS.md` |
| Loop Driver | IMPLEMENTED | `src/loop_driver.rs` |
| Sandbox Broker | IMPLEMENTED | `src/sandbox_broker.rs` |
| 发布授权前置校验 | IMPLEMENTED | `docs/architecture/loop-driver-broker-contract.md` |
| 收敛闸门 | IMPLEMENTED | `src/convergence.rs` |
| 收敛闸门 CLI | IMPLEMENTED | `src/bin/convergence-gate.rs` |
| 自闭合 FSM | IMPLEMENTED | `src/loop_closure.rs` |
| FSM MERGED 转移 | NOT IMPLEMENTED | `docs/architecture/loop-closure.md` |
| 能力令牌验证 | IMPLEMENTED | `src/capability.rs` |
| SQLite 存储测试 | IMPLEMENTED | `tests/sqlite_storage.rs` |
| AIMB claim 只读同步契约 | IMPLEMENTED | `docs/integration/aid-claim-readonly-sync.md` |
| 唤醒脉冲 Dispatcher | NOT IMPLEMENTED | 无已落地实现 |
| L3 独立审查自动化接线 | NOT IMPLEMENTED | 当前依靠独立人工会话 |
| OUTCOME_UNKNOWN 对账 CLI | NOT IMPLEMENTED | 无已落地实现 |
| 收敛数据自动采集 | NOT IMPLEMENTED | 无已落地实现 |
| MA main 分支服务端保护 | PARTIALLY IMPLEMENTED | 已配置 required status check `test`、管理员强制约束及禁止删除/强推的 active ruleset；Strict 检查与 PR 审查要求尚未配置；保护漂移检测尚未接入 CI |
| 跨仓契约测试 | NOT IMPLEMENTED | 无已落地实现 |
| 真实 GitHub 事件摄取 | NOT IMPLEMENTED | 无已落地实现 |
| MCP 事件摄取接线 | NOT IMPLEMENTED | 无已落地实现 |
| 真实远端 push / PR / merge 自动化 | NOT IMPLEMENTED | 当前干跑证明远端调用次数为 0 |
| 自闭合 FSM 自动进入 MERGED | NOT IMPLEMENTED | `MERGED` 未实现 |

任何操作不得将 NOT IMPLEMENTED 能力解释为已存在的后台服务、自动化任务或隐式人工授权。

---

## 2. 角色与权限模型

### 2.1 角色定义

五个角色承担不同的责任。角色分离是运行协议，不意味着当前代码已经实现了完整的身份认证或角色授权系统。

| 角色 | 核心职责 | 主要产出 |
|---|---|---|
| Coordinator | 工作项接收、调度、阶段协调、租约管理、证据汇总 | 工作项记录、调度事件、阶段证据 |
| Implementer | 按冻结规格实施代码与测试 | Git 提交、测试结果、变更说明 |
| Reviewer | 独立审查实现及证据 | 审查结论、reviewer 身份、review session、reviewed HEAD |
| Merge Gate | 执行合并前全部门禁并作出人工放行或拒绝决定 | 门禁记录、放行或拒绝记录 |
| Owner | 处理权限边界、不可恢复故障、策略争议和升级事项 | Owner 裁决、升级处置记录 |

### 2.2 Coordinator

**允许动作**

1. 检查工作项 DAG。
2. 执行调度器配置验证。
3. 获取、续租和释放工作项租约。
4. 查询调度状态与事务事件。
5. 核对工作项依赖、阻塞状态和证据完整性。
6. 协调 Implementer、Reviewer 和 Merge Gate。
7. 在发生不可恢复冲突时升级给 Owner。

可执行命令：

```bash
python scripts/workitem_scheduler.py validate
```

```bash
python scripts/workitem_scheduler.py verify
```

```bash
python scripts/workitem_scheduler.py event show <event-id>
```

上述命令中的 `<event-id>` 必须使用实际存在的事件 ID。

**禁止动作**

- 修改冻结规格以迁就当前实现。
- 代替 Reviewer 宣告独立审查通过。
- 将 BLOCKED 解释为可以自动重试。
- 在租约失效后继续使用旧 token。
- 将缺失的 AIMB registry 当成空 registry。
- 将人工执行结果伪装成自动化系统产生的证据。

**证据形式**

- 调度器命令及退出码。
- `scheduler/state.json` 中的对应账本记录。
- `scheduler/work-items.json` 中的工作项定义。
- `scheduler/EVENTS.md` 规定的事务事件。
- Git commit SHA。
- CI 执行结果及其对应 HEAD。

### 2.3 Implementer

**允许动作**

1. 在 SPEC_FROZEN 后实施冻结规格。
2. 在授权租约范围内修改代码。
3. 增加或修改测试，但不得削弱已有门禁。
4. 执行本地构建、测试、静态检查和格式检查。
5. 提交实现变更及可复核证据。
6. 在 BOUNDED_FIX 阶段按照冻结的 finding 集合实施有界修复。

**禁止动作**

- 自行担任本工作项的独立 Reviewer。
- 自行批准自己的变更。
- 自行宣告 MERGED。
- 删除或降低 finding 严重级别以获得 PASS。
- 修改收敛阈值、最大修复轮数或重复指纹判据。
- 在 HEAD 漂移后沿用旧审查结论。
- 在租约过期或 fencing token 被替代后继续执行写操作。

**证据形式**

- Git commit SHA。
- 修改文件清单。
- 测试执行命令及退出码。
- CI 结果。
- 缺陷修复前后 finding 指纹。
- 与冻结规格对应的实现说明。

### 2.4 Reviewer

Reviewer 必须满足两个独立性要求：

1. reviewer 身份不同于 implementer 身份。
2. reviewer 会话不同于 implementer 会话。

此外：

`reviewed_head_sha` 必须等于权威 HEAD SHA。

**允许动作**

- 检查冻结规格。
- 检查实现与测试。
- 独立执行必要验证。
- 核对 CI、收敛证据和变更范围。
- 输出 APPROVE、REJECT 或 changes_requested 等审查结论。

**禁止动作**

- 使用 Implementer 的会话自述代替独立审查。
- 对未实际检查的 HEAD 出具 APPROVE。
- 在 HEAD 改变后沿用旧的 APPROVE。
- 修改实现代码后仍将自己视为该实现的独立审查者。
- 将缺失证据解释为通过。

**证据形式**

- reviewer 身份标识。
- 独立 reviewer session 标识。
- `reviewed_head_sha`。
- 审查结论。
- 发现的问题及对应文件、路径或提交。
- 审查所依据的 CI 和收敛闸门结果。

L3 独立审查的自动化接线为 **NOT IMPLEMENTED**。独立性目前通过人工会话与审查证据执行。

### 2.5 Merge Gate

**允许动作**

- 检查 FSM 是否处于 MERGE_GATED。
- 检查 Broker 授权条件。
- 检查权威 HEAD 与审查 HEAD 是否一致。
- 检查 CI 和收敛闸门。
- 检查租约、调度账本及依赖。
- 检查分支保护实际配置。
- 拒绝证据不完整或相互矛盾的合并请求。
- 在全部条件满足后执行当前授权范围内的人工合并审批。

**禁止动作**

- 绕过 Broker 直接执行未授权发布。
- 将 `PublishDecision::Approved` 当作已经发生远端发布。
- 在 `AUTONOMOUS_PUBLICATION = DISABLED` 时宣称自动发布已启用。
- 将 MERGE_GATED 直接解释为 MERGED。
- 在 HEAD 漂移后沿用先前的审查或 CI 结果。
- 因服务端保护已经启用而跳过本地人工门禁；服务端 required status check 不能替代本手册规定的人工证据核验、独立审查和合并前检查。

**证据形式**

- 收敛闸门结果。
- 调度器验证结果。
- CI 结果。
- Broker 授权结果。
- 权威 HEAD SHA。
- Reviewer 独立审查证据。
- 当前分支保护配置读取结果。
- 人工审批决定及执行记录。

### 2.6 Owner

Owner 是升级事项的最终责任边界，不是日常实现、审查或合并门禁的替代执行者。

**允许动作**

- 裁决不可恢复的工作项冲突。
- 裁决规格、权限和责任归属争议。
- 决定是否拆分工作项。
- 决定是否重新冻结规格。
- 决定是否终止当前工作项。
- 授权创建独立的新工作项。
- 要求补充证据或重新进行独立审查。
- 对现有分支保护的不足、保护漂移、Strict 检查缺失、PR 审查要求缺失以及保护漂移检测尚未接入 CI 等治理差距提出治理修复要求。

**禁止动作**

- 以 Owner 身份将缺失证据解释为通过。
- 修改收敛闸门规则以消除当前失败。
- 将 INCOMPLETE 降级为 PASS。
- 将 BLOCKED 自动恢复为活动态。
- 代替独立 Reviewer 出具同一实现的独立审查结论。
- 在缺少真实远端执行证据时宣告已合并。
- 将尚未实现的自动化描述为已启用。

**证据形式**

- 明确的裁决内容。
- 裁决所依据的工作项与提交 SHA。
- 相关失败日志及门禁退出码。
- 权限或规格争议的事实材料。
- 新工作项与原工作项的依赖关系。
- 裁决后的工作项状态。

### 2.7 隔离口径

本系统所要求的 Implementer / Reviewer 隔离，当前仅能保证在**对话和上下文层面**进行角色分离。

其含义是：

- 使用不同的对话会话。
- 使用不同的角色上下文。
- 不共享 Implementer 的审查结论作为 Reviewer 的独立判断。
- Reviewer 独立核对权威 HEAD。

不应据此声称已经实现：

- 独立操作系统账户。
- 独立物理设备。
- 独立 GitHub 身份认证。
- 独立网络或执行环境。
- 密码学意义上的人员身份验证。
- 完整的组织权限隔离。

上述更强隔离能力为 **NOT IMPLEMENTED**，除非另有独立证据证明。

---

## 3. 一次完整运行：INTAKE 至 MERGE_GATED

### 3.1 执行前提

一次运行必须以有效工作项和可核验的代码基线为起点。

运行者应首先确认：

- 当前分支及工作树状态。
- 工作项是否存在于 `scheduler/work-items.json`。
- 工作项依赖是否满足。
- 当前调度账本是否一致。
- 是否存在尚未解决的 BLOCKED 状态。
- 工作项对应的租约是否有效。

以下命令在仓库根目录执行。

```bash
git status --short --branch
```

期望退出码：`0`。

```bash
python scripts/workitem_scheduler.py validate
```

期望退出码：`0`。

```bash
python scripts/workitem_scheduler.py verify
```

期望退出码：`0`。

任一命令失败时，不得进入下一阶段。

### 3.2 阶段状态总览

<escape>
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
MERGED (NOT IMPLEMENTED)
</escape>

任一活动状态发生校验失败或权威 HEAD 漂移，FSM 进入：

`BLOCKED`

BLOCKED 是终态，不存在自动重试，也不存在自动回退。

### 3.3 INTAKE

**目标**

确认工作项合法、依赖明确、调度状态一致，取得工作项租约。

**操作**

1. 确认工作项已经存在于 DAG。
2. 检查 DAG。
3. 检查调度账本。
4. 获取租约。
5. 记录获得的 token。

命令：

```bash
python scripts/workitem_scheduler.py validate
```

期望退出码：`0`。

```bash
python scripts/workitem_scheduler.py verify
```

期望退出码：`0`。

获取租约：

```bash
python scripts/workitem_scheduler.py acquire "$AID"
```

其中 `$AID` 是执行环境中已设置为真实工作项 ID 的 Shell 变量，不得使用虚构工作项。

期望退出码：`0`。

获取租约后，保存调度器实际返回的 token。

**租约管理**

续租：

```bash
python scripts/workitem_scheduler.py renew "$AID" "$TOKEN"
```

期望退出码：`0`。

释放：

```bash
python scripts/workitem_scheduler.py release "$AID" "$TOKEN"
```

期望退出码：`0`。

租约操作必须使用当前有效 token。

**阶段证据**

- 工作项 ID。
- DAG 验证退出码。
- 调度器验证退出码。
- 获取租约的结果。
- 当前 token。
- 当前工作项依赖状态。

**失败条件**

租约冲突或 token 失效时不得继续实施。

### 3.4 SPEC_FROZEN

**目标**

形成不可被 Implementer 单方面修改的工作规格。

**操作**

Coordinator 与 Owner 在实施前确定：

1. 工作项目标。
2. 范围与非目标。
3. 预期修改边界。
4. 必须通过的测试。
5. 收敛闸门要求。
6. 验收条件。
7. 依赖及阻塞条件。
8. 允许的发布动作。

规格冻结属于人工操作。

当前没有已落地的独立规格冻结 CLI。不得虚构 `loop-closure freeze` 等命令。

**门禁**

DAG：

```bash
python scripts/workitem_scheduler.py validate
```

期望退出码：`0`。

调度账本：

```bash
python scripts/workitem_scheduler.py verify
```

期望退出码：`0`。

**阶段证据**

- 冻结规格正文。
- 对应工作项 ID。
- 规格版本或提交 SHA。
- 验收标准。
- 允许修改范围。
- Coordinator 的确认记录。

**禁止动作**

- 在实施过程中未经授权改变目标。
- 通过删除验收条件降低实现难度。
- 以 Implementer 的口头说明替代冻结规格。

### 3.5 IMPLEMENTING

**目标**

在冻结范围内完成实现。

**操作**

Implementer：

1. 检查工作树。
2. 确认工作项租约。
3. 根据冻结规格实施。
4. 增加必要测试。
5. 执行构建和静态检查。
6. 提交代码。
7. 记录 HEAD SHA。

代码检查命令：

```bash
cargo build --verbose
```

期望退出码：`0`。

```bash
cargo clippy --all-targets -- -D warnings
```

期望退出码：`0`。

```bash
cargo fmt --all -- --check
```

期望退出码：`0`。

**阶段证据**

- Git diff。
- Git commit SHA。
- 测试代码。
- 构建结果。
- Clippy 结果。
- 格式检查结果。
- 实施范围说明。

实现阶段由 Implementer 执行，脚本可以执行构建、静态检查和测试，但不能代替人工判断规格是否被遵守。

### 3.6 CI_VERIFYING

**目标**

证明当前 HEAD 满足项目 CI 和收敛门禁。

#### 3.6.1 仓库 CI

CI 工作流：

`.github/workflows/ci.yml`

当前只有一个 job：`test`。

执行顺序：

1. `python scripts/test_workitem_scheduler.py`
2. `cargo build --verbose`
3. `cargo test --verbose`
4. `cargo clippy --all-targets -- -D warnings`
5. `cargo fmt --all -- --check`
6. SQLite rollback ignored 测试一。
7. SQLite rollback ignored 测试二。

最后两个 ignored 测试串行执行，并解析 libtest 汇总行。

每个测试必须满足：

- `1 passed`
- `0 failed`
- `0 ignored`

不得将两个 ignored 测试并行执行。

本地执行基础检查：

```bash
python scripts/test_workitem_scheduler.py
```

期望退出码：`0`。

```bash
cargo test --verbose
```

期望退出码：`0`。

```bash
cargo clippy --all-targets -- -D warnings
```

期望退出码：`0`。

```bash
cargo fmt --all -- --check
```

期望退出码：`0`。

SQLite ignored 测试的准确名称与过滤参数：

UNKNOWN: 必须以 `tests/sqlite_storage.rs` 中的实际测试函数名和 `.github/workflows/ci.yml` 中的命令为依据。不得自行推导或替换测试名称。

**CI 总体判定**

任一必要步骤失败：

- CI_VERIFYING 不得判定通过。
- 不得进入独立审查放行。
- 应根据失败类型进入修复或升级流程。

#### 3.6.2 收敛闸门

**权威实现**

- `src/convergence.rs`
- `src/bin/convergence-gate.rs`

**权威规格**

- `docs/architecture/convergence-control.md`
- `docs/architecture/convergence-control-contract-v1.json`

执行命令：

```bash
cargo run --bin convergence-gate -- evidence.json
```

`evidence.json` 必须是符合收敛契约的实际证据文件，不得使用伪造或空证据文件代替。

退出码：

| 退出码 | 判定 | 后续动作 |
|---|---|---|
| 0 | PASS | 可以继续其他门禁 |
| 1 | VIOLATION | 必须修复违规或升级 |
| 2 | INCOMPLETE | 必须补齐证据，不得视为 PASS |

`INCOMPLETE` 永远不能降级为 `PASS`。

**证据校验**

证据校验要求：

- SHA-256。
- 相对路径。
- 常规文件。
- 证据可读取。
- 文件内容与记录的摘要一致。

判定：

| 情况 | 退出码 |
|---|---:|
| 文件缺失 | 2 |
| 文件不可读 | 2 |
| 哈希不匹配 | 1 |
| 路径逃逸 | 1 |
| 证据完整且所有门禁通过 | 0 |

SHA-256 只证明被读取字节与记录摘要一致，不证明：

- 证据来自真实执行。
- 执行者身份真实。
- 执行环境可信。
- 执行过程未被伪造。
- 审查结论真实有效。

#### 3.6.3 单调棘轮

缺陷向量：

\[
V(t)=(ci\_failures,\ blockers,\ majors)
\]

各分量必须单调。

终态：

\[
V(t)=(0,0,0)
\]

不得通过删除 finding、降低严重级别或重新定义分类获得虚假的单调下降。

Finding 身份：

`severity|code|path`

首次进入 `BOUNDED_FIX` 时冻结 finding 集合。

冻结后：

- 不得通过修改身份字段逃避原 finding。
- 不得将原 finding 重新定义为无关问题。
- 不得删除未解决 finding。
- 新增发现必须按权威收敛契约处理。
- 每轮修复必须保留可复核的变化证据。

**熔断参数**

| 规则 | 固定值 | 必须动作 |
|---|---:|---|
| `MAX_FIX_ROUNDS` | 3 | 达到最大修复轮数后停止继续修复 |
| 相同指纹连续出现 | 2 轮 | `CHANGE_STRATEGY` |
| HTTP 413 | 触发即处理 | `SESSION_ROTATE` |
| 模型控制丢失 | 触发即处理 | `SESSION_ROTATE` |

`SESSION_ROTATE` 必须通过 `--new` 续接。

不得通过清零计数、重新创建会话或更换 finding 名称绕过熔断。

### 3.7 INDEPENDENT_REVIEW

**目标**

由独立 Reviewer 验证当前实现。

**前置条件**

- CI 验证通过。
- 收敛闸门退出码为 0。
- 冻结规格可读取。
- 权威 HEAD 已确定。
- Reviewer 身份和会话均不同于 Implementer。

**操作**

Reviewer 必须独立检查：

1. 冻结规格。
2. 实际 Git diff。
3. 提交历史。
4. CI 结果。
5. 收敛证据。
6. finding 冻结状态。
7. 依赖与租约状态。
8. 权限与发布边界。

Reviewer 必须确认：

`reviewed_head_sha == authoritative_head_sha`

命令：

```bash
git rev-parse HEAD
```

期望退出码：`0`。

```bash
git status --short --branch
```

期望退出码：`0`。

```bash
cargo run --bin convergence-gate -- evidence.json
```

期望退出码：`0`。

DAG：

```bash
python scripts/workitem_scheduler.py verify
```

期望退出码：`0`。

**人工判定**

- APPROVE：允许进入后续有界修复判定或合并门禁。
- REJECT：拒绝当前实现。
- changes_requested：必须处理审查意见。

审查结论必须关联被审查的准确 HEAD。

**阶段证据**

- reviewer 身份。
- reviewer session。
- implementer 身份。
- implementer session。
- `reviewed_head_sha`。
- 审查结论。
- 问题清单。
- 复核命令与退出码。

L3 独立审查自动化接线为 **NOT IMPLEMENTED**。

### 3.8 BOUNDED_FIX

**目标**

在冻结 finding 集合和固定预算下完成有限修复。

进入该状态时，首次 finding 集合冻结。

**操作**

1. 读取冻结 finding 集合。
2. 确认当前修复轮数。
3. 核对缺陷指纹。
4. 执行修复。
5. 运行对应测试。
6. 重新运行收敛闸门。
7. 比较缺陷向量。
8. 检查是否触发熔断。

收敛闸门：

```bash
cargo run --bin convergence-gate -- evidence.json
```

期望退出码：

- `0`：PASS。
- `1`：VIOLATION。
- `2`：INCOMPLETE。

修复后的代码检查：

```bash
cargo build --verbose
```

期望退出码：`0`。

```bash
cargo test --verbose
```

期望退出码：`0`。

```bash
cargo clippy --all-targets -- -D warnings
```

期望退出码：`0`。

```bash
cargo fmt --all -- --check
```

期望退出码：`0`。

**退出条件**

满足全部条件后才可结束修复：

- 所有冻结 finding 已处理。
- 缺陷向量满足单调要求。
- 收敛闸门 PASS。
- CI 验证通过。
- 未触发熔断。
- HEAD 已记录。
- 独立审查结论与当前 HEAD 一致。

修复后的 HEAD 与原审查 HEAD 不同时，必须重新进行独立审查。

### 3.9 MERGE_GATED

**目标**

完成所有合并前检查，并将工作项置于人工合并决策边界。

**前置条件**

1. FSM 当前状态为 MERGE_GATED。
2. 当前 HEAD 与审查 HEAD 一致。
3. CI 全部通过。
4. 收敛闸门退出码为 0。
5. DAG 与调度账本验证通过。
6. 租约及 fencing 条件有效。
7. Reviewer 独立审查通过。
8. Broker 授权检查通过。
9. 没有未解决的 BLOCKED 状态。
10. 当前分支保护配置已被读取并如实记录。

调度器验证：

```bash
python scripts/workitem_scheduler.py validate
```

期望退出码：`0`。

账本验证：

```bash
python scripts/workitem_scheduler.py verify
```

期望退出码：`0`。

收敛验证：

```bash
cargo run --bin convergence-gate -- evidence.json
```

期望退出码：`0`。

HEAD 核对：

```bash
git rev-parse HEAD
```

期望退出码：`0`。

代码格式：

```bash
cargo fmt --all -- --check
```

期望退出码：`0`。

**Broker 边界**

`evaluate_publish` 必须严格遵循以下 14 步校验顺序：

1. StorageUnavailable
2. ClockRollback
3. 幂等键
4. WorkItemMismatch
5. LeaseMissing
6. FencingSuperseded
7. LeaseExpired
8. WorkItemNotEligible
9. OwnerApprovalMissing
10. PromptDigestMismatch
11. BaseShaMismatch
12. HeadShaMismatch
13. PathNotAllowed / PathInvalid
14. ActionNotAllowed

不得重排、跳过或合并这些校验。

`PublishDecision::Approved` 只表示 Broker 的授权判定通过。

它不代表：

- 远端 push 已发生。
- PR 已创建。
- PR 已获批准。
- merge 已发生。
- FSM 已进入 MERGED。

当前：

`AUTONOMOUS_PUBLICATION = DISABLED`

**阶段证据**

- 当前 FSM 状态。
- 当前 HEAD SHA。
- CI 结果。
- 收敛闸门结果。
- 独立审查结果。
- Broker 授权判定。
- 租约与 fencing 证据。
- 分支保护实际配置。
- Merge Gate 的人工决定。

**终止边界**

MERGE_GATED 是本手册定义的自动化状态机可确认的最后阶段。

`MERGED` 为 **NOT IMPLEMENTED**。

真实远端 push、PR 创建和 merge 为 **NOT IMPLEMENTED**。

不得把 MERGE_GATED 记录改写成 MERGED。

---

## 4. 卡住时的判定树

### 4.1 总体原则

出现异常时，首先停止产生新的写操作，再判断故障类别。

```text
运行受阻
  |
  +-- CI 红？
  |     +-- 是：定位失败步骤，修复或升级
  |
  +-- REVIEW REJECT / changes_requested？
  |     +-- 是：冻结审查意见，进入有界修复或升级
  |
  +-- 收敛熔断？
  |     +-- 是：停止修复，CHANGE_STRATEGY 或 SESSION_ROTATE
  |
  +-- 租约冲突？
  |     +-- 是：检查 revision / token / fencing
  |
  +-- 上下文接近上限？
  |     +-- 是：保存证据，执行会话轮换
  |
  +-- 配额耗尽？
        +-- 是：停止执行，等待合法恢复或升级
```

### 4.2 CI 红

**判定依据**

- CI job `test` 失败。
- 任一构建、测试、Clippy 或格式步骤退出码非 0。
- SQLite rollback ignored 测试未达到规定汇总。
- 结果对应的 HEAD 与当前 HEAD 不一致。

**下一步**

1. 确定失败步骤。
2. 保存完整日志。
3. 保存失败 HEAD SHA。
4. 使用相同命令复现。
5. 修复实际缺陷。
6. 重新运行相关检查。
7. 重新执行完整 CI。
8. 重新执行收敛闸门。

示例：

```bash
cargo test --verbose
```

期望退出码：`0`。

```bash
cargo clippy --all-targets -- -D warnings
```

期望退出码：`0`。

```bash
cargo run --bin convergence-gate -- evidence.json
```

期望退出码：`0`。

**禁止动作**

- 忽略失败测试。
- 降低测试断言。
- 删除 ignored 测试。
- 只验证修复文件而不重新运行规定的完整门禁。
- 把本地成功等同于远端 CI 成功。

### 4.3 REVIEW REJECT / changes_requested

**判定依据**

Reviewer 提供 REJECT 或 changes_requested。

**下一步**

1. 保存完整审查意见。
2. 记录 Reviewer 身份与会话。
3. 记录被审查 HEAD。
4. 将意见映射到具体 finding。
5. 判断是否在原冻结规格范围内。
6. 范围内问题进入 BOUNDED_FIX。
7. 超出范围或存在规格冲突时升级 Owner。
8. 修复完成后重新执行 CI 和收敛闸门。
9. 对新 HEAD 重新进行独立审查。

**禁止动作**

- 要求 Reviewer 将 REJECT 改成 APPROVE 以便推进流程。
- 删除不利审查意见。
- 在未修复时进入 MERGE_GATED。
- 使用旧 HEAD 的 APPROVE 覆盖新 HEAD。
- 让 Implementer 代替 Reviewer 修改审查结论。

### 4.4 熔断：MAX_FIX_ROUNDS

**判定依据**

修复轮数达到：

`MAX_FIX_ROUNDS = 3`

**下一步**

1. 立即停止当前修复循环。
2. 保存每轮修复证据。
3. 保存冻结 finding。
4. 保存每轮缺陷向量。
5. 保存每轮收敛闸门结果。
6. 升级 Coordinator 和 Owner。
7. 由 Owner 决定是否拆分工作项、重新定义范围或终止当前工作项。

**禁止动作**

- 将轮数清零。
- 重新创建同一工作项规避轮数。
- 以更改 finding 名称规避预算。
- 自动开启第四轮修复。

### 4.5 熔断：重复指纹

**判定依据**

相同 finding 指纹连续出现两轮。

指纹：

`severity|code|path`

**下一步**

执行：

`CHANGE_STRATEGY`

要求：

1. 停止重复使用原修复方案。
2. 分析为何相同缺陷再次出现。
3. 保存两轮指纹和修复证据。
4. 形成新的修复策略。
5. 由授权角色判断是否继续或升级。

**禁止动作**

- 将同一指纹改名。
- 删除 finding。
- 通过降低 severity 消除重复。
- 将重复出现解释为新的独立缺陷以规避熔断。

### 4.6 熔断：HTTP 413 或模型控制丢失

**判定依据**

出现 HTTP 413，或模型控制丢失。

**下一步**

执行：

`SESSION_ROTATE`

使用 `--new` 续接。

轮换前保存：

- 当前工作项 ID。
- 当前 FSM 状态。
- 当前 HEAD SHA。
- 冻结规格。
- 冻结 finding。
- 当前修复轮数。
- 缺陷向量。
- 最新 CI 结果。
- 最新收敛闸门结果。
- 未完成事项。

**禁止动作**

- 在旧会话控制丢失后继续执行不可验证操作。
- 丢弃冻结 finding。
- 将新会话当作新工作项。
- 通过会话轮换清零熔断状态。

### 4.7 租约冲突：EXIT_CONFLICT = 7

**判定依据**

调度器连续 3 次 revision CAS 失败，返回退出码：

`7`

**下一步**

1. 停止当前写操作。
2. 检查 `.scheduler.lock`。
3. 检查 `scheduler/state.json`。
4. 检查相关事务事件。
5. 重新读取工作项状态。
6. 确认是否有其他协调者修改了账本。
7. 无法安全恢复时升级 Owner。

验证：

```bash
python scripts/workitem_scheduler.py verify
```

期望退出码：`0`。

**禁止动作**

- 手工强制覆盖账本。
- 删除冲突记录。
- 并行重复提交相同事件。
- 以重试命令无限循环规避 CAS 冲突。

### 4.8 租约 token 失效

**判定依据**

调度器返回退出码：

`4`

其含义为 TOKEN 错误。

**下一步**

1. 停止当前工作项写操作。
2. 确认 token 是否过期或已被替代。
3. 读取最新调度状态。
4. 通过 Coordinator 确认工作项当前租约。
5. 只有在工作项仍允许获取租约时才重新获取。
6. 新 token 生效后才能恢复操作。

**禁止动作**

- 继续使用旧 token。
- 伪造 token。
- 使用另一个工作项的 token。
- 绕过 fencing 校验。

### 4.9 上下文接近上限

**判定依据**

当前会话已无法可靠容纳完整规格、证据及剩余执行上下文。

**下一步**

1. 停止产生新的实现变更。
2. 保存权威 HEAD。
3. 保存工作项与租约状态。
4. 保存当前 FSM 状态。
5. 保存冻结规格。
6. 保存 finding 和修复轮数。
7. 保存 CI 与收敛闸门结果。
8. 通过新会话续接。
9. 重新核对 HEAD、租约及证据。

上下文轮换属于人工会话操作。

**禁止动作**

- 仅凭上一会话的自述恢复状态。
- 丢弃未解决 finding。
- 在没有重新核对权威 HEAD 的情况下继续实施。
- 将上下文不足视为门禁通过。

### 4.10 配额耗尽

**判定依据**

执行环境或服务明确报告配额不足，无法继续执行所需操作。

**下一步**

1. 停止写操作。
2. 保存已经产生的证据。
3. 记录最后成功的操作。
4. 记录失败操作和返回信息。
5. 由 Coordinator 判断能否在合法恢复后续接。
6. 无法确认状态时升级 Owner。

**禁止动作**

- 使用未授权账户规避配额。
- 伪造 CI 结果。
- 通过删除测试减少执行成本。
- 在执行状态不明时宣告成功。

---

## 5. 强制规则清单

以下规则适用于全部角色。

### 5.1 不得自我宣告完成

Implementer 不得自行宣告工作项完成。

Coordinator 不得以流程已推进代替验收。

Reviewer 不得在缺少独立审查证据时批准。

Merge Gate 不得以人工主观判断替代已冻结的机器门禁。

Owner 不得将缺少证据的工作项直接标记为完成。

### 5.2 不得用会话自述当证据

以下内容不能单独构成有效证据：

- “我已经运行了测试。”
- “我确认所有检查通过。”
- “上一个会话已经审查过。”
- “代码没有变化。”
- “远端应该已经合并。”
- “我已经获得授权。”

必须提供可核验的命令、退出码、文件、提交 SHA 或其他符合契约的证据。

### 5.3 不得放宽门禁

以下判据被冻结：

- 收敛闸门三态：PASS / VIOLATION / INCOMPLETE。
- INCOMPLETE 不得降级为 PASS。
- 缺陷向量分量单调。
- 终态为 `(0,0,0)`。
- Finding 身份为 `severity|code|path`。
- 首次进入 BOUNDED_FIX 时冻结 finding。
- `MAX_FIX_ROUNDS = 3`。
- 相同指纹连续两轮触发 `CHANGE_STRATEGY`。
- HTTP 413 或模型控制丢失触发 `SESSION_ROTATE`。
- `SESSION_ROTATE` 使用 `--new`。
- Broker `evaluate_publish` 14 步校验顺序固定。
- 调度器退出码定义固定。
- SQLite rollback ignored 测试必须符合 CI 规定的汇总结果。

不得通过修改测试、删除 finding、改变分类或调整阈值降低门禁要求。

### 5.4 不得绕过分支保护

当前 MA `main` 的服务端保护已经部分启用。判断保护是否生效，必须分别读取 branch protection、ruleset 和 `.github/protection-baseline.json`，不得仅凭 `protected=true` 作出结论。

当前权威保护配置：

```text
repository=oahcom/ai-memory-adapter
branch=main

contexts=[test]
checks=[test/15368]

strict=false
enforce_admins=true

allow_force_pushes=false
allow_deletions=false

ruleset_id=27830208
ruleset_enforcement=active
ruleset_bypass_actors=[]
ruleset_rules=[deletion, non_fast_forward]
```

上述配置的含义：

**已经由服务端实施的约束：**

- Required status check：`test`，对应 GitHub App ID `15368`。
- 管理员强制约束：`enforce_admins=true`。
- 禁止强推：`allow_force_pushes=false`。
- 禁止删除受保护分支：`allow_deletions=false`。
- Ruleset `27830208` 处于 `active` 状态。
- Ruleset 的 bypass actors 为空数组 `[]`。
- Ruleset 明确包含 `deletion` 和 `non_fast_forward` 两条规则。

**尚未由当前配置提供的约束：**

- `strict=false`：required status check 不要求分支在合并前与目标分支保持最新。不得将其描述为 Strict 检查已经启用。
- 没有 PR 审查要求：当前 ruleset 不包含 PR review 要求，也没有已配置的 PR 审查强制规则。
- 没有独立审查自动化接线的证据。
- `tools/protection_guard.py` 尚未接入 `.github/workflows/ci.yml` 的 `test` job，保护漂移检测仍需人工执行。

因此，MA 当前状态是：

**服务端保护已经部分实施，但不是完整的合并治理门禁。**

以下纪律必须始终执行：

1. 不得因 required status check `test` 已经存在而跳过本地人工门禁。
2. 不得因管理员受到保护规则约束而降低人工证据核验要求。
3. 不得使用管理员权限绕过应有的治理要求。
4. 不得将 `strict=false` 描述为 Strict 检查已启用。
5. 不得将当前配置描述为已经强制要求 PR 审查。
6. 不得将 active ruleset 描述为包含当前实际上不存在的规则。
7. 不得因为保护配置存在而省略保护漂移检查。
8. 不得将本地人工检查等同于 GitHub 服务端强制检查。
9. 不得在保护配置发生未知漂移时，未经调查就认定保护仍然有效。
10. 所有合并仍必须遵守本手册规定的人工检查、证据核验、独立审查和 Owner 裁定要求。

本手册描述的状态由 `tools/protection_guard.py` 校验，文档与基线不一致时以基线为准。

保护配置发生变化时，必须先读取实际配置，再更新基线或手册。不得为了让检查通过而直接修改基线掩盖未经批准的保护放宽。

### 5.5 不得混淆授权与执行

`PublishDecision::Approved` 不等于已发布。

Broker 授权成功不能证明：

- push 成功。
- PR 创建成功。
- PR 审查完成。
- merge 成功。
- 远端状态已经改变。

真实 push / PR / merge 为 **NOT IMPLEMENTED**。

### 5.6 不得把哈希当作真实性证明

SHA-256 能验证字节一致性，不能证明来源真实性。

必须区分：

| 属性 | SHA-256 是否足够 |
|---|---|
| 文件字节一致性 | 是 |
| 文件是否存在 | 否 |
| 执行者身份 | 否 |
| 执行环境可信度 | 否 |
| CI 是否真实运行 | 否 |
| Reviewer 是否独立 | 否 |
| 远端是否已合并 | 否 |
| 证据来源是否可信 | 否 |

不得将哈希校验结果扩大解释为身份认证或真实性证明。

### 5.7 不得绕过 FSM

- 不得跳过活动阶段。
- 不得绕过 BLOCKED。
- 不得在 HEAD 漂移后复用旧阶段证据。
- 不得将 BLOCKED 自动恢复为活动状态。
- 不得在未实现 MERGED 的情况下伪造该状态。
- 不得直接修改状态记录伪造转移结果。

### 5.8 不得将缺失数据解释为空数据

AIMB registry 读取失败不能解释为空 registry。

读取失败必须保留为读取失败状态。

必须区分：

- registry 中确实没有记录。
- registry 读取成功但发现 drift。
- registry 无法读取。
- registry 内容无法验证。

具体 ALLOW / BLOCK / VERIFY 判定以：

`docs/integration/aid-claim-readonly-sync.md`

为准。

---

## 6. 调度器、事务事件与跨仓同步

### 6.1 DAG 权威输入

唯一 DAG 输入：

`scheduler/work-items.json`

调度器生成的账本：

`scheduler/state.json`

账本 schema：

`2`

进程互斥文件：

`.scheduler.lock`

不得将 `scheduler/state.json` 当成第二份可独立编辑的 DAG 定义。

### 6.2 调度器命令

| 命令 | 用途 | 成功退出码 |
|---|---|---:|
| `validate` | 验证 DAG 配置 | 0 |
| `acquire AID` | 获取工作项租约 | 0 |
| `renew AID TOKEN` | 续租 | 0 |
| `release AID TOKEN` | 释放租约 | 0 |
| `verify` | 验证账本 | 0 |
| `event apply --file FILE` | 应用事务事件 | 0 |
| `event show EVT-ID` | 查询事务事件 | 0 |

完整退出码：

| 退出码 | 常量语义 | 处理原则 |
|---:|---|---|
| 0 | SUCCESS | 操作成功 |
| 2 | CONFIG | 配置错误，停止并修复 |
| 3 | BLOCKED | 存在阻塞，不得继续 |
| 4 | TOKEN | token 无效，停止写操作 |
| 5 | INTEGRITY | 完整性错误，升级处理 |
| 6 | GIT | Git 操作错误，核对仓库状态 |
| 7 | CONFLICT | revision CAS 连续 3 次失败，停止并处理冲突 |

不得自行重新定义上述退出码。

### 6.3 事务事件

权威契约：

`scheduler/EVENTS.md`

固定属性：

- 信封 schema：`1`。
- 账本 schema：`2`。
- 版本：`1.0`。
- 事件 ID 由 `work_item_id + ":" + event_type` 的 SHA-256 决定。
- 幂等键为 `event_id`。
- 同一幂等键、不同 payload 必须返回退出码 `3`。
- 死信永不自动丢弃。

应用事件：

```bash
python scripts/workitem_scheduler.py event apply --file event.json
```

期望退出码：`0`。

查询事件：

```bash
python scripts/workitem_scheduler.py event show "$EVENT_ID"
```

期望退出码：`0`。

发生同键异 payload 时，不得尝试通过覆盖旧事件恢复成功。

死信必须保留，后续处置必须有明确的人工裁决和证据。

### 6.4 AIMB claim 只读同步

权威契约：

`docs/integration/aid-claim-readonly-sync.md`

读取来源：

- 仓库：`oahcom/AiMemoryBrainArchitecture`
- Ref：`refs/heads/work-item-claims`
- 路径：`14-ai-development/work-items/registry/work-item-claims.yaml`

该同步为只读同步。

不得将 MA 描述为 AIMB registry 的写入者。

Drift 判定：

- ALLOW
- BLOCK
- VERIFY

必须遵守契约中的 drift 矩阵。

特别规则：

**读取失败不得当作空 registry。**

读取失败时不得自行推断 claim 不存在，也不得将 VERIFY 降级为 ALLOW。

跨仓契约测试为 **NOT IMPLEMENTED**。

真实 GitHub 事件摄取和 MCP 接线为 **NOT IMPLEMENTED**。

---

## 7. 失败升级路径与 Owner 动作边界

### 7.1 必须升级的情况

发生以下任一情况，必须升级给 Owner：

1. FSM 进入 BLOCKED。
2. DAG 配置或调度账本完整性无法恢复。
3. revision CAS 冲突连续 3 次。
4. token 与 fencing 状态无法确认。
5. 发生不可解释的 HEAD 漂移。
6. 收敛闸门 VIOLATION 且无法在冻结范围内修复。
7. 收敛闸门 INCOMPLETE 且无法取得缺失证据。
8. 达到 `MAX_FIX_ROUNDS = 3`。
9. 相同指纹连续出现两轮，且策略调整无法解决。
10. 发生 HTTP 413 或模型控制丢失，需要会话轮换及状态恢复。
11. Reviewer 发现冻结规格之外的重大问题。
12. Reviewer 与 Implementer 的独立性无法证明。
13. AIMB registry 读取失败且影响工作项合法性判定。
14. Broker 拒绝发布授权且无法确定拒绝原因。
15. 当前分支保护配置与预期治理要求冲突。
16. 存在不能由当前实现支持的发布或合并要求。
17. 证据相互矛盾，无法确定权威状态。

### 7.2 升级证据包

升级时必须提交以下可获得的证据：

| 项目 | 内容 |
|---|---|
| 工作项 | AID 标识 |
| FSM | 当前状态及状态变化记录 |
| Git | 当前分支、HEAD SHA、相关提交 |
| 工作树 | `git status --short --branch` 输出 |
| DAG | `scheduler/work-items.json` 对应记录 |
| 调度账本 | `scheduler/state.json` 相关记录 |
| 租约 | 当前租约与 fencing 证据 |
| 事务事件 | 对应 event ID 和事件记录 |
| CI | 失败步骤、完整日志、退出码 |
| 收敛 | evidence 文件、闸门退出码、finding |
| 审查 | Reviewer 身份、会话、结论、reviewed HEAD |
| 冲突 | 冲突发生过程和实际错误 |
| 影响范围 | 涉及文件、依赖和下游工作项 |
| 建议 | 当前角色提出的处理建议 |

无法提供的项目必须明确写明：

`UNKNOWN: <具体缺失的证据>`

不得伪造缺失证据。

### 7.3 Owner 能做什么

Owner 可以：

- 裁决是否继续当前工作项。
- 裁决是否终止当前工作项。
- 决定拆分工作项。
- 创建独立的修复工作项。
- 决定是否需要重新冻结规格。
- 指定新的 Implementer。
- 指定新的独立 Reviewer。
- 要求重新执行 CI。
- 要求重新执行收敛闸门。
- 要求重新确认租约与账本。
- 决定治理缺陷应当进入独立工作项。
- 明确暂停所有依赖该工作项的下游工作。

### 7.4 Owner 不能做什么

Owner 不得：

- 直接把 INCOMPLETE 改为 PASS。
- 修改门禁结果掩盖失败。
- 清除冻结 finding。
- 删除死信。
- 伪造有效租约。
- 绕过 fencing。
- 将 Broker 的授权结果解释为发布结果。
- 以 Owner 身份替代独立 Reviewer。
- 在 HEAD 不一致时认可旧审查结果。
- 在没有远端操作证据时声明 MERGED。

Owner 的治理权限不等于技术门禁豁免权。

### 7.5 升级后的工作项拆分

升级后应根据故障性质区分工作项。

**类型 A：实现缺陷**

适用条件：

- 原规格仍然有效。
- 缺陷在冻结范围内。
- 可以通过有界修复解决。

处理：

- 保留原工作项。
- 在允许的修复预算内继续。
- 超出预算时停止并升级。

**类型 B：规格缺陷**

适用条件：

- 原规格不完整。
- 验收条件相互冲突。
- 原规格无法满足上游契约。

处理：

- 暂停原工作项。
- 由 Owner 裁决。
- 创建规格修订工作项。
- 重新冻结规格。
- 重新建立实施和审查责任边界。

**类型 C：治理缺陷**

适用条件：

- 分支保护配置与批准的保护基线不一致。
- required status checks 被删除、放宽或无法验证。
- Strict 检查、PR 审查要求等治理要求缺失，而项目已经明确要求这些约束。
- 角色独立性无法验证。
- 发布权限不明确。
- 保护漂移检测未按规定执行。
- 跨仓契约无法证明。

注意：

MA 当前已经具备部分服务端分支保护。不得将当前状态笼统归类为分支保护缺失。`strict=false` 和无 PR 审查要求属于已经确认的治理差距；是否构成阻断性治理缺陷，应依据当前批准的治理要求判断。

处理：

- 创建独立治理工作项。
- 不得将治理缺陷隐藏在普通实现修复中。
- 不得把已存在的 required status check、ruleset 或管理员约束误报为未实现。
- 不得把尚未配置的 Strict 检查或 PR 审查要求误报为已经实现。
- 在治理要求得到满足前，禁止依赖未具备的能力放行。
- 对保护配置的实际漂移，必须先调查并恢复批准状态，再考虑继续合并。

**类型 D：证据缺陷**

适用条件：

- 证据缺失。
- 哈希不匹配。
- 文件不可读取。
- 证据与 HEAD 不一致。
- 执行来源无法核实。

处理：

- 保留原始失败证据。
- 明确缺失内容。
- 重新采集合法证据。
- 重新运行相应门禁。

**类型 E：基础设施或配额故障**

适用条件：

- 执行环境不可用。
- 配额耗尽。
- 上下文无法继续。
- 外部依赖不可访问。

处理：

- 暂停相关工作项。
- 保留当前状态。
- 不得推断操作已经成功。
- 恢复后重新验证权威状态。

---

## 8. 与 AIMB 侧门禁的对接差异

### 8.1 两侧门禁定位

AIMB 使用：

- `required status checks`。
- `strict` 状态检查。
- session-evidence 门禁。
- AID 与证据绑定。

MA 当前使用：

- 本地 SHA-256 证据校验。
- 收敛闸门三态退出码。
- 本地调度账本验证。
- FSM 与 Broker 契约。
- 人工审查与人工合并门禁。

两者不是同一套门禁实现，不能互相替代。

### 8.2 差异表

| 维度 | AIMB | MA 当前状态 |
|---|---|---|
| 合并前 required status checks | 已采用 | 已启用，`test`，GitHub App ID `15368` |
| Strict 检查 | 已采用 | NOT IMPLEMENTED，当前 `strict=false` |
| Session-evidence 门禁 | 已采用 | 本地证据流程，不等同于服务端门禁 |
| AID 绑定 | session-evidence 门禁使用 AID | 工作项通过 DAG 和本地证据关联 |
| 证据验证 | 通过 AIMB 侧门禁 | SHA-256、相对路径、常规文件 |
| 门禁执行位置 | GitHub 服务端门禁 | `test` 由 GitHub 服务端强制；其余人工门禁在本地执行 |
| 收敛结果 | 由各自契约决定 | PASS / VIOLATION / INCOMPLETE |
| PR 审查要求 | 由 AIMB 侧配置执行 | NOT IMPLEMENTED，当前无服务端 PR 审查强制要求 |
| 管理员强制要求 | 以 AIMB 实际配置为准 | 已启用，`enforce_admins=true` |
| 强推与删除保护 | 以 AIMB 实际配置为准 | 已启用，`allow_force_pushes=false`、`allow_deletions=false` |
| Ruleset | 以 AIMB 实际配置为准 | ID `27830208`，`active`，bypass actors 为空 |
| 保护漂移检测 | 以各自实现为准 | `tools/protection_guard.py` 已实现，但尚未接入 CI，需人工执行 |
| 跨仓契约测试 | 不据此推断已具备 | NOT IMPLEMENTED |
| GitHub 事件摄取 | 不据此推断已具备 | NOT IMPLEMENTED |
| MCP 接线 | 不据此推断已具备 | NOT IMPLEMENTED |
| 自动 push / PR / merge | 不据此推断已具备 | NOT IMPLEMENTED |

### 8.3 MA 当前分支保护事实

MA `main` 当前读取结果：

```text
protected=true

contexts=[test]
checks=[{context:test, app_id:15368}]

strict=false
enforce_admins=true

allow_force_pushes=false
allow_deletions=false

ruleset_id=27830208
ruleset_enforcement=active
ruleset_bypass_actors=[]
ruleset_rules=[deletion, non_fast_forward]
```

当前配置的准确解释：

- `test` 是已经配置的 required status check。
- `app_id=15368` 是该 check 对应的 GitHub App ID。
- `enforce_admins=true` 表示保护约束也适用于管理员。
- `allow_force_pushes=false` 表示不允许强推。
- `allow_deletions=false` 表示不允许删除受保护分支。
- ruleset `27830208` 已启用，且没有配置 bypass actors。
- `strict=false` 表示不要求分支在合并前与目标分支保持最新。
- 当前没有 PR 审查要求。
- 保护漂移检测器已经实现，但尚未接入 CI 自动执行。

因此：

MA 当前不是没有服务端保护，而是已经启用部分服务端保护，但 Strict 检查、PR 审查要求和自动漂移检测仍存在明确差距。

`protected=true` 不能单独解释为全部治理约束已经生效。必须结合实际 contexts、checks、strict、管理员设置和 ruleset 规则综合判断。

本手册描述的状态由 `tools/protection_guard.py` 校验，文档与基线不一致时以基线为准。

### 8.4 MA 服务端保护与本地替代检查

MA 已启用 required status check、管理员强制约束以及禁止删除和强推的 ruleset，但当前仍未启用 Strict 检查和 PR 审查要求，且保护漂移检测尚未接入 CI。

因此，每次合并前仍必须执行以下本地人工检查。服务端保护是必要约束，不是本手册人工门禁的替代品。

**检查一：DAG**

```bash
python scripts/workitem_scheduler.py validate
```

期望退出码：`0`。

**检查二：调度账本**

```bash
python scripts/workitem_scheduler.py verify
```

期望退出码：`0`。

**检查三：工作树**

```bash
git status --short --branch
```

期望退出码：`0`。

**检查四：HEAD**

```bash
git rev-parse HEAD
```

期望退出码：`0`。

必须人工比较返回的 HEAD 与 Reviewer 的 `reviewed_head_sha`。

**检查五：构建**

```bash
cargo build --verbose
```

期望退出码：`0`。

**检查六：测试**

```bash
cargo test --verbose
```

期望退出码：`0`。

**检查七：静态分析**

```bash
cargo clippy --all-targets -- -D warnings
```

期望退出码：`0`。

**检查八：格式**

```bash
cargo fmt --all -- --check
```

期望退出码：`0`。

**检查九：收敛**

```bash
cargo run --bin convergence-gate -- evidence.json
```

期望退出码：`0`。

**检查十：独立审查**

人工核对：

- reviewer 身份与 implementer 不同。
- reviewer session 与 implementer session 不同。
- `reviewed_head_sha` 等于当前权威 HEAD。
- 审查结论为 APPROVE。
- 没有未解决审查意见。

该步骤不能以会话自述替代。

**检查十一：Broker**

核对 `evaluate_publish` 的 14 步校验结果及授权边界。

不得将 `PublishDecision::Approved` 解释为已经执行远端操作。

**检查十二：分支保护**

必须读取 GitHub 上 `main` 的实际保护配置，并与 `.github/protection-baseline.json` 对照。

当前基准配置结果：

```text
contexts=[test]
checks=[test/15368]
strict=false
enforce_admins=true
allow_force_pushes=false
allow_deletions=false
ruleset_id=27830208
ruleset_enforcement=active
ruleset_bypass_actors=[]
```

必须确认：

- Required status check `test` 存在且对应 GitHub App ID `15368`。
- `enforce_admins=true`。
- 不允许强推和删除。
- Ruleset `27830208` 为 active，且 bypass actors 为空。
- `strict=false` 仍然是当前明确事实，不得声称 Strict 检查已经启用。
- 当前没有 PR 审查要求，不得声称 PR 审查由服务端强制执行。

不得声称 MA 已经具备完整的服务端强制合并治理门禁。

即使上述配置全部匹配，也必须继续执行本地人工门禁。

### 8.5 必须保留的治理差距

以下事项必须保持为显式未实现状态，不得在运行记录中模糊处理：

1. Strict 分支保护：NOT IMPLEMENTED（当前 `strict=false`）。
2. 服务端 PR 审查强制要求：NOT IMPLEMENTED。
3. 保护漂移检测接入 CI：NOT IMPLEMENTED（当前仅支持人工执行）。
4. 唤醒脉冲 Dispatcher：NOT IMPLEMENTED。
5. L3 独立审查自动化接线：NOT IMPLEMENTED。
6. OUTCOME_UNKNOWN 对账 CLI：NOT IMPLEMENTED。
7. 收敛数据采集：NOT IMPLEMENTED。
8. 跨仓契约测试：NOT IMPLEMENTED。
9. 真实 GitHub 事件摄取：NOT IMPLEMENTED。
10. MCP 事件接线：NOT IMPLEMENTED。
11. 自动 push / PR / merge：NOT IMPLEMENTED。
12. MERGED 状态转移：NOT IMPLEMENTED。

以下能力已经存在，不得再作为未实现事项记录：

- Required status check `test`。
- `enforce_admins=true`。
- 禁止强推。
- 禁止删除受保护分支。
- Active ruleset `27830208`。

不得将 AIMB 已有能力自动推定为 MA 已经具备，也不得将 MA 已有的部分保护能力错误记录为完全缺失。

### 8.6 保护漂移检测口径

MA 使用 `tools/protection_guard.py` 对 GitHub `main` 的实际保护配置进行只读核验。

该工具读取：

- `/branches/main/protection`
- `/rulesets`
- `/rulesets/27830208`

Ruleset 的具体 rules 数组以对应 ruleset detail API 返回结果为权威来源。

工具的 fingerprint 至少包含：

- `repository`
- `branch`
- `contexts`
- `checks`，包括 GitHub App ID
- `strict`
- `enforce_admins`
- `rulesets`，包括 id、name、target、enforcement、bypass actors 和 rules

基线文件：

```text
.github/protection-baseline.json
```

执行方式：

```powershell
python tools/protection_guard.py
```

自检方式：

```powershell
python tools/protection_guard.py --self-test
```

不得使用 `--init-baseline` 覆盖已有基线。该选项在基线已经存在时应拒绝覆盖。

#### 退出码

| 退出码 | 含义 | 处理 |
|---|---|---|
| 0 | 配置与基线一致，或者配置更严格（TIGHTENED，仅 WARNING） | 可以继续其他门禁，但仍须完成人工检查 |
| 2 | 配置放宽（LOOSENED） | 阻断合并，调查并恢复批准配置 |
| 3 | 未知漂移（UNKNOWN DRIFT） | 阻断合并，人工调查差异 |
| 1 | 运行错误，包括缺少基线、认证信息或 API 失败 | 检查环境和认证后重新执行，不得视为 PASS |

#### 当前自动化边界

`tools/protection_guard.py` 已经实现，但目前 `.github/workflows/ci.yml` 的 `test` job 尚未调用该工具。

当前 CI `test` job 执行的检查包括：

- Scheduler 回归测试。
- Cargo build。
- Cargo test。
- Cargo clippy。
- Cargo fmt。
- 两个 ignored SQLite rollback 测试。

保护漂移检测不属于当前 CI 自动检查的一部分。

因此：

1. 每次合并前必须人工执行保护漂移检查。
2. 必须记录执行时间、执行结果和退出码。
3. 退出码非 0 时不得将检查记录为 PASS。
4. 不得将 CI `test` 成功推定为保护漂移检查也成功。
5. 不得将 `tools/protection_guard.py` 已存在推定为该工具已经自动接入 CI。
6. 未经批准不得修改保护基线。
7. 保护规则确需调整时，必须先完成治理裁定，再更新实际配置、基线和本手册。

本手册描述的状态由 `tools/protection_guard.py` 校验，文档与基线不一致时以基线为准。

---

## 9. OUTCOME_UNKNOWN 与发布结果边界

### 9.1 当前状态

OUTCOME_UNKNOWN 的 reconciliation CLI 为：

**NOT IMPLEMENTED**

因此，当前不能宣称存在自动对账、自动恢复或自动确认远端结果的能力。

### 9.2 人工处理原则

当外部操作结果未知时：

1. 停止重复执行同一发布动作。
2. 保留原始操作请求及其幂等键。
3. 保留 Broker 授权结果。
4. 保留当前工作项和 HEAD。
5. 核实能够直接观察到的外部状态。
6. 无法取得可靠外部证据时保持结果未知。
7. 升级 Coordinator 和 Owner。

**不得**：

- 根据 `PublishDecision::Approved` 推断发布成功。
- 根据本地 Git 提交推断远端 push 成功。
- 根据 PR 创建请求推断 PR 已存在。
- 根据 merge 请求推断分支已合并。
- 在外部状态未知时重复产生可能造成重复副作用的操作。

### 9.3 状态记录

在缺少可验证外部结果时，记录：

`OUTCOME_UNKNOWN`

并明确：

- 原始操作。
- 工作项 ID。
- HEAD SHA。
- 幂等键。
- 授权判定。
- 可观察到的外部证据。
- 尚无法确认的事实。

不得擅自将 OUTCOME_UNKNOWN 改写成 SUCCESS。

---

## 10. 测试与验证目录

以下测试文件是当前运行手册对应的主要验证入口。

| 文件 | 验证范围 |
|---|---|
| `tests/loop_closure.rs` | 自闭合 FSM |
| `tests/convergence_gate.rs` | 收敛闸门 |
| `tests/loop_driver_broker.rs` | Loop Driver 与 Broker |
| `tests/capability_security.rs` | 能力安全 |
| `tests/stdio_protocol.rs` | STDIO 协议 |
| `tests/sqlite_storage.rs` | SQLite 存储 |
| `tests/context_injector.rs` | 上下文注入 |
| `tests/chinese_retrieval.rs` | 中文检索 |
| `tests/retrieval_bias.rs` | 检索偏差 |

可以按测试范围执行：

```bash
cargo test --test loop_closure
```

期望退出码：`0`。

```bash
cargo test --test convergence_gate
```

期望退出码：`0`。

```bash
cargo test --test loop_driver_broker
```

期望退出码：`0`。

```bash
cargo test --test capability_security
```

期望退出码：`0`。

```bash
cargo test --test stdio_protocol
```

期望退出码：`0`。

```bash
cargo test --test sqlite_storage
```

期望退出码：`0`。

```bash
cargo test --test context_injector
```

期望退出码：`0`。

```bash
cargo test --test chinese_retrieval
```

期望退出码：`0`。

```bash
cargo test --test retrieval_bias
```

期望退出码：`0`。

这些定向测试不能替代 CI 完整流程。

---

## 11. 会话交接与运行记录

### 11.1 交接原则

会话结束、模型切换、上下文轮换或执行者切换时，必须以可验证的仓库状态为依据。

不得将会话历史本身视为权威状态存储。

交接必须包含：

1. 工作项 ID。
2. 当前 FSM 状态。
3. 当前 Git 分支。
4. 当前 HEAD SHA。
5. 工作树状态。
6. 当前租约状态。
7. 当前 finding 集合。
8. 当前修复轮数。
9. 最新缺陷向量。
10. 最新 CI 结果。
11. 最新收敛闸门结果。
12. 最新独立审查结果。
13. 未解决问题。
14. 已触发的熔断。
15. 是否需要 Owner 裁决。

### 11.2 交接前验证

```bash
git rev-parse HEAD
```

期望退出码：`0`。

```bash
git status --short --branch
```

期望退出码：`0`。

```bash
python scripts/workitem_scheduler.py verify
```

期望退出码：`0`。

如果验证失败，不得将交接状态描述为完整。

### 11.3 新会话恢复

新会话必须重新核实：

- 工作项是否仍然存在。
- 当前 FSM 状态是否仍然有效。
- HEAD 是否发生漂移。
- 租约是否仍然有效。
- token 是否仍然有效。
- 冻结 finding 是否一致。
- 当前修复轮数是否一致。
- CI 证据是否对应当前 HEAD。
- Reviewer 结论是否对应当前 HEAD。

命令：

```bash
python scripts/workitem_scheduler.py validate
```

期望退出码：`0`。

```bash
python scripts/workitem_scheduler.py verify
```

期望退出码：`0`。

```bash
git rev-parse HEAD
```

期望退出码：`0`。

发现 HEAD 漂移时，按 FSM 规则处理，不得继续复用旧审查结论。

---

## 12. 运行手册维护与权威性

### 12.1 权威文件

本手册必须与以下权威文件保持一致：

**调度与事件**

- `scripts/workitem_scheduler.py`
- `scheduler/work-items.json`
- `scheduler/state.json`
- `scheduler/EVENTS.md`

**架构**

- `src/loop_driver.rs`
- `src/sandbox_broker.rs`
- `src/convergence.rs`
- `src/loop_closure.rs`
- `docs/architecture/loop-driver-broker-contract.md`
- `docs/architecture/convergence-control.md`
- `docs/architecture/convergence-control-contract-v1.json`
- `docs/architecture/loop-closure.md`

**安全**

- `src/capability.rs`
- `docs/security/ma-capability-enforcement-v0.md`

**跨仓集成**

- `docs/integration/aid-claim-readonly-sync.md`

**CI**

- `.github/workflows/ci.yml`

**测试**

- `tests/loop_closure.rs`
- `tests/convergence_gate.rs`
- `tests/loop_driver_broker.rs`
- `tests/capability_security.rs`
- `tests/stdio_protocol.rs`
- `tests/sqlite_storage.rs`
- `tests/context_injector.rs`
- `tests/chinese_retrieval.rs`
- `tests/retrieval_bias.rs`

### 12.2 冲突处理

当本手册与可执行代码或冻结契约冲突时：

1. 不得自行选择较宽松的解释。
2. 停止受影响的操作。
3. 确定冲突涉及的权威文件。
4. 保存冲突证据。
5. 升级 Coordinator 和 Owner。
6. 由授权变更流程修订对应契约及本手册。
7. 重新运行相关门禁。

本手册不得通过文字解释覆盖代码中的安全检查。

### 12.3 文档格式

本文件采用：

- UTF-8。
- 无 BOM。
- LF 行尾。
- 单文件 Markdown。
- 位于 `docs/architecture/`。

不依赖未实现的文档索引或自动文档生成器。

---

## 13. 最终操作判据

一次运行只有在以下事实全部成立时，才可以被记录为：

**MERGE_GATED — READY FOR MANUAL MERGE DECISION**

1. 工作项属于有效 DAG。
2. 调度账本验证通过。
3. 租约和 fencing 状态有效。
4. 规格已冻结。
5. 实现符合冻结规格。
6. CI 全部通过。
7. SQLite rollback ignored 测试满足规定汇总。
8. 收敛闸门退出码为 `0`。
9. 缺陷向量满足单调要求。
10. 所有冻结 finding 已处理。
11. 未触发未解决的熔断。
12. Reviewer 身份与 Implementer 不同。
13. Reviewer 会话与 Implementer 不同。
14. `reviewed_head_sha` 等于权威 HEAD。
15. Reviewer 给出 APPROVE。
16. Broker 授权检查通过。
17. `AUTONOMOUS_PUBLICATION` 仍按当前事实保持 DISABLED。
18. 当前分支保护配置已如实核实。
19. 没有未解决的 BLOCKED 状态。
20. 所有门禁证据均可核验。

任何一项不成立，都不得记录为 READY FOR MANUAL MERGE DECISION。

### 最终状态边界

<escape>
INTAKE
  -> SPEC_FROZEN
  -> IMPLEMENTING
  -> CI_VERIFYING
  -> INDEPENDENT_REVIEW
  -> BOUNDED_FIX
  -> MERGE_GATED

BLOCKED = TERMINAL

MERGED = NOT IMPLEMENTED
</escape>

**MERGE_GATED 不是 MERGED。**

**Broker Approved 不是 Published。**

**SHA-256 一致不是证据真实性。**

**本地门禁通过不是 GitHub 服务端强制门禁。**

**会话自述不是独立审查证据。**

MA 自循环运行的安全边界，以已实现的 FSM、调度器、收敛闸门和 Broker 契约为准；任何未实现的自动化能力都必须继续保持显式的 NOT IMPLEMENTED 状态。
