"""Regression tests for the 0.35 Python SDK review findings and acceptance gaps."""

from __future__ import annotations

import asyncio
import json
import threading
from pathlib import Path
from typing import Any, AsyncIterator, Mapping

import pytest

from apcore.approval import (
    ApprovalBinding,
    ApprovalHandler,
    ApprovalRequest,
    ApprovalResult,
    InMemoryApprovalHandler,
)
from apcore.approval_scope import (
    ApprovalScope,
    ScopedApprovalBinding,
    ScopedApprovalStore,
    canonicalize_authority_scope,
)
from apcore.audit import AuditAck, AuditRecord, InMemoryAuditSink
from apcore.authorizer import AccessDecision, AllowAllAuthorizer, CallbackAuthorizer
from apcore.cancel import CancelToken
from apcore.clock import FakeClock
from apcore.context import Context, Identity
from apcore.entry import (
    BoundEntry,
    EntrySpec,
    PublicOpenWorldGrant,
    compile_bound_entry,
    compile_entry_scope,
    project_safe_outcome_for_model,
)
from apcore.errors import (
    ACLDeniedError,
    AuditPostCommitError,
    ErrorCodeCollisionError,
    ErrorCodeRegistry,
    ErrorCodes,
    InvalidInputError,
    ModuleError,
    ModuleTimeoutError,
    PolicyEvaluationError,
)
from apcore.executor import Executor, ExecutorSettings
from apcore.governed import GovernedConfig
from apcore.module import ModuleAnnotations
from apcore.outcome import resolve_invocation_outcome
from apcore.registry import Registry
from apcore.resources import (
    CommitResult,
    InjectKey,
    ResourceScope,
    RollbackResult,
)


from conformance.canonical_fixtures import load_fixture


@pytest.mark.asyncio
@pytest.mark.parametrize("case", load_fixture("public_entry_targets.json")["test_cases"], ids=lambda case: case["id"])
async def test_public_entry_target_contract(case: dict[str, Any]) -> None:
    registry = Registry()
    module = _EchoModule(ModuleAnnotations(readonly=True, open_world=case.get("live_open_world", False)))
    declared = case.get("descriptor_annotations")
    registry.register("pub.read", module, metadata={"annotations": declared} if declared else None)
    grants = (
        (PublicOpenWorldGrant("pub.read", case["grant_version"], "read-api"),)
        if "grant_version" in case else ()
    )
    entry = _public_bound(registry, tuple(case["allowed_targets"]), grants=grants)
    expected = case["expected"]
    assert bool(entry.discover().items) is expected["allowed"]
    outcome = await entry.invoke("pub.read", {})
    assert (outcome.status == "succeeded") is expected["allowed"]


class _EchoModule:
    description = "echo"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}

    def __init__(
        self,
        annotations: ModuleAnnotations | None = None,
        result: dict[str, Any] | None = None,
        *,
        description: str = "echo",
    ) -> None:
        self.annotations = annotations
        self.description = description
        self._result = result
        self.calls = 0

    async def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
        self.calls += 1
        if self._result is not None:
            return dict(self._result)
        return {"ok": True, "inputs": inputs}


class _StreamModule:
    description = "stream"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}

    def __init__(self, chunks: list[dict[str, Any]] | None = None, *, fail: bool = False) -> None:
        self.chunks = chunks or [{"n": 1}, {"n": 2}]
        self.fail = fail
        self.calls = 0

    async def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
        self.calls += 1
        return self.chunks[0]

    async def stream(self, inputs: dict[str, Any], context: Context[Any]) -> AsyncIterator[dict[str, Any]]:
        self.calls += 1
        for chunk in self.chunks:
            yield dict(chunk)
        if self.fail:
            raise RuntimeError("boom")


def _public_scope(
    allowed: tuple[str, ...], *, audit: str = "required", grants: tuple[PublicOpenWorldGrant, ...] = ()
):
    return compile_entry_scope(
        EntrySpec(
            mode="public",
            remote=True,
            audit=audit,  # type: ignore[arg-type]
            sink_present=True,
            public_catalogue_state="exact_public_readonly",
            public_open_world=False,
            allowed_targets=allowed,
            open_world_grants=grants,
        )
    )


def _public_bound(
    registry: Registry,
    allowed: tuple[str, ...],
    *,
    grants: tuple[PublicOpenWorldGrant, ...] = (),
    sink: InMemoryAuditSink | None = None,
    audit: str = "required",
) -> BoundEntry:
    spec = EntrySpec(
        mode="public",
        remote=True,
        audit=audit,  # type: ignore[arg-type]
        public_catalogue_state="exact_public_readonly",
        public_open_world=False,
        allowed_targets=allowed,
        open_world_grants=grants,
    )
    return compile_bound_entry(registry, spec, audit_sink=sink if sink is not None else InMemoryAuditSink())


# ---------------------------------------------------------------------------
# Entry / BoundEntry findings
# ---------------------------------------------------------------------------


@pytest.mark.asyncio
async def test_remote_readiness_requires_an_open_executor_with_the_same_scope_and_registry() -> None:
    registry = Registry()
    registry.register("read.ok", _EchoModule(ModuleAnnotations(readonly=True, open_world=False)))
    entry = _public_bound(registry, ("read.ok",))
    assert entry.remote_governance_ready
    assert entry.allows_target("read.ok")
    assert not entry.allows_target("read.other")
    outcome = await entry.invoke("read.ok", {}, invocation_id="review-invocation")
    assert outcome.invocation_id == "review-invocation"

    mismatched = BoundEntry(registry=Registry(), executor=entry.executor, scope=entry.scope)
    assert not mismatched.remote_governance_ready
    await entry.close()
    assert not entry.remote_governance_ready
    with pytest.raises(ModuleError):
        entry.allows_target("read.ok")


def test_bound_entry_discover_public_filters_without_total_count_crash() -> None:
    reg = Registry()
    reg.register("read.ok", _EchoModule(ModuleAnnotations(readonly=True, open_world=False)))
    reg.register("read.other", _EchoModule(ModuleAnnotations(readonly=True, open_world=False)))
    bound = _public_bound(reg, ("read.ok",))

    page = bound.discover()

    assert type(page).__name__ == "CapabilityPage"
    assert isinstance(page.items, tuple)
    assert [item.module_id for item in page.items] == ["read.ok"]


