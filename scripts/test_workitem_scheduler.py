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
    EXIT_INTEGRITY,
    GitRunner,
    Scheduler,
    SchedulerError,
    deterministic_event_id,
    deterministic_retry_failure_event_id,
    deterministic_circuit_breaker_open_event_id,
    deterministic_circuit_breaker_released_event_id,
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

    def test_verify_detects_dropped_commit_even_when_same_path_changes(self):
        (self.root / "shared.txt").write_text("base\n", encoding="utf-8")
        base = commit(self.root, "base")
        git(self.root, "checkout", "-b", "original")
        (self.root / "shared.txt").write_text("base\nrequired PR line\n", encoding="utf-8")
        original_head = commit(self.root, "required PR change")
        git(self.root, "checkout", "-b", "new-base", base)
        (self.root / "shared.txt").write_text("base\nunrelated replacement\n", encoding="utf-8")
        new_base = commit(self.root, "new base change")
        git(self.root, "checkout", "-b", "rebased-with-loss", new_base)
        (self.root / "shared.txt").write_text("base\nunrelated replacement\nextra\n", encoding="utf-8")
        new_head = commit(self.root, "unrelated follow-up")
        report = self.scheduler.verify(
            "AID-2026-907", base, original_head, new_base, new_head,
            GitRunner(self.root),
        )
        self.assertEqual(report["result"], "FAIL")
        self.assertTrue(report["commit_audit"]["unresolved_commits"])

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

        loaded = self.scheduler.load_state()

        self.assertEqual(loaded["events"]["failures"], [])
        self.assertIs(
            loaded["events"]["failures_history_complete"], False
        )

        persisted = json.loads(state_path.read_text(encoding="utf-8"))
        self.assertEqual(persisted["events"]["failures"], [])
        self.assertIs(
            persisted["events"]["failures_history_complete"], False
        )

        before_second_read = state_path.read_bytes()
        second = self.scheduler.load_state()
        self.assertEqual(second, loaded)
        self.assertEqual(state_path.read_bytes(), before_second_read)

    def test_existing_v2_failures_array_is_preserved(self):
        state_path = self.root / "scheduler" / "state.json"
        history = [
            {
                "event_id": "evt-existing",
                "event_type": "RETRY_FAILURE",
                "payload": {"failure_signature": "ci:old", "round": 1},
            }
        ]
        state = empty_state()
        state["events"]["failures"] = history
        del state["events"]["failures_history_complete"]
        state_path.write_text(json.dumps(state), encoding="utf-8")

        loaded = self.scheduler.load_state()

        self.assertEqual(loaded["events"]["failures"], history)
        self.assertIs(
            loaded["events"]["failures_history_complete"], True
        )
        persisted = json.loads(state_path.read_text(encoding="utf-8"))
        self.assertEqual(persisted["events"]["failures"], history)

    def test_existing_v2_non_array_failures_is_not_repaired(self):
        state_path = self.root / "scheduler" / "state.json"
        state = empty_state()
        state["events"]["failures"] = {"corrupt": True}
        state_path.write_text(json.dumps(state), encoding="utf-8")
        before = state_path.read_bytes()

        loaded = self.scheduler.load_state()

        self.assertEqual(loaded["events"]["failures"], {"corrupt": True})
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

    def test_concurrent_ledger_disjoint_reports_merge_without_loss(self):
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

        self.scheduler.save_state(
            writer_two,
            expected_revision=writer_two["revision"],
        )

        final_state = self.scheduler.load_state()
        self.assertIn("writer_one", final_state["reports"])
        self.assertIn("writer_two", final_state["reports"])

    def test_save_state_conflict_is_single_attempt_and_docs_match(self):
        scheduler = Scheduler.__new__(Scheduler)
        scheduler.state = self.root / "scheduler" / "state.json"
        scheduler.state.write_text(json.dumps(empty_state()), encoding="utf-8")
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

        self.assertEqual(len(revision_checks), 3)
        self.assertEqual(raised.exception.code, EXIT_CONFLICT)

        events_path = (
            Path(__file__).resolve().parents[1]
            / "scheduler"
            / "EVENTS.md"
        )
        events_text = events_path.read_text(encoding="utf-8")

        self.assertIn(
            "`save_state()` retries a bounded CAS operation up to three times",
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
        self.assertIs(
            migrated["events"]["failures_history_complete"], False
        )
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


    # STAGE2A_TESTS_BEGIN
    def test_circuit_breaker_open_persists_and_replay_is_idempotent(self):
        item_id = "AID-2026-011"
        self.configure([self.item(item_id, ["src/core"])])
        trigger_id = "evt-" + "1" * 64

        first = self.scheduler.open_circuit_breaker(
            item_id, "ci:test", trigger_id, 60,
            "2026-11-30T10:00:00+00:00",
        )
        second = self.scheduler.open_circuit_breaker(
            item_id, "ci:test", trigger_id, 60,
            "2026-11-30T11:00:00+00:00",
        )
        state = self.scheduler.load_state()

        self.assertEqual(first["status"], "RECORDED")
        self.assertEqual(second["status"], "REPLAYED")
        self.assertEqual(first["event_id"], second["event_id"])
        self.assertEqual(first["revision"], second["revision"])
        self.assertEqual(first["revision"], 1)
        self.assertEqual(len(state["events"]["failures"]), 1)
        self.assertEqual(
            state["events"]["failures"][0]["event_id"],
            first["event_id"],
        )
        self.assertEqual(
            deterministic_circuit_breaker_open_event_id(
                "AID-2026-001",
                "evt-802b5873acdff2aeb5998f267cd35a46e8b5d7949953fc5c8a2af0d302b3de98",
            ),
            "evt-c13ae302bd78d7ee42196b829e2b1f1c2fe7a4f60308978be2b5df9511540888",
        )

    def test_circuit_breaker_release_persists_open_association(self):
        item_id = "AID-2026-012"
        self.configure([self.item(item_id, ["src/core"])])
        opened = self.scheduler.open_circuit_breaker(
            item_id, "ci:test", "evt-" + "2" * 64, 1,
            "2026-11-30T10:00:00+00:00",
        )
        opened_event = self.scheduler.load_state()["events"]["failures"][0]
        open_epoch = int(datetime.fromisoformat(
            opened_event["occurred_at"]
        ).timestamp())
        released = self.scheduler.release_circuit_breaker(
            item_id, opened["event_id"], "operator",
            now=open_epoch + 1,
            occurred_at="2026-11-30T10:01:00+00:00",
        )
        history = self.scheduler.load_state()["events"]["failures"]

        self.assertEqual(released["status"], "RECORDED")
        self.assertEqual(history[1]["event_type"], "CIRCUIT_BREAKER_RELEASED")
        self.assertEqual(
            history[1]["payload"]["breaker_event_id"],
            opened["event_id"],
        )
        self.assertEqual(
            history[1]["payload"]["failure_signature"], "ci:test"
        )
        self.assertEqual(
            deterministic_circuit_breaker_released_event_id(
                "AID-2026-001",
                "evt-c13ae302bd78d7ee42196b829e2b1f1c2fe7a4f60308978be2b5df9511540888",
            ),
            "evt-4d4044124afcbd5db916a45fd136aa93226a3846cb61f0838ee601cdbee5bf10",
        )

    def test_circuit_breaker_release_enforces_cooldown_boundaries(self):
        item_id = "AID-2026-013"
        self.configure([self.item(item_id, ["src/core"])])
        opened = self.scheduler.open_circuit_breaker(
            item_id, "ci:test", "evt-" + "3" * 64, 120,
            "2026-11-30T10:00:00+00:00",
        )
        open_event = self.scheduler.load_state()["events"]["failures"][0]
        open_epoch = int(datetime.fromisoformat(
            open_event["occurred_at"]
        ).timestamp())
        cooldown = open_event["payload"]["cooldown_seconds"]

        with self.assertRaises(SchedulerError) as before:
            self.scheduler.release_circuit_breaker(
                item_id, opened["event_id"], "operator",
                now=open_epoch + cooldown - 1,
            )
        self.assertEqual(before.exception.code, EXIT_BLOCKED)
        self.assertIn(
            "circuit breaker cooldown has not elapsed",
            str(before.exception),
        )

        at_boundary = self.scheduler.release_circuit_breaker(
            item_id, opened["event_id"], "operator",
            now=open_epoch + cooldown,
        )
        self.assertEqual(at_boundary["status"], "RECORDED")

        # A subsequent call is an idempotent replay, including after expiry.
        after_boundary = self.scheduler.release_circuit_breaker(
            item_id, opened["event_id"], "operator",
            now=open_epoch + cooldown + 1,
        )
        self.assertEqual(after_boundary["status"], "REPLAYED")
        self.assertEqual(
            after_boundary["event_id"], at_boundary["event_id"]
        )

    def test_acquire_and_renew_are_blocked_without_mutating_existing_lease(self):
        item_id = "AID-2026-014"
        self.configure([self.item(item_id, ["src/core"])])

        # Acquire first: OPEN must block subsequent acquisition and renewal,
        # but must not erase or extend the already-existing lease.
        lease = self.scheduler.acquire(item_id)
        before_state = self.scheduler.load_state()
        before_expiry = before_state["leases"][item_id]["expires_at"]

        self.scheduler.open_circuit_breaker(
            item_id, "ci:test", "evt-" + "4" * 64, 1,
        )

        with self.assertRaises(SchedulerError) as acquire_error:
            self.scheduler.acquire(item_id)
        self.assertEqual(acquire_error.exception.code, EXIT_BLOCKED)
        self.assertIn(
            "circuit breaker is open", str(acquire_error.exception)
        )

        with self.assertRaises(SchedulerError) as renew_error:
            self.scheduler.renew(item_id, lease.token)
        self.assertEqual(renew_error.exception.code, EXIT_BLOCKED)
        self.assertIn("circuit breaker is open", str(renew_error.exception))

        after_state = self.scheduler.load_state()
        self.assertEqual(
            after_state["leases"][item_id]["expires_at"], before_expiry
        )
        self.assertEqual(
            after_state["leases"][item_id]["token"], lease.token
        )

    def test_acquire_succeeds_after_breaker_release(self):
        item_id = "AID-2026-015"
        self.configure([self.item(item_id, ["src/core"])])
        opened = self.scheduler.open_circuit_breaker(
            item_id, "ci:test", "evt-" + "5" * 64, 1,
            "2026-11-30T10:00:00+00:00",
        )
        with self.assertRaises(SchedulerError):
            self.scheduler.acquire(item_id)

        open_event = self.scheduler.load_state()["events"]["failures"][0]
        open_epoch = int(datetime.fromisoformat(
            open_event["occurred_at"]
        ).timestamp())
        self.scheduler.release_circuit_breaker(
            item_id, opened["event_id"], "operator",
            now=open_epoch + open_event["payload"]["cooldown_seconds"],
        )
        lease = self.scheduler.acquire(item_id)
        self.assertEqual(lease.work_item_id, item_id)

    def test_apply_event_rejects_both_breaker_event_types(self):
        item_id = "AID-2026-016"
        self.configure([self.item(item_id, ["src/core"])])
        trigger_id = "evt-" + "6" * 64
        open_event = {
            "schema_version": 1,
            "event_id": deterministic_circuit_breaker_open_event_id(
                item_id, trigger_id
            ),
            "event_type": "CIRCUIT_BREAKER_OPEN",
            "occurred_at": datetime.now(timezone.utc).isoformat(),
            "work_item_id": item_id,
            "payload": {
                "failure_signature": "ci:test",
                "trigger_event_id": trigger_id,
                "cooldown_seconds": 1800,
            },
        }
        released_event = {
            "schema_version": 1,
            "event_id": deterministic_circuit_breaker_released_event_id(
                item_id, open_event["event_id"]
            ),
            "event_type": "CIRCUIT_BREAKER_RELEASED",
            "occurred_at": datetime.now(timezone.utc).isoformat(),
            "work_item_id": item_id,
            "payload": {
                "failure_signature": "ci:test",
                "breaker_event_id": open_event["event_id"],
                "approved_by": "operator",
            },
        }

        for event in (open_event, released_event):
            with self.subTest(event_type=event["event_type"]):
                with self.assertRaises(SchedulerError) as caught:
                    self.scheduler.apply_event(event)
                self.assertEqual(caught.exception.code, EXIT_BLOCKED)

        state = self.scheduler.load_state()
        self.assertEqual(state["events"]["consumed"], {})
        self.assertEqual(state["events"]["failures"], [])
        self.assertEqual(
            self.scheduler.load_config()["items"][0]["status"], "READY"
        )

    def test_circuit_breaker_cas_conflict_does_not_write(self):
        item_id = "AID-2026-017"
        self.configure([self.item(item_id, ["src/core"])])
        state_path = self.root / "scheduler" / "state.json"

        with patch.object(self.scheduler, "_disk_revision", return_value=99):
            with self.assertRaises(SchedulerError) as caught:
                self.scheduler.open_circuit_breaker(
                    item_id, "ci:test", "evt-" + "7" * 64,
                )

        self.assertEqual(caught.exception.code, EXIT_CONFLICT)
        self.assertFalse(state_path.exists())

    def test_circuit_breaker_history_integrity_errors(self):
        item_id = "AID-2026-018"
        self.configure([self.item(item_id, ["src/core"])])
        state_path = self.root / "scheduler" / "state.json"

        state = empty_state()
        state["events"]["failures"] = {}
        state_path.write_text(json.dumps(state), encoding="utf-8")
        with self.assertRaises(SchedulerError) as caught:
            self.scheduler.open_circuit_breaker(
                item_id, "ci:test", "evt-" + "8" * 64,
            )
        self.assertEqual(caught.exception.code, EXIT_INTEGRITY)

        state["events"]["failures"] = ["not-an-event"]
        state_path.write_text(json.dumps(state), encoding="utf-8")
        with self.assertRaises(SchedulerError) as caught:
            self.scheduler.open_circuit_breaker(
                item_id, "ci:test", "evt-" + "9" * 64,
            )
        self.assertEqual(caught.exception.code, EXIT_INTEGRITY)


    def test_nonempty_dag_tick_advances_only_dependency_ready_nodes(self):
        parent = "AID-2026-901"
        child = "AID-2026-902"
        blocked = "AID-2026-903"
        self.configure([
            self.item(parent, ["src/parent"], status="MERGED"),
            self.item(child, ["src/child"], [parent]),
            self.item(blocked, ["src/blocked"], [child]),
        ])
        result = self.scheduler.tick(now=1000)
        self.assertEqual(result["ready"], [child])
        self.assertEqual(result["rebase_required"], [])
        self.assertEqual(result["expired_leases"], [])

    def test_empty_dag_tick_remains_idle_without_state_creation(self):
        result = self.scheduler.tick(now=1000)
        self.assertEqual(result["ready"], [])
        self.assertEqual(result["expired_leases"], [])
        self.assertEqual(result["rebase_required"], [])
        self.assertFalse((self.root / "scheduler" / "state.json").exists())

    def test_save_state_retries_and_merges_disjoint_revision(self):
        state_path = self.root / "scheduler" / "state.json"
        state_path.write_text(json.dumps(empty_state()), encoding="utf-8")
        stale = self.scheduler.load_state()
        stale["reports"]["mine"] = {"result": "PASS"}
        concurrent = empty_state()
        concurrent["revision"] = 1
        concurrent["reports"]["other"] = {"result": "PASS"}
        state_path.write_text(json.dumps(concurrent), encoding="utf-8")
        saved = self.scheduler.save_state(stale, expected_revision=0)
        self.assertEqual(saved["revision"], 2)
        self.assertEqual(set(saved["reports"]), {"mine", "other"})

    def test_save_state_cas_retry_exhaustion_returns_exit_7(self):
        state = empty_state()
        with patch.object(self.scheduler, "_disk_revision", side_effect=[1, 2, 3]):
            with self.assertRaises(SchedulerError) as caught:
                self.scheduler.save_state(state, expected_revision=0)
        self.assertEqual(caught.exception.code, EXIT_CONFLICT)
        self.assertFalse((self.root / "scheduler" / "state.json").exists())

    def test_controlled_rebase_executes_and_verifies_original_changes(self):
        self.configure([self.item("AID-2026-904", ["original.txt"], status="REBASE_REQUIRED")])
        (self.root / "original.txt").write_text("base\n", encoding="utf-8")
        base = commit(self.root, "base")
        git(self.root, "checkout", "-b", "feature")
        (self.root / "original.txt").write_text("feature change\n", encoding="utf-8")
        original_head = commit(self.root, "feature change")
        git(self.root, "checkout", "-b", "upstream", base)
        (self.root / "upstream.txt").write_text("upstream\n", encoding="utf-8")
        upstream = commit(self.root, "upstream change")
        git(self.root, "checkout", "feature")
        plan = self.scheduler.rebase(
            "AID-2026-904", self.root, upstream, base, original_head,
            execute=False,
        )
        self.assertEqual(plan["mode"], "dry-run")
        self.assertEqual(git(self.root, "rev-parse", "HEAD"), original_head)
        result = self.scheduler.rebase(
            "AID-2026-904", self.root, upstream, base, original_head,
            execute=True,
        )
        self.assertEqual(result["mode"], "executed")
        self.assertEqual(result["verification"]["result"], "PASS")
        self.assertIn("original.txt", result["verification"]["new_files"])
        self.assertEqual(
            self.scheduler.load_config()["items"][0]["status"], "READY"
        )

    def test_tick_reclaims_expired_lease_and_reports_rebase_required(self):
        item_id = "AID-2026-905"
        rebase_id = "AID-2026-906"
        self.configure([
            self.item(item_id, ["src/ready"]),
            self.item(rebase_id, ["src/rebase"], status="REBASE_REQUIRED"),
        ])
        state = empty_state()
        state["leases"][item_id] = {
            "work_item_id": item_id, "token": "expired",
            "acquired_at": 1, "expires_at": 10, "paths": ["src/ready"],
        }
        (self.root / "scheduler" / "state.json").write_text(
            json.dumps(state), encoding="utf-8",
        )
        result = self.scheduler.tick(now=20)
        self.assertEqual(result["ready"], [item_id])
        self.assertEqual(result["expired_leases"], [item_id])
        self.assertEqual(result["rebase_required"], [rebase_id])
        self.assertNotIn(item_id, self.scheduler.load_state()["leases"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
