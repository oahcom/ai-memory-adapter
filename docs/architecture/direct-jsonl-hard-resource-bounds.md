# Direct JSONL hard resource bounds

The `memory-stdio` v0.1 process applies the same fixed budgets as the SO Python
client. Limits are UTF-8 byte limits, not Unicode character counts.

| Resource | Limit |
| --- | ---: |
| Request frame, including LF | 65,536 bytes |
| Response frame, including LF | 65,536 bytes |
| Stored content | 8,192 UTF-8 bytes |
| Retrieval query | 8,192 UTF-8 bytes |
| Top-level metadata properties | 128 |
| Metadata bytes | Bounded by the enclosing 65,536-byte request frame; no separate envelope cap |
| Retrieved entries | 50 |
| Request ID | 128 UTF-8 bytes |
| JSON nesting depth | 64 levels, for request and response values |

The stdio reader consumes at most the frame limit plus one byte before rejecting
an oversized frame. Parsed request and serialized response JSON are each limited
to 64 structural nesting levels, counting the root object/array as level 1
(64 accepted, 65 rejected), matching the SO client. Metadata is limited to
128 top-level properties; there is no
separate serialized metadata-envelope byte cap. The complete request-frame limit
bounds metadata together with all other request fields. Response serialization
writes into a fixed-capacity buffer;
an oversized response is replaced with a complete `SERIALIZATION_ERROR` envelope,
never a truncated JSON document. Existing v0.1 error codes are reused:
`INVALID_REQUEST`, `INVALID_CONTENT`, and `SERIALIZATION_ERROR`. No new error code
or protocol version is introduced.

SQLite query and context-injection statements exclude historical rows whose
`content` exceeds the UTF-8 byte budget in SQL, before row decoding materializes
the content. Such legacy rows are not truncated or deleted.

The Python client applies the same input limits, caps stdout/stderr while draining
the child process, kills and reaps the process group on timeout or output overflow,
and validates every returned content field. The 50-entry cap is enforced before
the Rust adapter executes a retrieval.

The request ID ceiling keeps even the fallback serialization-error envelope
correlated and bounded. The Python client's existing per-call timeout remains
the wall-clock bound for request writing, child execution, and both output streams.

These are transport/resource safety ceilings, not a replacement for the
contract's `max_chars` behavior, which remains a separate content-selection budget.

The paired resource profile was ratified by the delegated repository owner on
2026-11-29 for the v0.1 direct JSONL implementation. Metadata has no separate
8,192-byte envelope cap: its serialized bytes are bounded by the enclosing
65,536-byte request frame, alongside the 128-property ceiling. This
implementation adds no MA v0.1 error code and makes no protocol-version change.
It reuses only the existing `INVALID_REQUEST`, `INVALID_CONTENT`, and
`SERIALIZATION_ERROR` codes. `max_chars` remains a separate character-count
budget and is not a substitute for the byte limits.
