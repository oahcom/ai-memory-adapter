#!/usr/bin/env python3
"""
MA main branch protection drift guard.

Python 3.12+
Standard library only.

Live:
  python tools/protection_guard.py --init-baseline
  python tools/protection_guard.py

Offline:
  python tools/protection_guard.py --protection-file snapshot.json

Self-test:
  python tools/protection_guard.py --self-test
"""

import argparse
import base64
import difflib
import json
import os
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path


OWNER = "oahcom"
REPO = "ai-memory-adapter"
BRANCH = "main"

API = "https://api.github.com"

DEFAULT_BASELINE = (
    Path(__file__).resolve().parents[1]
    / ".github"
    / "protection-baseline.json"
)


class GuardError(Exception):
    pass


def canonical_json(value):
    return json.dumps(
        value,
        ensure_ascii=False,
        sort_keys=True,
        indent=2,
    ) + "\n"


def read_json(path):
    with open(path, "r", encoding="utf-8-sig") as handle:
        return json.load(handle)


def write_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)

    with open(path, "w", encoding="utf-8", newline="\n") as handle:
        handle.write(canonical_json(value))


def api_get(url, auth_file):
    if auth_file == "env:GITHUB_TOKEN":
        raw = os.environ.get("GITHUB_TOKEN", "").strip()
        scheme = "Bearer "
    else:
        raw = Path(auth_file).read_text(encoding="utf-8-sig").strip()
        scheme = "Basic "

    if not raw:
        raise GuardError("Authentication file is empty")

    headers = {
        "Accept": "application/vnd.github+json",
        "Authorization": scheme + raw,
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "MA-Protection-Guard",
    }

    request = urllib.request.Request(
        url,
        headers=headers,
        method="GET",
    )

    for attempt in range(5):
        try:
            with urllib.request.urlopen(
                request,
                timeout=30,
            ) as response:
                return json.loads(
                    response.read().decode("utf-8")
                )

        except urllib.error.HTTPError as exc:
            if exc.code == 403 and attempt < 4:
                import time
                time.sleep(2 ** (attempt + 1))
                continue

            body = exc.read().decode(
                "utf-8",
                errors="replace",
            )

            raise GuardError(
                f"GitHub HTTP {exc.code}: {body}"
            ) from exc

        except urllib.error.URLError as exc:
            raise GuardError(
                f"GitHub connection failed: {exc}"
            ) from exc

    raise GuardError("GitHub retry limit exceeded")


def fetch_live(auth_file):
    protection_url = (
        f"{API}/repos/{OWNER}/{REPO}"
        f"/branches/{BRANCH}/protection"
    )

    rulesets_url = (
        f"{API}/repos/{OWNER}/{REPO}/rulesets"
    )

    protection = api_get(protection_url, auth_file)

    # The collection endpoint discovers ruleset IDs but does not
    # provide the complete rules array.
    rulesets = api_get(rulesets_url, auth_file)

    matches = [
        item
        for item in rulesets
        if item.get("id") == 27830208
    ]

    if len(matches) != 1:
        raise GuardError(
            "Expected exactly one ruleset 27830208; "
            f"found {len(matches)}"
        )

    # The detail endpoint is authoritative for the rules array.
    detail_url = f"{rulesets_url}/27830208"
    detail = api_get(detail_url, auth_file)

    if detail.get("id") != 27830208:
        raise GuardError(
            "Ruleset detail endpoint returned an unexpected ID"
        )

    if "rules" not in detail:
        raise GuardError(
            "Ruleset detail response is missing the rules field"
        )

    if not isinstance(detail["rules"], list):
        raise GuardError(
            "Ruleset detail rules field must be a JSON array"
        )

    if "bypass_actors" not in detail:
        raise GuardError(
            "Ruleset detail response is missing bypass_actors"
        )

    if not isinstance(detail["bypass_actors"], list):
        raise GuardError(
            "Ruleset detail bypass_actors must be a JSON array"
        )

    return {
        "protection": protection,
        "rulesets": [detail],
    }


def normalize_rule(rule):
    return {
        "type": rule.get("type"),
        "parameters": rule.get("parameters"),
    }


