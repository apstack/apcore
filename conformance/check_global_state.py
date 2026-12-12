#!/usr/bin/env python3
"""Audit Core for process-global mutable state.

The 0.35 boundary promises a pure-memory Core with no hidden process-global
configuration or execution state. Regex/validator caches and a few documented
runtime exceptions are allowed; anything new must be either removed or added to
the allowlist with a written justification.

This is intentionally a source-level artifact check, not a proof. It complements
the Rust `background_runtime_is_the_only_runtime_constructor` test by covering
Python and TypeScript class-level registries and Rust `static` state.
"""

from __future__ import annotations

import argparse
import ast
import re
import sys
from dataclasses import dataclass
from pathlib import Path

# (relative path, symbol) pairs that are deliberate process-wide exceptions.
# Keep every entry justified in docs/SCOPE.md ("Documented process-wide state").
PY_ALLOWED: set[tuple[str, str]] = {
    ("python/src/apcore/__init__.py", "_CACHED_DEFAULT_CLIENT"),
    ("python/src/apcore/executor.py", "_registered_strategies"),
    ("python/src/apcore/error_formatter.py", "_registry"),
}
TS_ALLOWED: set[tuple[str, str]] = {
    ("typescript/src/executor.ts", "_strategyRegistry"),
}
RUST_ALLOWED: set[tuple[str, str]] = {
    ("rust/src/runtime.rs", "RUNTIME"),
    ("rust/src/runtime.rs", "NO_RUNTIME"),
    ("rust/src/clock.rs", "PROCESS_MONOTONIC_ORIGIN"),
    ("rust/src/trace_context.rs", "TRACEPARENT_RE"),
    ("rust/src/trace_context.rs", "PARENT_ID_RE"),
    ("rust/src/observer.rs", "MONOTONIC_EPOCH"),
    ("rust/src/executor.rs", "VALIDATOR"),
    ("rust/src/executor.rs", "STRATEGY_REGISTRY"),
    ("rust/src/module.rs", "DEFAULT_ANNOTATIONS"),
    ("rust/src/errors.rs", "FRAMEWORK_CODES"),
    ("rust/src/errors.rs", "OFFICIAL_RESERVED_ALL"),
    ("rust/src/registry/registry.rs", "PATTERN"),
    ("rust/src/error_formatter.rs", "FORMATTER_REGISTRY"),
    ("rust/src/perception/error_history.rs", "UUID_RE"),
    ("rust/src/perception/error_history.rs", "TIMESTAMP_RE"),
    ("rust/src/perception/error_history.rs", "NUMERIC_ID_RE"),
    ("rust/src/policy.rs", "DEFAULT"),
}


@dataclass(frozen=True)
class Finding:
    path: str
    line: int
    symbol: str
    kind: str


def _python_findings(root: Path) -> list[Finding]:
    findings: list[Finding] = []
    for path in (root / "python/src/apcore").rglob("*.py"):
        rel = path.relative_to(root).as_posix()
        try:
            tree = ast.parse(path.read_text(encoding="utf-8"))
        except (SyntaxError, UnicodeDecodeError):
            continue
        for node in ast.walk(tree):
            if isinstance(node, ast.ClassDef):
                for stmt in node.body:
                    if isinstance(stmt, (ast.Assign, ast.AnnAssign)):
                        targets = stmt.targets if isinstance(stmt, ast.Assign) else [stmt.target]
                        value = stmt.value
                        if value is None:
                            continue
                        mutable = isinstance(value, (ast.Dict, ast.List, ast.Set)) or (
                            isinstance(value, ast.Call)
                            and isinstance(value.func, ast.Name)
                            and value.func.id in {"dict", "list", "set"}
                        )
                        if not mutable:
                            continue
                        for target in targets:
                            if isinstance(target, ast.Name) and target.id != "__all__":
                                findings.append(
                                    Finding(rel, stmt.lineno, target.id, "class-level mutable")
                                )
            elif isinstance(node, ast.Assign) and getattr(node, "col_offset", 1) == 0:
                value = node.value
                mutable = isinstance(value, (ast.Dict, ast.List, ast.Set))
                if not mutable:
                    continue
                for target in node.targets:
                    if isinstance(target, ast.Name) and target.id != "__all__" and target.id.isupper() is False:
                        findings.append(Finding(rel, node.lineno, target.id, "module-level mutable"))
    return [
        f for f in findings if (f.path, f.symbol) not in PY_ALLOWED
    ]


def _ts_findings(root: Path) -> list[Finding]:
    findings: list[Finding] = []
    pattern = re.compile(
        r"^\s*(?:private\s+|public\s+|protected\s+)?static\s+(\w+)\s*=\s*"
        r"(?:new\s+(?:Map|Set|WeakMap|WeakSet)\(|\[|\{)",
        re.MULTILINE,
    )
    for path in (root / "typescript/src").rglob("*.ts"):
        rel = path.relative_to(root).as_posix()
        text = path.read_text(encoding="utf-8", errors="ignore")
        for match in pattern.finditer(text):
            line = text.count("\n", 0, match.start()) + 1
            findings.append(Finding(rel, line, match.group(1), "static mutable"))
    return [
        f for f in findings if (f.path, f.symbol) not in TS_ALLOWED
    ]


def _rust_findings(root: Path) -> list[Finding]:
    findings: list[Finding] = []
    pattern = re.compile(
        r"^\s*(?:pub\s+)?static\s+(?:mut\s+)?(\w+)\s*:\s*"
        r"[^;]*(?:OnceLock|LazyLock|Mutex|RwLock)",
        re.MULTILINE,
    )
    for path in (root / "rust/src").rglob("*.rs"):
        rel = path.relative_to(root).as_posix()
        text = path.read_text(encoding="utf-8", errors="ignore")
        for match in pattern.finditer(text):
            line = text.count("\n", 0, match.start()) + 1
            findings.append(Finding(rel, line, match.group(1), "static shared state"))
    return [
        f for f in findings if (f.path, f.symbol) not in RUST_ALLOWED
    ]


def audit(root: Path) -> list[Finding]:
    return sorted(
        [*_python_findings(root), *_ts_findings(root), *_rust_findings(root)],
        key=lambda f: (f.path, f.line, f.symbol),
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    args = parser.parse_args()
    findings = audit(args.root)
    if not findings:
        print("global-state audit: clean (all process-wide state is allowlisted)")
        return 0
    print(f"global-state audit: {len(findings)} unallowlisted finding(s)")
    for finding in findings:
        print(f"  {finding.path}:{finding.line}: {finding.symbol} ({finding.kind})")
    return 1


if __name__ == "__main__":
    sys.exit(main())
