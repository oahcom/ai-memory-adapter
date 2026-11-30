# Convergence Intake v1 — Delivery

## Verification

Run from the repository root on Rust 2021:

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo test --test convergence_intake
cargo test --test convergence_gate
```

Expected results:

- `cargo fmt --check`: exit 0.
- `cargo clippy --all-targets -- -D warnings`: exit 0 with no warnings.
- `cargo test`: exit 0.
- `cargo test --test convergence_intake`: 7 tests passed.
- `cargo test --test convergence_gate`: all existing 7 gate tests passed.

These are expected results, not a claim that commands were executed in the
authoring environment. The implementation must be compiled and verified in the
target worktree before merge.

## CLI contract

```powershell
cargo run --bin convergence-intake -- `
  --snapshot-dir .\snapshot `
  --since 2026-11-30T00:00:00Z `
  --until 2026-11-30T23:59:59Z `
  --output .\target\convergence-input.json
```

Exit codes:

| Code | Meaning |
|---:|---|
| 0 | Complete intake generated |
| 1 | Invalid or contradictory input |
| 2 | Required evidence incomplete |

For exit code 2, the output is fail-closed and contains an empty event list.
Passing that file to `convergence-gate` must produce gate exit code 2.

## Staged commits

1. `feat(convergence): define intake v1 snapshot contract`
   - Add the versioned JSON contract and intake architecture document.
2. `feat(convergence): add deterministic offline intake`
   - Add `convergence_intake` and register the public library module.
3. `feat(convergence): add intake CLI and regression tests`
   - Add the CLI and integration tests.
4. `docs(convergence): document intake verification and delivery`
   - Add this delivery record.

Keep `src/convergence.rs` unchanged. No Cargo dependency additions are part of
this change.

## PR title

`feat(convergence): add deterministic offline intake v1`

## PR body

### Summary

- Add Convergence Intake v1 to transform local repository evidence snapshots
  into convergence-gate event input.
- Add a command-line entry point and integration coverage.

### Contract

- Define the snapshot schema, inclusive caller-supplied UTC time window,
  event fields, evidence artifact, finding identity, and fingerprint version.
- Preserve transition journal order for equal timestamps.
- Select the latest check run for each `(name, head_sha)` pair.

### Boundary

- Offline and deterministic: no network, system clock, randomness, subprocess,
  or new Cargo dependencies.
- Do not modify convergence gate semantics or `src/convergence.rs`.
- Do not infer missing transition history or fabricate reviewer independence.
- Missing annotation captures fail closed as INCOMPLETE.

### Tests

- Fingerprint stability and golden-vector coverage.
- Missing annotation capture produces INCOMPLETE and a fail-closed gate input.
- BOUNDED_FIX rejects changed paths outside the frozen finding path set.
- Latest successful rerun supersedes an older failed run.
- Equal-timestamp transitions preserve source order.
- Generated artifact references hash the exact evidence bytes.

### Verification

Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test`, `cargo test --test convergence_intake`, and
`cargo test --test convergence_gate`.

### Risk

The intake depends on a complete local snapshot and an explicit transition
journal. It intentionally reports INCOMPLETE rather than inferring evidence
that was not captured. The gate remains the authority for convergence decisions.
