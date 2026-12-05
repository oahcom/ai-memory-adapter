import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))

from scheduler_common import *
from scheduler_lifecycle import SchedulerLifecycleMixin

class Scheduler(SchedulerLifecycleMixin):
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
