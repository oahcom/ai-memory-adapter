#!/usr/bin/env python3
"""Conservative, advisory anti-pattern checker using only the Python stdlib."""
from __future__ import annotations

import argparse
import ast
import json
import re
import sys
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Iterable

SCHEMA = "anti-pattern-checker-v5"
SEVERITIES = {"BLOCKER", "MAJOR", "NOTICE"}

RELABEL_TARGET = re.compile(
    r"(?:InProgress|Conflict|Busy|AlreadyExists|NotFound|Mismatch|"
    r"Locked|Retry|Unavailable)",
    re.IGNORECASE,
)
RELABEL_RUST = re.compile(
    r"\.map_err\s*\(\s*\|\s*_\s*\|\s*"
    r"([A-Za-z_]\w*(?:::\s*[A-Za-z_]\w*)*)"
)
EVENT_MUTABLE_FIELDS = (
    "body", "head.sha", "base.sha", "state", "mergeable", "labels",
    "title", "user.login", "closed", "merged",
)
EVENT_PATH_PATTERN = re.compile(r"github\.event\.([A-Za-z0-9_.\[\]]+)")

def _mutable_event_field(path: str) -> str | None:
    for field in EVENT_MUTABLE_FIELDS:
        if path == field or path.endswith("." + field):
            return field
    return None

EVENT_AUTHORITY_PATTERN = re.compile(
    r"\bgh\s+api\b|api\.github\.com|github\.rest\.pulls\.get",
    re.IGNORECASE,
)
RANGE_BOUND_PATTERN = re.compile(r"\b(?:RETRIES|ATTEMPTS)\b", re.IGNORECASE)


@dataclass(frozen=True)
class Finding:
    id: str
    file: str
    line: int
    severity: str
    confidence: str
    message: str


def _relative(path: Path, root: Path) -> str:
    try:
        return path.resolve().relative_to(root.resolve()).as_posix()
    except ValueError:
        return path.as_posix()


def _read(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8")
    except (OSError, UnicodeError):
        return ""


def _excluded_path(path: Path) -> bool:
    excluded = {
        ".git", ".venv", "venv", "target", "tests", "test", "fixtures",
        "fixture", "benches", "__pycache__", "node_modules",
    }
    return (
        bool(set(path.parts) & excluded)
        or bool(re.fullmatch(
            r"(?:tests(?:_.*)?|test_support(?:_.*)?)\.rs",
            path.name,
        ))
    )


def _external_test_files(source: Path) -> set[Path]:
    """Resolve external modules declared under #[cfg(test)]."""
    if not source.exists():
        return set()

    declaration = re.compile(
        r"(?P<attrs>(?:#\s*\[[^\]]*\]\s*)+)"
        r"(?:(?:pub(?:\([^)]*\))?)\s+)?"
        r"mod\s+([A-Za-z_]\w*)\s*;"
    )
    cfg_test = re.compile(
        r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]"
    )
    explicit_path = re.compile(
        r"#\s*\[\s*path\s*=\s*\"([^\"]+)\"\s*\]"
    )

    resolved: set[Path] = set()
    for declaring_file in source.rglob("*.rs"):
        if not declaring_file.is_file() or _excluded_path(declaring_file):
            continue

        original = _read(declaring_file)
        masked = _mask_rust(original)
        comments_stripped = _mask_rust_comments_keep_strings(original)

        if (
            declaring_file.name in {"lib.rs", "main.rs", "mod.rs"}
            or declaring_file.parent == source / "bin"
        ):
            module_directory = declaring_file.parent
        else:
            module_directory = declaring_file.with_suffix("")

        for match in declaration.finditer(masked):
            attrs = match.group("attrs")
            if not cfg_test.search(attrs):
                continue

            original_attrs = comments_stripped[
                match.start("attrs"):match.end("attrs")
            ]
            path_match = explicit_path.search(original_attrs)

            if path_match:
                candidates = [module_directory / path_match.group(1)]
            else:
                module_name = match.group(2)
                candidates = [
                    module_directory / f"{module_name}.rs",
                    module_directory / module_name / "mod.rs",
                ]

            resolved.update(
                candidate.resolve()
                for candidate in candidates
                if candidate.is_file()
            )

    return resolved

def _rust_files(root: Path) -> list[Path]:
    source = root / "src"
    if not source.exists():
        return []
    external_tests = _external_test_files(source)
    return sorted(
        path for path in source.rglob("*.rs")
        if (
            path.is_file()
            and not _excluded_path(path)
            and path.resolve() not in external_tests
        )
    )


