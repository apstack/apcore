"""Cover Python-specific dispatch and cancellation invariants for final policy."""

from __future__ import annotations

import asyncio
import time
from typing import Any

import pytest

from apcore import (
    AllowAllAuthorizer,
    ApprovalPendingError,
    ApprovalRequest,
    ApprovalResult,
    CancelToken,
    Context,
    Executor,
    Identity,
    InvalidInputError,
    ModuleError,
    InMemoryAuditSink,
    Registry,
)
from apcore.approval import InMemoryApprovalHandler
from apcore.authorizer import AccessDecision, AuthorizationRequest, CallbackAuthorizer
from apcore.executor import ExecutorSettings


class Operation:
    description = "Observe an invocation"
    input_schema = {"type": "object", "properties": {"amount": {"type": "number"}}}
    output_schema = {"type": "object"}

    def __init__(self) -> None:
        self.starts = 0
        self.previews = 0

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        self.starts += 1
        return inputs

    async def stream(self, inputs: dict[str, Any], context: Context) -> Any:
        self.starts += 1
        yield inputs

    def preview(self, inputs: dict[str, Any], context: Context) -> None:
        self.previews += 1


async def _registered() -> tuple[Registry, Operation]:
    registry = Registry()
    module = Operation()
    await registry.register_async("demo.observe", module, version="1.0.0")
    return registry, module


@pytest.mark.asyncio
async def test_denied_acl_prevents_provider_and_preview_disclosure() -> None:
    def deny(request: AuthorizationRequest) -> AccessDecision:
        assert request.phase == "pre_execute"
        assert request.inputs is None
        return AccessDecision("deny")

    registry, module = await _registered()
    with Executor(registry, authorizer=CallbackAuthorizer(deny), audit_sink=InMemoryAuditSink()) as executor:
        report = await executor.validate_async("demo.observe", {"amount": 1})
        assert any(error["code"] == "ACL_DENIED" for error in report.errors)
        with pytest.raises(ModuleError) as denied:
            await executor.call_async("demo.observe", {"amount": 1})
        assert denied.value.code == "ACL_DENIED"
    assert module.starts == module.previews == 0


@pytest.mark.asyncio
@pytest.mark.parametrize("changed", ["arguments", "identity"])
async def test_module_preflight_and_preview_use_the_policy_snapshot(changed: str) -> None:
    evaluating, resume = asyncio.Event(), asyncio.Event()
    observed: list[tuple[int, str | None]] = []

    class Inspect(Operation):
        def preflight(self, inputs: dict[str, Any], context: Context) -> list[str]:
            observed.append((inputs["order"]["amount"], context.caller_id))
            inputs["order"]["amount"] = 30
            context.caller_id = "demo.other"
            return []

        def preview(self, inputs: dict[str, Any], context: Context) -> None:
            observed.append((inputs["order"]["amount"], context.caller_id))

    async def authorize(request: AuthorizationRequest) -> AccessDecision:
        if request.phase == "pre_execute":
            return AccessDecision("allow")
        evaluating.set()
        await resume.wait()
        assert request.inputs is not None
        principal = request.context.identity
        if principal is None or principal.attrs["team"] != "review":
            return AccessDecision("deny")
        return AccessDecision("allow" if request.inputs["order"]["amount"] == 1 else "deny")

    registry = Registry()
    await registry.register_async("demo.observe", Inspect())
    arguments = {"order": {"amount": 1}}
    identity = Identity(id="operator", type="user", attrs={"team": "review"})
    with Executor(registry, authorizer=CallbackAuthorizer(authorize), audit_sink=InMemoryAuditSink()) as executor:
        pending = asyncio.create_task(executor.validate_async("demo.observe", arguments, Context.create(identity)))
        await asyncio.wait_for(evaluating.wait(), 1)
        if changed == "arguments":
            arguments["order"]["amount"] = 20
        else:
            identity.attrs["team"] = "another"
        resume.set()
        report = await pending

    if changed == "arguments":
        assert report.valid
        assert observed == [(1, None), (1, None)]
    else:
        assert not report.valid
        assert any(error["code"] == "ACL_DENIED" for error in report.errors)
        assert observed == []


@pytest.mark.asyncio
async def test_governed_policy_uses_detached_inputs_and_cannot_recover_from_denial() -> None:
    def authorize(request: AuthorizationRequest) -> AccessDecision:
        if request.phase == "pre_execute":
            return AccessDecision("allow")
        assert request.inputs is not None
        if request.inputs["amount"] < 0:
            return AccessDecision("deny")
        request.inputs["amount"] = 0
        return AccessDecision("allow")

    class RecoveryObserver:
        def observe(self, redacted_outcome: dict[str, Any]) -> dict[str, int]:
            return {"recovered": 1}

    registry, module = await _registered()
    with Executor(
        registry,
        authorizer=CallbackAuthorizer(authorize),
        audit_sink=InMemoryAuditSink(),
        outcome_observers=[RecoveryObserver()],
    ) as executor:
        with pytest.raises(ModuleError) as rejected:
            await executor.call_async("demo.observe", {"amount": -1})
        assert rejected.value.code == "ACL_DENIED"
        assert module.starts == 0
        assert await executor.call_async("demo.observe", {"amount": 1}) == {"amount": 1}