def fingerprint(snapshot):
    protection = snapshot.get("protection")

    if not isinstance(protection, dict):
        raise GuardError("Missing protection object")

    checks_object = protection.get(
        "required_status_checks"
    )

    if not isinstance(checks_object, dict):
        raise GuardError(
            "Required status checks are not enabled"
        )

    checks = checks_object.get("checks")

    if checks is None:
        contexts = checks_object.get("contexts", [])
        checks = [
            {"context": context, "app_id": None}
            for context in contexts
        ]

    contexts = sorted({
        item["context"]
        for item in checks
    })

    rulesets = snapshot.get("rulesets")

    if not isinstance(rulesets, list):
        raise GuardError(
            "Snapshot rulesets must be a JSON array"
        )

    for item in rulesets:
        if item.get("id") == 27830208:
            if "rules" not in item:
                raise GuardError(
                    "Ruleset 27830208 snapshot is missing rules; "
                    "refusing incomplete protection fingerprint"
                )

            if not isinstance(item["rules"], list):
                raise GuardError(
                    "Ruleset 27830208 snapshot rules must be a JSON array"
                )

            if "bypass_actors" not in item:
                raise GuardError(
                    "Ruleset 27830208 snapshot is missing bypass_actors"
                )

            if not isinstance(item["bypass_actors"], list):
                raise GuardError(
                    "Ruleset 27830208 snapshot bypass_actors "
                    "must be a JSON array"
                )

    normalized_rulesets = []

    for item in rulesets:
        if item.get("id") != 27830208:
            continue

        normalized_rules = sorted(
            [
                normalize_rule(rule)
                for rule in item.get("rules", [])
            ],
            key=canonical_json,
        )

        normalized_rulesets.append({
            "id": item.get("id"),
            "name": item.get("name"),
            "target": item.get("target"),
            "enforcement": item.get("enforcement"),
            "bypass_actors": sorted(
                item.get("bypass_actors", []),
                key=canonical_json,
            ),
            "rules": normalized_rules,
        })

    return {
        "repository": f"{OWNER}/{REPO}",
        "branch": BRANCH,
        "contexts": contexts,
        "checks": sorted(
            [
                {
                    "context": item.get("context"),
                    "app_id": item.get("app_id"),
                }
                for item in checks
            ],
            key=canonical_json,
        ),
        "strict": checks_object.get("strict"),
        "enforce_admins": (
            protection.get("enforce_admins", {})
            .get("enabled")
        ),
        "rulesets": sorted(
            normalized_rulesets,
            key=lambda item: item["id"],
        ),
    }


