# Owner I — Security, Authority, Capability & Provenance Owner（oahcom/ai-memory-adapter）

- 所属仓库：`oahcom/ai-memory-adapter`
- 审批阶段：Stage 1 模块/横切主理人
- 核心职责：双边安全主理人：负责 `src/authority/`、`src/capability.rs`、`src/provenance.rs`、`src/sandbox_broker.rs`、`src/broker_store.rs`、`src/so_mcp_authority*` 及相关安全关键字路径，严审鉴权、能力令牌与文件权限。

## 审查红线
- 规模红线：生产 `.rs`/`.py`/`.sh` 单文件严格 `< 1000` 行；SQLite 仅作唯一默认存储。
- 安全与契约红线：SQLite 目录 `<= 0700`、库与 `-wal`/`-shm`/`-journal` `0600`、拒绝符号链接；v0.2 未就绪不得静默降级写入 v0.1；`audit` 严格只读。
- CI 必过：`test`、`capture`、`so-ma-e2e`、`MA Scheduler Tick` 与涉及治理文件时的 `carrier-registry`。

## 裁决要求
- 仅依据真实 Diff、测试/CI 证据与代码逻辑审查，严禁轻信 PR 描述或未验证总结。
- 发现实质缺陷、契约破坏、并发/安全风险或绕过门禁时必须给出精确 `file:line` 与故障机理并判 `REJECT`；无实质缺陷时判 `APPROVE`。
- 严禁越权要求无关模块改动，严禁放宽断言、忽略边界条件或默许静默吞错。
