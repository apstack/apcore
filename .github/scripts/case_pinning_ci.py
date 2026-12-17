"""Select Case pinning PRs and wait for the usual CI on their head commit."""

from __future__ import annotations

import json
import os
import subprocess
import time
from pathlib import Path

import yaml

WORKFLOWS = Path(".github/workflows")
PR_CHECKS = (
    "conformance-integrity.yml",
    "deploy-docs.yml",
    "package-python.yml",
    "package-rust.yml",
    "package-typescript.yml",
    "sdk-python.yml",
    "sdk-rust.yml",
    "sdk-typescript.yml",
    "upstream-json-schema.yml",
)
PINNING_INPUTS = {
    ".github/scripts/case_pinning_ci.py",
    ".github/scripts/test_case_pinning_ci.py",
    ".github/workflows/case-pinning.yml",
    "conformance/case_pinning_allowlist.json",
    "conformance/case_pinning_baseline.json",
    "conformance/check_case_pinning.py",
    "conformance/check_driver_coverage.py",
    "conformance/check_expected_keys_read.py",
    "conformance/sdk_layout.py",
    "conformance/test_check_case_pinning.py",
    "python/pyproject.toml",
    "rust/Cargo.toml",
    "typescript/vitest.config.ts",
    "typescript/tsconfig.json",
    "typescript/tsconfig.build.json",
}


def changes_pinning(paths: list[str]) -> bool:
    return any(
        path in PINNING_INPUTS
        or (Path(path).parent == Path("conformance/fixtures") and path.endswith(".json"))
        or (path.startswith(("python/tests/", "rust/tests/", "typescript/tests/"))
            and Path(path).suffix not in {".md", ".rst", ".adoc"})
        for path in paths
    )


def path_matches(pattern: str, path: str) -> bool:
    # The existing PR workflows use exact paths and whole-directory prefixes.
    # Refuse unsupported patterns so a filter change cannot bypass a CI gate.
    prefix = pattern.removesuffix("/**")
    if any(char in prefix for char in "*?[]+!"):
        raise ValueError(f"Unsupported PR workflow path filter: {pattern!r}")
    return path.startswith(prefix + "/") if prefix != pattern else path == pattern


def applicable_workflows(paths: list[str], base_branch: str) -> set[str]:
    expected = set()
    for name in PR_CHECKS:
        triggers = yaml.load((WORKFLOWS / name).read_text(), Loader=yaml.BaseLoader)["on"]
        if "pull_request" not in triggers:
            raise ValueError(f"{name} has no pull_request trigger")
        config = triggers["pull_request"] or {}
        unsupported = config.keys() - {"branches", "paths"}
        if unsupported:
            raise ValueError(f"Unsupported pull_request filters in {name}: {sorted(unsupported)}")
        branches = config.get("branches")
        if branches and any(any(char in branch for char in "*?[]+!") for branch in branches):
            raise ValueError(f"Unsupported PR branch filter in {name}: {branches}")
        if branches and base_branch not in branches:
            continue
        patterns = config.get("paths")
        if patterns is not None:
            for pattern in patterns:
                path_matches(pattern, "")
        if patterns is None or any(path_matches(pattern, path) for pattern in patterns for path in paths):
            expected.add(str(WORKFLOWS / name))
    return expected


def workflow_results(runs: list[dict], expected: set[str], pr: dict) -> dict[str, str]:
    latest = {}
    head = pr["head"]
    for run in runs:
        if (
            run["path"] not in expected
            or run["head_sha"] != head["sha"]
            or run["head_branch"] != head["ref"]
            or (run["head_repository"] or {}).get("id") != head["repo"]["id"]
            or (run["pull_requests"] and not any(link["number"] == pr["number"] for link in run["pull_requests"]))
        ):
            continue
        previous = latest.get(run["path"])
        if previous is None or (run["run_number"], run["run_attempt"]) > (previous["run_number"], previous["run_attempt"]):
            latest[run["path"]] = run
    return {
        path: latest[path]["conclusion"] if path in latest and latest[path]["status"] == "completed" else "pending"
        for path in sorted(expected)
    }


def wait_for_ci(expected: set[str], pr: dict) -> None:
    repo = os.environ["GITHUB_REPOSITORY"]
    head_sha = pr["head"]["sha"]
    deadline = time.monotonic() + 20 * 60
    previous = None
    while True:
        pages = json.loads(subprocess.check_output([
            "gh", "api", "--method", "GET", "--paginate", "--slurp", f"repos/{repo}/actions/runs",
            "-f", "event=pull_request", "-f", f"head_sha={head_sha}", "-F", "per_page=100",
        ]))
        results = workflow_results([run for page in pages for run in page["workflow_runs"]], expected, pr)
        if results != previous:
            print("PR checks: " + ", ".join(f"{Path(path).stem}={state}" for path, state in results.items()), flush=True)
            previous = results
        failed = [path for path, state in results.items() if state not in ("success", "pending")]
        if failed:
            raise SystemExit(f"PR checks did not pass: {', '.join(failed)}")
        if all(state == "success" for state in results.values()):
            return
        if time.monotonic() >= deadline:
            raise SystemExit(f"Timed out waiting for PR checks on {head_sha}.")
        time.sleep(15)


def main() -> None:
    pr = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())["pull_request"]
    paths = subprocess.check_output([
        "git", "diff", "--name-only", "--no-renames", "-z", f'{pr["base"]["sha"]}...{pr["head"]["sha"]}',
    ], text=True).rstrip("\0").split("\0")
    should_run = changes_pinning(paths)
    if should_run:
        wait_for_ci(applicable_workflows(paths, pr["base"]["ref"]), pr)
    else:
        print("Case pinning skipped: no fixture, driver, or mutation-check inputs changed.")
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as output:
        print(f"run={str(should_run).lower()}", file=output)


if __name__ == "__main__":
    main()
