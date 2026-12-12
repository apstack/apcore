"""Governed provider wiring remains fixed after executor assembly."""

from __future__ import annotations

from typing import Any

import pytest

from apcore import AllowAllAuthorizer, Executor, ModuleAnnotations, NoopAuditSink, Registry
from apcore.approval import InMemoryGovernedApprovalHandler
from apcore.authorizer import DenyAllAuthorizer
from apcore.builtin_steps import build_standard_strategy
from apcore.errors import ACLDeniedError, ApprovalDeniedError


class _Target:
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}

    def __init__(self, *, requires_approval: bool) -> None:
        self.annotations = ModuleAnnotations(requires_approval=requires_approval)
        self.starts = 0

    def execute(self, inputs: dict[str, Any], context: Any) -> dict[str, Any]:
        self.starts += 1
        return {"ok": True}


def _registered(requires_approval: bool = False) -> tuple[Registry, _Target]:
    registry = Registry()
    target = _Target(requires_approval=requires_approval)
    registry.register("demo.target", target)
    return registry, target


@pytest.mark.parametrize("option", ["acl", "approval_handler", "policy_evaluator", "strategy"])
def test_legacy_options_are_rejected(option: str) -> None:
    registry, _ = _registered()
    with pytest.raises(TypeError, match=option):
        Executor(registry, **{option: object()})


def test_an_executor_cannot_import_the_standalone_strategys_providers() -> None:
    registry, target = _registered()
    strategy = build_standard_strategy(registry=registry)
    with pytest.raises(TypeError, match="strategy"):
        Executor(registry, strategy=strategy)
    executor = Executor(registry, audit_sink=NoopAuditSink())
    with pytest.raises(ACLDeniedError):
        executor.call("demo.target", {})
    assert target.starts == 0
    assert not executor.governance_state().acl_configured
    assert executor.governance_state().builtin_acl_gate_wired


def test_authorizers_are_isolated_across_executors_using_the_same_registry() -> None:
    registry, target = _registered()
    with (
        Executor(registry, authorizer=DenyAllAuthorizer(), audit_sink=NoopAuditSink()) as denied,
        Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink()) as allowed,
    ):
        assert allowed.call("demo.target", {}) == {"ok": True}
        with pytest.raises(ACLDeniedError):
            denied.call("demo.target", {})
        assert denied.governance_state().acl_configured
        assert allowed.governance_state().acl_configured
        assert target.starts == 1


@pytest.mark.parametrize("strategy", ["internal", "testing", "performance"])
def test_rejected_per_call_overrides_leave_approval_enforced(strategy: str) -> None:
    registry, target = _registered(requires_approval=True)
    with Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink()) as executor:
        with pytest.raises(TypeError, match="strategy"):
            executor.call_with_trace("demo.target", {}, strategy=strategy)
        with pytest.raises(ApprovalDeniedError):
            executor.call_with_trace("demo.target", {})
    assert target.starts == 0


def test_approval_binding_cannot_replace_an_existing_provider() -> None:
    registry, target = _registered(requires_approval=True)
    rejecting = InMemoryGovernedApprovalHandler(default_decision="rejected")
    with Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink()) as executor:
        executor.bind_governed_approval_handler(rejecting)
        with pytest.raises(ValueError, match="already has an approval handler"):
            executor.bind_governed_approval_handler(InMemoryGovernedApprovalHandler())
        with pytest.raises(ApprovalDeniedError):
            executor.call("demo.target", {})
        assert executor.governance_state().approval_handler_configured
    assert target.starts == 0
