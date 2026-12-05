import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))

from loop_status_transport import *
from loop_status_github import GitHubChecksMixin
from loop_status_state import StateChecksMixin

class Audit(GitHubChecksMixin, StateChecksMixin):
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