def _python_files(root: Path) -> list[Path]:
    return sorted(
        path for path in root.rglob("*.py")
        if path.is_file() and not _excluded_path(path)
    )


def _mask_rust(source: str) -> str:
    """Mask Rust comments and literals, preserving offsets and newlines.

    Nested block comments are handled by
    _mask_rust_comments_keep_strings(). Raw strings require matching
    opening and closing hash counts. Rust lifetimes such as 'a, '_ and
    'static are not character literals.
    """
    comments_masked = _mask_rust_comments_keep_strings(source)
    literal_pattern = re.compile(
        r'r(#*)"(?:[\s\S]*?)"\1|'
        r'"(?:\\.|[^"\\])*"|'
        r"'(?:\\.|[^'\\\n])'",
        re.MULTILINE,
    )

    def replace(match: re.Match[str]) -> str:
        return "".join(
            "\n" if char == "\n" else " "
            for char in match.group(0)
        )

    return literal_pattern.sub(replace, comments_masked)

def _remove_cfg_test_modules(source: str) -> str:
    """Remove #[cfg(test)] module bodies from production-code counting."""
    masked = _mask_rust(source)
    pattern = re.compile(
        r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]\s*"
        r"(?:(?:pub(?:\([^)]*\))?)\s+)?mod\s+[A-Za-z_]\w*\s*\{"
    )
    result = list(source)
    for match in reversed(list(pattern.finditer(masked))):
        open_brace = masked.find("{", match.start(), match.end())
        depth = 0
        close_brace = None
        for index in range(open_brace, len(masked)):
            if masked[index] == "{":
                depth += 1
            elif masked[index] == "}":
                depth -= 1
                if depth == 0:
                    close_brace = index
                    break
        if close_brace is not None:
            for index in range(match.start(), close_brace + 1):
                if result[index] != "\n":
                    result[index] = " "
    return "".join(result)


def _line_number(source: str, offset: int) -> int:
    return source.count("\n", 0, offset) + 1


def _string_literal_references(source: str, identifier: str) -> int:
    """Count exact identifier references inside Rust string literals."""
    literal_pattern = re.compile(
        r'r#*"[\s\S]*?"#*|"(?:\\.|[^"\\])*"',
        re.MULTILINE,
    )
    identifier_pattern = re.compile(rf"\b{re.escape(identifier)}\b")
    return sum(
        len(identifier_pattern.findall(match.group(0)))
        for match in literal_pattern.finditer(source)
    )


def _scan_dead_constants(root: Path) -> list[Finding]:
    files = _rust_files(root)
    original = {path: _read(path) for path in files}
    production = {
        path: _remove_cfg_test_modules(source)
        for path, source in original.items()
    }
    masked = {path: _mask_rust(source) for path, source in production.items()}
    all_code = "\n".join(masked.values())

    declaration = re.compile(
        r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?const[ \t]+"
        r"([A-Z][A-Z0-9_]*)[ \t]*(?::[^=;\n]+)?="
    )

    findings: list[Finding] = []
    for path, source in production.items():
        code = masked[path]
        for match in declaration.finditer(code):
            name = match.group(1)
            code_occurrences = len(
                re.findall(rf"\b{re.escape(name)}\b", all_code)
            )
            code_references = max(0, code_occurrences - 1)
            if code_references:
                continue

            string_references = sum(
                _string_literal_references(text, name)
                for text in production.values()
            )
            if string_references:
                severity = "NOTICE"
                confidence = "low"
                message = (
                    f"Constant {name} has no code reference, but appears in "
                    "a string or macro-format capture; string/macro reference "
                    "requires human review."
                )
            elif name == "REPEATED_FINGERPRINT_LIMIT":
                severity = "MAJOR"
                confidence = "high"
                message = (
                    f"Constant {name} has no production-code reference "
                    "beyond its declaration."
                )
            else:
                severity = "NOTICE"
                confidence = "medium"
                message = (
                    f"Constant {name} has no production-code reference "
                    "beyond its declaration; confirm generated and "
                    "conditional uses manually."
                )

            findings.append(Finding(
                "AP-UNREACHABLE/dead-const",
                _relative(path, root),
                _line_number(original[path], match.start()),
                severity,
                confidence,
                message,
            ))
    return findings


