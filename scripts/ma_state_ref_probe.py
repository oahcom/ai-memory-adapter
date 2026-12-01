#!/usr/bin/env python3
"""Real GitHub remote-ref CAS probe.

Creates a uniquely named temporary branch, races two writers against the same
expected ref value twice (create and update), verifies exactly one winner in
each race, then attempts a lease-protected deletion.

Requires an authenticated Git remote with permission to create/delete branches.
It never checks out or pushes main and never creates a pull request.
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
import uuid
from pathlib import Path


EXIT_OK = 0
EXIT_USAGE = 2
EXIT_GIT = 6
EXIT_CAS = 7


def git(
    root: Path,
    *args: str,
    check: bool = True,
    extra_env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    if extra_env:
        env.update(extra_env)
    result = subprocess.run(
        ["git", *args],
        cwd=root,
        text=True,
        encoding="utf-8",
        errors="replace",
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
        env=env,
    )
    if check and result.returncode:
        raise RuntimeError(
            "git %s failed (%s): %s"
            % (" ".join(args), result.returncode, result.stderr.strip())
        )
    return result


def commit_from_parent(root: Path, parent: str, message: str) -> str:
    tree = git(root, "rev-parse", f"{parent}^{{tree}}").stdout.strip()
    env = {
        "GIT_AUTHOR_NAME": "MA State CAS Probe",
        "GIT_AUTHOR_EMAIL": "ma-state-cas-probe@example.invalid",
        "GIT_COMMITTER_NAME": "MA State CAS Probe",
        "GIT_COMMITTER_EMAIL": "ma-state-cas-probe@example.invalid",
    }
    return git(
        root,
        "commit-tree",
        tree,
        "-p",
        parent,
        "-m",
        message,
        extra_env=env,
    ).stdout.strip()


def remote_sha(root: Path, remote: str, ref: str) -> str | None:
    result = git(root, "ls-remote", "--heads", remote, ref)
    if not result.stdout.strip():
        return None
    return result.stdout.split()[0]


def push_cas(
    root: Path,
    remote: str,
    ref: str,
    commit: str,
    expected: str,
) -> subprocess.CompletedProcess[str]:
    return git(
        root,
        "push",
        "--porcelain",
        f"--force-with-lease={ref}:{expected}",
        remote,
        f"{commit}:{ref}",
        check=False,
    )


def race_two(
    root: Path,
    remote: str,
    ref: str,
    left: str,
    right: str,
    expected: str,
) -> str:
    # Separate git processes are started concurrently. The remote ref update
    # is the serialization point; no local lock participates in this test.
    import concurrent.futures

    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        futures = [
            pool.submit(push_cas, root, remote, ref, left, expected),
            pool.submit(push_cas, root, remote, ref, right, expected),
        ]
        results = [future.result() for future in futures]

    winners = [
        commit for commit, result in zip((left, right), results)
        if result.returncode == 0
    ]
    if len(winners) != 1:
        details = " | ".join(
            "rc=%s stdout=%s stderr=%s"
            % (r.returncode, r.stdout.strip(), r.stderr.strip())
            for r in results
        )
        raise RuntimeError(
            "CAS race expected exactly one winner; got %d: %s"
            % (len(winners), details)
        )

    actual = remote_sha(root, remote, ref)
    if actual != winners[0]:
        raise RuntimeError(
            f"remote ref mismatch: expected winner={winners[0]} actual={actual}"
        )
    return winners[0]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--remote", default="origin")
    parser.add_argument(
        "--branch",
        default="ma-state-cas-probe-" + uuid.uuid4().hex[:12],
    )
    args = parser.parse_args(argv)

    if (
        not args.branch.startswith("ma-state-cas-probe-")
        or "/" in args.branch
        or args.branch.endswith(".")
    ):
        print("ERROR: branch must use ma-state-cas-probe- prefix", file=sys.stderr)
        return EXIT_USAGE

    root = Path.cwd()
    ref = "refs/heads/" + args.branch
    created = False
    current = None

    try:
        parent = git(root, "rev-parse", "HEAD").stdout.strip()
        existing = remote_sha(root, args.remote, ref)
        if existing is not None:
            raise RuntimeError(f"probe branch already exists: {args.branch}")

        # Create race: both writers require the branch not to exist.
        create_left = commit_from_parent(root, parent, "CAS probe create left")
        create_right = commit_from_parent(root, parent, "CAS probe create right")
        current = race_two(
            root, args.remote, ref, create_left, create_right, ""
        )
        created = True
        print("CAS_CREATE_RACE=PASS exactly_one_winner=true")

        # Update race: both writers require the same current SHA.
        update_left = commit_from_parent(root, current, "CAS probe update left")
        update_right = commit_from_parent(root, current, "CAS probe update right")
        current = race_two(
            root, args.remote, ref, update_left, update_right, current
        )
        print("CAS_UPDATE_RACE=PASS exactly_one_winner=true")
        print(f"REMOTE_REF_FINAL={current}")
        print("MAIN_CHANGED=false")
        print("PULL_REQUEST_CREATED=false")
        return EXIT_OK

    except Exception as exc:
        print(f"CAS_PROBE=FAIL: {exc}", file=sys.stderr)
        return EXIT_CAS if "CAS race" in str(exc) else EXIT_GIT

    finally:
        if created and current:
            deletion = git(
                root,
                "push",
                "--porcelain",
                f"--force-with-lease={ref}:{current}",
                args.remote,
                f":{ref}",
                check=False,
            )
            if deletion.returncode == 0:
                print("PROBE_BRANCH_CLEANUP=PASS")
            else:
                print(
                    "PROBE_BRANCH_CLEANUP=TODO(需实测): "
                    f"delete {args.branch}; {deletion.stderr.strip()}",
                    file=sys.stderr,
                )


if __name__ == "__main__":
    raise SystemExit(main())
