"""APCore 0.35 W4 conformance tests: Step 7 deadlines & audit gate, Step 8 AdmissionGuard,
Step 9 ResourceFactory / UnitOfWork / typed InjectKey, and Step 11 OutcomeObserver.
"""

from __future__ import annotations

import asyncio
from dataclasses import dataclass
from typing import Any

import pytest

from apcore import CallBudget
from apcore.approval import (
    ApprovalConsumeResult,
    ApprovalRequest,
    ApprovalResult,
    ApprovalVerification,
)
from apcore.approval_scope import AuditGateConfirmResult
from apcore.audit import AuditRecord, InMemoryAuditSink
from apcore.authorizer import AccessDecision
from apcore.clock import FakeClock
from apcore.context import Context, Identity
from apcore.errors import (
    ApprovalPendingError,
    ModuleError,
    ModuleTimeoutError,
    SchemaValidationError,
)
from apcore.executor import Executor, ExecutorSettings
from apcore.module import ModuleAnnotations
from apcore.registry import Registry
from collections.abc import Mapping

from apcore.resources import (
    AdmissionView,
    CloseReason,
    CommitResult,
    InjectKey,
    PermitOutcomeFacts,
    ResourceScope,
    RollbackResult,
    ScopedBorrowGuard,
)


class _AllowAuthorizer:
    async def authorize(self, request: Any) -> AccessDecision:
        return AccessDecision(verdict="allow", rule_id="test-allow")


def _ctx(clock: FakeClock | None = None) -> Context[Any]:
    ctx = Context.create(
        identity=Identity(id="u1", type="user", roles=("admin",), attrs={"partition_id": "p1"}),
        clock=clock,
    )
    ctx.caller_id = "caller-1"
    return ctx


class _SimpleModule:
    input_schema = {"type": "object", "properties": {"x": {"type": "integer"}}, "required": ["x"]}
    output_schema = {"type": "object", "properties": {"y": {"type": "integer"}}, "required": ["y"]}

    def __init__(self, fn: Any, *, annotations: ModuleAnnotations | None = None) -> None:
        self._fn = fn
        self.annotations = annotations or ModuleAnnotations()

    async def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
        return await self._fn(inputs, context)


class _StreamModule(_SimpleModule):
    async def stream(self, inputs: dict[str, Any], context: Context[Any]):
        yield await self._fn(inputs, context)