def _scan_dead_enum_variant(root: Path) -> list[Finding]:
    """Report only the known explicit RecordKind filtering exclusion."""
    path = root / "src" / "review_context.rs"
    source = _read(path)
    if not source:
        return []

    enum_match = re.search(
        r"\benum\s+RecordKind\s*\{(?P<body>[^}]*)\}",
        source,
        re.DOTALL,
    )
    if not enum_match:
        return []

    variant_match = re.search(r"\bAntiPattern\b", enum_match.group("body"))
    if not variant_match:
        return []

    predicate = re.search(
        r"\bfn\s+is_allowed_reviewer_finding\b(?P<body>[\s\S]{0,1800})",
        source,
    )
    if not predicate:
        return []

    body = predicate.group("body")
    allows_finding = bool(re.search(r"\bRecordKind\s*::\s*Finding\b", body))
    excludes_antipattern = not bool(
        re.search(r"\bRecordKind\s*::\s*AntiPattern\b", body)
    )
    if not allows_finding or not excludes_antipattern:
        return []

    offset = enum_match.start("body") + variant_match.start()
    return [Finding(
        "AP-UNREACHABLE/dead-enum-variant",
        _relative(path, root),
        _line_number(source, offset),
        "MAJOR",
        "high",
        "RecordKind::AntiPattern is explicitly excluded by "
        "is_allowed_reviewer_finding, which allows RecordKind::Finding.",
    )]


def _call_name(node: ast.AST) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        return node.attr
    return None


def _scan_dead_migration_paths(root: Path) -> list[Finding]:
    findings: list[Finding] = []
    scripts = root / "scripts"
    if not scripts.exists():
        return findings

    for path in sorted(scripts.rglob("*.py")):
        source = _read(path)
        if not source:
            continue
        try:
            tree = ast.parse(source, filename=str(path))
        except SyntaxError:
            continue

        for node in ast.walk(tree):
            if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                continue
            if node.name not in {"load_state", "load_scheduler_state"}:
                continue

            calls = [
                child for child in ast.walk(node)
                if isinstance(child, ast.Call)
            ]
            migration_calls = [
                child for child in calls
                if _call_name(child.func) in {"_migrate_state", "migrate_state"}
            ]
            persistence_calls = [
                child for child in calls
                if _call_name(child.func) in {"atomic_write", "write_state"}
            ]
            if migration_calls and persistence_calls:
                call = migration_calls[0]
                findings.append(Finding(
                    "AP-UNREACHABLE/dead-migration-path",
                    _relative(path, root),
                    getattr(call, "lineno", node.lineno),
                    "MAJOR",
                    "medium",
                    f"{node.name} contains a legacy migration-and-persist "
                    "path requiring human reachability review.",
                ))
    return findings


def _target_name_matches(name: str) -> bool:
    return bool(RELABEL_TARGET.search(name.rsplit("::", 1)[-1].rsplit(".", 1)[-1]))


def _scan_error_relabel(root: Path) -> list[Finding]:
    findings: list[Finding] = []

    for path in _rust_files(root):
        source = _read(path)
        if not source:
            continue
        code = _mask_rust(source)
        for match in RELABEL_RUST.finditer(code):
            target = re.sub(r"\s+", "", match.group(1))
            if not _target_name_matches(target):
                continue
            findings.append(Finding(
                "AP-ERROR-RELABEL/error-relabel",
                _relative(path, root),
                _line_number(source, match.start()),
                "MAJOR",
                "high",
                f"map_err discards the source error and relabels it as "
                f"{target}; verify that this is not an expected/in-band state.",
            ))

    for path in _python_files(root):
        source = _read(path)
        if not source:
            continue
        try:
            tree = ast.parse(source, filename=str(path))
        except SyntaxError:
            continue

        for node in ast.walk(tree):
            if not isinstance(node, ast.Try):
                continue
            for handler in node.handlers:
                for statement in handler.body:
                    if not isinstance(statement, ast.Raise) or statement.exc is None:
                        continue
                    raised = statement.exc
                    if isinstance(raised, ast.Call):
                        target = _call_name(raised.func)
                    else:
                        target = _call_name(raised)
                    if not target or not _target_name_matches(target):
                        continue
                    findings.append(Finding(
                        "AP-ERROR-RELABEL/error-relabel",
                        _relative(path, root),
                        getattr(statement, "lineno", handler.lineno),
                        "MAJOR",
                        "high",
                        f"Exception handler relabels the caught failure as "
                        f"{target}; verify that the original failure meaning is preserved.",
                    ))
    return findings


