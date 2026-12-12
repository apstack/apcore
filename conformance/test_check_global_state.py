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
