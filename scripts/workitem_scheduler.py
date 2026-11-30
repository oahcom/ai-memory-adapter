#!/usr/bin/env python3
"""Deterministic WorkItem DAG, path lease, and Git diff integrity scheduler."""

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
from pathlib import Path


AID_RE = re.compile(r"^AID-[0-9]{4}-[0-9]{3}$")
SHA_RE = re.compile(r"^[0-9a-f]{40,64}$")

TTL_SECONDS = 1800
RENEW_INTERVAL_SECONDS = 600

EXIT_CONFIG = 2
EXIT_BLOCKED = 3
EXIT_TOKEN = 4
EXIT_INTEGRITY = 5
EXIT_GIT = 6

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

    def files(self, base: str, head: str) -> list[str]:
        raw = self.run(
            "diff", "--name-only", "--no-renames", "-z", base, head
        )
        return sorted(set(p for p in raw.split("\0") if p))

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


@dataclass(frozen=True)
class Lease:
    work_item_id: str
    token: str
    acquired_at: int
    expires_at: int
    paths: tuple[str, ...]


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
    if not parts or any(p in ("", ".", "..") for p in parts):
        raise SchedulerError(f"invalid path prefix: {value}")

    return "/".join(parts)


def paths_overlap(left: str, right: str) -> bool:
    a = normalize_path(left)
    b = normalize_path(right)
    return (
        a == b
        or a.startswith(b + "/")
        or b.startswith(a + "/")
    )


def validate_item(item: dict) -> None:
    required = {
        "id", "repository", "depends_on", "paths", "status"
    }
    if not isinstance(item, dict) or not required.issubset(item):
        raise SchedulerError("WorkItem missing required fields")

    if not AID_RE.fullmatch(item["id"]):
        raise SchedulerError(f"invalid WorkItem ID: {item['id']}")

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


class Scheduler:
    def __init__(self, root: Path):
        self.root = root.resolve()
        self.config = self.root / "scheduler" / "work-items.json"
        self.state = self.root / "scheduler" / "state.json"
        self.lock = self.root / "scheduler" / ".scheduler.lock"

    def load_config(self) -> dict:
        try:
            data = json.loads(self.config.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            raise SchedulerError(f"cannot read config: {exc}")

        if data.get("schema_version") != 1:
            raise SchedulerError("unsupported schema_version")

        items = data.get("items")
        if not isinstance(items, list):
            raise SchedulerError("items must be an array")

        validate_dag(items)
        return data

    def load_state(self) -> dict:
        if not self.state.exists():
            return {
                "schema_version": 1,
                "leases": {},
                "events": {},
                "reports": {},
            }

        try:
            data = json.loads(self.state.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            raise SchedulerError(f"invalid state ledger: {exc}")

        required = {"schema_version", "leases", "events", "reports"}
        if not required.issubset(data) or data["schema_version"] != 1:
            raise SchedulerError("invalid state ledger schema")
        return data

    @contextmanager
    def mutex(self):
        self.lock.parent.mkdir(parents=True, exist_ok=True)
        deadline = time.time() + 10

        while True:
            try:
                fd = os.open(
                    self.lock,
                    os.O_CREAT | os.O_EXCL | os.O_WRONLY,
                    0o600,
                )
                os.write(fd, str(os.getpid()).encode("ascii"))
                os.close(fd)
                break
            except FileExistsError:
                try:
                    age = time.time() - self.lock.stat().st_mtime
                    if age > TTL_SECONDS:
                        self.lock.unlink()
                        continue
                except FileNotFoundError:
                    continue

                if time.time() >= deadline:
                    raise SchedulerError("scheduler mutex timeout")
                time.sleep(0.05)

        try:
            yield
        finally:
            try:
                self.lock.unlink()
            except FileNotFoundError:
                pass

    def save_state(self, state: dict) -> None:
        atomic_write(self.state, state)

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
            item, by_id = self.get_item(item_id)
            self.check_dependencies(item, by_id)

            if item["status"] not in ACTIVE_STATES:
                raise SchedulerError(
                    f"{item_id} cannot acquire in {item['status']}",
                    EXIT_BLOCKED,
                )

            state = self.load_state()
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

            requested = [normalize_path(p) for p in item["paths"]]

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
            self.save_state(state)

            return Lease(
                item_id, token, now, now + TTL_SECONDS, tuple(requested)
            )

    def renew(self, item_id: str, token: str) -> int:
        with self.mutex():
            item, by_id = self.get_item(item_id)
            self.check_dependencies(item, by_id)

            state = self.load_state()
            record = state["leases"].get(item_id)
            now = int(time.time())

            if not record or record["expires_at"] <= now:
                raise SchedulerError("lease expired; reacquire required",
                                     EXIT_TOKEN)

            if record["token"] != token:
                raise SchedulerError("lease token mismatch", EXIT_TOKEN)

            if item["status"] not in ACTIVE_STATES:
                raise SchedulerError("WorkItem is not renewable",
                                     EXIT_BLOCKED)

            record["expires_at"] = now + TTL_SECONDS
            self.save_state(state)
            return record["expires_at"]

    def release(self, item_id: str, token: str) -> None:
        with self.mutex():
            state = self.load_state()
            record = state["leases"].get(item_id)

            if not record or record["token"] != token:
                raise SchedulerError("lease token mismatch", EXIT_TOKEN)

            del state["leases"][item_id]
            self.save_state(state)

    def mark_merged(self, item_id: str, event_id: str, merge_sha: str):
        if not event_id or not SHA_RE.fullmatch(merge_sha):
            raise SchedulerError("invalid merge event")

        with self.mutex():
            item, by_id = self.get_item(item_id)
            state = self.load_state()

            payload = {
                "work_item_id": item_id,
                "merge_sha": merge_sha,
            }
            previous = state["events"].get(event_id)

            if previous is not None:
                if previous != payload:
                    raise SchedulerError("event replay payload mismatch")
                return

            item["status"] = "MERGED"
            state["events"][event_id] = payload

            for child in by_id.values():
                if item_id in child["depends_on"]:
                    if child["status"] in {"READY", "ACTIVE"}:
                        child["status"] = "REBASE_REQUIRED"

            atomic_write(self.config, {
                "schema_version": 1,
                "items": list(by_id.values()),
            })
            self.save_state(state)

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
            if not SHA_RE.fullmatch(value):
                raise SchedulerError(f"invalid Git SHA: {value}")

        waivers = waivers or {}
        original = runner.files(original_base, original_head)
        current = runner.files(new_base, new_head)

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
                if not all(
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
            "classifications": classifications,
        }

        state = self.load_state()
        state["reports"][item_id] = report
        self.save_state(state)

        return report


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

    except SchedulerError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return exc.code

    return EXIT_CONFIG


if __name__ == "__main__":
    raise SystemExit(main())