@pytest.mark.parametrize("stream", [False, True])
@pytest.mark.parametrize("failure", ["budget", "deadline"])
async def test_pre_dispatch_failures_settle_without_entering_module(stream: bool, failure: str) -> None:
    clock = FakeClock()
    activity: list[str] = []

    class Lease:
        value = "sample"

        async def close(self, reason: CloseReason) -> None:
            activity.append(f"close:{reason}")

    class Factory:
        inject_key = InjectKey("sample", str)
        depends_on = ()

        async def open(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> Lease:
            activity.append("open")
            clock.advance(10)
            return Lease()

    class TransactionFactory:
        inject_key = InjectKey("transaction", str)
        depends_on = ()

        async def begin(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> Any:
            pytest.fail("Budget or deadline rejection must precede transaction begin")

    async def run(inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
        pytest.fail("Budget or deadline rejection must precede module execution")

    registry = Registry()
    mod = _StreamModule if stream else _SimpleModule
    registry.register("mod.boundary", mod(run))
    audit = InMemoryAuditSink()
    executor = Executor(
        registry,
        authorizer=_AllowAuthorizer(),
        audit_sink=audit,
        resource_factories=[Factory()],
        unit_of_work_factory=None if stream else TransactionFactory(),
        settings=ExecutorSettings(global_timeout_ms=10),
        clock=clock,
    )
    context = _ctx(clock)
    if failure == "budget":
        budget = CallBudget(max_cost=0, estimated_costs={"mod.boundary": 1})
        context = context.with_budget(budget)
    with pytest.raises(ModuleError) as caught:
        if stream:
            async for _ in executor.stream("mod.boundary", {"x": 1}, context=context):
                pytest.fail("Rejected stream must not emit chunks")
        else:
            await executor.call_async("mod.boundary", {"x": 1}, context=context)
    expected_code = "CALL_BUDGET_EXCEEDED" if failure == "budget" else "MODULE_TIMEOUT"
    assert caught.value.code == expected_code
    assert [(record.phase, record.error_code) for record in audit.records] == [
        ("intent", None), ("outcome", expected_code),
    ]
    if failure == "budget":
        assert activity == []
        assert budget.snapshot().calls_reserved == budget.snapshot().calls_used == 0
        assert audit.records[-1].execution_state == "not_executed"
    else:
        assert activity == ["open", "close:timeout"]


@pytest.mark.parametrize("times_out", [False, True])
async def test_transaction_waits_for_active_borrow_before_finalization(times_out: bool) -> None:
    clock = FakeClock()
    sealed = asyncio.Event()
    finalizations: list[str] = []

    class ObservableBorrowGuard(ScopedBorrowGuard):
        def seal(self) -> None:
            super().seal()
            sealed.set()

    guard = ObservableBorrowGuard()

    class Transaction:
        value = "view"
        borrow_guard = guard

        async def commit(self) -> CommitResult:
            assert guard.is_sealed and guard.active_borrows == 0
            finalizations.append("commit")
            return CommitResult(state="committed")

        async def rollback(self) -> RollbackResult:
            assert guard.is_sealed and guard.active_borrows == 0
            finalizations.append("rollback")
            return RollbackResult(state="rolled_back")

    class TransactionFactory:
        inject_key = InjectKey("transaction", str)
        depends_on = ()

        async def begin(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> Transaction:
            return Transaction()

    async def run(inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
        guard.enter()
        return {"y": inputs["x"]}

    registry = Registry()
    registry.register("mod.borrowed", _SimpleModule(run))
    executor = Executor(
        registry,
        authorizer=_AllowAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        unit_of_work_factory=TransactionFactory(),
        settings=ExecutorSettings(global_timeout_ms=10),
        clock=clock,
    )
    task = asyncio.create_task(executor.invoke("mod.borrowed", {"x": 1}, context=_ctx(clock)))
    try:
        await asyncio.wait_for(sealed.wait(), 1)
        assert finalizations == [] and not task.done()
        if times_out:
            clock.advance(10)
            outcome = await asyncio.wait_for(task, 1)
            assert outcome.status == "timed_out"
            assert outcome.commit_state == "unknown"
            assert executor.active_attempts_count > 0
            assert finalizations == []
    finally:
        guard.exit()
    outcome = await asyncio.wait_for(task, 1)
    await asyncio.wait_for(executor.wait_for_active_attempts(), 1)
    assert finalizations == (["rollback"] if times_out else ["commit"])
    if not times_out:
        assert outcome.commit_state == "committed"


# ---------------------------------------------------------------------------
# IV-07: Step 7 request_approval / verify_approval obey global timeout deadline
# ---------------------------------------------------------------------------


@pytest.mark.asyncio
async def test_iv07_request_approval_obeys_global_deadline() -> None:
    clock = FakeClock(1000)
    entered = asyncio.Event()
    dispatched = 0

    class HangingApprovalHandler:
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            entered.set()
            await asyncio.Future()
            return ApprovalResult(status="approved")

        async def verify_approval(self, credential: str, binding: Any, now_ms: int) -> ApprovalVerification:
            entered.set()
            await asyncio.Future()
            return ApprovalVerification(valid=True, status="approved")

        async def consume_approval(self, credential: str, binding: Any, now_ms: int) -> ApprovalConsumeResult:
            return ApprovalConsumeResult(consumed=True, status="consumed")

    async def run(inputs: dict[str, Any], ctx: Context[Any]) -> dict[str, Any]:
        nonlocal dispatched
        dispatched += 1
        return {"y": inputs["x"]}

    reg = Registry()
    reg.register("mod.a", _SimpleModule(run, annotations=ModuleAnnotations(requires_approval=True)))
    sink = InMemoryAuditSink()
    ex = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=sink,
        approval_handler=HangingApprovalHandler(),
        clock=clock,
        settings=ExecutorSettings(global_timeout_ms=50),
    )

    task = asyncio.create_task(ex.call_async("mod.a", {"x": 1}, context=_ctx(clock)))
    await entered.wait()
    await asyncio.sleep(0)
    clock.advance(60)
    with pytest.raises(ModuleTimeoutError):
        await task
    assert dispatched == 0
    assert any(r.phase == "outcome" and r.execution_state == "not_executed" for r in sink.records)


# ---------------------------------------------------------------------------
# IV-23 / IV-24: Required pending approval audit & ApprovalAuditCoordinator gate
# ---------------------------------------------------------------------------


class _PendingApprovalHandler:
    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        return ApprovalResult(status="pending", audit_id="apr-corr-1")

    async def verify_approval(self, credential: str, binding: Any, now_ms: int) -> ApprovalVerification:
        return ApprovalVerification(valid=True, status="approved")

    async def consume_approval(self, credential: str, binding: Any, now_ms: int) -> ApprovalConsumeResult:
        return ApprovalConsumeResult(consumed=True, status="consumed")


@pytest.mark.parametrize("confirmation", ["stall", "malformed"])
async def test_pending_confirmation_fails_closed(confirmation: str) -> None:
    clock = FakeClock()
    entered = asyncio.Event()

    class Audit(InMemoryAuditSink):
        async def record(self, entry: AuditRecord) -> Any:
            if entry.phase == "outcome":
                clock.advance(1500)
            return await super().record(entry)

    class Coordinator:
        async def confirm_approval_audit(self, *_args: Any) -> AuditGateConfirmResult:
            entered.set()
            if confirmation == "malformed":
                return AuditGateConfirmResult(confirmed="indeterminate")  # type: ignore[arg-type]
            await asyncio.Future()
            pytest.fail("Indeterminate confirmation cannot produce a receipt")

    async def run(inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
        pytest.fail("Pending approval cannot enter the module")

    registry = Registry()
    registry.register("mod.confirm", _SimpleModule(run, annotations=ModuleAnnotations(requires_approval=True)))
    executor = Executor(
        registry,
        authorizer=_AllowAuthorizer(),
        audit_sink=Audit(),
        approval_handler=_PendingApprovalHandler(),
        approval_audit_coordinator=Coordinator(),
        clock=clock,
    )
    task = asyncio.create_task(executor.invoke("mod.confirm", {"x": 1}, context=_ctx(clock)))
    await asyncio.wait_for(entered.wait(), 1)
    if confirmation == "stall":
        clock.advance(500)
    result = await asyncio.wait_for(task, 1)
    assert result.error.code == "AUDIT_PRE_DISPATCH_FAILED"
    assert result.executed is False
    assert result.recovery.action == "reconcile"


@pytest.mark.parametrize("decision", ["pending", "rejected", "timeout"])
async def test_approval_errors_publish_only_safe_decision_data(decision: str) -> None:
    class Handler(_PendingApprovalHandler):
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            return ApprovalResult(status=decision, reason="private fixture note", metadata={"fixture": "internal"})

    async def run(inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
        pytest.fail("Unapproved module must never execute")

    registry = Registry()
    registry.register("mod.review", _SimpleModule(run, annotations=ModuleAnnotations(requires_approval=True)))
    executor = Executor(registry, authorizer=_AllowAuthorizer(), approval_handler=Handler(), audit_disabled=True)
    if decision == "pending":
        result = await executor.invoke("mod.review", {"x": 1}, context=_ctx())
        assert result.status == "pending_approval"
        assert result.approval.approval_correlation_id is None
        assert result.recovery.action == "await_approval"
    else:
        with pytest.raises(ModuleError) as caught:
            await executor.call_async("mod.review", {"x": 1}, context=_ctx())
        expected_code = "APPROVAL_DENIED" if decision == "rejected" else "APPROVAL_TIMEOUT"
        assert caught.value.code == expected_code
        assert caught.value.result.reason is None
        assert not caught.value.result.metadata


class _FailingAuditSink:
    async def append(self, record: AuditRecord) -> None:
        raise RuntimeError("audit storage offline")


async def test_trusted_tenant_partition_is_shared_by_approval_and_execution() -> None:
    partitions: list[str] = []

    class Handler(_PendingApprovalHandler):
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            partitions.append(request.binding.scope.partition_id)
            return ApprovalResult(status="approved")

    class Guard:
        def acquire(self, view: AdmissionView) -> Any:
            partitions.append(view.partition_id)
            return self

        def record_outcome(self, facts: PermitOutcomeFacts) -> None:
            pass

        def release_capacity(self) -> None:
            pass

    class Factory:
        inject_key = InjectKey("tenant.resource", str)
        depends_on = ()
        value = "resource"

        async def open(self, scope: ResourceScope, resources: Mapping[Any, Any]) -> Any:
            partitions.append(scope.partition_id)
            return self

        async def close(self, reason: CloseReason) -> None:
            pass

    async def run(inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
        return {"y": inputs["x"]}

    registry = Registry()
    registry.register("mod.partition", _SimpleModule(run, annotations=ModuleAnnotations(requires_approval=True)))
    executor = Executor(
        registry,
        authorizer=_AllowAuthorizer(),
        approval_handler=Handler(),
        audit_disabled=True,
        admission_guards=[Guard()],
        resource_factories=[Factory()],
    )
    context = Context.create(identity=Identity(id="test", attrs={"tenant_id": "tenant-a"}))
    assert await executor.call_async("mod.partition", {"x": 1}, context=context) == {"y": 1}
    assert partitions == ["tenant-a"] * 3


@pytest.mark.asyncio
async def test_iv23_pending_approval_fails_closed_when_audit_or_coordinator_fails() -> None:
    reg = Registry()

    async def run(inputs: dict[str, Any], ctx: Context[Any]) -> dict[str, Any]:
        return {"y": inputs["x"]}

    reg.register("mod.p", _SimpleModule(run, annotations=ModuleAnnotations(requires_approval=True)))

    coord_calls: list[tuple[str, str, str, str]] = []

    class RecordingCoordinator:
        def __init__(self, ok: bool) -> None:
            self.ok = ok

        async def confirm_approval_audit(
            self, approval_id: str, attempt_id: str, audit_record_id: str, audit_ack: str
        ) -> AuditGateConfirmResult:
            coord_calls.append((approval_id, attempt_id, audit_record_id, audit_ack))
            return AuditGateConfirmResult(confirmed=self.ok, gate_state="confirmed" if self.ok else "failed")

    # Case A: audit sink fails -> AUDIT_PRE_DISPATCH_FAILED, coordinator NEVER called
    ex_a = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=_FailingAuditSink(),
        audit_failure_policy="fail_closed",
        approval_handler=_PendingApprovalHandler(),
        approval_audit_coordinator=RecordingCoordinator(ok=True),
    )
    with pytest.raises(ModuleError) as exc_a:
        await ex_a.call_async("mod.p", {"x": 1}, context=_ctx())
    assert exc_a.value.code == "AUDIT_PRE_DISPATCH_FAILED"
    assert exc_a.value.details["audit_status"] == "pre_dispatch_outcome_failed"
    assert exc_a.value.details["execution_state"] == "not_executed"
    assert coord_calls == []

    # Case B: audit succeeds, coordinator rejects -> AUDIT_PRE_DISPATCH_FAILED + activation_pending_reconcile
    sink_b = InMemoryAuditSink()
    ex_b = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=sink_b,
        audit_failure_policy="fail_closed",
        approval_handler=_PendingApprovalHandler(),
        approval_audit_coordinator=RecordingCoordinator(ok=False),
    )
    with pytest.raises(ModuleError) as exc_b:
        await ex_b.call_async("mod.p", {"x": 1}, context=_ctx())
    assert exc_b.value.code == "AUDIT_PRE_DISPATCH_FAILED"
    assert exc_b.value.details.get("activation_pending_reconcile") is True
    assert len(coord_calls) == 1

    # Case C: audit succeeds AND coordinator confirms -> ApprovalPendingError
    sink_c = InMemoryAuditSink()
    ex_c = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=sink_c,
        audit_failure_policy="fail_closed",
        approval_handler=_PendingApprovalHandler(),
        approval_audit_coordinator=RecordingCoordinator(ok=True),
    )
    with pytest.raises(ApprovalPendingError):
        await ex_c.call_async("mod.p", {"x": 1}, context=_ctx())
    assert len(coord_calls) == 2


# ---------------------------------------------------------------------------
# EX-03 / EX-09 / EX-10 / EX-08: AdmissionGuard & OutcomeObserver
# ---------------------------------------------------------------------------


@pytest.mark.asyncio
async def test_ex03_ex10_admission_guard_abort_and_reverse_release() -> None:
    events: list[str] = []

    class TrackingPermit:
        def __init__(self, name: str) -> None:
            self.name = name

        def record_outcome(self, facts: PermitOutcomeFacts) -> None:
            events.append(f"record:{self.name}:dispatched={facts.dispatched}:{facts.error_code}")

        def release_capacity(self) -> None:
            events.append(f"release:{self.name}")

    class PassGuard:
        def __init__(self, name: str) -> None:
            self.name = name

        def acquire(self, view: AdmissionView) -> TrackingPermit:
            events.append(f"acquire:{self.name}:{view.partition_id}:{view.module_id}")
            return TrackingPermit(self.name)

    class RejectGuard:
        def acquire(self, view: AdmissionView) -> Any:
            events.append("acquire:reject")
            raise ModuleError(code="CIRCUIT_OPEN", message="breaker open", retryable=True)

    dispatched = 0

    async def run(inputs: dict[str, Any], ctx: Context[Any]) -> dict[str, Any]:
        nonlocal dispatched
        dispatched += 1
        return {"y": inputs["x"]}

    reg = Registry()
    reg.register("mod.g", _SimpleModule(run))

    # Subcase 1: Second guard rejects -> first permit aborted & released, D=0
    ex = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        admission_guards=[PassGuard("g1"), RejectGuard()],
    )
    with pytest.raises(ModuleError) as exc:
        await ex.call_async("mod.g", {"x": 1}, context=_ctx())
    assert exc.value.code == "CIRCUIT_OPEN"
    assert dispatched == 0
    assert events == [
        "acquire:g1:p1:mod.g",
        "acquire:reject",
        "record:g1:dispatched=False:CIRCUIT_OPEN",
        "release:g1",
    ]

    # Subcase 2: Guards pass, then Step 8 intent audit fails -> permits released in reverse order
    events.clear()
    ex2 = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=_FailingAuditSink(),
        audit_failure_policy="fail_closed",
        admission_guards=[PassGuard("g1"), PassGuard("g2")],
    )
    with pytest.raises(ModuleError) as exc2:
        await ex2.call_async("mod.g", {"x": 1}, context=_ctx())
    assert exc2.value.code == "AUDIT_RESERVATION_FAILED"
    assert dispatched == 0
    assert events == [
        "acquire:g1:p1:mod.g",
        "acquire:g2:p1:mod.g",
        "record:g1:dispatched=False:AUDIT_RESERVATION_FAILED",
        "record:g2:dispatched=False:AUDIT_RESERVATION_FAILED",
        "release:g2",
        "release:g1",
    ]


@pytest.mark.asyncio
async def test_ex09_timeout_holds_permit_capacity_until_producer_exits() -> None:
    clock = FakeClock(1000)
    entered = asyncio.Event()
    release_gate = asyncio.Event()
    events: list[str] = []

    class ProbePermit:
        def record_outcome(self, facts: PermitOutcomeFacts) -> None:
            events.append(f"record:timed_out={facts.timed_out}:state={facts.execution_state}")

        def release_capacity(self) -> None:
            events.append("release")

    class ProbeGuard:
        def acquire(self, view: AdmissionView) -> ProbePermit:
            events.append("acquire")
            return ProbePermit()

    async def slow_non_cooperative(inputs: dict[str, Any], ctx: Context[Any]) -> dict[str, Any]:
        entered.set()
        try:
            await release_gate.wait()
        except asyncio.CancelledError:
            await release_gate.wait()
        events.append("producer_exited")
        return {"y": 1}

    reg = Registry()
    reg.register("mod.slow", _SimpleModule(slow_non_cooperative))
    ex = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        admission_guards=[ProbeGuard()],
        clock=clock,
        settings=ExecutorSettings(default_timeout_ms=50),
    )
    cfg = ex._governed_config

    call_task = asyncio.create_task(ex.call_async("mod.slow", {"x": 1}, context=_ctx(clock)))
    await entered.wait()
    await asyncio.sleep(0)
    clock.advance(60)
    with pytest.raises(ModuleTimeoutError) as exc:
        await call_task
    assert exc.value.retryable is False
    # Settlement recorded outcome, but capacity MUST NOT be released yet while producer is still running!
    assert "record:timed_out=True:state=unknown" in events
    assert "release" not in events

    release_gate.set()
    await ex.wait_for_active_attempts()
    if cfg._execution_cleanup_tasks:
        await asyncio.gather(*list(cfg._execution_cleanup_tasks), return_exceptions=True)
    assert events.index("producer_exited") < events.index("release")


# ---------------------------------------------------------------------------
# WR-01..WR-08 & EX-08: ResourceFactory, UnitOfWork, typed InjectKey, OutcomeObserver
# ---------------------------------------------------------------------------


@dataclass
class _ScopedDbView:
    rows: list[str]

    def insert(self, item: str) -> None:
        self.rows.append(item)


@pytest.mark.asyncio
async def test_wr_resources_uow_validate_before_commit_and_observer_isolation() -> None:
    lifecycle: list[str] = []
    cache_key: InjectKey[dict[str, str]] = InjectKey("cache")
    db_key: InjectKey[_ScopedDbView] = InjectKey("db")

    class CacheLease:
        def __init__(self, value: dict[str, str]) -> None:
            self.value = value

        async def close(self, reason: CloseReason) -> None:
            lifecycle.append("close:cache")

    class CacheFactory:
        inject_key = cache_key
        depends_on: tuple[InjectKey[Any], ...] = ()

        async def open(self, scope: ResourceScope, resources: Mapping[InjectKey[Any], Any]) -> CacheLease:
            lifecycle.append("open:cache")
            return CacheLease({"env": "test"})

    class FakeUoW:
        def __init__(self, commit_mode: str) -> None:
            self.value = _ScopedDbView(rows=[])
            self._commit_mode = commit_mode

        async def commit(self) -> CommitResult:
            lifecycle.append("uow:commit")
            return CommitResult(state=self._commit_mode)  # type: ignore[arg-type]

        async def rollback(self) -> RollbackResult:
            lifecycle.append("uow:rollback")
            return RollbackResult(state="rolled_back")

    class FakeUoWFactory:
        inject_key = db_key
        depends_on = (cache_key,)

        def __init__(self, commit_mode: str = "committed", fail_begin: bool = False) -> None:
            self._commit_mode = commit_mode
            self._fail_begin = fail_begin

        async def begin(self, scope: ResourceScope, resources: Mapping[InjectKey[Any], Any]) -> FakeUoW:
            assert cache_key in resources
            lifecycle.append("uow:begin")
            if self._fail_begin:
                raise RuntimeError("pool exhausted")
            return FakeUoW(self._commit_mode)

    observed: list[dict[str, Any]] = []

    class FaultyObserver:
        def observe(self, snap: dict[str, Any]) -> None:
            observed.append(snap)
            raise RuntimeError("observer boom")

    # 1. Happy path: inject scoped view (NO commit/rollback methods), commit after validation, close resources
    async def happy(inputs: dict[str, Any], ctx: Context[Any]) -> dict[str, Any]:
        cache = ctx.inject(cache_key)
        db = ctx.inject(db_key)
        assert not hasattr(db, "commit")
        assert not hasattr(db, "rollback")
        db.insert(cache["env"])
        lifecycle.append("execute")
        return {"y": inputs["x"] + 1}

    reg = Registry()
    reg.register("mod.tx", _SimpleModule(happy))
    ex = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        resource_factories=[CacheFactory()],
        unit_of_work_factory=FakeUoWFactory("committed"),
        outcome_observers=[FaultyObserver()],
    )
    out = await ex.call_async("mod.tx", {"x": 4}, context=_ctx())
    assert out == {"y": 5}
    assert lifecycle == ["open:cache", "uow:begin", "execute", "uow:commit", "close:cache"]
    assert observed[-1]["commit_state"] == "committed"

    # 2. Output validation fails -> MUST rollback BEFORE commit (commit never called)
    lifecycle.clear()

    async def bad_output(inputs: dict[str, Any], ctx: Context[Any]) -> dict[str, Any]:
        lifecycle.append("execute")
        return {"wrong": "shape"}

    reg.register("mod.badout", _SimpleModule(bad_output))
    with pytest.raises(SchemaValidationError):
        await ex.call_async("mod.badout", {"x": 1}, context=_ctx())
    assert lifecycle == ["open:cache", "uow:begin", "execute", "uow:rollback", "close:cache"]
    assert observed[-1]["commit_state"] == "rolled_back"

    # 3. Commit ack lost -> TRANSACTION_COMMIT_UNKNOWN, commit_state=unknown, retryable=False
    lifecycle.clear()
    ex_unk = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        resource_factories=[CacheFactory()],
        unit_of_work_factory=FakeUoWFactory("unknown"),
        outcome_observers=[FaultyObserver()],
    )
    with pytest.raises(ModuleError) as exc_u:
        await ex_unk.call_async("mod.tx", {"x": 1}, context=_ctx())
    assert exc_u.value.code == "TRANSACTION_COMMIT_UNKNOWN"
    assert exc_u.value.retryable is False
    assert observed[-1]["commit_state"] == "unknown"
    assert observed[-1]["execution_state"] == "unknown"

    # 4. UnitOfWork begin fails -> TRANSACTION_BEGIN_FAILED, cache closed, D=0
    lifecycle.clear()
    ex_beg = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        resource_factories=[CacheFactory()],
        unit_of_work_factory=FakeUoWFactory(fail_begin=True),
    )
    with pytest.raises(ModuleError) as exc_b:
        await ex_beg.call_async("mod.tx", {"x": 1}, context=_ctx())
    assert exc_b.value.code == "TRANSACTION_BEGIN_FAILED"
    assert lifecycle == ["open:cache", "uow:begin", "close:cache"]

    # 5. WR-08: Streaming rejects UnitOfWorkFactory with CONFIG_INVALID
    reg.register("mod.stream", _StreamModule(happy))
    with pytest.raises(ModuleError) as exc_s:
        async for _ in ex.stream("mod.stream", {"x": 1}, context=_ctx()):
            pass
    assert exc_s.value.code == "CONFIG_INVALID"


