# BASELINE_PROMPT — oahcom/ai-memory-adapter

- Repo: `oahcom/ai-memory-adapter`; default: `main` (CI: `main`, `master`, `feat/*`, `fix/*`).
- Stack: Rust 2021 (`memory-stdio`, SQLx/SQLite/Tokio); Python scheduler/governance (`scripts/`, `tools/`).
- Baseline: `2026-12-05`.
- Authority: `README.md`, `Cargo.toml`, `.github/workflows/ci.yml`, `.github/workflows/so-ma-e2e.yml`, `.github/workflows/carrier-registry.yml`.

## 1. 定位与边界

AI Memory Brain 的 Rust 记忆适配层：`memory-stdio`、SQLite 持久化、只读 `audit`、WorkItem 上下文注入。

- SQLite 唯一默认（`default = []`）；`qdrant`/`faiss-backend` 仅显式可选，不得默认强依赖。
- 兼容 v0.1 传统及 v0.2 类型化信封（`store`/`retrieve` 同名）；当前 v0.2 仅校验公共信封并返回 `V2_STORAGE_NOT_READY`，不得静默降级写入 v0.1 普通文本表。
- `chatgpt-session-ops` 以固定 `MA_PINNED_SHA` 做跨仓 E2E；协议变更须同步核对双方契约。

## 1.1 单文件规模硬基线

- 生产 `.rs`/`.py`/`.sh` 单文件必须 `< 1,000` 行；`>= 1,000` 即违规，无测试通过、历史遗留或临时修复豁免。
- 新功能/重构拆为内聚模块，目标 400–800 行；以 facade/公开接口/re-export 保持稳定入口，禁止机械切割或循环依赖。
- 排除 `tests/`、fixtures、benches 等非生产源码；CI 检查全部 Git 跟踪的上述扩展名生产文件。

## 1.2 so-mcp 使用与协作红线

- `chatgpt.job.wait` 必须 `timeout_seconds <= 40`，传递/续用 `wait_cursor` 轮询。
- `session.create` 遇 HTTP 429/`OUTCOME_UNKNOWN` 不得盲目重试/刷建；先核实结果，复用同任务健康 session。
- `so-mcp` 与 `memory-stdio` 生产部署仅可执行 `svc-deploy so-mcp`；禁止原地修改生产源码、运行文件或配置。
- 不得在日志、提示词、提交、PR、工单或工具输出泄露 secrets/tokens/cookies/凭据。

## 2. 分支与发布规则

- 功能/修复在 `feat/*`/`fix/*` 开发，经 PR 合入 `main`。
- 改 `docs/governance/carrier-registry.json` 或相关 PR 模板，须通过 `carrier-registry.yml` 校验。
- 协议/v0.2 信封/capability 变更须通过 `.github/workflows/so-ma-e2e.yml`，并在下游 `chatgpt-session-ops` 更新 `MA_PINNED_SHA`。
- `ma-scheduler.yml`（每 15 分钟）和 `convergence-capture.yml` 仅作 CI 只读诊断/捕获，不替代宿主机持久化调度器。

## 3. 审查与验收红线

- **设计意图与边界先行**：修改/审查前须先理解原代码设计意图、v0.1/v0.2 协议边界与 Fail-Closed 守卫及不变量，禁表象补丁。
- Rust：`cargo build --release --bin memory-stdio`、`cargo test`；测试目录须 `0700` 私有，避免 `/tmp` 共享目录触发 Fail-Closed。
- 权限：SQLite 父目录归服务用户且 `<= 0700`；数据库及 `-wal`/`-shm`/`-journal` 为 `0600`。拒绝符号链接/非普通文件。启用 `--require-capability` 或 `MA_REQUIRE_CAPABILITY=1` 必须校验 SO 签发 capability；请求角色标签不是授权凭据。
- `memory-stdio audit --db <path>` 严格只读（不迁移/回填/写入）；返回码 `0`=干净、`1`=完整性异常、`2`=执行失败。
- CI Python：`python tools/protection_guard.py --self-test`、`python scripts/test_workitem_scheduler.py`、`python scripts/test_ma_scheduler.py`、`python scripts/test_ma_state_ref_probe.py`、`python tests/test_write_overlap.py`、`python scripts/test_loop_status.py`、`scripts/loop_status.py` 熔断账本门禁；E2E：`python3 scripts/so_ma_e2e_v02.py`。

## 4. 禁止事项

- 禁止 SQLite 数据库置于 `/tmp` 等共享目录，或放宽 `0700`/`0600` Fail-Closed 权限校验。
- 禁止新增未批准的 v0.2 操作名（如 `store_typed`/`retrieve_typed`），或破坏 v0.1 单行 JSON stdin/stdout 契约（诊断仅输出 stderr）。
- 禁止 `audit` 执行写入，或自动合并重复 `(work_item_id, content_hash)` 记录。
- 禁止将运行态 SQLite 文件、私钥或凭据提交入库。