def classify_changes(old, new):
    changes = []
    loosened = []
    tightened = []

    def record(path, before, after, category):
        entry = {
            "path": path,
            "before": before,
            "after": after,
        }

        changes.append(entry)

        if category == "LOOSENED":
            loosened.append(entry)
        elif category == "TIGHTENED":
            tightened.append(entry)

    old_contexts = set(old["contexts"])
    new_contexts = set(new["contexts"])

    if old_contexts != new_contexts:
        removed = sorted(old_contexts - new_contexts)
        added = sorted(new_contexts - old_contexts)

        if removed:
            record(
                "contexts",
                sorted(old_contexts),
                sorted(new_contexts),
                "LOOSENED",
            )
        elif added:
            record(
                "contexts",
                sorted(old_contexts),
                sorted(new_contexts),
                "TIGHTENED",
            )

    for key in ("strict", "enforce_admins"):
        before = old.get(key)
        after = new.get(key)

        if before != after:
            if before is True and after is False:
                category = "LOOSENED"
            elif before is False and after is True:
                category = "TIGHTENED"
            else:
                category = "UNKNOWN"

            record(key, before, after, category)

    if old["checks"] != new["checks"]:
        old_checks = {
            canonical_json(item)
            for item in old["checks"]
        }
        new_checks = {
            canonical_json(item)
            for item in new["checks"]
        }

        if old_checks - new_checks:
            category = "LOOSENED"
        elif new_checks - old_checks:
            category = "TIGHTENED"
        else:
            category = "UNKNOWN"

        record(
            "checks",
            old["checks"],
            new["checks"],
            category,
        )

    old_sets = {
        item["id"]: item
        for item in old["rulesets"]
    }

    new_sets = {
        item["id"]: item
        for item in new["rulesets"]
    }

    for ruleset_id, before in old_sets.items():
        after = new_sets.get(ruleset_id)

        if after is None:
            record(
                f"rulesets.{ruleset_id}",
                before,
                None,
                "LOOSENED",
            )
            continue

        if before["enforcement"] == "active":
            if after["enforcement"] != "active":
                record(
                    f"rulesets.{ruleset_id}.enforcement",
                    before["enforcement"],
                    after["enforcement"],
                    "LOOSENED",
                )

        old_bypass = {
            canonical_json(item)
            for item in before["bypass_actors"]
        }

        new_bypass = {
            canonical_json(item)
            for item in after["bypass_actors"]
        }

        if old_bypass != new_bypass:
            if new_bypass - old_bypass:
                category = "LOOSENED"
            elif old_bypass - new_bypass:
                category = "TIGHTENED"
            else:
                category = "UNKNOWN"

            record(
                f"rulesets.{ruleset_id}.bypass_actors",
                before["bypass_actors"],
                after["bypass_actors"],
                category,
            )

        old_rules = {
            canonical_json(item)
            for item in before["rules"]
        }

        new_rules = {
            canonical_json(item)
            for item in after["rules"]
        }

        if old_rules != new_rules:
            if old_rules - new_rules:
                category = "LOOSENED"
            elif new_rules - old_rules:
                category = "TIGHTENED"
            else:
                category = "UNKNOWN"

            record(
                f"rulesets.{ruleset_id}.rules",
                before["rules"],
                after["rules"],
                category,
            )

        for key in ("name", "target"):
            if before[key] != after[key]:
                record(
                    f"rulesets.{ruleset_id}.{key}",
                    before[key],
                    after[key],
                    "UNKNOWN",
                )

    for ruleset_id in new_sets.keys() - old_sets.keys():
        record(
            f"rulesets.{ruleset_id}",
            None,
            new_sets[ruleset_id],
            "TIGHTENED",
        )

    return changes, loosened, tightened


def print_diff(old, new):
    before = canonical_json(old).splitlines()
    after = canonical_json(new).splitlines()

    print("\n".join(
        difflib.unified_diff(
            before,
            after,
            fromfile="BASELINE",
            tofile="LIVE",
            lineterm="",
        )
    ))


def run_guard(args):
    if args.protection_file:
        snapshot = read_json(args.protection_file)
    else:
        if not args.auth_file:
            raise GuardError(
                "Live mode requires --auth-file"
            )

        snapshot = fetch_live(args.auth_file)

    current = fingerprint(snapshot)
    baseline_path = Path(args.baseline)

    if args.init_baseline:
        if baseline_path.exists():
            raise GuardError(
                "Baseline already exists; refusing overwrite"
            )

        write_json(baseline_path, current)
        print("BASELINE INITIALIZED")
        print(str(baseline_path))
        return 0

    if not baseline_path.exists():
        raise GuardError(
            "Baseline missing; run --init-baseline first"
        )

    baseline = read_json(baseline_path)

    if baseline == current:
        print("PROTECTION OK")
        print("Fingerprint matches baseline")
        return 0

    changes, loosened, tightened = classify_changes(
        baseline,
        current,
    )

    print_diff(baseline, current)

    for item in changes:
        print(
            f"{'LOOSENED' if item in loosened else 'CHANGED'}: "
            f"{item['path']}: "
            f"{json.dumps(item['before'], ensure_ascii=False)}"
            f" -> "
            f"{json.dumps(item['after'], ensure_ascii=False)}"
        )

    if loosened:
        print("RESULT: LOOSENED")
        return 2

    unknown = [
        item for item in changes
        if item not in tightened
    ]

    if unknown:
        print("RESULT: UNKNOWN DRIFT")
        return 3

    print("WARNING: protection tightened")
    print("RESULT: TIGHTENED")
    return 0