def _scan_event_payload_authority(root: Path) -> list[Finding]:
    findings: list[Finding] = []
    workflows = root / ".github" / "workflows"
    if not workflows.exists():
        return findings

    for path in sorted(
        item for item in workflows.iterdir()
        if item.is_file() and item.suffix.lower() in {".yml", ".yaml"}
    ):
        source = _read(path)
        if not source or EVENT_AUTHORITY_PATTERN.search(source):
            continue

        for match in EVENT_PATH_PATTERN.finditer(source):
            field = _mutable_event_field(match.group(1))
            if field is None:
                continue

            findings.append(Finding(
                "AP-STALE-SNAPSHOT/event-payload-authority",
                _relative(path, root),
                _line_number(source, match.start()),
                "MAJOR",
                "high",
                f"github.event.{match.group(1)} is a mutable event-payload "
                "field and is used without a same-file authoritative API-read "
                "marker.",
            ))
    return findings


def _loop_contains_continue(loop: ast.For) -> bool:
    pending = list(loop.body)
    while pending:
        node = pending.pop()
        if isinstance(node, ast.Continue):
            return True
        if isinstance(node, (ast.For, ast.AsyncFor, ast.While, ast.FunctionDef,
                             ast.AsyncFunctionDef, ast.Lambda)):
            continue
        pending.extend(ast.iter_child_nodes(node))
    return False


def _target_names(target: ast.AST) -> set[str]:
    if isinstance(target, ast.Name):
        return {target.id}
    if isinstance(target, (ast.Tuple, ast.List)):
        names: set[str] = set()
        for item in target.elts:
            names.update(_target_names(item))
        return names
    return set()


def _body_uses_target(loop: ast.For, names: set[str]) -> bool:
    if not names:
        return False
    pending = list(loop.body)
    while pending:
        node = pending.pop()
        if isinstance(node, (ast.For, ast.AsyncFor, ast.While, ast.FunctionDef,
                             ast.AsyncFunctionDef, ast.Lambda)):
            continue
        if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load):
            if node.id in names:
                return True
        pending.extend(ast.iter_child_nodes(node))
    return False


def _scan_single_iteration_loops(root: Path) -> list[Finding]:
    findings: list[Finding] = []
    scripts = root / "scripts"
    if not scripts.exists():
        return findings

    for path in sorted(scripts.rglob("*.py")):
        source = _read(path)
        if not source:
            continue
        try:
            tree = ast.parse(source, filename=str(path))
        except SyntaxError:
            continue

        for node in ast.walk(tree):
            if not isinstance(node, ast.For):
                continue
            iterator = node.iter
            if not (
                isinstance(iterator, ast.Call)
                and isinstance(iterator.func, ast.Name)
                and iterator.func.id == "range"
            ):
                continue
            if _loop_contains_continue(node):
                continue

            upper = " ".join(
                ast.unparse(argument) for argument in iterator.args
            )
            unused_target = not _body_uses_target(
                node, _target_names(node.target)
            )
            if not (unused_target or RANGE_BOUND_PATTERN.search(upper)):
                continue

            findings.append(Finding(
                "AP-UNREACHABLE/single-iteration-loop",
                _relative(path, root),
                node.lineno,
                "MAJOR",
                "medium",
                "range() loop has no continue and either does not use its "
                "loop target or has a RETRIES/ATTEMPTS bound; review whether "
                "the apparent retry loop can actually retry.",
            ))
    return findings


def _contract_prohibits_hash_unique(root: Path) -> bool:
    document = _read(root / "docs" / "review" / "anti-patterns.md").lower()
    return (
        "must-not-constraint" in document
        or "must not impose a unique constraint" in document
        or "work_item_id, content_hash" in document
    )


_RUST_RAW_STRING_START = re.compile(r'r(#{0,})"')
_RUST_CHAR_LITERAL = re.compile(r"'(?:\\.|[^'\\\n])'")


