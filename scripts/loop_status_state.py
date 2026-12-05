from loop_status_transport import *

class StateChecksMixin(object):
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