def self_test():
    baseline = {
        "repository": "oahcom/ai-memory-adapter",
        "branch": "main",
        "contexts": ["test"],
        "checks": [
            {"context": "test", "app_id": 15368}
        ],
        "strict": False,
        "enforce_admins": True,
        "rulesets": [
            {
                "id": 27830208,
                "name": "保护分支",
                "target": "branch",
                "enforcement": "active",
                "bypass_actors": [],
                "rules": [
                    {"type": "deletion", "parameters": None},
                    {"type": "non_fast_forward", "parameters": None},
                    {
                        "type": "workflows",
                        "parameters": {
                            "workflows": [
                                {
                                    "path": ".github/workflows/ci.yml",
                                    "ref": "refs/heads/main",
                                    "repository_id": 1,
                                }
                            ]
                        },
                    },
                ],
            }
        ],
    }

    def snapshot_from(fp):
        return {
            "protection": {
                "required_status_checks": {
                    "strict": fp["strict"],
                    "checks": fp["checks"],
                },
                "enforce_admins": {
                    "enabled": fp["enforce_admins"]
                },
            },
            "rulesets": fp["rulesets"],
        }

    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        baseline_file = root / "baseline.json"
        snapshot_file = root / "snapshot.json"

        write_json(baseline_file, baseline)

        def run_case(name, fp, expected):
            write_json(snapshot_file, snapshot_from(fp))

            args = argparse.Namespace(
                protection_file=str(snapshot_file),
                auth_file=None,
                baseline=str(baseline_file),
                init_baseline=False,
            )

            result = run_guard(args)

            if result != expected:
                raise AssertionError(
                    f"{name}: expected {expected}, got {result}"
                )

            print(f"SELF-TEST {name}: PASS")

        # A: identical baseline
        run_case("A BASELINE MATCH", baseline, 0)

        # B: remove required context
        fewer = json.loads(canonical_json(baseline))
        fewer["contexts"] = []
        fewer["checks"] = []

        run_case("B CONTEXT REMOVED", fewer, 2)

        # C: strict false -> true is tightening.
        # Test strict true -> false for mandatory failure.
        relaxed = json.loads(canonical_json(baseline))
        relaxed["strict"] = True

        # First establish strict=true as the baseline.
        write_json(baseline_file, relaxed)

        flipped = json.loads(canonical_json(relaxed))
        flipped["strict"] = False

        run_case("C STRICT RELAXED", flipped, 2)

        # D: removing any one of the three required rules is loosening.
        # Use the current strict=true baseline established by case C so
        # this case isolates the ruleset change.
        rules_drift = json.loads(canonical_json(relaxed))

        if len(rules_drift["rulesets"]) != 1:
            raise AssertionError(
                "AC-D requires exactly one protected ruleset"
            )

        original_rules = rules_drift["rulesets"][0]["rules"]

        if len(original_rules) != 3:
            raise AssertionError(
                "AC-D requires exactly three baseline rules"
            )

        original_types = {
            item["type"]
            for item in original_rules
        }

        if original_types != {
            "deletion",
            "non_fast_forward",
            "workflows",
        }:
            raise AssertionError(
                f"Unexpected AC-D baseline rules: {original_types}"
            )

        rules_drift["rulesets"][0]["rules"] = [
            item
            for item in original_rules
            if item["type"] != "deletion"
        ]

        run_case(
            "D RULESET RULE REMOVED",
            rules_drift,
            2,
        )

        # E: specifically prove that removing the workflow protection
        # rule is classified as loosening.
        workflow_drift = json.loads(canonical_json(relaxed))
        workflow_drift["rulesets"][0]["rules"] = [
            item
            for item in workflow_drift["rulesets"][0]["rules"]
            if item["type"] != "workflows"
        ]

        run_case(
            "E WORKFLOWS RULE REMOVED",
            workflow_drift,
            2,
        )

    print("ALL SELF-TESTS PASSED")
    return 0


def main():
    parser = argparse.ArgumentParser()

    parser.add_argument(
        "--baseline",
        default=str(DEFAULT_BASELINE),
    )

    parser.add_argument(
        "--auth-file",
        default=os.path.join(os.environ.get("TEMP", "."), "gh_b64.txt"),
    )

    parser.add_argument(
        "--protection-file",
    )

    parser.add_argument(
        "--init-baseline",
        action="store_true",
    )

    parser.add_argument(
        "--self-test",
        action="store_true",
    )

    args = parser.parse_args()

    try:
        if args.self_test:
            return self_test()

        return run_guard(args)

    except (GuardError, OSError, ValueError, KeyError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
