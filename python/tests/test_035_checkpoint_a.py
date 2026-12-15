"""Checkpoint A blocking verification tests (Python):
1. Same UnitOfWork (scoped business view, validation rollback visible on 2nd connection, commit/rollback exclusivity).
2. Approval Audit Gate (required pending non-redeemable before ACK, idempotent coordinator recovery).
3. Approval Scope (all 5 scope fields mismatch rejection, unrelated policy_revision unaffected).
4. Compound Failure (module ok + commit unknown + required audit fail -> AUDIT_POST_COMMIT_FAILED + ok/unknown/reconcile/retryable=False).
5. InMemoryAuditSink capacity 0 rejection (IV-20).
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import pytest

from apcore.approval import ApprovalBinding
from apcore.approval_scope import (
    ApprovalScope,
    AuditGateConfirmResult,
    ScopedApprovalBinding,
    ScopedApprovalStore,
    canonicalize_authority_scope,
)
from apcore.audit import InMemoryAuditSink
from apcore.errors import InvalidInputError
from apcore.outcome import resolve_invocation_outcome
from apcore.resources import (
    CommitResult,
    InjectKey,
    RollbackResult,
    ScopedBorrowGuard,
    ScopedViewClosedError,
)


class _Db:
    def __init__(self) -> None:
        self.committed: list[str] = []


class _ScopedRepoView:
    """Business view exposing ONLY stage_write() — NO commit/rollback/close."""

    def __init__(self, staged: list[str], guard: ScopedBorrowGuard) -> None:
        self._staged = staged
        self._guard = guard

    def stage_write(self, item: str) -> None:
        self._guard.enter()
        try:
            self._staged.append(item)
        finally:
            self._guard.exit()


class _TestUnitOfWork:
    def __init__(self, db: _Db) -> None:
        self._db = db
        self._staged: list[str] = []
        self._guard = ScopedBorrowGuard()
        self._finalized = False
        self._view = _ScopedRepoView(self._staged, self._guard)

    @property
    def value(self) -> _ScopedRepoView:
        return self._view

    async def commit(self) -> CommitResult:
        await self._guard.seal_and_wait()
        if self._finalized:
            raise AssertionError("commit called after already finalized")
        self._finalized = True
        self._db.committed.extend(self._staged)
        return CommitResult(state="committed")

    async def rollback(self) -> RollbackResult:
        await self._guard.seal_and_wait()
        if self._finalized:
            raise AssertionError("rollback called after already finalized")
        self._finalized = True
        self._staged.clear()
        return RollbackResult(state="rolled_back")


@pytest.mark.asyncio
async def test_checkpoint_a1_same_unit_of_work_rollback_and_view_isolation() -> None:
    db = _Db()
    uow = _TestUnitOfWork(db)
    view = uow.value
    assert not hasattr(view, "commit")
    assert not hasattr(view, "rollback")
    assert not hasattr(view, "close")

    # Module stages write through scoped business view
    view.stage_write("refund:order-1")
    # Second connection sees 0 committed rows before commit
    assert len(db.committed) == 0

    # Step 10 output schema validation fails -> runtime rolls back
    rb = await uow.rollback()
    assert rb.state == "rolled_back"
    assert len(db.committed) == 0

    # View is sealed after rollback -> post-close access fails
    with pytest.raises(ScopedViewClosedError):
        view.stage_write("late-write")

    # InjectKey carries typed key cleanly
    key = InjectKey[_ScopedRepoView]("refund.repo")
    assert key.name == "refund.repo"


@pytest.mark.asyncio
async def test_checkpoint_a2_approval_audit_gate_non_redeemable_until_ack() -> None:
    store = ScopedApprovalStore()
    core_binding = ApprovalBinding(
        registry_namespace="ns-1",
        resolved_module_id="billing.refund",
        module_version="1.0.0",
        version_slot="default",
        registration_generation=1,
        caller_id="agent.a",
        identity_projection="user:alice",
        canonical_args_digest="sha256:abc",
    )
    scope = ApprovalScope(
        entry_id="mcp:prod",
        partition_id="tenant-a",
        authority_scope=canonicalize_authority_scope(permissions=["billing:refund"]),
        approval_requirement_digest="req-v1",
        revocation_epoch=0,
    )
    binding = ScopedApprovalBinding(core=core_binding, scope=scope)

    cred, corr = store.create_pending_grant(
        binding=binding,
        attempt_id="att-1",
        required_audit=True,
        operation_key="op-refund-1",
    )
    # Idempotent op key returns exact same grant
    cred2, corr2 = store.create_pending_grant(
        binding=binding,
        attempt_id="att-1",
        required_audit=True,
        operation_key="op-refund-1",
    )
    assert (cred, corr) == (cred2, corr2)

    # Human approves IMMEDIATELY before Step 11 audit ACK
    assert store.record_human_decision(corr, "approved") is True
    assert store.get_state(corr) == ("approved", "pending", "unused")

    # MUST NOT be verifiable or consumable before audit_gate confirmation!
    v_before = await store.verify_scoped(cred, binding, now_ms=100)
    assert v_before.valid is False
    c_before = await store.consume_scoped(cred, binding, now_ms=100)
    assert c_before.consumed is False

    # Step 11 audit ACK confirmed -> idempotent coordinator activation (even if retried after restart)
    res1 = await store.confirm_approval_audit(corr, "att-1", "aud-1", "rcpt-1")
    res2 = await store.confirm_approval_audit(corr, "att-1", "aud-1", "rcpt-1")
    assert res1.confirmed is True and res1.gate_state == "confirmed"
    assert res2.confirmed is True and res2.gate_state == "confirmed"

    # Now verify + single-use consume succeed once, second consume fails
    v_after = await store.verify_scoped(cred, binding, now_ms=100)
    assert v_after.valid is True
    c1 = await store.consume_scoped(cred, binding, now_ms=100)
    c2 = await store.consume_scoped(cred, binding, now_ms=100)
    assert c1.consumed is True
    assert c2.consumed is False and c2.status == "already_consumed"


@pytest.mark.asyncio
async def test_checkpoint_a3_approval_scope_mismatch_and_revocation() -> None:
    store = ScopedApprovalStore()
    core_binding = ApprovalBinding(
        registry_namespace="ns-1",
        resolved_module_id="billing.refund",
        module_version="1.0.0",
        version_slot="default",
        registration_generation=1,
        caller_id="agent.a",
        identity_projection="user:alice",
        canonical_args_digest="sha256:abc",
    )
    base_scope = ApprovalScope(
        entry_id="mcp:prod",
        partition_id="tenant-a",
        authority_scope=canonicalize_authority_scope(
            permissions=["b", "a", "a"],
            delegation_chain=["root", "delegate"],
        ),
        approval_requirement_digest="req-v1",
        revocation_epoch=0,
    )
    base_binding = ScopedApprovalBinding(core=core_binding, scope=base_scope)
    cred, corr = store.create_pending_grant(
        binding=base_binding, attempt_id="att-1", required_audit=False
    )
    store.record_human_decision(corr, "approved")

    # Set order difference in permissions MUST still match!
    same_reordered = ScopedApprovalBinding(
        core=core_binding,
        scope=ApprovalScope(
            entry_id="mcp:prod",
            partition_id="tenant-a",
            authority_scope=canonicalize_authority_scope(
                permissions=["a", "b"],
                delegation_chain=["root", "delegate"],
            ),
            approval_requirement_digest="req-v1",
            revocation_epoch=0,
        ),
    )
    assert (await store.verify_scoped(cred, same_reordered, now_ms=10)).valid is True

    # Each of the 5 scope dimensions mutated individually MUST be rejected:
    variants = [
        ApprovalScope("cli:prod", "tenant-a", base_scope.authority_scope, "req-v1", 0),
        ApprovalScope("mcp:prod", "tenant-b", base_scope.authority_scope, "req-v1", 0),
        ApprovalScope(
            "mcp:prod",
            "tenant-a",
            canonicalize_authority_scope(permissions=["a"], delegation_chain=["root", "delegate"]),
            "req-v1",
            0,
        ),
        ApprovalScope(
            "mcp:prod",
            "tenant-a",
            canonicalize_authority_scope(permissions=["a", "b"], delegation_chain=["delegate", "root"]),
            "req-v1",
            0,
        ),
        ApprovalScope("mcp:prod", "tenant-a", base_scope.authority_scope, "req-v2", 0),
        ApprovalScope("mcp:prod", "tenant-a", base_scope.authority_scope, "req-v1", 1),
    ]
    for mutated_scope in variants:
        v = await store.verify_scoped(
            cred, ScopedApprovalBinding(core=core_binding, scope=mutated_scope), now_ms=10
        )
        assert v.valid is False

    # Missing scope (legacy grant) MUST be rejected
    assert (await store.verify_scoped(cred, None, now_ms=10)).valid is False

    # Bumping store revocation_epoch rejects original binding
    store.bump_revocation_epoch("tenant-a")
    v_revoked = await store.verify_approval(cred, base_binding, now_ms=10)
    assert v_revoked.valid is False
    assert not (await store.consume_approval(cred, base_binding, now_ms=10)).consumed


def test_checkpoint_a4_compound_failure_and_schema_validation(tmp_path: Path) -> None:
    """Module ok + commit unknown + required post-commit audit failure."""
    outcome = resolve_invocation_outcome(
        invocation_id="inv-1",
        attempt_id="att-1",
        trace_id="a" * 32,
        idempotency_key="idem-refund-1",
        audit_id="aud-out-1",
        execution_state="unknown",
        module_outcome="ok",
        commit_state="unknown",
        audit_status="post_commit_failed",
        error_code="TRANSACTION_COMMIT_UNKNOWN",
        error_message="Commit acknowledgement lost",
        transient_retryable=True,  # Must be forced to False!
    )
    assert outcome.status == "failed"
    assert outcome.error is not None and outcome.error.code == "AUDIT_POST_COMMIT_FAILED"
    assert outcome.module_outcome == "ok"
    assert outcome.commit_state == "unknown"
    assert outcome.execution_state == "unknown"
    assert outcome.executed is None
    assert outcome.retryable is False
    assert outcome.recovery is not None and outcome.recovery.action == "reconcile"
    assert any(d.get("underlying_error_code") == "TRANSACTION_COMMIT_UNKNOWN" for d in outcome.diagnostics)

    # Validate projection against authoritative apcore/schemas/invocation-outcome.schema.json
    import jsonschema

    schema_path = Path(__file__).resolve().parents[2] / "schemas" / "invocation-outcome.schema.json"
    schema = json.loads(schema_path.read_text(encoding="utf-8"))
    jsonschema.validate(outcome.to_conformance_projection(), schema)


def test_iv20_in_memory_audit_sink_rejects_zero_capacity() -> None:
    with pytest.raises(InvalidInputError):
        InMemoryAuditSink(max_entries=0)
    with pytest.raises(InvalidInputError):
        InMemoryAuditSink(max_entries=-1)
    sink = InMemoryAuditSink(max_entries=1)
    assert sink.records == []


@pytest.mark.asyncio
async def test_r2_executor_wires_approval_scope_and_real_audit_ack_receipt() -> None:
    """P0-04 / IV-23/24/26/27: Executor attaches ApprovalScope to ApprovalBinding and forwards AuditAck.record_id."""
    from apcore import AllowAllAuthorizer, AuditAck, Context, Executor, Identity, InMemoryApprovalHandler, ModuleAnnotations, Registry
    from apcore.entry import EntrySpec, compile_bound_entry

    class _NeedsApproval:
        input_schema = output_schema = {"type": "object"}
        annotations = ModuleAnnotations(requires_approval=True)

        async def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            return {"ok": True}

    class _InspectHandler(InMemoryApprovalHandler):
        def __init__(self) -> None:
            super().__init__(default_decision="pending")
            self.bindings: list[ApprovalBinding] = []

        async def request_approval(self, request: Any) -> Any:
            self.bindings.append(request.binding)
            return await super().request_approval(request)

    class _ReceiptSink(InMemoryAuditSink):
        async def record(self, entry: Any) -> AuditAck:
            await super().record(entry)
            return AuditAck(acknowledged=True, record_id="store-ack-r2")

    received_receipts: list[tuple[str, str | None]] = []

    class _Coord:
        async def confirm_approval_audit(self, corr: str, att: str, audit_id: str, receipt: str | None) -> AuditGateConfirmResult:
            received_receipts.append((audit_id, receipt))
            return AuditGateConfirmResult(confirmed=True, gate_state="confirmed")

    reg = Registry()
    reg.register("demo.task", _NeedsApproval())
    handler = _InspectHandler()
    sink = _ReceiptSink()
    coord = _Coord()

    # Different entry_id / revocation_epoch produce unequal scoped bindings
    for i in (1, 2):
        bound = compile_bound_entry(
            reg,
            EntrySpec(mode="local", entry_id=f"entry-{i}", revocation_epoch=i, policy_revision=str(i), has_provider=True, sink_present=True),
            authorizer=AllowAllAuthorizer(),
            audit_sink=sink,
            approval_handler=handler,
            approval_audit_coordinator=coord,
        )
        out = await bound.invoke("demo.task", {}, Context.create(identity=Identity(id="u1", attrs={"partition_id": f"p-{i}"})))
        assert out.status == "pending_approval"

    assert len(handler.bindings) == 2
    assert handler.bindings[0].scope is not None
    assert handler.bindings[1].scope is not None
    assert handler.bindings[0].scope.entry_id == "entry-1"
    assert handler.bindings[1].scope.entry_id == "entry-2"
    assert handler.bindings[0].scope.revocation_epoch == 1
    assert handler.bindings[1].scope.revocation_epoch == 2
    assert handler.bindings[0].scope.partition_id == "p-1"
    assert handler.bindings[1].scope.partition_id == "p-2"
    assert handler.bindings[0] != handler.bindings[1]
    assert len(received_receipts) == 2
    for audit_id, receipt in received_receipts:
        assert receipt == "store-ack-r2"
        assert receipt != audit_id


@pytest.mark.asyncio
async def test_r3_truthful_audit_commit_state_and_disabled_stream():
    from apcore import AllowAllAuthorizer, Executor, InjectKey, Registry
    from apcore.audit import AuditAck, InMemoryAuditSink

    class StrictMod:
        description = "strict"
        input_schema = {"type": "object", "required": ["x"], "properties": {"x": {"type": "integer"}}}
        output_schema = {"type": "object", "required": ["y"], "properties": {"y": {"type": "integer"}}}

        async def execute(self, inputs, context):
            return {"y": inputs["x"] + 1}

    reg = Registry()
    reg.register("demo.r3", StrictMod())

    # 1. Input validation failure writes 1 pre-dispatch outcome audit record
    sink = InMemoryAuditSink()
    ex = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=sink)
    out = await ex.invoke("demo.r3", {"x": "bad"})
    assert out.status == "failed"
    assert out.audit_status == "recorded"
    assert len(sink.records) == 1
    assert sink.records[0].phase == "outcome"
    assert sink.records[0].error_code == "SCHEMA_VALIDATION_ERROR"
    assert sink.records[0].audit_id == out.audit_id

    # 2. If sink rejects input validation outcome audit, never fabricate recorded
    fail_sink = InMemoryAuditSink(acknowledge=False)
    ex_fail = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=fail_sink)
    out_fail = await ex_fail.invoke("demo.r3", {"x": "bad"})
    assert out_fail.audit_status == "pre_dispatch_outcome_failed"

    # 3. UoW commit_state matches AuditRecord.commit_state + WR-14 compound failure diagnostics
    from apcore.resources import CommitResult, RollbackResult

    class FakeUow:
        def __init__(self, state: str):
            self._state = state
            self.value = {}
        async def commit(self):
            return CommitResult(state=self._state)
        async def rollback(self):
            return RollbackResult(state="rolled_back")

    class FakeUowFactory:
        inject_key = InjectKey("db", dict)
        depends_on = ()
        def __init__(self, state: str):
            self._state = state
        async def begin(self, scope, resources):
            return FakeUow(self._state)

    sink_ok = InMemoryAuditSink()
    ex_uow = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=sink_ok, unit_of_work_factory=FakeUowFactory("committed"))
    out_ok = await ex_uow.invoke("demo.r3", {"x": 1})
    assert out_ok.commit_state == "committed"
    assert sink_ok.records[-1].commit_state == "committed"

    class FailOutcomeSink:
        async def record(self, rec):
            return AuditAck(acknowledged=(rec.phase == "intent"))

    ex_comp = Executor(reg, authorizer=AllowAllAuthorizer(), audit_sink=FailOutcomeSink(), unit_of_work_factory=FakeUowFactory("unknown"))
    out_comp = await ex_comp.invoke("demo.r3", {"x": 1})
    assert out_comp.audit_status == "post_commit_failed"
    assert out_comp.commit_state == "unknown"
    assert any(d.get("underlying_error_code") == "TRANSACTION_COMMIT_UNKNOWN" for d in out_comp.diagnostics)

    # 4. Disabled audit stream reports audit_status="disabled" and audit_id=None
    ex_dis = Executor(reg, authorizer=AllowAllAuthorizer(), audit_disabled=True)
    stream = ex_dis.stream_with_completion("demo.r3", {"x": 1})
    async for _ in stream.chunks:
        pass
    comp = await stream.completion()
    assert comp.audit_status == "disabled"
    assert comp.audit_id is None


@pytest.mark.asyncio
async def test_r4_timeout_defers_rollback_and_open_cancel_skips_begin():
    import asyncio
    from apcore import AllowAllAuthorizer, CancelToken, Context, Executor, ExecutorSettings, InjectKey, Registry
    from apcore.audit import InMemoryAuditSink
    from apcore.resources import CommitResult, RollbackResult

    # 1. Timeout while business is still running defers rollback & keeps active_attempts_count == 1
    events: list[str] = []
    release = asyncio.Event()

    class Lease:
        value = "cache"
        async def close(self, reason):
            events.append(f"close:{reason}")

    class ResFactory:
        inject_key = InjectKey("cache", str)
        depends_on = ()
        async def open(self, scope, res):
            events.append("open")
            return Lease()

    class Tx:
        value = "tx"
        async def commit(self):
            events.append("commit")
            return CommitResult(state="committed")
        async def rollback(self):
            events.append("rollback")
            return RollbackResult(state="rolled_back")

    class DbFactory:
        inject_key = InjectKey("tx", str)
        depends_on = ()
        async def begin(self, scope, res):
            events.append("begin")
            return Tx()

    class SlowMod:
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}
        async def execute(self, inputs, ctx):
            events.append("enter")
            await release.wait()
            events.append("exit")
            return {}

    reg = Registry()
    reg.register("demo.r4", SlowMod())
    ex = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        settings=ExecutorSettings(default_timeout_ms=30),
        resource_factories=[ResFactory()],
        unit_of_work_factory=DbFactory(),
    )
    out = await ex.invoke("demo.r4", {})
    assert out.status == "timed_out"
    assert out.commit_state == "unknown"
    assert ex.active_attempts_count == 1
    assert "rollback" not in events
    assert not any(e.startswith("close:") for e in events)
    release.set()
    await asyncio.wait_for(ex.wait_for_active_attempts(), 1.0)
    assert ex.active_attempts_count == 0
    assert events == ["open", "begin", "enter", "exit", "rollback", "close:timeout"]

    # 2. Cancellation during resource open closes resource and skips begin & execute
    cancel_events: list[str] = []
    tok = CancelToken()

    class CancelResFactory:
        inject_key = InjectKey("cache", str)
        depends_on = ()
        async def open(self, scope, res):
            cancel_events.append("open")
            tok.cancel("host_shutdown")
            class L:
                value = "v"
                async def close(self, reason):
                    cancel_events.append(f"close:{reason}")
            return L()

    class NeverBeginDb:
        inject_key = InjectKey("tx", str)
        depends_on = ()
        async def begin(self, scope, res):
            cancel_events.append("begin")
            return Tx()

    class NeverExecMod:
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}
        async def execute(self, inputs, ctx):
            cancel_events.append("execute")
            return {}

    reg2 = Registry()
    reg2.register("demo.r4cancel", NeverExecMod())
    ex2 = Executor(
        reg2,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        resource_factories=[CancelResFactory()],
        unit_of_work_factory=NeverBeginDb(),
    )
    out2 = await ex2.invoke("demo.r4cancel", {}, Context.create(cancel_token=tok))
    assert out2.status == "cancelled"
    # The resource callback already ran. No module code or transaction began.
    assert out2.execution_state == "unknown"
    assert cancel_events == ["open", "close:cancelled"]
