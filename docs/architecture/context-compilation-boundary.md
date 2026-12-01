# ADR: Context Compilation Boundary

- ADR ID: ADR-MA-CC-001
- Status: Accepted
- Date: 2026-12-01
- Scope: ai-memory-adapter
- Protocol: SO–MA v0.2
- Contract document revision: v0.2.1

## 1. Decision

MA context compilation is an internal Rust library capability.

The authoritative compilation interface is:

`ContextCompiler::compile(CompileRequest, &StructuredPrincipal) -> AdapterResult<CompileResult>`

Compilation MUST remain an in-process library operation.

It MUST NOT be exposed through:

- A new memory-stdio operation.
- An additional action in the existing `retrieve` operation.
- A compilation request or response envelope.
- A standalone compile CLI.
- A standalone compilation binary.

The existing `loop-driver` integration is the reference production integration pattern.

## 2. Context

MA already provides:

- `src/context/compile.rs`
- `ContextCompiler<'a>`
- `CompileRequest`
- `CompileBudget`
- `CompileAnchors`
- `CompileResult`
- `COMPILER_VERSION = "0.2.0"`

The compiler performs the authorized storage retrieval, role-specific filtering, deterministic ordering, whole-record CharBudget admission and compilation hashing.

The compiler returns a typed result directly to its caller.

The existing production caller in `src/bin/loop-driver.rs` constructs a `StructuredMemoryStore`, creates a `ContextCompiler`, invokes `compile()`, and incorporates the serialized result into the prompt delivered to ChatGPT.

This is already a complete in-process integration path. It does not require a memory-stdio compilation request.

## 3. Contract interpretation

### 3.1 §6.2 is authoritative

Contract §6.2 establishes the following requirements:

1. Context compilation is an internal MA library capability.
2. No `compile_context` request or response envelope exists.
3. The caller obtains eligible records through an authorized retrieval path.
4. The compiler applies role-specific allowlist projection.
5. The compiler applies CharBudget admission rules.
6. The internal API returns a typed compiled result.
7. The result is not a protocol response envelope.
8. Compilation MUST NOT be exposed as a memory-stdio operation.

These requirements govern the compilation boundary.

### 3.2 §9.1 defines the complete wire inventory

The memory-stdio operation inventory remains exactly:

- `store`
- `retrieve`

The existence of an internal library function does not authorize a new action within either wire operation.

In particular, the requirement that new wire capabilities use existing operations does not mean that every internal library capability must be converted into a wire capability.

The operation inventory and the internal library API are separate architectural surfaces.

### 3.3 §9.3 is limited to wire capabilities

The frozen typed-memory tool surface contains seven wire capabilities.

`compile_context` is not one of those capabilities.

The previous mapping of `compile_context` to `retrieve` was incorrect because it implied that a compilation request and compiled response could be transported through the retrieve envelope.

That mapping is withdrawn.

The internal Rust compilation API remains available under §6.2.

### 3.4 §18 WI-06 is implementation work, not protocol authorization

WI-06 MUST describe implementation and verification of the internal compilation API.

Its expected file changes MUST NOT include `src/bin/memory-stdio.rs` for the purpose of implementing compilation.

WI-06 MUST NOT create a second compilation implementation or duplicate the existing compiler.

## 4. Why compilation does not belong in memory-stdio

### 4.1 Compilation is not ordinary retrieval

Retrieval obtains eligible records under an authorized scope.

Compilation performs additional semantic operations over those records:

- Role-specific projection.
- Deterministic ordering.
- Deduplication.
- Mandatory-record handling.
- Whole-record budget admission.
- Compilation metadata generation.
- Deterministic content hashing.

A retrieval response and a compiled context are different semantic products.

Putting compilation into the retrieve response would conflate these products and make the wire contract responsible for behavior already owned by the internal compiler.

### 4.2 Authorization belongs at the compilation boundary

The compiler receives a `StructuredPrincipal` and performs its authorized retrieval path.

This preserves a single implementation boundary for authorization and role-specific compilation.

