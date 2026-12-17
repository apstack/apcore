#!/usr/bin/env python3
"""Report unread `expected` keys per Core SDK and across paired Kit drivers.

A fixture is a contract only to the extent that a driver asserts it. A key sitting
in `expected` that every driver ignores is worse than no key: it reads as covered
in the fixture, in review, and in any inventory built from the fixture — while
nothing on any of the three SDKs is being checked. Flipping its value red-lines
nothing.

This is the same defect class as asserting a class name instead of a wire code,
one level up. There the assertion existed and was weak; here it does not exist at
all, but the fixture looks identical either way.

Found in the 0.26 sweep: `pipeline_failfast_config.json` asserted `error_type`, a
class name all three SDKs share, and was green while they emitted three different
wire codes. Behind that, the now-retired `pipeline_step_middleware.json` declared `wrapped_in` and
no driver read it — removing the `MiddlewareChainError` wrapping from two SDKs left
every test passing.

    python3 conformance/check_expected_keys_read.py [--sdk-root DIR] [--kit-root DIR] [--strict]
                                                    [--baseline] [--write-baseline]

Only TOP-LEVEL keys of `expected` are checked. Those are assertion names. Keys
nested inside them are usually payload under test — a field name being redacted, a
schema title, a response body — and flagging them produces noise that trains people
to ignore the check.

`--strict` exits 1 on any unread key. `--baseline` accepts the current set and fails
only on NEW ones, which is the useful setting while the backlog is worked down.
"""

from __future__ import annotations

import argparse
import ast
import json
import re
import sys
from collections.abc import Iterator
from pathlib import Path

if __package__:
    from .check_driver_coverage import (
        KIT_DRIVERS,
        RETIRED_DRIVERS,
        core_fixture_inventory,
        fixture_inventory,
        fixture_reference,
        loads_fixtures,
        paired_driver,
        rewritten_fixture_target,
    )
    from .sdk_layout import sdk_dir
else:
    from check_driver_coverage import (
        KIT_DRIVERS,
        RETIRED_DRIVERS,
        core_fixture_inventory,
        fixture_inventory,
        fixture_reference,
        loads_fixtures,
        paired_driver,
        rewritten_fixture_target,
    )
    from sdk_layout import sdk_dir

REPO = Path(__file__).resolve().parent.parent
BASELINE = REPO / "conformance" / "expected_keys_baseline.json"
ALLOWLIST = REPO / "conformance" / "expected_keys_allowlist.json"

SDKS = {
    "python": ("apcore-python", ".py"),
    "typescript": ("apcore-typescript", ".ts"),
    "rust": ("apcore-rust", ".rs"),
}

# Mixed fixtures retain their Core assertions. These named companion cases
# carry only expectations that belong to Kit's concrete host policy layer.
KIT_COMPANIONS = {
    "identity_delegation": (
        "conformance/config/identity_delegation_acl.json", {"effect"}, {
            "python": "python/tests/config/test_acl_evaluation_scoping.py",
            "typescript": "typescript/tests/config/acl-decision-conformance.test.ts",
            "rust": "rust/tests/config/acl_evaluation.rs",
        }
    ),
}


def _fixture_pattern(fixture_stem: str) -> re.Pattern[str]:
    """A quoted mention of `<stem>` or `<stem>.json` — how a loader names one.

    Same rule as `check_driver_coverage.py`: quotes only, never backticks, so a
    fixture named in a docstring does not read as a load.
    """
    return re.compile(rf"""["']{re.escape(fixture_stem)}(?:\.json)?["']""")


