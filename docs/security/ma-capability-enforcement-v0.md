# MA Local Capability Enforcement Policy v0

## Status

This document defines a local deployment security policy for
`memory-stdio`.

The SO–MA memory contract v0.1 remains unchanged.

This policy does not upgrade the SO–MA contract to v0.2. It does not
authorize SO to claim that capability enforcement is active unless
the deployment explicitly enables mandatory mode and provisions the
verification key.

Production enablement remains blocked pending:

1. SO-side capability issuance using the canonical format below.
2. SO/MA independent signing and verification interoperability tests.
3. SO#2 decision record.
4. MA#23 decision record.
5. Independent review of key provisioning and rotation.
6. Independent Reviewer workflow and deterministic Merge Gate.

## Enforcement modes

### Legacy-compatible mode

This is the default mode.

- Requests without a `capability` field retain the original v0.1
  execution path.
- Requests containing a `capability` field must pass all capability
  checks. An invalid or unverifiable capability never falls back to
  legacy execution.
- A capability-bearing request fails closed if its verification key
  is unavailable.

This mode preserves v0.1 compatibility. It does not claim that every
request is capability-authorized.

### Mandatory capability mode

Enable mandatory mode using either:

- `--require-capability`
- `MA_REQUIRE_CAPABILITY=1`

The two settings have OR semantics. Either one enables mandatory
mode. Other environment variable values do not enable it.

In mandatory mode:

- Every v0.1 request must contain a `capability` property.
- A missing property is rejected with `CAPABILITY_MISSING`.
- A present capability must pass signature, issuer, audience,
  expiration, depth, operation, WorkItem and Session checks.
- No request can fall back to legacy execution.

The verification key is still configured separately using
`--capability-key-file <absolute-path>` or `MA_CAPABILITY_KEY_FILE`.

The key path is checked and opened only when a request actually
contains a capability. An uncredentialed legacy request does not
depend on key-path validity.

## Key provisioning

The verification key is read from exactly one of:

- `--capability-key-file <absolute-path>`
- `MA_CAPABILITY_KEY_FILE`

The command-line argument takes precedence.

The key file must contain at least 32 bytes of secret key material.

The key must not be:

- included in request JSON;
- written to logs;
- included in error messages;
- committed to source control;
- exposed to Worker-writable paths.

The deployment operator is responsible for filesystem permissions,
rotation, backup and protection against local process compromise.

## Capability claims

The signed capability contains:

- `capability_id`: unique capability identifier;
- `issuer`: required literal `SO`;
- `audience`: required literal `ma.memory-adapter`;
- `subject`: non-empty stable logical principal identifier assigned
  by SO;
- `role`: authorization role;
- `work_item_ids`: authorized WorkItem identifiers;
- `session_ids`: authorized Session identifiers;
- `operations`: authorized MA operation names;
- `expires_at`: Unix timestamp in seconds;
- `max_spawn_depth`: maximum permitted spawn depth;
- `current_spawn_depth`: depth asserted by the issued capability;
- `signature`: lowercase hexadecimal HMAC-SHA256.

Unknown capability fields are rejected.

The issuer and audience are checked after signature verification.
The subject must be non-empty and is included in the signed bytes.

### Subject semantics and limitation

`subject` identifies the logical SO-assigned principal to which the
capability was issued. It is a signed claim, not proof of the identity
of the process presenting the request.

MA does not authenticate the calling OS process or independently
resolve the subject against an SO identity registry.

The actual resource isolation enforced by MA is the signed
`work_item_ids` and `session_ids` allowlist. A subject claim does not
replace either allowlist.

HMAC proves possession of the shared signing key. It does not prove
that the caller is the subject named in the capability.

## Canonical signing bytes: MA-CAPABILITY-V1

The signature is HMAC-SHA256 over a versioned binary representation.
JSON serialization is not part of the signing protocol.

All multi-byte integers use unsigned big-endian encoding.

Encoding primitives:

- `string`: `u64` byte length followed by the UTF-8 bytes;
- `string list`: `u64` item count followed by each encoded string;
- `u64`: exactly 8 bytes, big-endian;
- `u8`: exactly 1 byte.

The canonical byte sequence is:

1. Domain separator: ASCII bytes `MA-CAPABILITY-V1` followed by
   one NUL byte (`00`).
2. `capability_id` as `string`.
3. `issuer` as `string`.
4. `audience` as `string`.
5. `subject` as `string`.
6. `role` as `string`.
7. `work_item_ids` as `string list`.
8. `session_ids` as `string list`.
9. `operations` as `string list`.
10. `expires_at` as `u64`.
11. `max_spawn_depth` as `u8`.
12. `current_spawn_depth` as `u8`.

The `signature` field is excluded.

The signature is the 32-byte HMAC-SHA256 digest, represented as
exactly 64 lowercase ASCII hexadecimal characters. Uppercase
hexadecimal is invalid.

SO and MA must implement this byte layout independently and verify
the same fixed test vectors before production enablement. The MA
implementation's own unit test is not SO/MA interoperability evidence.

## Roles and resource scope

Worker:

- `memory.store`
- `memory.retrieve`
- `memory.retrieve_cross_session` (explicit additional permission required
  for WorkItem-wide cross-session retrieval)
- WorkItem scope limited by `work_item_ids`
- Session scope limited by `session_ids`

