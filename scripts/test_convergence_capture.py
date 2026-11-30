#!/usr/bin/env python3
"""Regression and end-to-end tests for Convergence Capture v1."""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "scripts"
FIXTURE = SCRIPTS / "fixtures" / "convergence-capture"
sys.path.insert(0, str(SCRIPTS))

import convergence_capture as capture_module  # noqa: E402
from convergence_capture import (  # noqa: E402
    ApiClient,
    EXIT_INCOMPLETE,
    Response,
    capture,
    capture_from_fixture,
)

SNAPSHOT_FILES = (
    "pull-request.json",
    "check-runs.json",
    "annotations.json",
    "review-comments.json",
    "reviews.json",
    "findings.json",
    "changed-paths.json",
    "transitions.json",
)

HEAD_SHA = "858de4c1ac57f5e0066fe7e84efac4ba11a28576"
CHECK_RUN_ID = 142073933224
SINCE = "2026-11-30T18:00:00Z"
UNTIL = "2026-12-01T00:00:00Z"


def read_json(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


def write_json(path: Path, value) -> None:
    path.write_text(
        json.dumps(value, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )


def capture_args(fixture_dir: Path, output_dir: Path, delivery_id: str):
    return SimpleNamespace(
        pr=78,
        output_dir=str(output_dir),
        delivery_id=delivery_id,
        fixture_dir=str(fixture_dir),
        findings_file=None,
        transitions_file=None,
    )


def run_intake(snapshot_dir: Path, output_file: Path) -> int:
    result = subprocess.run(
        [
            "cargo",
            "run",
            "--quiet",
            "--bin",
            "convergence-intake",
            "--",
            "--snapshot-dir",
            str(snapshot_dir),
            "--since",
            SINCE,
            "--until",
            UNTIL,
            "--output",
            str(output_file),
        ],
        cwd=ROOT,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        check=False,
    )
    print(result.stdout, end="")
    return result.returncode


def run_gate(input_file: Path) -> int:
    result = subprocess.run(
        [
            "cargo",
            "run",
            "--quiet",
            "--bin",
            "convergence-gate",
            "--",
            str(input_file),
        ],
        cwd=ROOT,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        check=False,
    )
    print(result.stdout, end="")
    return result.returncode


class ConvergenceCaptureTests(unittest.TestCase):
    def test_paginated_check_runs_object_wrapper_collects_every_page(self):
        original_per_page = capture_module.PER_PAGE
        capture_module.PER_PAGE = 1
        requested_pages = []

        def fixture_transport(path, _headers):
            query = parse_qs(urlsplit(path).query)
            page = int(query["page"][0])
            requested_pages.append(page)

            payload = {
                "total_count": 2,
                "check_runs": [
                    {"id": page}
                ] if page <= 2 else [],
            }
            return Response(
                200,
                {"content-type": "application/json"},
                json.dumps(payload).encode("utf-8"),
            )

        try:
            client = ApiClient(fixture_transport)
            records = client.paginated(
                "/repos/oahcom/ai-memory-adapter/commits/example/check-runs",
                object_array_key="check_runs",
            )
        finally:
            capture_module.PER_PAGE = original_per_page

        self.assertEqual([item["id"] for item in records], [1, 2])
        self.assertEqual(requested_pages, [1, 2])

    def test_recorded_pr78_fixture_preserves_original_annotation_evidence(self):
        pr = read_json(FIXTURE / "pull-request.json")
        runs = read_json(FIXTURE / "check-runs.json")["check_runs"]
        records = read_json(FIXTURE / "annotations.json")["annotations"]

        self.assertEqual(pr["number"], 78)
        self.assertEqual(pr["head_sha"], HEAD_SHA)
        self.assertTrue(pr["merged"])

        self.assertEqual(len(runs), 1)
        self.assertEqual(runs[0]["id"], CHECK_RUN_ID)
        self.assertEqual(runs[0]["name"], "test")
        self.assertEqual(runs[0]["head_sha"], HEAD_SHA)
        self.assertEqual(runs[0]["conclusion"], "success")
        self.assertEqual(runs[0]["output"]["annotations_count"], 5)

        self.assertEqual(len(records), 1)
        self.assertEqual(records[0]["check_run_id"], CHECK_RUN_ID)
        self.assertIs(records[0]["available"], True)
        self.assertEqual(len(records[0]["items"]), 5)
        self.assertTrue(
            all(item["annotation_level"] == "warning"
                for item in records[0]["items"])
        )
        self.assertTrue(all(item["title"] == "" for item in records[0]["items"]))

        # Preserve the supplied REST payload exactly. In particular, do not
        # rewrite annotations_count or discard warning annotations.
        self.assertEqual(
            len(records[0]["items"]),
            runs[0]["output"]["annotations_count"],
        )
        self.assertEqual(
            read_json(FIXTURE / "review-comments.json")["comments"],
            [],
        )
        self.assertEqual(read_json(FIXTURE / "reviews.json")["reviews"], [])

    def test_conflict_pr_capture_uses_head_sha_and_does_not_require_merge_ref(self):
        with tempfile.TemporaryDirectory(prefix="capture-conflict-") as tmp:
            tmp_path = Path(tmp)
            fixture_copy = tmp_path / "fixture"
            output_dir = tmp_path / "output"
            shutil.copytree(FIXTURE, fixture_copy)

            pr_path = fixture_copy / "pull-request.json"
            pr = read_json(pr_path)
            pr["mergeable"] = False
            pr["merge_commit_sha"] = None
            write_json(pr_path, pr)

            # This calls the actual fixture capture path and then the exporter
            # output path. It does not merely assert against a local dict.
            capture(capture_args(fixture_copy, output_dir, "conflict-regression-1"))

            emitted_pr = read_json(output_dir / "pull-request.json")
            emitted_runs = read_json(output_dir / "check-runs.json")["check_runs"]

            self.assertEqual(emitted_pr["head_sha"], HEAD_SHA)
            self.assertFalse(emitted_pr["mergeable"])
            self.assertIsNone(emitted_pr["merge_commit_sha"])
            self.assertTrue(emitted_runs)
            self.assertTrue(all(run["head_sha"] == HEAD_SHA for run in emitted_runs))
            self.assertEqual(
                [run["name"] for run in emitted_runs if run["head_sha"] == HEAD_SHA],
                ["test"],
            )
            self.assertFalse((output_dir / "merge-ref.json").exists())

            for filename in SNAPSHOT_FILES:
                self.assertTrue(
                    (output_dir / filename).is_file(),
                    f"capture did not emit {filename}",
                )

    def test_capture_fixture_emits_eight_snapshots(self):
        with tempfile.TemporaryDirectory(prefix="capture-eight-") as tmp:
            output_dir = Path(tmp) / "capture"
            capture(capture_args(FIXTURE, output_dir, "pr78-eight-files"))

            for filename in SNAPSHOT_FILES:
                self.assertTrue((output_dir / filename).is_file(), filename)

            emitted_runs = read_json(output_dir / "check-runs.json")["check_runs"]
            emitted_annotations = read_json(output_dir / "annotations.json")["annotations"]
            self.assertEqual(emitted_runs[0]["output"]["annotations_count"], 5)
            self.assertEqual(len(emitted_annotations[0]["items"]), 5)

    def test_recorded_pr78_intake_and_gate_fail_closed_without_journal(self):
        # PR #78's supplied evidence records one successful CI run, no reviews,
        # no review comments, and a direct merge. It contains no authoritative
        # transition journal. Do not synthesize SPEC_FROZEN, IMPLEMENTING,
        # INDEPENDENT_REVIEW, or MERGE_GATED events from current PR metadata.
        with tempfile.TemporaryDirectory(prefix="capture-e2e-") as tmp:
            tmp_path = Path(tmp)
            output_dir = tmp_path / "capture"
            gate_input = tmp_path / "gate-input.json"

            capture(capture_args(FIXTURE, output_dir, "pr78-e2e"))
            self.assertEqual(run_intake(output_dir, gate_input), EXIT_INCOMPLETE)
            self.assertEqual(run_gate(gate_input), EXIT_INCOMPLETE)

            self.assertEqual(
                read_json(gate_input),
                {"schema_version": 1, "events": []},
            )

    def test_annotation_count_mismatch_makes_intake_and_gate_incomplete(self):
        with tempfile.TemporaryDirectory(prefix="capture-mismatch-") as tmp:
            tmp_path = Path(tmp)
            fixture_copy = tmp_path / "fixture"
            output_dir = tmp_path / "capture"
            gate_input = tmp_path / "gate-input.json"
            shutil.copytree(FIXTURE, fixture_copy)

            annotations_path = fixture_copy / "annotations.json"
            annotations = read_json(annotations_path)
            annotations["annotations"][0]["items"].pop()
            write_json(annotations_path, annotations)

            capture(capture_args(fixture_copy, output_dir, "pr78-count-mismatch"))

            emitted_runs = read_json(output_dir / "check-runs.json")["check_runs"]
            emitted_records = read_json(output_dir / "annotations.json")["annotations"]
            self.assertEqual(emitted_runs[0]["output"]["annotations_count"], 5)
            self.assertEqual(len(emitted_records[0]["items"]), 4)

            self.assertEqual(run_intake(output_dir, gate_input), EXIT_INCOMPLETE)
            self.assertEqual(run_gate(gate_input), EXIT_INCOMPLETE)
            self.assertEqual(
                read_json(gate_input),
                {"schema_version": 1, "events": []},
            )


if __name__ == "__main__":
    unittest.main(verbosity=2)
