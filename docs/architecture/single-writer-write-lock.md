# Single-Writer Write Lock
# 单写者写路径锁统一规格

- Specification ID: `GOVERNANCE_SINGLE_WRITER_WRITE_LOCK`
- Version: `1.0.0`
- Initial enforcement: `ADVISORY`
- Scope: MA (`ai-memory-adapter`) and AIMB (`AiMemoryBrainArchitecture`)
- Runtime dependency: Python 3.12 standard library only
- Status: Initial implementation specification

---

## 1. Objective / 目标

同一 repository 内，任意两个 active PR 的写路径不得发生相等或祖先/后代前缀重叠。

The governing rule is:

> 同一 repo 内任意两个 active PR 的 `write_lock.paths` 存在相等或祖先/后代前缀重叠即判定冲突；DAG 节点带 `repo / pr_number / write_lock.{mode,paths,owner_pr,base_sha,status}`，`overlap(a,b)` 命中即阻止第二个进入 active，只有 `merged|closed|lock_released` 才释放；写路径单写者、只读文档可并行。

本规格将上述规则拆成可机器执行的共同数据模型、路径判定、生命周期、错误码和治理动作。

第一阶段只提供 advisory，不改变现有 required CI checks，不阻止 PR 创建、更新或合并。

## 2. Shared vocabulary / 两仓共用概念

两仓共用以下概念及其语义：

| Concept | Meaning |
|---|---|
| `repo` | Repository identity; conflicts are scoped to one repository |
| `pr_number` | Pull request identity within its repository |
| `path ownership` | A PR's declared write ownership |
| `write_lock.mode` | `write` or `read` |
| `write_lock.paths` | Declared paths covered by the ownership claim |
| `write_lock.owner_pr` | PR number that owns this lock |
| `write_lock.base_sha` | Base commit against which the ownership claim was prepared |
| `write_lock.status` | Lock lifecycle status |
| `overlap(a,b)` | Symmetric ancestor/descendant path overlap |
| `ACTIVE` | A lock currently participating in conflict detection |
| terminal release | `merged`, `closed`, or `lock_released` |
| `WRITE_PATH_CONFLICT` | A write ownership collision |
| `WRITE_LOCK_METADATA_INVALID` | An invalid or incomplete ownership declaration |

Both repositories MUST use the same meanings for these fields, the same overlap semantics, the same terminal states, and the same error-code vocabulary.

The common schema is intentionally independent of either repository's persistence mechanism.

## 3. Repository-specific implementation details

### 3.1 MA

MA currently has:

- `scheduler/work-items.json` as the work-item declaration.
- `scripts/workitem_scheduler.py` as the scheduler implementation.
- `state.json` as the runtime scheduler state ledger.
- Schema 2 state with revision-based compare-and-swap.
- `leases` as temporary work-item execution leases.
- `verify()` as a post-execution integrity check.

MA implementation mapping:

| Shared concept | MA implementation |
|---|---|
| `repo` | Existing `repository` field |
| `pr_number` | Optional work-item field |
| `write_lock` | Optional work-item object |
| `path ownership` | `write_lock.paths` |
| Execution lease | Existing `state.json.leases` |
| Runtime persistence | Existing schema 2 state |
| CAS | Existing `save_state(expected_revision=...)` |

Important distinction:

A scheduler execution lease is not the same object as a PR write lock.

The existing lease TTL is 1800 seconds. PR ownership MUST NOT expire merely because this execution lease expires.

`verify()` remains a post-execution integrity mechanism. It MUST NOT be used as a substitute for acquiring or checking write ownership.

The initial advisory checker reads declarations and does not modify `state.json`.

### 3.2 AIMB

AIMB currently uses:

- `refs/heads/aid-claims/<AID>` as create-only allocation authority.
- `14-ai-development/work-items/registry/work-item-claims.yaml` as a read-only projection.
- `scripts/ci/check_work_item_uniqueness.py` for work-item identity verification.
- `scripts/ci/check_pr_body_path_claims.py` for PR body path declaration verification.
- `14-ai-development/work-items/AID-*/manifest.yaml` for scope declarations and base commit information.

AIMB implementation mapping:

| Shared concept | AIMB implementation |
|---|---|
| Work-item identity authority | `refs/heads/aid-claims/<AID>` |
| Work-item identity projection | `work-item-claims.yaml` |
| Path declaration | PR body and `manifest.yaml` |
| Base commit | `base_commit_sha` |
| Path evidence | `check_pr_body_path_claims.py` |
| Permanent work-item identity reservation | Existing create-only claim rules |

AIMB MUST NOT acquire an MA-style `state.json` lease merely to implement this common specification.

AIMB MUST NOT replace its create-only work-item identity authority with a mutable path-lock ledger.

AIMB's permanent work-item identity reservation and the write-lock lifecycle are separate concepts:

- Work-item IDs remain permanently reserved according to existing AIMB rules.
- Write ownership is released when its PR reaches `merged`, `closed`, or `lock_released`.

Terminal write-lock release MUST NOT release a work-item ID.

### 3.3 Explicit non-equivalence

The following are not interchangeable:

1. Work-item ID uniqueness.
2. PR write-path ownership.
3. Temporary scheduler execution leases.
4. Post-execution diff integrity verification.

A successful check in one category MUST NOT be interpreted as proof that another category passed.

## 4. Canonical data model

The logical node schema is:

```json
{
  "repo": "oahcom/ai-memory-adapter",
  "pr_number": 123,
  "write_lock": {
    "mode": "write",
    "paths": [
      "src/storage/sqlite.rs",
      "docs/architecture"
    ],
    "owner_pr": 123,
    "base_sha": "0123456789abcdef0123456789abcdef01234567",
    "status": "active"
  }
}
