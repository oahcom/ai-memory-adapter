from scheduler_common import *

class SchedulerLifecycleMixin(object):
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
