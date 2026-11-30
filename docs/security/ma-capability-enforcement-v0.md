# MA Local Capability Enforcement Policy v0

## Status

Local deployment security policy.

The SO–MA memory contract v0.1 remains unchanged.

This policy is not an extension of the SO–MA contract and does not
authorize SO to claim that capability enforcement is enabled until
the SO-side issuer and deployment configuration have been implemented.

Before production enablement, the following are required:

1. SO-side capability issuer.
2. SO#2 decision record.
3. MA#23 decision record.
4. SO/MA signing and verification interoperability tests.
5. Independent review of key provisioning and rotation.

## Compatibility

Requests without a `capability` field retain the original v0.1
handling path.

Requests containing `capability` opt into this local policy.

The MA process must fail closed when the capability key is unavailable.

The policy does not change existing v0.1 error-code meanings.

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

## Signed representation

The signed payload is the JSON serialization of the following
fields in declaration order:

- capability_id
- role
- work_item_ids
- operations
- expires_at
- max_spawn_depth
- current_spawn_depth

The signature is lowercase hexadecimal HMAC-SHA256.

The `signature` field itself is excluded from the signed payload.

Unknown fields are rejected.

## Roles

Worker:
- memory.store
- memory.retrieve
- WorkItem scope limited by work_item_ids

Reviewer:
- memory.retrieve
- WorkItem scope limited by work_item_ids
- memory.store denied

Coordinator:
- no memory operation is granted by this policy

MergeGate:
- not implemented by memory-stdio
- must be implemented as a separate deterministic service

## Denied operations

The following operations are never executed by memory-stdio:

- session.create
- verdict.submit
- merge

A Worker APPROVE verdict is explicitly rejected as
VERDICT_SELF_REVIEW_DENIED.

## Limitations

This implementation does not provide:

- SO identity authentication;
- SO-side capability issuance;
- atomic tenant-wide concurrency accounting;
- atomic distributed lease renewal;
- fencing enforcement at GitHub mutation points;
- independent reviewer account provisioning;
- deterministic GitHub merge execution.

A valid HMAC proves possession of the signing key, not the identity
of the process presenting the capability.

The MA verifier is a second boundary, not a substitute for the SO
authorization and broker architecture.

## Merge conditions

Production enablement remains blocked until the SO-side issuer,
lease enforcement, independent Reviewer workflow and deterministic
Merge Gate are implemented and verified.

This policy does not authorize direct merge by a ChatGPT session.
