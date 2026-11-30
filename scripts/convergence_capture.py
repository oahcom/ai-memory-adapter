#!/usr/bin/env python3
"""Capture GitHub convergence evidence into eight offline intake snapshots.

This module is the sole GitHub network boundary. Convergence Intake consumes
only completed local snapshot files and never accesses GitHub.

Python 3.12; standard library only.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

from pathlib import Path
from typing import Any, Callable


SCHEMA_VERSION = 1
API_VERSION = "2022-11-28"
DEFAULT_REPO = "oahcom/ai-memory-adapter"
PER_PAGE = 100
MAX_RETRIES = 3
MAX_PAGES = 100
MAX_RESPONSE_BYTES = 32 * 1024 * 1024

EXIT_OK = 0
EXIT_INVALID = 1
EXIT_INCOMPLETE = 2
EXIT_API = 3

API_BASE = "https://api.github.com"
SHA_PATTERN = re.compile(r"^[0-9a-f]{40,64}$")
REPO_PATTERN = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")


class CaptureError(Exception):
    pass


class CaptureIncomplete(CaptureError):
    pass


class CaptureConfigError(CaptureError):
    pass


class CaptureApiError(CaptureError):
    pass


class Response:
    def __init__(
        self,
        status: int,
        headers: dict[str, str],
        body: bytes,
    ):
        self.status = status
        self.headers = {key.lower(): value for key, value in headers.items()}
        self.body = body


Transport = Callable[[str, dict[str, str]], Response]


class HttpTransport:
    """The only component that performs HTTP requests."""

    def __init__(self, token: str, api_base: str = API_BASE):
        self.token = token
        self.api_base = api_base.rstrip("/")

    def __call__(
        self,
        path: str,
        headers: dict[str, str],
    ) -> Response:
        request = urllib.request.Request(
            self.api_base + path,
            headers={
                "Accept": "application/vnd.github+json",
                "Authorization": f"Bearer {self.token}",
                "X-GitHub-Api-Version": API_VERSION,
                "User-Agent": "ai-memory-adapter-convergence-capture/1",
                **headers,
            },
            method="GET",
        )

        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                body = response.read(MAX_RESPONSE_BYTES + 1)
                if len(body) > MAX_RESPONSE_BYTES:
                    raise CaptureApiError("GitHub response exceeds size limit")
                return Response(
                    response.status,
                    dict(response.headers.items()),
                    body,
                )
        except urllib.error.HTTPError as exc:
            body = exc.read(MAX_RESPONSE_BYTES + 1)
            return Response(
                exc.code,
                dict(exc.headers.items()) if exc.headers else {},
                body,
            )
        except urllib.error.URLError as exc:
            raise CaptureApiError(
                f"GitHub transport failed: {exc}"
            ) from exc


class ApiClient:
    def __init__(
        self,
        transport: Transport,
        sleep: Callable[[float], None] = time.sleep,
        now: Callable[[], float] = time.time,
    ):
        self.transport = transport
        self.sleep = sleep
        self.now = now

    def get(self, path: str) -> Any:
        for attempt in range(MAX_RETRIES + 1):
            response = self.transport(path, {})

            if response.status == 200:
                try:
                    return json.loads(response.body)
                except (UnicodeDecodeError, json.JSONDecodeError) as exc:
                    raise CaptureApiError(
                        f"Invalid JSON from GitHub: {path}"
                    ) from exc

            if response.status == 403:
                remaining = response.headers.get("x-ratelimit-remaining")
                reset = response.headers.get("x-ratelimit-reset")

                if remaining == "0" and reset is not None:
                    try:
                        reset_epoch = int(reset)
                    except ValueError as exc:
                        raise CaptureApiError(
                            "Invalid x-ratelimit-reset header"
                        ) from exc

                    if attempt >= MAX_RETRIES:
                        raise CaptureApiError(
                            "Rate-limit retry budget exhausted"
                        )

                    self.sleep(max(0.0, reset_epoch - self.now()) + 1.0)
                    continue

                raise CaptureApiError(
                    f"Unidentified GitHub 403 for {path}; refusing blind retry"
                )

            if response.status in (429, 500, 502, 503, 504):
                if attempt >= MAX_RETRIES:
                    raise CaptureApiError(
                        f"GitHub returned HTTP {response.status}: {path}"
                    )
                retry_after = response.headers.get("retry-after")
                delay = float(retry_after) if retry_after else 2 ** attempt
                self.sleep(max(0.0, delay))
                continue

            raise CaptureApiError(
                f"GitHub returned HTTP {response.status}: {path}"
            )

        raise CaptureApiError("GitHub retry budget exhausted")

    def paginated(
        self,
        path: str,
        object_array_key: str | None = None,
    ) -> list[dict[str, Any]]:
        """Fetch every page from an array or an object-wrapped array endpoint.

        Most GitHub list endpoints return a top-level JSON array. The
        commits/{ref}/check-runs endpoint instead returns an object containing
        total_count and check_runs. Callers must opt into that shape explicitly
        so an unexpected object from an array endpoint remains an API error.
        """

        records: list[dict[str, Any]] = []
        expected_total: int | None = None

        for page in range(1, MAX_PAGES + 1):
            separator = "&" if "?" in path else "?"
            payload = self.get(
                f"{path}{separator}per_page={PER_PAGE}&page={page}"
            )

            if object_array_key is None:
                if not isinstance(payload, list):
                    raise CaptureApiError(
                        f"Expected array from paginated endpoint: {path}"
                    )
                page_records = payload
            else:
                if not isinstance(payload, dict):
                    raise CaptureApiError(
                        f"Expected object from paginated endpoint: {path}"
                    )

                total_count = payload.get("total_count")
                if (
                    not isinstance(total_count, int)
                    or isinstance(total_count, bool)
                    or total_count < 0
                ):
                    raise CaptureApiError(
                        f"Invalid total_count from paginated endpoint: {path}"
                    )

                page_records = payload.get(object_array_key)
                if not isinstance(page_records, list):
                    raise CaptureApiError(
                        f"Expected {object_array_key} array from paginated endpoint: {path}"
                    )

                if expected_total is None:
                    expected_total = total_count
                elif total_count != expected_total:
                    raise CaptureApiError(
                        f"Inconsistent total_count from paginated endpoint: {path}"
                    )

            if not all(isinstance(item, dict) for item in page_records):
                raise CaptureApiError(
                    f"Non-object item from paginated endpoint: {path}"
                )

            records.extend(page_records)

            if object_array_key is None:
                if len(page_records) < PER_PAGE:
                    return records
                continue

            assert expected_total is not None

            if len(records) > expected_total:
                raise CaptureApiError(
                    f"Received more records than total_count from paginated endpoint: {path}"
                )

            if len(records) == expected_total:
                return records

            if not page_records:
                raise CaptureApiError(
                    f"Pagination ended before total_count from paginated endpoint: {path}"
                )

        raise CaptureApiError("Pagination exceeded maximum page count")


def canonical_json(value: Any) -> bytes:
    return (
        json.dumps(
            value,
            ensure_ascii=False,
            sort_keys=True,
            separators=(",", ":"),
        )
        + "\n"
    ).encode("utf-8")


def read_json(path: Path) -> Any:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError as exc:
        raise CaptureIncomplete(
            f"Required authoritative input is missing: {path}"
        ) from exc
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise CaptureConfigError(
            f"Invalid JSON input: {path}"
        ) from exc


def require_object(value: Any, label: str) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise CaptureConfigError(f"{label} must be an object")
    return value


def require_array(
    value: Any,
    key: str,
    label: str,
) -> list[Any]:
    obj = require_object(value, label)
    result = obj.get(key)
    if not isinstance(result, list):
        raise CaptureConfigError(f"{label}.{key} must be an array")
    return result


def safe_repository(repo: str) -> str:
    if not REPO_PATTERN.fullmatch(repo):
        raise CaptureConfigError("Invalid repository identifier")
    return repo


def api_repo(repo: str) -> str:
    return "/repos/" + urllib.parse.quote(repo, safe="/")


def normalize_pull_request(
    repository_id: int,
    pr: dict[str, Any],
) -> dict[str, Any]:
    head = require_object(pr.get("head"), "pull_request.head")
    base = require_object(pr.get("base"), "pull_request.base")

    head_sha = head.get("sha")
    base_sha = base.get("sha")

    if not isinstance(head_sha, str) or not SHA_PATTERN.fullmatch(head_sha):
        raise CaptureConfigError("Invalid pull-request head SHA")
    if not isinstance(base_sha, str) or not SHA_PATTERN.fullmatch(base_sha):
        raise CaptureConfigError("Invalid pull-request base SHA")

    number = pr.get("number")
    state = pr.get("state")
    draft = pr.get("draft")
    merged = pr.get("merged")

    if not isinstance(number, int) or isinstance(number, bool) or number < 1:
        raise CaptureConfigError("Invalid pull-request number")
    if state not in ("open", "closed"):
        raise CaptureConfigError("Invalid pull-request state")
    if not isinstance(draft, bool):
        raise CaptureConfigError("pull_request.draft must be boolean")
    if not isinstance(merged, bool):
        raise CaptureConfigError("pull_request.merged must be boolean")

    return {
        "repository_id": repository_id,
        "number": number,
        "state": state,
        "draft": draft,
        "merged": merged,
        "head_sha": head_sha,
        "base_sha": base_sha,
    }


def normalize_check_runs(
    runs: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    result = []

    for run in runs:
        output = require_object(run.get("output"), "check_run.output")
        annotations_count = output.get("annotations_count")

        if (
            not isinstance(annotations_count, int)
            or isinstance(annotations_count, bool)
            or annotations_count < 0
        ):
            raise CaptureConfigError(
                "Invalid check_run.output.annotations_count"
            )

        run_id = run.get("id")
        name = run.get("name")
        status = run.get("status")
        conclusion = run.get("conclusion")
        head_sha = run.get("head_sha")

        if not isinstance(run_id, int) or isinstance(run_id, bool):
            raise CaptureConfigError("Invalid check-run id")
        if not isinstance(name, str) or not name:
            raise CaptureConfigError("Invalid check-run name")
        if not isinstance(status, str):
            raise CaptureConfigError("Invalid check-run status")
        if conclusion is not None and not isinstance(conclusion, str):
            raise CaptureConfigError("Invalid check-run conclusion")
        if not isinstance(head_sha, str) or not SHA_PATTERN.fullmatch(head_sha):
            raise CaptureConfigError("Invalid check-run head SHA")

        result.append({
            "id": run_id,
            "name": name,
            "status": status,
            "conclusion": conclusion,
            "started_at": run.get("started_at"),
            "completed_at": run.get("completed_at"),
            "details_url": run.get("details_url"),
            "head_sha": head_sha,
            "output": {
                "annotations_count": annotations_count,
                "summary": output.get("summary"),
            },
        })

    return result


def normalize_annotations(
    runs: list[dict[str, Any]],
    fetch_items: Callable[[int], list[dict[str, Any]]],
) -> list[dict[str, Any]]:
    """Preserve every original annotation so Intake can verify exact counts.

    Noise filtering belongs to the evidence interpretation boundary. Removing
    records here would make items.length differ from GitHub's original
    annotations_count and correctly cause Intake to reject the capture as
    incomplete.
    """

    result = []

    for run in runs:
        run_id = run["id"]
        expected = run["output"]["annotations_count"]

        try:
            items = fetch_items(run_id)
            if (
                not isinstance(items, list)
                or len(items) != expected
                or not all(isinstance(item, dict) for item in items)
            ):
                result.append({
                    "check_run_id": run_id,
                    "available": False,
                    "items": [],
                })
                continue

            result.append({
                "check_run_id": run_id,
                "available": True,
                "items": items,
            })

        except (CaptureApiError, CaptureIncomplete):
            result.append({
                "check_run_id": run_id,
                "available": False,
                "items": [],
            })

    return result


def normalize_review_comments(
    comments: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    return [{
        "id": item["id"],
        "body": item.get("body", ""),
        "path": item.get("path", ""),
        "created_at": item.get("created_at"),
        "commit_id": item.get("commit_id"),
    } for item in comments]


def normalize_reviews(
    reviews: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    return [{
        "id": item["id"],
        "state": item.get("state"),
        "submitted_at": item.get("submitted_at"),
        "commit_id": item.get("commit_id"),
        "body": item.get("body", ""),
    } for item in reviews]


def normalize_changed_paths(
    files: list[dict[str, Any]],
) -> list[str]:
    paths = []

    for item in files:
        path = item.get("filename")
        if not isinstance(path, str) or not path:
            raise CaptureConfigError("Changed file has invalid filename")
        paths.append(path)

    return sorted(set(paths))


def validate_findings(source: Any) -> dict[str, Any]:
    findings = require_array(source, "findings", "findings source")

    for finding in findings:
        if not isinstance(finding, dict):
            raise CaptureConfigError("Finding must be an object")
        for field in ("severity", "code", "path"):
            if not isinstance(finding.get(field), str) or not finding[field]:
                raise CaptureConfigError(f"Finding.{field} is required")

    return {"findings": findings}


def validate_transitions(source: Any) -> dict[str, Any]:
    transitions = require_array(source, "transitions", "transitions source")

    for transition in transitions:
        if not isinstance(transition, dict):
            raise CaptureConfigError("Transition must be an object")
        for field in ("from", "to", "round", "at", "head_sha"):
            if field not in transition:
                raise CaptureConfigError(
                    f"Transition.{field} is required"
                )

        if (
            not isinstance(transition["round"], int)
            or isinstance(transition["round"], bool)
        ):
            raise CaptureConfigError("Transition.round must be integer")
        if not isinstance(transition["at"], str):
            raise CaptureConfigError("Transition.at must be string")
        if not isinstance(transition["head_sha"], str):
            raise CaptureConfigError("Transition.head_sha must be string")

    return {"transitions": transitions}


def delivery_key(repository_id: int, delivery_id: str) -> str:
    if (
        not isinstance(delivery_id, str)
        or not delivery_id
        or any(char not in "abcdefghijklmnopqrstuvwxyz"
               "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_.-" for char in delivery_id)
    ):
        raise CaptureConfigError("Invalid delivery ID")

    return f"github:{repository_id}:{delivery_id}"


def capture_fact(
    output: Path,
    repository_id: int,
    delivery_id: str,
) -> None:
    key = delivery_key(repository_id, delivery_id)
    marker = output / ".capture-facts.json"

    existing = {"schema_version": SCHEMA_VERSION, "keys": []}

    if marker.exists():
        existing = require_object(read_json(marker), "capture facts")

    keys = existing.get("keys")
    if not isinstance(keys, list):
        raise CaptureConfigError("Capture fact keys must be an array")

    if key in keys:
        raise CaptureConfigError(f"Duplicate capture fact rejected: {key}")

    keys.append(key)
    keys.sort()
    marker.write_bytes(canonical_json(existing))


def write_snapshot(output: Path, name: str, value: Any) -> None:
    (output / name).write_bytes(canonical_json(value))


def capture_from_api(
    args: argparse.Namespace,
    client: ApiClient,
) -> dict[str, Any]:
    repo = safe_repository(args.repo)
    prefix = api_repo(repo)
    pr_path = f"{prefix}/pulls/{args.pr}"

    pr_raw = require_object(client.get(pr_path), "pull request")
    repository = require_object(client.get(prefix), "repository")
    repository_id = repository.get("id")

    if not isinstance(repository_id, int):
        raise CaptureApiError("Repository response has no numeric id")

    pr = normalize_pull_request(repository_id, pr_raw)
    head_sha = pr["head_sha"]

    # Always query the actual PR head. A conflicted PR need not have a merge
    # commit SHA or a refs/pull/{number}/merge ref.
    check_path = f"{prefix}/commits/{head_sha}/check-runs"
    runs = normalize_check_runs(
        client.paginated(check_path, object_array_key="check_runs")
    )

    annotations = normalize_annotations(
        runs,
        lambda run_id: client.paginated(
            f"{prefix}/check-runs/{run_id}/annotations"
        ),
    )

    comments = client.paginated(f"{pr_path}/comments")
    reviews = client.paginated(f"{pr_path}/reviews")
    files = client.paginated(f"{pr_path}/files")

    return {
        "repository_id": repository_id,
        "pull_request": pr,
        "check_runs": {"check_runs": runs},
        "annotations": {"annotations": annotations},
        "review_comments": {
            "comments": normalize_review_comments(comments)
        },
        "reviews": {"reviews": normalize_reviews(reviews)},
        "changed_paths": {
            "changed_paths": normalize_changed_paths(files)
        },
    }


def capture_from_fixture(args: argparse.Namespace) -> dict[str, Any]:
    root = Path(args.fixture_dir)

    names = {
        "pull_request": "pull-request.json",
        "check_runs": "check-runs.json",
        "annotations": "annotations.json",
        "review_comments": "review-comments.json",
        "reviews": "reviews.json",
        "findings": "findings.json",
        "changed_paths": "changed-paths.json",
        "transitions": "transitions.json",
    }

    values = {key: read_json(root / filename) for key, filename in names.items()}

    pr = require_object(values["pull_request"], "pull-request.json")

    # Validate fixture structures using the same schema boundaries as API
    # capture. Do not silently fill missing keys or arrays.
    require_array(values["check_runs"], "check_runs", "check-runs.json")
    require_array(values["annotations"], "annotations", "annotations.json")
    require_array(
        values["review_comments"], "comments", "review-comments.json"
    )
    require_array(values["reviews"], "reviews", "reviews.json")
    validate_findings(values["findings"])
    require_array(values["changed_paths"], "changed_paths", "changed-paths.json")
    validate_transitions(values["transitions"])

    return {
        "repository_id": pr.get("repository_id"),
        "pull_request": pr,
        "check_runs": values["check_runs"],
        "annotations": values["annotations"],
        "review_comments": values["review_comments"],
        "reviews": values["reviews"],
        "findings": values["findings"],
        "changed_paths": values["changed_paths"],
        "transitions": values["transitions"],
    }


def capture(args: argparse.Namespace) -> None:
    output = Path(args.output_dir)
    output.mkdir(parents=True, exist_ok=True)

    if args.fixture_dir:
        data = capture_from_fixture(args)
    else:
        token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
        if not token:
            raise CaptureConfigError("GITHUB_TOKEN is required")

        client = ApiClient(HttpTransport(token))
        data = capture_from_api(args, client)

        # These files are authoritative inputs, not optional defaults.
        # Absence means the capture cannot prove completeness.
        data["findings"] = validate_findings(read_json(Path(args.findings_file)))
        data["transitions"] = validate_transitions(
            read_json(Path(args.transitions_file))
        )

    repository_id = data["repository_id"]
    if not isinstance(repository_id, int) or isinstance(repository_id, bool):
        raise CaptureConfigError("Invalid repository_id")

    capture_fact(output, repository_id, args.delivery_id)

    pull_request_snapshot = dict(data["pull_request"])
    pull_request_snapshot["repository_id"] = str(repository_id)

    snapshots = {
        "pull-request.json": pull_request_snapshot,
        "check-runs.json": data["check_runs"],
        "annotations.json": data["annotations"],
        "review-comments.json": data["review_comments"],
        "reviews.json": data["reviews"],
        "findings.json": data["findings"],
        "changed-paths.json": data["changed_paths"],
        "transitions.json": data["transitions"],
    }

    for name, value in snapshots.items():
        write_snapshot(output, name, value)

    manifest = {
        "schema_version": SCHEMA_VERSION,
        "repository_id": repository_id,
        "delivery_key": delivery_key(repository_id, args.delivery_id),
        "files": {
            name: hashlib.sha256(canonical_json(value)).hexdigest()
            for name, value in snapshots.items()
        },
    }
    (output / "capture-manifest.json").write_bytes(canonical_json(manifest))


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Capture GitHub convergence snapshots."
    )
    parser.add_argument("--repo", default=DEFAULT_REPO)
    parser.add_argument("--pr", type=int, required=True)
    parser.add_argument("--output-dir", required=True)
    parser.add_argument("--delivery-id", required=True)
    parser.add_argument("--fixture-dir")
    parser.add_argument("--findings-file")
    parser.add_argument("--transitions-file")

    args = parser.parse_args()

    if not args.fixture_dir:
        if not args.findings_file or not args.transitions_file:
            parser.error(
                "Online capture requires --findings-file and --transitions-file"
            )

    return args


def main() -> int:
    try:
        capture(parse_args())
        print("CAPTURE_OK")
        return EXIT_OK
    except CaptureIncomplete as exc:
        print(f"CAPTURE_INCOMPLETE: {exc}", file=sys.stderr)
        return EXIT_INCOMPLETE
    except CaptureConfigError as exc:
        print(f"CAPTURE_INVALID: {exc}", file=sys.stderr)
        return EXIT_INVALID
    except CaptureApiError as exc:
        print(f"CAPTURE_API_ERROR: {exc}", file=sys.stderr)
        return EXIT_API


if __name__ == "__main__":
    raise SystemExit(main())