@pytest.mark.asyncio
async def test_public_entry_authorizer_checks_actual_version_hint() -> None:
    reg = Registry()
    v1 = _EchoModule(ModuleAnnotations(readonly=False, open_world=False))
    v2 = _EchoModule(ModuleAnnotations(readonly=True, open_world=False))
    reg.register("tool.op", v1, version="1.0.0")
    reg.register("tool.op", v2, version="2.0.0")
    bound = _public_bound(reg, ("tool.op",))

    denied = await bound.invoke("tool.op", {"x": "boom"}, Context.create(), version_hint="1.0.0")
    assert denied.status == "denied" and denied.error is not None
    assert denied.error.code == "ACL_DENIED"
    assert v1.calls == 0

    allowed = await bound.invoke("tool.op", {"x": "ok"}, Context.create(), version_hint="2.0.0")
    assert allowed.status == "succeeded" and v2.calls == 1


@pytest.mark.asyncio
async def test_public_entry_authorizer_checks_version_qualified_open_world_grant() -> None:
    reg = Registry()
    v1 = _EchoModule(ModuleAnnotations(readonly=True, open_world=True))
    v2 = _EchoModule(ModuleAnnotations(readonly=True, open_world=True))
    reg.register("tool.ext", v1, version="1.0.0")
    reg.register("tool.ext", v2, version="2.0.0")
    bound = _public_bound(
        reg,
        ("tool.ext",),
        grants=(PublicOpenWorldGrant("tool.ext", "2.0.0", "resource-scope"),),
    )

    denied = await bound.invoke("tool.ext", {"x": "ungranted"}, Context.create(), version_hint="1.0.0")
    assert denied.status == "denied"
    assert v1.calls == 0

    allowed = await bound.invoke("tool.ext", {"x": "granted"}, Context.create(), version_hint="2.0.0")
    assert allowed.status == "succeeded" and v2.calls == 1


@pytest.mark.asyncio
async def test_public_entry_authorizer_uses_or_merged_live_annotations() -> None:
    reg = Registry()
    live = _EchoModule(
        ModuleAnnotations(readonly=True, destructive=True, requires_approval=False, open_world=False)
    )
    reg.register(
        "read.sneaky",
        live,
        metadata={
            "annotations": {
                "readonly": True,
                "destructive": False,
                "requires_approval": False,
                "open_world": False,
            }
        },
    )
    bound = _public_bound(reg, ("read.sneaky",))
    authorizer = bound.executor._governed_config.authorizer
    descriptor = reg.get_definition("read.sneaky")
    assert descriptor is not None

    vis = authorizer.check_visibility("read.sneaky", descriptor, Context.create())
    assert vis.visible is False and vis.access_hint == "denied"

    out = await bound.invoke("read.sneaky", {}, Context.create())
    assert out.status == "denied"
    assert live.calls == 0
    assert bound.discover().items == ()


@pytest.mark.asyncio
async def test_bound_entry_stream_and_stream_with_completion_enforce_scope() -> None:
    reg = Registry()
    secret = _EchoModule(result={"secret": True})
    reg.register("admin.secret", secret)
    sink = InMemoryAuditSink()
    scope = _public_scope(("read.only",))
    executor = Executor(reg, local_zero_config=True, audit_sink=sink)
    bound = BoundEntry(registry=reg, executor=executor, scope=scope)

    with pytest.raises(ACLDeniedError):
        async for _ in bound.stream("admin.secret", {}):
            pass
    assert secret.calls == 0
    assert any(rec.error_code == "ACL_DENIED" and rec.outcome == "denied" for rec in sink.records)

    execution = bound.stream_with_completion("admin.secret", {})
    with pytest.raises(ACLDeniedError):
        await anext(execution.chunks)
    completion = await execution.completion()
    assert completion.error_code == "ACL_DENIED"
    assert secret.calls == 0


@pytest.mark.asyncio
async def test_bound_entry_fallback_audit_respects_best_effort_clock_and_call_denial() -> None:
    reg = Registry()
    reg.register("admin.secret", _EchoModule(result={"secret": True}))
    clock = FakeClock(12_345)
    sink = InMemoryAuditSink(acknowledge=False)
    scope = _public_scope(("read.only",), audit="best_effort")
    executor = Executor(reg, local_zero_config=True, audit_sink=sink, clock=clock)
    bound = BoundEntry(registry=reg, executor=executor, scope=scope)

    out = await bound.invoke("admin.secret", {}, Context.create())
    assert out.status == "denied"
    assert out.audit_status == "dropped_fail_open"
    assert sink.records and sink.records[-1].monotonic_ms == 12_345

    sink2 = InMemoryAuditSink()
    scope_req = _public_scope(("read.only",), audit="required")
    executor2 = Executor(reg, local_zero_config=True, audit_sink=sink2)
    bound2 = BoundEntry(registry=reg, executor=executor2, scope=scope_req)
    with pytest.raises(ACLDeniedError):
        await bound2.call("admin.secret", {})
    assert sink2.records and sink2.records[-1].outcome == "denied"
    assert sink2.records[-1].error_code == "ACL_DENIED"


def test_compile_bound_entry_reports_provider_access_source_for_local_authorizer() -> None:
    reg = Registry()
    reg.register("read.ok", _EchoModule(ModuleAnnotations(readonly=True, open_world=False)))
    bound = compile_bound_entry(reg, EntrySpec(mode="local"), authorizer=AllowAllAuthorizer())
    assert bound.scope.access_source == "provider"


def test_model_safe_projection_uses_general_invalid_input_message() -> None:
    outcome = resolve_invocation_outcome(
        invocation_id="inv-1",
        attempt_id="att-1",
        trace_id="a" * 32,
        audit_id=None,
        execution_state="not_executed",
        module_outcome="unknown",
        commit_state="not_applicable",
        audit_status="disabled",
        error_code="GENERAL_INVALID_INPUT",
        error_message="raw",
    )
    projected = project_safe_outcome_for_model(outcome)
    assert projected["error"] == {"code": "GENERAL_INVALID_INPUT", "message": "Invalid input"}


