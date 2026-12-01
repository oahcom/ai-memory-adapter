"""MA loop-status 离线审计测试。"""

from __future__ import annotations

import hashlib
import json
import tempfile
import unittest

from pathlib import Path
from urllib.parse import urlparse

from loop_status import (
    Audit,
    AuditConfigError,
    EXIT_DRIFT,
    EXIT_OK,
    EXIT_UNKNOWN,
    STATUS_DRIFT,
    STATUS_OK,
    STATUS_UNKNOWN,
)


SHA_HEAD = "a" * 40
SHA_MERGE = "b" * 40
SHA_BASE = "c" * 40
NOW = 1_800_000_000


class FixtureTransport:
    """内存 HTTP 响应适配器，不访问网络。"""

    def __init__(self, responses=None):
        self.responses = responses or {}
        self.calls = []

    def get(self, url):
        parsed = urlparse(url)
        key = parsed.path + (
            "?" + parsed.query if parsed.query else ""
        )
        self.calls.append(key)

        if key not in self.responses:
            raise AssertionError(
                f"未配置 Fixture 响应: {key}"
            )

        value = self.responses[key]

        if isinstance(value, Exception):
            raise value

        if (
            isinstance(value, dict)
            and isinstance(value.get("status"), int)
            and isinstance(value.get("headers"), dict)
            and isinstance(value.get("body"), dict)
        ):
            return value

        return {
            "status": 200,
            "headers": {},
            "body": value,
        }


class LoopStatusTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        (self.root / "scheduler").mkdir()

        self.item = {
            "id": "AID-2026-101",
            "repository": "oahcom/ai-memory-adapter",
            "depends_on": [],
            "paths": ["src"],
            "status": "MERGED",
            "pull_request_number": 56,
        }

        self.state = {
            "schema_version": 1,
            "leases": {},
            "events": {},
            "reports": {},
        }

        self.pr = {
            "state": "closed",
            "merged": True,
            "merged_at": "2026-11-30T10:00:00Z",
            "merge_commit_sha": SHA_MERGE,
            "head": {"sha": SHA_HEAD},
            "base": {"ref": "main"},
        }

        self.success_runs = {
            "total_count": 2,
            "check_runs": [
                {
                    "name": "test",
                    "status": "completed",
                    "conclusion": "success",
                    "head_sha": SHA_MERGE,
                },
                {
                    "name": "test",
                    "status": "completed",
                    "conclusion": "success",
                    "head_sha": SHA_MERGE,
                },
            ],
        }

        self.commit_path = (
            f"/repos/oahcom/ai-memory-adapter/commits/"
            f"{SHA_MERGE}"
        )

        self.check_runs_path = (
            f"/repos/oahcom/ai-memory-adapter/commits/"
            f"{SHA_MERGE}/check-runs?per_page=100&page=1"
        )

        self.responses = {
            "/repos/oahcom/ai-memory-adapter/pulls/56": self.pr,
            self.commit_path: {
                "sha": SHA_MERGE,
            },
            self.check_runs_path: self.success_runs,
        }

    def tearDown(self):
        self.temp.cleanup()

    def write_ledger(self, items=None, state=None):
        config = {
            "schema_version": 1,
            "items": [self.item] if items is None else items,
        }
        ledger = self.state if state is None else state

        (self.root / "scheduler" / "work-items.json").write_text(
            json.dumps(config),
            encoding="utf-8",
        )
        (self.root / "scheduler" / "state.json").write_text(
            json.dumps(ledger),
            encoding="utf-8",
        )

    def auditor(self, responses=None, items=None, state=None):
        self.write_ledger(items, state)
        return Audit(
            root=self.root,
            repository="oahcom/ai-memory-adapter",
            transport=FixtureTransport(
                self.responses if responses is None else responses
            ),
            now=NOW,
        )

    @staticmethod
    def by_id(result, check_id):
        return next(
            check for check in result["checks"]
            if check["id"] == check_id
        )

    @staticmethod
    def make_v2_state():
        return {
            "schema_version": 2,
            "revision": 0,
            "leases": {},
            "events": {
                "schema_version": 1,
                "consumed": {},
                "dead_letters": [],
                "pending": None,
            },
            "reports": {},
        }

    def test_remote_merged_but_local_active_is_drift(self):
        item = dict(self.item, status="ACTIVE")
        result = self.auditor(items=[item]).audit()

        check = self.by_id(result, "remote_pr")
        self.assertEqual(check["status"], STATUS_DRIFT)
        self.assertEqual(result["overall"], STATUS_DRIFT)
        self.assertIn("已合并", check["reason"])

    def test_merged_sha_without_ci_records_is_unknown(self):
        responses = dict(self.responses)
        responses[self.check_runs_path] = {
            "total_count": 0,
            "check_runs": [],
        }

        result = self.auditor(responses=responses).audit()
        check = self.by_id(result, "merge_ci")

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("没有 CI", check["reason"])
        self.assertEqual(result["overall"], STATUS_UNKNOWN)

    def test_missing_commit_is_unknown_not_green(self):
        responses = dict(self.responses)
        responses[self.commit_path] = {
            "status": 404,
            "headers": {},
            "body": {
                "message": "Not Found",
            },
        }

        result = self.auditor(responses=responses).audit()
        check = self.by_id(result, "merge_ci")

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("证据不可用", check["reason"])
        self.assertEqual(result["overall"], STATUS_UNKNOWN)

    def test_missing_check_runs_endpoint_is_unknown_not_green(self):
        responses = dict(self.responses)
        responses[self.check_runs_path] = {
            "status": 404,
            "headers": {},
            "body": {
                "message": "Not Found",
            },
        }

        result = self.auditor(responses=responses).audit()
        check = self.by_id(result, "merge_ci")

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("证据不可用", check["reason"])
        self.assertNotEqual(result["overall"], STATUS_OK)
        self.assertEqual(result["overall"], STATUS_UNKNOWN)

    def test_failed_check_run_is_drift(self):
        responses = dict(self.responses)
        responses[self.check_runs_path] = {
            "total_count": 1,
            "check_runs": [
                {
                    "name": "test",
                    "status": "completed",
                    "conclusion": "failure",
                    "head_sha": SHA_MERGE,
                },
            ],
        }

        result = self.auditor(responses=responses).audit()
        check = self.by_id(result, "merge_ci")

        self.assertEqual(check["status"], STATUS_DRIFT)

    def test_check_run_on_different_sha_is_unknown(self):
        responses = dict(self.responses)
        responses[self.check_runs_path] = {
            "total_count": 1,
            "check_runs": [
                {
                    "name": "test",
                    "status": "completed",
                    "conclusion": "success",
                    "head_sha": SHA_HEAD,
                },
            ],
        }

        result = self.auditor(responses=responses).audit()
        check = self.by_id(result, "merge_ci")

        self.assertEqual(check["status"], STATUS_UNKNOWN)

    def test_expired_lease_is_drift(self):
        state = {
            **self.state,
            "leases": {
                self.item["id"]: {
                    "work_item_id": self.item["id"],
                    "token": "fixture-token",
                    "acquired_at": NOW - 3000,
                    "expires_at": NOW - 1,
                    "paths": ["src"],
                    "holder": {
                        "session_id": "session-1",
                        "heartbeat_at": NOW - 100,
                    },
                },
            },
        }

        result = self.auditor(state=state).audit()
        check = self.by_id(result, "lease")

        self.assertEqual(check["status"], STATUS_DRIFT)

    def test_old_lease_without_holder_is_unknown(self):
        state = {
            **self.state,
            "leases": {
                self.item["id"]: {
                    "work_item_id": self.item["id"],
                    "token": "fixture-token",
                    "acquired_at": NOW - 100,
                    "expires_at": NOW + 1000,
                    "paths": ["src"],
                },
            },
        }

        result = self.auditor(state=state).audit()
        check = self.by_id(result, "lease")

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("holder", check["reason"])

    def test_stale_session_heartbeat_is_drift(self):
        state = {
            **self.state,
            "leases": {
                self.item["id"]: {
                    "work_item_id": self.item["id"],
                    "token": "fixture-token",
                    "acquired_at": NOW - 2000,
                    "expires_at": NOW + 1000,
                    "paths": ["src"],
                    "holder": {
                        "session_id": "dead-session",
                        "heartbeat_at": NOW - 1201,
                    },
                },
            },
        }

        result = self.auditor(state=state).audit()
        check = self.by_id(result, "lease")

        self.assertEqual(check["status"], STATUS_DRIFT)

    def test_repeated_failure_without_breaker_is_drift(self):
        state = {
            **self.state,
            "events": {
                "failure-1": {
                    "type": "retry_failure",
                    "work_item_id": self.item["id"],
                    "failure_signature": "sha256:repeat",
                    "round": 1,
                    "at": NOW - 20,
                },
                "failure-2": {
                    "type": "retry_failure",
                    "work_item_id": self.item["id"],
                    "failure_signature": "sha256:repeat",
                    "round": 2,
                    "at": NOW - 10,
                },
            },
        }

        result = self.auditor(state=state).audit()
        check = self.by_id(result, "circuit_breaker")

        self.assertEqual(check["status"], STATUS_DRIFT)
        self.assertEqual(
            check["evidence"]["same_signature_streak"],
            2,
        )

    def test_repeated_failure_with_breaker_is_ok(self):
        state = {
            **self.state,
            "events": {
                "failure-1": {
                    "type": "retry_failure",
                    "work_item_id": self.item["id"],
                    "failure_signature": "sha256:repeat",
                    "round": 1,
                    "at": NOW - 20,
                },
                "failure-2": {
                    "type": "retry_failure",
                    "work_item_id": self.item["id"],
                    "failure_signature": "sha256:repeat",
                    "round": 2,
                    "at": NOW - 10,
                },
                "breaker": {
                    "type": "circuit_breaker_open",
                    "work_item_id": self.item["id"],
                    "failure_signature": "sha256:repeat",
                    "at": NOW - 5,
                },
            },
        }

        result = self.auditor(state=state).audit()
        check = self.by_id(result, "circuit_breaker")

        self.assertEqual(check["status"], STATUS_OK)

    def test_rebase_report_with_unexpectedly_missing_file_is_drift(self):
        report = {
            "schema_version": 1,
            "work_item_id": self.item["id"],
            "result": "FAIL",
            "original_base": SHA_BASE,
            "original_head": SHA_HEAD,
            "new_base": SHA_BASE,
            "new_head": SHA_HEAD,
            "original_files": ["src/lib.rs", "ci.yml"],
            "new_files": ["src/lib.rs"],
            "classifications": [
                {
                    "path": "ci.yml",
                    "classification": "UNEXPECTEDLY_MISSING",
                    "reason": "new base blob differs",
                },
            ],
        }

        state = {
            **self.state,
            "reports": {self.item["id"]: report},
        }

        result = self.auditor(state=state).audit()
        check = self.by_id(result, "rebase_integrity")

        self.assertEqual(check["status"], STATUS_DRIFT)
        self.assertEqual(
            check["evidence"]["unexpectedly_missing"],
            ["ci.yml"],
        )

    def test_rebase_report_for_old_head_is_drift(self):
        report = {
            "schema_version": 1,
            "work_item_id": self.item["id"],
            "result": "PASS",
            "original_base": SHA_BASE,
            "original_head": SHA_HEAD,
            "new_base": SHA_BASE,
            "new_head": SHA_BASE,
            "original_files": ["src/lib.rs"],
            "new_files": ["src/lib.rs"],
            "classifications": [],
        }

        state = {
            **self.state,
            "reports": {self.item["id"]: report},
        }

        result = self.auditor(state=state).audit()
        check = self.by_id(result, "rebase_integrity")

        self.assertEqual(check["status"], STATUS_DRIFT)

    def test_missing_rebase_report_is_unknown(self):
        result = self.auditor().audit()
        check = self.by_id(result, "rebase_integrity")

        self.assertEqual(check["status"], STATUS_UNKNOWN)

    def test_active_item_without_pr_number_is_unknown(self):
        item = {
            "id": "AID-2026-102",
            "repository": "oahcom/ai-memory-adapter",
            "depends_on": [],
            "paths": ["src"],
            "status": "ACTIVE",
        }

        result = self.auditor(items=[item]).audit()
        check = self.by_id(result, "remote_pr")

        self.assertEqual(check["status"], STATUS_UNKNOWN)

    def test_aggregation_drift_has_priority_over_unknown(self):
        item = dict(self.item, status="ACTIVE")
        result = self.auditor(items=[item]).audit()

        self.assertEqual(result["overall"], STATUS_DRIFT)
        self.assertGreater(result["summary"]["unknown"], 0)
        self.assertGreater(result["summary"]["drift"], 0)

    def test_json_and_human_use_same_result(self):
        from loop_status import render_human, render_json

        result = self.auditor().audit()

        machine = json.loads(render_json(result))
        human = render_human(result)

        self.assertEqual(machine["overall"], result["overall"])
        self.assertEqual(machine["checks"], result["checks"])
        self.assertIn("MA LOOP STATUS:", human)

        for check in result["checks"]:
            self.assertIn(
                f"[{check['status']}]",
                human,
            )

    def test_check_runs_pagination_truncation_is_unknown(self):
        responses = dict(self.responses)

        responses[self.check_runs_path] = {
            "total_count": 100,
            "check_runs": [
                {
                    "name": "test",
                    "status": "completed",
                    "conclusion": "success",
                    "head_sha": SHA_MERGE,
                }
                for _ in range(100)
            ],
        }

        result = self.auditor(responses=responses).audit()
        check = self.by_id(result, "merge_ci")

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("Link", check["reason"])

    def test_empty_work_items_is_ok(self):
        result = self.auditor(items=[]).audit()

        self.assertEqual(result["overall"], STATUS_OK)
        self.assertEqual(result["summary"]["total"], 0)

    def test_exit_code_mapping(self):
        self.assertEqual(EXIT_OK, 0)
        self.assertEqual(EXIT_DRIFT, 1)
        self.assertEqual(EXIT_UNKNOWN, 2)

    # 以下四个测试覆盖 schema 2 的兼容与边界。

    def test_v2_empty_ledger_is_unknown_not_config_error(self):
        state = self.make_v2_state()

        result = self.auditor(state=state).audit()
        check = self.by_id(result, "circuit_breaker")

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn(
            "账本 v2 无 failures 字段，无法核验失败历史",
            check["reason"],
        )
        self.assertEqual(result["overall"], STATUS_UNKNOWN)

    def test_v2_consumed_work_item_merged_is_readable(self):
        state = self.make_v2_state()

        event_id = "evt-" + hashlib.sha256(
            (
                self.item["id"] + ":WORK_ITEM_MERGED"
            ).encode("utf-8")
        ).hexdigest()

        event = {
            "schema_version": 1,
            "event_id": event_id,
            "event_type": "WORK_ITEM_MERGED",
            "occurred_at": "2026-11-30T10:00:00+00:00",
            "work_item_id": self.item["id"],
            "payload": {
                "merge_sha": SHA_MERGE,
            },
        }

        state["revision"] = 1
        state["events"]["consumed"][event_id] = {
            "event": event,
            "result": {
                "status": "APPLIED",
                "event_id": event_id,
                "work_item_id": self.item["id"],
                "merge_sha": SHA_MERGE,
                "revision": 1,
            },
            "consumed_revision": 1,
        }

        result = self.auditor(state=state).audit()
        check = self.by_id(result, "circuit_breaker")

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn(
            "账本 v2 无 failures 字段，无法核验失败历史",
            check["reason"],
        )
        self.assertEqual(
            check["evidence"]["consumed_records"],
            1,
        )

    def test_v2_corrupt_structure_is_config_error(self):
        corruptions = []

        state = self.make_v2_state()
        state["revision"] = True
        corruptions.append(state)

        state = self.make_v2_state()
        state["events"]["schema_version"] = 2
        corruptions.append(state)

        state = self.make_v2_state()
        state["events"]["consumed"] = []
        corruptions.append(state)

        state = self.make_v2_state()
        state["events"]["dead_letters"] = {}
        corruptions.append(state)

        state = self.make_v2_state()
        state["events"]["pending"] = []
        corruptions.append(state)

        for damaged in corruptions:
            with self.subTest(state=damaged):
                auditor = self.auditor(state=damaged)
                with self.assertRaises(AuditConfigError):
                    auditor.load()

    def test_v2_circuit_breaker_is_always_unknown(self):
        state = self.make_v2_state()

        state["events"]["dead_letters"] = [
            {
                "received_at": "2026-11-30T10:00:00+00:00",
                "work_item_id": self.item["id"],
                "event_id": "evt-invalid",
                "reason": "fixture rejection",
                "event": {
                    "event_type": "WORK_ITEM_MERGED",
                },
            },
        ]

        result = self.auditor(state=state).audit()
        check = self.by_id(result, "circuit_breaker")

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn(
            "账本 v2 无 failures 字段，无法核验失败历史",
            check["reason"],
        )


    # WI-03: PR readiness tests.

    def readiness_auditor(
        self,
        mergeable=True,
        runs=None,
        responses=None,
    ):
        item = dict(self.item, status="ACTIVE")

        pr = {
            "state": "open",
            "merged": False,
            "head": {"sha": SHA_HEAD},
            "base": {"ref": "main"},
            "mergeable": mergeable,
            "mergeable_state": (
                "clean" if mergeable else "dirty"
            ),
        }

        head_runs_path = (
            f"/repos/oahcom/ai-memory-adapter/commits/"
            f"{SHA_HEAD}/check-runs?per_page=100&page=1"
        )

        configured = {
            "/repos/oahcom/ai-memory-adapter/pulls/56": pr,
            head_runs_path: {
                "total_count": len(runs or []),
                "check_runs": runs or [],
            },
            self.commit_path: {
                "sha": SHA_MERGE,
            },
            self.check_runs_path: self.success_runs,
        }

        if responses is not None:
            configured.update(responses)

        return (
            self.auditor(
                responses=configured,
                items=[item],
            ),
            head_runs_path,
        )

    @staticmethod
    def make_head_run(
        status="completed",
        conclusion="success",
        head_sha=SHA_HEAD,
        name="test",
    ):
        run = {
            "name": name,
            "status": status,
            "head_sha": head_sha,
        }
        if status == "completed":
            run["conclusion"] = conclusion
        return run

    def readiness_check(self, auditor):
        result = auditor.audit()
        return self.by_id(result, "pr_readiness")

    def test_pr_readiness_stuck_no_ci(self):
        auditor, _ = self.readiness_auditor(
            mergeable=False,
            runs=[],
        )

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_DRIFT)
        self.assertEqual(
            check["evidence"]["readiness"],
            "STUCK_NO_CI",
        )
        self.assertEqual(check["evidence"]["check_runs"], 0)

    def test_pr_readiness_merge_conflict_with_ci_records(self):
        auditor, _ = self.readiness_auditor(
            mergeable=False,
            runs=[self.make_head_run()],
        )

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_DRIFT)
        self.assertEqual(
            check["evidence"]["readiness"],
            "MERGE_CONFLICT",
        )

    def test_pr_readiness_merged_pr_is_ok_and_not_applicable(self):
        auditor = self.auditor()
        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_OK)
        self.assertEqual(
            check["evidence"]["readiness"],
            "MERGED",
        )

    def test_pr_readiness_ci_pending(self):
        auditor, _ = self.readiness_auditor(
            mergeable=True,
            runs=[
                self.make_head_run(
                    status="in_progress",
                ),
            ],
        )

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertEqual(
            check["evidence"]["readiness"],
            "CI_PENDING",
        )

    def test_pr_readiness_queued_ci_is_pending(self):
        auditor, _ = self.readiness_auditor(
            mergeable=True,
            runs=[
                self.make_head_run(
                    status="queued",
                ),
            ],
        )

        check = self.readiness_check(auditor)

        self.assertEqual(
            check["evidence"]["readiness"],
            "CI_PENDING",
        )

    def test_pr_readiness_ci_failed(self):
        auditor, _ = self.readiness_auditor(
            mergeable=True,
            runs=[
                self.make_head_run(
                    conclusion="failure",
                ),
            ],
        )

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_DRIFT)
        self.assertEqual(
            check["evidence"]["readiness"],
            "CI_FAILED",
        )

    def test_pr_readiness_all_success_is_ok(self):
        auditor, _ = self.readiness_auditor(
            mergeable=True,
            runs=[
                self.make_head_run(name="unit"),
                self.make_head_run(name="integration"),
            ],
        )

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_OK)
        self.assertEqual(
            check["evidence"]["readiness"],
            "OK",
        )
        self.assertEqual(check["evidence"]["check_runs"], 2)

    def test_pr_readiness_empty_runs_with_mergeable_true_is_unknown(self):
        auditor, _ = self.readiness_auditor(
            mergeable=True,
            runs=[],
        )

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertEqual(
            check["evidence"]["readiness"],
            "UNKNOWN_EVIDENCE",
        )

    def test_pr_readiness_null_mergeable_is_unknown(self):
        auditor, _ = self.readiness_auditor(
            mergeable=None,
            runs=[],
        )

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertEqual(
            check["evidence"]["readiness"],
            "UNKNOWN_EVIDENCE",
        )

    def test_pr_readiness_check_runs_request_failure_is_unknown(self):
        from loop_status import TransportError

        auditor, head_runs_path = self.readiness_auditor(
            mergeable=False,
            runs=[],
        )

        auditor.transport.responses[head_runs_path] = (
            TransportError("fixture network failure")
        )

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertEqual(
            check["evidence"]["readiness"],
            "UNKNOWN_EVIDENCE",
        )

    def test_pr_readiness_incomplete_pagination_is_unknown(self):
        runs = [
            self.make_head_run(name=f"check-{index}")
            for index in range(100)
        ]

        auditor, head_runs_path = self.readiness_auditor(
            mergeable=False,
            runs=runs,
        )

        auditor.transport.responses[head_runs_path] = {
            "total_count": 101,
            "check_runs": runs,
        }

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertEqual(
            check["evidence"]["readiness"],
            "UNKNOWN_EVIDENCE",
        )

    def test_pr_readiness_queries_current_head_not_merge_sha(self):
        auditor, head_runs_path = self.readiness_auditor(
            mergeable=True,
            runs=[self.make_head_run()],
        )

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_OK)
        self.assertIn(
            head_runs_path,
            auditor.transport.calls,
        )
        self.assertNotIn(
            self.check_runs_path,
            auditor.transport.calls,
        )

    def test_pr_readiness_wrong_head_sha_is_unknown(self):
        auditor, _ = self.readiness_auditor(
            mergeable=True,
            runs=[
                self.make_head_run(
                    head_sha=SHA_MERGE,
                ),
            ],
        )

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertEqual(
            check["evidence"]["readiness"],
            "UNKNOWN_EVIDENCE",
        )

    def test_pr_readiness_invalid_completed_conclusion_is_unknown(self):
        auditor, _ = self.readiness_auditor(
            mergeable=True,
            runs=[
                self.make_head_run(
                    conclusion=None,
                ),
            ],
        )

        check = self.readiness_check(auditor)

        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertEqual(
            check["evidence"]["readiness"],
            "UNKNOWN_EVIDENCE",
        )

    @staticmethod
    def make_v2_event(event_id, event_type, occurred_at, payload, item_id):
        return {
            "schema_version": 1,
            "event_id": event_id,
            "event_type": event_type,
            "occurred_at": occurred_at,
            "work_item_id": item_id,
            "payload": payload,
        }

    def make_v2_history_state(self, history):
        state = self.make_v2_state()
        state["events"]["failures"] = history
        state["events"]["failures_history_complete"] = True
        return state

    @staticmethod
    def v2_time(epoch):
        from datetime import datetime, timezone
        return datetime.fromtimestamp(
            epoch, timezone.utc
        ).isoformat()

    def v2_retry(self, event_id, round_number, epoch, signature="sha256:repeat"):
        return self.make_v2_event(
            event_id,
            "RETRY_FAILURE",
            self.v2_time(epoch),
            {
                "failure_signature": signature,
                "round": round_number,
            },
            self.item["id"],
        )

    def v2_open(self, event_id, trigger_id, epoch, signature="sha256:repeat"):
        return self.make_v2_event(
            event_id,
            "CIRCUIT_BREAKER_OPEN",
            self.v2_time(epoch),
            {
                "failure_signature": signature,
                "trigger_event_id": trigger_id,
                "cooldown_seconds": 1800,
            },
            self.item["id"],
        )

    def v2_release(self, event_id, breaker_id, epoch, signature="sha256:repeat"):
        return self.make_v2_event(
            event_id,
            "CIRCUIT_BREAKER_RELEASED",
            self.v2_time(epoch),
            {
                "failure_signature": signature,
                "breaker_event_id": breaker_id,
                "approved_by": "oahcom",
            },
            self.item["id"],
        )

    def run_v2_circuit(self, history):
        state = self.make_v2_history_state(history)
        result = self.auditor(state=state).audit()
        return self.by_id(result, "circuit_breaker")

    def test_v2_failures_empty_array_is_ok_when_history_complete(self):
        check = self.run_v2_circuit([])
        self.assertEqual(check["status"], STATUS_OK)
        self.assertIn("失败历史已核验且为空", check["reason"])

    def test_v2_failures_empty_array_is_unknown_when_history_incomplete(self):
        state = self.make_v2_history_state([])
        state["events"]["failures_history_complete"] = False
        check = self.by_id(
            self.auditor(state=state).audit(),
            "circuit_breaker",
        )
        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("没有可核验的持久化失败历史", check["reason"])

    def test_v2_failures_field_missing_is_unknown(self):
        state = self.make_v2_state()
        check = self.by_id(
            self.auditor(state=state).audit(),
            "circuit_breaker",
        )
        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("无 failures 字段", check["reason"])

    def test_v2_failures_not_list_is_unknown_without_exception(self):
        state = self.make_v2_state()
        state["events"]["failures"] = {}
        check = self.by_id(
            self.auditor(state=state).audit(),
            "circuit_breaker",
        )
        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("不是数组", check["reason"])
        self.assertEqual(check["evidence"]["invalid_event_index"], 0)

    def test_v2_single_retry_failure_is_ok(self):
        check = self.run_v2_circuit([
            self.v2_retry("evt-failure-1", 1, NOW - 30),
        ])
        self.assertEqual(check["status"], STATUS_OK)
        self.assertEqual(check["evidence"]["same_signature_streak"], 1)
        self.assertEqual(check["evidence"]["failure_events"], 1)

    def test_v2_repeated_same_signature_without_breaker_is_drift(self):
        check = self.run_v2_circuit([
            self.v2_retry("evt-failure-1", 1, NOW - 30),
            self.v2_retry("evt-failure-2", 2, NOW - 20),
        ])
        self.assertEqual(check["status"], STATUS_DRIFT)
        self.assertEqual(check["evidence"]["same_signature_streak"], 2)
        self.assertFalse(check["evidence"]["breaker_present"])

    def test_v2_max_fix_round_is_drift(self):
        check = self.run_v2_circuit([
            self.v2_retry("evt-failure-3", 3, NOW - 10),
        ])
        self.assertEqual(check["status"], STATUS_DRIFT)
        self.assertEqual(check["evidence"]["latest_round"], 3)

    def test_v2_open_after_repeated_failures_satisfies_breaker(self):
        check = self.run_v2_circuit([
            self.v2_retry("evt-failure-1", 1, NOW - 30),
            self.v2_retry("evt-failure-2", 2, NOW - 20),
            self.v2_open("evt-breaker-1", "evt-failure-2", NOW - 10),
        ])
        self.assertEqual(check["status"], STATUS_OK)
        self.assertTrue(check["evidence"]["breaker_present"])
        self.assertEqual(check["evidence"]["breaker_events"], 1)

    def test_v2_release_resets_old_failure_streak(self):
        check = self.run_v2_circuit([
            self.v2_retry("evt-failure-1", 1, NOW - 60),
            self.v2_retry("evt-failure-2", 2, NOW - 50),
            self.v2_open("evt-breaker-1", "evt-failure-2", NOW - 40),
            self.v2_release("evt-release-1", "evt-breaker-1", NOW - 30),
            self.v2_retry("evt-failure-3", 1, NOW - 20),
        ])
        self.assertEqual(check["status"], STATUS_OK)
        self.assertEqual(check["evidence"]["same_signature_streak"], 1)
        self.assertFalse(check["evidence"]["breaker_present"])
        self.assertEqual(
            check["evidence"]["effective_since"],
            NOW - 30,
        )

    def test_v2_released_old_breaker_cannot_cover_new_failures(self):
        check = self.run_v2_circuit([
            self.v2_retry("evt-failure-1", 1, NOW - 70),
            self.v2_retry("evt-failure-2", 2, NOW - 60),
            self.v2_open("evt-breaker-1", "evt-failure-2", NOW - 50),
            self.v2_release("evt-release-1", "evt-breaker-1", NOW - 40),
            self.v2_retry("evt-failure-3", 1, NOW - 30),
            self.v2_retry("evt-failure-4", 2, NOW - 20),
        ])
        self.assertEqual(check["status"], STATUS_DRIFT)
        self.assertEqual(check["evidence"]["same_signature_streak"], 2)
        self.assertFalse(check["evidence"]["breaker_present"])

    def test_v2_invalid_occurred_at_is_unknown(self):
        event = self.v2_retry("evt-bad-time", 1, NOW - 10)
        event["occurred_at"] = "not-a-time"
        check = self.run_v2_circuit([event])
        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("occurred_at", check["reason"])
        self.assertEqual(check["evidence"]["event_id"], "evt-bad-time")

    def test_v2_malformed_history_element_is_unknown(self):
        check = self.run_v2_circuit(["not-an-event"])
        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("不是对象", check["reason"])
        self.assertEqual(check["evidence"]["invalid_event_index"], 0)

    def test_v2_release_must_reference_prior_matching_open(self):
        release = self.v2_release(
            "evt-release-orphan",
            "evt-no-open",
            NOW - 10,
        )
        check = self.run_v2_circuit([release])
        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("未关联此前的 OPEN", check["reason"])

    def test_v2_release_signature_must_match_open(self):
        history = [
            self.v2_open(
                "evt-breaker-signature",
                "evt-trigger",
                NOW - 20,
                signature="sha256:one",
            ),
            self.v2_release(
                "evt-release-signature",
                "evt-breaker-signature",
                NOW - 10,
                signature="sha256:two",
            ),
        ]
        check = self.run_v2_circuit(history)
        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("signature 不一致", check["reason"])

    def test_v2_release_cannot_precede_open_timestamp(self):
        history = [
            self.v2_open(
                "evt-breaker-time",
                "evt-trigger",
                NOW - 10,
            ),
            self.v2_release(
                "evt-release-time",
                "evt-breaker-time",
                NOW - 20,
            ),
        ]
        check = self.run_v2_circuit(history)
        self.assertEqual(check["status"], STATUS_UNKNOWN)
        self.assertIn("早于关联 OPEN", check["reason"])

    def test_v1_circuit_breaker_regression_fixture_is_unchanged(self):
        state = {
            **self.state,
            "events": {
                "failure-1": {
                    "type": "retry_failure",
                    "work_item_id": self.item["id"],
                    "failure_signature": "sha256:repeat",
                    "round": 1,
                    "at": NOW - 20,
                },
                "failure-2": {
                    "type": "retry_failure",
                    "work_item_id": self.item["id"],
                    "failure_signature": "sha256:repeat",
                    "round": 2,
                    "at": NOW - 10,
                },
            },
        }
        check = self.by_id(
            self.auditor(state=state).audit(),
            "circuit_breaker",
        )
        self.assertEqual(check["status"], STATUS_DRIFT)
        self.assertEqual(check["evidence"], {
            "latest_signature": "sha256:repeat",
            "same_signature_streak": 2,
            "latest_round": 2,
            "breaker_present": False,
        })

if __name__ == "__main__":
    unittest.main(verbosity=2)
