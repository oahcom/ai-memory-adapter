"""Offline integration tests for the WorkItem scheduler."""

import hashlib
import json
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from datetime import datetime, timezone
from pathlib import Path

from workitem_scheduler import (
    EXIT_BLOCKED,
    EXIT_CONFIG,
    EXIT_CONFLICT,
    GitRunner,
    Scheduler,
    SchedulerError,
    deterministic_event_id,
    deterministic_retry_failure_event_id,
    empty_state,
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

    def make_merge_event(self, item_id, merge_sha=None):
        return {
            "schema_version": 1,
            "event_id": deterministic_event_id(
                item_id, "WORK_ITEM_MERGED"
            ),
            "event_type": "WORK_ITEM_MERGED",
            "occurred_at": datetime.now(timezone.utc).isoformat(),
            "work_item_id": item_id,
            "payload": {
                "merge_sha": merge_sha or "a" * 40,
            },
        }

    def test_merged_event_contract_is_unchanged(self):
        self.configure([self.item("AID-2026-501", ["src/core"])])
        event = self.make_merge_event("AID-2026-501")

        result = self.scheduler.apply_event(event)
        state = self.scheduler.load_state()
        config = self.scheduler.load_config()

        self.assertEqual(result["status"], "APPLIED")
        self.assertEqual(result["event_id"], event["event_id"])
        self.assertEqual(result["work_item_id"], "AID-2026-501")
        self.assertEqual(result["merge_sha"], "a" * 40)
        self.assertEqual(result["revision"], 1)
        self.assertIn(event["event_id"], state["events"]["consumed"])
        self.assertEqual(state["events"]["failures"], [])
        self.assertEqual(config["items"][0]["status"], "MERGED")

    def test_retry_failure_event_is_persisted(self):
        item_id = "AID-2026-001"
        self.configure([self.item(item_id, ["src/core"])])

        result = self.scheduler.record_retry_failure(
            item_id, "ci:test", 1,
            "2026-11-30T10:00:00+00:00",
        )
        state = self.scheduler.load_state()

        self.assertEqual(result["status"], "RECORDED")
        self.assertEqual(result["revision"], 1)
        self.assertEqual(len(state["events"]["failures"]), 1)
        self.assertEqual(
            state["events"]["failures"][0]["event_id"],
            "evt-802b5873acdff2aeb5998f267cd35a46e8b5d7949953fc5c8a2af0d302b3de98",
        )
        self.assertEqual(
            state["events"]["failures"][0]["payload"],
            {"failure_signature": "ci:test", "round": 1},
        )

    def test_retry_failure_idempotency_key_vector(self):
        self.assertEqual(
            deterministic_retry_failure_event_id(
                "AID-2026-001", "ci:test", 1
            ),
            "evt-802b5873acdff2aeb5998f267cd35a46e8b5d7949953fc5c8a2af0d302b3de98",
        )

    def test_retry_failure_replay_does_not_duplicate_or_increment_revision(self):
        item_id = "AID-2026-002"
        self.configure([self.item(item_id, ["src/core"])])

        first = self.scheduler.record_retry_failure(item_id, "ci:test", 1)
        second = self.scheduler.record_retry_failure(
            item_id, "ci:test", 1,
            "2026-11-30T11:00:00+00:00",
        )
        state = self.scheduler.load_state()

        self.assertEqual(first["status"], "RECORDED")
        self.assertEqual(second["status"], "REPLAYED")
        self.assertEqual(first["event_id"], second["event_id"])
        self.assertEqual(first["revision"], second["revision"])
        self.assertEqual(len(state["events"]["failures"]), 1)

    def test_retry_failure_different_rounds_have_distinct_ids(self):
        item_id = "AID-2026-003"
        self.configure([self.item(item_id, ["src/core"])])

        first = self.scheduler.record_retry_failure(item_id, "ci:test", 1)
        second = self.scheduler.record_retry_failure(item_id, "ci:test", 2)

        self.assertNotEqual(first["event_id"], second["event_id"])
        self.assertEqual(
            len(self.scheduler.load_state()["events"]["failures"]), 2
        )

    def test_retry_failure_cas_conflict_does_not_write(self):
        item_id = "AID-2026-004"
        self.configure([self.item(item_id, ["src/core"])])
        state_path = self.root / "scheduler" / "state.json"
        self.assertIsNone(self.scheduler.load_state()["events"]["pending"])

        with patch.object(self.scheduler, "_disk_revision", return_value=99):
            with self.assertRaises(SchedulerError) as caught:
                self.scheduler.record_retry_failure(item_id, "ci:test", 1)

        self.assertEqual(caught.exception.code, EXIT_CONFLICT)
        state = self.scheduler.load_state()
        self.assertEqual(state["events"]["failures"], [])
        self.assertFalse(state_path.exists())

    def test_existing_v2_without_failures_is_read_only_compatible(self):
        state_path = self.root / "scheduler" / "state.json"
        legacy_v2 = empty_state()
        del legacy_v2["events"]["failures"]
        state_path.write_text(
            json.dumps(legacy_v2, sort_keys=True), encoding="utf-8"
        )
        before = state_path.read_bytes()

        loaded = self.scheduler.load_state()

        self.assertNotIn("failures", loaded["events"])
        self.assertEqual(state_path.read_bytes(), before)

    def test_apply_event_rejects_retry_failure_without_consuming_it(self):
        item_id = "AID-2026-005"
        self.configure([self.item(item_id, ["src/core"])])
        event = {
            "schema_version": 1,
            "event_id": deterministic_retry_failure_event_id(
                item_id, "ci:test", 1
            ),
            "event_type": "RETRY_FAILURE",
            "occurred_at": datetime.now(timezone.utc).isoformat(),
            "work_item_id": item_id,
            "payload": {"failure_signature": "ci:test", "round": 1},
        }

        with self.assertRaises(SchedulerError) as caught:
            self.scheduler.apply_event(event)

        self.assertEqual(caught.exception.code, EXIT_BLOCKED)
        state = self.scheduler.load_state()
        self.assertEqual(state["events"]["consumed"], {})
        self.assertEqual(state["events"]["failures"], [])
        self.assertEqual(self.scheduler.load_config()["items"][0]["status"], "READY")

    def test_duplicate_event_is_idempotent(self):
        self.configure([
            self.item("AID-2026-501", ["src/core"]),
            self.item(
                "AID-2026-502",
                ["src/adapter"],
                ["AID-2026-501"],
            ),
        ])

        event = self.make_merge_event("AID-2026-501")

        first = self.scheduler.apply_event(event)
        state_after_first = self.scheduler.load_state()
        config_after_first = self.scheduler.load_config()

        second = self.scheduler.apply_event(event)
        state_after_second = self.scheduler.load_state()
        config_after_second = self.scheduler.load_config()

        self.assertEqual(first, second)
        self.assertEqual(
            state_after_first["revision"],
            state_after_second["revision"],
        )
        self.assertEqual(config_after_first, config_after_second)
        self.assertEqual(
            config_after_second["items"][0]["status"],
            "MERGED",
        )
        self.assertEqual(
            config_after_second["items"][1]["status"],
            "REBASE_REQUIRED",
        )
        self.assertEqual(
            len(state_after_second["events"]["consumed"]),
            1,
        )

    def test_out_of_order_event_is_rejected_or_converges(self):
        self.configure([
            self.item("AID-2026-601", ["src/core"])
        ])

        event = self.make_merge_event("AID-2026-601")
        event["event_type"] = "WORK_ITEM_MIGRATED"

        with self.assertRaises(SchedulerError) as caught:
            self.scheduler.apply_event(event)

        self.assertEqual(caught.exception.code, EXIT_CONFIG)
        self.assertEqual(
            self.scheduler.load_config()["items"][0]["status"],
            "READY",
        )
        self.assertEqual(
            self.scheduler.load_state()["events"]["consumed"],
            {},
        )
        self.assertEqual(
            len(self.scheduler.load_state()["events"]["dead_letters"]),
            1,
        )

    def test_concurrent_ledger_write_conflict(self):
        self.configure([
            self.item("AID-2026-701", ["src/core"])
        ])

        self.scheduler.acquire("AID-2026-701")

        writer_one = self.scheduler.load_state()
        writer_two = self.scheduler.load_state()

        self.assertEqual(
            writer_one["revision"],
            writer_two["revision"],
        )

        writer_one["reports"]["writer_one"] = {
            "result": "PASS"
        }
        self.scheduler.save_state(
            writer_one,
            expected_revision=writer_one["revision"],
        )

        writer_two["reports"]["writer_two"] = {
            "result": "PASS"
        }

        with self.assertRaises(SchedulerError) as caught:
            self.scheduler.save_state(
                writer_two,
                expected_revision=writer_two["revision"],
            )

        self.assertEqual(caught.exception.code, EXIT_CONFLICT)

        final_state = self.scheduler.load_state()
        self.assertIn("writer_one", final_state["reports"])
        self.assertNotIn("writer_two", final_state["reports"])

    def test_save_state_conflict_is_single_attempt_and_docs_match(self):
        scheduler = Scheduler.__new__(Scheduler)
        revision_checks = []

        def disk_revision():
            revision_checks.append(1)
            return 1

        scheduler._disk_revision = disk_revision

        with self.assertRaises(SchedulerError) as raised:
            scheduler.save_state(
                {"revision": 0},
                expected_revision=0,
            )

        self.assertEqual(len(revision_checks), 1)
        self.assertEqual(raised.exception.code, EXIT_CONFLICT)

        events_path = (
            Path(__file__).resolve().parents[1]
            / "scheduler"
            / "EVENTS.md"
        )
        events_text = events_path.read_text(encoding="utf-8")

        self.assertIn(
            "`save_state()` performs exactly one disk-revision check",
            events_text,
        )
        self.assertNotIn(
            "The scheduler retries a CAS operation at most three times.",
            events_text,
        )

    def test_crash_recovery_after_partial_commit(self):
        self.configure([
            self.item("AID-2026-801", ["src/core"]),
            self.item(
                "AID-2026-802",
                ["src/adapter"],
                ["AID-2026-801"],
            ),
        ])

        event = self.make_merge_event("AID-2026-801")

        with self.assertRaisesRegex(
            RuntimeError,
            "simulated crash after config projection",
        ):
            self.scheduler.apply_event(
                event,
                crash_after_config=True,
            )

        interrupted_state = self.scheduler.load_state()
        self.assertIsNotNone(
            interrupted_state["events"]["pending"]
        )
        self.assertIn(
            event["event_id"],
            interrupted_state["events"]["consumed"],
        )

        config = self.scheduler.load_config()
        self.assertEqual(config["items"][0]["status"], "MERGED")

        orphan = (
            self.root / "scheduler" / "state.json.orphan.tmp"
        )
        orphan.write_text("orphan", encoding="utf-8")
        self.assertTrue(orphan.exists())

        recovered = self.scheduler.show_event(event["event_id"])

        self.assertEqual(recovered["kind"], "consumed")
        self.assertFalse(orphan.exists())

        final_state = self.scheduler.load_state()
        final_config = self.scheduler.load_config()

        self.assertIsNone(final_state["events"]["pending"])
        self.assertEqual(
            final_config["items"][0]["status"],
            "MERGED",
        )
        self.assertEqual(
            final_config["items"][1]["status"],
            "REBASE_REQUIRED",
        )

        revision_before_duplicate = final_state["revision"]
        result = self.scheduler.apply_event(event)
        revision_after_duplicate = self.scheduler.load_state()["revision"]

        self.assertEqual(result["status"], "APPLIED")
        self.assertEqual(
            revision_before_duplicate,
            revision_after_duplicate,
        )

    def test_state_schema_migration_v1_to_v2(self):
        self.configure([
            self.item("AID-2026-901", ["src/core"])
        ])

        state_path = self.root / "scheduler" / "state.json"
        legacy = {
            "schema_version": 1,
            "leases": {},
            "events": {
                "legacy-event": {
                    "work_item_id": "AID-2026-901",
                    "merge_sha": "b" * 40,
                }
            },
            "reports": {
                "AID-2026-901": {
                    "result": "PASS"
                }
            },
        }
        state_path.write_text(
            json.dumps(legacy),
            encoding="utf-8",
        )

        migrated = self.scheduler.load_state()

        self.assertEqual(migrated["schema_version"], 2)
        self.assertEqual(migrated["revision"], 0)
        self.assertEqual(
            migrated["events"]["schema_version"],
            1,
        )
        self.assertEqual(
            migrated["events"]["dead_letters"],
            [],
        )
        self.assertEqual(migrated["events"]["failures"], [])
        self.assertIsNone(migrated["events"]["pending"])
        self.assertIn(
            "legacy-event",
            migrated["events"]["consumed"],
        )
        self.assertEqual(
            migrated["reports"]["AID-2026-901"]["result"],
            "PASS",
        )

        persisted = json.loads(
            state_path.read_text(encoding="utf-8")
        )
        self.assertEqual(persisted["schema_version"], 2)
        self.assertEqual(persisted["events"]["failures"], [])

        migrated_again = self.scheduler.load_state()
        self.assertEqual(migrated_again, migrated)

        lease = self.scheduler.acquire("AID-2026-901")
        self.assertTrue(lease.token)
        self.assertEqual(
            self.scheduler.load_state()["schema_version"],
            2,
        )


if __name__ == "__main__":
    unittest.main(verbosity=2)