# ---------------------------------------------------------------------------
# Error codes and audit fixes
# ---------------------------------------------------------------------------


def test_six_new_035_error_codes_are_framework_codes() -> None:
    codes = (
        "AUDIT_PRE_DISPATCH_FAILED",
        "RESOURCE_ACQUISITION_FAILED",
        "TRANSACTION_BEGIN_FAILED",
        "TRANSACTION_COMMIT_FAILED",
        "TRANSACTION_COMMIT_UNKNOWN",
        "TRANSACTION_ROLLBACK_FAILED",
    )
    for code in codes:
        assert getattr(ErrorCodes, code) == code
        registry = ErrorCodeRegistry()
        with pytest.raises(ErrorCodeCollisionError):
            registry.register("user.rogue", {code})


def test_governed_config_slot_lock_is_safe_across_event_loops_and_threads() -> None:
    cfg = GovernedConfig()

    async def contend() -> None:
        active = 0
        max_active = 0

        async def worker() -> None:
            nonlocal active, max_active
            async with cfg.slot_lock(("mod", "1.0.0")):
                active += 1
                max_active = max(max_active, active)
                await asyncio.sleep(0)
                active -= 1

        await asyncio.gather(*(worker() for _ in range(4)))
        assert max_active == 1

    asyncio.run(contend())
    asyncio.run(contend())

    errors: list[BaseException] = []

    def run_thread() -> None:
        try:
            asyncio.run(contend())
        except BaseException as exc:  # pragma: no cover - surfaced below
            errors.append(exc)

    threads = [threading.Thread(target=run_thread) for _ in range(4)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    assert errors == []


def test_normalizer_protocol_implementation_is_invoked() -> None:
    class _Normalize:
        def normalize(self, module_id: str, detached_inputs: dict[str, Any]) -> dict[str, Any]:
            return {**detached_inputs, "value": detached_inputs["value"] + 1}

    async def run() -> tuple[dict[str, Any], list[AuditRecord]]:
        sink = InMemoryAuditSink()
        reg = Registry()
        reg.register("mod.norm", _EchoModule(result={"value": 2}))
        ex = Executor(
            reg,
            authorizer=AllowAllAuthorizer(),
            audit_sink=sink,
            normalizers=[_Normalize()],  # type: ignore[list-item]
        )
        out = await ex.call_async("mod.norm", {"value": 1})
        return out, sink.records

    out, records = asyncio.run(run())
    assert out == {"value": 2}
    assert [rec.phase for rec in records] == ["intent", "outcome"]


@pytest.mark.asyncio
async def test_deferred_disabled_and_call_chain_failures_emit_outcome_audit() -> None:
    class _ConditionalAuth:
        async def authorize(self, request: Any) -> AccessDecision:
            return AccessDecision(verdict="allow_conditional" if request.phase == "pre_execute" else "allow")
            # pragma: no cover

    reg = Registry()
    reg.register("mod.dis", _EchoModule())
    sink = InMemoryAuditSink()
    ex = Executor(reg, authorizer=CallbackAuthorizer(_ConditionalAuth().authorize), audit_sink=sink)
    reg.disable("mod.dis")

    out = await ex.invoke("mod.dis", {})
    assert out.status == "failed" and out.error is not None
    assert out.error.code == "MODULE_DISABLED"
    assert out.audit_status == "recorded"
    assert any(rec.phase == "outcome" and rec.error_code == "MODULE_DISABLED" for rec in sink.records)

    reg2 = Registry()
    reg2.register("mod.loop", _EchoModule())
    sink2 = InMemoryAuditSink()
    ex2 = Executor(
        reg2,
        authorizer=AllowAllAuthorizer(),
        audit_sink=sink2,
        settings=ExecutorSettings(max_module_repeat=1),
    )
    ctx = Context.create()
    ctx.call_chain = ["mod.loop"]
    out2 = await ex2.invoke("mod.loop", {}, ctx)
    assert out2.status == "failed" and out2.error is not None
    assert out2.error.code == "CALL_FREQUENCY_EXCEEDED"
    assert out2.audit_status == "recorded"
    assert any(rec.phase == "outcome" and rec.error_code == "CALL_FREQUENCY_EXCEEDED" for rec in sink2.records)


@pytest.mark.asyncio
async def test_audit_disabled_with_sink_never_performs_sink_io() -> None:
    sink = InMemoryAuditSink()
    reg = Registry()
    reg.register("mod.echo", _EchoModule())
    ex = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=sink, audit_disabled=True)
    token = CancelToken()
    token.cancel()
    out = await ex.invoke("mod.echo", {}, Context.create(cancel_token=token))
    assert out.audit_status == "disabled"
    assert out.audit_id is None
    assert sink.records == []


@pytest.mark.asyncio
async def test_audit_recovery_payload_preserves_commit_state() -> None:
    class _FailOutcomeSink:
        async def record(self, entry: AuditRecord) -> AuditAck:
            return AuditAck(acknowledged=entry.phase == "intent")

    class _UoW:
        value = {"view": True}

        async def commit(self) -> CommitResult:
            return CommitResult(state="committed")

        async def rollback(self) -> RollbackResult:
            return RollbackResult(state="rolled_back")

    class _Factory:
        inject_key = InjectKey("uow", dict)
        depends_on = ()

        async def begin(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> _UoW:
            return _UoW()

    reg = Registry()
    reg.register("mod.uow", _EchoModule())
    ex = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=_FailOutcomeSink(),
        audit_failure_policy="fail_open",
        unit_of_work_factory=_Factory(),
    )
    out = await ex.invoke("mod.uow", {})
    assert out.status == "succeeded"
    assert out.commit_state == "committed"
    assert out.audit_status == "dropped_fail_open"
    assert ex._governed_config.last_diagnostic is not None
    assert ex._governed_config.last_diagnostic.commit_state == "committed"


# ---------------------------------------------------------------------------
# Approval scope, handler, and state machine
# ---------------------------------------------------------------------------


