"""Drive provider binding through real calls on the governed executor."""

from __future__ import annotations

from typing import Any

import pytest

from apcore import AllowAllAuthorizer, DenyAllAuthorizer, Executor, ModuleAnnotations, NoopAuditSink, Registry
from apcore.approval import InMemoryGovernedApprovalHandler
from apcore.errors import ModuleError
from conformance.canonical_fixtures import case_ids, load_fixture

MODULE_ID = "demo.target"
CASES = load_fixture("gate_provider_binding.json")["test_cases"]


class _DemoTarget:
    description = "Conformance target for explicit provider binding"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}

    def __init__(self, requires_approval: bool) -> None:
        self.annotations = ModuleAnnotations(requires_approval=requires_approval)
        self.dispatches = 0

    def execute(self, inputs: dict[str, Any], context: Any) -> dict[str, Any]:
        self.dispatches += 1
        return {"ok": True}


@pytest.mark.parametrize("case", CASES, ids=case_ids("gate_provider_binding.json"))
def test_gate_provider_binding(case: dict[str, Any]) -> None:
    setup, expected = case["setup"], case["expected"]
    authorizers = {"allow_all": AllowAllAuthorizer, "deny_all": DenyAllAuthorizer}
    authorizer = authorizers[setup["authorizer"]]() if setup["authorizer"] is not None else None
    decision = setup["approval_decision"]
    handler = InMemoryGovernedApprovalHandler(default_decision=decision) if decision is not None else None
    target = _DemoTarget(setup["requires_approval"])
    registry = Registry()
    registry.register(MODULE_ID, target)

    with Executor(
        registry, authorizer=authorizer, audit_sink=NoopAuditSink(), governed_approval_handler=handler
    ) as executor:
        if expected["call"] == "ok":
            assert executor.call(MODULE_ID, {}) == {"ok": True}
        else:
            with pytest.raises(ModuleError) as denied:
                executor.call(MODULE_ID, {})
            assert denied.value.code == expected["call"]
        assert target.dispatches == expected["dispatches"]
        state = executor.governance_state()
        for field, value in expected["governance"].items():
            assert getattr(state, field) == value, field
