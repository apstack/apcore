"""Pin the Core process-global-state boundary.

The allowlist in `conformance/check_global_state.py` is the written inventory of
process-wide mutable state. A new class-level registry or `static` cache must be
either removed or added there with a SCOPE.md justification.
"""

from __future__ import annotations

from pathlib import Path

from conformance.check_global_state import audit

ROOT = Path(__file__).resolve().parents[1]


def test_global_state_audit_is_clean() -> None:
    findings = audit(ROOT)
    assert findings == [], "\n".join(
        f"{f.path}:{f.line}: {f.symbol} ({f.kind})" for f in findings
    )


def test_rejects_new_typescript_module_state_and_rust_atomics(tmp_path: Path) -> None:
    sources = {
        "typescript/src/state.ts": (
            "const calls = new WeakMap<object, string>();\n"
            "export const config: Map<string, string> = new Map();\n"
            "let sequence = 0;\n"
            "export class Runner {\n  private static readonly labels: Set<string> = new Set();\n}\n"
        ),
        "rust/src/state.rs": (
            "static NEXT_CALL: std::sync::atomic::AtomicU64 = AtomicU64::new(1);\n"
            "pub(crate) static mut IS_READY: bool = false;\n"
            "static VERSION: &str = \"0.35\";\n"
        ),
    }
    for name, source in sources.items():
        path = tmp_path / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source, encoding="utf-8")

    assert [(item.symbol, item.line) for item in audit(tmp_path)] == [
        ("NEXT_CALL", 1), ("IS_READY", 2), ("calls", 1), ("config", 2), ("sequence", 3), ("labels", 5),
    ]
