#!/usr/bin/env python3
"""Deterministic WorkItem DAG, lease, event, and Git integrity scheduler."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import time
import uuid

from contextlib import contextmanager
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path


AID_RE = re.compile(r"^AID-[0-9]{4}-[0-9]{3}$")
SHA_RE = re.compile(r"^[0-9a-f]{40,64}$")
EVENT_ID_RE = re.compile(r"^evt-[0-9a-f]{64}$")
EVENT_TYPES = {"WORK_ITEM_MERGED", "RETRY_FAILURE", "CIRCUIT_BREAKER_OPEN", "CIRCUIT_BREAKER_RELEASED"}  # STAGE2A_EVENT_TYPES

TTL_SECONDS = 1800
RENEW_INTERVAL_SECONDS = 600
LOCK_STALE_SECONDS = 1800
CAS_RETRIES = 3

EXIT_CONFIG = 2
EXIT_BLOCKED = 3
EXIT_TOKEN = 4
EXIT_INTEGRITY = 5
EXIT_GIT = 6
EXIT_CONFLICT = 7

TERMINAL = {"MERGED"}
ACTIVE_STATES = {"READY", "ACTIVE"}
VALID_STATES = {
    "PLANNED",
    "READY",
    "ACTIVE",
    "REBASE_REQUIRED",
    "BLOCKED",
    "MERGED",
}


class SchedulerError(Exception):
    def __init__(self, message: str, code: int = EXIT_CONFIG):
        super().__init__(message)
        self.code = code


class GitError(SchedulerError):
    def __init__(self, message: str):
        super().__init__(message, EXIT_GIT)


@dataclass(frozen=True)
class Lease:
    work_item_id: str
    token: str
    acquired_at: int
    expires_at: int
    paths: tuple[str, ...]


class GitRunner:
    """All Git subprocess access is isolated here."""

    def __init__(self, cwd: Path):
        self.cwd = cwd

    def run(self, *args: str) -> str:
        result = subprocess.run(
            ["git", *args],
            cwd=self.cwd,
            text=True,
            encoding="utf-8",
            errors="strict",
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
        if result.returncode:
            raise GitError(
                f"git {' '.join(args)} failed: {result.stderr.strip()}"
            )
        return result.stdout.strip()

    def files(self, base: str, head: str, triple_dot: bool = False) -> list[str]:
        comparison = f"{base}...{head}" if triple_dot else f"{base}..{head}"
        raw = self.run(
            "diff", "--name-only", "--no-renames", "-z", comparison
        )
        return sorted(set(path for path in raw.split("\0") if path))

    def blob(self, revision: str, path: str) -> str | None:
        result = subprocess.run(
            ["git", "rev-parse", f"{revision}:{path}"],
            cwd=self.cwd,
            text=True,
            encoding="utf-8",
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
        if result.returncode:
            return None
        return result.stdout.strip()

    def commit_audit(self, original_base: str, original_head: str,
                     new_base: str, new_head: str) -> dict:
        original_commits = self.run(
            "log", "--reverse", "--format=%H", f"{original_base}..{original_head}"
        ).splitlines()
        rebased_commits = self.run(
            "log", "--reverse", "--format=%H", f"{new_base}..{new_head}"
        ).splitlines()
        cherry = self.run("cherry", "-v", new_base, original_head)
        if original_commits and rebased_commits:
            range_diff = self.run(
                "range-diff", "--no-color",
                f"{original_base}..{original_head}",
                f"{new_base}..{new_head}",
            )
        elif original_commits:
            range_diff = "\n".join(
                f"< {commit[:12]} {commit}" for commit in original_commits
            )
        else:
            range_diff = "\n".join(
                f"> {commit[:12]} {commit}" for commit in rebased_commits
            )
        # A '+' commit not represented by an exact '=' range-diff match is
        # not automatically accepted. It may have been dropped or rewritten;
        # fail closed so a reviewer can inspect its actual patch/behavior.
        plus_hashes = {
            line.split()[1] for line in cherry.splitlines()
            if line.startswith("+") and len(line.split()) > 1
        }
        unresolved = []
        if original_commits and not rebased_commits:
            unresolved.extend(
                {"commit": commit[:12], "marker": "<"}
                for commit in original_commits
                if any(commit.startswith(short) or short.startswith(commit[:12])
                       for short in plus_hashes)
            )
        for line in range_diff.splitlines():
            match = re.match(r"^\s*\d+:\s+([0-9a-f]+)\s+([=!<>])", line)
            if match and match.group(2) in {"!", "<"}:
                short = match.group(1)
                if any(commit.startswith(short) for commit in plus_hashes):
                    unresolved.append({"commit": short, "marker": match.group(2)})
        return {
            "original_commits": original_commits,
            "rebased_commits": rebased_commits,
            "original_commit_diffs": {
                commit: self.run("show", "--format=", "--no-ext-diff",
                                 "--no-renames", commit)
                for commit in original_commits
            },
            "rebased_commit_diffs": {
                commit: self.run("show", "--format=", "--no-ext-diff",
                                 "--no-renames", commit)
                for commit in rebased_commits
            },
            "cherry": cherry.splitlines(),
            "range_diff": range_diff.splitlines(),
            "unresolved_commits": unresolved,
        }


def normalize_path(value: str) -> str:
    if not isinstance(value, str) or not value:
        raise SchedulerError("path must be a non-empty string")

    if (
        value.startswith("/")
        or "\\" in value
        or ":" in value
        or "*" in value
        or "?" in value
        or "//" in value
    ):
        raise SchedulerError(f"invalid path prefix: {value}")

    parts = value.rstrip("/").split("/")
    if not parts or any(part in ("", ".", "..") for part in parts):
        raise SchedulerError(f"invalid path prefix: {value}")

    return "/".join(parts)


def paths_overlap(left: str, right: str) -> bool:
    a = normalize_path(left)
    b = normalize_path(right)
    # Compare canonical filesystem identities while preserving the original
    # normalized paths in leases and diagnostic messages.
    #
    # NFC handles canonically equivalent Unicode spellings. casefold()
    # prevents case-sensitive CI from approving collisions that can occur
    # on case-insensitive development filesystems.
    import unicodedata

    a_key = unicodedata.normalize("NFC", a).casefold()
    b_key = unicodedata.normalize("NFC", b).casefold()
    return (
        a_key == b_key
        or a_key.startswith(b_key + "/")
        or b_key.startswith(a_key + "/")
    )


def validate_item(item: dict) -> None:
    required = {"id", "repository", "depends_on", "paths", "status"}
    if not isinstance(item, dict) or not required.issubset(item):
        raise SchedulerError("WorkItem missing required fields")

    if not isinstance(item["id"], str) or not AID_RE.fullmatch(item["id"]):
        raise SchedulerError(f"invalid WorkItem ID: {item.get('id')}")

    if not isinstance(item["repository"], str) or not item["repository"]:
        raise SchedulerError(f"{item['id']}: invalid repository")

    if item["status"] not in VALID_STATES:
        raise SchedulerError(f"{item['id']}: invalid status")

    if not isinstance(item["depends_on"], list):
        raise SchedulerError(f"{item['id']}: depends_on must be an array")

    if not isinstance(item["paths"], list) or not item["paths"]:
        raise SchedulerError(f"{item['id']}: paths must be non-empty")

    for path in item["paths"]:
        normalize_path(path)

    if len(set(item["paths"])) != len(item["paths"]):
        raise SchedulerError(f"{item['id']}: duplicate paths")


def validate_dag(items: list[dict]) -> None:
    by_id = {}

    for item in items:
        validate_item(item)
        if item["id"] in by_id:
            raise SchedulerError(f"duplicate WorkItem: {item['id']}")
        by_id[item["id"]] = item

    for item in items:
        for parent_id in item["depends_on"]:
            if parent_id == item["id"]:
                raise SchedulerError(f"self edge: {parent_id}")

            parent = by_id.get(parent_id)
            if parent is None:
                raise SchedulerError(
                    f"edge references missing node: {parent_id}"
                )

            if parent["repository"] != item["repository"]:
                raise SchedulerError(
                    f"cross-repository edge: {parent_id} -> {item['id']}"
                )

    visiting = set()
    visited = set()

    def visit(node_id: str) -> None:
        if node_id in visiting:
            raise SchedulerError(f"DAG cycle detected at {node_id}")
        if node_id in visited:
            return

        visiting.add(node_id)
        for parent_id in by_id[node_id]["depends_on"]:
            visit(parent_id)
        visiting.remove(node_id)
        visited.add(node_id)

    for node_id in by_id:
        visit(node_id)


def dependencies_ready(item: dict, by_id: dict[str, dict]) -> bool:
    return all(
        by_id[parent]["status"] in TERMINAL
        for parent in item["depends_on"]
    )


def canonical_json(data: object) -> str:
    return json.dumps(
        data,
        ensure_ascii=False,
        sort_keys=True,
        separators=(",", ":"),
    )


def atomic_write(path: Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + "." + uuid.uuid4().hex + ".tmp")
    payload = json.dumps(
        data, ensure_ascii=False, indent=2, sort_keys=True
    ) + "\n"

    try:
        with temporary.open("x", encoding="utf-8", newline="\n") as handle:
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary, path)
    finally:
        if temporary.exists():
            temporary.unlink()


def empty_state() -> dict:
    return {
        "schema_version": 2,
        "revision": 0,
        "leases": {},
        "events": {
            "schema_version": 1,
            "consumed": {},
            "dead_letters": [],
            "failures": [],
            "failures_history_complete": True,
            "pending": None,
        },
        "reports": {},
    }


def deterministic_event_id(work_item_id: str, event_type: str) -> str:
    canonical = f"{work_item_id}:{event_type}".encode("utf-8")
    return "evt-" + hashlib.sha256(canonical).hexdigest()


def deterministic_retry_failure_event_id(
    work_item_id: str,
    failure_signature: str,
    round_number: int,
) -> str:
    canonical = (
        f"{work_item_id}:RETRY_FAILURE:{round_number}:{failure_signature}"
    ).encode("utf-8")
    return "evt-" + hashlib.sha256(canonical).hexdigest()


# STAGE2A_EVENT_ID_HELPERS
def deterministic_circuit_breaker_open_event_id(
    work_item_id: str,
    trigger_event_id: str,
) -> str:
    canonical = (
        f"{work_item_id}:CIRCUIT_BREAKER_OPEN:{trigger_event_id}"
    ).encode("utf-8")
    return "evt-" + hashlib.sha256(canonical).hexdigest()


def deterministic_circuit_breaker_released_event_id(
    work_item_id: str,
    breaker_event_id: str,
) -> str:
    canonical = (
        f"{work_item_id}:CIRCUIT_BREAKER_RELEASED:{breaker_event_id}"
    ).encode("utf-8")
    return "evt-" + hashlib.sha256(canonical).hexdigest()


def _parse_epoch(value: str) -> int:
    if not isinstance(value, str):
        raise SchedulerError("invalid occurred_at")
    try:
        stamp = value[:-1] + "+00:00" if value.endswith("Z") else value
        parsed = datetime.fromisoformat(stamp)
        if parsed.tzinfo is None or parsed.utcoffset() is None:
            raise ValueError("timezone required")
        return int(parsed.timestamp())
    except (ValueError, OverflowError) as exc:
        raise SchedulerError("invalid occurred_at") from exc


def validate_event(event: object) -> dict:
    if not isinstance(event, dict):
        raise SchedulerError("event envelope must be an object")

    required = {
        "schema_version",
        "event_id",
        "event_type",
        "occurred_at",
        "work_item_id",
        "payload",
    }
    if set(event) != required:
        raise SchedulerError("invalid event envelope fields")

    if type(event["schema_version"]) is not int or event["schema_version"] != 1:
        raise SchedulerError("unsupported event schema_version")

    event_type = event["event_type"]
    if event_type not in EVENT_TYPES:
        raise SchedulerError(f"unsupported event type: {event_type}")

    item_id = event["work_item_id"]
    if not isinstance(item_id, str) or not AID_RE.fullmatch(item_id):
        raise SchedulerError("invalid event work_item_id")

    # STAGE2A_EVENT_ID_VALIDATION
    if event_type == "WORK_ITEM_MERGED":
        expected_id = deterministic_event_id(item_id, event_type)
    elif event_type == "RETRY_FAILURE":
        payload_for_id = event["payload"]
        if not isinstance(payload_for_id, dict):
            raise SchedulerError("invalid RETRY_FAILURE payload")
        signature_for_id = payload_for_id.get("failure_signature")
        round_for_id = payload_for_id.get("round")
        if (
            not isinstance(signature_for_id, str)
            or type(round_for_id) is not int
        ):
            raise SchedulerError("invalid RETRY_FAILURE payload")
        expected_id = deterministic_retry_failure_event_id(
            item_id, signature_for_id, round_for_id
        )
    elif event_type == "CIRCUIT_BREAKER_OPEN":
        payload_for_id = event["payload"]
        if not isinstance(payload_for_id, dict):
            raise SchedulerError("invalid CIRCUIT_BREAKER_OPEN payload")
        trigger_for_id = payload_for_id.get("trigger_event_id")
        if not isinstance(trigger_for_id, str):
            raise SchedulerError("invalid CIRCUIT_BREAKER_OPEN payload")
        expected_id = deterministic_circuit_breaker_open_event_id(
            item_id, trigger_for_id
        )
    else:
        payload_for_id = event["payload"]
        if not isinstance(payload_for_id, dict):
            raise SchedulerError("invalid CIRCUIT_BREAKER_RELEASED payload")
        breaker_for_id = payload_for_id.get("breaker_event_id")
        if not isinstance(breaker_for_id, str):
            raise SchedulerError("invalid CIRCUIT_BREAKER_RELEASED payload")
        expected_id = deterministic_circuit_breaker_released_event_id(
            item_id, breaker_for_id
        )
    if event["event_id"] != expected_id:
        raise SchedulerError("non-canonical event_id")

    if not isinstance(event["occurred_at"], str):
        raise SchedulerError("invalid occurred_at")
    try:
        stamp = event["occurred_at"]
        parsed = datetime.fromisoformat(
            stamp[:-1] + "+00:00" if stamp.endswith("Z") else stamp
        )
        if parsed.tzinfo is None or parsed.utcoffset() is None:
            raise ValueError("timezone required")
    except ValueError as exc:
        raise SchedulerError("invalid occurred_at") from exc

    payload = event["payload"]
    if not isinstance(payload, dict):
        raise SchedulerError(f"invalid {event_type} payload")

    # STAGE2A_PAYLOAD_VALIDATION
    if event_type == "WORK_ITEM_MERGED":
        if set(payload) != {"merge_sha"}:
            raise SchedulerError("invalid WORK_ITEM_MERGED payload")
        merge_sha = payload["merge_sha"]
        if not isinstance(merge_sha, str) or not SHA_RE.fullmatch(merge_sha):
            raise SchedulerError("invalid merge_sha")
    elif event_type == "RETRY_FAILURE":
        if set(payload) != {"failure_signature", "round"}:
            raise SchedulerError("invalid RETRY_FAILURE payload")
        signature = payload["failure_signature"]
        round_number = payload["round"]
        if (
            not isinstance(signature, str)
            or not signature.strip()
            or len(signature) > 512
        ):
            raise SchedulerError("invalid failure_signature")
        if type(round_number) is not int or round_number < 1:
            raise SchedulerError("invalid retry round")
    elif event_type == "CIRCUIT_BREAKER_OPEN":
        if set(payload) != {
            "failure_signature", "trigger_event_id", "cooldown_seconds"
        }:
            raise SchedulerError("invalid CIRCUIT_BREAKER_OPEN payload")
        signature = payload["failure_signature"]
        trigger_id = payload["trigger_event_id"]
        cooldown = payload["cooldown_seconds"]
        if (
            not isinstance(signature, str)
            or not signature.strip()
            or len(signature) > 512
        ):
            raise SchedulerError("invalid failure_signature")
        if not isinstance(trigger_id, str) or not EVENT_ID_RE.fullmatch(trigger_id):
            raise SchedulerError("invalid trigger_event_id")
        if type(cooldown) is not int or cooldown < 1:
            raise SchedulerError("invalid cooldown_seconds")
    else:
        if set(payload) != {
            "failure_signature", "breaker_event_id", "approved_by"
        }:
            raise SchedulerError("invalid CIRCUIT_BREAKER_RELEASED payload")
        signature = payload["failure_signature"]
        breaker_id = payload["breaker_event_id"]
        approved_by = payload["approved_by"]
        if (
            not isinstance(signature, str)
            or not signature.strip()
            or len(signature) > 512
        ):
            raise SchedulerError("invalid failure_signature")
        if not isinstance(breaker_id, str) or not EVENT_ID_RE.fullmatch(breaker_id):
            raise SchedulerError("invalid breaker_event_id")
        if not isinstance(approved_by, str) or not approved_by.strip():
            raise SchedulerError("invalid approved_by")

    return event



__all__ = [n for n in globals() if not n.startswith('__')]
