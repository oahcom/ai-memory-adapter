# STUCK_NO_CI：Pull Request 无 CI 证据的阻断规则

## 1. 目的

本规则定义 MA 自循环审计器对 GitHub Pull Request 合并阻塞状态的判定。

目标是区分：

- 存在合并冲突；
- PR 没有任何 CI 检查证据；
- CI 正在执行；
- CI 已经失败；
- CI 已成功；
- 远端证据不足，无法作出可靠判断。

不得将缺少 CI 证据解释为 CI 已通过，也不得将 GitHub 没有生成检查记录解释为 CI 正在等待执行。

## 2. STUCK_NO_CI 的定义

同时满足以下条件时，必须判定为 `STUCK_NO_CI`：

1. GitHub PR 查询成功。
2. PR 当前处于开放状态。
3. PR 返回有效的当前 `head.sha`。
4. PR 的 `mergeable` 字段明确为布尔值 `false`。
5. 对该 PR 当前 `head.sha` 查询 check-runs 成功。
6. check-runs 所有分页均已完整读取。
7. 最终 check-runs 数量为零。

其核心条件为：

`mergeable=false AND complete_check_runs_count=0`

此状态表示 PR 已处于不可合并状态，同时当前 head 没有任何 CI check-run 证据。

它不是 CI_PENDING，不是 CI_FAILED，也不是等待 CI 自动恢复的普通状态。

## 3. 判定优先级

审计器必须按照以下规则分类：

| 条件 | readiness |
|---|---|
| `mergeable=false` 且完整 check-runs 为空 | `STUCK_NO_CI` |
| `mergeable=false` 且完整 check-runs 非空 | `MERGE_CONFLICT` |
| 存在已完成且非 success 的 check-run | `CI_FAILED` |
| 存在 queued 或 in_progress 的 check-run | `CI_PENDING` |
| 所有 check-runs 均 completed 且 conclusion=success，且 mergeable=true | `OK` |
| 其他情况 | `UNKNOWN_EVIDENCE` |

只有明确取得完整证据后，才允许作出上述确定性分类。

## 4. UNKNOWN_EVIDENCE 的条件

以下情况必须判定为 `UNKNOWN_EVIDENCE`：

- PR 查询失败；
- PR 响应缺少必要字段；
- PR head SHA 无效；
- PR 不处于开放状态；
- `mergeable` 为 null、缺失或不是布尔值；
- check-runs 查询失败；
- check-runs 响应结构不正确；
- check-runs 的 total_count 与实际读取数量不一致；
- 分页缺失、分页链接损坏或分页未完整读取；
- check-run 的 head_sha 与 PR 当前 head.sha 不一致；
- check-run 缺少有效名称或状态；
- check-run 状态或结论无法识别；
- 没有足够证据证明 CI 已全部成功。

尤其禁止将 API 错误、超时、分页失败或缺失响应降级成零条 check-runs。

只有成功读取完整分页并确认 `total_count=0`，才允许认定检查数量为零。

## 5. GitHub check-runs 查询要求

check-runs 必须查询当前 PR head：

`GET /repos/{owner}/{repo}/commits/{head.sha}/check-runs`

不得使用：

- merge_commit_sha；
- base.sha；
- 本地账本中的旧 SHA；
- 先前审计缓存的 SHA。

所有分页必须读取完成，并核对 `total_count`。

每条 check-run 的 `head_sha` 必须与本次 PR 查询得到的当前 head.sha 一致。

任何证据不完整或 SHA 不匹配均判为 `UNKNOWN_EVIDENCE`。

## 6. 状态映射与退出码

`pr_readiness` 使用以下内部判定状态：

- `STUCK_NO_CI`
- `MERGE_CONFLICT`
- `CI_PENDING`
- `CI_FAILED`
- `OK`
- `UNKNOWN_EVIDENCE`

为了兼容既有 loop_status 审计结果协议，映射如下：

| readiness | check status |
|---|---|
| STUCK_NO_CI | DRIFT |
| MERGE_CONFLICT | DRIFT |
| CI_PENDING | UNKNOWN |
| CI_FAILED | DRIFT |
| OK | OK |
| UNKNOWN_EVIDENCE | UNKNOWN |

不得为上述状态新增进程退出码。

继续使用现有退出码：

- `EXIT_OK = 0`
- `EXIT_DRIFT = 1`
- `EXIT_UNKNOWN = 2`
- `EXIT_CONFIG = 3`

DRIFT 优先于 UNKNOWN，维持既有 overall 聚合规则。

## 7. STUCK_NO_CI 的唯一解除路径

当 PR 已判定为 `STUCK_NO_CI` 时：

1. 不得将其标记为 CI_PENDING。
2. 不得将其视为等待中的正常 PR。
3. 不得仅凭等待时间推断 CI 将会出现。
4. 不得将其归因于仓库设置、GitHub Actions 配置或其他未经验证的原因。
5. 不得通过人工将审计结果改写为 OK 来解除阻断。

唯一允许的解除路径是：

**将 PR 分支 rebase 到无冲突的最新目标分支，更新 PR head，然后重新取得完整、可信的 GitHub 证据。**

rebase 后必须重新检查：

- PR 当前 head.sha；
- PR mergeable；
- 当前 head 对应的完整 check-runs；
- CI 实际执行结果。

只有新 head 的证据满足 `OK` 判定条件，才能解除阻断。

如果 rebase 后仍然是 `mergeable=false` 且零条 check-runs，则继续判定 `STUCK_NO_CI`。

## 8. 与 merge_ci 的关系

`pr_readiness` 和 `merge_ci` 是两个不同的审计维度。

`pr_readiness` 检查开放 PR 的当前 head，判断 PR 是否具备合并准备条件。

`merge_ci` 检查已经合并 PR 的 merge commit，验证合并提交上的 CI 结果。

两者不得相互替代。

特别是：

- 不得使用 merge commit 的 CI 结果证明开放 PR 的 head 已通过 CI。
- 不得因为 PR head 的 CI 已通过，就跳过 merge commit 的 CI 验证。
- 不得因为 merge commit 没有 check-runs 而改变开放 PR 的 STUCK_NO_CI 判定。
- 不得修改既有 merge_ci 的空表不判绿行为。

## 9. 实施范围

本规则由 `scripts/loop_status.py` 实现。

新增 check ID：

`pr_readiness`

六态结果写入该 check 的 `evidence.readiness`。

既有 JSON 顶层结构、summary 结构、其他 check 的字段与语义保持兼容。

本规则不要求修改 Rust 代码、GitHub Actions workflow 或引入第三方 Python 依赖。