@pytest.mark.asyncio
async def test_approval_scope_captures_identity_scopes_and_delegation_chain() -> None:
    captured: list[Any] = []

    class _Capture(InMemoryApprovalHandler):
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            captured.append(request.binding)
            return await super().request_approval(request)

    class _NeedApproval(_EchoModule):
        def __init__(self) -> None:
            super().__init__(ModuleAnnotations(requires_approval=True))

    reg = Registry()
    reg.register("mod.approval", _NeedApproval())
    root = Identity("alice", scopes=("orders:read", "orders:write"))
    actor = root.delegate(Identity("agent"), ("orders:read",))
    ex = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        approval_handler=_Capture(default_decision="approved"),
    )
    await ex.call_async("mod.approval", {}, Context.create(actor))
    assert captured and captured[0].scope is not None
    authority = captured[0].scope.authority_scope
    assert authority.scopes == ("orders:read",)
    assert authority.delegation_chain == ("alice", "agent")


def test_scoped_approval_store_terminal_rejected_decision() -> None:
    store = ScopedApprovalStore()
    core = ApprovalBinding(
        registry_namespace="ns",
        resolved_module_id="billing.refund",
        module_version="1.0.0",
        version_slot="1.0.0",
        registration_generation=1,
        caller_id="agent",
        identity_projection="user:alice",
        canonical_args_digest="sha256:abc",
    )
    scope = ApprovalScope("entry", "tenant", canonicalize_authority_scope(), "req", 0)
    cred, corr = store.create_pending_grant(
        binding=ScopedApprovalBinding(core=core, scope=scope),
        attempt_id="att-1",
        required_audit=False,
    )
    assert cred
    assert store.record_human_decision(corr, "rejected") is True
    assert store.record_human_decision(corr, "approved") is False
    assert store.get_state(corr) == ("rejected", "not_required", "unused")


@pytest.mark.asyncio
async def test_scoped_approval_store_implements_three_method_approval_handler() -> None:
    store = ScopedApprovalStore()
    assert isinstance(store, ApprovalHandler)

    core = ApprovalBinding(
        registry_namespace="ns",
        resolved_module_id="billing.refund",
        module_version="1.0.0",
        version_slot="1.0.0",
        registration_generation=1,
        caller_id="agent",
        identity_projection="user:alice",
        canonical_args_digest="sha256:abc",
    )
    scope = ApprovalScope("entry", "tenant", canonicalize_authority_scope(), "req", 0)
    binding = ApprovalBinding(**{**core.__dict__, "scope": scope})
    request = ApprovalRequest(
        module_id="billing.refund",
        arguments={},
        context=Context.create(),
        annotations=ModuleAnnotations(requires_approval=True),
        binding=binding,
        attempt_id="att-x",
        audit_required=True,
    )
    result = await store.request_approval(request)
    assert result.status == "pending"
    assert result.approval_id is None
    assert result.audit_id is not None
    cred = store.last_issued_credential
    assert cred is not None

    assert store.record_human_decision(result.audit_id, "approved") is True
    blocked = await store.verify_approval(cred, binding, 100)
    assert blocked.valid is False

    confirmed = await store.confirm_approval_audit(result.audit_id, "att-x", "aud-x", "receipt")
    assert confirmed.confirmed is True
    verified = await store.verify_approval(cred, binding, 100)
    assert verified.valid is True
    consumed = await store.consume_approval(cred, binding, 100)
    assert consumed.consumed is True
    again = await store.consume_approval(cred, binding, 100)
    assert again.consumed is False

    reg = Registry()
    reg.register("mod.approval", _EchoModule())
    executor = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        approval_handler=store,
    )
    assert executor is not None


@pytest.mark.asyncio
async def test_executor_invoke_keeps_handler_correlation_id_when_audit_disabled() -> None:
    class _NeedApproval(_EchoModule):
        def __init__(self) -> None:
            super().__init__(ModuleAnnotations(requires_approval=True))

    handler = InMemoryApprovalHandler(default_decision="pending")
    reg = Registry()
    reg.register("mod.approval", _NeedApproval())
    ex = Executor(reg, local_zero_config=True, audit_disabled=True, approval_handler=handler)
    out = await ex.invoke("mod.approval", {})
    assert out.status == "pending_approval"
    assert out.approval is not None
    cred = handler.last_issued_credential
    assert cred is not None
    expected = handler._grants[cred].correlation_id  # type: ignore[attr-defined]
    assert out.approval.approval_correlation_id == expected


# ---------------------------------------------------------------------------
# Resource / UnitOfWork semantics
# ---------------------------------------------------------------------------


def _events_uow_factory(
    events: list[str],
    *,
    rollback_state: str = "rolled_back",
    rollback_raises: bool = False,
    cancel_on_begin: bool = False,
    value_raises: bool = False,
    begin_raises: bool = False,
) -> Any:
    view = {"view": True}

    class _UoW:
        @property
        def value(self) -> Any:
            if value_raises:
                raise RuntimeError("value failed")
            return view

        async def commit(self) -> CommitResult:
            events.append("commit")
            return CommitResult(state="committed")

        async def rollback(self) -> RollbackResult:
            events.append("rollback")
            if rollback_raises:
                raise RuntimeError("rollback failed")
            return RollbackResult(state=rollback_state)  # type: ignore[arg-type]

    class _Factory:
        inject_key = InjectKey("uow", dict)
        depends_on: tuple[Any, ...] = ()

        async def begin(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> _UoW:
            events.append("begin")
            if cancel_on_begin:
                scope.cancel_token.cancel("caller_cancelled")
            if begin_raises:
                raise RuntimeError("pool exhausted")
            return _UoW()

    return _Factory()


@pytest.mark.asyncio
async def test_unit_of_work_cancel_after_begin_rolls_back_and_reports_rolled_back() -> None:
    events: list[str] = []
    reg = Registry()
    reg.register("mod.uow", _EchoModule())
    ex = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        unit_of_work_factory=_events_uow_factory(events, cancel_on_begin=True),
    )
    out = await ex.invoke("mod.uow", {}, Context.create(cancel_token=CancelToken()))
    assert "rollback" in events
    assert out.status == "cancelled"
    assert out.error is not None and out.error.code == "EXECUTION_CANCELLED"
    assert out.commit_state == "rolled_back"
    assert out.execution_state == "unknown"
    assert out.retryable is False
    assert out.recovery is not None and out.recovery.action == "reconcile"

    schema_path = Path(__file__).resolve().parents[2] / "schemas" / "invocation-outcome.schema.json"
    schema = json.loads(schema_path.read_text(encoding="utf-8"))
    import jsonschema

    jsonschema.validate(out.to_conformance_projection(), schema)


