# AI Memory Adapter (MA) External Interface Catalog

- **Document Role:** Normative top-level index of all external interfaces exposed by `oahcom/ai-memory-adapter`
- **Catalog Version:** `1.0`
- **Verified Code Baseline:** `oahcom/ai-memory-adapter@30406703` (Rust crate `0.1.0`), `oahcom/chatgpt-session-ops@a74c8922`
- **Verified Production Observation (`vm-43-ubuntu`, 2026-12-05):** `so-mcp` invokes `["/srv/chatgpt-session-ops/bin/memory-stdio", "--db", "/var/lib/so-mcp/memory.sqlite3"]` with default `SO_MCP_MEMORY_CONTRACT_VERSION=0.1` and capability enforcement disabled (`--require-capability` not passed; `SO_MCP_MEMORY_CAPABILITY_ENABLED` unset). Only `memory-stdio` is deployed under `/srv/chatgpt-session-ops/bin/`.

---

## 1. Fundamental Architectural Boundary: Active SO vs. Passive MA

`oahcom/chatgpt-session-ops` (SO) and `oahcom/ai-memory-adapter` (MA) form a two-plane engineering system with a strict directional boundary:

1. **SO is the Active Control & Execution Plane.** SO owns time, scheduling, webhooks, outbound network I/O, ChatGPT session lifecycle, GitHub API/Git mutations, credentials, and WorkItem lifecycle authority. SO actively spawns MA processes.
2. **MA is the Passive Memory & Deterministic Evaluation Kernel.** MA must never initiate outbound network requests, call LLMs, hold GitHub/ChatGPT credentials, run background cron loops, or mutate SO WorkItem authority. Every supported external MA interface is passively invoked by an authorized caller and fails closed on invalid input, authorization failure, or storage/integrity errors.
3. **Memory is Context, Never Authority.** MA stores and compiles engineering memory and evaluates deterministic rules over caller-supplied evidence. Authoritative engineering truth belongs to SO's transactional database, real Git commits, and verified CI results.

---

## 2. Lifecycle & Deployment Status Taxonomy (Four-State)

To prevent documentation drift and false assumptions during orchestration or review, every component in this catalog uses a **four-state** status label (three active-interface readiness tiers plus one explicit non-external exclusion state):

- **`Live`:** Implemented on `main`, wired into SO, and actively running in production (`vm-43-ubuntu`).
- **`Dark-Launched (Opt-in)`:** Implemented and tested on `main` (and wired in SO client code), but disabled by default or not yet enabled in production environment configuration.
- **`Passive-Ready (Unwired)`:** Implemented as a passive MA binary/library with tests on `main`, but currently has zero production callers in SO (`0` code references in SO `src/`, `scripts/`, `deploy/`).
- **`Non-External / Soft-Frozen`:** Present in the MA repository for historical compatibility, offline CI diagnostics, or pinned cross-repo contract tests, but **not** a supported external production interface for SO. Do not add new SO production dependencies on these components.

---

## 3. Supported Passive External Interface Domains (Four-Domain Division of Labor)

MA provides four substantive passive capability domains. Only Domain 1 (v0.1 path) is currently `Live` in production; Domains 2–4 represent MA's passive deterministic engines available for deliberate future SO wiring.