Reviewer:

- `memory.retrieve`
- `memory.retrieve_cross_session` (explicit additional permission required
  for WorkItem-wide cross-session retrieval)
- WorkItem scope limited by `work_item_ids`
- Session scope limited by `session_ids`
- `memory.store` denied

Coordinator:

- no memory operation is granted by this policy

MergeGate:

- not implemented by memory-stdio;
- must be implemented as a separate deterministic service.

For every capability-authorized `store` or `retrieve` request:

1. `payload.work_item_id` must be in `work_item_ids`;
2. `payload.session_id` must be present and non-empty;
3. `payload.session_id` must be in `session_ids`.

Cross-session retrieval has an additional signed permission requirement:

- When `retrieve` sets `payload.cross_session` to boolean `true`, the
  capability must grant both `memory.retrieve` and
  `memory.retrieve_cross_session`.
- Without `memory.retrieve_cross_session`, the request is rejected with
  `CAPABILITY_OPERATION_DENIED`.
- When `cross_session` is omitted, `null`, or `false`, only
  `memory.retrieve` is required.
- A non-boolean `cross_session` value remains an `INVALID_REQUEST`.

WorkItem scope is checked before Session scope. A WorkItem mismatch
returns `CAPABILITY_SCOPE_DENIED`. A missing or unauthorized Session
returns `CAPABILITY_SESSION_DENIED`.

This mandatory Session binding applies only to capability-authorized
requests. Legacy-compatible requests without a capability retain the
existing v0.1 retrieval behavior, including optional `session_id`.

## Denied operations

The following operations are never executed by memory-stdio:

- `session.create`
- `verdict.submit`
- `merge`

A Worker APPROVE verdict is explicitly rejected as
`VERDICT_SELF_REVIEW_DENIED`.

A session cannot perform merge by presenting a capability. Merge
authorization, fencing and GitHub mutation must remain outside
memory-stdio.

## Error codes introduced by this policy

- `CAPABILITY_MISSING`: mandatory mode received a request without
  the capability property.
- `CAPABILITY_SESSION_DENIED`: session_id is missing or outside the
  capability's Session scope.
- `CAPABILITY_ISSUER_DENIED`: issuer is not `SO`.
- `CAPABILITY_AUDIENCE_DENIED`: audience is not
  `ma.memory-adapter`.

Existing capability errors retain their meanings:

- `CAPABILITY_INVALID`
- `CAPABILITY_KEY_UNAVAILABLE`
- `CAPABILITY_EXPIRED`
- `CAPABILITY_DEPTH_EXCEEDED`
- `CAPABILITY_SCOPE_DENIED`
- `CAPABILITY_OPERATION_DENIED`
- `VERDICT_SELF_REVIEW_DENIED`
- `MERGE_UNAUTHORIZED`

Unsupported contract versions always return `UNSUPPORTED_VERSION`.
Key configuration does not affect version support decisions.

## Limitations

This implementation does not provide:

- SO identity authentication;
- SO-side capability issuance;
- independent authentication of the capability subject;
- atomic tenant-wide concurrency accounting;
- atomic distributed lease renewal;
- fencing enforcement at GitHub mutation points;
- independent reviewer account provisioning;
- deterministic GitHub merge execution;
- key rotation or revocation protocol.

A valid HMAC proves possession of the signing key, not the identity
of the process presenting the capability.

The MA verifier is a second enforcement boundary, not a substitute
for the SO authorization and broker architecture.

## Merge conditions

Production enablement remains blocked until the SO-side issuer,
canonical signing interoperability, key lifecycle, lease enforcement,
independent Reviewer workflow and deterministic Merge Gate are
implemented and verified.

Mandatory capability mode must be enabled explicitly in every
deployment that claims mandatory capability enforcement.

This policy does not authorize direct merge by a ChatGPT session.

### Scope of the SO real-adapter e2e gate

The SO `e2e against real memory-stdio (legacy v0.1; no capability coverage)` job
is intentionally pinned to MA commit
`0c4f94ad28c8bf4f9342bc4806de43e0a306ebea`.

This gate verifies the SO client's real-binary v0.1 store/retrieve behavior
and WorkItem/session isolation. It does not pass `--capability-key-file` or
`--require-capability`, and the SO production client does not attach a
capability to its requests. Therefore, this gate provides no evidence that
the SO production client issues or transmits capabilities, or that the
production SO-to-MA request path exercises MA capability verification.

Capability interoperability is covered separately by the
`cross-repository contract (pinned MA)` job, which pins MA to
`9a98aba9a654f410fe5ac505f71b680204c20561` and exercises the real MA verifier
using the SO-side contract test issuer and client mapping.

The two pins serve different test purposes. They are not interchangeable and
must not be synchronized merely because both jobs build or invoke
`memory-stdio`.

`tests/capability_enforcement_regression.rs` is an MA-side process-level
integration regression suite: it exercises the real `memory-stdio` binary,
capability verifier, and SQLite persistence boundary. It is not a
cross-repository SO-to-MA end-to-end test because its capabilities are
constructed by MA test fixtures rather than issued and transmitted through
the production SO authority, signer, and MemoryAdapterClient path.

The `cross-repository contract (pinned MA)` job is the designated and sole
cross-repository capability interoperability end-to-end gate.
