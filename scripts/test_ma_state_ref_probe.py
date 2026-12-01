#!/usr/bin/env python3
"""Exercise Git remote-ref compare-and-swap semantics using a local bare repo.

No network access, third-party packages, sleeps, or changes to the current
repository's HEAD are required. Windows and Linux are supported.
"""

from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


REF = "refs/heads/ma-state-cas-test"


def run_git(
    cwd: Path,
    *args: str,
    check: bool = True,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)
    result = subprocess.run(
        ["git", *args],
        cwd=cwd,
        text=True,
        encoding="utf-8",
        errors="replace",
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
        env=merged_env,
    )
    if check and result.returncode != 0:
        raise AssertionError(
            "git %s failed (%s): %s"
            % (" ".join(args), result.returncode, result.stderr.strip())
        )
    return result


class GitRefCASTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="ma-ref-cas-")
        self.root = Path(self.temp.name)
        self.bare = self.root / "remote.git"
        self.work = self.root / "work"

        run_git(self.root, "init", "--bare", str(self.bare))
        self.work.mkdir()
        run_git(self.work, "init")
        run_git(self.work, "config", "user.name", "MA CAS Test")
        run_git(self.work, "config", "user.email", "ma-cas@example.invalid")
        (self.work / "seed.txt").write_text("seed\n", encoding="utf-8")
        run_git(self.work, "add", "seed.txt")
        run_git(self.work, "commit", "-m", "seed")
        run_git(self.work, "remote", "add", "origin", str(self.bare))
        self.parent = run_git(
            self.work, "rev-parse", "HEAD"
        ).stdout.strip()

    def tearDown(self) -> None:
        self.temp.cleanup()

    def make_commit(self, parent: str, message: str) -> str:
        tree = run_git(self.work, "rev-parse", f"{parent}^{{tree}}").stdout.strip()
        env = {
            "GIT_AUTHOR_NAME": "MA CAS Test",
            "GIT_AUTHOR_EMAIL": "ma-cas@example.invalid",
            "GIT_COMMITTER_NAME": "MA CAS Test",
            "GIT_COMMITTER_EMAIL": "ma-cas@example.invalid",
        }
        return run_git(
            self.work,
            "commit-tree",
            tree,
            "-p",
            parent,
            "-m",
            message,
            env=env,
        ).stdout.strip()

    def push_with_lease(
        self,
        commit: str,
        expected: str,
    ) -> subprocess.CompletedProcess[str]:
        lease = f"--force-with-lease={REF}:{expected}"
        return run_git(
            self.work,
            "push",
            "--porcelain",
            lease,
            "origin",
            f"{commit}:{REF}",
            check=False,
        )

    def remote_sha(self) -> str | None:
        result = run_git(
            self.work,
            "ls-remote",
            "--heads",
            "origin",
            REF,
        )
        if not result.stdout.strip():
            return None
        return result.stdout.split()[0]

    def test_two_concurrent_creators_exactly_one_wins(self) -> None:
        left = self.make_commit(self.parent, "creator-left")
        right = self.make_commit(self.parent, "creator-right")

        with ThreadPoolExecutor(max_workers=2) as pool:
            results = list(pool.map(
                lambda commit: self.push_with_lease(commit, ""),
                (left, right),
            ))

        successes = [result for result in results if result.returncode == 0]
        failures = [result for result in results if result.returncode != 0]
        self.assertEqual(len(successes), 1)
        self.assertEqual(len(failures), 1)
        self.assertIn(self.remote_sha(), {left, right})

    def test_two_concurrent_updates_exactly_one_wins(self) -> None:
        seed = self.make_commit(self.parent, "initial-state-ref")
        initial = self.push_with_lease(seed, "")
        self.assertEqual(initial.returncode, 0)
        self.assertEqual(self.remote_sha(), seed)

        left = self.make_commit(seed, "update-left")
        right = self.make_commit(seed, "update-right")

        with ThreadPoolExecutor(max_workers=2) as pool:
            results = list(pool.map(
                lambda commit: self.push_with_lease(commit, seed),
                (left, right),
            ))

        successes = [result for result in results if result.returncode == 0]
        failures = [result for result in results if result.returncode != 0]
        self.assertEqual(len(successes), 1)
        self.assertEqual(len(failures), 1)
        self.assertIn(self.remote_sha(), {left, right})

    def test_stale_expected_sha_is_rejected(self) -> None:
        first = self.make_commit(self.parent, "first")
        self.assertEqual(self.push_with_lease(first, "").returncode, 0)

        second = self.make_commit(first, "second")
        self.assertEqual(self.push_with_lease(second, first).returncode, 0)

        stale = self.make_commit(first, "stale-writer")
        rejected = self.push_with_lease(stale, first)

        self.assertNotEqual(rejected.returncode, 0)
        self.assertEqual(self.remote_sha(), second)


if __name__ == "__main__":
    unittest.main(verbosity=2)
