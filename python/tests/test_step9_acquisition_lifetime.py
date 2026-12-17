"""Execution boundary, transaction ambiguity and resource lifetime regressions."""

import asyncio
from contextvars import ContextVar

import pytest

from apcore import AllowAllAuthorizer, Context, Executor, InMemoryAuditSink, ModuleTimeoutError, Registry
from apcore.cancel import ExecutionCancelledError
from apcore.clock import FakeClock
from apcore.errors import ModuleError
from apcore.executor import ExecutorSettings
from apcore.resources import CommitResult, InjectKey, RollbackResult


class Demo:
    description = "Step 9 probe"
    input_schema = output_schema = {"type": "object"}

    async def execute(self, inputs, context):
        raise AssertionError("Unexpected dispatch")


def executor(module, **options):
    registry = Registry()
    registry.register("test.acquisition", module)
    audit = InMemoryAuditSink()
    return Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=audit, **options), registry, audit


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", ["call", "rollback", "stream", "fallback"])
async def test_contextvars_survive_acquisition_and_cleanup(mode):
    events = []
    resource = ContextVar("resource", default="outside")
    transaction = ContextVar("transaction", default="outside")

    class Factory:
        inject_key = InjectKey("resource")
        depends_on = ()
        value = {}

        async def open(self, scope, resources):
            self.token = resource.set("inside")
            return self

        async def close(self, reason):
            resource.reset(self.token)
            events.append(("close", resource.get(), transaction.get()))

    class Transaction:
        inject_key = InjectKey("transaction")
        depends_on = ()
        value = {}

        async def begin(self, scope, resources):
            self.token = transaction.set("active")
            return self

        async def commit(self):
            transaction.reset(self.token)
            events.append(("commit", resource.get(), transaction.get()))
            return CommitResult("committed")

        async def rollback(self):
            transaction.reset(self.token)
            events.append(("rollback", resource.get(), transaction.get()))
            return RollbackResult("rolled_back")

    class Module(Demo):
        async def execute(self, inputs, context):
            events.append(("execute", resource.get(), transaction.get()))
            if mode == "rollback":
                raise ValueError("rollback")
            return {}

    class Native(Module):
        async def stream(self, inputs, context):
            yield await self.execute(inputs, context)

    streaming = mode in {"stream", "fallback"}
    exe, _, _ = executor(
        Native() if mode == "stream" else Module(),
        resource_factories=[Factory()],
        unit_of_work_factory=None if streaming else Transaction(),
    )
    if streaming:
        assert [item async for item in exe.stream("test.acquisition", {})] == [{}]
    else:
        result = await exe.invoke("test.acquisition", {})
        assert result.commit_state == ("rolled_back" if mode == "rollback" else "committed")
    assert events == [
        ("execute", "inside", "outside" if streaming else "active"),
        *([] if streaming else [("rollback" if mode == "rollback" else "commit", "inside", "outside")]),
        ("close", "outside", "outside"),
    ]
    assert (resource.get(), transaction.get()) == ("outside", "outside")


@pytest.mark.asyncio
@pytest.mark.parametrize("stage", ["open", "stream", "begin"])
@pytest.mark.parametrize("cause", ["timeout", "cancel", "error"])
async def test_first_factory_interruption_is_not_retryable(stage, cause):
    class Factory:
        inject_key = InjectKey("resource")
        depends_on = ()

        async def open(self, scope, resources):
            if cause == "timeout":
                raise ModuleTimeoutError(scope.module_id, 10)
            if cause == "cancel":
                scope.cancel_token.cancel("caller_cancelled")
                raise ExecutionCancelledError()
            raise OSError("lost response")

        begin = open

    options = {"unit_of_work_factory": Factory()} if stage == "begin" else {"resource_factories": [Factory()]}
    exe, _, audit = executor(Demo(), **options)
    code = {
        "timeout": "MODULE_TIMEOUT",
        "cancel": "EXECUTION_CANCELLED",
        "error": "TRANSACTION_BEGIN_FAILED" if stage == "begin" else "RESOURCE_ACQUISITION_FAILED",
    }[cause]
    if stage == "stream":
        stream = exe.stream_with_completion("test.acquisition", {})
        with pytest.raises(ModuleError) as caught:
            await anext(stream.chunks)
        assert caught.value.code == code
        outcome = await stream.completion()
    else:
        outcome = await exe.invoke("test.acquisition", {})
        assert outcome.error.code == code
        assert outcome.recovery.action == "reconcile"
    assert outcome.execution_state == "unknown"
    assert outcome.retryable is False
    assert outcome.commit_state == ("unknown" if stage == "begin" else "not_applicable")
    assert audit.records[-1].execution_state == outcome.execution_state
    assert audit.records[-1].commit_state == outcome.commit_state


@pytest.mark.asyncio
async def test_cancelling_drain_waiter_cannot_interrupt_late_close():
    clock = FakeClock(0)
    opening, resume, closing, finish = (asyncio.Event() for _ in range(4))
    events = []
    key = ContextVar("resource", default="outside")

    class Factory:
        inject_key = InjectKey("resource")
        depends_on = ()
        value = {}

        async def open(self, scope, resources):
            self.token = key.set("inside")
            opening.set()
            await resume.wait()
            return self

        async def close(self, reason):
            closing.set()
            await finish.wait()
            key.reset(self.token)
            events.append(reason)

    exe, registry, _ = executor(
        Demo(), clock=clock, resource_factories=[Factory()], settings=ExecutorSettings(default_timeout_ms=10)
    )
    handle = registry.current_generation_handle("test.acquisition")
    task = asyncio.create_task(exe.invoke("test.acquisition", {}, Context.create(clock=clock)))
    await asyncio.wait_for(opening.wait(), 1)
    clock.advance(20)
    result = await asyncio.wait_for(task, 1)
    assert result.error.code == "MODULE_TIMEOUT"
    resume.set()
    await asyncio.wait_for(closing.wait(), 1)
    try:
        waiter = asyncio.create_task(exe.wait_for_active_attempts())
        await asyncio.sleep(0)
        waiter.cancel()
        with pytest.raises(asyncio.CancelledError):
            await waiter
        assert registry.active_leases(handle) == 1
    finally:
        finish.set()
        await asyncio.wait_for(exe.wait_for_active_attempts(), 1)
    assert registry.active_leases(handle) == 0
    assert events == ["timeout"]
