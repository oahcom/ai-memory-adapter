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


class Scheduler:
    def __init__(self, root: Path):
        self.root = root.resolve()
        self.config = self.root / "scheduler" / "work-items.json"
        self.state = self.root / "scheduler" / "state.json"
        self.lock = self.root / "scheduler" / ".scheduler.lock"

    def load_config(self) -> dict:
        try:
            raw = self.config.read_bytes()
            if raw.startswith(b"\xef\xbb\xbf"):
                raise SchedulerError("config must not contain UTF-8 BOM")
            data = json.loads(raw.decode("utf-8"))
        except SchedulerError:
            raise
        except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise SchedulerError(f"cannot read config: {exc}") from exc

        if not isinstance(data, dict) or data.get("schema_version") != 1:
            raise SchedulerError("unsupported schema_version")

        items = data.get("items")
        if not isinstance(items, list):
            raise SchedulerError("items must be an array")

        validate_dag(items)
        return data

    def _read_state_disk(self) -> dict | None:
        if not self.state.exists():
            return None

        try:
            raw = self.state.read_bytes()
            if raw.startswith(b"\xef\xbb\xbf"):
                raise SchedulerError("state ledger must not contain UTF-8 BOM")
            data = json.loads(raw.decode("utf-8"))
        except SchedulerError:
            raise
        except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise SchedulerError(f"invalid state ledger: {exc}") from exc

        if not isinstance(data, dict):
            raise SchedulerError("invalid state ledger schema")
        return data

    def _migrate_state(self, data: dict) -> dict:
        if data.get("schema_version") == 2:
            required = {"revision", "leases", "events", "reports"}
            if not required.issubset(data):
                raise SchedulerError("invalid state ledger schema")
            if type(data["revision"]) is not int or data["revision"] < 0:
                raise SchedulerError("invalid state revision")
            events = data["events"]
            if not isinstance(events, dict):
                raise SchedulerError("invalid event ledger")
            if events.get("schema_version") != 1:
                raise SchedulerError("invalid event ledger schema")
            for key in ("consumed", "dead_letters"):
                if key not in events:
                    raise SchedulerError("invalid event ledger schema")
            if "pending" not in events:
                events["pending"] = None
            if "failures" not in events:
                events["failures"] = []
                events["failures_history_complete"] = False
            elif isinstance(events["failures"], list):
                if "failures_history_complete" not in events:
                    events["failures_history_complete"] = True
            if (
                "failures_history_complete" in events
                and type(events["failures_history_complete"]) is not bool
            ):
                raise SchedulerError("invalid event ledger schema")
            return data

        if data.get("schema_version") != 1:
            raise SchedulerError("invalid state ledger schema")

        required = {"leases", "events", "reports"}
        if not required.issubset(data):
            raise SchedulerError("invalid state ledger schema")

        old_events = data["events"]
        if not isinstance(old_events, dict):
            raise SchedulerError("invalid legacy event ledger")

        consumed = {}
        for event_id, payload in old_events.items():
            consumed[event_id] = {
                "event": {
                    "schema_version": 0,
                    "event_id": event_id,
                    "event_type": "LEGACY",
                    "work_item_id": payload.get("work_item_id"),
                    "payload": payload,
                },
                "result": {
                    "status": "LEGACY_CONSUMED",
                    "work_item_id": payload.get("work_item_id"),
                },
                "consumed_revision": 0,
                "legacy": True,
            }

        migrated = {
            "schema_version": 2,
            "revision": 0,
            "leases": data["leases"],
            "events": {
                "schema_version": 1,
                "consumed": consumed,
                "dead_letters": [],
                "failures": [],
                "failures_history_complete": False,
                "pending": None,
            },
            "reports": data["reports"],
        }
        return migrated

    def load_state(self) -> dict:
        data = self._read_state_disk()
        if data is None:
            return empty_state()

        original = json.loads(canonical_json(data))
        migrated = self._migrate_state(data)
        if data.get("schema_version") == 1 or migrated != original:
            atomic_write(self.state, migrated)
        return migrated

    def _disk_revision(self) -> int:
        data = self._read_state_disk()
        if data is None:
            return 0
        migrated = self._migrate_state(data)
        return migrated["revision"]

    def save_state(
        self,
        state: dict,
        expected_revision: int | None = None,
    ) -> dict:
        expected = (
            state.get("revision", 0)
            if expected_revision is None
            else expected_revision
        )

        original = json.loads(canonical_json(state))
        base_revision = expected
        for attempt in range(CAS_RETRIES):
            latest_raw = self._read_state_disk()
            latest = empty_state() if latest_raw is None else self._migrate_state(latest_raw)
            actual = latest["revision"]
            candidate = json.loads(canonical_json(original))
            if actual != base_revision:
                # Rebase only disjoint, monotonic changes. Never replace an
                # event ledger wholesale: dead letters and consumed IDs are
                # durable idempotency evidence and must not be lost.
                candidate = json.loads(canonical_json(latest))
                # Lease mutations (renew/release/expiry) are not safely
                # inferable from a caller's already-mutated snapshot, so the
                # latest lease map wins on a stale revision. Reports are
                # append-by-WorkItem in this API: add absent keys, but reject
                # a competing value for an existing key.
                for key, record in original.get("reports", {}).items():
                    current = latest["reports"].get(key)
                    if current is None:
                        candidate["reports"][key] = record
                    elif current != record:
                        raise SchedulerError(
                            f"state revision conflict: reports.{key} changed concurrently",
                            EXIT_CONFLICT,
                        )
                proposed_events = original.get("events", {})
                latest_events = latest.get("events", {})
                for event_id, record in proposed_events.get("consumed", {}).items():
                    current = latest_events["consumed"].get(event_id)
                    if current is None:
                        candidate["events"]["consumed"][event_id] = record
                    elif current != record:
                        raise SchedulerError("event replay payload conflict", EXIT_CONFLICT)
                for key in ("dead_letters", "failures"):
                    combined = list(latest_events.get(key, []))
                    known = {canonical_json(item) for item in combined}
                    for item in proposed_events.get(key, []):
                        marker = canonical_json(item)
                        if marker not in known:
                            combined.append(item)
                            known.add(marker)
                    candidate["events"][key] = combined
                for key in ("pending", "failures_history_complete"):
                    proposed = proposed_events.get(key)
                    current = latest_events.get(key)
                    if proposed != current:
                        raise SchedulerError(
                            f"event {key} changed concurrently", EXIT_CONFLICT
                        )
            candidate["schema_version"] = 2
            candidate["revision"] = actual + 1
            # Recheck immediately before replace; a competing writer causes
            # another bounded merge attempt rather than a blind overwrite.
            if self._disk_revision() != actual:
                if attempt + 1 < CAS_RETRIES:
                    time.sleep(0.01 * (2 ** attempt))
                    continue
                raise SchedulerError("state revision conflict: retry limit exhausted", EXIT_CONFLICT)
            atomic_write(self.state, candidate)
            state.clear()
            state.update(candidate)
            return candidate
        raise SchedulerError("state revision conflict: retry limit exhausted", EXIT_CONFLICT)

    def tick(self, now: int | None = None) -> dict:
        """Return ready DAG nodes and reclaim expired leases under the state CAS."""
        now = int(time.time()) if now is None else now
        with self.mutex():
            self._recover_pending()
            config = self.load_config()
            by_id = {item["id"]: item for item in config["items"]}
            state = self.load_state()
            expired = sorted(key for key, lease in state["leases"].items()
                             if lease.get("expires_at", 0) <= now)
            for key in expired:
                state["leases"].pop(key, None)
            ready = [item["id"] for item in config["items"]
                     if item["status"] in ACTIVE_STATES and dependencies_ready(item, by_id)]
            rebase = [item["id"] for item in config["items"]
                      if item["status"] == "REBASE_REQUIRED"]
            if expired:
                self.save_state(state, expected_revision=state["revision"])
            return {"ready": ready, "expired_leases": expired,
                    "rebase_required": rebase, "revision": state["revision"]}

    def rebase(self, item_id: str, worktree: Path, upstream: str,
               original_base: str, original_head: str, execute: bool = False) -> dict:
        """Plan or perform a controlled rebase, then verify the original path set."""
        item, _ = self.get_item(item_id)
        if item["status"] != "REBASE_REQUIRED":
            raise SchedulerError(
                f"{item_id} is not awaiting rebase", EXIT_BLOCKED
            )
        worktree = worktree.resolve()
        if not worktree.is_dir() or not (worktree / ".git").exists():
            raise SchedulerError("rebase worktree must be an existing Git worktree")
        runner = GitRunner(worktree)
        if runner.run("rev-parse", "--show-toplevel") != str(worktree):
            raise SchedulerError("--worktree must name the Git worktree root")
        for value in (original_base, original_head):
            if not SHA_RE.fullmatch(value):
                raise SchedulerError(f"invalid recorded Git SHA: {value}")
        if not upstream or upstream.startswith("-"):
            raise SchedulerError("invalid rebase upstream")
        upstream = runner.run("rev-parse", "--verify", f"{upstream}^{{commit}}")
        current_head = runner.run("rev-parse", "HEAD")
        current_base = runner.run("merge-base", "HEAD", upstream)
        plan = {"work_item_id": item_id, "worktree": str(worktree),
                "upstream": upstream, "original_base": original_base,
                "original_head": original_head, "current_head": current_head,
                "current_base": current_base, "execute": bool(execute)}
        if not execute:
            return {"mode": "dry-run", **plan}
        if current_head != original_head:
            raise SchedulerError("worktree HEAD differs from recorded original_head", EXIT_CONFLICT)
        if runner.run("status", "--porcelain"):
            raise SchedulerError("rebase worktree must be clean before --execute", EXIT_BLOCKED)
        runner.run("rebase", upstream)
        new_head = runner.run("rev-parse", "HEAD")
        new_base = runner.run("merge-base", "HEAD", upstream)
        report = self.verify(item_id, original_base, original_head,
                             new_base, new_head, runner)
        if report["result"] != "PASS":
            raise SchedulerError("rebase verification detected missing PR changes", EXIT_INTEGRITY)
        # Project the verified transition through the existing durable
        # pending-config protocol. A crash after the intent write is replayed
        # by the next scheduler operation; unverified rebases never clear the
        # REBASE_REQUIRED state.
        with self.mutex():
            self._recover_pending()
            config = self.load_config()
            current = next((entry for entry in config["items"]
                            if entry["id"] == item_id), None)
            if current is None or current["status"] != "REBASE_REQUIRED":
                raise SchedulerError("WorkItem changed during rebase", EXIT_CONFLICT)
            target = json.loads(canonical_json(config))
            next(entry for entry in target["items"]
                 if entry["id"] == item_id)["status"] = "READY"
            state = self.load_state()
            if state["events"].get("pending") is not None:
                raise SchedulerError("another scheduler transaction is pending", EXIT_CONFLICT)
            state["events"]["pending"] = {
                "transaction_id": uuid.uuid4().hex,
                "event_id": f"rebase:{item_id}:{new_head}",
                "target_config": target,
                "result": {"status": "REBASE_VERIFIED", "new_head": new_head},
            }
            self.save_state(state, expected_revision=state["revision"])
            self._recover_pending()
        return {"mode": "executed", **plan, "new_base": new_base,
                "new_head": new_head, "verification": report}

    def _cleanup_temporary_files(self) -> None:
        for name in ("state.json.*.tmp", "work-items.json.*.tmp"):
            for path in self.state.parent.glob(name):
                try:
                    path.unlink()
                except FileNotFoundError:
                    pass

    @contextmanager
    def mutex(self):
        self.lock.parent.mkdir(parents=True, exist_ok=True)
        deadline = time.monotonic() + 10

        while True:
            try:
                fd = os.open(
                    self.lock,
                    os.O_CREAT | os.O_EXCL | os.O_WRONLY,
                    0o600,
                )
                try:
                    os.write(fd, str(os.getpid()).encode("ascii"))
                    os.fsync(fd)
                finally:
                    os.close(fd)
                break
            except FileExistsError:
                try:
                    age = time.time() - self.lock.stat().st_mtime
                    if age > LOCK_STALE_SECONDS:
                        self.lock.unlink()
                        continue
                except FileNotFoundError:
                    continue

                if time.monotonic() >= deadline:
                    raise SchedulerError("scheduler mutex timeout")
                time.sleep(0.05)

        try:
            self._cleanup_temporary_files()
            yield
        finally:
            try:
                self.lock.unlink()
            except FileNotFoundError:
                pass

    def _recover_pending(self) -> None:
        state = self.load_state()
        pending = state["events"].get("pending")
        if pending is None:
            return

        target = pending.get("target_config")
        if not isinstance(target, dict):
            raise SchedulerError("invalid pending transaction", EXIT_INTEGRITY)

        validate_dag(target.get("items", []))
        atomic_write(self.config, target)

        state["events"]["pending"] = None
        self.save_state(state, expected_revision=state["revision"])

    def get_item(self, item_id: str) -> tuple[dict, dict]:
        config = self.load_config()
        by_id = {item["id"]: item for item in config["items"]}
        item = by_id.get(item_id)
        if item is None:
            raise SchedulerError(f"unknown WorkItem: {item_id}")
        return item, by_id

    def check_dependencies(self, item: dict, by_id: dict) -> None:
        for parent_id in item["depends_on"]:
            parent = by_id[parent_id]
            if parent["status"] != "MERGED":
                raise SchedulerError(
                    f"dependency blocked: {parent_id} -> {item['id']}",
                    EXIT_BLOCKED,
                )

    def acquire(self, item_id: str) -> Lease:
        with self.mutex():
            self._recover_pending()
            item, by_id = self.get_item(item_id)
            self.check_dependencies(item, by_id)

            if item["status"] not in ACTIVE_STATES:
                raise SchedulerError(
                    f"{item_id} cannot acquire in {item['status']}",
                    EXIT_BLOCKED,
                )

            state = self.load_state()
            # STAGE2A_ACQUIRE_GUARD
            self._assert_circuit_breaker_closed(item_id, state)
            now = int(time.time())
            state["leases"] = {
                key: lease
                for key, lease in state["leases"].items()
                if lease["expires_at"] > now
            }

            if item_id in state["leases"]:
                raise SchedulerError(
                    f"{item_id} already owns a lease",
                    EXIT_BLOCKED,
                )

            requested = [normalize_path(path) for path in item["paths"]]
            for owner, lease in state["leases"].items():
                other, _ = self.get_item(owner)
                if other["repository"] != item["repository"]:
                    continue
                for left in requested:
                    for right in lease["paths"]:
                        if paths_overlap(left, right):
                            raise SchedulerError(
                                f"path conflict: {item_id}:{left} "
                                f"overlaps {owner}:{right}",
                                EXIT_BLOCKED,
                            )

            token = uuid.uuid4().hex
            record = {
                "work_item_id": item_id,
                "token": token,
                "acquired_at": now,
                "expires_at": now + TTL_SECONDS,
                "paths": requested,
            }
            state["leases"][item_id] = record
            self.save_state(state, expected_revision=state["revision"])

            return Lease(
                item_id, token, now, now + TTL_SECONDS, tuple(requested)
            )

    def renew(self, item_id: str, token: str) -> int:
        with self.mutex():
            self._recover_pending()
            item, by_id = self.get_item(item_id)
            self.check_dependencies(item, by_id)

            state = self.load_state()
            # STAGE2A_RENEW_GUARD
            self._assert_circuit_breaker_closed(item_id, state)
            record = state["leases"].get(item_id)
            now = int(time.time())

            if not record or record["expires_at"] <= now:
                raise SchedulerError(
                    "lease expired; reacquire required", EXIT_TOKEN
                )
            if record["token"] != token:
                raise SchedulerError("lease token mismatch", EXIT_TOKEN)
            if item["status"] not in ACTIVE_STATES:
                raise SchedulerError(
                    "WorkItem is not renewable", EXIT_BLOCKED
                )

            record["expires_at"] = now + TTL_SECONDS
            self.save_state(state, expected_revision=state["revision"])
            return record["expires_at"]

    def release(self, item_id: str, token: str) -> None:
        with self.mutex():
            self._recover_pending()
            state = self.load_state()
            record = state["leases"].get(item_id)

            if not record or record["token"] != token:
                raise SchedulerError("lease token mismatch", EXIT_TOKEN)

            del state["leases"][item_id]
            self.save_state(state, expected_revision=state["revision"])

    def _dead_letter(self, event: object, reason: str) -> None:
        with self.mutex():
            self._recover_pending()
            state = self.load_state()
            item_id = (
                event.get("work_item_id")
                if isinstance(event, dict)
                else None
            )
            event_id = (
                event.get("event_id")
                if isinstance(event, dict)
                else None
            )
            state["events"]["dead_letters"].append({
                "received_at": datetime.now().astimezone().isoformat(),
                "work_item_id": item_id,
                "event_id": event_id,
                "reason": reason,
                "event": event,
            })
            self.save_state(state, expected_revision=state["revision"])

    def record_retry_failure(
        self,
        item_id: str,
        failure_signature: str,
        round_number: int,
        occurred_at: str | None = None,
    ) -> dict:
        stamp = occurred_at or datetime.now().astimezone().isoformat()
        event = {
            "schema_version": 1,
            "event_id": deterministic_retry_failure_event_id(
                item_id, failure_signature, round_number
            ),
            "event_type": "RETRY_FAILURE",
            "occurred_at": stamp,
            "work_item_id": item_id,
            "payload": {
                "failure_signature": failure_signature,
                "round": round_number,
            },
        }
        validate_event(event)

        with self.mutex():
            self._recover_pending()
            config = self.load_config()
            by_id = {item["id"]: item for item in config["items"]}
            item = by_id.get(item_id)
            if item is None:
                raise SchedulerError(f"unknown WorkItem: {item_id}")
            if item["status"] == "MERGED":
                raise SchedulerError(
                    "cannot record retry failure for MERGED WorkItem",
                    EXIT_BLOCKED,
                )

            state = self.load_state()
            failures = state["events"].get("failures")
            if failures is None:
                failures = []
                state["events"]["failures"] = failures
            if not isinstance(failures, list):
                raise SchedulerError(
                    "invalid retry failure history", EXIT_INTEGRITY
                )

            for previous in failures:
                if not isinstance(previous, dict):
                    raise SchedulerError(
                        "invalid retry failure history record", EXIT_INTEGRITY
                    )
                if previous.get("event_id") != event["event_id"]:
                    continue
                identity = (
                    previous.get("event_type"),
                    previous.get("work_item_id"),
                    previous.get("payload"),
                )
                expected_identity = (
                    event["event_type"],
                    event["work_item_id"],
                    event["payload"],
                )
                if identity != expected_identity:
                    raise SchedulerError(
                        "retry failure replay payload mismatch", EXIT_BLOCKED
                    )
                return {
                    "status": "REPLAYED",
                    "event_id": event["event_id"],
                    "work_item_id": item_id,
                    "failure_signature": failure_signature,
                    "round": round_number,
                    "revision": state["revision"],
                }

            failures.append(event)
            self.save_state(state, expected_revision=state["revision"])
            return {
                "status": "RECORDED",
                "event_id": event["event_id"],
                "work_item_id": item_id,
                "failure_signature": failure_signature,
                "round": round_number,
                "revision": state["revision"],
            }

    # STAGE2A_BREAKER_METHODS
    def _unresolved_circuit_breakers(
        self,
        item_id: str,
        failures: list,
    ) -> list[dict]:
        if not isinstance(failures, list):
            raise SchedulerError(
                "invalid retry failure history", EXIT_INTEGRITY
            )

        opened: dict[str, dict] = {}
        resolved: set[str] = set()

        for record in failures:
            if not isinstance(record, dict):
                raise SchedulerError(
                    "invalid retry failure history record", EXIT_INTEGRITY
                )

            event_type = record.get("event_type")
            if event_type not in {
                "CIRCUIT_BREAKER_OPEN", "CIRCUIT_BREAKER_RELEASED"
            }:
                continue

            try:
                validate_event(record)
            except SchedulerError as exc:
                raise SchedulerError(
                    f"invalid circuit breaker history event: {exc}",
                    EXIT_INTEGRITY,
                ) from exc

            if record.get("work_item_id") != item_id:
                continue

            payload = record["payload"]
            if event_type == "CIRCUIT_BREAKER_OPEN":
                event_id = record["event_id"]
                if event_id in opened:
                    raise SchedulerError(
                        "duplicate circuit breaker OPEN event",
                        EXIT_INTEGRITY,
                    )
                opened[event_id] = record
                continue

            breaker_id = payload["breaker_event_id"]
            opened_record = opened.get(breaker_id)
            if opened_record is None:
                raise SchedulerError(
                    "RELEASED event has no preceding matching OPEN event",
                    EXIT_INTEGRITY,
                )
            if (
                opened_record["work_item_id"] != record["work_item_id"]
                or opened_record["payload"]["failure_signature"]
                != payload["failure_signature"]
            ):
                raise SchedulerError(
                    "RELEASED event does not match its OPEN event",
                    EXIT_INTEGRITY,
                )
            if breaker_id in resolved:
                raise SchedulerError(
                    "duplicate RELEASED event for OPEN event",
                    EXIT_INTEGRITY,
                )
            if _parse_epoch(record["occurred_at"]) < _parse_epoch(
                opened_record["occurred_at"]
            ):
                raise SchedulerError(
                    "RELEASED event predates its OPEN event",
                    EXIT_INTEGRITY,
                )
            resolved.add(breaker_id)

        return [
            record for event_id, record in opened.items()
            if event_id not in resolved
        ]

    def _assert_circuit_breaker_closed(
        self,
        item_id: str,
        state: dict,
    ) -> None:
        failures = state["events"].get("failures", [])
        if self._unresolved_circuit_breakers(item_id, failures):
            raise SchedulerError(
                f"circuit breaker is open for {item_id}", EXIT_BLOCKED
            )

    def open_circuit_breaker(
        self,
        item_id: str,
        failure_signature: str,
        trigger_event_id: str,
        cooldown_seconds: int = 1800,
        occurred_at: str | None = None,
    ) -> dict:
        stamp = occurred_at or datetime.now().astimezone().isoformat()
        event = {
            "schema_version": 1,
            "event_id": deterministic_circuit_breaker_open_event_id(
                item_id, trigger_event_id
            ),
            "event_type": "CIRCUIT_BREAKER_OPEN",
            "occurred_at": stamp,
            "work_item_id": item_id,
            "payload": {
                "failure_signature": failure_signature,
                "trigger_event_id": trigger_event_id,
                "cooldown_seconds": cooldown_seconds,
            },
        }
        validate_event(event)

        with self.mutex():
            self._recover_pending()
            config = self.load_config()
            by_id = {item["id"]: item for item in config["items"]}
            item = by_id.get(item_id)
            if item is None:
                raise SchedulerError(f"unknown WorkItem: {item_id}")
            if item["status"] == "MERGED":
                raise SchedulerError(
                    "cannot open circuit breaker for MERGED WorkItem",
                    EXIT_BLOCKED,
                )

            state = self.load_state()
            failures = state["events"].get("failures")
            if failures is None:
                failures = []
                state["events"]["failures"] = failures
            if not isinstance(failures, list):
                raise SchedulerError(
                    "invalid retry failure history", EXIT_INTEGRITY
                )

            for previous in failures:
                if not isinstance(previous, dict):
                    raise SchedulerError(
                        "invalid retry failure history record", EXIT_INTEGRITY
                    )
                if previous.get("event_id") != event["event_id"]:
                    continue
                identity = (
                    previous.get("event_type"),
                    previous.get("work_item_id"),
                    previous.get("payload"),
                )
                expected = (
                    event["event_type"],
                    event["work_item_id"],
                    event["payload"],
                )
                if identity != expected:
                    raise SchedulerError(
                        "circuit breaker open replay payload mismatch",
                        EXIT_BLOCKED,
                    )
                return {
                    "status": "REPLAYED",
                    "event_id": event["event_id"],
                    "work_item_id": item_id,
                    "failure_signature": failure_signature,
                    "revision": state["revision"],
                }

            failures.append(event)
            self.save_state(state, expected_revision=state["revision"])
            return {
                "status": "RECORDED",
                "event_id": event["event_id"],
                "work_item_id": item_id,
                "failure_signature": failure_signature,
                "revision": state["revision"],
            }

    def release_circuit_breaker(
        self,
        item_id: str,
        breaker_event_id: str,
        approved_by: str,
        now: int | None = None,
        occurred_at: str | None = None,
    ) -> dict:
        stamp = occurred_at or datetime.now().astimezone().isoformat()
        with self.mutex():
            self._recover_pending()
            config = self.load_config()
            by_id = {item["id"]: item for item in config["items"]}
            item = by_id.get(item_id)
            if item is None:
                raise SchedulerError(f"unknown WorkItem: {item_id}")
            if item["status"] == "MERGED":
                raise SchedulerError(
                    "cannot release circuit breaker for MERGED WorkItem",
                    EXIT_BLOCKED,
                )

            state = self.load_state()
            failures = state["events"].get("failures")
            if failures is None:
                failures = []
                state["events"]["failures"] = failures
            if not isinstance(failures, list):
                raise SchedulerError(
                    "invalid retry failure history", EXIT_INTEGRITY
                )

            opened = None
            for previous in failures:
                if not isinstance(previous, dict):
                    raise SchedulerError(
                        "invalid retry failure history record", EXIT_INTEGRITY
                    )
                if (
                    previous.get("event_type") == "CIRCUIT_BREAKER_OPEN"
                    and previous.get("event_id") == breaker_event_id
                    and previous.get("work_item_id") == item_id
                ):
                    opened = previous
                    break

            if opened is None:
                raise SchedulerError(
                    "circuit breaker is open: matching OPEN event not found",
                    EXIT_BLOCKED,
                )

            signature = opened["payload"]["failure_signature"]
            event = {
                "schema_version": 1,
                "event_id": deterministic_circuit_breaker_released_event_id(
                    item_id, breaker_event_id
                ),
                "event_type": "CIRCUIT_BREAKER_RELEASED",
                "occurred_at": stamp,
                "work_item_id": item_id,
                "payload": {
                    "failure_signature": signature,
                    "breaker_event_id": breaker_event_id,
                    "approved_by": approved_by,
                },
            }
            validate_event(event)

            for previous in failures:
                if previous.get("event_id") != event["event_id"]:
                    continue
                if (
                    previous.get("event_type") != event["event_type"]
                    or previous.get("work_item_id") != item_id
                    or previous.get("payload") != event["payload"]
                ):
                    raise SchedulerError(
                        "circuit breaker release replay payload mismatch",
                        EXIT_BLOCKED,
                    )
                return {
                    "status": "REPLAYED",
                    "event_id": event["event_id"],
                    "work_item_id": item_id,
                    "failure_signature": signature,
                    "breaker_event_id": breaker_event_id,
                    "revision": state["revision"],
                }

            unresolved = self._unresolved_circuit_breakers(item_id, failures)
            if not any(
                record["event_id"] == breaker_event_id
                for record in unresolved
            ):
                raise SchedulerError(
                    "circuit breaker is open: OPEN event is already resolved",
                    EXIT_BLOCKED,
                )

            current_epoch = int(time.time()) if now is None else now
            if type(current_epoch) is not int:
                raise SchedulerError("invalid release time")
            open_epoch = _parse_epoch(opened["occurred_at"])
            cooldown = opened["payload"]["cooldown_seconds"]
            if current_epoch < open_epoch + cooldown:
                raise SchedulerError(
                    "circuit breaker cooldown has not elapsed",
                    EXIT_BLOCKED,
                )

            failures.append(event)
            self.save_state(state, expected_revision=state["revision"])
            return {
                "status": "RECORDED",
                "event_id": event["event_id"],
                "work_item_id": item_id,
                "failure_signature": signature,
                "breaker_event_id": breaker_event_id,
                "revision": state["revision"],
            }

    def apply_event(
        self,
        raw_event: object,
        crash_after_config: bool = False,
    ) -> dict:
        try:
            event = validate_event(raw_event)
        except SchedulerError as exc:
            try:
                self._dead_letter(raw_event, str(exc))
            except SchedulerError:
                pass
            raise

        # STAGE2A_APPLY_EVENT_GUARD
        if event["event_type"] in {
            "RETRY_FAILURE",
            "CIRCUIT_BREAKER_OPEN",
            "CIRCUIT_BREAKER_RELEASED",
        }:
            raise SchedulerError(
                "non-merge events must use their dedicated scheduler method",
                EXIT_BLOCKED,
            )

        with self.mutex():
            self._recover_pending()
            config = self.load_config()
            state = self.load_state()
            event_id = event["event_id"]
            consumed = state["events"]["consumed"]
            previous = consumed.get(event_id)

            if previous is not None:
                if canonical_json(previous["event"]) != canonical_json(event):
                    raise SchedulerError(
                        "event replay payload mismatch", EXIT_BLOCKED
                    )
                return previous["result"]

            item_id = event["work_item_id"]
            by_id = {item["id"]: item for item in config["items"]}
            item = by_id.get(item_id)
            if item is None:
                raise SchedulerError(f"unknown WorkItem: {item_id}")

            if item["status"] == "MERGED":
                raise SchedulerError(
                    "WorkItem already MERGED without matching event history",
                    EXIT_BLOCKED,
                )

            item["status"] = "MERGED"
            for child in by_id.values():
                if (
                    item_id in child["depends_on"]
                    and child["status"] in {"READY", "ACTIVE"}
                ):
                    child["status"] = "REBASE_REQUIRED"

            target_config = dict(config)
            target_config["items"] = list(by_id.values())

            next_revision = state["revision"] + 1
            result = {
                "status": "APPLIED",
                "event_id": event_id,
                "work_item_id": item_id,
                "merge_sha": event["payload"]["merge_sha"],
                "revision": next_revision,
            }

            consumed[event_id] = {
                "event": event,
                "result": result,
                "consumed_revision": next_revision,
            }
            state["events"]["pending"] = {
                "transaction_id": uuid.uuid4().hex,
                "event_id": event_id,
                "target_config": target_config,
                "result": result,
            }

            self.save_state(state, expected_revision=state["revision"])
            atomic_write(self.config, target_config)

            if crash_after_config:
                raise RuntimeError("simulated crash after config projection")

            state["events"]["pending"] = None
            self.save_state(state, expected_revision=state["revision"])
            return result

    def mark_merged(self, item_id: str, event_id: str, merge_sha: str):
        expected_id = deterministic_event_id(item_id, "WORK_ITEM_MERGED")
        if event_id != expected_id:
            raise SchedulerError("non-canonical event_id")

        event = {
            "schema_version": 1,
            "event_id": event_id,
            "event_type": "WORK_ITEM_MERGED",
            "occurred_at": datetime.now().astimezone().isoformat(),
            "work_item_id": item_id,
            "payload": {"merge_sha": merge_sha},
        }
        return self.apply_event(event)

    def show_event(self, event_id: str) -> dict:
        if not EVENT_ID_RE.fullmatch(event_id):
            raise SchedulerError("invalid event_id")

        with self.mutex():
            self._recover_pending()
            state = self.load_state()
            record = state["events"]["consumed"].get(event_id)
            if record is not None:
                return {"kind": "consumed", **record}

            for dead in state["events"]["dead_letters"]:
                if dead.get("event_id") == event_id:
                    return {"kind": "dead_letter", **dead}

        raise SchedulerError(f"event not found: {event_id}")

    def verify(
        self,
        item_id: str,
        original_base: str,
        original_head: str,
        new_base: str,
        new_head: str,
        runner: GitRunner,
        waivers: dict | None = None,
    ) -> dict:
        for value in (original_base, original_head, new_base, new_head):
            if not isinstance(value, str) or not SHA_RE.fullmatch(value):
                raise SchedulerError(f"invalid Git SHA: {value}")

        waivers = waivers or {}
        original = runner.files(original_base, original_head, triple_dot=True)
        current = runner.files(new_base, new_head)
        commit_audit = runner.commit_audit(
            original_base, original_head, new_base, new_head
        )
        original_set = set(original)
        current_set = set(current)
        classifications = []

        for path in sorted(original_set - current_set):
            original_blob = runner.blob(original_head, path)
            base_blob = runner.blob(new_base, path)

            if original_blob is None:
                raise GitError(f"original head lacks expected blob: {path}")

            if base_blob is not None and base_blob == original_blob:
                classification = "ALREADY_IN_BASE"
                reason = "new base blob equals original head blob"
            elif path in waivers:
                waiver = waivers[path]
                if not isinstance(waiver, dict) or not all(
                    isinstance(waiver.get(key), str) and waiver[key].strip()
                    for key in ("reason", "approved_by", "event_id")
                ):
                    raise SchedulerError(f"invalid waiver: {path}")
                classification = "INTENTIONALLY_DROPPED"
                reason = waiver["reason"]
            else:
                classification = "UNEXPECTEDLY_MISSING"
                reason = "new base blob differs from original head blob"

            classifications.append({
                "path": path,
                "classification": classification,
                "reason": reason,
            })

        missing = [
            entry for entry in classifications
            if entry["classification"] == "UNEXPECTEDLY_MISSING"
        ]
        report = {
            "schema_version": 1,
            "work_item_id": item_id,
            "result": "FAIL" if missing else "PASS",
            "original_base": original_base,
            "original_head": original_head,
            "new_base": new_base,
            "new_head": new_head,
            "original_files": original,
            "new_files": current,
            "added_files": sorted(set(current) - set(original)),
            "classifications": classifications,
            "commit_audit": commit_audit,
        }

        if commit_audit["unresolved_commits"]:
            report["result"] = "FAIL"

        with self.mutex():
            self._recover_pending()
            state = self.load_state()
            state["reports"][item_id] = report
            self.save_state(state, expected_revision=state["revision"])

        return report


