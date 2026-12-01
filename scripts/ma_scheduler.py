#!/usr/bin/env python3
"""Read-only MA scheduler tick.

This phase deliberately does not acquire leases, mutate scheduler state,
release circuit breakers, enqueue execution work, or merge pull requests.

The existing workitem_scheduler module remains the authority for all
mutating operations.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any


EXIT_OK = 0
EXIT_CONFIG = 2

ACTIVE_STATES = {"READY", "ACTIVE"}
BLOCKING_READINESS_REASONS = {
    "STUCK_NO_CI",
    "UNKNOWN_EVIDENCE",
    "MERGE_CONFLICT",
    "CI_FAILED",
    "CI_PENDING",
}


def _load_scheduler_module():
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import workitem_scheduler
    return workitem_scheduler


def read_json(path: Path) -> dict[str, Any]:
    try:
        raw = path.read_bytes()
        if raw.startswith(b"\xef\xbb\xbf"):
            raise ValueError("UTF-8 BOM is forbidden")
        value = json.loads(raw.decode("utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise ValueError(f"cannot read {path}: {exc}") from exc

    if not isinstance(value, dict):
        raise ValueError(f"{path} must contain a JSON object")

    return value


def state_revision(root: Path) -> int:
    path = root / "scheduler" / "state.json"

    if not path.exists():
        return 0

    state = read_json(path)
    revision = state.get("revision")

    if type(revision) is not int or revision < 0:
        raise ValueError("invalid scheduler state revision")

    return revision


def readiness_blocks(
    status_document: dict[str, Any],
    work_item_id: str,
) -> list[str]:
    checks = status_document.get("checks")

    if not isinstance(checks, list):
        raise ValueError("loop_status checks must be an array")

    reasons = []

    for check in checks:
        if not isinstance(check, dict):
            raise ValueError("loop_status check must be an object")

        if check.get("work_item_id") != work_item_id:
            continue

        check_id = check.get("id")
        if check_id not in {"pr_readiness", "circuit_breaker"}:
            continue

        status = check.get("status")
        reason = str(check.get("reason", ""))

        if status != "OK":
            reasons.append(reason or str(status))

        for blocked_reason in BLOCKING_READINESS_REASONS:
            if blocked_reason in reason:
                reasons.append(blocked_reason)

    return sorted(set(reasons))


def select_candidates(
    root: Path,
    status_document: dict[str, Any],
) -> list[dict[str, str]]:
    module = _load_scheduler_module()
    scheduler = module.Scheduler(root)

    # Existing validation is authoritative. No WorkItem fields are added.
    config = scheduler.load_config()
    by_id = {item["id"]: item for item in config["items"]}

    selected = []

    # Preserve configuration order. The existing DAG validator guarantees
    # graph integrity; dependencies_ready prevents selecting a child whose
    # parent has not reached MERGED.
    for item in config["items"]:
        if item["status"] not in ACTIVE_STATES:
            continue

        if not module.dependencies_ready(item, by_id):
            continue

        blockers = readiness_blocks(status_document, item["id"])
        if blockers:
            continue

        selected.append({
            "work_item_id": item["id"],
            "repository": item["repository"],
            "status": item["status"],
        })

    return selected


def run_tick(
    root: Path,
    status_file: Path,
    pr: str | None = None,
) -> int:
    root = root.resolve()

    before = state_revision(root)
    status_document = read_json(status_file)

    overall = status_document.get("overall")
    if overall not in {"OK", "DRIFT", "UNKNOWN"}:
        raise ValueError("invalid loop_status overall")

    candidates = select_candidates(root, status_document)
    after = state_revision(root)

    if before != after:
        raise RuntimeError(
            f"read-only invariant violated: revision "
            f"{before} -> {after}"
        )

    print("MA SCHEDULER: TICK")
    print("mode=read-only")
    print(f"pr={pr or 'all'}")
    print(f"loop_status={overall}")
    print(f"revision_before={before}")
    print(f"revision_after={after}")

    if not candidates:
        print("MA SCHEDULER: IDLE")
        print("selected=none")
        print("acquire=false")
        print("state_changed=false")
        print("merge=false")
        print("breaker_release=false")
        return EXIT_OK

    candidate = candidates[0]

    print("MA SCHEDULER: SELECTED")
    print(f"selected={candidate['work_item_id']}")
    print(f"repository={candidate['repository']}")
    print(f"status={candidate['status']}")
    print("acquire=false")
    print("dispatch=false")
    print("state_changed=false")
    print("merge=false")
    print("breaker_release=false")

    return EXIT_OK


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Read-only MA scheduler"
    )

    subparsers = parser.add_subparsers(
        dest="command",
        required=True,
    )

    for command in ("tick", "select"):
        sub = subparsers.add_parser(command)
        sub.add_argument(
            "--root",
            type=Path,
            default=Path.cwd(),
        )
        sub.add_argument(
            "--status-file",
            type=Path,
            required=True,
        )
        sub.add_argument(
            "--pr",
            default=None,
        )

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    try:
        return run_tick(
            args.root,
            args.status_file,
            args.pr,
        )
    except Exception as exc:
        print(f"MA SCHEDULER: ERROR: {exc}", file=sys.stderr)
        return EXIT_CONFIG


if __name__ == "__main__":
    raise SystemExit(main())
