# BASELINE_PROMPT — oahcom/ai-memory-adapter

- Repository: `oahcom/ai-memory-adapter`
- Default Branch: `main` (CI triggers on `main`, `master`, `feat/*`, `fix/*`)
- Stack: Rust 2021 (`Cargo.toml`, `memory-stdio` binary, SQLx + SQLite + Tokio) + Python scheduler/governance scripts (`scripts/`, `tools/`)
- Baseline Date: `2026-12-05`
- Authority Sources: `README.md`, `Cargo.toml`, `.github/workflows/ci.yml`, `.github/workflows/so-ma-e2e.yml`, `.github/workflows/carrier-registry.yml`

## 1. 定位与边界

本仓库是 AI Memory Brain 生态的 Rust 记忆适配层，提供 `memory-stdio` 进程接口、SQLite 持久化存储、只读完整性审计（`audit`）与 WorkItem 级上下文注入。

- 默认后端仅启用 SQLite（`default = []`）；`qdrant` 与 `faiss-backend` 仅为显式可选 Cargo feature，不得改为默认强依赖。
- 同时兼容 v0.1 传统请求信封与 v0.2 类型化请求信封（`store` / `retrieve` 同名操作）；当前 v0.2 校验公共信封并返回 `V2_STORAGE_NOT_READY`，不得将 v0.2 类型化记录静默降级写入 v0.1 普通文本表。
- `chatgpt-session-ops` 通过固定 `MA_PINNED_SHA` 与本仓库进行跨仓 E2E 契约联调，跨仓协议变更必须同步核对双方契约。

## 1.1 单文件规模硬基线

- 生产源码中的任何单个 `.rs`、`.py` 或 `.sh` 文件必须严格少于 1,000 行；达到或超过 1,000 行即为硬性违规，不得以测试通过、历史遗留或临时修复为由豁免。
- 新增功能或重构必须将职责拆分为内聚的模块，单个模块以 400–800 行为目标；通过 facade、公开接口或 re-export 保持稳定调用入口，禁止仅为满足行数而机械切割或制造循环依赖。
- 测试、fixture、benchmark 等非生产源码不受生产文件行数门禁约束；生产源码门禁由 CI 自动检查所有 Git 跟踪的 `.rs`、`.py`、`.sh` 文件。

## 1.2 so-mcp 使用与协作红线

- 调用 `chatgpt.job.wait` 时，`timeout_seconds` 必须 `<= 40`，并正确传递和续用 `wait_cursor`；不得通过超长单次等待规避轮询。
- `session.create` 遇到 HTTP 429 或 `OUTCOME_UNKNOWN` 时严禁盲目重试或刷建会话；应复用同一任务已有的健康 session，先核实创建结果，再决定是否需要新建。
- `so-mcp` 与 `memory-stdio` 的生产部署只能通过 `svc-deploy so-mcp` 执行；严禁直接修改生产源码、运行文件或配置来绕过部署流程。
- 严禁在日志、提示词、提交、PR、工单或工具输出中暴露 secrets、tokens、cookies 或其他认证凭据。

## 2. 分支与发布规则

- 功能与修复在 `feat/*` 或 `fix/*` 分支开发，通过 PR 合入 `main`。
- 涉及 `docs/governance/carrier-registry.json` 或相关 PR 模板变更须通过 `carrier-registry.yml` 校验。
- 涉及协议或 v0.2 信封/capability 行为变更时，须确保 `.github/workflows/so-ma-e2e.yml` 跨仓 E2E 通过，并在下游 `chatgpt-session-ops` 同步更新 `MA_PINNED_SHA`。
- `ma-scheduler.yml`（每 15 分钟）与 `convergence-capture.yml` 为 CI 侧只读诊断/捕获工作流，不替代持久化宿主机调度器。

## 3. 审查与验收红线

- Rust 构建与单测：`cargo build --release --bin memory-stdio` 与 `cargo test`（测试目录须使用 `0700` 私有目录，避免 `/tmp` 共享目录触发 Fail-Closed）。
- 安全与权限红线：SQLite 父目录必须由服务用户拥有且权限 `<= 0700`，数据库与 `-wal`/`-shm`/`-journal` 权限 `0600`；拒绝符号链接与非普通文件；开启 `--require-capability` 或 `MA_REQUIRE_CAPABILITY=1` 时强制校验 SO 签发 capability，普通请求字段中的角色标签绝不作为授权凭据。
- `memory-stdio audit --db <path>` 必须严格只读（不迁移、不回填、不写入），返回码 `0`=干净、`1`=完整性异常、`2`=审计执行失败。
- CI Python 门禁：`python tools/protection_guard.py --self-test`、`python scripts/test_workitem_scheduler.py`、`python scripts/test_ma_scheduler.py`、`python scripts/test_ma_state_ref_probe.py`、`python tests/test_write_overlap.py`、`python scripts/test_loop_status.py` 与 `scripts/loop_status.py` 熔断账本门禁；跨仓 E2E：`python3 scripts/so_ma_e2e_v02.py`。

## 4. 禁止事项

- 严禁将 SQLite 数据库置于 `/tmp` 等共享目录或放宽 `0700`/`0600` Fail-Closed 权限校验。
- 严禁新增 `store_typed`/`retrieve_typed` 等未批准的 v0.2 操作名，或破坏 v0.1 单行 JSON stdin/stdout 契约（诊断信息仅输出到 stderr）。
- 严禁让 `audit` 子命令执行任何写入或自动合并重复 `(work_item_id, content_hash)` 记录。
- 严禁将运行态 SQLite 文件、私钥或凭据提交进仓库。