def read_event(source: str | None) -> dict:
    try:
        if source:
            raw = Path(source).read_text(encoding="utf-8")
        else:
            raw = sys.stdin.read()
        if raw.startswith("\ufeff"):
            raise SchedulerError("event JSON must not contain UTF-8 BOM")
        data = json.loads(raw)
    except SchedulerError:
        raise
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise SchedulerError(f"cannot read event JSON: {exc}") from exc

    return data


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, default=Path.cwd())
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("validate")

    acquire = sub.add_parser("acquire")
    acquire.add_argument("item")

    renew = sub.add_parser("renew")
    renew.add_argument("item")
    renew.add_argument("token")

    release = sub.add_parser("release")
    release.add_argument("item")
    release.add_argument("token")

    verify = sub.add_parser("verify")
    verify.add_argument("item")
    verify.add_argument("original_base")
    verify.add_argument("original_head")
    verify.add_argument("new_base")
    verify.add_argument("new_head")

    tick = sub.add_parser("tick")
    tick.add_argument("--now", type=int, default=None)

    rebase = sub.add_parser("rebase")
    rebase.add_argument("item")
    rebase.add_argument("--worktree", type=Path, required=True)
    rebase.add_argument("--upstream", required=True)
    rebase.add_argument("--original-base", required=True)
    rebase.add_argument("--original-head", required=True)
    rebase_mode = rebase.add_mutually_exclusive_group()
    rebase_mode.add_argument("--dry-run", action="store_true", default=True)
    rebase_mode.add_argument("--execute", action="store_true")

    event = sub.add_parser("event")
    event_sub = event.add_subparsers(dest="event_command", required=True)

    apply = event_sub.add_parser("apply")
    apply.add_argument("--file", default=None)

    show = event_sub.add_parser("show")
    show.add_argument("event_id")

    record_failure = event_sub.add_parser("record-failure")
    record_failure.add_argument("--item", required=True)
    record_failure.add_argument("--signature", required=True)
    record_failure.add_argument("--round", required=True, type=int)
    record_failure.add_argument("--occurred-at", default=None)

    # STAGE2A_CLI_PARSERS
    open_breaker = event_sub.add_parser("open-breaker")
    open_breaker.add_argument("--item", required=True)
    open_breaker.add_argument("--signature", required=True)
    open_breaker.add_argument("--trigger-event-id", required=True)
    open_breaker.add_argument("--cooldown-seconds", type=int, default=1800)
    open_breaker.add_argument("--occurred-at", default=None)

    release_breaker = event_sub.add_parser("release-breaker")
    release_breaker.add_argument("--item", required=True)
    release_breaker.add_argument("--breaker-event-id", required=True)
    release_breaker.add_argument("--approved-by", required=True)
    release_breaker.add_argument("--now", type=int, default=None)
    release_breaker.add_argument("--occurred-at", default=None)

    args = parser.parse_args()
    scheduler = Scheduler(args.root)

    try:
        if args.command == "validate":
            scheduler.load_config()
            print("DAG_VALID")
            return 0

        if args.command == "acquire":
            lease = scheduler.acquire(args.item)
            print(json.dumps(lease.__dict__, sort_keys=True))
            return 0

        if args.command == "renew":
            expiry = scheduler.renew(args.item, args.token)
            print(f"LEASE_RENEWED expires_at={expiry}")
            return 0

        if args.command == "release":
            scheduler.release(args.item, args.token)
            print("LEASE_RELEASED")
            return 0

        if args.command == "verify":
            report = scheduler.verify(
                args.item,
                args.original_base,
                args.original_head,
                args.new_base,
                args.new_head,
                GitRunner(args.root),
            )
            print(json.dumps(report, ensure_ascii=False, indent=2))
            return 0 if report["result"] == "PASS" else EXIT_INTEGRITY

        if args.command == "tick":
            result = scheduler.tick(args.now)
            print(json.dumps(result, ensure_ascii=False, sort_keys=True))
            return 0

        if args.command == "rebase":
            result = scheduler.rebase(
                args.item, args.worktree, args.upstream,
                args.original_base, args.original_head, args.execute,
            )
            print(json.dumps(result, ensure_ascii=False, indent=2))
            return 0

        if args.command == "event" and args.event_command == "apply":
            result = scheduler.apply_event(read_event(args.file))
            print(json.dumps(result, ensure_ascii=False, sort_keys=True))
            return 0

        if args.command == "event" and args.event_command == "show":
            result = scheduler.show_event(args.event_id)
            print(json.dumps(result, ensure_ascii=False, indent=2))
            return 0

        if args.command == "event" and args.event_command == "record-failure":
            result = scheduler.record_retry_failure(
                args.item,
                args.signature,
                args.round,
                args.occurred_at,
            )
            print(json.dumps(result, ensure_ascii=False, sort_keys=True))
            return 0

        # STAGE2A_CLI_DISPATCH
        if args.command == "event" and args.event_command == "open-breaker":
            result = scheduler.open_circuit_breaker(
                args.item,
                args.signature,
                args.trigger_event_id,
                args.cooldown_seconds,
                args.occurred_at,
            )
            print(json.dumps(result, ensure_ascii=False, sort_keys=True))
            return 0

        if args.command == "event" and args.event_command == "release-breaker":
            result = scheduler.release_circuit_breaker(
                args.item,
                args.breaker_event_id,
                args.approved_by,
                args.now,
                args.occurred_at,
            )
            print(json.dumps(result, ensure_ascii=False, sort_keys=True))
            return 0

    except SchedulerError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return exc.code

    return EXIT_CONFIG


if __name__ == "__main__":
    raise SystemExit(main())