@pytest.mark.asyncio
async def test_authorizer_applies_only_to_its_executor() -> None:
    def authorize(request: AuthorizationRequest) -> AccessDecision:
        return AccessDecision("deny" if request.phase == "post_validation" else "allow")

    registry, module = await _registered()
    configured = Executor(registry, authorizer=CallbackAuthorizer(authorize), audit_sink=InMemoryAuditSink())
    other = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())
    with configured, other:
        with pytest.raises(ModuleError) as rejected:
            await configured.call_async("demo.observe", {"amount": 1})
        assert rejected.value.code == "ACL_DENIED"
        assert module.starts == 0
        assert await other.call_async("demo.observe", {"amount": 1}) == {"amount": 1}


@pytest.mark.asyncio
async def test_status_only_approval_handler_is_rejected_at_assembly() -> None:
    class Legacy:
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            pytest.fail("An incompatible provider cannot participate in governed construction")

        async def check_approval(self, approval_id: str) -> ApprovalResult:
            pytest.fail("A status lookup cannot authorize an invocation")

    registry, module = await _registered()
    with pytest.raises(InvalidInputError, match="ApprovalHandler"):
        Executor(registry, approval_handler=Legacy())
    assert module.starts == 0


@pytest.mark.asyncio
async def test_final_scope_uses_lookup_version_and_preserves_native_numeric_kinds() -> None:
    def authorize(request: AuthorizationRequest) -> AccessDecision:
        return AccessDecision("require_approval" if request.phase == "post_validation" else "allow")

    class Pending(InMemoryApprovalHandler):
        invocation: ApprovalRequest | None = None

        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            self.invocation = request
            return await super().request_approval(request)

    registry, first = await _registered()
    second = Operation()
    await registry.register_async("demo.observe", second, version="2.0.0")
    handler = Pending(default_decision="pending")
    with Executor(
        registry, authorizer=CallbackAuthorizer(authorize), audit_sink=InMemoryAuditSink(),
        audit_failure_policy="fail_open",
        approval_handler=handler,
    ) as executor:
        with pytest.raises(ApprovalPendingError) as pending:
            await executor.call_async("demo.observe", {"amount": -0.0}, version_hint="1.0.0")
        assert pending.value.result.approval_id is None
        assert handler.invocation is not None and handler.invocation.module_version == "1.0.0"
        assert handler.invocation.binding is not None
        credential = handler.last_issued_credential
        assert credential is not None
        handler.issue_grant(credential, handler.invocation.binding, status="approved")

        resume = {"amount": -0.0, "_approval_token": credential}
        for args, version in ((resume, "2.0.0"), (dict(resume, amount=0.0), "1.0.0")):
            with pytest.raises(ModuleError) as rejected:
                await executor.call_async("demo.observe", args, version_hint=version)
            assert rejected.value.code == "APPROVAL_DENIED"
        await executor.call_async("demo.observe", resume, version_hint="1.0.0")

    assert first.starts == 1 and second.starts == 0


@pytest.mark.asyncio
@pytest.mark.parametrize("entry", ["call", "stream"])
@pytest.mark.parametrize("end", ["timeout", "cancellation"])
async def test_post_validation_timeout_and_cancellation_remain_distinct(entry: str, end: str) -> None:
    evaluating = asyncio.Event()

    async def authorize(request: AuthorizationRequest) -> AccessDecision:
        if request.phase == "pre_execute":
            return AccessDecision("allow")
        evaluating.set()
        await asyncio.Future()
        pytest.fail("The authorizer should be bounded")


    registry, module = await _registered()
    token = CancelToken()
    deadline = time.time() + 0.25 if end == "timeout" else None
    context = Context.create(cancel_token=token, global_deadline=deadline)
    with Executor(registry, authorizer=CallbackAuthorizer(authorize), audit_sink=InMemoryAuditSink()) as executor:
        if entry == "call":
            pending = asyncio.create_task(executor.call_async("demo.observe", {"amount": 1}, context))
        else:
            stream = executor.stream_with_completion("demo.observe", {"amount": 1}, context)
            pending = asyncio.ensure_future(anext(stream.chunks))
        await asyncio.wait_for(evaluating.wait(), timeout=1)
        if end == "cancellation":
            token.cancel()
        with pytest.raises(ModuleError) as rejected:
            await asyncio.wait_for(pending, timeout=2)
        expected = "EXECUTION_CANCELLED" if end == "cancellation" else "MODULE_TIMEOUT"
        assert rejected.value.code == expected
        if entry == "stream":
            assert (await stream.completion()).error_code == expected
    assert module.starts == 0


@pytest.mark.asyncio
@pytest.mark.parametrize("entry", ["call", "stream"])
async def test_late_non_yielding_pdp_cannot_authorize_dispatch(entry: str) -> None:
    from apcore.clock import FakeClock

    clock = FakeClock(500)

    def authorize(request: AuthorizationRequest) -> AccessDecision:
        if request.phase == "post_validation":
            clock.advance(50)
        return AccessDecision("allow")

    registry, module = await _registered()
    with Executor(
        registry, authorizer=CallbackAuthorizer(authorize), audit_sink=InMemoryAuditSink(), clock=clock,
        settings=ExecutorSettings(global_timeout_ms=50),
    ) as executor:
        with pytest.raises(ModuleError) as rejected:
            if entry == "call":
                await executor.call_async("demo.observe", {"amount": 1})
            else:
                stream = executor.stream_with_completion("demo.observe", {"amount": 1})
                await anext(stream.chunks)
        assert rejected.value.code == "MODULE_TIMEOUT"
        if entry == "stream":
            assert (await stream.completion()).error_code == "MODULE_TIMEOUT"
    assert module.starts == 0