A wire-level compilation action would require a separate definition of how the principal, role, budget and compilation constraints are authenticated and transferred.

No such envelope is defined by §6.2.

Creating one through `retrieve` would introduce an undocumented authorization and serialization boundary.

### 4.3 Determinism belongs to the library result

The compiler produces deterministic content and metadata from its authorized input and constraints.

`CompileResult` is a typed Rust result, not a serialized protocol result.

The internal caller can inspect, transform or serialize that result according to its own integration requirements.

The memory-stdio response contract does not need to acquire compilation-specific fields.

### 4.4 The existing integration is sufficient

`loop-driver` already demonstrates that compilation can occur before prompt delivery.

The compilation result is serialized into the prompt without requiring a memory-stdio compilation operation.

This architecture avoids duplicating compiler behavior in a second execution path.

## 5. SO integration boundary

SO is the protocol consumer and owns WorkItem lifecycle, session identity, role assignment and dispatch.

MA owns typed-memory persistence, authorized retrieval and deterministic compilation.

The current Python `MemoryAdapterClient` communicates with MA through the JSONL memory-stdio protocol.

That client MUST NOT invoke `compile_context`.

The current client operation inventory MUST remain limited to `store` and `retrieve`.

If SO later requires direct access to a compiled result, it MUST introduce a separately designed integration boundary that invokes the MA Rust library in process.

Permitted architectural directions include:

1. A native integration component linked against the MA Rust library and callable from SO through an explicitly designed native interface.
2. A Rust integration host owned by the relevant orchestration component that links the MA library and returns a typed compilation result to its in-process caller.

Such an integration MUST preserve the MA compiler's authorization, role-projection, deterministic ordering and budget rules.

It MUST NOT implement compilation independently in Python.

It MUST NOT disguise compilation as a memory-stdio `retrieve` action.

It MUST NOT add a memory-stdio operation.

The existing `loop-driver` path remains valid and does not require this additional integration.

Any future SO-facing native interface requires its own contract and security review. This ADR does not define a new SO wire protocol or native ABI.

## 6. Compatibility

This decision preserves:

- The v0.1 protocol and its existing semantics.
- The v0.2 JSONL framing.
- The exact memory-stdio operation inventory.
- Existing `store` and `retrieve` request and response envelopes.
- Existing error behavior for unsupported operations.
- The existing internal Rust compiler API.
- Existing `loop-driver` prompt integration.

No third-party dependency is required.

No database migration is required.

No new binary is required.

No Rust source change is required to establish this decision.

## 7. Required contract changes

The v0.2.1 erratum MUST:

1. Preserve §6.2 as the authoritative compilation definition.
2. Remove `compile_context` from the §9.3 frozen wire capability table.
3. Change the §9.3 capability count from eight to seven.
4. Explicitly state that `compile_context` is not a `retrieve` payload action.
5. Remove the `src/bin/memory-stdio.rs` expectation from WI-06.
6. State that WI-06 concerns the internal Rust API.
7. Preserve the two-operation inventory in §9.1.
8. Preserve the existing unsupported-operation behavior.
9. Record this decision in §17.

## 8. Verification requirements

The following existing regression test is authoritative for the negative wire requirement:

`tests/stdio_protocol.rs::unsupported_operation_is_version_independent`

It MUST continue to verify that:

- `compile_context` is rejected under contract version `0.1`.
- `compile_context` is rejected under contract version `0.2`.
- The error code is `INVALID_OPERATION`.
- The error message is exactly `unsupported operation: compile_context`.

The existing compiler tests remain responsible for compilation behavior.

The existing loop-driver integration remains responsible for demonstrating in-process prompt delivery.

No new Rust test is required solely to establish this documentation-only ADR.

## 9. Final invariant

The architecture has two distinct surfaces:

**Wire surface**

`memory-stdio -> store | retrieve`

**Internal compilation surface**

`authorized Rust caller -> ContextCompiler::compile() -> CompileResult`

These surfaces MUST remain distinct.

No implementation, documentation or SO client change may interpret the internal compilation API as authorization to extend the memory-stdio operation inventory.
