from __future__ import annotations

import contextlib
import importlib.util
import io
import subprocess
import tempfile
import unittest
from pathlib import Path

# Works both as `python tools/test_repo_context_builder.py` and
# `python -m unittest tools.test_repo_context_builder`, without __init__.py.
_MODULE_PATH = Path(__file__).resolve().with_name("repo_context_builder.py")
_SPEC = importlib.util.spec_from_file_location(
    "repo_context_builder", _MODULE_PATH
)
if _SPEC is None or _SPEC.loader is None:
    raise ImportError(f"cannot load repo_context_builder from {_MODULE_PATH}")
repo_context_builder = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(repo_context_builder)


class RepoContextBuilderTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp_dir = tempfile.TemporaryDirectory()
        self.repo = Path(self.temp_dir.name) / "repo"
        self.repo.mkdir()
        self.out_dir = Path(self.temp_dir.name) / "out"
        self.out_dir.mkdir()

        self._git("init")
        self._git("config", "user.name", "Repo Context Tests")
        self._git("config", "user.email", "repo-context-tests@example.invalid")

        self.source = self.repo / "src" / "sample.rs"
        self.source.parent.mkdir()
        self.source.write_text(
            "\n".join(
                f"line {number:03d} " + ("x" * 80)
                for number in range(1, 81)
            ) + "\n",
            encoding="utf-8",
        )
        self._git("add", ".")
        self._git("commit", "-m", "initial")
        self.head = self._git("rev-parse", "HEAD").strip()
        self.artifact = self.out_dir / "context.md"

    def tearDown(self) -> None:
        self.temp_dir.cleanup()

    def _git(self, *args: str) -> str:
        result = subprocess.run(
            ["git", "-C", str(self.repo), *args],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
            text=True,
        )
        if result.returncode:
            self.fail(f"git {' '.join(args)} failed: {result.stderr}")
        return result.stdout

    def _run(self, *args: str) -> tuple[int, str, str]:
        stdout = io.StringIO()
        stderr = io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = repo_context_builder.main(list(args))
        return code, stdout.getvalue(), stderr.getvalue()

    def _generate(
        self,
        *,
        paths: str = "src/sample.rs",
        max_bytes: int | None = None,
    ) -> tuple[int, str, str]:
        args = [
            "--repo", str(self.repo),
            "--head", self.head,
            "--paths", paths,
            "--out", str(self.artifact),
        ]
        if max_bytes is not None:
            args.extend(["--max-bytes", str(max_bytes)])
        return self._run(*args)

    def _check(self, head: str | None = None) -> tuple[int, str, str]:
        return self._run(
            "--repo", str(self.repo),
            "--head", head or self.head,
            "--out", str(self.artifact),
            "--check",
        )

    def test_normal_generation_and_check(self) -> None:
        code, stdout, stderr = self._generate()
        self.assertEqual(code, 0, stderr)
        self.assertIn("OK", stdout)
        self.assertTrue(self.artifact.exists())

        code, stdout, stderr = self._check()
        self.assertEqual(code, 0, stderr)
        self.assertIn("OK", stdout)

    def test_missing_file_reports_path_and_exit_two(self) -> None:
        code, _, stderr = self._generate(paths="src/does-not-exist.rs")
        self.assertEqual(code, 2)
        self.assertIn("src/does-not-exist.rs", stderr)

    def test_binary_file_is_rejected(self) -> None:
        binary_path = self.repo / "src" / "binary.dat"
        binary_path.write_bytes(b"\x00\x01\x02binary")
        self._git("add", ".")
        self._git("commit", "-m", "add binary")
        self.head = self._git("rev-parse", "HEAD").strip()

        code, _, stderr = self._generate(paths="src/binary.dat")
        self.assertEqual(code, 2)
        self.assertIn("binary file rejected: src/binary.dat", stderr)

    def test_small_budget_truncates_but_keeps_manifest_and_summary(self) -> None:
        code, _, stderr = self._generate(max_bytes=3_000)
        self.assertEqual(code, 0, stderr)

        artifact_text = self.artifact.read_text(encoding="utf-8")
        self.assertIn("## Requested paths", artifact_text)
        self.assertIn("- `src/sample.rs`", artifact_text)
        self.assertIn("## SHA-256 summary", artifact_text)
        self.assertIn("| `src/sample.rs` | 80 | `", artifact_text)
        self.assertIn("[... TRUNCATED MIDDLE;", artifact_text)

        code, _, stderr = self._check()
        self.assertEqual(code, 0, stderr)

    def test_intermediate_budget_truncates_and_checks(self) -> None:
        # The fixture's complete numbered excerpt is about 7.7 KB.
        # 6 KB leaves room for metadata but requires a truncated excerpt.
        code, _, stderr = self._generate(max_bytes=6_000)
        self.assertEqual(code, 0, stderr)

        artifact_text = self.artifact.read_text(encoding="utf-8")
        self.assertIn("[... TRUNCATED MIDDLE;", artifact_text)

        code, _, stderr = self._check()
        self.assertEqual(code, 0, stderr)

    def test_budget_below_mandatory_minimum_fails(self) -> None:
        code, _, stderr = self._generate(max_bytes=100)
        self.assertEqual(code, 2)
        self.assertTrue(
            "mandatory metadata exceeds max-bytes" in stderr
            or "mandatory path manifest and excerpt anchors exceed max-bytes" in stderr,
            stderr,
        )

    def test_check_detects_tampered_excerpt_after_crlf_rewrite(self) -> None:
        code, _, stderr = self._generate()
        self.assertEqual(code, 0, stderr)

        text = self.artifact.read_text(encoding="utf-8")
        self.assertIn("line 001", text)
        tampered = text.replace("line 001", "LINE 001", 1)
        # Explicitly simulate a Windows editor on every platform.
        self.artifact.write_bytes(tampered.replace("\n", "\r\n").encode("utf-8"))

        code, _, stderr = self._check()
        self.assertEqual(code, 2)
        self.assertIn("artifact tampered", stderr)
        self.assertIn("excerpt mismatch", stderr)
        self.assertNotIn("artifact head_sha missing", stderr)
        self.assertNotIn("head mismatch", stderr)

    def test_check_reports_missing_head_distinctly(self) -> None:
        code, _, stderr = self._generate()
        self.assertEqual(code, 0, stderr)

        text = self.artifact.read_text(encoding="utf-8")
        text = "\n".join(
            line for line in text.splitlines()
            if not line.startswith("- head_sha:")
        ) + "\n"
        self.artifact.write_text(text, encoding="utf-8")

        code, _, stderr = self._check()
        self.assertEqual(code, 2)
        self.assertIn("artifact head_sha missing", stderr)
        self.assertNotIn("head mismatch", stderr)
        self.assertNotIn("artifact tampered", stderr)

    def test_check_distinguishes_head_mismatch(self) -> None:
        code, _, stderr = self._generate()
        self.assertEqual(code, 0, stderr)

        self.source.write_text(
            self.source.read_text(encoding="utf-8") + "new committed line\n",
            encoding="utf-8",
        )
        self._git("add", ".")
        self._git("commit", "-m", "advance head")
        new_head = self._git("rev-parse", "HEAD").strip()

        code, _, stderr = self._check(new_head)
        self.assertEqual(code, 2)
        self.assertIn("head mismatch", stderr)
        self.assertNotIn("artifact tampered", stderr)

    def test_requested_paths_and_summary_headings_are_not_excerpt_paths(self) -> None:
        code, _, stderr = self._generate()
        self.assertEqual(code, 0, stderr)

        artifact_text = self.artifact.read_text(encoding="utf-8")
        self.assertLess(
            artifact_text.index("## Requested paths"),
            artifact_text.index("## SHA-256 summary"),
        )
        self.assertLess(
            artifact_text.index("## SHA-256 summary"),
            artifact_text.index("## src/sample.rs"),
        )

        code, _, stderr = self._check()
        self.assertEqual(code, 0, stderr)
        self.assertNotIn("Filename too long", stderr)

    def test_invalid_head_is_rejected(self) -> None:
        code, _, stderr = self._run(
            "--repo", str(self.repo),
            "--head", "not-a-git-sha",
            "--paths", "src/sample.rs",
            "--out", str(self.artifact),
        )
        self.assertEqual(code, 2)
        self.assertIn("invalid head SHA", stderr)

    def test_paths_and_paths_file_are_mutually_exclusive(self) -> None:
        paths_file = self.out_dir / "paths.txt"
        paths_file.write_text("src/sample.rs\n", encoding="utf-8")

        code, _, stderr = self._run(
            "--repo", str(self.repo),
            "--head", self.head,
            "--paths", "src/sample.rs",
            "--paths-file", str(paths_file),
            "--out", str(self.artifact),
        )
        self.assertEqual(code, 2)
        self.assertIn(
            "specify exactly one of --paths or --paths-file",
            stderr,
        )


if __name__ == "__main__":
    unittest.main()
