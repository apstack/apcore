"""Drive startup and governance observations through the fixed governed Executor."""

from __future__ import annotations

from typing import Any

import pytest

from apcore import AllowAllAuthorizer, DenyAllAuthorizer, ExecutionPolicy, Executor, ModuleAnnotations, NoopAuditSink, Registry
from apcore.approval import InMemoryGovernedApprovalHandler
from apcore.errors import ModuleError
from conformance.canonical_fixtures import case_ids, load_fixture

_STATE_CASES = load_fixture("governance_state.json")["test_cases"]
_STARTUP_REPORT_FIXTURE = load_fixture("approval_startup_report.json")


class _NeverCalledHandler(InMemoryGovernedApprovalHandler):
    async def request_approval(self, request: Any) -> Any:
        pytest.fail("Reading governance state must not request approval")


def _register_control(registry: Registry, module_id: str, requires_approval: bool) -> None:
    def handler(inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
        pytest.fail("Reading governance state must not execute a module")

    handler.annotations = ModuleAnnotations(requires_approval=requires_approval)
    handler.description = "Conformance control module"
    handler.input_schema = {"type": "object"}
    handler.output_schema = {"type": "object"}
    registry.register_internal(module_id, handler)


@pytest.mark.parametrize("case", _STATE_CASES, ids=case_ids("governance_state.json"))
def test_governance_state(case: dict[str, Any]) -> None:
    setup = case["setup"]
    registry = Registry()
    for entry in setup["control_modules"]:
        _register_control(registry, entry["module_id"], entry["requires_approval"])
    if setup["read_modules"]:
        _register_control(registry, "system.health.summary", False)

    with Executor(
        registry,
        authorizer=DenyAllAuthorizer() if setup["authorizer_attached"] else None,
        governed_approval_handler=_NeverCalledHandler() if setup["approval_handler_attached"] else None,
    ) as executor:
        state = executor.governance_state()
        for field, value in case["expected"].items():
            assert getattr(state, field) == value, field
        assert executor.governance_state() == state


@pytest.mark.parametrize("case", _STARTUP_REPORT_FIXTURE["test_cases"], ids=case_ids("approval_startup_report.json"))
def test_approval_startup_report(case: dict[str, Any]) -> None:
    dispatched: list[str] = []

    class Target:
        description = "Conformance approval module"
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}

        def __init__(self, module_id: str, requires_approval: bool) -> None:
            self.module_id = module_id
            self.annotations = ModuleAnnotations(requires_approval=requires_approval)

        def execute(self, inputs: dict[str, Any], context: Any) -> dict[str, Any]:
            dispatched.append(self.module_id)
            return {}

    registry = Registry()
    for entry in _STARTUP_REPORT_FIXTURE["modules"]:
        module_id = entry["module_id"]
        registry.register(
            module_id,
            Target(module_id, entry["live_approval"]),
            metadata={
                "annotations": {
                    "requires_approval": entry["declared_approval"],
                    "discoverable": entry["discoverable"],
                }
            },
        )

    expected = case["expected"]
    with Executor(
        registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(),
        policy=ExecutionPolicy.from_dict(case["policy"]),
    ) as executor:
        assert executor.ungated_approval_modules() == expected["ungated_modules"]
        for module_id, required in expected["approval_required"].items():
            report = executor.validate(module_id, {})
            assert report.valid and report.requires_approval == required, module_id
        for module_id, outcome in expected["calls"].items():
            if outcome == "ok":
                assert executor.call(module_id, {}) == {}
            else:
                with pytest.raises(ModuleError) as denied:
                    executor.call(module_id, {})
                assert denied.value.code == outcome, module_id
        assert dispatched == expected["dispatched_modules"]


def test_accessor_reflects_a_later_approval_binding() -> None:
    registry = Registry()
    _register_control(registry, "system.control.reload_module", True)
    with Executor(registry) as executor:
        before = executor.governance_state()
        executor.bind_governed_approval_handler(_NeverCalledHandler())
        after = executor.governance_state()

    assert before.approval_handler_configured is False
    assert after.approval_handler_configured is True