def fixture_blocks(sdk: str, source: str, stem: str) -> str:
    """Keep the tests loading this fixture, including references via local aliases.

    For a shared loader outside a recognizable test, retain the file as before.
    This is a source heuristic, not proof that an assertion ran.
    """
    literal = _fixture_pattern(stem)
    aliases = re.findall(
        r"(?m)^(?:[ \t]*const )?(\w+)\s*=\s*(?:\w+\()?" + literal.pattern, source
    )

    blocks = []
    if sdk == "python":
        lines = source.splitlines(keepends=True)
        for node in ast.walk(ast.parse(source)):
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name.startswith("test_"):
                start = min([node.lineno, *(d.lineno for d in node.decorator_list)])
                blocks.append("".join(lines[start - 1:node.end_lineno]))
    elif sdk == "rust":
        blocks = re.findall(r"^(?:async )?fn \w+\(.*?^\}", source, re.MULTILINE | re.DOTALL)
    else:
        # Start at each describe independently so nested suites can be isolated.
        for match in re.finditer(r"^([ \t]*)describe\(", source, re.MULTILINE):
            end = re.compile(r"^" + match[1] + r"\}\);", re.MULTILINE).search(source, match.end())
            if end:
                blocks.append(source[match.start():end.end()])
    reference_pattern = literal
    if sdk == "typescript":
        # Prefer actual loads over quoted fields such as expected['call_chain'].
        load = re.compile(r"\bload(?:Fixture)?\(\s*" + literal.pattern)
        if load.search(source):
            reference_pattern = load
    matched = [b for b in blocks if reference_pattern.search(b)]
    if not matched:
        # Resolve file-level constants only. Local names like "fixture" are
        # routinely reused in independent describe blocks.
        refs = [re.compile(rf"\b{alias}\b") for alias in aliases]
        matched = [b for b in blocks if any(ref.search(b) for ref in refs)]
    if sdk == "rust":
        # Follow calls to per-case helpers. Only follow callers in the reverse
        # direction for loaders that name this fixture, never for shared utilities.
        names = {re.search(r"fn (\w+)\(", b)[1]: b for b in blocks}
        loaders = {name for name, b in names.items() if literal.search(b) and "expected" not in b}
        for block in names.values():
            calls = set(re.findall(r"\b(\w+)\(", block))
            if calls & loaders and block not in matched:
                matched.append(block)
        calls = set(re.findall(r"\b(\w+)\(", "\n".join(matched)))
        matched.extend(b for name, b in names.items() if name in calls and b not in matched)
    if sdk == "typescript":
        matched = [b for b in matched if not any(inner != b and inner in b for inner in matched)]
        # A fixture declared in an enclosing describe can be consumed in a
        # nested suite. Scope to that suite before looking for whole-map
        # assertions, or a sibling's toEqual(tc.expected) covers every key.
        scoped = []
        for suite in matched:
            consumers = []
            for alias in aliases:
                reference = re.compile(rf"\b{alias}\b")
                shadow = re.compile(rf"\b(?:const|let|var)\s+{alias}\b")
                consumers.extend(
                    child for child in blocks if child != suite and child in suite
                    and reference.search(child) and not shadow.search(child)
                )
            scoped.extend(consumers or [suite])
        matched = [b for b in scoped if not any(inner != b and inner in b for inner in scoped)]
    return "\n".join(matched) or source


def drivers_for(sdk_root: Path, fixture_stem: str) -> dict[str, str]:
    """Source of the test files that load `<fixture_stem>.json`, per SDK.

    Scoping the search to a fixture's OWN drivers is the whole point. This used
    to concatenate every test file in each repo and ask whether the key appeared
    anywhere in it, so a key counted as read if any unrelated test happened to
    contain the same short string: `stream_aggregation`'s `b` matched in 124
    files, `schema_strict_conversion`'s `type` in 108. The check reported "0 read
    by no driver" partly by accident, and reported a live allowlist entry as
    stale on the strength of one unrelated schema-coercion test
    (sync finding B-004).
    """
    out: dict[str, str] = {}
    pattern = _fixture_pattern(fixture_stem)
    for sdk, (repo, suffix) in SDKS.items():
        base = sdk_dir(sdk_root, repo) / "tests"
        if not base.is_dir():
            continue
        chunks = []
        for path in base.rglob(f"*{suffix}"):
            try:
                text = path.read_text()
            except (UnicodeDecodeError, OSError):
                continue
            if pattern.search(text):
                chunks.append(fixture_blocks(sdk, text, fixture_stem))
        out[sdk] = "\n".join(chunks)
    return out