| Domain | Binary / Library Entry | Transport & Framing | Auth / Capability | Primary Storage / Authority | Current Status | Normative Sub-Contract |
|---|---|---|---|---|---|---|
| **1. Memory & Context Compilation** | `memory-stdio` (`src/bin/memory-stdio.rs`, `src/bin/memory_stdio/`) | One-shot JSON-over-stdin/stdout (1 LF-terminated request line -> 1 JSON response line; diagnostics on stderr only). Flags: `--db`, `--require-capability`, `--capability-key-file`. Envs: `MA_SQLITE_PATH`, `MA_REQUIRE_CAPABILITY`, `MA_CAPABILITY_KEY_FILE`. Subcommand: `audit`.<br>**Operations:** v0.1 (`store`, `retrieve`); v0.2 (`store` [flat/typed], `retrieve` [flat/typed], `compile_context`, `get_store_status`). | **Always verified if supplied (no downgrade):** any request carrying `capability` is strictly verified fail-closed (`CAPABILITY_KEY_UNAVAILABLE` if key missing/unreadable).<br>**v0.1 & flat v0.2 (`store`, `retrieve` with `cross_session=false`):** capability optional unless `--require-capability` / `MA_REQUIRE_CAPABILITY=1` is set.<br>**Always required:** typed v0.2 `store`/`retrieve`, `compile_context`, `get_store_status`, and flat v0.2 `retrieve(cross_session=true)`.<br>**Key encoding & file hardening:** SO `main@a74c8922` (SO #393) loads `SO_MCP_MEMORY_CAPABILITY_KEY_FILE` via `load_capability_key_file` (absolute path, POSIX `O_NOFOLLOW | O_NONBLOCK`/owner/`0600`, 32–4096 bytes, accepting both >=32-byte raw binary and >=64-char ASCII hex). On MA `main@30406703` (MA #177), `--capability-key-file` / `MA_CAPABILITY_KEY_FILE` now enforces symmetric `read_capability_key_file` hardening (absolute path, Unix `O_NOFOLLOW | O_NONBLOCK`/owner/`0600`, 32–4096 bytes, and identical raw/ASCII-hex decoding), so SO and MA can share the same `0600` key file in either format. | MA SQLite (`src/storage/sqlite/`):<br>• **v0.1:** `memories`, `memory_idempotency`<br>• **v0.2 flat:** `memories`, `flat_store_idempotency`<br>• **v0.2 typed (`store`/`retrieve`):** `typed_memories`, `store_receipts`, `typed_provenance_nodes`<br>• **`compile_context` read path (known split):** reads `engineering_memories` via `StructuredMemoryStore::load_for_role` (`src/storage/structured.rs`), **not** `typed_memories`; `memory-stdio` never writes `engineering_memories` (see §5.1 #4). | **v0.1:** `Live` (`vm-43-ubuntu`)<br>**v0.2 flat (`store`, `retrieve`, `get_store_status`) + Capability:** `Dark-Launched (Opt-in)` (wired in SO client, default off)<br>**v0.2 typed (`store`, `retrieve`) & `compile_context`:** `Passive-Ready (Unwired)` (0 SO client callers) | `docs/integration/session-ops-contract-v0.1.md`<br>`docs/integration/session-ops-contract-v0.2.md` |
| **2. Session Rotation StatePack** | `ma-rotate` (`src/bin/ma-rotate.rs`) | CLI flags (`--db`, `--work-item`, `--session`, `--policy`, `--check`, `--observe`, `--emit-prompt`). No stdin/network/Git I/O. | Caller-mediated local invocation (no standalone SO capability wiring yet). | MA SQLite (`rotation_state_packs`, `rotation_state_pack_parts`). SO owns rotation trigger policy & new session creation; MA owns durable StatePack integrity. | `Passive-Ready (Unwired)` (0 SO callers; SO `session_rotation.py` forwards `state_pack_id`/`state_pack_hash` as opaque inputs to `session_retirement.py`) | `docs/integration/session-rotation-v0.1.md` |
| **3. Convergence Control Gate** | `convergence-gate` (`src/bin/convergence-gate.rs`), `convergence-intake` (`src/bin/convergence-intake.rs`) | CLI flags & local JSON/SQLite artifacts. `convergence-gate`: positional `<input>` JSON event file plus optional paired `--db` and `--work-item-id`, and `--action-log`. `convergence-intake`: `--snapshot-dir`, `--output`, `--since`, `--until`. Pure offline deterministic evaluation; no network/LLM. | Local offline validator (no SO capability wiring). | MA SQLite (`convergence_events`, `convergence_evaluation_state`, `convergence_fix_rounds`, `convergence_fingerprints`, `convergence_fingerprint_occurrences`, `convergence_fuses`). | `Passive-Ready (Unwired)` (used by MA CI `convergence-capture.yml`, 0 SO callers) | `docs/architecture/convergence-control.md`<br>`docs/architecture/convergence-control-contract-v1.json`<br>`docs/architecture/convergence-intake-contract-v1.json` |
| **4. Fenced Publish & Merge-Receipt Validation** | Rust library (`src/sandbox_broker.rs`, `src/loop_closure/`) | In-process deterministic Rust evaluator (`evaluate_publish`, `observe_merge_receipt_with_research`, `validate_merge_receipt_research`). Pure functions over caller-supplied observations; no network, Git, or GitHub SDK. | Evaluates caller-supplied fencing tokens, leases, exact HEAD SHA, and independent reviewer identity/session separation. | Stateless rule validation (when separated from `broker_store.rs` and `publish_executor.rs`). Authoritative WorkItem & GitHub state belong to SO/GitHub. | `Passive-Ready (Unwired)` (library & dry-run tests only; 0 SO callers) | `docs/architecture/loop-closure.md`<br>`docs/architecture/loop-driver-broker-contract.md` |

### 3.1 Process Exit Codes, Storage Permissions & Error Layering (`memory-stdio`)

Callers (including SO `MemoryAdapterClient`) must never conflate process exit codes with application-level JSON errors (SO maps any non-zero exit code to `ADAPTER_CRASHED`, while preserving `error.code` on exit `0`):

- **Request Mode — Exit `0`:** Request was parsed and processed; caller **must** inspect JSON `ok` (`true` vs `false`). Storage-permission failures (Unix-only fail-closed checks in `sqlite_permissions.rs`: DB parent directory must be owned by `geteuid()` with mode `<= 0700`; DB and `-wal`/`-shm`/`-journal` sidecars must be non-symlink regular files owned by the service user with mode `0600`) are caught lazily by `open_storage()` on `store`/`retrieve`/`get_store_status` and return **Exit `0` + JSON `ok: false, error.code: "STORAGE_ERROR", retryable: false`**; on `compile_context` (which opens SQLite directly via `src/context/wire.rs`), DB open/permission failures return **Exit `0` + JSON `ok: false, error.code: "COMPILE_CONTEXT_FAILED", retryable: false`**.
- **Request Mode — Exit `1`:** Process-level stdin/read failure.
- **Request Mode — Exit `2`:** CLI/configuration argument failure (e.g., missing or non-absolute `--db` path) or stdout write/flush failure.
- **`audit` Subcommand Exit Codes:** `0` = clean, `1` = integrity issues detected, `2` = `AUDIT_FAILED` (including read-only DB open/permission failure).
- **Application Errors & SO Closed Allowlist:** Unknown MA error codes are mapped by SO to `UNKNOWN_ERROR_CODE` (non-retryable) and never silently downgraded to `INTERNAL_ERROR`. **Synced on SO `main@a74c8922` (SO #393):** SO's `KNOWN_ERROR_CODES` (`memory_adapter_protocol.py`) now deduplicates `IDEMPOTENCY_CONFLICT` and includes all 9 MA v0.2/role/compile error codes (`CAPABILITY_ROLE_DENIED`, `VERDICT_SELF_REVIEW_DENIED`, `MERGE_UNAUTHORIZED`, `COMPILE_CONTEXT_INVALID`, `COMPILE_CONTEXT_FAILED`, `INVALID_TYPED_MEMORY`, `UNKNOWN_MEMORY_KIND`, `IDENTITY_CONFLICT`, `NOT_FOUND`).

### 3.2 Identity & Idempotency Boundary

- **`v0.1` `store` (`memory_idempotency`):** MA v0.1 `store` persists transactional idempotency records in `memory_idempotency` keyed by `(request_id, SHA-256 payload_digest)`. Replaying the same `request_id` + payload returns the original `memory_id`; reusing `request_id` with a changed payload returns `IDEMPOTENCY_CONFLICT`. Duplicate rows occur only if the caller generates a fresh `request_id` on retry.
- **`v0.2` flat `store` (`flat_store_idempotency` + `get_store_status`):** Currently wired in SO client (default off). Persists idempotency in `flat_store_idempotency` only when both `idempotency_key` and `payload_digest` are supplied; callers can probe outcome via `get_store_status`.
- **`v0.2` typed `store` (`store_receipts`):** Persists transactional receipts in `store_receipts` bound to `(scope_key, request_id)` and `request_digest`.
- **Non-interchangeable Cross-Layer Keys:** `request_id` (MA call), `event_id` (scheduler), `webhook-id` (SO MCP webhook delivery), and `work_item_id` (SO business scope) are distinct and never interchangeable.

---

## 4. Non-External & Soft-Frozen Components (Explicit Exclusions)

The following binaries, library modules, scripts, workflows, and documents exist in the MA repository for historical reasons, offline CI diagnostics, or pinned cross-repo contract tests. **They are NOT external production interfaces for SO** and must not be treated as a second control plane:

| Component | Original Purpose | Why Excluded from External Passive Contract | Blast-Radius Policy (Why Kept) |
|---|---|---|---|
| `src/bin/merge-receipt-collector.rs` | Read-only GitHub fact collector for loop-closure receipt testing | Violates passive boundary by invoking `gh` CLI directly; external fact collection belongs to active SO. | Soft-frozen (`tests/loop_closure.rs` references it; 0 SO refs). Do not wire into SO. |
| `src/bin/loop-driver.rs`, `src/loop_driver.rs` (`src/loop_driver/`), `src/bin/loop-dispatcher.rs`, `src/loop_dispatch.rs` | Early self-loop event driver & durable one-hop dispatcher (`loop_event_outbox`, `loop_delivery`, `loop_work`, `loop_decision_request`) | `loop-driver` invokes `git` and external `delivery_cmd` directly; duplicates SO's active orchestration/outbox plane (`events_store/`). | Soft-frozen (referenced by 10 MA docs/contracts; 0 SO runtime callers). |
| `src/broker_store.rs` & `src/publish_executor.rs` | Prototype SQLite outbox/authority store (`work_item_authority`, `publish_outbox`) and `AllowlistedCommandExecutor` | `broker_store.rs` duplicates SO's WorkItem DB (`authority.py`); `publish_executor.rs` executes external commands via `Command::new`. | Soft-frozen for offline/dry-run tests only; SO remains sole WorkItem & publish execution authority. |
| `scripts/workitem_scheduler.py` (`scripts/scheduler_*.py`) & `scheduler/` | Deterministic DAG/lease/event ledger (`scheduler/work-items.json`, `state.json`) | Active scheduler & independent ledger overlapping with SO WorkItems. | **Do not delete:** referenced across MA CI/docs and pinned by SO's `integration/cross_repo_contract/test_cross_repo_contract.py` & CI. Treat strictly as pinned contract-test & repo-local diagnostic tooling. |
| `.github/workflows/ma-scheduler.yml`, `workitem-scheduler-tick.yml`, `carrier-registry.yml`, `convergence-capture.yml` & `scripts/ma_scheduler.py`, `convergence_capture.py`, `loop_status*.py`, `ma_state_ref_probe.py` | MA repo-local CI governance, 15-min diagnostic tick, GitHub API capture (`urllib.request`), and remote `git` ref probing | Active scheduled workflows and outbound GitHub/Git network scripts outside MA's passive boundary. | Non-external MA repo-local CI/diagnostic tooling only; 0 SO runtime refs. |
| `docs/integration/hop-protocol-v0.1.md` (8,598 lines) | Detailed SO-MA-HOP/0.1 protocol specification | Not wired into SO production runtime (0 SO refs). | Reference/draft archive; superseded as top-level entry by this Catalog. |
| `docs/integration/rmc-mcp-oauth-deployment-v0.1.md` | RMC MCP OAuth deployment notes | Infrastructure deployment note outside MA's passive interface scope. | Non-contract operational reference (0 refs). |

---

## 5. Known Code-vs-Contract Deviations & Anti-Drift Rules

### 5.1 Known Code-vs-Contract Deviations (`memory-stdio` vs `session-ops-contract-v0.2.md`)

To prevent false assumptions before v0.2 production cutover, four verified deviations between current `memory-stdio` code (L0) and the pinned `docs/integration/session-ops-contract-v0.2.md` (L1) are explicitly recorded here:

1. **Additional v0.2 wire operations:** `memory-stdio` exposes `compile_context` and `get_store_status` on the stdio wire, whereas `session-ops-contract-v0.2.md` §9.1/§9.3 specifies `compile_context` as an internal Rust library API only.
2. **Typed v0.2 envelope nesting:** `memory-stdio` nests typed `scope`/`memory` under top-level `payload`, whereas `session-ops-contract-v0.2.md` §9.2 specifies top-level `scope`/`memory` without a `payload` wrapper.
3. **Flat v0.2 transitional idempotency fields:** `memory-stdio` and SO `memory_adapter_ops.py` use `idempotency_key` + `payload_digest` (`flat_store_idempotency`), which `session-ops-contract-v0.2.md` §9.4/§9.5 marks as deprecated in favor of `request_id` + `request_digest` + `scope_key` (`store_receipts`).
4. **Table-level read/write split on `compile_context`:** `memory-stdio` v0.2 typed `store` writes to `typed_memories`, whereas `compile_context` (`src/context/wire.rs` -> `StructuredMemoryStore::load_for_role` in `src/storage/structured.rs`) reads from `engineering_memories`. Enabling `compile_context` for SO requires aligning its storage backend with `typed_memories` first.

### 5.2 Anti-Drift Rules

1. **Code is L0 Truth; Catalog is L1 Index.** Any PR that adds/removes a `memory-stdio` operation, changes default capability enforcement, or wires a `Passive-Ready` domain (`ma-rotate`, `convergence-gate`, `sandbox_broker`) into SO must update this Catalog in the same PR.
2. **Preserve `session-ops-contract-v0.2.md` Pinning.** Changes to `docs/integration/session-ops-contract-v0.2.md` must stay synchronized with SO's `integration/cross_repo_contract/ma_contract_pin.json` (`check_ma_contract_freshness.py`).
3. **No Silent Promotion.** Promoting an interface from `Dark-Launched` or `Passive-Ready` to `Live` requires verified production observation (e.g., `vm-43-ubuntu` runtime config and health check), never unit-test status alone.
