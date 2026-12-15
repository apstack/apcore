"""Exercise the pinned Draft 2020-12 suite through apcore module invocation."""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from collections import Counter
from decimal import Decimal
from pathlib import Path
from urllib.parse import urldefrag, urljoin

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
DRAFT = "https://json-schema.org/draft/2020-12/schema"
SUBJECT = "https://apcore-suite.invalid/subject"
VALIDATION_ERRORS = {"SCHEMA_VALIDATION_ERROR", "SCHEMA_UNION_NO_MATCH", "SCHEMA_UNION_AMBIGUOUS"}


def load(path: Path):
    return json.loads(path.read_text(encoding="utf-8"), parse_float=Decimal)


def wire(value):
    # Preserve numeric lexemes all the way to each language's JSON parser.
    if isinstance(value, Decimal):
        return str(value)
    if isinstance(value, list):
        return "[" + ",".join(map(wire, value)) + "]"
    if isinstance(value, dict):
        return "{" + ",".join(json.dumps(key) + ":" + wire(member) for key, member in value.items()) + "}"
    return json.dumps(value, allow_nan=False)


def referenced_uris(node, base):
    if isinstance(node, list):
        for child in node:
            yield from referenced_uris(child, base)
    if not isinstance(node, dict):
        return
    if isinstance(node.get("$id"), str):
        base = urljoin(base, node["$id"])
    for keyword in ("$ref", "$dynamicRef", "$recursiveRef", "$schema"):
        if isinstance(node.get(keyword), str):
            yield urldefrag(urljoin(base, node[keyword]))[0]
    for child in node.values():
        yield from referenced_uris(child, base)


def bundle(schema, remotes):
    todo = list(referenced_uris(schema, SUBJECT))
    selected = set()
    while todo:
        uri = todo.pop()
        if uri in selected or uri not in remotes:
            continue
        selected.add(uri)
        todo.extend(referenced_uris(remotes[uri], uri))

    resources = {}
    for uri in sorted(selected):
        resource = remotes[uri]
        if isinstance(resource, bool):
            resources[uri] = {"$id": uri, "allOf": [resource]}
        else:
            canonical = urljoin(uri, resource.get("$id", uri))
            resources[canonical] = {**resource, "$id": canonical}
            if canonical != uri:
                resources[uri] = {"$id": uri, "$ref": canonical}
    return {f"remote{index}": doc for index, doc in enumerate(resources.values())}


def suite_cases(suite):
    tests = suite / "tests" / "draft2020-12"
    remote_dir = suite / "remotes"
    remotes = {
        f"http://localhost:1234/{path.relative_to(remote_dir).as_posix()}": load(path)
        for path in sorted(remote_dir.rglob("*.json"))
    }
    for path in sorted(tests.rglob("*.json")):
        file = path.relative_to(tests).as_posix()
        for group_no, group in enumerate(load(path), 1):
            original = group["schema"]
            resources = bundle(original, remotes)
            subject = {**original, "$id": original.get("$id", SUBJECT)} if isinstance(original, dict) else original
            wrapper = {
                "$id": "https://apcore-suite.invalid/wrapper",
                "$schema": DRAFT,
                "type": "object",
                "properties": {"subject": subject},
                "required": ["subject"],
            }
            if resources:
                wrapper["$defs"] = resources
            for case_no, test in enumerate(group["tests"], 1):
                direct = not resources and isinstance(original, dict) and isinstance(test["data"], dict)
                yield {
                    "id": f"{file}:{group_no}:{case_no}",
                    "file": file,
                    "schema": original if direct else wrapper,
                    "instance": test["data"] if direct else {"subject": test["data"]},
                    "expected": test["valid"],
                    "description": test["description"],
                    "group": group["description"],
                }


def runner(sdk):
    if sdk == "python":
        return ROOT, [sys.executable, str(HERE / "run_python.py")]
    if sdk == "typescript":
        return ROOT, ["node", str(HERE / "run_typescript.mjs"), str(ROOT / "typescript" / "dist" / "index.js")]
    return ROOT / "rust", ["cargo", "test", "--locked", "--test", "upstream_json_schema", "--", "--from-stdin"]