def _mask_rust_comments_keep_strings(source: str) -> str:
    """Remove Rust comments while retaining strings and source line offsets."""
    result = list(source)
    index = 0
    length = len(source)

    def blank(start: int, end: int) -> None:
        for pos in range(start, end):
            if result[pos] != "\n":
                result[pos] = " "

    while index < length:
        if source.startswith("//", index):
            end = source.find("\n", index)
            if end < 0:
                end = length
            blank(index, end)
            index = end
            continue

        if source.startswith("/*", index):
            start = index
            depth = 1
            index += 2
            while index < length and depth:
                if source.startswith("/*", index):
                    depth += 1
                    index += 2
                elif source.startswith("*/", index):
                    depth -= 1
                    index += 2
                else:
                    index += 1
            blank(start, index)
            continue

        raw_match = _RUST_RAW_STRING_START.match(source, index)
        if raw_match:
            hashes = raw_match.group(1)
            terminator = '"' + hashes
            end = source.find(terminator, raw_match.end())
            index = length if end < 0 else end + len(terminator)
            continue

        if source[index] == '"':
            index += 1
            while index < length:
                if source[index] == "\\":
                    index += 2
                elif source[index] == '"':
                    index += 1
                    break
                else:
                    index += 1
            continue

        if source[index] == "'":
            char_match = _RUST_CHAR_LITERAL.match(source, index)
            if char_match:
                index = char_match.end()
                continue

        index += 1

    return "".join(result)


def _scan_contract_drift(root: Path) -> list[Finding]:
    if not _contract_prohibits_hash_unique(root):
        return []

    findings: list[Finding] = []
    storage = root / "src" / "storage"
    if not storage.exists():
        return findings

    create_table = re.compile(
        r"\bCREATE\s+TABLE\b[\s\S]*?(?=\bCREATE\s+TABLE\b|;\s*(?:\n|$)|$)",
        re.IGNORECASE,
    )
    forbidden = re.compile(
        r"\bUNIQUE\s*\(\s*work_item_id\s*,\s*content_hash\s*\)",
        re.IGNORECASE,
    )

    external_tests = _external_test_files(root / "src")
    for path in sorted(storage.rglob("*.rs")):
        if (
            not path.is_file()
            or _excluded_path(path)
            or path.resolve() in external_tests
        ):
            continue
        source = _read(path)
        if not source:
            continue
        production = _remove_cfg_test_modules(source)
        sql_source = _mask_rust_comments_keep_strings(production)
        for table in create_table.finditer(sql_source):
            for match in forbidden.finditer(table.group(0)):
                offset = table.start() + match.start()
                findings.append(Finding(
                    "AP-CONTRACT-DRIFT/must-not-constraint",
                    _relative(path, root),
                    _line_number(source, offset),
                    "BLOCKER",
                    "high",
                    "DDL imposes UNIQUE(work_item_id, content_hash), "
                    "contrary to the repository review contract.",
                ))
    return findings


def _deduplicate(findings: Iterable[Finding]) -> list[Finding]:
    unique: dict[tuple[str, str, int, str], Finding] = {}
    for finding in findings:
        key = (finding.id, finding.file, finding.line, finding.message)
        unique[key] = finding
    return sorted(
        unique.values(),
        key=lambda item: (item.file, item.line, item.id, item.message),
    )


def scan(root: Path) -> list[Finding]:
    findings: list[Finding] = []
    findings.extend(_scan_dead_constants(root))
    findings.extend(_scan_dead_enum_variant(root))
    findings.extend(_scan_dead_migration_paths(root))
    findings.extend(_scan_error_relabel(root))
    findings.extend(_scan_event_payload_authority(root))
    findings.extend(_scan_single_iteration_loops(root))
    findings.extend(_scan_contract_drift(root))
    return _deduplicate(findings)


def _summary(findings: list[Finding]) -> dict[str, int]:
    result = {severity: 0 for severity in ("BLOCKER", "MAJOR", "NOTICE")}
    for finding in findings:
        result[finding.severity] += 1
    return result


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=".", help="repository root")
    parser.add_argument("--json", action="store_true", help="emit JSON")
    parser.add_argument("--strict", action="store_true",
                        help="exit 1 when findings exist")
    args = parser.parse_args(argv)

    root = Path(args.root).resolve()
    findings = scan(root)

    if args.json:
        payload = {
            "schema": SCHEMA,
            "root": str(root),
            "total_findings": len(findings),
            "truncated": False,
            "summary": _summary(findings),
            "findings": [asdict(item) for item in findings],
        }
        print(json.dumps(payload, ensure_ascii=False, indent=2))
    else:
        for item in findings:
            print(
                f"{item.id} {item.file}:{item.line} "
                f"[{item.severity}/{item.confidence}] {item.message}"
            )
        print(f"Total findings: {len(findings)}")

    return 1 if args.strict and findings else 0


if __name__ == "__main__":
    sys.exit(main())
