#!/usr/bin/env python3
"""Offline tests for the read-only MA scheduler tick."""

from __future__ import annotations

import importlib.util
import json
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
SCHEDULER_PATH = ROOT / "scripts" / "ma_scheduler.py"
WORKITEM_PATH = ROOT / "scripts" / "workitem_scheduler.py"

_TEMP_DIRS = []


def load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


ma = load_module("ma_scheduler", SCHEDULER_PATH)
ws = load_module("workitem_scheduler_test_instance", WORKITEM_PATH)


def write_json(path: Path, value: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        json.dumps(value, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
        newline="\n",
    )


def make_item(
    item_id: str,
    status: str = "READY",
    depends_on: list[str] | None = None,
    paths: list[str] | None = None,
) -> dict:
    return {
        "id": item_id,
        "repository": "oahcom/ai-memory-adapter",
        "depends_on": depends_on or [],
        "paths": paths or [f"work/{item_id}"],
        "status": status,
    }


def make_root(items: list[dict]) -> Path:
    temporary = tempfile.TemporaryDirectory()
    _TEMP_DIRS.append(temporary)
    root = Path(temporary.name)

    write_json(
        root / "scheduler" / "work-items.json",
        {
            "schema_version": 1,
            "items": items,
        },
    )
    return root


def make_status(
    root: Path,
    checks: list[dict] | None = None,
    overall: str = "OK",
) -> Path:
    path = root / "status.json"
    write_json(
        path,
        {
            "schema_version": 1,
            "overall": overall,
            "summary": {
                "total": len(checks or []),
                "ok": len(checks or []),
                "drift": 0,
                "unknown": 0,
            },
            "checks": checks or [],
        },
    )
    return path


def test_cron_overlap_no_double_acquire() -> None:
    root = make_root([make_item("AID-2026-001")])
    status_file = make_status(root)
    barrier = threading.Barrier(2)

    def tick() -> int:
        barrier.wait()
        return ma.run_tick(root, status_file)

    with ThreadPoolExecutor(max_workers=2) as pool:
        results = list(pool.map(lambda _: tick(), range(2)))

    assert results == [0, 0]

    state_path = root / "scheduler" / "state.json"
    assert not state_path.exists()

    scheduler = ws.Scheduler(root)
    state = scheduler.load_state()

    assert state["leases"] == {}
    assert state["revision"] == 0

    print("test_cron_overlap_no_double_acquire: PASS")


def test_crash_after_acquire() -> None:
    root = make_root([make_item("AID-2026-001")])
    scheduler = ws.Scheduler(root)

    # Simulate worker acquiring a lease and terminating without release.
    lease = scheduler.acquire("AID-2026-001")
    assert lease.token

    restarted = ws.Scheduler(root)

    try:
        restarted.acquire("AID-2026-001")
    except ws.SchedulerError as exc:
        assert exc.code == ws.EXIT_BLOCKED
        assert "already owns a lease" in str(exc)
    else:
        raise AssertionError("duplicate acquire unexpectedly succeeded")

    # The existing TTL is 1800 seconds. Simulate expiry without waiting.
    state = restarted.load_state()
    state["leases"]["AID-2026-001"]["expires_at"] = int(time.time()) - 1
    restarted.save_state(state, expected_revision=state["revision"])

    next_lease = restarted.acquire("AID-2026-001")
    assert next_lease.token != lease.token

    print("test_crash_after_acquire: PASS")


def test_crash_after_pending_intent() -> None:
    root = make_root([make_item("AID-2026-001")])
    scheduler = ws.Scheduler(root)

    original = scheduler.load_config()
    target = json.loads(json.dumps(original))
    target["items"][0]["status"] = "BLOCKED"

    state = scheduler.load_state()
    state["events"]["pending"] = {
        "target_config": target,
    }
    scheduler.save_state(state, expected_revision=state["revision"])

    # A new Scheduler instance simulates a fresh process after a crash.
    restarted = ws.Scheduler(root)
    restarted._recover_pending()

    config = restarted.load_config()
    recovered_state = restarted.load_state()

    assert config["items"][0]["status"] == "BLOCKED"
    assert recovered_state["events"]["pending"] is None

    print("test_crash_after_pending_intent: PASS")


def test_ready_empty_revision_unchanged() -> None:
    root = make_root([
        make_item("AID-2026-001", status="MERGED"),
    ])
    status_file = make_status(root)

    assert ma.run_tick(root, status_file) == 0

    state_path = root / "scheduler" / "state.json"
    assert not state_path.exists()

    print("test_ready_empty_revision_unchanged: PASS")


def test_breaker_blocks_without_release() -> None:
    root = make_root([make_item("AID-2026-001")])
    scheduler = ws.Scheduler(root)

    trigger_id = "evt-" + ("a" * 64)

    opened = scheduler.open_circuit_breaker(
        "AID-2026-001",
        "test-failure",
        trigger_id,
        1800,
        "2026-11-30T00:00:00+00:00",
    )

    assert opened["status"] == "RECORDED"

    state_before = scheduler.load_state()
    revision_before = state_before["revision"]
    failures_before = list(state_before["events"]["failures"])

    try:
        scheduler.acquire("AID-2026-001")
    except ws.SchedulerError as exc:
        assert exc.code == ws.EXIT_BLOCKED
        assert "circuit breaker is open" in str(exc)
    else:
        raise AssertionError("acquire passed an open breaker")

    # The read-only scheduler must never release the breaker.
    status_file = make_status(
        root,
        checks=[
            {
                "id": "circuit_breaker",
                "status": "DRIFT",
                "reason": "CIRCUIT_BREAKER_OPEN",
                "work_item_id": "AID-2026-001",
            }
        ],
        overall="DRIFT",
    )

    assert ma.run_tick(root, status_file) == 0

    state_after = scheduler.load_state()

    assert state_after["revision"] == revision_before
    assert state_after["events"]["failures"] == failures_before

    assert not any(
        event.get("event_type") == "CIRCUIT_BREAKER_RELEASED"
        for event in state_after["events"]["failures"]
    )

    print("test_breaker_blocks_without_release: PASS")


def test_dependency_order() -> None:
    root = make_root([
        make_item(
            "AID-2026-002",
            depends_on=["AID-2026-001"],
        ),
        make_item("AID-2026-001"),
    ])

    candidates = ma.select_candidates(root, {
        "overall": "OK",
        "checks": [],
    })

    assert [
        item["work_item_id"] for item in candidates
    ] == ["AID-2026-001"]

    print("test_dependency_order: PASS")


def test_stuck_no_ci_blocks_merge_sequence() -> None:
    root = make_root([make_item("AID-2026-001")])

    status = {
        "overall": "DRIFT",
        "checks": [
            {
                "id": "pr_readiness",
                "status": "DRIFT",
                "reason": "STUCK_NO_CI",
                "work_item_id": "AID-2026-001",
            }
        ],
    }

    assert ma.select_candidates(root, status) == []

    print("test_stuck_no_ci_blocks_merge_sequence: PASS")


def test_unknown_evidence_blocks_merge_sequence() -> None:
    root = make_root([make_item("AID-2026-001")])

    status = {
        "overall": "UNKNOWN",
        "checks": [
            {
                "id": "pr_readiness",
                "status": "UNKNOWN",
                "reason": "UNKNOWN_EVIDENCE",
                "work_item_id": "AID-2026-001",
            }
        ],
    }

    assert ma.select_candidates(root, status) == []

    print("test_unknown_evidence_blocks_merge_sequence: PASS")


def test_breaker_status_blocks_candidate() -> None:
    root = make_root([make_item("AID-2026-001")])

    status = {
        "overall": "DRIFT",
        "checks": [
            {
                "id": "circuit_breaker",
                "status": "DRIFT",
                "reason": "CIRCUIT_BREAKER_OPEN",
                "work_item_id": "AID-2026-001",
            }
        ],
    }

    assert ma.select_candidates(root, status) == []

    print("test_breaker_status_blocks_candidate: PASS")


def main() -> int:
    tests = [
        test_cron_overlap_no_double_acquire,
        test_crash_after_acquire,
        test_crash_after_pending_intent,
        test_ready_empty_revision_unchanged,
        test_breaker_blocks_without_release,
        test_dependency_order,
        test_stuck_no_ci_blocks_merge_sequence,
        test_unknown_evidence_blocks_merge_sequence,
        test_breaker_status_blocks_candidate,
    ]

    for test in tests:
        test()

    print("MA SCHEDULER TESTS: PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