def available_sdks(sdk_root: Path) -> list[str]:
    """Which SDK checkouts are present — the script needs all three to be honest."""
    return [sdk for sdk, (repo, _) in SDKS.items() if (sdk_dir(sdk_root, repo) / "tests").is_dir()]


#: How a driver asserts EVERY key of `expected` without naming any of them.
#:
#: This is the well-written form — iterate the expected map and compare each
#: entry, or deep-equal the whole thing — and it contains no key literals at
#: all. A literal search therefore reports the best drivers as asserting
#: nothing: `usage_contract`'s Rust driver ends in
#: `for (name, want) in expected { assert_eq!(&result[name], want) }` and was
#: reported as leaving five keys unasserted (sync finding B-004).
WHOLESALE_PATTERNS = [
    # Python
    r"==\s*expected(?=\s*[,)]|[ \t]*\n)",
    r"\bexpected(?:\[[^\]]+\])?\.items\(\)",
    r'\bcase\["expected"\]\.items\(\)',
    r"==\s*\w+\[.expected.\](?!\s*\[)",
    # TypeScript
    r"toEqual\(\s*expected\s*\)",
    r"toEqual\(\s*\w+\.expected\s*\)",
    r"toMatchObject\(\s*\w+\.expected\s*\)",
    r"Object\.entries\(\s*\w+\.expected",
    r"Object\.entries\(\s*expected",
    # Rust whole-value assertions, including a separately bound expected value.
    r'assert_eq!\(\s*[^;]+?,\s*(?:tc|case)\["expected"\]\s*[,)]',
    r'let expected = &case\["expected"\];[^{}]*assert_eq!\(\s*&?\w+,\s*expected\s*[,)]',
    r"for\s*\(\s*\w+\s*,\s*\w+\s*\)\s*in\s*(?:&)?expected",
    r"for\s*\(\s*\w+\s*,\s*\w+\s*\)\s*in\s*case\[.expected.\]",
]
_WHOLESALE_RE = re.compile("|".join(WHOLESALE_PATTERNS))


def asserts_wholesale(text: dict[str, str]) -> bool:
    """True when any driver compares the whole `expected` map rather than named keys."""
    return any(_WHOLESALE_RE.search(t) for t in text.values())


def is_read(key: str, text: dict[str, str]) -> bool:
    """True when a driver of this fixture names `key` as a literal or subscript.

    Quote/bracket delimited so a key that merely appears in prose does not count
    — the same reason `check_driver_coverage.py` excludes backticks. `text` must
    already be scoped to the fixture's own drivers; see `drivers_for`.
    """
    pattern = re.compile(rf"""["'\[]{re.escape(key)}["'\]]""")
    dot = re.compile(r"\b(?:expected|want)\." + re.escape(key) + r"\b")
    return any(pattern.search(t) or dot.search(t) for t in text.values())


def missing_by_sdk(keys: set[str], sources: dict[str, str]) -> dict[str, list[str]]:
    """Check each SDK independently so a sibling cannot mask an unread key."""
    gaps = {}
    for sdk, source in sources.items():
        driver = {sdk: source}
        if not asserts_wholesale(driver):
            missing = sorted(key for key in keys if not is_read(key, driver))
            if missing:
                gaps[sdk] = missing
    return gaps


def top_level_expected_keys(fixture: dict) -> set[str]:
    keys: set[str] = set()
    for case in fixture.get("test_cases", []):
        if not isinstance(case, dict):
            continue
        expected = case.get("expected")
        if isinstance(expected, dict):
            keys.update(expected.keys())
    return keys


