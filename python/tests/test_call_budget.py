"""Budget accounting through SDK call, preflight, and stream entry points."""

import asyncio
from collections.abc import AsyncIterator
from typing import Any

import pytest

from apcore import (
    APCore, APCoreOptions, AllowAllAuthorizer, CallBudget, CancelToken, Context, InMemoryAuditSink, Middleware,
)
from apcore.approval import ApprovalRequest, ApprovalResult, InMemoryGovernedApprovalHandler
from apcore.audit import AuditRecord
from apcore.errors import ApprovalPendingError, CallBudgetExceededError, InvalidInputError, ModuleError
from apcore.middleware.base import RetrySignal
from conformance.canonical_fixtures import load_fixture


def _client(
    *, approval_handler: InMemoryGovernedApprovalHandler | None = None, audit_sink: InMemoryAuditSink | None = None
) -> APCore:
    return APCore(options=APCoreOptions(
        authorizer=AllowAllAuthorizer(),
        audit_sink=audit_sink if audit_sink is not None else InMemoryAuditSink(),
        approval_handler=approval_handler,
    ))


@pytest.mark.parametrize("case", load_fixture("call_budget.json")["test_cases"], ids=lambda case: case["id"])
async def test_canonical_call_budget(case: dict[str, Any]) -> None:
    client = _client()
    module_id = case["module_id"]

    @client.module(module_id)
    def account(actual_cost: int | None, ctx: Context[Any]) -> bool:
        """Report the fixture's cost when provided."""
        if actual_cost is not None:
            ctx.record_cost(actual_cost)
        return True

    budget = CallBudget(
        max_calls=case["max_calls"],
        max_cost=case["max_cost"],
        estimated_costs={module_id: case["estimated_cost"]},
    )
    root: Context[Any] = Context.create().with_budget(budget)
    for invocation, expected in zip(case["calls"], case["expected"], strict=True):
        inputs = {"actual_cost": invocation["actual_cost"]}
        if expected["error_code"] is None:
            assert await client.call_async(module_id, inputs, root) == {"result": True}
        else:
            with pytest.raises(CallBudgetExceededError) as denial:
                await client.call_async(module_id, inputs, root)
            assert denial.value.code == expected["error_code"]
        snapshot = budget.snapshot()
        assert snapshot.calls_used == expected["calls_used"]
        assert snapshot.calls_reserved == expected["calls_reserved"]
        assert snapshot.cost_used == expected["cost_used"]


async def test_large_aggregate_snapshot_stays_in_the_portable_integer_range() -> None:
    client = _client()
    maximum = (1 << 53) - 1
    budget = CallBudget()
    root = Context.create().with_budget(budget)

    @client.module("budget.maximum")
    def charge(ctx: Context[Any]) -> None:
        """Record one invocation's largest portable cost."""
        ctx.record_cost(maximum)

    await client.call_async("budget.maximum", {}, root)
    await client.call_async("budget.maximum", {}, root)
    assert budget.snapshot().calls_used == 2
    assert budget.snapshot().cost_used == maximum


async def test_budget_preflight_is_free_and_actual_cost_replaces_the_estimate() -> None:
    client = _client()

    @client.module("budget.calculate")
    def calculate(actual: int, ctx: Context[Any]) -> int:
        ctx.record_cost(actual)
        return actual

    estimates = {"budget.calculate": 2}
    budget = CallBudget(max_calls=2, max_cost=5, estimated_costs=estimates)
    estimates["budget.calculate"] = 20
    base: Context[Any] = Context.create()
    ctx = base.with_budget(budget)
    assert ctx.serialize() == base.serialize()
    initial = budget.snapshot()
    assert (initial.calls_used, initial.calls_reserved, initial.cost_used) == (0, 0, 0)
    assert (await client.validate_async("budget.calculate", {"actual": 0}, ctx)).valid
    assert budget.snapshot() == initial

    assert await client.call_async("budget.calculate", {"actual": 0}, ctx) == {"result": 0}
    assert budget.snapshot().cost_used == 0
    with pytest.raises(ModuleError) as denied:
        await client.call_async("budget.calculate", {"actual": 6}, ctx)
    assert denied.value.code == "CALL_BUDGET_EXCEEDED"
    assert denied.value.details["dimension"] == "cost"
    assert denied.value.retryable is False
    spent = budget.snapshot()
    assert (spent.calls_used, spent.calls_reserved, spent.cost_used) == (2, 0, 6)


@pytest.mark.parametrize("max_calls, max_cost", [(0, None), (None, 0)])
async def test_preflight_ignores_budget_limits(max_calls: int | None, max_cost: int | None) -> None:
    client = _client()

    @client.module("budget.preflight")
    def target() -> bool:
        raise AssertionError("Preflight must not execute the module")

    budget = CallBudget(max_calls=max_calls, max_cost=max_cost, estimated_costs={"budget.preflight": 1})
    context = Context.create().with_budget(budget)
    initial = budget.snapshot()
    assert (await client.validate_async("budget.preflight", {}, context)).valid
    assert budget.snapshot() == initial


async def test_handler_can_preserve_its_result_after_a_reported_cost_overrun() -> None:
    client = _client()
    budget = CallBudget(max_cost=1)
    context = Context.create().with_budget(budget)

    @client.module("budget.report")
    def report(ctx: Context[Any]) -> bool:
        with pytest.raises(CallBudgetExceededError, match="cost"):
            ctx.record_cost(2)
        return True

    assert await client.call_async("budget.report", {}, context) == {"result": True}
    with pytest.raises(CallBudgetExceededError, match="cost"):
        await client.call_async("budget.report", {}, context)
    snapshot = budget.snapshot()
    assert (snapshot.calls_used, snapshot.calls_reserved, snapshot.cost_used) == (1, 0, 2)