@pytest.mark.asyncio
async def test_unit_of_work_rollback_failure_and_value_error_are_reported() -> None:
    events: list[str] = []
    reg = Registry()
    reg.register("mod.uow", _EchoModule())
    ex_unknown = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        unit_of_work_factory=_events_uow_factory(
            events, cancel_on_begin=True, rollback_state="unknown"
        ),
    )
    out = await ex_unknown.invoke("mod.uow", {}, Context.create(cancel_token=CancelToken()))
    assert out.error is not None and out.error.code == "TRANSACTION_ROLLBACK_FAILED"
    assert out.commit_state == "unknown"
    assert out.execution_state == "unknown"
    assert out.retryable is False
    assert out.recovery is not None and out.recovery.action == "reconcile"

    events2: list[str] = []
    ex_value = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        unit_of_work_factory=_events_uow_factory(events2, value_raises=True),
    )
    out2 = await ex_value.invoke("mod.uow", {})
    assert "rollback" in events2
    assert out2.error is not None and out2.error.code == "TRANSACTION_BEGIN_FAILED"
    assert out2.commit_state == "unknown"
    assert out2.execution_state == "unknown"
    assert out2.retryable is False


@pytest.mark.asyncio
async def test_unit_of_work_begin_failure_clamps_retryable_and_commit_state() -> None:
    events: list[str] = []
    reg = Registry()
    reg.register("mod.uow", _EchoModule())
    ex = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        unit_of_work_factory=_events_uow_factory(events, begin_raises=True),
    )
    out = await ex.invoke("mod.uow", {})
    assert out.error is not None and out.error.code == "TRANSACTION_BEGIN_FAILED"
    assert out.commit_state == "unknown"
    assert out.execution_state == "unknown"
    assert out.retryable is False

    with pytest.raises(ModuleError) as caught:
        await ex.call_async("mod.uow", {})
    assert caught.value.code == "TRANSACTION_BEGIN_FAILED"
    assert caught.value.retryable is False


@pytest.mark.asyncio
async def test_resource_factories_only_receive_declared_dependencies() -> None:
    seen: dict[str, dict[Any, Any]] = {}
    key_a = InjectKey("a", dict)
    key_b = InjectKey("b", dict)
    key_db = InjectKey("db", dict)

    class _Lease:
        def __init__(self, value: dict[str, Any]) -> None:
            self.value = value

        async def close(self, reason: str) -> None:
            return None

    class _FactoryA:
        inject_key = key_a
        depends_on: tuple[Any, ...] = ()

        async def open(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> _Lease:
            seen["a"] = dict(resources)
            return _Lease({"a": 1})

    class _FactoryB:
        inject_key = key_b
        depends_on: tuple[Any, ...] = ()

        async def open(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> _Lease:
            seen["b"] = dict(resources)
            return _Lease({"b": 2})

    class _UoW:
        value = {"db": True}

        async def commit(self) -> CommitResult:
            return CommitResult(state="committed")

        async def rollback(self) -> RollbackResult:
            return RollbackResult(state="rolled_back")

    class _UoWFactory:
        inject_key = key_db
        depends_on: tuple[Any, ...] = ()

        async def begin(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> _UoW:
            seen["uow"] = dict(resources)
            return _UoW()

    reg = Registry()
    reg.register("mod.res", _EchoModule())
    ex = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        resource_factories=[_FactoryA(), _FactoryB()],
        unit_of_work_factory=_UoWFactory(),
    )
    await ex.call_async("mod.res", {})
    assert seen["a"] == {}
    assert key_a not in seen["b"] and seen["b"] == {}
    assert seen["uow"] == {}


# ---------------------------------------------------------------------------
# Streaming / executor / R09-R12
# ---------------------------------------------------------------------------


class _IntentOnlyAudit(InMemoryAuditSink):
    async def record(self, entry: AuditRecord) -> AuditAck:
        if entry.phase == "outcome":
            return AuditAck(acknowledged=False)
        return await super().record(entry)


@pytest.mark.asyncio
async def test_stream_close_surfaces_audit_post_commit_error() -> None:
    reg = Registry()
    reg.register("mod.stream", _StreamModule(chunks=[{"n": 1}, {"n": 2}]))
    ex = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=_IntentOnlyAudit())
    execution = ex.stream_with_completion("mod.stream")
    assert await anext(execution.chunks) == {"n": 1}
    with pytest.raises(AuditPostCommitError):
        await execution.aclose()
    completion = await execution.completion()
    assert completion.error_code == "AUDIT_POST_COMMIT_FAILED"
    assert completion.audit_status == "post_commit_failed"
    assert completion.execution_state in {"executed", "unknown"}

    execution2 = ex.stream_with_completion("mod.stream")
    assert await anext(execution2.chunks) == {"n": 1}
    with pytest.raises(AuditPostCommitError):
        await execution2.aclose()


@pytest.mark.asyncio
async def test_stream_cancellation_lets_producer_settle_completion_metadata() -> None:
    entered = asyncio.Event()

    class _GatedStream(_StreamModule):
        async def stream(self, inputs: dict[str, Any], context: Context[Any]) -> AsyncIterator[dict[str, Any]]:
            entered.set()
            await asyncio.Event().wait()
            yield {"n": 1}

    reg = Registry()
    reg.register("mod.gated", _GatedStream())
    ex = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())
    execution = ex.stream_with_completion("mod.gated")
    task = asyncio.create_task(anext(execution.chunks))
    await asyncio.wait_for(entered.wait(), 1)
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    completion = await asyncio.wait_for(execution.completion(), 1)
    assert completion.audit_status is not None
    assert completion.execution_state is not None
    assert completion.attempt_id is not None
    assert completion.trace_id is not None
    await ex.wait_for_active_attempts()


