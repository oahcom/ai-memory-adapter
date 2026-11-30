#!/usr/bin/env python3
"""Advisory PR write-path overlap checker.

Python 3.12 standard library only.

The path normalization and overlap implementation are shared with
workitem_scheduler.py. This module deliberately does not implement a
second overlap algorithm.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from workitem_scheduler import normalize_path, paths_overlap


EXIT_OK = 0
EXIT_WRITE_CONFLICT = 1
EXIT_CONFIG = 2
EXIT_INCOMPLETE = 3

ACTIVE_STATUS = "active"
TERMINAL_STATUSES = frozenset({
    "merged",
    "closed",
    "lock_released",
})
VALID_LOCK_STATUSES = TERMINAL_STATUSES | {ACTIVE_STATUS}

SHA_PATTERN = re.compile(r"^[0-9a-fA-F]{40,64}$")


class WriteLockError(ValueError):
    """Invalid write-lock declaration."""


@dataclass(frozen=True)
class WriteClaim:
    repo: str
    pr_number: int
    mode: str
    paths: tuple[str, ...]
    owner_pr: int
    base_sha: str
    status: str
    work_item_id: str


def _positive_integer(value: Any, field: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value <= 0:
        raise WriteLockError(f"{field} must be a positive integer")
    return value


def _nonempty_string(value: Any, field: str) -> str:
    if not isinstance(value, str) or not value.strip():
        raise WriteLockError(f"{field} must be a non-empty string")
    if value != value.strip():
        raise WriteLockError(f"{field} must not contain surrounding whitespace")
    return value


def parse_claim(item: Any) -> WriteClaim | None:
    """Validate and parse one optional work-item write_lock declaration.

    Items without write_lock are legacy/unclaimed work items and are skipped.
    A declared lock must be complete even when it is read-only or terminal.
    """

    if not isinstance(item, dict):
        raise WriteLockError("work item must be an object")

    if "write_lock" not in item:
        return None

    lock = item["write_lock"]
    if not isinstance(lock, dict):
        raise WriteLockError("write_lock must be an object")

    repo = item.get("repo", item.get("repository"))
    repo = _nonempty_string(repo, "repo")

    if "repo" in item and "repository" in item:
        if item["repo"] != item["repository"]:
            raise WriteLockError("repo and repository disagree")

    pr_number = _positive_integer(item.get("pr_number"), "pr_number")
    owner_pr = _positive_integer(lock.get("owner_pr"), "write_lock.owner_pr")

    if owner_pr != pr_number:
        raise WriteLockError(
            f"WRITE_LOCK_OWNER_MISMATCH: owner_pr={owner_pr}, "
            f"pr_number={pr_number}"
        )

    mode = lock.get("mode")
    if mode not in ("write", "read"):
        raise WriteLockError("write_lock.mode must be 'write' or 'read'")

    raw_paths = lock.get("paths")
    if not isinstance(raw_paths, list) or not raw_paths:
        raise WriteLockError("write_lock.paths must be a non-empty array")

    normalized_paths: list[str] = []
    seen: set[str] = set()

    for raw_path in raw_paths:
        try:
            normalized = normalize_path(raw_path)
        except Exception as exc:
            raise WriteLockError(
                f"WRITE_LOCK_PATH_INVALID: {raw_path!r}: {exc}"
            ) from exc

        if normalized in seen:
            raise WriteLockError(
                f"duplicate normalized write_lock path: {normalized}"
            )

        seen.add(normalized)
        normalized_paths.append(normalized)

    base_sha = _nonempty_string(lock.get("base_sha"), "write_lock.base_sha")
    if not SHA_PATTERN.fullmatch(base_sha):
        raise WriteLockError(
            "write_lock.base_sha must contain 40-64 hexadecimal characters"
        )

    status = lock.get("status")
    if not isinstance(status, str):
        raise WriteLockError("write_lock.status must be a string")

    status = status.lower()
    if status not in VALID_LOCK_STATUSES:
        raise WriteLockError(
            "write_lock.status must be active, merged, closed or lock_released"
        )

    work_item_id = item.get("id", "<unknown>")
    if not isinstance(work_item_id, str) or not work_item_id:
        work_item_id = "<unknown>"

    return WriteClaim(
        repo=repo,
        pr_number=pr_number,
        mode=mode,
        paths=tuple(normalized_paths),
        owner_pr=owner_pr,
        base_sha=base_sha,
        status=status,
        work_item_id=work_item_id,
    )


def load_claims(path: Path) -> list[WriteClaim]:
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except OSError as exc:
        raise WriteLockError(f"cannot read {path}: {exc}") from exc
    except json.JSONDecodeError as exc:
        raise WriteLockError(f"invalid JSON in {path}: {exc}") from exc

    if not isinstance(document, dict):
        raise WriteLockError("work-items document must be an object")

    if document.get("schema_version") != 1:
        raise WriteLockError("unsupported work-items schema_version")

    items = document.get("items")
    if not isinstance(items, list):
        raise WriteLockError("work-items.items must be an array")

    claims: list[WriteClaim] = []

    for index, item in enumerate(items):
        try:
            claim = parse_claim(item)
        except WriteLockError as exc:
            raise WriteLockError(f"items[{index}]: {exc}") from exc

        if claim is not None:
            claims.append(claim)

    return claims


def find_conflicts(
    claims: list[WriteClaim],
) -> list[tuple[WriteClaim, WriteClaim, str, str]]:
    """Return conflicting active write-claim path pairs."""

    conflicts: list[tuple[WriteClaim, WriteClaim, str, str]] = []

    active_writers = [
        claim
        for claim in claims
        if claim.status == ACTIVE_STATUS and claim.mode == "write"
    ]

    for index, left in enumerate(active_writers):
        for right in active_writers[index + 1:]:
            if left.repo.casefold() != right.repo.casefold():
                continue

            if left.pr_number == right.pr_number:
                continue

            for left_path in left.paths:
                for right_path in right.paths:
                    if paths_overlap(left_path, right_path):
                        conflicts.append(
                            (left, right, left_path, right_path)
                        )

    return conflicts


def check_file(path: Path) -> int:
    try:
        claims = load_claims(path)
    except WriteLockError as exc:
        print(f"WRITE_LOCK_METADATA_INVALID: {exc}", file=sys.stderr)
        print(
            "ACTION: REPAIR_DECLARATION before activation.",
            file=sys.stderr,
        )
        return EXIT_CONFIG

    conflicts = find_conflicts(claims)

    print(
        "WRITE_LOCK_SNAPSHOT: "
        f"claims={len(claims)} "
        f"active_writers={sum(1 for c in claims if c.status == ACTIVE_STATUS and c.mode == 'write')}"
    )

    if not claims:
        print(
            "WRITE_LOCK_ADVISORY: PASS "
            "(no declared write locks; coverage is not established)"
        )
        return EXIT_OK

    if not conflicts:
        print(
            "WRITE_LOCK_ADVISORY: PASS "
            "(no overlapping active write claims in supplied snapshot)"
        )
        return EXIT_OK

    for left, right, left_path, right_path in conflicts:
        print(
            "WRITE_PATH_CONFLICT: "
            f"repo={left.repo} "
            f"pr=#{left.pr_number} "
            f"work_item={left.work_item_id} "
            f"path={left_path!r} "
            f"overlaps "
            f"pr=#{right.pr_number} "
            f"work_item={right.work_item_id} "
            f"path={right_path!r}"
        )
        print(
            "ACTION: BLOCK_SECOND_ACTIVE_PR "
            "(advisory only; resolve overlapping write ownership before activation)."
        )

    print(f"WRITE_LOCK_ADVISORY: CONFLICTS count={len(conflicts)}")
    return EXIT_WRITE_CONFLICT


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Advisory same-repository PR write-path overlap checker."
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=Path.cwd(),
        help="repository root (default: current directory)",
    )
    parser.add_argument(
        "--work-items",
        type=Path,
        default=Path("scheduler/work-items.json"),
        help="work-items JSON path relative to --root unless absolute",
    )

    args = parser.parse_args(argv)

    path = args.work_items
    if not path.is_absolute():
        path = args.root / path

    if not path.is_file():
        print(
            f"WRITE_LOCK_SNAPSHOT_INCOMPLETE: file does not exist: {path}",
            file=sys.stderr,
        )
        return EXIT_INCOMPLETE

    return check_file(path)


if __name__ == "__main__":
    raise SystemExit(main())
