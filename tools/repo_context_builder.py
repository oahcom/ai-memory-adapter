#!/usr/bin/env python3
"""Build and verify head-bound, read-only Git repository context."""

from __future__ import annotations

import argparse
import hashlib
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath

VERSION = "repo-context-builder-v1"
DEFAULT_MAX_BYTES = 100_000
ABSOLUTE_MAX_BYTES = 200_000
TRUNCATION = "[... TRUNCATED MIDDLE; original lines {start}-{end} omitted ...]"

HEAD_RE = re.compile(
    r"^- head_sha: `([0-9a-f]{40}|[0-9a-f]{64})`$",
    re.MULTILINE,
)
FILE_HEADING_RE = re.compile(
    r"^## ([^\r\n]+?) \((\d+) lines, sha256 ([0-9a-f]{64})\)$",
    re.MULTILINE,
)
ANY_HEADING_RE = re.compile(r"^## [^\r\n]*$", re.MULTILINE)
TRUNCATION_RE = re.compile(
    r"^\[\.\.\. TRUNCATED MIDDLE; original lines \d+-\d+ omitted \.\.\.\]$"
)


class BuilderError(Exception):
    pass


def git(repo: Path, *args: str) -> bytes:
    result = subprocess.run(
        ["git", "-C", str(repo), *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if result.returncode:
        raise BuilderError(
            result.stderr.decode("utf-8", errors="replace").strip()
        )
    return result.stdout


def validate_head(repo: Path, head: str) -> str:
    if not re.fullmatch(r"[0-9a-fA-F]{40}|[0-9a-fA-F]{64}", head):
        raise BuilderError("invalid head SHA")
    actual = git(repo, "rev-parse", f"{head}^{{commit}}").decode().strip()
    if actual.lower() != head.lower():
        raise BuilderError("head SHA does not resolve exactly")
    return actual


def validate_path(value: str) -> str:
    path = PurePosixPath(value)
    if (
        not value
        or path.is_absolute()
        or "\\" in value
        or any(part in ("", ".", "..") for part in value.split("/"))
        or value.startswith("-")
    ):
        raise BuilderError(f"invalid repository path: {value}")
    return value


def read_blob(repo: Path, head: str, path: str) -> bytes:
    return git(repo, "show", f"{head}:{path}")


def decode_blob(data: bytes, path: str) -> str:
    if b"\x00" in data:
        raise BuilderError(f"binary file rejected: {path}")
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise BuilderError(f"non-UTF-8 file rejected: {path}") from exc


def excerpt(
    text: str, path: str, max_bytes: int
) -> tuple[str, list[tuple[int, int]]]:
    """Build the largest symmetric first/last-line excerpt within max_bytes."""
    lines = text.splitlines()
    total = len(lines)

    if total == 0:
        result = "(empty file)"
        if len(result.encode("utf-8")) > max_bytes:
            raise BuilderError(f"mandatory excerpt anchors exceed budget: {path}")
        return result, []

    full = "\n".join(
        f"{number:06d}: {line}"
        for number, line in enumerate(lines, 1)
    )
    if len(full.encode("utf-8")) <= max_bytes:
        return full, [(1, total)]

    # A one-line file has no middle to truncate.
    if total == 1:
        raise BuilderError(f"mandatory excerpt anchors exceed budget: {path}")

    def render_symmetric(first_count: int) -> tuple[str, int, int]:
        tail_start = total - first_count + 1
        rendered = [
            f"{number:06d}: {lines[number - 1]}"
            for number in range(1, first_count + 1)
        ]
        rendered.append(
            TRUNCATION.format(
                start=first_count + 1,
                end=tail_start - 1,
            )
        )
        rendered.extend(
            f"{number:06d}: {lines[number - 1]}"
            for number in range(tail_start, total + 1)
        )
        return "\n".join(rendered), first_count, tail_start

    max_count = (total - 1) // 2
    minimum, _, _ = render_symmetric(1)
    if len(minimum.encode("utf-8")) > max_bytes:
        raise BuilderError(f"mandatory excerpt anchors exceed budget: {path}")

    # The rendered size is monotonic as more lines are retained.
    low, high = 1, max_count
    best, best_first, best_tail = render_symmetric(1)

    while low <= high:
        count = (low + high) // 2
        candidate, first_count, tail_start = render_symmetric(count)
        if len(candidate.encode("utf-8")) <= max_bytes:
            best = candidate
            best_first = first_count
            best_tail = tail_start
            low = count + 1
        else:
            high = count - 1

    return best, [(1, best_first), (best_tail, total)]


def _section(
    path: str, content: str, digest: str, max_section_bytes: int
) -> str:
    line_count = len(content.splitlines())
    heading = (
        f"## {path} ({line_count} lines, sha256 {digest})\n"
    )
    interval_prefix = "<!-- extracted_line_intervals: "
    fence_prefix = " -->\n```text\n"
    suffix = "\n```\n"
    fixed = len(
        (heading + interval_prefix + fence_prefix + suffix).encode("utf-8")
    )

    body_budget = max_section_bytes - fixed
    while body_budget > 0:
        body, intervals = excerpt(content, path, body_budget)
        anchors = ", ".join(f"{start}-{end}" for start, end in intervals)
        section = (
            heading
            + interval_prefix
            + anchors
            + fence_prefix
            + body
            + suffix
        )
        section_size = len(section.encode("utf-8"))
        if section_size <= max_section_bytes:
            return section

        # Reduce only by the measured excess, not by an arbitrary line pair.
        body_budget -= section_size - max_section_bytes

    raise BuilderError(
        f"mandatory path manifest and excerpt anchors exceed max-bytes: {path}"
    )


def render(repo: Path, head: str, paths: list[str], max_bytes: int) -> bytes:
    if not paths:
        raise BuilderError("at least one path is required")
    if len(set(paths)) != len(paths):
        raise BuilderError("duplicate path")
    if max_bytes <= 0 or max_bytes > ABSOLUTE_MAX_BYTES:
        raise BuilderError("max-bytes must be between 1 and 200000")

    actual_head = validate_head(repo, head)
    blobs: list[tuple[str, bytes, str, str]] = []

    for raw_path in paths:
        path = validate_path(raw_path)
        blob = read_blob(repo, actual_head, path)
        content = decode_blob(blob, path)
        digest = hashlib.sha256(blob).hexdigest()
        blobs.append((path, blob, content, digest))

    metadata = [
        "# Repository Context",
        "",
        f"- head_sha: `{actual_head}`",
        f"- generated_by: `{VERSION}`",
        "",
        "## Requested paths",
        "",
    ]
    metadata.extend(f"- `{path}`" for path, _, _, _ in blobs)
    metadata.extend(
        [
            "",
            "## SHA-256 summary",
            "",
            "| Path | Lines | SHA-256 |",
            "|---|---:|---|",
        ]
    )
    for path, _, content, digest in blobs:
        metadata.append(
            f"| `{path}` | {len(content.splitlines())} | `{digest}` |"
        )

    prefix = "\n".join(metadata) + "\n"
    prefix_bytes = len(prefix.encode("utf-8"))
    if prefix_bytes >= max_bytes:
        raise BuilderError("mandatory metadata exceeds max-bytes")

    remaining = max_bytes - prefix_bytes
    sections: list[str] = []

    for index, (path, _, content, digest) in enumerate(blobs):
        sections_left = len(blobs) - index
        section_budget = remaining // sections_left
        section = _section(path, content, digest, section_budget)
        section_size = len(section.encode("utf-8"))
        sections.append(section)
        remaining -= section_size

    encoded = (prefix + "".join(sections)).encode("utf-8")
    if len(encoded) > max_bytes:
        raise BuilderError(
            "mandatory path manifest and excerpt anchors exceed max-bytes"
        )
    return encoded


def _parse_requested_paths(text: str) -> list[str]:
    heading = re.search(r"^## Requested paths\s*$", text, re.MULTILINE)
    if not heading:
        raise BuilderError("artifact requested-path manifest missing")

    next_heading = ANY_HEADING_RE.search(text, heading.end())
    end = next_heading.start() if next_heading else len(text)
    block = text[heading.end():end]

    paths: list[str] = []
    for line in block.splitlines():
        if not line.strip():
            continue
        match = re.fullmatch(r"- `([^`\r\n]+)`", line.strip())
        if not match:
            raise BuilderError("artifact requested-path manifest is malformed")
        path = validate_path(match.group(1))
        if path in paths:
            raise BuilderError(
                f"artifact requested-path manifest has duplicate: {path}"
            )
        paths.append(path)

    if not paths:
        raise BuilderError("artifact requested-path manifest is empty")
    return paths


def parse_artifact(
    data: bytes,
) -> tuple[str, list[str], dict[str, tuple[str, str]]]:
    # Windows editors commonly rewrite LF as CRLF. Normalize the artifact
    # before parsing so the remaining CR cannot invalidate anchored patterns.
    text = decode_blob(data, "artifact").replace("\r\n", "\n").replace("\r", "\n")

    head_match = HEAD_RE.search(text)
    if not head_match:
        raise BuilderError("artifact head_sha missing")
    artifact_head = head_match.group(1)

    requested_paths = _parse_requested_paths(text)
    requested_set = set(requested_paths)
    headings = list(FILE_HEADING_RE.finditer(text))
    sections: dict[str, tuple[str, str]] = {}

    for index, heading in enumerate(headings):
        path = validate_path(heading.group(1))
        heading_digest = heading.group(3)

        if path not in requested_set:
            raise BuilderError(
                f"artifact excerpt path is not in Requested paths: {path}"
            )
        if path in sections:
            raise BuilderError(f"artifact has duplicate excerpt section: {path}")

        section_end = (
            headings[index + 1].start()
            if index + 1 < len(headings)
            else len(text)
        )
        any_heading = ANY_HEADING_RE.search(text, heading.end())
        if any_heading and any_heading.start() < section_end:
            section_end = any_heading.start()

        section_text = text[heading.end():section_end]
        body_match = re.search(
            r"<!-- extracted_line_intervals: [^\r\n]* -->\s*"
            r"```text\n(.*?)\n```\s*$",
            section_text,
            re.DOTALL,
        )
        if not body_match:
            raise BuilderError(f"artifact excerpt block malformed: {path}")

        body = body_match.group(1)
        extracted_lines: list[str] = []
        if body != "(empty file)":
            for line in body.splitlines():
                if TRUNCATION_RE.fullmatch(line):
                    continue
                line_match = re.fullmatch(r"(\d{6}): (.*)", line)
                if not line_match:
                    raise BuilderError(f"invalid line anchor: {path}")
                extracted_lines.append(
                    f"{line_match.group(1)}: {line_match.group(2)}"
                )

        sections[path] = (heading_digest, "\n".join(extracted_lines))

    if list(sections) != requested_paths:
        missing = [path for path in requested_paths if path not in sections]
        extra = [path for path in sections if path not in requested_set]
        if extra:
            raise BuilderError(
                f"artifact excerpt path is not in Requested paths: {extra[0]}"
            )
        if missing:
            raise BuilderError(f"artifact excerpt section missing: {missing[0]}")
        raise BuilderError(
            "artifact excerpt sections do not match Requested paths order"
        )

    return artifact_head, requested_paths, sections


def check(repo: Path, head: str, artifact: Path) -> None:
    data = artifact.read_bytes()
    artifact_head, requested_paths, sections = parse_artifact(data)
    actual_head = validate_head(repo, head)

    if artifact_head != actual_head:
        raise BuilderError(
            f"head mismatch: artifact head {artifact_head} != requested head {actual_head}"
        )

    text = decode_blob(data, "artifact").replace("\r\n", "\n").replace("\r", "\n")

    for path in requested_paths:
        heading_digest, extracted = sections[path]
        blob = read_blob(repo, actual_head, validate_path(path))
        source = decode_blob(blob, path)
        source_lines = source.splitlines()
        actual_digest = hashlib.sha256(blob).hexdigest()

        if heading_digest != actual_digest:
            raise BuilderError(
                f"artifact tampered: excerpt heading SHA-256 mismatch: {path}"
            )

        summary_matches = re.findall(
            rf"^\| `{re.escape(path)}` \| (\d+) \| `([0-9a-f]{{64}})` \|$",
            text,
            re.MULTILINE,
        )
        if len(summary_matches) != 1:
            raise BuilderError(
                f"artifact tampered: SHA-256 summary missing or duplicated: {path}"
            )

        summary_lines, summary_digest = summary_matches[0]
        if (
            int(summary_lines) != len(source_lines)
            or summary_digest != actual_digest
        ):
            raise BuilderError(
                f"artifact tampered: SHA-256 summary mismatch: {path}"
            )

        if source_lines:
            for line in extracted.splitlines():
                number_text, separator, content = line.partition(": ")
                if not separator or not number_text.isdigit():
                    raise BuilderError(
                        f"artifact tampered: invalid line anchor: {path}"
                    )
                number = int(number_text)
                if number < 1 or number > len(source_lines):
                    raise BuilderError(
                        f"artifact tampered: line anchor outside Git blob: {path}:{number}"
                    )
                if source_lines[number - 1] != content:
                    raise BuilderError(
                        f"artifact tampered: excerpt mismatch: {path}:{number}"
                    )
        elif extracted:
            raise BuilderError(
                f"artifact tampered: non-empty excerpt for empty file: {path}"
            )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--repo", required=True)
    parser.add_argument("--head", required=True)
    parser.add_argument("--paths")
    parser.add_argument("--paths-file")
    parser.add_argument("--out")
    parser.add_argument("--max-bytes", type=int, default=DEFAULT_MAX_BYTES)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)

    try:
        repo = Path(args.repo).resolve()
        if args.check:
            if args.paths is not None or args.paths_file is not None:
                raise BuilderError(
                    "--paths and --paths-file are not accepted with --check"
                )
            if not args.out:
                raise BuilderError("--check requires --out")
            check(repo, args.head, Path(args.out))
        else:
            if bool(args.paths) == bool(args.paths_file):
                raise BuilderError(
                    "specify exactly one of --paths or --paths-file"
                )
            if not args.out:
                raise BuilderError("--out is required")
            if args.paths:
                paths = [
                    item.strip()
                    for item in args.paths.split(";")
                    if item.strip()
                ]
            else:
                paths = Path(args.paths_file).read_text(
                    encoding="utf-8"
                ).splitlines()
                paths = [item.strip() for item in paths if item.strip()]

            payload = render(repo, args.head, paths, args.max_bytes)
            Path(args.out).write_bytes(payload)

        print("OK")
        return 0
    except (BuilderError, OSError, ValueError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
