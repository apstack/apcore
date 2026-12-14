#!/usr/bin/env python3
"""Audit Core for process-global mutable state.

The 0.35 boundary promises a pure-memory Core with no hidden process-global
configuration or execution state. Regex/validator caches and a few documented
runtime exceptions are allowed; anything new must be either removed or added to
the allowlist with a written justification.

This is intentionally a source-level artifact check, not a proof. It complements
the Rust runtime-construction check by covering Python class/module state,
TypeScript collection initializers and bindings, and Rust `static` state.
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
    ("python/src/apcore/error_formatter.py", "_registry"),
}
TS_ALLOWED: set[tuple[str, str]] = {
    # Object-keyed ownership; the key owns the lifetime and is not enumerable.
    ("typescript/src/approval.ts", "approvalCredentials"),
    ("typescript/src/audit-capture.ts", "pending"),
    ("typescript/src/audit-capture.ts", "active"),
    ("typescript/src/builtin-steps.ts", "moduleExecutionLeases"),
    ("typescript/src/call-budget.ts", "ledgers"),
    ("typescript/src/call-budget.ts", "budgets"),
    ("typescript/src/call-budget.ts", "scopes"),
    ("typescript/src/call-budget.ts", "attempts"),
    ("typescript/src/declaration-invocation.ts", "invocations"),
    ("typescript/src/decorator.ts", "registrationByModule"),
    ("typescript/src/error-code-registry.ts", "REGISTRY_SECRETS"),
    ("typescript/src/error-code-registry.ts", "AUTHORITY_SECRETS"),
    ("typescript/src/error-code-registry.ts", "ISSUED_TOKENS"),
    ("typescript/src/execution-lifetime.ts", "parents"),
    ("typescript/src/execution-lifetime.ts", "pendingExecutions"),
    ("typescript/src/execution-lifetime.ts", "callCleanup"),
    ("typescript/src/execution-lifetime.ts", "observations"),
    ("typescript/src/identity.ts", "trustedIdentities"),
    ("typescript/src/policy-evaluation.ts", "invocations"),
    ("typescript/src/schema/standard.ts", "declarations"),
    ("typescript/src/schema/standard.ts", "validated"),
    ("typescript/src/streaming.ts", "_warned"),
    # Caches, fixed lookup tables, and existing library extension registries.
    ("typescript/src/authorizer.ts", "VALID_HINTS"),
    ("typescript/src/decorator.ts", "KNOWN_MODULE_OPTION_KEYS"),
    ("typescript/src/error-code-registry.ts", "OFFICIAL_LAYER_IDS"),
    ("typescript/src/error-code-registry.ts", "OFFICIAL_RESERVED_ALL"),
    ("typescript/src/error-formatter.ts", "_registry"),
    ("typescript/src/governed.ts", "VALID_PHASE1_VERDICTS"),
    ("typescript/src/governed.ts", "VALID_PHASE2_VERDICTS"),
    ("typescript/src/governed.ts", "FORBIDDEN_MERGE_KEYS"),
    ("typescript/src/module.ts", "KNOWN_WIRE_KEYS"),
    ("typescript/src/policy.ts", "POLICY_KEYS"),
    ("typescript/src/policy.ts", "RULE_KEYS"),
    ("typescript/src/registry/registry.ts", "RESERVED_WORDS"),
    ("typescript/src/schema/applicators.ts", "compiledPatterns"),
    ("typescript/src/schema/extractor.ts", "_sorted"),
    ("typescript/src/schema/formats.ts", "collectedFormats"),
    ("typescript/src/schema/formats.ts", "NO_FORMATS"),
    ("typescript/src/schema/formats.ts", "DATA_KEYWORDS"),
    ("typescript/src/schema/formats.ts", "SUBSCHEMA_MAP_KEYWORDS"),
    ("typescript/src/schema/in-memory-ref-resolver.ts", "ANNOTATION_KEYS"),
    ("typescript/src/schema/in-memory-ref-resolver.ts", "CONTAINER_KEYS"),
    ("typescript/src/schema/in-memory-ref-resolver.ts", "UNEVALUATED_KEYS"),
    ("typescript/src/schema/loader-pure.ts", "sourceSchemas"),
    ("typescript/src/schema/loader-pure.ts", "artifactValidationSchemas"),
    ("typescript/src/schema/loader-pure.ts", "artifactValidation"),
    ("typescript/src/schema/loader-pure.ts", "nativeArtifactRoots"),
    ("typescript/src/schema/loader-pure.ts", "referenceContexts"),
    ("typescript/src/schema/loader-pure.ts", "standardReferenceContext"),
    ("typescript/src/schema/loader-pure.ts", "_refTargetCache"),
    ("typescript/src/schema/loader-pure.ts", "referenceEvaluations"),
    ("typescript/src/schema/loader-pure.ts", "NATIVE_SCHEMA_CHILDREN"),
    ("typescript/src/schema/loader-pure.ts", "NATIVE_SCHEMA_MAPS"),
    ("typescript/src/schema/loader-pure.ts", "NATIVE_COMBINATORS"),
    ("typescript/src/utils/normalize.ts", "SUPPORTED_LANGUAGES"),
    ("typescript/src/utils/redaction-rules.ts", "PROTECTED_LOG_FIELDS"),
}
RUST_ALLOWED: set[tuple[str, str]] = {
    ("rust/src/cancel.rs", "NEXT_EXECUTION"),
    ("rust/src/errors.rs", "NEXT_AUTHORITY_ID"),
    ("rust/src/registry/registry.rs", "NEXT_EXECUTION"),
    ("rust/src/internal_runtime.rs", "RUNTIME"),
    ("rust/src/internal_runtime.rs", "NO_RUNTIME"),
    ("rust/src/clock.rs", "PROCESS_MONOTONIC_ORIGIN"),
    ("rust/src/trace_context.rs", "TRACEPARENT_RE"),
    ("rust/src/trace_context.rs", "PARENT_ID_RE"),
    ("rust/src/observer.rs", "MONOTONIC_EPOCH"),
    ("rust/src/executor.rs", "VALIDATOR"),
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
    collections = r"new\s+(?:Map|Set|WeakMap|WeakSet)\b"
    typed_assignment = r"(?:[ \t]*:[^=;\n]+)?[ \t]*=\s*"
    patterns = {
        "module-level collection": rf"^(?:export[ \t]+)?const[ \t]+(\w+){typed_assignment}{collections}",
        "module-level mutable binding": r"^(?:export[ \t]+)?(?:let|var)[ \t]+(\w+)\b",
        "static mutable": (
            rf"^[ \t]*(?:(?:private|public|protected)[ \t]+)?static[ \t]+"
            rf"(?:readonly[ \t]+)?([\w#]+){typed_assignment}(?:{collections}|\[|\{{)"
        ),
    }
    for path in (root / "typescript/src").rglob("*.ts"):
        rel = path.relative_to(root).as_posix()
        text = path.read_text(encoding="utf-8", errors="ignore")
        for kind, pattern in patterns.items():
            for match in re.finditer(pattern, text, re.MULTILINE):
                line = text.count("\n", 0, match.start()) + 1
                findings.append(Finding(rel, line, match.group(1), kind))
    return [
        f for f in findings if (f.path, f.symbol) not in TS_ALLOWED
    ]


def _rust_findings(root: Path) -> list[Finding]:
    findings: list[Finding] = []
    declaration = re.compile(
        r"^[ \t]*(?:pub(?:\([^\n)]*\))?[ \t]+)?static[ \t]+(mut[ \t]+)?"
        r"(\w+)\s*:\s*([^=]+?)=",
        re.MULTILINE,
    )
    interior_mutability = re.compile(
        r"\b(?:OnceLock|LazyLock|OnceCell|LazyCell|Mutex|RwLock|Cell|RefCell|Atomic\w+)\b"
    )
    for path in (root / "rust/src").rglob("*.rs"):
        rel = path.relative_to(root).as_posix()
        text = path.read_text(encoding="utf-8", errors="ignore")
        for match in declaration.finditer(text):
            if not match.group(1) and not interior_mutability.search(match.group(3)):
                continue
            line = text.count("\n", 0, match.start()) + 1
            findings.append(Finding(rel, line, match.group(2), "static shared state"))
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
