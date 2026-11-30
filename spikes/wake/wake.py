#!/usr/bin/env python3
"""WI-1: wake proof-of-execution spike.

Single source of truth for the QUEUED -> SENT -> STARTED -> COMPLETED ladder.

Design invariants (enforced here, asserted in scenarios.py):

  * STARTED is written by exactly one function -- ``ack()`` -- and ``ack()`` is
    only reachable from the HTTP handler that a *model-issued tool call* hits.
    Nothing on the delivery path (``mark-sent``) can write STARTED.
  * SENT means "the transport accepted the message". It never implies the model
    ran. A job can sit in SENT forever; that is a legitimate outcome.
  * The nonce is single-use and bound to (job_id, session_id). A replay with a
    different payload is rejected; a byte-identical replay is idempotent and
    returns the existing state without creating a second claim.
  * COMPLETED requires independent verification: the server re-hashes the task
    file itself and compares to the hash the model reported.

Stdlib only. No network egress besides 127.0.0.1.
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import os
import secrets
import sys
import threading
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

TERMINAL = {"COMPLETED", "FAILED", "TIMEOUT"}


# --------------------------------------------------------------------------- #
# state
# --------------------------------------------------------------------------- #

def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def job_dir(root: str, job_id: str) -> str:
    return os.path.join(root, job_id)


def state_path(root: str, job_id: str) -> str:
    return os.path.join(job_dir(root, job_id), "state.json")


def load(root: str, job_id: str) -> dict | None:
    p = state_path(root, job_id)
    if not os.path.exists(p):
        return None
    with open(p, encoding="utf-8") as fh:
        return json.load(fh)


def save(root: str, st: dict) -> None:
    """Atomic write: a crash mid-write must not lose a claim."""
    d = job_dir(root, st["job_id"])
    os.makedirs(d, exist_ok=True)
    p = os.path.join(d, "state.json")
    tmp = p + ".tmp"
    with open(tmp, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(st, fh, indent=2, ensure_ascii=False, sort_keys=True)
        fh.write("\n")
    os.replace(tmp, p)


def log_event(root: str, job_id: str, event: str, **detail) -> None:
    d = job_dir(root, job_id)
    os.makedirs(d, exist_ok=True)
    rec = {"ts": utc_now(), "event": event, **detail}
    with open(os.path.join(d, "events.jsonl"), "a", encoding="utf-8", newline="\n") as fh:
        fh.write(json.dumps(rec, ensure_ascii=False, sort_keys=True) + "\n")


def _history(st: dict, event: str, **detail) -> None:
    st.setdefault("history", []).append({"ts": utc_now(), "event": event, **detail})


# --------------------------------------------------------------------------- #
# transitions
# --------------------------------------------------------------------------- #

def new_job(root: str, session: str, transport: str, ttl: int, port: int,
            task_text: str | None = None) -> dict:
    """QUEUED. Creates the micro-task file the model must hash."""
    job_id = "wake-" + datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S") + "-" + secrets.token_hex(3)
    d = job_dir(root, job_id)
    os.makedirs(d, exist_ok=True)

    if task_text is None:
        task_text = ("WI-1 micro task payload. "
                     + secrets.token_hex(16)
                     + "\n")
    task_file = os.path.join(d, "task.txt")
    with open(task_file, "w", encoding="utf-8", newline="\n") as fh:
        fh.write(task_text)

    st = {
        "job_id": job_id,
        "nonce": secrets.token_hex(16),
        "expected_session": session,
        "state": "QUEUED",
        "transport": transport,
        "created_at": utc_now(),
        "deadline_at": None,
        "ttl_seconds": ttl,
        "ack_port": port,
        "ack_url": None,
        "sent_at": None,
        "started_at": None,
        "completed_at": None,
        "claims": 0,
        "nonce_consumed": False,
        "task_file": task_file,
        "expected_sha256": sha256_file(task_file),
        "ack": None,
        "verified_sha256": None,
        "send_receipt": None,
        "history": [],
    }
    st["ack_url"] = (f"http://127.0.0.1:{port}/ack?job={job_id}"
                     f"&nonce={st['nonce']}&session={session}")
    _history(st, "QUEUED")
    save(root, st)
    log_event(root, job_id, "QUEUED", session=session, transport=transport)
    return st


def mark_sent(root: str, job_id: str, transport: str, receipt: dict | None) -> dict:
    """SENT. Delivery-path only. Refuses to touch STARTED."""
    st = load(root, job_id)
    if st is None:
        raise SystemExit(f"unknown job {job_id}")
    if st["state"] != "QUEUED":
        # idempotent re-send of an already-sent job is allowed; it must not
        # advance anything else.
        if st["state"] in ("SENT", "STARTED", "COMPLETED"):
            log_event(root, job_id, "SENT_duplicate_ignored", state=st["state"])
            return st
        raise SystemExit(f"cannot mark SENT from {st['state']}")
    st["state"] = "SENT"
    st["sent_at"] = utc_now()
    st["deadline_at"] = _deadline(st["ttl_seconds"])
    st["transport"] = transport
    st["send_receipt"] = receipt
    _history(st, "SENT", transport=transport)
    save(root, st)
    log_event(root, job_id, "SENT", transport=transport, receipt=receipt)
    return st


def _deadline(ttl: int) -> str:
    return datetime.fromtimestamp(time.time() + ttl, timezone.utc).strftime(
        "%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"


def expire(root: str, job_id: str) -> dict:
    """TIMEOUT. Only from a non-terminal state, never from COMPLETED/FAILED."""
    st = load(root, job_id)
    if st is None:
        raise SystemExit(f"unknown job {job_id}")
    if st["state"] in TERMINAL:
        return st
    prev_state = st["state"]
    st["state"] = "TIMEOUT"
    st["timed_out_at"] = utc_now()
    _history(st, "TIMEOUT", from_state=prev_state)
    save(root, st)
    log_event(root, job_id, "TIMEOUT")
    return st


def ack(root: str, job_id: str, nonce: str, session: str, reported_sha: str | None,
        user_agent: str, remote: str) -> tuple[int, dict]:
    """The only writer of STARTED. Called from the HTTP handler only."""
    st = load(root, job_id)
    if st is None:
        return 404, {"error": "unknown_job"}

    if st["state"] == "TIMEOUT":
        log_event(root, job_id, "ack_rejected", reason="job_expired", remote=remote)
        return 409, {"error": "job_expired", "state": st["state"]}

    if not hmac.compare_digest((nonce or "").encode(), st["nonce"].encode()):
        log_event(root, job_id, "ack_rejected", reason="nonce_mismatch", remote=remote)
        return 409, {"error": "nonce_mismatch"}

    if session != st["expected_session"]:
        log_event(root, job_id, "ack_rejected", reason="session_mismatch",
                  got=session, remote=remote)
        return 409, {"error": "session_mismatch"}

    prev = st.get("ack") or {}

    if st["nonce_consumed"]:
        identical = ((prev.get("sha256") or "") == (reported_sha or "")
                     and prev.get("session") == session)
        log_event(root, job_id, "ack_replay",
                  identical=identical, state=st["state"], remote=remote)
        if identical:
            # idempotent: same claim, no second claim, state untouched
            return 200, {"duplicate": True, "state": st["state"],
                         "claims": st["claims"]}
        return 409, {"error": "nonce_replayed", "state": st["state"]}

    # A watcher that only delivered the message can never reach this point
    # with state == QUEUED, because delivery sets SENT first. This guard is
    # what makes "SENT faked as STARTED" impossible.
    if st["state"] != "SENT":
        log_event(root, job_id, "ack_rejected", reason="not_sent",
                  state=st["state"], remote=remote)
        return 409, {"error": "not_sent", "state": st["state"]}

    st["state"] = "STARTED"
    st["started_at"] = utc_now()
    st["claims"] = 1
    st["nonce_consumed"] = True
    st["ack"] = {
        "session": session,
        "sha256": reported_sha,
        "user_agent": user_agent,
        "remote": remote,
        "at": st["started_at"],
    }
    _history(st, "STARTED", user_agent=user_agent, remote=remote)

    body = {"state": "STARTED", "claims": 1}

    if reported_sha:
        actual = sha256_file(st["task_file"])
        st["verified_sha256"] = actual
        if actual.lower() == reported_sha.lower() == st["expected_sha256"].lower():
            st["state"] = "COMPLETED"
            st["completed_at"] = utc_now()
            _history(st, "COMPLETED", verified_sha256=actual)
            body = {"state": "COMPLETED", "claims": 1, "verified": True}
        else:
            st["state"] = "FAILED"
            _history(st, "FAILED", reported=reported_sha, actual=actual,
                     expected=st["expected_sha256"])
            body = {"state": "FAILED", "claims": 1, "verified": False,
                    "actual_sha256": actual}
    else:
        _history(st, "STARTED_no_result")

    save(root, st)
    log_event(root, job_id, body["state"], user_agent=user_agent,
              sha256=reported_sha, remote=remote)
    return 200, body


# --------------------------------------------------------------------------- #
# ack server
# --------------------------------------------------------------------------- #

class _Handler(BaseHTTPRequestHandler):
    root = "."
    quiet = True

    def log_message(self, fmt, *a):  # noqa: D102 - silence default stderr spam
        if not self.quiet:
            sys.stderr.write("%s - %s\n" % (self.address_string(), fmt % a))

    def _send(self, code: int, body: dict) -> None:
        raw = (json.dumps(body, ensure_ascii=False) + "\n").encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self) -> None:  # noqa: N802
        u = urlparse(self.path)
        if u.path == "/state":
            q = parse_qs(u.query)
            jid = (q.get("job") or [""])[0]
            st = load(self.root, jid) if jid else None
            if st is None:
                self._send(404, {"error": "unknown_job"})
            else:
                self._send(200, {k: st[k] for k in
                                 ("job_id", "state", "claims", "started_at",
                                  "completed_at", "expected_sha256",
                                  "verified_sha256")})
            return
        if u.path == "/ack":
            q = parse_qs(u.query)
            one = lambda k: (q.get(k) or [None])[0]
            code, body = ack(
                self.root,
                one("job") or "",
                one("nonce") or "",
                one("session") or "",
                one("sha256"),
                self.headers.get("User-Agent", ""),
                self.client_address[0],
            )
            self._send(code, body)
            return
        self._send(404, {"error": "no_route"})


def serve(root: str, port: int) -> None:
    _Handler.root = root
    srv = ThreadingHTTPServer(("127.0.0.1", port), _Handler)
    srv.daemon_threads = True
    print(f"listening on http://127.0.0.1:{port}  root={root}", flush=True)
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass


# --------------------------------------------------------------------------- #
# CLI
# --------------------------------------------------------------------------- #

def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="wake.py")
    ap.add_argument("--root", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "runs"))
    sub = ap.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("new")
    p.add_argument("--session", required=True)
    p.add_argument("--transport", default="automation")
    p.add_argument("--ttl", type=int, default=300)
    p.add_argument("--port", type=int, default=8791)

    p = sub.add_parser("serve")
    p.add_argument("--port", type=int, default=8791)
    p.add_argument("--verbose", action="store_true")

    p = sub.add_parser("mark-sent")
    p.add_argument("--job", required=True)
    p.add_argument("--transport", required=True)
    p.add_argument("--receipt-file")

    p = sub.add_parser("outbox")
    p.add_argument("--job", required=True)

    p = sub.add_parser("status")
    p.add_argument("--job", required=True)

    p = sub.add_parser("wait")
    p.add_argument("--job", required=True)
    p.add_argument("--timeout", type=int, default=180)
    p.add_argument("--until", default="COMPLETED")
    p.add_argument("--no-expire", action="store_true")

    p = sub.add_parser("expire")
    p.add_argument("--job", required=True)

    a = ap.parse_args(argv)
    root = a.root

    if a.cmd == "new":
        st = new_job(root, a.session, a.transport, a.ttl, a.port)
        print(json.dumps({k: st[k] for k in
                          ("job_id", "nonce", "expected_session", "state",
                           "ack_url", "task_file", "expected_sha256")},
                         indent=2, ensure_ascii=False))
        return 0

    if a.cmd == "serve":
        _Handler.quiet = not a.verbose
        serve(root, a.port)
        return 0

    if a.cmd == "mark-sent":
        receipt = None
        if a.receipt_file:
            with open(a.receipt_file, encoding="utf-8") as fh:
                receipt = json.load(fh)
        st = mark_sent(root, a.job, a.transport, receipt)
        print(json.dumps({"job_id": st["job_id"], "state": st["state"],
                          "sent_at": st["sent_at"]}, indent=2))
        return 0

    if a.cmd == "outbox":
        st = load(root, a.job)
        if st is None:
            raise SystemExit(f"unknown job {a.job}")
        print(render_wake_message(st))
        return 0

    if a.cmd == "status":
        st = load(root, a.job)
        if st is None:
            raise SystemExit(f"unknown job {a.job}")
        print(json.dumps({k: st.get(k) for k in
                          ("job_id", "state", "claims", "sent_at", "started_at",
                           "completed_at", "expected_sha256", "verified_sha256",
                           "ack")}, indent=2, ensure_ascii=False))
        return 0

    if a.cmd == "expire":
        st = expire(root, a.job)
        print(json.dumps({"job_id": st["job_id"], "state": st["state"]}, indent=2))
        return 0

    if a.cmd == "wait":
        deadline = time.time() + a.timeout
        targets = set(a.until.split(","))
        st = load(root, a.job)
        while time.time() < deadline:
            st = load(root, a.job)
            if st["state"] in targets or st["state"] in TERMINAL:
                break
            time.sleep(1.0)
        if not a.no_expire and st["state"] not in TERMINAL:
            st = expire(root, a.job)
        print(json.dumps({"job_id": st["job_id"], "state": st["state"],
                          "claims": st["claims"]}, indent=2))
        return 0

    return 2


def render_wake_message(st: dict) -> str:
    """The exact text handed to the transport. Contains job_id + nonce only."""
    return f"""WI-1 wake proof. You are the woken implementer.

1. Read this file: {st['task_file']}
2. Compute its SHA-256 (lowercase hex).
3. Make exactly one tool call to this URL, appending your hash:

   {st['ack_url']}&sha256=<your sha256 hex>

   Use a browser/tool that can open a localhost URL. If that tool is not
   available, use any fetch tool. One call is enough; do not retry in a loop.
4. Report the HTTP status you got and the hash.

job_id: {st['job_id']}
nonce:  {st['nonce']}
session: {st['expected_session']}
"""


if __name__ == "__main__":
    sys.exit(main())