def companion_expectations(archive: dict, fixture: dict, keys: set[str]) -> dict:
    """Require a companion to preserve every selected case's input and expected value."""
    selected = {}
    for case in archive["test_cases"]:
        expected = {key: value for key, value in case["expected"].items() if key in keys}
        if expected:
            selected[case["id"]] = {"id": case["id"], "input": case["input"], "expected": expected}
    supplied = {case["id"]: case for case in fixture["test_cases"]}
    if not selected or supplied != selected or len(supplied) != len(fixture["test_cases"]):
        raise ValueError("Kit companion does not match the archived case inputs and declared expectations")
    return fixture


def expectation_groups(
    path: Path, sdk_root: Path, kit_root: Path | None,
) -> Iterator[tuple[str, set[str], dict[str, str]]]:
    """Yield fixture names, expectation keys, and drivers that load that exact fixture."""
    if rewritten_fixture_target(path):
        # The successor is already in the inventory with its governed assertions.
        return
    archive = json.loads(path.read_text(encoding="utf-8"))
    core_text = drivers_for(sdk_root, path.stem)
    core_keys = top_level_expected_keys(archive)
    if kit_root is None:
        if companion := KIT_COMPANIONS.get(path.stem):
            core_keys -= companion[1]
        yield path.name, core_keys, core_text
        return

    core_sdks = set(SDKS)
    paired: dict[str, dict[str, str]] = {}
    for sdk in SDKS:
        identity = path.stem, sdk
        if identity in RETIRED_DRIVERS:
            core_sdks.remove(sdk)
        if owner := KIT_DRIVERS.get(identity):
            driver = paired_driver(path, kit_root, owner)
            sources = [driver, *(kit_root / name for name in owner.extra_tests)]
            paired.setdefault(owner.fixture, {})[sdk] = "\n".join(
                source.read_text(encoding="utf-8") for source in sources
            )
            core_sdks.remove(sdk)

    if companion := KIT_COMPANIONS.get(path.stem):
        relative, keys, drivers = companion
        fixture = kit_root / relative
        document = companion_expectations(archive, json.loads(fixture.read_text(encoding="utf-8")), keys)
        sources = {}
        for sdk, name in drivers.items():
            source = kit_root / name
            text = source.read_text(encoding="utf-8")
            if not fixture_reference(fixture.stem).search(text) or not loads_fixtures(text, source.suffix):
                raise ValueError(f"{source}: does not load {fixture.name}")
            sources[sdk] = text
        core_keys -= keys
        yield f"kit/{relative}", top_level_expected_keys(document), sources

    retained_sources = {sdk: text for sdk, text in core_text.items() if sdk in core_sdks}
    for relative, sources in paired.items():
        fixture = json.loads((kit_root / relative).read_text(encoding="utf-8"))
        if core_sdks and fixture == archive:
            # While SDKs migrate independently they can drive identical fixture copies.
            # An expected key is covered if any SDK reads it from that same contract.
            retained_sources.update(sources)
        else:
            yield f"kit/{relative}", top_level_expected_keys(fixture), sources
    if core_sdks:
        yield path.name, core_keys, retained_sources