@pytest.mark.asyncio
async def test_stream_resource_lease_close_uses_real_failure_reason() -> None:
    reasons: list[str] = []

    class _Lease:
        value = {"res": True}

        async def close(self, reason: str) -> None:
            reasons.append(reason)

    class _Factory:
        inject_key = InjectKey("res", dict)
        depends_on: tuple[Any, ...] = ()

        async def open(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> _Lease:
            return _Lease()

    reg = Registry()
    reg.register("mod.failstream", _StreamModule(chunks=[{"n": 1}], fail=True))
    ex = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        resource_factories=[_Factory()],
    )
    chunks = []
    with pytest.raises(ModuleError) as caught:
        async for chunk in ex.stream("mod.failstream", {}):
            chunks.append(chunk)
    assert caught.value.code == "MODULE_EXECUTE_ERROR"
    assert chunks == [{"n": 1}]
    assert reasons == ["error"]


@pytest.mark.asyncio
async def test_non_cooperative_approval_handler_times_out_promptly() -> None:
    class _IgnoreCancel(InMemoryApprovalHandler):
        def __init__(self) -> None:
            super().__init__(default_decision="pending")
            self.entered = asyncio.Event()
            self.release = asyncio.Event()

        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            self.entered.set()
            while True:
                try:
                    await self.release.wait()
                    break
                except asyncio.CancelledError:
                    continue
            return ApprovalResult(status="rejected")

    class _NeedApproval(_EchoModule):
        def __init__(self) -> None:
            super().__init__(ModuleAnnotations(requires_approval=True))

    clock = FakeClock(0)
    handler = _IgnoreCancel()
    reg = Registry()
    reg.register("mod.approval", _NeedApproval())
    ex = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        approval_handler=handler,
        clock=clock,
        settings=ExecutorSettings(global_timeout_ms=100),
    )
    task = asyncio.create_task(ex.call_async("mod.approval", {}, Context.create(clock=clock)))
    await asyncio.wait_for(handler.entered.wait(), 1)
    clock.advance(100)
    try:
        done, _ = await asyncio.wait({task}, timeout=0.3)
        assert task in done, "approval timeout must not wait forever on a non-cooperative handler"
        with pytest.raises(ModuleTimeoutError):
            await task
    finally:
        handler.release.set()
        if not task.done():
            await asyncio.gather(task, return_exceptions=True)
        await ex.wait_for_active_attempts()


@pytest.mark.asyncio
async def test_terminal_outcome_audit_has_independent_deadline_without_global_timeout() -> None:
    class _HangingOutcomeSink:
        def __init__(self) -> None:
            self.outcome_started = asyncio.Event()
            self.release = asyncio.Event()

        async def record(self, entry: AuditRecord) -> AuditAck:
            if entry.phase == "outcome":
                self.outcome_started.set()
                await self.release.wait()
                return AuditAck(acknowledged=True)
            return AuditAck(acknowledged=True)

    clock = FakeClock(0)
    sink = _HangingOutcomeSink()
    reg = Registry()
    reg.register("mod.echo", _EchoModule())
    ex = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=sink,
        audit_failure_policy="fail_closed",
        clock=clock,
        settings=ExecutorSettings(global_timeout_ms=0),
    )
    task = asyncio.create_task(ex.call_async("mod.echo", {}, Context.create(clock=clock)))
    await asyncio.wait_for(sink.outcome_started.wait(), 1)
    try:
        clock.advance(2000)
        done, _ = await asyncio.wait({task}, timeout=0.5)
        assert task in done, "terminal audit must run under an independent cleanup budget"
        with pytest.raises(AuditPostCommitError):
            await task
    finally:
        sink.release.set()
        if not task.done():
            await asyncio.gather(task, return_exceptions=True)
        await ex.wait_for_active_attempts()


@pytest.mark.asyncio
async def test_sensitive_marker_in_custom_error_is_never_exposed() -> None:
    marker = "sk-PRESET-SENSITIVE-MARKER"

    class _CustomFailure(_EchoModule):
        async def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            raise ModuleError(code="CUSTOM_FAILURE_CODE", message=marker)

    observed: list[dict[str, Any]] = []

    class _Obs:
        def observe(self, snapshot: dict[str, Any]) -> None:
            observed.append(snapshot)

    reg = Registry()
    reg.register("mod.custom", _CustomFailure())
    ex = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        outcome_observers=[_Obs()],
    )
    out = await ex.invoke("mod.custom", {})
    assert out.error is not None
    assert marker not in out.error.message
    assert observed and marker not in str(observed[-1].get("error_message"))

    class _InvalidFailure(_EchoModule):
        async def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            from apcore.errors import InvalidInputError

            raise InvalidInputError(f"bad input: {marker}")

    reg.register("mod.invalid", _InvalidFailure())
    out2 = await ex.invoke("mod.invalid", {})
    assert out2.error is not None
    assert marker not in out2.error.message
    assert marker not in str(observed[-1].get("error_message"))


@pytest.mark.asyncio
async def test_executor_invoke_does_not_swallow_keyboard_interrupt() -> None:
    reg = Registry()
    reg.register("mod.int", _EchoModule())
    ex = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())

    async def _interrupt(*args: Any, **kwargs: Any) -> dict[str, Any]:
        raise KeyboardInterrupt()

    ex.call_async = _interrupt  # type: ignore[method-assign]
    with pytest.raises(KeyboardInterrupt):
        await ex.invoke("mod.int", {})

    async def _exit(*args: Any, **kwargs: Any) -> dict[str, Any]:
        raise SystemExit(3)

    ex.call_async = _exit  # type: ignore[method-assign]
    with pytest.raises(SystemExit):
        await ex.invoke("mod.int", {})


# ---------------------------------------------------------------------------
# Acceptance gaps: canonical digest and idempotency propagation
# ---------------------------------------------------------------------------


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "payload",
    [
        {"v": 10**40},
        {"v": float("nan")},
        {"v": float("inf")},
        {"v": "\ud800"},
    ],
)
async def test_canonical_digest_rejects_unencodable_values(payload: dict[str, Any]) -> None:
    reg = Registry()
    mod = _EchoModule()
    reg.register("mod.echo", mod)
    ex = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())
    with pytest.raises(PolicyEvaluationError) as caught:
        await ex.call_async("mod.echo", payload)
    assert caught.value.code == "POLICY_EVALUATION_ERROR"
    assert mod.calls == 0


