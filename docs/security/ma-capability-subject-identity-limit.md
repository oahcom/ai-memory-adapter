# MA Capability Subject Identity Limitation

## Status

This document records a permanent limitation of the current MA-CAPABILITY-V1
trust model. It is a security boundary, not an implementation TODO that may
be considered resolved merely because capability signature verification is
enabled.

## What MA verifies

MA verifies the HMAC-SHA256 signature on a capability using the configured
capability key. It also validates the signed claims used by the authorization
policy, including issuer, audience, expiry, spawn depth, role, operation,
WorkItem scope, and session scope.

A valid HMAC establishes only that the capability was signed by a party
possessing the configured signing key.

It does not establish that the process presenting the request is the
principal named by the capability's `subject` field.

## What MA cannot prove

MA does not authenticate the calling OS process, independently identify the
process that wrote the request to its input stream, or independently resolve
the capability `subject` against an authenticated SO principal identity.

The `subject` field is a signed identity claim supplied by the issuer. It is
not proof of the identity of the process presenting the capability.

Without a separate caller-authentication or proof-of-possession mechanism
bound to a trusted subject registration, MA cannot independently prove that
the request presenter is the subject named in the capability.

This limitation remains true even when:

- the capability has a valid HMAC signature;
- the issuer and audience claims are correct;
- the capability has not expired;
- the WorkItem and session claims pass authorization checks; and
- the role-operation matrix permits the requested operation.

## Threats and prerequisites

A process that can read or otherwise obtain the shared capability signing key
can create validly signed capabilities containing an arbitrary `subject`
claim, subject to the policy checks enforced by MA. If that process can also
submit requests to MA, it may act under another logical subject within the
WorkItem, session, role, operation, and expiry constraints accepted by MA.

A process that obtains a valid bearer capability without obtaining the
signing key may be able to replay that capability while it remains valid,
provided it can submit requests to MA and the request satisfies the
capability's remaining scope constraints.

These threats require access to the signing key or possession of a valid
capability, respectively, and a path to submit requests to the MA process.
They do not imply that an arbitrary remote party can bypass the HMAC check
without obtaining either credential.

Short capability lifetimes, narrow WorkItem/session/operation scopes,
restricted key-file permissions, and careful control of the MA input channel
reduce exposure. They do not independently authenticate the presenting
process or prove that it is the named subject.

## Explicit non-closure statement

**MAJOR-2 subject identity binding is NOT CLOSED by HMAC capability
verification, by a non-empty signed `subject` claim, or by SO-side subject
derivation alone.**

MAJOR-2 must remain OPEN until an independently verifiable binding between
the presented request and the trusted subject is implemented and covered by
negative and positive tests at the MA request-processing boundary.

No implementation, test, or review may describe the current HMAC-only
subject claim as proof of caller process identity.
