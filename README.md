# AI Memory Adapter

🦀 **Rust-based** memory layer for AI Brain Architecture project.

## Problem

ChatGPT sessions have no persistent memory → context fragmentation → frequent restarts.

## Solution

```
Memory Adapter (Interface)
├── Storage (SQLite + Vector DB)
└── Context Injection (Smart context loading)
```

## Architecture

```rust
pub trait MemoryAdapter {
    async fn store(&self, entry: MemoryEntry) -> Result<EntryId>;
    async fn query(&self, query: &Query) -> Result<Vec<MemoryEntry>>;
    async fn inject_context(&self, session_id: &str) -> Result<Context>;
}
```

## Development

Developed by ChatGPT on remote server `43.138.133.238` following AI-STD-001 spec.

## Tech Stack

- **Language**: Rust 2021 edition
- **Database**: SQLx + SQLite
- **Vector DB**: none by default — SQLite is the only default backend; `qdrant` and `faiss-backend` are explicit opt-in Cargo features (`default = []`)
- **Async Runtime**: Tokio

## Quick Start

```bash
cargo build --release --bin memory-stdio
cargo test
install -d -m 0700 "$HOME/.local/share/ai-memory-adapter"
./target/release/memory-stdio --db "$HOME/.local/share/ai-memory-adapter/memory.sqlite3"
```

The SQLite database parent directory must already exist, be owned by the
service user, and have mode `0700` or stricter. Do not place the database in a
shared directory such as `/tmp`; the adapter fails closed for shared or
foreign-owned parents and for symlink/non-regular database artifacts. The
database and SQLite sidecars (`-wal`, `-shm`, and `-journal`) are secured to
mode `0600`.

The v0.1 contract processes only the first complete JSON request line received
on stdin. A newline terminates the request; EOF also terminates a final
non-empty request line. The process does not wait for stdin EOF after receiving
a complete request line. Any subsequent input is never processed. The client
does not have to close stdin. Each invocation writes exactly one JSON response
line to stdout; diagnostics are written to stderr only.

## Protocol compatibility

See [`docs/integration/EXTERNAL-INTERFACE-CATALOG.md`](docs/integration/EXTERNAL-INTERFACE-CATALOG.md)
for the authoritative index of all passive external interfaces, deployment
statuses, error-code boundaries, and soft-frozen non-external components.

`memory-stdio` supports both the `0.1` request envelope (`store`, `retrieve`,
with durable idempotency in `memory_idempotency` when `request_id` is reused)
and the `0.2` request envelope (`store` [flat/typed], `retrieve` [flat/typed],
`compile_context`, and `get_store_status`).

In `0.2`:
- **Flat v0.2** (`store`, `retrieve`, `get_store_status`) writes to `memories`
  and optional `flat_store_idempotency` (`Dark-Launched (Opt-in)` in SO client;
  current `vm-43-ubuntu` production defaults to `0.1` without capability).
- **Typed v0.2** (`store`, `retrieve`) validates typed-memory envelopes and
  persists records with transactional receipts in `typed_memories`,
  `store_receipts`, and `typed_provenance_nodes` (`Passive-Ready (Unwired)` in SO).

Capability-bearing requests are always verified fail-closed (no downgrade) even
when `--require-capability` / `MA_REQUIRE_CAPABILITY=1` is not set. Typed v0.2
`store`/`retrieve`, `compile_context`, `get_store_status`, and flat v0.2
`retrieve(cross_session=true)` always require a verified SO-issued capability;
role labels supplied as ordinary request data are not authorization credentials.

## Read-only integrity audit

```bash
./target/release/memory-stdio audit --db /absolute/path/memory.sqlite3
```

The `audit` subcommand opens the database read-only: it never migrates, never
backfills and never writes. It prints one JSON line and exits `0` when the
database is clean, `1` when integrity problems are found, and `2` when the audit
itself could not run. `audit` reports `content_hash` presence and nullability,
rows with a missing hash, a non-canonical hash format, a hash that does not match
`SHA256(UTF-8 content)`, and duplicate groups scoped to
`(work_item_id, content_hash)`; rows with a `NULL` hash never form a group.

Duplicate hash groups are reported for observability only: they are not an
integrity failure, and the adapter never merges, rewrites or rejects a record
because another record shares its `(work_item_id, content_hash)`.

## Work Item scoped retrieval

A memory may optionally carry a stable `work_item_id` in addition to its
session identifier. Use the Work Item scope when related work continues across
multiple ChatGPT sessions:

```rust
let results = adapter.query(&Query {
    text: "migration design".into(),
    session_id: None,
    work_item_id: Some("WI-123".into()),
    limit: 10,
    threshold: 0.5,
}).await?;

let context = injector.inject_work_item("WI-123", "migration design").await?;
```

When both `work_item_id` and `session_id` are supplied, both filters apply.
Existing databases are migrated with a nullable column; legacy records remain
unscoped and are not returned by a named Work Item query. An omitted Work Item
scope preserves the pre-existing session/global query behavior.

**Rust source compatibility:** this crate is currently pre-1.0 (`0.x`). Adding public fields to `MemoryEntry` and `Query` is source-breaking for downstream code that constructs these structs with exhaustive struct literals; those callers must add `work_item_id`. Serde defaults preserve compatibility with older serialized data, not Rust source code.
<!-- multi-repo-release-train: phase-c-auto-squash-verified -->
