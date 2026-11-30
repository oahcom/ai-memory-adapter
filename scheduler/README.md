# WorkItem DAG Scheduler

本目录保存跨仓库 WorkItem 调度配置与状态。

## Runtime requirements

- Python 3.12 or newer.
- Git available on PATH.
- Python standard library only.
- No PyYAML or third-party runtime dependencies.

Python 3.12 is the minimum supported version.

## 配置

`work-items.json` 是 DAG 唯一权威输入。

每个节点包含：

- `id`：AID 标识。
- `repository`：目标仓库。
- `depends_on`：直接依赖的 AID 数组。
- `paths`：相对于目标仓库根目录的写入路径前缀。
- `status`：当前生命周期状态。

没有 `depends_on` 时表示无依赖。

## 状态账本

`scheduler/state.json` 由调度器生成，不应人工编辑。

账本保存：

- 有效写租约。
- 已消费的幂等事件。
- 最近一次文件集完整性报告。

`scheduler/.scheduler.lock` 是进程互斥文件，不是业务租约。

## Encoding

All JSON configuration and state files use UTF-8 without BOM.

The scheduler reads JSON using strict UTF-8 decoding.

`atomic_write` writes UTF-8 without BOM.

On Windows PowerShell 5.1, use .NET `UTF8Encoding($false)` when
creating JSON configuration files manually.

## 命令

```powershell
python scripts/workitem_scheduler.py validate
python scripts/workitem_scheduler.py acquire AID-2026-101
python scripts/workitem_scheduler.py renew AID-2026-101 TOKEN
python scripts/workitem_scheduler.py release AID-2026-101 TOKEN