async def test_pending_approval_precedes_the_dispatch_cost_check() -> None:
    client = _client(approval_handler=InMemoryGovernedApprovalHandler(default_decision="pending"))

    @client.module("budget.review", requires_approval=True)
    def review() -> bool:
        raise AssertionError("Pending approval must not execute the module")

    budget = CallBudget(max_calls=1, max_cost=0, estimated_costs={"budget.review": 1})
    context = Context.create().with_budget(budget)
    initial = budget.snapshot()
    with pytest.raises(ApprovalPendingError):
        await client.call_async("budget.review", {}, context)
    assert budget.snapshot() == initial


async def test_budget_holds_a_concurrent_slot_then_releases_on_pending() -> None:
    entered, unblock = asyncio.Event(), asyncio.Event()

    class PendingHandler(InMemoryGovernedApprovalHandler):
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            entered.set()
            await unblock.wait()
            return await super().request_approval(request)

    client = _client(approval_handler=PendingHandler(default_decision="pending"))

    @client.module("budget.pending", requires_approval=True)
    def pending() -> int:
        raise AssertionError("Pending approval must never execute")

    @client.module("budget.direct")
    def direct() -> int:
        return 1

    budget = CallBudget(max_calls=1)
    ctx: Context[Any] = Context.create().with_budget(budget)
    held = asyncio.create_task(client.call_async("budget.pending", {}, ctx))
    await entered.wait()
    assert budget.snapshot().calls_reserved == 1
    with pytest.raises(ModuleError) as denied:
        await client.call_async("budget.direct", {}, ctx)
    assert denied.value.details["dimension"] == "calls"
    unblock.set()
    with pytest.raises(ApprovalPendingError):
        await held
    assert budget.snapshot().calls_reserved == budget.snapshot().calls_used == 0
    assert await client.call_async("budget.direct", {}, ctx) == {"result": 1}


async def test_budget_charges_distinct_invocations_and_counts_streams_once() -> None:
    client = _client()

    @client.module("budget.retry")
    def fail(retry: bool) -> bool:
        if not retry:
            raise ValueError("once")
        return retry

    class RetryOnce(Middleware):
        def on_error(
            self, module_id: str, inputs: dict[str, Any], error: Exception, context: Any
        ) -> RetrySignal | None:
            return RetrySignal({"retry": True}) if not inputs.get("retry") else None

    client.use(RetryOnce())
    budget = CallBudget(max_calls=3, estimated_costs={"budget.retry": 2, "budget.stream": 1})
    ctx: Context[Any] = Context.create().with_budget(budget)
    with pytest.raises(ModuleError):
        await client.call_async("budget.retry", {"retry": False}, ctx)
    assert budget.snapshot().calls_used == 1
    assert await client.call_async("budget.retry", {"retry": True}, ctx) == {"result": True}
    assert budget.snapshot().calls_used == 2
    assert budget.snapshot().cost_used == 4

    class Stream:
        description = "Return streaming results"
        input_schema = output_schema = {"type": "object"}
        annotations = {"streaming": True}

        def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            raise AssertionError("Streaming must not invoke execute")

        async def stream(self, inputs: dict[str, Any], context: Context[Any]) -> AsyncIterator[dict[str, Any]]:
            context.record_cost(4)
            yield {"first": True}
            yield {"second": True}

    client.register("budget.stream", Stream())
    stream = client.stream("budget.stream", {}, ctx)
    assert budget.snapshot().calls_used == 2
    assert [chunk async for chunk in stream] == [{"first": True}, {"second": True}]
    spent = budget.snapshot()
    assert (spent.calls_used, spent.calls_reserved, spent.cost_used) == (3, 0, 8)


async def test_budget_releases_a_reservation_on_pre_dispatch_cancellation() -> None:
    from apcore.cancel import ExecutionCancelledError

    token = CancelToken()

    class CancelBeforeDispatch(InMemoryAuditSink):
        async def record(self, entry: AuditRecord):
            if entry.phase == "intent":
                token.cancel()
            return await super().record(entry)

    client = _client(audit_sink=CancelBeforeDispatch())

    @client.module("budget.cancel")
    def never() -> int:
        raise AssertionError("Cancelled execution must not dispatch")

    budget = CallBudget(max_calls=1)
    base: Context[Any] = Context.create(cancel_token=token)
    with pytest.raises(ExecutionCancelledError):
        await client.call_async("budget.cancel", {}, base.with_budget(budget))
    assert budget.snapshot().calls_reserved == budget.snapshot().calls_used == 0


async def test_budget_is_shared_by_nested_governed_calls() -> None:
    client = _client()
    entered: list[str] = []

    @client.module("budget.parent")
    async def parent(ctx: Context[Any]) -> bool:
        entered.append("parent")
        await client.call_async("budget.child", {}, ctx)
        return True

    @client.module("budget.child")
    async def child() -> bool:
        entered.append("child")
        return True

    budget = CallBudget(max_calls=1)
    ctx: Context[Any] = Context.create().with_budget(budget)
    with pytest.raises(CallBudgetExceededError):
        await client.call_async("budget.parent", {}, ctx)
    assert entered == ["parent"]
    assert budget.snapshot().calls_used == 1


def test_call_cost_must_use_nonnegative_safe_integers() -> None:
    for value in (-1, True, 1 << 53):
        with pytest.raises(InvalidInputError):
            CallBudget(max_calls=value)
        with pytest.raises(InvalidInputError):
            CallBudget(estimated_costs={"budget.action": value})