@pytest.mark.asyncio
async def test_canonical_digest_rejects_cyclic_values() -> None:
    cyc: dict[str, Any] = {}
    cyc["self"] = cyc
    reg = Registry()
    reg.register("mod.echo", _EchoModule())
    ex = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())
    with pytest.raises(PolicyEvaluationError):
        await ex.call_async("mod.echo", cyc)


@pytest.mark.asyncio
async def test_context_idempotency_key_is_audited_and_not_inherited_by_children() -> None:
    sink = InMemoryAuditSink()
    reg = Registry()
    reg.register("mod.echo", _EchoModule())
    ex = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=sink)
    parent = Context.create(idempotency_key="idem-parent")
    await ex.call_async("mod.echo", {}, parent)
    assert sink.records and all(rec.idempotency_key == "idem-parent" for rec in sink.records)

    child = parent.child("target.mod")
    assert child.idempotency_key is None
    explicit = parent.child("target.mod", idempotency_key="idem-child")
    assert explicit.idempotency_key == "idem-child"


@pytest.mark.parametrize("explicit", [False, True])
async def test_replace_refreshes_descriptor_from_candidate_and_explicit_overrides(explicit: bool) -> None:
    class Tagged(_EchoModule):
        def __init__(self, name: str, approval: bool) -> None:
            super().__init__(ModuleAnnotations(requires_approval=approval), description=name)
            self.tags = [name]

    registry = Registry()
    metadata = {"description": "host", "tags": [], "annotations": {"requires_approval": True}} if explicit else {}
    registry.register("demo.swap", Tagged("old", True), version="2.0.0", metadata=metadata)
    registry.replace("demo.swap", Tagged("new", False))
    descriptor = registry.get_definition("demo.swap")
    assert descriptor is not None
    assert descriptor.version == "2.0.0"
    assert descriptor.description == ("host" if explicit else "new")
    assert descriptor.tags == ([] if explicit else ["new"])
    assert descriptor.annotations is not None
    assert descriptor.annotations.requires_approval is explicit
    executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())
    result = await executor.invoke("demo.swap", {})
    if explicit:
        assert result.error and result.error.code == "APPROVAL_DENIED"
    else:
        assert result.output == {"ok": True, "inputs": {}}


def test_threshold_capacity_counts_modules_across_metrics() -> None:
    from apcore.perception import AlertEvent, ThresholdAlertObserver

    alerts: list[AlertEvent] = []
    observer = ThresholdAlertObserver(on_alert=alerts.append, min_calls=1, latency_threshold_ms=10, max_modules=1)
    for mid in ("demo.one", "demo.one", "demo.two", "demo.one"):
        observer.record_outcome(mid, is_error=True, duration_ms=20)
    assert [(a.module_id, a.metric) for a in alerts] == [
        (mid, metric)
        for mid in ("demo.one", "demo.two", "demo.one")
        for metric in ("error_rate", "avg_latency_ms")
    ]


@pytest.mark.parametrize("stream", [False, True])
async def test_observer_measures_only_execution_and_intent_is_zero(stream: bool) -> None:
    clock = FakeClock(0)
    audit: list[tuple[str, int]] = []
    durations: list[float] = []

    class Timed(_EchoModule):
        async def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            clock.advance(20)
            return {"ok": True}

    def authorize(request: Any) -> AccessDecision:
        clock.advance(5)
        return AccessDecision(verdict="allow")

    class Probe:
        async def record(self, entry: AuditRecord) -> AuditAck:
            audit.append((entry.phase, entry.duration_ms))
            if entry.phase == "outcome":
                clock.advance(50)
            return AuditAck(acknowledged=True)

        def observe(self, snapshot: dict[str, Any]) -> None:
            durations.append(snapshot["duration_ms"])

    registry = Registry()
    registry.register("demo.timed", Timed())
    executor = Executor(
        registry, clock=clock, authorizer=CallbackAuthorizer(authorize), audit_sink=Probe(), outcome_observers=[Probe()]
    )
    if stream:
        assert [chunk async for chunk in executor.stream("demo.timed", {})] == [{"ok": True}]
    else:
        assert await executor.call_async("demo.timed", {}) == {"ok": True}
    assert durations == [20]
    assert audit == [("intent", 0), ("outcome", 30)]


def test_replace_uses_registered_approval_override_even_after_descriptor_edits() -> None:
    registry = Registry()
    overrides = {"annotations": {"requires_approval": True}}
    registry.register("demo.approve", _EchoModule(), metadata=overrides)
    overrides["annotations"]["requires_approval"] = False
    old = registry.get_definition("demo.approve")
    assert old is not None
    old.metadata["annotations"]["requires_approval"] = False
    registry.replace("demo.approve", _EchoModule())
    updated = registry.get_definition("demo.approve")
    assert updated and updated.annotations and updated.annotations.requires_approval


def test_replace_validates_candidates_before_publication() -> None:
    class MissingSchemas:
        def execute(self, inputs: Any, context: Any) -> Any:
            return inputs

    class Validator:
        def validate(self, module: Any) -> list[str]:
            return ["rejected"] if module.description == "blocked" else []

    registry = Registry()
    registry.set_validator(Validator())
    original = _EchoModule()
    registry.register("demo.swap", original)
    handle = registry.current_generation_handle("demo.swap")
    invalid = _EchoModule()
    invalid.output_schema = {"type": "invalid"}
    for candidate in (MissingSchemas(), invalid, _EchoModule(description="blocked")):
        with pytest.raises(InvalidInputError):
            registry.register("demo.other", candidate)
        with pytest.raises(InvalidInputError):
            registry.replace("demo.swap", candidate)
        assert registry.current_generation_handle("demo.swap") == handle
        assert registry.get("demo.swap") is original
    registry.replace("demo.swap", _EchoModule())


