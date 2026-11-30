"""Regression tests for the advisory PR write-path overlap checker."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parents[1] / "scripts"
sys.path.insert(0, str(SCRIPTS_DIR))

from check_write_overlap import (  # noqa: E402
    EXIT_CONFIG,
    EXIT_OK,
    EXIT_WRITE_CONFLICT,
    WriteLockError,
    check_file,
    find_conflicts,
    parse_claim,
)
from workitem_scheduler import normalize_path, paths_overlap  # noqa: E402


BASE_SHA = "0123456789abcdef0123456789abcdef01234567"


def make_item(
    pr_number: int,
    paths: list[str],
    *,
    repo: str = "oahcom/ai-memory-adapter",
    mode: str = "write",
    status: str = "active",
    owner_pr: int | None = None,
) -> dict:
    if owner_pr is None:
        owner_pr = pr_number

    return {
        "id": f"AID-2026-{pr_number:03d}",
        "repository": repo,
        "depends_on": [],
        "paths": list(paths),
        "status": "ACTIVE",
        "pr_number": pr_number,
        "write_lock": {
            "mode": mode,
            "paths": list(paths),
            "owner_pr": owner_pr,
            "base_sha": BASE_SHA,
            "status": status,
        },
    }


def make_document(items: list[dict]) -> dict:
    return {
        "schema_version": 1,
        "items": items,
    }


class PathOverlapTests(unittest.TestCase):
    def test_boundary_is_not_overlap(self) -> None:
        self.assertFalse(paths_overlap("src/a", "src/ab"))

    def test_descendant_is_overlap(self) -> None:
        self.assertTrue(paths_overlap("src/a", "src/a/b.rs"))

    def test_overlap_is_symmetric(self) -> None:
        self.assertTrue(paths_overlap("src/a/b.rs", "src/a"))

    def test_case_variants_overlap(self) -> None:
        self.assertTrue(paths_overlap("src/Foo.py", "src/foo.py"))

    def test_trailing_slash_is_normalized(self) -> None:
        self.assertTrue(
            paths_overlap("docs/architecture/", "docs/architecture")
        )

    def test_unicode_canonical_equivalence(self) -> None:
        self.assertTrue(paths_overlap("src/café.py", "src/cafe\u0301.py"))

    def test_windows_backslash_is_rejected(self) -> None:
        with self.assertRaises(Exception):
            normalize_path("src\\a.py")

    def test_empty_path_is_rejected(self) -> None:
        with self.assertRaises(Exception):
            normalize_path("")

    def test_invalid_path_components_are_rejected(self) -> None:
        for value in (
            "/src/a",
            "../src/a",
            "src/../a",
            "src/./a",
            "src//a",
            "C:/src/a",
            "src/*.py",
            "src/a?.py",
        ):
            with self.subTest(value=value):
                with self.assertRaises(Exception):
                    normalize_path(value)

    def test_non_overlap_vectors(self) -> None:
        cases = (
            ("src/a", "src/ab"),
            ("src/a.py", "src/a_test.py"),
            ("docs/design", "docs/design2"),
            ("src/foo", "src/foobar/file.rs"),
            ("a/b", "a/bc"),
            ("docs/api", "docs/api-v2/index.md"),
            ("src/a", "src/ab/file.rs"),
            ("test/unit", "test/unitary"),
        )
        for left, right in cases:
            with self.subTest(left=left, right=right):
                self.assertFalse(paths_overlap(left, right))

    def test_overlap_vectors(self) -> None:
        cases = (
            ("src/a", "src/a"),
            ("src/a", "src/a/b.rs"),
            ("src/a/b.rs", "src/a"),
            ("docs/architecture", "docs/architecture/design.md"),
            ("README.md", "readme.md"),
            ("src/Foo.py", "src/foo.py"),
            ("docs/api/", "docs/api/index.md"),
            ("src/café.py", "src/cafe\u0301.py"),
        )
        for left, right in cases:
            with self.subTest(left=left, right=right):
                self.assertTrue(paths_overlap(left, right))


class ClaimValidationTests(unittest.TestCase):
    def test_missing_pr_number_is_rejected(self) -> None:
        item = make_item(91, ["src/a"])
        del item["pr_number"]

        with self.assertRaises(WriteLockError):
            parse_claim(item)

    def test_owner_pr_mismatch_is_rejected(self) -> None:
        item = make_item(91, ["src/a"], owner_pr=92)

        with self.assertRaises(WriteLockError):
            parse_claim(item)

    def test_empty_paths_are_rejected(self) -> None:
        item = make_item(91, [])

        with self.assertRaises(WriteLockError):
            parse_claim(item)

    def test_invalid_base_sha_is_rejected(self) -> None:
        item = make_item(91, ["src/a"])
        item["write_lock"]["base_sha"] = "not-a-sha"

        with self.assertRaises(WriteLockError):
            parse_claim(item)

    def test_legacy_item_without_lock_is_skipped(self) -> None:
        item = {
            "id": "AID-2026-001",
            "repository": "oahcom/ai-memory-adapter",
            "depends_on": [],
            "paths": ["src/a"],
            "status": "READY",
        }

        self.assertIsNone(parse_claim(item))


class ConflictDetectionTests(unittest.TestCase):
    def test_same_pr_does_not_conflict_with_itself(self) -> None:
        first = make_item(91, ["src/a"])
        second = make_item(91, ["src/a/b.rs"])

        conflicts = find_conflicts([
            parse_claim(first),
            parse_claim(second),
        ])

        self.assertEqual(conflicts, [])

    def test_different_repositories_do_not_conflict(self) -> None:
        first = make_item(91, ["src/a"], repo="org/repo-a")
        second = make_item(92, ["src/a/b.rs"], repo="org/repo-b")

        conflicts = find_conflicts([
            parse_claim(first),
            parse_claim(second),
        ])

        self.assertEqual(conflicts, [])

    def test_read_only_document_claims_can_run_in_parallel(self) -> None:
        first = make_item(
            91,
            ["docs/architecture"],
            mode="read",
        )
        second = make_item(
            92,
            ["docs/architecture/design.md"],
            mode="read",
        )

        conflicts = find_conflicts([
            parse_claim(first),
            parse_claim(second),
        ])

        self.assertEqual(conflicts, [])

    def test_read_and_write_claims_can_run_in_parallel(self) -> None:
        reader = make_item(
            91,
            ["src/storage"],
            mode="read",
        )
        writer = make_item(
            92,
            ["src/storage/sqlite.rs"],
            mode="write",
        )

        conflicts = find_conflicts([
            parse_claim(reader),
            parse_claim(writer),
        ])

        self.assertEqual(conflicts, [])

    def test_write_path_overlap_is_reported(self) -> None:
        first = make_item(91, ["src/storage"])
        second = make_item(92, ["src/storage/sqlite.rs"])

        conflicts = find_conflicts([
            parse_claim(first),
            parse_claim(second),
        ])

        self.assertEqual(len(conflicts), 1)
        self.assertEqual(conflicts[0][2:], (
            "src/storage",
            "src/storage/sqlite.rs",
        ))

    def test_boundary_sibling_paths_do_not_conflict(self) -> None:
        first = make_item(91, ["src/a"])
        second = make_item(92, ["src/ab"])

        conflicts = find_conflicts([
            parse_claim(first),
            parse_claim(second),
        ])

        self.assertEqual(conflicts, [])

    def test_merged_releases_lock(self) -> None:
        first = make_item(91, ["src/a"], status="merged")
        second = make_item(92, ["src/a/b.rs"])

        self.assertEqual(
            find_conflicts([
                parse_claim(first),
                parse_claim(second),
            ]),
            [],
        )

    def test_closed_releases_lock(self) -> None:
        first = make_item(91, ["src/a"], status="closed")
        second = make_item(92, ["src/a/b.rs"])

        self.assertEqual(
            find_conflicts([
                parse_claim(first),
                parse_claim(second),
            ]),
            [],
        )

    def test_lock_released_releases_lock(self) -> None:
        first = make_item(91, ["src/a"], status="lock_released")
        second = make_item(92, ["src/a/b.rs"])

        self.assertEqual(
            find_conflicts([
                parse_claim(first),
                parse_claim(second),
            ]),
            [],
        )

    def test_nonterminal_unknown_status_is_rejected(self) -> None:
        item = make_item(91, ["src/a"], status="superseded")

        with self.assertRaises(WriteLockError):
            parse_claim(item)


class CliTests(unittest.TestCase):
    def test_empty_legacy_document_is_advisory_pass(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "work-items.json"
            path.write_text(
                json.dumps(make_document([])),
                encoding="utf-8",
            )

            self.assertEqual(check_file(path), EXIT_OK)

    def test_conflicting_document_returns_conflict_code(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "work-items.json"
            path.write_text(
                json.dumps(make_document([
                    make_item(91, ["src/a"]),
                    make_item(92, ["src/a/b.rs"]),
                ])),
                encoding="utf-8",
            )

            self.assertEqual(
                check_file(path),
                EXIT_WRITE_CONFLICT,
            )

    def test_invalid_metadata_returns_config_code(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "work-items.json"
            item = make_item(91, ["src/a"])
            del item["pr_number"]

            path.write_text(
                json.dumps(make_document([item])),
                encoding="utf-8",
            )

            self.assertEqual(check_file(path), EXIT_CONFIG)


if __name__ == "__main__":
    unittest.main()
