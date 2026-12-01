#!/usr/bin/env python3
"""MA 自循环只读可观测性与 GitHub 对账工具。"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

from pathlib import Path
from typing import Any


# 审计结果格式版本与账本版本相互独立。
SCHEMA_VERSION = 1
STATE_SCHEMA_V1 = 1
STATE_SCHEMA_V2 = 2
EVENT_SCHEMA_VERSION = 1

API_VERSION = "2022-11-28"
DEFAULT_REPO = "oahcom/ai-memory-adapter"
PER_PAGE = 100
MAX_RETRIES = 3
RETRY_DELAYS = (0.25, 0.5)
TTL_SECONDS = 1800
RENEW_INTERVAL_SECONDS = 600
HEARTBEAT_STALE_SECONDS = RENEW_INTERVAL_SECONDS * 2
MAX_FIX_ROUNDS = 3
REPEATED_FINGERPRINT_LIMIT = 2

EXIT_OK = 0
EXIT_DRIFT = 1
EXIT_UNKNOWN = 2
EXIT_CONFIG = 3

VALID_SHA = re.compile(r"^[0-9a-f]{40,64}$")
VALID_ITEM_ID = re.compile(r"^AID-[0-9]{4}-[0-9]{3}$")
VALID_REPO = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")

STATUS_OK = "OK"
STATUS_DRIFT = "DRIFT"
STATUS_UNKNOWN = "UNKNOWN"

ACTIVE_STATES = {
    "PLANNED",
    "READY",
    "ACTIVE",
    "REBASE_REQUIRED",
    "BLOCKED",
}
TERMINAL_STATES = {"MERGED"}


class AuditConfigError(Exception):
    """本地审计配置或账本结构错误。"""


class TransportError(Exception):
    """远端请求不能提供可信证据。"""


class HttpError(TransportError):
    def __init__(self, status: int):
        super().__init__(f"HTTP {status}")
        self.status = status


class UrllibTransport:
    """唯一的 urllib 网络边界，可由内存 Fixture 替换。"""

    def __init__(
        self,
        token: str | None = None,
        timeout: float = 10.0,
        sleep=time.sleep,
    ):
        self.token = token
        self.timeout = timeout
        self.sleep = sleep

    def get(self, url: str) -> dict[str, Any]:
        headers = {
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": API_VERSION,
            "User-Agent": "MA-loop-status/1",
        }
        if self.token:
            headers["Authorization"] = f"Bearer {self.token}"

        request = urllib.request.Request(
            url,
            headers=headers,
            method="GET",
        )

        for attempt in range(MAX_RETRIES):
            try:
                with urllib.request.urlopen(
                    request,
                    timeout=self.timeout,
                ) as response:
                    raw = response.read()
                    try:
                        body = json.loads(raw.decode("utf-8"))
                    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
                        raise TransportError("响应不是有效 JSON") from exc

                    if not isinstance(body, dict):
                        raise TransportError("响应 JSON 顶层不是对象")

                    return {
                        "status": response.status,
                        "headers": dict(response.headers.items()),
                        "body": body,
                    }

            except urllib.error.HTTPError as exc:
                if exc.code in (403, 429) and attempt < MAX_RETRIES - 1:
                    self.sleep(RETRY_DELAYS[attempt])
                    continue
                raise HttpError(exc.code) from exc
            except (
                urllib.error.URLError,
                TimeoutError,
                OSError,
            ) as exc:
                raise TransportError(
                    f"网络请求失败: {type(exc).__name__}"
                ) from exc

        raise TransportError("HTTP 重试耗尽")


class Audit:
    """只读审计器；不创建目录、不写文件、不执行 Git 命令。"""

    def __init__(
        self,
        root: Path,
        repository: str,
        transport: Any,
        now: int,
        api_base: str = "https://api.github.com",
    ):
        self.root = root.resolve()
        self.repository = repository
        self.transport = transport
        self.now = now
        self.api_base = api_base.rstrip("/")
        self.config_path = self.root / "scheduler" / "work-items.json"
        self.state_path = self.root / "scheduler" / "state.json"
        self.state_schema_version = None

    @staticmethod
    def _read_json(path: Path) -> dict[str, Any]:
        try:
            value = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, UnicodeError, json.JSONDecodeError) as exc:
            raise AuditConfigError(
                f"无法读取 {path}: {exc}"
            ) from exc

        if not isinstance(value, dict):
            raise AuditConfigError(f"{path} 顶层必须是 JSON 对象")
        return value

    @staticmethod
    def _nonnegative_int(value: Any) -> bool:
        return (
            not isinstance(value, bool)
            and isinstance(value, int)
            and value >= 0
        )

    def _validate_v2_events(self, state: dict) -> None:
        """严格校验 v2 事件容器，不将损坏账本降级为 UNKNOWN。"""
        revision = state.get("revision")
        if not self._nonnegative_int(revision):
            raise AuditConfigError(
                "state.json revision 必须是非负整数"
            )

        events = state.get("events")
        if not isinstance(events, dict):
            raise AuditConfigError(
                "state.json v2 events 必须是对象"
            )

        if events.get("schema_version") != EVENT_SCHEMA_VERSION:
            raise AuditConfigError(
                "state.json events.schema_version 不支持"
            )

        consumed = events.get("consumed")
        dead_letters = events.get("dead_letters")

        if not isinstance(consumed, dict):
            raise AuditConfigError(
                "state.json events.consumed 必须是对象"
            )

        if not isinstance(dead_letters, list):
            raise AuditConfigError(
                "state.json events.dead_letters 必须是数组"
            )

        if "pending" not in events:
            raise AuditConfigError(
                "state.json events.pending 缺失"
            )

        pending = events["pending"]
        if pending is not None and not isinstance(pending, dict):
            raise AuditConfigError(
                "state.json events.pending 必须是对象或 null"
            )
        if (
            "failures_history_complete" in events
            and type(events["failures_history_complete"]) is not bool
        ):
            raise AuditConfigError(
                "state.json events.failures_history_complete 必须是布尔值"
            )

        # 每条消费记录必须保持调度器定义的完整记录形态。
        for event_id, record in consumed.items():
            if not isinstance(event_id, str) or not event_id:
                raise AuditConfigError(
                    "state.json consumed event_id 无效"
                )
            if not isinstance(record, dict):
                raise AuditConfigError(
                    "state.json consumed 记录必须是对象"
                )
            if not isinstance(record.get("event"), dict):
                raise AuditConfigError(
                    "state.json consumed.event 必须是对象"
                )
            if not isinstance(record.get("result"), dict):
                raise AuditConfigError(
                    "state.json consumed.result 必须是对象"
                )
            if not self._nonnegative_int(
                record.get("consumed_revision")
            ):
                raise AuditConfigError(
                    "state.json consumed_revision 必须是非负整数"
                )

        for record in dead_letters:
            if not isinstance(record, dict):
                raise AuditConfigError(
                    "state.json dead_letters 记录必须是对象"
                )

    def load(self) -> tuple[list[dict], dict]:
        """直接读取文件；绝不调用 Scheduler.load_state()。"""
        config = self._read_json(self.config_path)
        state = self._read_json(self.state_path)

        if config.get("schema_version") != 1:
            raise AuditConfigError(
                "work-items.json schema_version 不支持"
            )

        state_version = state.get("schema_version")
        if state_version not in (
            STATE_SCHEMA_V1,
            STATE_SCHEMA_V2,
        ):
            raise AuditConfigError(
                "state.json schema_version 不支持"
            )

        self.state_schema_version = state_version

        items = config.get("items")
        leases = state.get("leases")
        reports = state.get("reports")

        if not isinstance(items, list):
            raise AuditConfigError("items 必须是数组")
        if not isinstance(leases, dict):
            raise AuditConfigError("leases 必须是对象")
        if not isinstance(reports, dict):
            raise AuditConfigError("reports 必须是对象")

        events = state.get("events")
        if not isinstance(events, dict):
            raise AuditConfigError("events 必须是对象")

        if state_version == STATE_SCHEMA_V1:
            # v1 保留旧版扁平事件账本，供失败历史检查使用。
            pass
        else:
            self._validate_v2_events(state)

        seen = set()
        for item in items:
            if not isinstance(item, dict):
                raise AuditConfigError("WorkItem 必须是对象")

            item_id = item.get("id")
            if (
                not isinstance(item_id, str)
                or not VALID_ITEM_ID.fullmatch(item_id)
            ):
                raise AuditConfigError("WorkItem ID 无效")

            if item_id in seen:
                raise AuditConfigError(f"重复 WorkItem: {item_id}")
            seen.add(item_id)

            if not isinstance(item.get("status"), str):
                raise AuditConfigError(
                    f"{item_id}: status 缺失或无效"
                )

            if not isinstance(item.get("repository"), str):
                raise AuditConfigError(
                    f"{item_id}: repository 缺失"
                )

        return items, state

    def endpoint(self, path: str) -> str:
        return (
            f"{self.api_base}/repos/{self.repository}/"
            f"{path.lstrip('/')}"
        )

    def get_json(self, path: str) -> dict[str, Any]:
        response = self.transport.get(self.endpoint(path))
        if not isinstance(response, dict):
            raise TransportError("适配器响应必须是对象")

        status = response.get("status")
        headers = response.get("headers")
        body = response.get("body")

        if status != 200:
            raise HttpError(
                status if isinstance(status, int) else 0
            )

        if not isinstance(headers, dict):
            raise TransportError("HTTP headers 缺失")

        if not isinstance(body, dict):
            raise TransportError("响应 JSON 顶层必须是对象")

        return {
            "headers": headers,
            "body": body,
        }

    @staticmethod
    def _header(headers: dict, name: str) -> str:
        for key, value in headers.items():
            if str(key).lower() == name.lower():
                return str(value)
        return ""

    @staticmethod
    def _valid_sha(value: Any) -> bool:
        return (
            isinstance(value, str)
            and bool(VALID_SHA.fullmatch(value))
        )

    def _check(
        self,
        check_id: str,
        status: str,
        reason: str,
        item_id: str | None = None,
        evidence: dict | None = None,
    ) -> dict:
        result = {
            "id": check_id,
            "status": status,
            "reason": reason,
            "evidence": evidence or {},
        }
        if item_id is not None:
            result["work_item_id"] = item_id
        return result

    def _remote_pr(self, item: dict) -> dict:
        item_id = item["id"]
        number = item.get("pull_request_number")

        if (
            isinstance(number, bool)
            or not isinstance(number, int)
            or number <= 0
        ):
            return self._check(
                "remote_pr",
                STATUS_UNKNOWN,
                "缺少有效 pull_request_number",
                item_id,
            )

        try:
            result = self.get_json(f"pulls/{number}")
            pr = result["body"]
        except (TransportError, KeyError, TypeError) as exc:
            return self._check(
                "remote_pr",
                STATUS_UNKNOWN,
                f"PR 查询证据不可用: {exc}",
                item_id,
            )

        required = ("state", "merged", "head", "base")
        if any(key not in pr for key in required):
            return self._check(
                "remote_pr",
                STATUS_UNKNOWN,
                "PR 响应缺少必要字段",
                item_id,
            )

        state = pr["state"]
        merged = pr["merged"]
        head = pr["head"]
        base = pr["base"]

        if (
            state not in ("open", "closed")
            or not isinstance(merged, bool)
            or not isinstance(head, dict)
            or not isinstance(base, dict)
            or not self._valid_sha(head.get("sha"))
            or not isinstance(base.get("ref"), str)
        ):
            return self._check(
                "remote_pr",
                STATUS_UNKNOWN,
                "PR 状态、head 或 base 字段无效",
                item_id,
            )

        if merged:
            if (
                state != "closed"
                or not isinstance(pr.get("merged_at"), str)
                or not pr["merged_at"]
                or not self._valid_sha(pr.get("merge_commit_sha"))
            ):
                return self._check(
                    "remote_pr",
                    STATUS_UNKNOWN,
                    "merged PR 缺少有效 merged_at 或 merge_commit_sha",
                    item_id,
                )

        local_status = item["status"]
        evidence = {
            "local_status": local_status,
            "remote_state": state,
            "remote_merged": merged,
            "head_sha": head["sha"],
            "mergeable": pr.get("mergeable"),
            "mergeable_state": pr.get("mergeable_state"),
            "merge_commit_sha": pr.get("merge_commit_sha"),
            "merged_at": pr.get("merged_at"),
        }

        if merged and local_status != "MERGED":
            return self._check(
                "remote_pr",
                STATUS_DRIFT,
                "远端 PR 已合并但本地 WorkItem 未标记 MERGED",
                item_id,
                evidence,
            )

        if (
            state == "closed"
            and not merged
            and local_status != "BLOCKED"
        ):
            return self._check(
                "remote_pr",
                STATUS_DRIFT,
                "远端 PR 已关闭但未合并",
                item_id,
                evidence,
            )

        if local_status == "MERGED" and not merged:
            return self._check(
                "remote_pr",
                STATUS_DRIFT,
                "本地标记 MERGED 但远端未合并",
                item_id,
                evidence,
            )

        if local_status in ACTIVE_STATES and state != "open":
            return self._check(
                "remote_pr",
                STATUS_DRIFT,
                "活动 WorkItem 对应的 PR 不再开放",
                item_id,
                evidence,
            )

        if local_status not in ACTIVE_STATES | TERMINAL_STATES:
            return self._check(
                "remote_pr",
                STATUS_UNKNOWN,
                "本地状态不在审计状态集合中",
                item_id,
                evidence,
            )

        return self._check(
            "remote_pr",
            STATUS_OK,
            "本地 WorkItem 状态与远端 PR 一致",
            item_id,
            evidence,
        )

    def _commit_exists(self, sha: str) -> bool:
        self.get_json(f"commits/{sha}")
        return True

    def _check_runs(self, sha: str) -> list[dict]:
        all_runs = []
        page = 1

        while True:
            query = urllib.parse.urlencode({
                "per_page": PER_PAGE,
                "page": page,
            })
            result = self.get_json(
                f"commits/{sha}/check-runs?{query}"
            )
            body = result["body"]
            headers = result["headers"]

            total = body.get("total_count")
            runs = body.get("check_runs")

            if (
                isinstance(total, bool)
                or not isinstance(total, int)
                or total < 0
                or not isinstance(runs, list)
                or any(not isinstance(run, dict) for run in runs)
            ):
                raise TransportError(
                    "check-runs 响应结构无效"
                )

            all_runs.extend(runs)

            if len(all_runs) > total:
                raise TransportError(
                    "check-runs 数量超过 total_count"
                )

            if len(runs) < PER_PAGE:
                if len(all_runs) != total:
                    raise TransportError(
                        "check-runs 分页数量不完整"
                    )
                break

            link = self._header(headers, "Link")
            if not link:
                raise TransportError(
                    "check-runs 恰好达到分页上限但没有 Link"
                )

            links = [
                part.strip()
                for part in link.split(",")
            ]
            has_next = any(
                re.search(r'rel="?next"?', part)
                for part in links
            )

            if not has_next:
                if len(all_runs) != total:
                    raise TransportError(
                        "check-runs 分页被截断"
                    )
                break

            page += 1
            if page > 10000:
                raise TransportError(
                    "check-runs 分页超过安全上限"
                )

        return all_runs

    def _pr_readiness(
        self,
        item: dict,
        pr_check: dict,
    ) -> dict:
        """检查开放 PR 当前 head 的合并准备状态。"""
        item_id = item["id"]

        def readiness(
            state: str,
            status: str,
            reason: str,
            evidence: dict | None = None,
        ) -> dict:
            details = dict(evidence or {})
            details["readiness"] = state
            return self._check(
                "pr_readiness",
                status,
                f"{state}: {reason}",
                item_id,
                details,
            )

        if pr_check.get("status") != STATUS_OK:
            return readiness(
                "UNKNOWN_EVIDENCE",
                STATUS_UNKNOWN,
                "无法取得可信的 PR 状态",
            )

        pr_evidence = pr_check.get("evidence")
        if not isinstance(pr_evidence, dict):
            return readiness(
                "UNKNOWN_EVIDENCE",
                STATUS_UNKNOWN,
                "PR evidence 缺失或无效",
            )

        if (
            pr_evidence.get("remote_state") == "closed"
            and pr_evidence.get("remote_merged") is True
        ):
            return readiness(
                "MERGED",
                STATUS_OK,
                "PR 已合并，开放 PR 的合并准备检查不再适用",
                pr_evidence,
            )

        if pr_evidence.get("remote_state") != "open":
            return readiness(
                "UNKNOWN_EVIDENCE",
                STATUS_UNKNOWN,
                "PR 不处于开放状态",
            )

        head_sha = pr_evidence.get("head_sha")
        if not self._valid_sha(head_sha):
            return readiness(
                "UNKNOWN_EVIDENCE",
                STATUS_UNKNOWN,
                "当前 PR head.sha 缺失或无效",
            )

        mergeable = pr_evidence.get("mergeable")
        if not isinstance(mergeable, bool):
            return readiness(
                "UNKNOWN_EVIDENCE",
                STATUS_UNKNOWN,
                "GitHub mergeable 字段不是明确的布尔值",
                {"head_sha": head_sha},
            )

        try:
            # 必须查询 PR 当前 head.sha，不能使用 merge SHA。
            runs = self._check_runs(head_sha)
        except (TransportError, KeyError, TypeError) as exc:
            return readiness(
                "UNKNOWN_EVIDENCE",
                STATUS_UNKNOWN,
                f"当前 PR head check-runs 证据不可用: {exc}",
                {"head_sha": head_sha},
            )

        evidence = {
            "head_sha": head_sha,
            "mergeable": mergeable,
            "check_runs": len(runs),
        }

        # 每条记录必须确实属于当前 PR head。
        for run in runs:
            if (
                run.get("head_sha") != head_sha
                or not isinstance(run.get("name"), str)
                or not run.get("name")
                or run.get("status") not in (
                    "queued",
                    "in_progress",
                    "completed",
                )
            ):
                return readiness(
                    "UNKNOWN_EVIDENCE",
                    STATUS_UNKNOWN,
                    "check-runs 存在 SHA 不匹配或字段无效的记录",
                    evidence,
                )

            if run["status"] == "completed":
                conclusion = run.get("conclusion")
                if (
                    not isinstance(conclusion, str)
                    or conclusion not in (
                        "success",
                        "failure",
                        "neutral",
                        "cancelled",
                        "timed_out",
                        "action_required",
                        "stale",
                        "skipped",
                    )
                ):
                    return readiness(
                        "UNKNOWN_EVIDENCE",
                        STATUS_UNKNOWN,
                        "completed check-run 缺少有效 conclusion",
                        evidence,
                    )

        # mergeable=false 且完整分页结果为空，是 STUCK_NO_CI
        # 的唯一判定条件。
        if not runs and mergeable is False:
            return readiness(
                "STUCK_NO_CI",
                STATUS_DRIFT,
                "PR 不可合并且当前 head 没有任何 CI check-runs",
                evidence,
            )

        # mergeable=false 但存在检查记录，不能误判为无 CI。
        if mergeable is False:
            return readiness(
                "MERGE_CONFLICT",
                STATUS_DRIFT,
                "PR 当前不可合并，且已有 check-runs 证据",
                evidence,
            )

        if not runs:
            return readiness(
                "UNKNOWN_EVIDENCE",
                STATUS_UNKNOWN,
                "当前 head 没有 CI check-runs，无法证明 CI 已通过",
                evidence,
            )

        failed = [
            run for run in runs
            if (
                run["status"] == "completed"
                and run["conclusion"] != "success"
            )
        ]

        if failed:
            evidence["failed"] = len(failed)
            return readiness(
                "CI_FAILED",
                STATUS_DRIFT,
                "当前 head 存在非 success 的已完成检查",
                evidence,
            )

        pending = [
            run for run in runs
            if run["status"] != "completed"
        ]

        if pending:
            evidence["pending"] = len(pending)
            return readiness(
                "CI_PENDING",
                STATUS_UNKNOWN,
                "当前 head 仍有未完成的 CI 检查",
                evidence,
            )

        if all(
            run["status"] == "completed"
            and run["conclusion"] == "success"
            for run in runs
        ):
            return readiness(
                "OK",
                STATUS_OK,
                "当前 head 的全部 check-runs 均成功且 PR 可合并",
                evidence,
            )

        return readiness(
            "UNKNOWN_EVIDENCE",
            STATUS_UNKNOWN,
            "无法将当前 head 的 CI 证据归类",
            evidence,
        )

    def _merge_ci(
        self,
        item: dict,
        pr_check: dict,
    ) -> dict:
        item_id = item["id"]
        evidence = pr_check.get("evidence", {})
        merge_sha = evidence.get("merge_commit_sha")
        remote_merged = evidence.get("remote_merged")

        if (
            pr_check["status"] != STATUS_OK
            or not remote_merged
        ):
            return self._check(
                "merge_ci",
                STATUS_UNKNOWN,
                "PR 未取得可信的已合并状态",
                item_id,
            )

        if not self._valid_sha(merge_sha):
            return self._check(
                "merge_ci",
                STATUS_UNKNOWN,
                "merge_commit_sha 缺失或格式无效",
                item_id,
            )

        try:
            self._commit_exists(merge_sha)
            runs = self._check_runs(merge_sha)
        except (TransportError, KeyError, TypeError) as exc:
            return self._check(
                "merge_ci",
                STATUS_UNKNOWN,
                f"commit/check-runs 证据不可用: {exc}",
                item_id,
                {"merge_sha": merge_sha},
            )

        if not runs:
            return self._check(
                "merge_ci",
                STATUS_UNKNOWN,
                "目标 SHA 上没有 CI check-runs 记录",
                item_id,
                {"merge_sha": merge_sha, "check_runs": 0},
            )

        invalid = [
            run for run in runs
            if (
                run.get("head_sha") != merge_sha
                or not isinstance(run.get("name"), str)
                or not run.get("name")
                or run.get("status") not in (
                    "queued",
                    "in_progress",
                    "completed",
                )
            )
        ]
        if invalid:
            return self._check(
                "merge_ci",
                STATUS_UNKNOWN,
                "check-runs 存在 SHA 不匹配或字段无效的记录",
                item_id,
                {"merge_sha": merge_sha},
            )

        pending = [
            run for run in runs
            if run["status"] != "completed"
        ]
        if pending:
            return self._check(
                "merge_ci",
                STATUS_UNKNOWN,
                "目标 SHA 上仍有未完成的 CI 检查",
                item_id,
                {
                    "merge_sha": merge_sha,
                    "pending": len(pending),
                },
            )

        failed = [
            run for run in runs
            if run.get("conclusion") != "success"
        ]
        if failed:
            return self._check(
                "merge_ci",
                STATUS_DRIFT,
                "目标 SHA 上存在非 success 的已完成检查",
                item_id,
                {
                    "merge_sha": merge_sha,
                    "failed": len(failed),
                },
            )

        return self._check(
            "merge_ci",
            STATUS_OK,
            "merge SHA 存在，所有 check-runs 均在该 SHA 上成功",
            item_id,
            {
                "merge_sha": merge_sha,
                "check_runs": len(runs),
                "conclusion": "success",
            },
        )

    def _lease(self, item: dict, state: dict) -> dict:
        item_id = item["id"]
        record = state["leases"].get(item_id)

        if record is None:
            return self._check(
                "lease",
                STATUS_OK,
                "不存在活动租约",
                item_id,
            )

        if not isinstance(record, dict):
            return self._check(
                "lease",
                STATUS_UNKNOWN,
                "租约记录不是对象",
                item_id,
            )

        if record.get("work_item_id") != item_id:
            return self._check(
                "lease",
                STATUS_UNKNOWN,
                "租约 work_item_id 不匹配",
                item_id,
            )

        expires = record.get("expires_at")
        acquired = record.get("acquired_at")
        token = record.get("token")
        paths = record.get("paths")

        if (
            isinstance(expires, bool)
            or not isinstance(expires, int)
            or isinstance(acquired, bool)
            or not isinstance(acquired, int)
            or not isinstance(token, str)
            or not token
            or not isinstance(paths, list)
            or not paths
        ):
            return self._check(
                "lease",
                STATUS_UNKNOWN,
                "租约必要字段缺失或无效",
                item_id,
            )

        if expires <= self.now:
            return self._check(
                "lease",
                STATUS_DRIFT,
                "租约已经过期但仍保留在账本中",
                item_id,
                {
                    "expires_at": expires,
                    "now": self.now,
                },
            )

        holder = record.get("holder")
        if not isinstance(holder, dict):
            return self._check(
                "lease",
                STATUS_UNKNOWN,
                "旧租约缺少 holder 身份字段",
                item_id,
                {"expires_at": expires},
            )

        session_id = holder.get("session_id")
        heartbeat = holder.get("heartbeat_at")

        if (
            not isinstance(session_id, str)
            or not session_id.strip()
            or isinstance(heartbeat, bool)
            or not isinstance(heartbeat, int)
        ):
            return self._check(
                "lease",
                STATUS_UNKNOWN,
                "holder session_id 或 heartbeat_at 缺失",
                item_id,
            )

        age = self.now - heartbeat
        if age < 0:
            return self._check(
                "lease",
                STATUS_UNKNOWN,
                "holder 心跳时间晚于审计时间",
                item_id,
            )

        if age > HEARTBEAT_STALE_SECONDS:
            return self._check(
                "lease",
                STATUS_DRIFT,
                "持有者心跳超过两个续租周期，疑似僵尸租约",
                item_id,
                {
                    "session_id": session_id,
                    "heartbeat_age_seconds": age,
                },
            )

        if heartbeat < acquired or heartbeat > expires:
            return self._check(
                "lease",
                STATUS_UNKNOWN,
                "holder 心跳不在租约有效时间范围内",
                item_id,
            )

        return self._check(
            "lease",
            STATUS_OK,
            "租约未过期且持有者身份与心跳有效",
            item_id,
            {
                "session_id": session_id,
                "expires_at": expires,
                "heartbeat_age_seconds": age,
            },
        )

    @staticmethod
    def _event_time(event: dict) -> int | None:
        value = event.get("at")
        if isinstance(value, bool) or not isinstance(value, int):
            return None
        return value

    def _circuit(self, item: dict, state: dict) -> dict:
        item_id = item["id"]

        # v2 的失败历史是 events.failures 追加式事件流。
        # 这里只读解析事件信封，不调用 Scheduler，也不修改账本。
        v2_events = None
        v2_evidence = None

        if self.state_schema_version == STATE_SCHEMA_V2:
            events_container = state["events"]
            base_evidence = {
                "ledger_schema_version": STATE_SCHEMA_V2,
                "consumed_records": len(
                    events_container["consumed"]
                ),
                "dead_letters": len(
                    events_container["dead_letters"]
                ),
            }

            if "failures" not in events_container:
                return self._check(
                    "circuit_breaker",
                    STATUS_UNKNOWN,
                    "账本 v2 无 failures 字段，无法核验失败历史",
                    item_id,
                    {
                        **base_evidence,
                        "failure_events": 0,
                        "breaker_events": 0,
                        "release_events": 0,
                        "effective_since": None,
                    },
                )

            raw_history = events_container["failures"]
            if not isinstance(raw_history, list):
                return self._check(
                    "circuit_breaker",
                    STATUS_UNKNOWN,
                    "账本 v2 failures 字段不是数组",
                    item_id,
                    {
                        **base_evidence,
                        "failure_events": 0,
                        "breaker_events": 0,
                        "release_events": 0,
                        "effective_since": None,
                        "invalid_event_index": 0,
                    },
                )

            def invalid_history(reason, index, event_id=None):
                evidence = {
                    **base_evidence,
                    "failure_events": 0,
                    "breaker_events": 0,
                    "release_events": 0,
                    "effective_since": None,
                    "invalid_event_index": index,
                }
                if event_id is not None:
                    evidence["event_id"] = event_id
                return self._check(
                    "circuit_breaker",
                    STATUS_UNKNOWN,
                    f"账本 v2 failures 事件无效: {reason}",
                    item_id,
                    evidence,
                )

            def parse_occurred_at(value):
                if not isinstance(value, str) or not value:
                    return None
                try:
                    from datetime import datetime

                    normalized = (
                        value[:-1] + "+00:00"
                        if value.endswith("Z")
                        else value
                    )
                    parsed = datetime.fromisoformat(normalized)
                    if (
                        parsed.tzinfo is None
                        or parsed.utcoffset() is None
                    ):
                        return None
                    return int(parsed.timestamp())
                except (TypeError, ValueError, OverflowError):
                    return None

            parsed_failures = []
            parsed_breakers = []
            parsed_releases = []
            opens_by_id = {}

            for index, record in enumerate(raw_history):
                if not isinstance(record, dict):
                    return invalid_history(
                        "事件记录不是对象",
                        index,
                    )

                event_id = record.get("event_id")
                event_type = record.get("event_type")
                record_item_id = record.get("work_item_id")
                payload = record.get("payload")
                occurred_at = record.get("occurred_at")

                if not isinstance(event_id, str) or not event_id:
                    return invalid_history(
                        "event_id 缺失或无效",
                        index,
                    )
                if not isinstance(event_type, str) or not event_type:
                    return invalid_history(
                        "event_type 缺失或无效",
                        index,
                        event_id,
                    )
                if (
                    isinstance(record.get("schema_version"), bool)
                    or record.get("schema_version") != EVENT_SCHEMA_VERSION
                ):
                    return invalid_history(
                        "schema_version 无效",
                        index,
                        event_id,
                    )
                if not isinstance(record_item_id, str) or not record_item_id:
                    return invalid_history(
                        "work_item_id 缺失或无效",
                        index,
                        event_id,
                    )
                if not isinstance(payload, dict):
                    return invalid_history(
                        "payload 缺失或不是对象",
                        index,
                        event_id,
                    )

                timestamp = parse_occurred_at(occurred_at)
                if timestamp is None:
                    return invalid_history(
                        "occurred_at 不是带时区的有效 ISO8601 时间",
                        index,
                        event_id,
                    )

                if record_item_id != item_id:
                    continue

                if event_type == "RETRY_FAILURE":
                    signature = payload.get("failure_signature")
                    round_number = payload.get("round")
                    if not isinstance(signature, str) or not signature.strip():
                        return invalid_history(
                            "failure_signature 缺失或无效",
                            index,
                            event_id,
                        )
                    if (
                        isinstance(round_number, bool)
                        or not isinstance(round_number, int)
                        or round_number < 1
                    ):
                        return invalid_history(
                            "round 必须是大于等于 1 的整数",
                            index,
                            event_id,
                        )

                    parsed_failures.append({
                        "event_id": event_id,
                        "signature": signature,
                        "round": round_number,
                        "at": timestamp,
                    })

                elif event_type == "CIRCUIT_BREAKER_OPEN":
                    signature = payload.get("failure_signature")
                    trigger_event_id = payload.get("trigger_event_id")
                    cooldown_seconds = payload.get("cooldown_seconds")

                    if not isinstance(signature, str) or not signature.strip():
                        return invalid_history(
                            "OPEN failure_signature 缺失或无效",
                            index,
                            event_id,
                        )
                    if not isinstance(trigger_event_id, str) or not trigger_event_id:
                        return invalid_history(
                            "OPEN trigger_event_id 缺失或无效",
                            index,
                            event_id,
                        )
                    if (
                        isinstance(cooldown_seconds, bool)
                        or not isinstance(cooldown_seconds, int)
                        or cooldown_seconds < 1
                    ):
                        return invalid_history(
                            "OPEN cooldown_seconds 无效",
                            index,
                            event_id,
                        )

                    opened = {
                        "event_id": event_id,
                        "signature": signature,
                        "at": timestamp,
                    }
                    if event_id in opens_by_id:
                        return invalid_history(
                            "OPEN event_id 重复",
                            index,
                            event_id,
                        )
                    opens_by_id[event_id] = opened
                    parsed_breakers.append(opened)

                elif event_type == "CIRCUIT_BREAKER_RELEASED":
                    signature = payload.get("failure_signature")
                    breaker_event_id = payload.get("breaker_event_id")
                    approved_by = payload.get("approved_by")

                    if not isinstance(signature, str) or not signature.strip():
                        return invalid_history(
                            "RELEASED failure_signature 缺失或无效",
                            index,
                            event_id,
                        )
                    if not isinstance(breaker_event_id, str) or not breaker_event_id:
                        return invalid_history(
                            "RELEASED breaker_event_id 缺失或无效",
                            index,
                            event_id,
                        )
                    if not isinstance(approved_by, str) or not approved_by.strip():
                        return invalid_history(
                            "RELEASED approved_by 缺失或无效",
                            index,
                            event_id,
                        )

                    opened = opens_by_id.get(breaker_event_id)
                    if opened is None:
                        return invalid_history(
                            "RELEASED 未关联此前的 OPEN",
                            index,
                            event_id,
                        )
                    if opened["signature"] != signature:
                        return invalid_history(
                            "RELEASED 与 OPEN 的 signature 不一致",
                            index,
                            event_id,
                        )
                    if timestamp < opened["at"]:
                        return invalid_history(
                            "RELEASED 时间早于关联 OPEN",
                            index,
                            event_id,
                        )

                    parsed_releases.append({
                        "event_id": event_id,
                        "breaker_event_id": breaker_event_id,
                        "signature": signature,
                        "at": timestamp,
                    })

            # 每个 signature 只保留最近一次有效 RELEASED 的切点。
            effective_since_by_signature = {}
            for released in parsed_releases:
                signature = released["signature"]
                previous = effective_since_by_signature.get(signature)
                if previous is None or released["at"] > previous:
                    effective_since_by_signature[signature] = released["at"]

            # 切点之前（含切点时刻）的失败与 OPEN 均不再参与当前判定。
            effective_failures = [
                failure
                for failure in parsed_failures
                if (
                    failure["signature"] not in effective_since_by_signature
                    or failure["at"] > effective_since_by_signature[
                        failure["signature"]
                    ]
                )
            ]
            effective_breakers = [
                breaker
                for breaker in parsed_breakers
                if (
                    breaker["signature"] not in effective_since_by_signature
                    or breaker["at"] > effective_since_by_signature[
                        breaker["signature"]
                    ]
                )
            ]

            # 映射为 v1 聚合器已有的内部记录形状。
            v2_events = {}
            for failure in effective_failures:
                v2_events[failure["event_id"]] = {
                    "type": "retry_failure",
                    "work_item_id": item_id,
                    "failure_signature": failure["signature"],
                    "round": failure["round"],
                    "at": failure["at"],
                }
            for breaker in effective_breakers:
                v2_events[breaker["event_id"]] = {
                    "type": "circuit_breaker_open",
                    "work_item_id": item_id,
                    "failure_signature": breaker["signature"],
                    "at": breaker["at"],
                }

            v2_evidence = {
                **base_evidence,
                "failure_events": len(parsed_failures),
                "breaker_events": len(parsed_breakers),
                "release_events": len(parsed_releases),
                "effective_since": None,
            }

        events = (
            v2_events
            if self.state_schema_version == STATE_SCHEMA_V2
            else state["events"]
        )

        failures = []
        breakers = []

        for event_id, event in events.items():
            if not isinstance(event, dict):
                continue
            if event.get("work_item_id") != item_id:
                continue

            event_type = event.get("type")

            if event_type == "retry_failure":
                signature = event.get("failure_signature")
                round_number = event.get("round")
                timestamp = self._event_time(event)

                if (
                    not isinstance(signature, str)
                    or not signature
                    or isinstance(round_number, bool)
                    or not isinstance(round_number, int)
                    or round_number < 1
                    or timestamp is None
                ):
                    return self._check(
                        "circuit_breaker",
                        STATUS_UNKNOWN,
                        "失败事件存在缺失或无效字段",
                        item_id,
                        {"event_id": str(event_id)},
                    )

                failures.append({
                    "signature": signature,
                    "round": round_number,
                    "at": timestamp,
                })

            elif event_type == "circuit_breaker_open":
                signature = event.get("failure_signature")
                timestamp = self._event_time(event)

                if (
                    not isinstance(signature, str)
                    or not signature
                    or timestamp is None
                ):
                    return self._check(
                        "circuit_breaker",
                        STATUS_UNKNOWN,
                        "熔断事件存在缺失或无效字段",
                        item_id,
                        {"event_id": str(event_id)},
                    )

                breakers.append({
                    "signature": signature,
                    "at": timestamp,
                })

        if not failures:
            history_complete = (
                events_container.get("failures_history_complete", True)
                if self.state_schema_version == STATE_SCHEMA_V2
                else False
            )
            if not breakers and history_complete is True:
                return self._check(
                    "circuit_breaker",
                    STATUS_OK,
                    "失败历史已核验且为空",
                    item_id,
                    v2_evidence,
                )
            return self._check(
                "circuit_breaker",
                STATUS_UNKNOWN,
                "没有可核验的持久化失败历史",
                item_id,
            )

        failures.sort(key=lambda event: event["at"])
        breakers.sort(key=lambda event: event["at"])

        latest = failures[-1]
        signature = latest["signature"]

        streak = 0
        for event in reversed(failures):
            if event["signature"] != signature:
                break
            streak += 1

        required = (
            streak >= REPEATED_FINGERPRINT_LIMIT
            or latest["round"] >= MAX_FIX_ROUNDS
        )

        breaker_exists = any(
            event["signature"] == signature
            and event["at"] >= latest["at"]
            for event in breakers
        )

        evidence = {
            "latest_signature": signature,
            "same_signature_streak": streak,
            "latest_round": latest["round"],
            "breaker_present": breaker_exists,
        }
        if v2_evidence is not None:
            effective_since = None
            if signature in effective_since_by_signature:
                effective_since = effective_since_by_signature[signature]
            evidence.update(v2_evidence)
            evidence["effective_since"] = effective_since

        if required and not breaker_exists:
            return self._check(
                "circuit_breaker",
                STATUS_DRIFT,
                "相同签名失败或最大修复轮次已触发，但没有熔断事件",
                item_id,
                evidence,
            )

        if breaker_exists:
            return self._check(
                "circuit_breaker",
                STATUS_OK,
                "已记录对应签名的熔断事件",
                item_id,
                evidence,
            )

        return self._check(
            "circuit_breaker",
            STATUS_OK,
            "持久化失败历史尚未达到熔断阈值",
            item_id,
            evidence,
        )

    def _rebase(
        self,
        item: dict,
        state: dict,
        pr_check: dict,
    ) -> dict:
        item_id = item["id"]
        report = state["reports"].get(item_id)

        if not isinstance(report, dict):
            return self._check(
                "rebase_integrity",
                STATUS_UNKNOWN,
                "没有持久化 rebase 完整性报告",
                item_id,
            )

        required = (
            "schema_version",
            "work_item_id",
            "result",
            "original_base",
            "original_head",
            "new_base",
            "new_head",
            "original_files",
            "new_files",
            "classifications",
        )

        if any(key not in report for key in required):
            return self._check(
                "rebase_integrity",
                STATUS_UNKNOWN,
                "rebase 报告缺少必要字段",
                item_id,
            )

        if (
            report["schema_version"] != 1
            or report["work_item_id"] != item_id
            or report["result"] not in ("PASS", "FAIL")
            or any(
                not self._valid_sha(report[key])
                for key in (
                    "original_base",
                    "original_head",
                    "new_base",
                    "new_head",
                )
            )
            or not isinstance(report["original_files"], list)
            or not isinstance(report["new_files"], list)
            or not isinstance(report["classifications"], list)
        ):
            return self._check(
                "rebase_integrity",
                STATUS_UNKNOWN,
                "rebase 报告 schema 或 SHA 无效",
                item_id,
            )

        head_sha = pr_check.get("evidence", {}).get("head_sha")
        if (
            pr_check["status"] != STATUS_OK
            or not self._valid_sha(head_sha)
        ):
            return self._check(
                "rebase_integrity",
                STATUS_UNKNOWN,
                "无法取得可信的远端 PR head SHA",
                item_id,
            )

        if report["new_head"] != head_sha:
            return self._check(
                "rebase_integrity",
                STATUS_DRIFT,
                "持久化报告的 new_head 与当前 PR head 不一致",
                item_id,
                {
                    "report_new_head": report["new_head"],
                    "remote_head": head_sha,
                },
            )

        original = report["original_files"]
        current = report["new_files"]
        classifications = report["classifications"]

        if (
            any(
                not isinstance(path, str) or not path
                for path in original
            )
            or any(
                not isinstance(path, str) or not path
                for path in current
            )
        ):
            return self._check(
                "rebase_integrity",
                STATUS_UNKNOWN,
                "文件集包含无效路径",
                item_id,
            )

        if (
            len(set(original)) != len(original)
            or len(set(current)) != len(current)
        ):
            return self._check(
                "rebase_integrity",
                STATUS_UNKNOWN,
                "文件集存在重复路径",
                item_id,
            )

        missing = set(original) - set(current)
        classified = set()
        unexpected = []

        for entry in classifications:
            if not isinstance(entry, dict):
                return self._check(
                    "rebase_integrity",
                    STATUS_UNKNOWN,
                    "分类记录不是对象",
                    item_id,
                )

            path = entry.get("path")
            classification = entry.get("classification")
            reason = entry.get("reason")

            if (
                not isinstance(path, str)
                or classification not in (
                    "ALREADY_IN_BASE",
                    "INTENTIONALLY_DROPPED",
                    "UNEXPECTEDLY_MISSING",
                )
                or not isinstance(reason, str)
                or not reason.strip()
            ):
                return self._check(
                    "rebase_integrity",
                    STATUS_UNKNOWN,
                    "文件分类字段无效",
                    item_id,
                )

            if path in classified:
                return self._check(
                    "rebase_integrity",
                    STATUS_UNKNOWN,
                    "同一文件存在重复分类",
                    item_id,
                )

            classified.add(path)

            if classification == "UNEXPECTEDLY_MISSING":
                unexpected.append(path)

        if classified != missing:
            return self._check(
                "rebase_integrity",
                STATUS_UNKNOWN,
                "报告分类集合与原始文件差集不一致",
                item_id,
                {
                    "missing_count": len(missing),
                    "classified_count": len(classified),
                },
            )

        evidence = {
            "original_files": len(original),
            "new_files": len(current),
            "missing_files": len(missing),
            "unexpectedly_missing": unexpected,
            "new_head": head_sha,
        }

        if report["result"] == "FAIL" or unexpected:
            return self._check(
                "rebase_integrity",
                STATUS_DRIFT,
                "rebase 后存在未解决的文件丢失",
                item_id,
                evidence,
            )

        return self._check(
            "rebase_integrity",
            STATUS_OK,
            "rebase 文件集完整，缺失文件均有明确分类",
            item_id,
            evidence,
        )

    def audit(self) -> dict:
        items, state = self.load()
        checks = []

        for item in items:
            if item["repository"] != self.repository:
                continue

            pr_check = self._remote_pr(item)
            checks.append(pr_check)

            checks.append(
                self._pr_readiness(item, pr_check)
            )

            checks.append(
                self._merge_ci(item, pr_check)
            )
            checks.append(
                self._lease(item, state)
            )
            checks.append(
                self._circuit(item, state)
            )
            checks.append(
                self._rebase(item, state, pr_check)
            )

        counts = {
            STATUS_OK.lower(): sum(
                check["status"] == STATUS_OK
                for check in checks
            ),
            STATUS_DRIFT.lower(): sum(
                check["status"] == STATUS_DRIFT
                for check in checks
            ),
            STATUS_UNKNOWN.lower(): sum(
                check["status"] == STATUS_UNKNOWN
                for check in checks
            ),
        }

        if counts["drift"]:
            overall = STATUS_DRIFT
        elif counts["unknown"]:
            overall = STATUS_UNKNOWN
        else:
            overall = STATUS_OK

        return {
            "schema_version": SCHEMA_VERSION,
            "repository": self.repository,
            "overall": overall,
            "observed_at": self.now,
            "summary": {
                "total": len(checks),
                **counts,
            },
            "checks": checks,
        }


def render_human(result: dict) -> str:
    lines = [
        f"MA LOOP STATUS: {result['overall']}",
        f"Repository: {result['repository']}",
        f"Observed at: {result['observed_at']}",
        (
            "Summary: "
            f"total={result['summary']['total']} "
            f"ok={result['summary']['ok']} "
            f"drift={result['summary']['drift']} "
            f"unknown={result['summary']['unknown']}"
        ),
        "",
    ]

    for check in result["checks"]:
        item_id = check.get("work_item_id", "-")
        lines.append(
            f"[{check['status']}] "
            f"{check['id']} "
            f"{item_id}: "
            f"{check['reason']}"
        )

    return "\n".join(lines) + "\n"


def render_json(result: dict) -> str:
    return (
        json.dumps(
            result,
            ensure_ascii=False,
            sort_keys=True,
            indent=2,
        )
        + "\n"
    )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="MA 自循环只读状态与远端对账"
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=Path.cwd(),
        help="MA 仓库根目录",
    )
    parser.add_argument(
        "--repo",
        default=DEFAULT_REPO,
        help="GitHub owner/name",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="输出机器可读 JSON",
    )
    parser.add_argument(
        "--now",
        type=int,
        default=None,
        help="注入 Unix epoch 秒，供确定性审计使用",
    )
    parser.add_argument(
        "--api-base",
        default="https://api.github.com",
        help=argparse.SUPPRESS,
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    if not VALID_REPO.fullmatch(args.repo):
        parser.error("--repo 必须为 owner/name")

    root = args.root.resolve()
    if not root.is_dir():
        print(
            "CONFIG_ERROR: root 不是目录",
            file=sys.stderr,
        )
        return EXIT_CONFIG

    now = int(time.time()) if args.now is None else args.now
    if now < 0:
        print(
            "CONFIG_ERROR: --now 不能为负数",
            file=sys.stderr,
        )
        return EXIT_CONFIG

    token = os.environ.get("GITHUB_TOKEN")
    transport = UrllibTransport(token=token)

    try:
        auditor = Audit(
            root=root,
            repository=args.repo,
            transport=transport,
            now=now,
            api_base=args.api_base,
        )
        result = auditor.audit()
    except AuditConfigError as exc:
        print(
            f"CONFIG_ERROR: {exc}",
            file=sys.stderr,
        )
        return EXIT_CONFIG

    output = (
        render_json(result)
        if args.json
        else render_human(result)
    )
    sys.stdout.write(output)

    if result["overall"] == STATUS_OK:
        return EXIT_OK
    if result["overall"] == STATUS_DRIFT:
        return EXIT_DRIFT
    return EXIT_UNKNOWN


if __name__ == "__main__":
    raise SystemExit(main())
