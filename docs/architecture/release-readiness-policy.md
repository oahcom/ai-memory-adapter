# Release Readiness Policy

**Status:** Accepted — Release readiness gate deferred

**Decision date:** 2026-12-01

**Scope:** `oahcom/ai-memory-adapter`

## 1. Decision

The repository MUST NOT claim that release readiness is mechanically
verified until a release process and its verification contract have been
explicitly defined.

At the current stage, the repository does not have a release workflow,
release artifact contract, changelog policy, or a complete release
versioning policy.

Consequently, introducing a script named `release_readiness.py` or a
CI job named `release-readiness` would create a verification claim that
the available evidence cannot support.

This decision defers implementation of a release readiness gate.

It does not assert that the repository is ready to release.

It does not assert that the repository is unsafe to release.

It records that release readiness is currently undefined and therefore
cannot be established by a meaningful mechanical gate.

## 2. Current repository evidence

The following facts establish the basis for this decision.

### 2.1 Package and protocol versions

The Cargo package currently declares:

- Package name: `ai-memory-adapter`
- Package version: `0.1.0`
- Rust edition: `2021`

The typed-memory integration contract is version `v0.2`.

The compiler implementation independently declares:

- `COMPILER_VERSION = "0.2.0"`

These are distinct version domains.

The package version, protocol contract version, and compiler
implementation version MUST NOT be required to have numerically
identical values.

A difference between these versions is a recordable fact, not
inherently a release failure.

Future release policy MUST define the compatibility and increment
rules for each version domain independently.

### 2.2 Memory-stdio operation inventory

The v0.2 contract defines exactly two memory-stdio operations:

- `store`
- `retrieve`

The implementation enforces the same operation inventory.

The contract explicitly prohibits additional memory-stdio operations
under protocol v0.2.

This is an existing contract/implementation consistency property.

This decision does not introduce another operation inventory,
duplicate the existing contract, or change the operation allowlist.

### 2.3 SQLite schema migration

Schema initialization and migration logic are currently implemented
inside `src/storage/sqlite.rs`.

The implementation uses transactional schema initialization, including:

- `BEGIN IMMEDIATE`
- `COMMIT`
- `ROLLBACK`

Schema changes include `CREATE TABLE IF NOT EXISTS`,
`PRAGMA table_info`, and conditional `ALTER TABLE ... ADD COLUMN`.

The current implementation does not expose a global schema version
through `PRAGMA user_version` or a `schema_migrations` table.

The existence of transactional SQL statements does not independently
prove that every historical migration path is reversible or safe.

A future release readiness policy MUST define how migration
compatibility is established and tested.

### 2.4 Migration regression coverage

The current evidence does not establish dedicated regression coverage
for the v0.1-to-v0.2 migration path.

In particular, the current test tree has no matches for the
`engineering_memor` search term.

This is a recorded verification gap.

It MUST NOT be represented as a successful migration test result.

It is not addressed by this policy-only change.

### 2.5 CI test-count assertion

The existing CI workflow contains a repeated-test assertion expecting:

`419 passed / 0 failed / 2 ignored`

This is a test-suite cardinality assertion, not a release readiness
contract.

The expected count can change when tests are added or removed.

A future CI governance change may address the stability of this
assertion independently.

This policy does not modify the assertion or its expected count.

### 2.6 Release documentation

The current repository does not contain:

- `CHANGELOG.md`
- A `VERSION` file
- A release-notes document
- A defined release workflow

This absence is evidence that a release documentation policy has
not yet been established.

This decision does not create a changelog without first defining
its ownership, format, and update rules.

## 3. Version-domain policy

The following version domains are independent:

| Version domain | Current source | Current value |
|---|---|---|
| Cargo package | `Cargo.toml` | `0.1.0` |
| Protocol contract | `docs/integration/session-ops-contract-v0.2.md` | `v0.2` |
| Compiler implementation | `src/context/compile.rs` | `0.2.0` |

Numerical equality between these values is not required.

Future release checks MUST evaluate each version domain against
its own explicitly approved compatibility and increment policy.

A release gate MUST NOT fail solely because these version values
differ.

## 4. Deferred release readiness requirements

The following requirements are not claimed to have passed.

They are candidate requirements for a future, explicitly defined
release verification contract.

### 4.1 Contract and implementation consistency

A future gate SHOULD verify that the operation inventory declared
by the protocol contract matches the implementation allowlist.

The contract parser must be anchored to the operation inventory
section and its first table.

The implementation parser must recognize the actual dispatch
allowlist.

Unrecognized source-code forms MUST fail closed rather than
silently producing an empty or partial operation inventory.

### 4.2 Schema migration verification

A future gate MUST distinguish between:

- Structural evidence that migration code exists.
- Evidence that migration transactions are correctly implemented.
- Regression tests proving migration behavior.
- Compatibility tests against previously persisted databases.

Finding `BEGIN IMMEDIATE`, `COMMIT`, and `ROLLBACK` in source text
alone MUST NOT be treated as proof of migration safety.

### 4.3 Migration regression tests

A future release policy MUST define the supported historical
database states and require regression tests for the supported
upgrade paths.

The tests must exercise actual migration behavior rather than
merely assert that migration-related identifiers exist.

Missing required migration regression coverage MUST be a release
blocker once this requirement is formally adopted.

### 4.4 Release notes

A future release policy MUST define:

- The authoritative release-notes location.
- The required contents of a release entry.
- Which changes require release-note entries.
- Who is responsible for maintaining release notes.
- How release notes correspond to the package version being released.

A changelog file MUST NOT be treated as sufficient evidence of
release readiness merely because it exists.

### 4.5 CI test stability

The release policy SHOULD distinguish test-suite execution
success from hard-coded test-count stability.

Changes to test counts MUST be handled through an explicit CI
governance policy rather than being implicitly interpreted as
release failures.

## 5. CI integration decision

No release readiness CI workflow or job is introduced by this
decision.

The existing required context remains unchanged.

The repository's required context remains:

`test`

This decision does not modify:

- `.github/protection-baseline.json`
- `.github/workflows/ci.yml`
- `.github/workflows/carrier-registry.yml`
- `docs/governance/carrier-registry.json`

No new required context is created.

No existing CI check is reclassified as a release readiness check.

## 6. Conditions for reopening this decision

A release readiness implementation may be proposed when the
repository has explicitly defined:

1. The release target and the authoritative release artifact.
2. The package versioning and protocol compatibility policies.
3. The supported database migration compatibility window.
4. The required migration regression test coverage.
5. The release-notes ownership and maintenance policy.
6. The expected release verification contract.
7. The relationship between release verification and required CI
   contexts.

A future implementation MUST derive its checks from these
approved requirements.

It MUST NOT equate textual source-code matches with behavioral
verification.

It MUST fail closed when a required source artifact is absent,
empty, malformed, or uses an unsupported representation.

## 7. Non-goals

This decision does not:

- Change the Cargo package version.
- Change the protocol contract version.
- Change the compiler version.
- Change the memory-stdio operation inventory.
- Change SQLite schema or migration implementation.
- Add migration tests.
- Add a global database schema version.
- Create `CHANGELOG.md`.
- Modify CI workflows.
- Change required contexts.
- Modify carrier governance policy.
- Assert that a release has passed readiness verification.

## 8. Acceptance interpretation

The roadmap acceptance statement "release readiness check passed"
MUST NOT be marked complete based solely on this document.

This document records a policy decision to defer the gate.

The roadmap item remains blocked until a release verification
contract has been defined and an implementation has demonstrated
that contract's required checks.

A policy decision is not a substitute for a passing release gate.