def comparison(case, row, *, annotations):
    expected = case["expected"]
    if annotations and (case["file"].startswith("optional/format/") or case["file"] == "optional/format-assertion.json"):
        expected = True
    status = row["status"]
    count = row["executions"]
    if status == "accept" and row["phase"] == "call" and count == 1:
        return "match" if expected else "accepted_invalid"
    if status in VALIDATION_ERRORS and row["phase"] == "call" and count == (row["direction"] == "output"):
        return "rejected_valid" if expected else "match"
    return f"{row['phase']}:{status}:executions={count}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", type=Path, required=True)
    parser.add_argument("--sdk", choices=("python", "typescript", "rust"), required=True)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    baseline = json.loads((HERE / "known_differences.json").read_text())
    checkout = subprocess.check_output(
        ["git", "-C", str(args.suite), "rev-parse", "HEAD"], text=True
    ).strip()
    if checkout != baseline["revision"]:
        parser.error(f"Expected upstream {baseline['revision']}; found {checkout}")

    case_list = list(suite_cases(args.suite))
    if len(case_list) != baseline["cases"] or len({c["id"] for c in case_list}) != len(case_list):
        parser.error("The upstream inventory is incomplete or contains duplicate cases")
    rows = [
        wire({**case, "direction": direction})
        for case in case_list for direction in ("input", "output")
    ]
    working_dir, command = runner(args.sdk)
    process = subprocess.run(
        command, input="\n".join(rows) + "\n", text=True, stdout=subprocess.PIPE,
        cwd=working_dir, check=True, timeout=300,
    )
    results = list(map(json.loads, process.stdout.splitlines()))
    index = {(r["id"], r["direction"]): r for r in results}
    expected_keys = {(c["id"], direction) for c in case_list for direction in ("input", "output")}
    if len(results) != len(expected_keys) or index.keys() != expected_keys:
        parser.error("The module runner did not return exactly one result per case and direction")

    differences = {}
    totals = Counter()
    observations = []
    for case in case_list:
        for direction in ("input", "output"):
            result = index[case["id"], direction]
            upstream = comparison(case, result, annotations=False)
            contract = comparison(case, result, annotations=True)
            if direction in baseline["governance_limits"].get(case["id"], ()):
                # apcore-canon-v1 rejects these arguments before running a module.
                observed = f"{result['phase']}:{result['status']}:executions={result['executions']}"
                contract = (
                    "match" if observed == "call:POLICY_EVALUATION_ERROR:executions=0"
                    else f"expected_policy_evaluation_error:{observed}"
                )
            totals[f"{direction}.upstream.{upstream}"] += 1
            totals[f"{direction}.apcore.{contract}"] += 1
            if contract != "match":
                differences.setdefault(case["id"], {})[direction] = contract
            observations.append({
                **result,
                "description": case["description"],
                "group": case["group"],
                "upstream_expected": case["expected"],
                "upstream": upstream,
                "apcore": contract,
            })

    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps({
        "revision": checkout,
        "sdk": args.sdk,
        "cases": len(case_list),
        "counts": dict(sorted(totals.items())),
        "remaining_differences": differences,
        "results": observations,
    }, indent=2) + "\n", encoding="utf-8")
    known = baseline["sdks"][args.sdk]
    changed = sorted(key for key in known.keys() | differences.keys() if known.get(key) != differences.get(key))
    for case_id in changed:
        print(f"{case_id}: expected {known.get(case_id, {})}, observed {differences.get(case_id, {})}")
    print(f"{args.sdk}: {len(case_list)} cases in both directions; {len(differences)} known differences; report: {args.report}")
    if changed:
        raise SystemExit("Upstream results changed. Review the report before updating the pinned exceptions.")


if __name__ == "__main__":
    main()
