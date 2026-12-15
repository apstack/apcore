"""Inspect the mandatory authorization and conditional approval stages."""

from __future__ import annotations

import pytest
from apcore import (
    APCore,
    APCoreOptions,
    Executor,
    GovernanceState,
    ModuleAnnotations,
)
from apcore.approval import InMemoryGovernedApprovalHandler
from apcore.authorizer import DenyAllAuthorizer
from apcore.pipeline import ExecutionStrategy

HOST_READ = ("system.manifest.fixture",)
HOST_CONTROL = (*HOST_READ, "system.control.fixture")


def _register_fixture_module(client: APCore, module_id: str, *, requires_approval: bool) -> None:
    def handler(inputs, ctx):  # pragma: no cover - never executed
        return {}

    handler.annotations = ModuleAnnotations(requires_approval=requires_approval)
    handler.description = "Host-supplied fixture module"
    handler.input_schema = {"type": "object"}
    handler.output_schema = {"type": "object"}
    client.registry.register_internal(module_id, handler)


def _client(
    module_ids: tuple[str, ...] = (),
    *,
    authorizer: DenyAllAuthorizer | None = None,
    approval_handler: InMemoryGovernedApprovalHandler | None = None,
) -> APCore:
    client = APCore(options=APCoreOptions(authorizer=authorizer, approval_handler=approval_handler))
    for module_id in module_ids:
        _register_fixture_module(client, module_id, requires_approval=module_id.startswith("system.control."))
    return client


class TestRegistrationObservations:
    def test_no_system_modules(self) -> None:
        state = _client().executor.governance_state()
        assert state.control_modules_registered is False
        assert state.read_modules_registered is False
        assert state.unprotected_control_surface is False

    def test_read_modules_only_is_not_a_control_surface(self) -> None:
        """A host with read-only modules has no control surface."""
        state = _client(HOST_READ).executor.governance_state()
        assert state.read_modules_registered is True
        assert state.control_modules_registered is False
        assert state.unprotected_control_surface is False

    def test_control_modules_default_to_fail_closed(self) -> None:
        client = _client(HOST_CONTROL)
        state = client.executor.governance_state()
        assert state.control_modules_registered is True
        assert state.read_modules_registered is True
        assert state.acl_configured is False
        assert state.policy_strict is True
        assert state.unprotected_control_surface is False


class TestFixedGovernanceWiring:
    def test_host_authorizer_configured_and_wired_on_governed_assembly(self) -> None:
        client = _client(HOST_CONTROL, authorizer=DenyAllAuthorizer())
        state = client.executor.governance_state()
        assert state.governed_assembly is True
        assert state.acl_configured is True
        assert state.builtin_acl_gate_wired is True
        assert state.unprotected_control_surface is False

    def test_internal_strategy_cannot_omit_either_governance_stage(self) -> None:
        client = _client(HOST_CONTROL)
        with pytest.raises(TypeError, match="strategy"):
            Executor(client.registry, strategy="internal")
        state = client.executor.governance_state()
        assert state.builtin_acl_gate_wired and state.builtin_approval_gate_wired

    def test_custom_step_cannot_impersonate_a_governance_stage(self) -> None:
        from apcore.builtin_steps import BuiltinACLCheck

        client = _client(HOST_CONTROL)
        strategy = ExecutionStrategy("lookalike", [BuiltinACLCheck()], validate_dependencies=False)
        with pytest.raises(TypeError, match="strategy"):
            Executor(client.registry, strategy=strategy)


class TestApprovalGateIsPerModuleConditional:
    """PROTOCOL_SPEC 6.6.5.1.1 -- the two gates are not symmetric.

    ``acl_check`` evaluates every call. ``approval_gate`` returns before
    consulting the handler when the module does not need approval, so a wired
    gate plus a handler gates nothing for an unannotated control module.
    """

    def test_unannotated_control_module_makes_the_surface_unprotected(self) -> None:
        client = _client(HOST_CONTROL, approval_handler=InMemoryGovernedApprovalHandler())
        _register_fixture_module(client, "system.control.custom_thing", requires_approval=False)

        state = client.executor.governance_state()
        assert state.approval_handler_configured is True
        assert state.builtin_approval_gate_wired is True
        assert state.all_control_modules_require_approval is False
        # The v1.15.0 formula answered False here -- a gate that is not there.
        assert state.unprotected_control_surface is True

    def test_strict_policy_does_not_gate_an_unannotated_module(self) -> None:
        client = _client(HOST_CONTROL)
        _register_fixture_module(client, "system.control.custom_thing", requires_approval=False)
        executor = client.executor

        state = executor.governance_state()
        assert state.policy_strict is True
        assert state.all_control_modules_require_approval is False
        assert state.unprotected_control_surface is True

    def test_all_annotated_with_handler_is_gated(self) -> None:
        client = _client(HOST_CONTROL, approval_handler=InMemoryGovernedApprovalHandler())
        _register_fixture_module(client, "system.control.custom_thing", requires_approval=True)

        state = client.executor.governance_state()
        assert state.all_control_modules_require_approval is True
        assert state.unprotected_control_surface is False


class TestAccessorContract:
    def test_is_a_pure_read(self) -> None:
        """6.6.5.3: never enforces, warns, throws or mutates."""
        executor = _client(HOST_CONTROL).executor
        first = executor.governance_state()
        second = executor.governance_state()
        assert first == second

    def test_is_live_not_cached(self) -> None:
        client = _client(HOST_READ)
        before = client.executor.governance_state()
        _register_fixture_module(client, "system.control.custom_thing", requires_approval=True)
        after = client.executor.governance_state()

        assert before.control_modules_registered is False
        assert after.control_modules_registered is True

    def test_returns_booleans_only(self) -> None:
        """6.6.5.3 constraint 4: no ACL object, handler or policy leaks out."""
        state = _client(HOST_CONTROL).executor.governance_state()
        assert isinstance(state, GovernanceState)
        for field, value in vars(state).items():
            assert isinstance(value, bool), f"{field} is {type(value).__name__}, not bool"
