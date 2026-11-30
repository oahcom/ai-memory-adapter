"""Offline integration tests for the WorkItem scheduler."""

import json
import subprocess
import tempfile
import unittest

from pathlib import Path

from workitem_scheduler import (
    EXIT_BLOCKED,
    GitRunner,
    Scheduler,
    SchedulerError,
    paths_overlap,
)


def git(root: Path, *args: str) -> str:
    result = subprocess.run(
        ["git", *args],
        cwd=root,
        text=True,
        encoding="utf-8",
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if result.returncode:
        raise RuntimeError(result.stderr)
    return result.stdout.strip()


def commit(root: Path, message: str) -> str:
    git(root, "add", "-A")
    git(root, "commit", "-m", message)
    return git(root, "rev-parse", "HEAD")


class SchedulerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)

        git(self.root, "init")
        git(self.root, "config", "user.email", "test@example.invalid")
        git(self.root, "config", "user.name", "Scheduler Test")

        (self.root / "scheduler").mkdir()
        self.scheduler = Scheduler(self.root)

        # Initialize a valid empty configuration for every test.
        self.configure([])

    def tearDown(self):
        self.temp.cleanup()

    def configure(self, items):
        (self.root / "scheduler" / "work-items.json").write_text(
            json.dumps({"schema_version": 1, "items": items}),
            encoding="utf-8",
        )

    def item(self, aid, paths, dependencies=None, status="READY"):
        return {
            "id": aid,
            "repository": "oahcom/ai-memory-adapter",
            "depends_on": dependencies or [],
            "paths": paths,
            "status": status,
        }

    def test_overlapping_path_lease_and_boundary(self):
        self.assertTrue(
            paths_overlap(
                "crates/memory-store",
                "crates/memory-store/src",
            )
        )
        self.assertFalse(
            paths_overlap(
                "crates/memory-store",
                "crates/memory-store-sqlite",
            )
        )

        self.configure([
            self.item("AID-2026-101", ["crates/memory-store"]),
            self.item("AID-2026-102", ["crates/memory-store/src"]),
            self.item("AID-2026-103", ["crates/memory-store-sqlite"]),
        ])

        first = self.scheduler.acquire("AID-2026-101")

        with self.assertRaises(SchedulerError) as caught:
            self.scheduler.acquire("AID-2026-102")

        self.assertEqual(caught.exception.code, EXIT_BLOCKED)
        self.assertIn("path conflict", str(caught.exception))

        third = self.scheduler.acquire("AID-2026-103")
        self.assertNotEqual(first.token, third.token)

    def test_unmerged_dependency_blocks_write(self):
        self.configure([
            self.item("AID-2026-201", ["src/core"]),
            self.item(
                "AID-2026-202",
                ["src/adapter"],
                ["AID-2026-201"],
            ),
        ])

        with self.assertRaises(SchedulerError) as caught:
            self.scheduler.acquire("AID-2026-202")

        self.assertEqual(caught.exception.code, EXIT_BLOCKED)
        self.assertIn(
            "AID-2026-201 -> AID-2026-202",
            str(caught.exception),
        )

    def test_silent_rebase_file_loss_fails(self):
        (self.root / "ci.yml").write_text(
            "tests: old\n",
            encoding="utf-8",
        )
        base = commit(self.root, "base")

        git(self.root, "checkout", "-b", "original")
        (self.root / "ci.yml").write_text(
            "tests: new\nsqlite-rollback: enabled\n",
            encoding="utf-8",
        )
        original_head = commit(self.root, "original PR")

        git(self.root, "checkout", "-b", "rebased", base)
        new_head = git(self.root, "rev-parse", "HEAD")

        report = self.scheduler.verify(
            "AID-2026-301",
            base,
            original_head,
            base,
            new_head,
            GitRunner(self.root),
        )

        self.assertEqual(report["result"], "FAIL")
        self.assertEqual(
            report["classifications"][0]["classification"],
            "UNEXPECTEDLY_MISSING",
        )
        self.assertEqual(
            report["classifications"][0]["path"],
            "ci.yml",
        )

    def test_merge_queue_reorder_preserves_integrity_result(self):
        (self.root / "ci.yml").write_text(
            "old\n",
            encoding="utf-8",
        )
        base = commit(self.root, "base")

        git(self.root, "checkout", "-b", "original")
        (self.root / "ci.yml").write_text(
            "new\nsqlite-rollback: enabled\n",
            encoding="utf-8",
        )
        original_head = commit(self.root, "original PR")

        # Simulate another queued change advancing the target base.
        git(self.root, "checkout", "master")
        (self.root / "README.md").write_text(
            "queue base advanced\n",
            encoding="utf-8",
        )
        new_base = commit(self.root, "queue base")

        git(self.root, "checkout", "-b", "queue-rebuilt", new_base)
        queue_head = git(self.root, "rev-parse", "HEAD")

        report = self.scheduler.verify(
            "AID-2026-401",
            base,
            original_head,
            new_base,
            queue_head,
            GitRunner(self.root),
        )

        self.assertEqual(report["result"], "FAIL")
        self.assertEqual(
            report["classifications"][0]["classification"],
            "UNEXPECTEDLY_MISSING",
        )
        self.assertEqual(
            report["classifications"][0]["path"],
            "ci.yml",
        )

        # Configure the WorkItem before loading or acquiring it.
        self.configure([
            self.item("AID-2026-401", ["ci.yml"])
        ])

        # acquire() must initialize a missing state ledger.
        first = self.scheduler.acquire("AID-2026-401")

        second = self.scheduler.load_state()["leases"]["AID-2026-401"]

        self.assertEqual(first.token, second["token"])
        self.assertEqual(first.work_item_id, second["work_item_id"])
        self.assertEqual(first.paths, tuple(second["paths"]))

    def test_empty_state_ledger_is_initialized_on_acquire(self):
        self.configure([
            self.item("AID-2026-402", ["src/core"])
        ])

        state_path = self.root / "scheduler" / "state.json"

        self.assertFalse(state_path.exists())

        lease = self.scheduler.acquire("AID-2026-402")

        self.assertTrue(state_path.exists())

        state = self.scheduler.load_state()

        self.assertEqual(
            state["leases"]["AID-2026-402"]["token"],
            lease.token,
        )


if __name__ == "__main__":
    unittest.main(verbosity=2)