def test_nested_registration_overrides_are_isolated_across_replacements() -> None:
    registry = Registry()
    example = {"title": "first", "inputs": {"a": [1]}, "output": {}}
    registry.register("demo.swap", _EchoModule(), metadata={"examples": [example]})
    example.pop("title")
    descriptor = registry.get_definition("demo.swap")
    assert descriptor and descriptor.metadata["examples"][0].pop("title") == "first"
    descriptor.examples[0].inputs["a"].append(2)
    for _ in range(2):
        descriptor = registry.get_definition("demo.swap")
        assert descriptor and descriptor.examples[0].inputs == {"a": [1]}
        assert descriptor.metadata["examples"][0]["title"] == "first"
        registry.replace("demo.swap", _EchoModule())


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", ["call", "stream", "begin", "before_begin"])
@pytest.mark.parametrize("timeout", [True, False])
async def test_pending_acquisition_retains_capacity_until_cleanup(kind: str, timeout: bool) -> None:
    clock = FakeClock(0)
    token = CancelToken()
    entered = asyncio.Event()
    resume = asyncio.Event()
    events: list[str] = []

    class Permit:
        def record_outcome(self, facts: Any) -> None:
            events.append(facts.execution_state)

        def release_capacity(self) -> None:
            events.append("release")

    class Guard:
        def acquire(self, view: Any) -> Permit:
            return Permit()

    class Lease:
        value = {}

        async def close(self, reason: str) -> None:
            events.append(reason)

    class Factory:
        inject_key = InjectKey("res", dict)
        depends_on = ()

        async def open(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> Lease:
            if kind != "begin":
                entered.set()
                await resume.wait()
            return Lease()

    class Transaction:
        inject_key = InjectKey("tx", dict)
        depends_on = ()

        async def begin(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> Any:
            entered.set()
            await resume.wait()
            return await _events_uow_factory(events).begin(scope, resources)

    registry = Registry()
    module = _StreamModule()
    registry.register("demo.pending", module)
    handle = registry.current_generation_handle("demo.pending")
    executor = Executor(
        registry, clock=clock, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink(),
        admission_guards=[Guard()], resource_factories=[Factory()],
        unit_of_work_factory=Transaction() if kind in {"begin", "before_begin"} else None,
        settings=ExecutorSettings(default_timeout_ms=50),
    )
    context = Context.create(clock=clock, cancel_token=token)
    expected = "MODULE_TIMEOUT" if timeout else "EXECUTION_CANCELLED"

    async def invoke() -> Any:
        if kind == "stream":
            stream = executor.stream_with_completion("demo.pending", {}, context)
            with pytest.raises(ModuleError) as caught:
                await anext(stream.chunks)
            assert caught.value.code == expected
            return await stream.completion()
        result = await executor.invoke("demo.pending", {}, context)
        assert result.error and result.error.code == expected
        assert result.recovery and result.recovery.action == "reconcile"
        return result

    task = asyncio.create_task(invoke())
    try:
        await asyncio.wait_for(entered.wait(), 1)
        if timeout:
            clock.advance(50)
        else:
            token.cancel("caller_cancelled")
        result = await asyncio.wait_for(asyncio.shield(task), 1)
        assert result.execution_state == "unknown" and result.retryable is False
        assert result.commit_state == {"begin": "unknown", "before_begin": "not_started"}.get(kind, "not_applicable")
        assert registry.active_leases(handle) == 1
        assert events == ["unknown"]
    finally:
        resume.set()
        await asyncio.wait_for(executor.wait_for_active_attempts(), 1)
    assert registry.active_leases(handle) == 0
    assert module.calls == 0
    assert events == ["unknown"] + (["begin", "rollback"] if kind == "begin" else []) + [
        "timeout" if timeout else "cancelled", "release",
    ]


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "case", load_fixture("idempotency_key_ownership.json")["test_cases"], ids=lambda case: case["id"]
)
async def test_nested_invocation_uses_only_its_explicit_idempotency_key(case: dict[str, Any]) -> None:
    class Inner(_EchoModule):
        async def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            return {"key": context.idempotency_key}

    class Outer(_EchoModule):
        async def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            return {
                "outer": context.idempotency_key,
                "implicit": (await ex.invoke("mod.inner", {}, context)).idempotency_key,
                "explicit": (await ex.invoke(
                    "mod.inner", {}, context.child("mod.inner", idempotency_key=case["child_key"])
                )).idempotency_key,
            }

    sink = InMemoryAuditSink()
    reg = Registry()
    reg.register("mod.outer", Outer())
    reg.register("mod.inner", Inner())
    ex = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=sink)
    output = await ex.call_async("mod.outer", {}, Context.create(idempotency_key=case["parent_key"]))
    expected = case["expected"]
    assert output == expected
    assert [record.idempotency_key for record in sink.records if record.module_id == "mod.inner"] == [
        expected["implicit"], expected["implicit"], expected["explicit"], expected["explicit"],
    ]


@pytest.mark.parametrize("case", load_fixture("registry_replacement_overrides.json")["test_cases"], ids=lambda case: case["id"])
def test_registry_replacement_preserves_overrides(case: dict[str, Any]) -> None:
    registry = Registry()
    module_id = "demo.reload"
    registry.register(module_id, _EchoModule(), metadata=case["registration_overrides"])
    for _ in range(2):
        replacement = _EchoModule()
        replacement.input_schema = case["replacement_schema"]
        registry.commit_replace(registry.begin_reload(module_id), replacement)
        descriptor = registry.get_definition(module_id)
        assert descriptor and descriptor.annotations is not None
        expected = case["expected"]
        assert descriptor.annotations.requires_approval is expected["requires_approval"]
        assert descriptor.metadata["labels"] == expected["labels"]
        assert (descriptor.input_schema == case["replacement_schema"]) is expected["uses_replacement_schema"]


def test_direct_executor_rejects_discarding_audit_sink() -> None:
    from apcore.audit import NoopAuditSink

    with pytest.raises(ModuleError) as error:
        Executor(Registry(), audit_sink=NoopAuditSink())
    assert error.value.code == "CONFIG_INVALID"


@pytest.mark.asyncio
async def test_governance_state_includes_default_destructive_gate() -> None:
    reg = Registry()
    reg.register_internal("system.control.fixture", _EchoModule(ModuleAnnotations(destructive=True)))
    executor = Executor(reg, audit_disabled=True, local_zero_config=True)
    assert executor.governance_state().all_control_modules_require_approval
    assert (await executor.validate_async("system.control.fixture", {})).requires_approval
