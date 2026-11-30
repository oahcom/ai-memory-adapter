#!/usr/bin/env python3
"""WI-1 scenario harness: seven cases, each with an expected state and, where
applicable, an expected rejection reason.

Two halves:

  synthetic  -- deterministic. Drives the *real* ack server over real HTTP.
                Proves the state machine rejects what it must reject.
  live       -- needs a real model on the other end. prep / sent / await.

Usage:
    python scenarios.py synthetic              # run the deterministic half
    python scenarios.py prep  --id 1 --session SES --port 8791
    python scenarios.py sent  --id 1 --job JOB --transport automation --receipt r.json
    python scenarios.py await --id 1 --job JOB --timeout 240
    python scenarios.py table
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import threading
import time
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import wake  # noqa: E402

ROOT = os.path.join(HERE, "runs")
REPORT = os.path.join(ROOT, "scenarios.json")

SCENARIOS = {
    1: ("正常投递", "COMPLETED"),
    2: ("重复投递（幂等，不得产生第二个 claim）", "COMPLETED"),
    3: ("消息已排队但模型未启动", "SENT"),
    4: ("模型启动但工具调用未发生", "SENT"),
    5: ("会话不匹配", "SENT"),
    6: ("nonce 重放", "COMPLETED"),
    7: ("超时", "TIMEOUT"),
}

TOOL_UA = {
    "browse": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
              "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
    "webfetch": "opencode-webfetch/1.0",
    "curl": "curl/8.5.0",
}


# --------------------------------------------------------------------------- #
# helpers
# --------------------------------------------------------------------------- #

class Srv:
    """Real ack server on an ephemeral port, in a thread."""

    def __init__(self, root: str):
        wake._Handler.root = root
        wake._Handler.quiet = True
        self.httpd = wake.ThreadingHTTPServer(("127.0.0.1", 0), wake._Handler)
        self.httpd.daemon_threads = True
        self.port = self.httpd.server_address[1]
        self.t = threading.Thread(target=self.httpd.serve_forever, daemon=True)
        self.t.start()

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()


def http_get(port: int, path: str, ua: str) -> tuple[int, dict]:
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}",
                                headers={"User-Agent": ua})
    try:
        with urllib.request.urlopen(req, timeout=5) as r:
            return r.status, json.loads(r.read().decode())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read().decode())


def ack_url(st: dict, port: int, session: str | None = None,
            sha: str | None = None) -> str:
    q = f"/ack?job={st['job_id']}&nonce={st['nonce']}&session={session or st['expected_session']}"
    if sha:
        q += f"&sha256={sha}"
    return q


def record(sid: int, actual: str, expect: str, extra: dict) -> dict:
    name, expected = SCENARIOS[sid]
    row = {
        "scenario": sid,
        "name": name,
        "expected_state": expected,
        "actual_state": actual,
        "pass": actual == expected and extra.get("reject_ok", True),
        **extra,
    }
    rows = []
    if os.path.exists(REPORT):
        with open(REPORT, encoding="utf-8") as fh:
            rows = json.load(fh)
    rows = [r for r in rows if r.get("scenario") != sid or r.get("live")]
    rows.append(row)
    os.makedirs(ROOT, exist_ok=True)
    with open(REPORT, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(rows, fh, indent=2, ensure_ascii=False)
        fh.write("\n")
    print(json.dumps(row, indent=2, ensure_ascii=False))
    return row


# --------------------------------------------------------------------------- #
# synthetic half
# --------------------------------------------------------------------------- #

def s2_duplicate_delivery(srv: Srv) -> dict:
    """Two identical acks after one SENT: second is idempotent, claims stays 1."""
    st = wake.new_job(ROOT, "ses-synthetic", "synthetic", 300, srv.port)
    wake.mark_sent(ROOT, st["job_id"], "synthetic", {"note": "delivered twice"})
    wake.mark_sent(ROOT, st["job_id"], "synthetic", {"note": "delivered twice"})
    c1, b1 = http_get(srv.port, ack_url(st, srv.port, sha=st["expected_sha256"]),
                      TOOL_UA["browse"])
    c2, b2 = http_get(srv.port, ack_url(st, srv.port, sha=st["expected_sha256"]),
                      TOOL_UA["browse"])
    st = wake.load(ROOT, st["job_id"])
    ok = (st["claims"] == 1 and c1 == 200 and b1["state"] == "COMPLETED"
          and c2 == 200 and b2.get("duplicate") is True)
    return record(2, st["state"], SCENARIOS[2][1], {
        "claims": st["claims"],
        "reject_ok": ok,
        "evidence": [wake.state_path(ROOT, st["job_id"]),
                     os.path.join(wake.job_dir(ROOT, st["job_id"]), "events.jsonl")],
        "note": "second ack byte-identical -> 200 duplicate, claims==1",
    })


def s5_session_mismatch(srv: Srv) -> dict:
    st = wake.new_job(ROOT, "ses-right", "synthetic", 300, srv.port)
    wake.mark_sent(ROOT, st["job_id"], "synthetic", None)
    c, b = http_get(srv.port, ack_url(st, srv.port, session="ses-wrong",
                                     sha=st["expected_sha256"]), TOOL_UA["browse"])
    st = wake.load(ROOT, st["job_id"])
    ok = c == 409 and b.get("error") == "session_mismatch" and st["state"] == "SENT" \
        and st["claims"] == 0 and not st["nonce_consumed"]
    return record(5, st["state"], SCENARIOS[5][1], {
        "reject_reason": b.get("error"),
        "http_status": c,
        "reject_ok": ok,
        "evidence": [wake.state_path(ROOT, st["job_id"])],
    })


def s6_nonce_replay(srv: Srv) -> dict:
    st = wake.new_job(ROOT, "ses-replay", "synthetic", 300, srv.port)
    wake.mark_sent(ROOT, st["job_id"], "synthetic", None)
    c1, b1 = http_get(srv.port, ack_url(st, srv.port, sha=st["expected_sha256"]),
                      TOOL_UA["browse"])
    # same nonce, different payload -> must be refused, state must not change
    c2, b2 = http_get(srv.port, ack_url(st, srv.port, sha="0" * 64), TOOL_UA["curl"])
    st = wake.load(ROOT, st["job_id"])
    ok = (c1 == 200 and b1["state"] == "COMPLETED" and c2 == 409
          and b2.get("error") == "nonce_replayed" and st["claims"] == 1
          and st["state"] == "COMPLETED")
    return record(6, st["state"], SCENARIOS[6][1], {
        "reject_reason": b2.get("error"),
        "http_status": c2,
        "claims": st["claims"],
        "reject_ok": ok,
        "evidence": [os.path.join(wake.job_dir(ROOT, st["job_id"]), "events.jsonl")],
    })


def s7_timeout(srv: Srv) -> dict:
    st = wake.new_job(ROOT, "ses-timeout", "synthetic", 1, srv.port)
    wake.mark_sent(ROOT, st["job_id"], "synthetic", None)
    time.sleep(1.2)
    wake.expire(ROOT, st["job_id"])
    c, b = http_get(srv.port, ack_url(st, srv.port, sha=st["expected_sha256"]),
                    TOOL_UA["browse"])
    st = wake.load(ROOT, st["job_id"])
    ok = st["state"] == "TIMEOUT" and c == 409 and b.get("error") == "job_expired"
    return record(7, st["state"], SCENARIOS[7][1], {
        "reject_reason": b.get("error"),
        "http_status": c,
        "reject_ok": ok,
        "note": "expired job refuses the ack; a late tool call cannot resurrect it",
        "evidence": [wake.state_path(ROOT, st["job_id"])],
    })


def s3b_ack_while_queued(srv: Srv) -> dict:
    """Watcher has not even delivered yet -> ack must not create STARTED."""
    st = wake.new_job(ROOT, "ses-queued", "synthetic", 300, srv.port)
    c, b = http_get(srv.port, ack_url(st, srv.port, sha=st["expected_sha256"]),
                    TOOL_UA["browse"])
    st = wake.load(ROOT, st["job_id"])
    ok = st["state"] == "QUEUED" and c == 409 and b.get("error") == "not_sent"
    return {"scenario": "3b", "reject_reason": b.get("error"),
            "http_status": c, "state": st["state"], "pass": ok,
            "evidence": [wake.state_path(ROOT, st["job_id"])]}


def s4b_no_tool_call(srv: Srv) -> dict:
    """Delivered, model ran, but no tool call ever arrived -> stays SENT."""
    st = wake.new_job(ROOT, "ses-silent", "synthetic", 2, srv.port)
    wake.mark_sent(ROOT, st["job_id"], "synthetic", {"note": "model replied in text"})
    time.sleep(2.2)
    st = wake.load(ROOT, st["job_id"])
    ok = st["state"] == "SENT" and st["claims"] == 0
    return {"scenario": "4b", "state": st["state"], "pass": ok,
            "note": "no tool call -> SENT, not STARTED (never expired: SENT is a "
                    "valid resting state)",
            "evidence": [wake.state_path(ROOT, st["job_id"])]}


def synthetic() -> int:
    srv = Srv(ROOT)
    try:
        rows = [s2_duplicate_delivery(srv), s5_session_mismatch(srv),
                s6_nonce_replay(srv), s7_timeout(srv),
                s3b_ack_while_queued(srv), s4b_no_tool_call(srv)]
    finally:
        srv.close()
    bad = [r for r in rows if not r.get("pass")]
    print(f"\n{len(rows) - len(bad)}/{len(rows)} synthetic checks passed")
    return 0 if not bad else 1


# --------------------------------------------------------------------------- #
# live half
# --------------------------------------------------------------------------- #

def prep(sid: int, session: str, port: int) -> int:
    st = wake.new_job(ROOT, session, "pending", 900, port)
    print(json.dumps({"job_id": st["job_id"], "port": port,
                      "expected_sha256": st["expected_sha256"]}, indent=2))
    print("---WAKE-MESSAGE-BEGIN---")
    print(wake.render_wake_message(st))
    print("---WAKE-MESSAGE-END---")
    return 0


def sent(sid: int, job: str, transport: str, receipt_file: str | None) -> int:
    receipt = None
    if receipt_file and os.path.exists(receipt_file):
        with open(receipt_file, encoding="utf-8") as fh:
            receipt = json.load(fh)
    st = wake.mark_sent(ROOT, job, transport, receipt)
    print(json.dumps({"job_id": st["job_id"], "state": st["state"],
                      "sent_at": st["sent_at"]}, indent=2))
    return 0


def await_and_verify(sid: int, job: str, timeout: int) -> int:
    deadline = time.time() + timeout
    st = wake.load(ROOT, job)
    while time.time() < deadline:
        st = wake.load(ROOT, job)
        if st["state"] in wake.TERMINAL or st["state"] == "STARTED":
            break
        time.sleep(2)
    if st["state"] not in wake.TERMINAL:
        st = wake.expire(ROOT, job)
    extra = {"live": True, "claims": st["claims"], "transport": st["transport"],
             "ack": st.get("ack"),
             "evidence": [wake.state_path(ROOT, job),
                          os.path.join(wake.job_dir(ROOT, job), "events.jsonl")]}
    if sid == 2:
        extra["reject_ok"] = st["claims"] == 1
    row = record(sid, st["state"], SCENARIOS[sid][1], extra)
    return 0 if row["pass"] else 1


def table() -> int:
    if not os.path.exists(REPORT):
        print("no report yet")
        return 1
    with open(REPORT, encoding="utf-8") as fh:
        rows = json.load(fh)
    print("| # | 场景 | 期望 | 实际 | 通过 | 证据 |")
    print("|---|------|------|------|------|------|")
    for r in sorted(rows, key=lambda r: str(r["scenario"])):
        ev = (r.get("evidence") or [""])[0]
        print(f"| {r['scenario']} | {r['name']} | {r['expected_state']} | "
              f"{r['actual_state']} | {'PASS' if r.get('pass') else 'FAIL'} | "
              f"`{os.path.relpath(ev, HERE) if ev else ''}` |")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("synthetic")
    p = sub.add_parser("prep")
    p.add_argument("--id", type=int, required=True)
    p.add_argument("--session", required=True)
    p.add_argument("--port", type=int, default=8791)
    p = sub.add_parser("sent")
    p.add_argument("--id", type=int, required=True)
    p.add_argument("--job", required=True)
    p.add_argument("--transport", required=True)
    p.add_argument("--receipt")
    p = sub.add_parser("await")
    p.add_argument("--id", type=int, required=True)
    p.add_argument("--job", required=True)
    p.add_argument("--timeout", type=int, default=240)
    sub.add_parser("table")
    a = ap.parse_args()

    if a.cmd == "synthetic":
        return synthetic()
    if a.cmd == "prep":
        return prep(a.id, a.session, a.port)
    if a.cmd == "sent":
        return sent(a.id, a.job, a.transport, a.receipt)
    if a.cmd == "await":
        return await_and_verify(a.id, a.job, a.timeout)
    if a.cmd == "table":
        return table()
    return 2


if __name__ == "__main__":
    sys.exit(main())
