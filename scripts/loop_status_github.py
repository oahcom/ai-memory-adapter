from loop_status_transport import *

class GitHubChecksMixin(object):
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
