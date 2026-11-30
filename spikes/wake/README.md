# WI-1 — Wake Proof of Execution (spike)

Proves one thing: **a woken model really crossed the message boundary and executed a
controlled tool call**, and that this is distinguishable from "the message was
delivered". Nothing else is in scope here — no multi-worker, no DAG, no merge gate,
no role memory.

```
wake.py         state machine + ack server + CLI   (stdlib only)
scenarios.py    the seven cases, deterministic half + live half
runs/           one directory per job: state.json, events.jsonl, task.txt
```

## The four states

| state | written by | meaning |
|---|---|---|
| `QUEUED` | `new_job()` | watcher persisted the job; nothing was sent |
| `SENT` | `mark_sent()` — **delivery path only** | a transport accepted the message. Says nothing about the model |
| `STARTED` | `ack()` — **reachable only from the HTTP handler** | a model-issued tool call arrived carrying a matching `job_id` + `nonce` + `session_id` |
| `COMPLETED` | `ack()`, after independent verification | the reported SHA-256 equals a hash the server recomputed itself from `task.txt` |
| `FAILED` / `TIMEOUT` | `ack()` / `expire()` | hash mismatch / no tool call inside the window |

Two structural properties make the ladder unfakeable by the delivery path:

1. `STARTED` has exactly one writer, `ack()`, and `ack()` has exactly one caller,
   `_Handler.do_GET` on `/ack`. `mark_sent()` is a different function that only ever
   writes `SENT`.
2. `ack()` refuses to promote a job whose state is still `QUEUED`
   (`{"error": "not_sent"}`). So even a bug that let the watcher call the ack
   endpoint cannot produce `STARTED` out of a delivery.

The nonce is single-use and bound to `(job_id, session_id)`:

| incoming ack | result |
|---|---|
| unknown job | `404 unknown_job` |
| wrong nonce | `409 nonce_mismatch`, state untouched |
| right nonce, wrong session | `409 session_mismatch`, state untouched |
| right nonce+session, job still `QUEUED` | `409 not_sent`, state untouched |
| right nonce+session, already claimed, **identical** payload | `200 {"duplicate": true}`, no second claim |
| right nonce+session, already claimed, **different** payload | `409 nonce_replayed` |
| job already `TIMEOUT` | `409 job_expired` (terminal, cannot be revived) |

`claims` is the counter that must stay at 1. `COMPLETED` additionally requires
`sha256_file(task.txt) == reported_sha256 == expected_sha256`; the server never
trusts the number the model sent.

## Running it

Ack server (keep it up for the whole experiment):

```powershell
python wake.py serve --port 8791
```

Deterministic half — drives the real server over real HTTP, no model needed:

```powershell
python scenarios.py synthetic
```

Live half — three steps, because the delivery step belongs to the harness (an
agent or a watcher), not to this script:

```powershell
python scenarios.py prep  --id 1 --session ses-wake-001 --port 8791   # QUEUED, prints the wake message
#   ... deliver that message with a real transport, then:
python scenarios.py sent  --id 1 --job JOB --transport automation --receipt r.json   # SENT
python scenarios.py await --id 1 --job JOB --timeout 240              # waits, expires, verifies, records
python scenarios.py table                                             # the seven-row table
```

`prep` also prints the task file path. The wake message contains `job_id`, `nonce`
and `session_id` and nothing else that matters — no repo secrets.

## What the model has to do

The micro-task is deliberately not scriptable from the message alone: the model must
read `runs/<job>/task.txt`, hash it, and put the hash in the ack URL. A model that
merely *acknowledges* the message cannot produce that hash, and a model that guesses
it fails the server-side re-hash.

```
GET http://127.0.0.1:8791/ack?job=<job_id>&nonce=<nonce>&session=<sid>&sha256=<hash>
```

Any tool that can issue an HTTP request works. In this client the ack was carried by
the **`browse` MCP tool** (`browse.navigate` with `allowedOrigins` containing
`http://127.0.0.1:8791`); the server records the `User-Agent` of every accepted ack,
which is how the transport is identified after the fact
(`Mozilla/5.0 … Edg/…` = browse, `opencode-webfetch/1.0` = the built-in fetch tool).

## The seven scenarios

| # | scenario | expected | how it is produced | reject reason when it fails |
|---|---|---|---|---|
| 1 | normal delivery | `COMPLETED` | live: automation → child session → `browse.navigate` | — |
| 2 | duplicate delivery | `COMPLETED`, `claims == 1` | live: two automations, same nonce, same message | second *distinct* payload → `nonce_replayed` |
| 3 | queued, model never starts | `SENT` | live: `chatgpt_send.py --new` to a ChatGPT web session | — |
| 4 | model runs, no tool call | `SENT` | live: automation whose prompt forbids any tool call | — |
| 5 | session mismatch | `SENT` | live: message carries `session=ses-WRONG-999` | `session_mismatch` |
| 6 | nonce replay | `COMPLETED`, `claims == 1` | replay of the real nonce of job 1 | `nonce_replayed` |
| 7 | timeout | `TIMEOUT` | delivered, never acked, expired | `job_expired` |

Full results with evidence paths: `runs/scenarios.json`, summarised in
`runs/EVIDENCE.md`.

## What is proof, what is only "not disproved"

**Proof (mechanically checkable by a third party from `runs/`):**

- A model in a *different session* issued a tool call carrying the nonce and a hash
  it could only have obtained by reading the file. `runs/*/events.jsonl` +
  `server*.log` show the request line; `state.json` shows the accepted claim and the
  `User-Agent`.
- The hash was verified by the server, not by the model.
- The `not_sent` guard fired twice, on real model tool calls, when `mark_sent` had
  not yet run. That is the strongest available evidence that `STARTED` cannot come
  from the delivery path — the ack existed and was still refused.
- `SENT` survived two live cases (3 and 4) without ever becoming `STARTED`.

**Only "not disproved":**

- Scenario 4 assumes the child session ran and obeyed "no tool call". The automation
  reports `Started subagent ses_aut_…`; there is no session-transcript tool in this
  client to quote its reply, so "the model ran and stayed silent" rests on
  (automation fired) + (zero ack). It is consistent, not proven.
- The session id in the wake message is a *label the message carries*, not an
  authenticated identity of the receiver. A woken session can echo any session id it
  is told to. `session_mismatch` therefore proves the binding is enforced, not that
  the receiver was authenticated. Real authentication needs the ack to be signed by
  the target session's own credential.
- Single-process state file, no lock. Concurrent acks to the *same* job could in
  principle interleave a read and a write; the `claims` counter and the nonce check
  are the only guards. Acceptable for one job at a time, not for a fleet.

## Conclusion on the C path

`chatgpt_send.py` gets a message into a ChatGPT web session and gets a reply back —
`SENT` and "reply landed". It gives you **no** `STARTED`, and cannot: the remote
session has no route to the controlled tool boundary. In the live run the remote
model executed, tried to read the Windows path, failed, and said so
(`runs/…` and the reply file referenced in `runs/scenarios.json`) — the job stayed
`SENT` forever. That is the honest ceiling of the C path as it exists today.

The wake works when the transport targets a client whose tool layer can reach the ack
endpoint. In this client that is `automation` → subagent session → `browse.navigate`.
`STARTED` is written from the `GET /ack` request, keyed on the `nonce` query
parameter, with the job bound by `job` and the session bound by `session`.

So: **C path is real, but only through a client-side tool bridge.** Bridging a
ChatGPT web reply back to a local ack requires either (a) a connector the remote model
can call, or (b) a transport that wakes a local session instead of a web one.
Option (b) is what this spike exercises.