@pytest.mark.asyncio
async def test_w5_iv19_real_step_timed_trace_and_public_lifecycle_compose() -> None:
    from apcore.client import APCore
    from apcore.lifecycle import LifecycleOperation

    clock = FakeClock(5000)

    async def timed_run(inputs: dict[str, Any], ctx: Context[Any]) -> dict[str, Any]:
        clock.advance(25)
        return {"y": inputs["x"] * 2}

    reg = Registry()
    reg.register("mod.trace", _SimpleModule(timed_run))
    ex = Executor(
        reg,
        authorizer=_AllowAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        clock=clock,
    )
    out, trace = await ex.call_async_with_trace("mod.trace", {"x": 3}, context=_ctx(clock))
    assert out == {"y": 6}
    assert trace.success is True
    assert [s.name for s in trace.steps] == [
        "context_creation",
        "module_lookup",
        "pre_execute_authorization",
        "input_normalization",
        "input_validation",
        "post_validation_authorization",
        "approval_verification",
        "dispatch_admission",
        "execute",
        "output_validation",
        "audit_outcome",
    ]
    exec_step = next(s for s in trace.steps if s.name == "execute")
    assert exec_step.duration_ms == 25
    assert trace.total_duration_ms == 25

    # AP-08: Public LifecycleOperation.compose works without touching private Core attrs
    client = APCore.local()
    source = client.start_shutdown()
    seen_ids: list[str] = []
    composed = LifecycleOperation.compose(
        source,
        finalize=lambda rep: (seen_ids.append(rep.operation_id), "completed")[1],
        event_flush="pending",
    )
    assert composed.operation_id == source.operation_id
    rep = await composed.wait()
    assert rep.status == "completed"
    assert rep.event_flush == "completed"
    assert seen_ids == [source.operation_id]