def load_allowlist() -> dict[str, set[str]]:
    if not ALLOWLIST.is_file():
        return {}
    doc = json.loads(ALLOWLIST.read_text())
    return {e["fixture"]: set(e["keys"]) for e in doc.get("allow", [])}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--sdk-root", type=Path, default=REPO)
    ap.add_argument("--kit-root", type=Path, help="paired Kit checkout for migrated fixture expectations")
    ap.add_argument("--archive-root", type=Path, help="baseline fixture directory for files moved out of Core")
    ap.add_argument("--strict", action="store_true", help="exit 1 on any unread key")
    ap.add_argument("--baseline", action="store_true",
                    help="exit 1 only on keys not in expected_keys_baseline.json")
    ap.add_argument("--write-baseline", action="store_true")
    ap.add_argument("--core-only", action="store_true", help="verify Core-owned coverage without Kit")
    args = ap.parse_args()
    if args.core_only and (args.kit_root is not None or args.archive_root is not None):
        ap.error("--core-only cannot be combined with --kit-root or --archive-root")

    present = available_sdks(args.sdk_root)
    if len(present) < 3:
        print(f"Need all three SDK checkouts under {args.sdk_root} "
              f"(found: {', '.join(present) or 'none'}) — skipping.")
        return 1 if args.core_only else 0

    allow = load_allowlist()
    unread: dict[str, list[str]] = {}
    stale_allow: list[str] = []
    total_keys = 0
    total_fixtures = 0

    try:
        fixtures = core_fixture_inventory() if args.core_only else fixture_inventory(args.archive_root)
    except (OSError, UnicodeError, ValueError, KeyError, TypeError) as exc:
        print(exc, file=sys.stderr)
        return 1

    for path in fixtures:
        try:
            for stem, keys, text in expectation_groups(path, args.sdk_root, args.kit_root):
                total_keys += len(keys)
                total_fixtures += 1
                allowed = allow.get(stem, set())
                if path.parent == REPO / "conformance" / "fixtures" and not stem.startswith("kit/"):
                    for sdk, missing_keys in missing_by_sdk(keys - allowed, text).items():
                        unread[f"{stem} ({sdk})"] = missing_keys
                    continue
                # Migrated fixtures are maintained by the paired Kit checkout.
                wholesale = asserts_wholesale(text)
                missing = [] if wholesale else sorted(k for k in keys if not is_read(k, text))
                for k in sorted(allowed & keys):
                    if wholesale or is_read(k, text):
                        stale_allow.append(f"{stem}: {k}")
                flagged = [k for k in missing if k not in allowed]
                if flagged:
                    unread[stem] = flagged
        except (OSError, UnicodeError, ValueError, KeyError, TypeError) as exc:
            print(f"{path.name}: {exc}", file=sys.stderr)
            return 1

    flagged_total = sum(len(v) for v in unread.values())
    print(f"{total_keys} top-level `expected` keys across "
          f"{total_fixtures} fixtures — "
          f"{flagged_total} unread across {len(unread)} driver groups")

    if args.write_baseline:
        BASELINE.write_text(json.dumps(
            {"description":
                "`expected` keys no SDK driver reads, accepted as a known backlog. "
                "check_expected_keys_read.py --baseline fails on any key NOT listed here, so the "
                "backlog can shrink without new vacuous expectations slipping in. Delete an entry "
                "when a driver starts asserting it; the list reaching empty is the signal to "
                "switch CI to --strict. A key here is NOT covered — it only looks covered.",
             "unread": {k: sorted(v) for k, v in sorted(unread.items())}},
            indent=2) + "\n")
        print(f"wrote {BASELINE.relative_to(REPO)} with {flagged_total} keys")
        return 0

    for stem, keys in sorted(unread.items()):
        print(f"  {stem} ({len(keys)})")
        print(f"    {', '.join(keys)}")

    if stale_allow:
        print("\n  STALE allowlist entries — a driver now reads these, remove them:")
        for line in stale_allow:
            print(f"    {line}")

    if args.strict and flagged_total:
        print(f"\n{flagged_total} `expected` keys are missing driver coverage.", file=sys.stderr)
        return 1

    if args.baseline:
        known = json.loads(BASELINE.read_text())["unread"] if BASELINE.is_file() else {}
        new = {k: sorted(set(v) - set(known.get(k, []))) for k, v in unread.items()}
        new = {k: v for k, v in new.items() if v}
        closed = {k: sorted(set(v) - set(unread.get(k, []))) for k, v in known.items()}
        closed = {k: v for k, v in closed.items() if v}
        for stem, keys in sorted(closed.items()):
            print(f"  CLOSED   {stem}: {', '.join(keys)} — now asserted; "
                  f"remove from the baseline")
        if new:
            print(f"\n{sum(len(v) for v in new.values())} NEW unasserted `expected` key(s):",
                  file=sys.stderr)
            for stem, keys in sorted(new.items()):
                print(f"  {stem}: {', '.join(keys)}", file=sys.stderr)
            print("\nA key in `expected` that no driver reads is not a contract. "
                  "Assert it, or do not declare it.", file=sys.stderr)
            return 1
        if closed or stale_allow:
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
