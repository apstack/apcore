"""Tests for Executor async support (call_async, sync-async bridging)."""

from __future__ import annotations

import asyncio
import time
from concurrent.futures import ThreadPoolExecutor
from contextvars import ContextVar
from threading import Barrier, Event, current_thread
from typing import Any

import pytest

from apcore import NoopAuditSink
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.context import Context
from apcore.errors import ModuleError, ModuleTimeoutError
from apcore.executor import Executor, ExecutorSettings
from apcore.middleware import Middleware
from apcore.registry import Registry

# === Test Helpers ===


class SyncModule:
    """A sync module for testing."""

    input_schema = None
    output_schema = None

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"greeting": f"Hello, {inputs.get('name', 'World')}"}


class AsyncModule:
    """An async module for testing."""

    input_schema = None
    output_schema = None

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"greeting": f"Hello, {inputs.get('name', 'World')}"}


class SlowAsyncModule:
    """An async module that takes too long."""

    input_schema = None
    output_schema = None

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        await asyncio.sleep(2)
        return {"result": "slow"}


def _make_executor(
    module: Any = None,
    module_id: str = "test.module",
    settings: ExecutorSettings | None = None,
) -> Executor:
    """Create an Executor with a single registered module."""
    reg = Registry()
    if module is not None:
        reg.register(module_id, module)
    else:
        reg.register(module_id, SyncModule())
    return Executor(registry=reg, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), settings=settings)


# === call_async() with async module ===


class TestCallAsyncWithAsyncModule:
    """Tests for call_async() with async modules."""

    @pytest.mark.asyncio
    async def test_directly_awaits_async_module(self) -> None:
        """call_async() directly awaits an async module's execute()."""
        ex = _make_executor(module=AsyncModule())
        result = await ex.call_async("test.module", {"name": "Alice"})
        assert result == {"greeting": "Hello, Alice"}

    @pytest.mark.asyncio
    async def test_timeout_raises_module_timeout_error(self) -> None:
        """call_async() raises ModuleTimeoutError on async timeout."""
        config = ExecutorSettings(default_timeout_ms=100)
        ex = _make_executor(module=SlowAsyncModule(), settings=config)
        with pytest.raises(ModuleTimeoutError):
            await ex.call_async("test.module", {})

    @pytest.mark.asyncio
    async def test_timeout_zero_disables(self) -> None:
        """call_async() with timeout=0 disables timeout enforcement."""
        config = ExecutorSettings(default_timeout_ms=0)

        class QuickAsync:
            input_schema = None
            output_schema = None

            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                return {"ok": True}

        ex = _make_executor(module=QuickAsync(), settings=config)
        result = await ex.call_async("test.module", {})
        assert result == {"ok": True}


# === call_async() with sync module ===


class TestCallAsyncWithSyncModule:
    """Tests for call_async() offloading sync modules to threads."""

    @pytest.mark.asyncio
    async def test_offloads_sync_module(self) -> None:
        """call_async() uses asyncio.to_thread for sync modules."""
        ex = _make_executor(module=SyncModule())
        result = await ex.call_async("test.module", {"name": "Bob"})
        assert result == {"greeting": "Hello, Bob"}

    @pytest.mark.asyncio
    async def test_result_matches_sync_call(self) -> None:
        """call_async() with sync module returns same result as call()."""
        mod = SyncModule()
        ex = _make_executor(module=mod)
        sync_result = ex.call("test.module", {"name": "Charlie"})
        async_result = await ex.call_async("test.module", {"name": "Charlie"})
        assert sync_result == async_result


# === Sync call() with async module ===


class TestCallSyncWithAsyncModule:
    """Tests for sync call() bridging to async modules."""

    @pytest.mark.asyncio
    async def test_worker_observes_each_callers_context_without_leaking_changes(self) -> None:
        setting = ContextVar("test_sync_bridge_setting", default="unset")

        class ScopedModule(AsyncModule):
            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                await asyncio.sleep(0)
                original = setting.get()
                setting.set("worker-only")
                return {"setting": original}

        registry = Registry()
        registry.register("test.module", ScopedModule())
        with Executor(
            registry, governed=True, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()
        ) as executor:
            for value in ("first-call", "second-call"):
                token = setting.set(value)
                try:
                    assert executor.call("test.module") == {"setting": value}
                    assert setting.get() == value
                finally:
                    setting.reset(token)
            assert executor.call("test.module") == {"setting": "unset"}

    def test_bridges_async_no_running_loop(self) -> None:
        """call() with async module works without a running loop."""
        ex = _make_executor(module=AsyncModule())
        result = ex.call("test.module", {"name": "Dave"})
        assert result == {"greeting": "Hello, Dave"}

    def test_bridges_async_with_running_loop(self) -> None:
        """call() with async module works even inside a running event loop."""
        ex = _make_executor(module=AsyncModule())

        # Run inside an event loop to simulate Jupyter/async framework
        async def inner():
            # call() is sync, but we're inside a running loop
            return ex.call("test.module", {"name": "Eve"})

        loop = asyncio.new_event_loop()
        try:
            result = loop.run_until_complete(inner())
            assert result == {"greeting": "Hello, Eve"}
        finally:
            loop.close()

    def test_concurrent_callers_own_and_reuse_distinct_loops(self) -> None:
        entered = Barrier(2, timeout=5)
        observations: dict[str, tuple[asyncio.AbstractEventLoop, str]] = {}

        class LoopRecorder(AsyncModule):
            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                observations[inputs["name"]] = asyncio.get_running_loop(), current_thread().name
                if inputs["name"].endswith("first"):
                    entered.wait()
                return await super().execute(inputs, context)

        def call_twice(prefix: str) -> str:
            owner = current_thread().name
            ex.call("test.module", {"name": f"{prefix}-first"})
            ex.call("test.module", {"name": f"{prefix}-again"})
            return owner

        with _make_executor(module=LoopRecorder()) as ex, ThreadPoolExecutor(2) as callers:
            calls = {prefix: callers.submit(call_twice, prefix) for prefix in ("one", "two")}
            for prefix, result in calls.items():
                owner = result.result(timeout=5)
                first, executing_thread = observations[f"{prefix}-first"]
                assert executing_thread == owner
                assert observations[f"{prefix}-again"] == (first, owner)
            assert observations["one-first"][0] is not observations["two-first"][0]

    def test_close_retires_an_active_thread_loop_and_allows_reuse(self) -> None:
        entered = Event()
        release = Event()
        loops: list[asyncio.AbstractEventLoop] = []

        class PausingModule(AsyncModule):
            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                loops.append(asyncio.get_running_loop())
                if inputs.get("name") == "pause":
                    entered.set()
                    assert release.wait(5)
                return await super().execute(inputs, context)

        with _make_executor(module=PausingModule()) as ex, ThreadPoolExecutor(1) as caller:
            first = caller.submit(ex.call, "test.module", {"name": "pause"})
            try:
                assert entered.wait(5)
                ex.close()
                assert not loops[0].is_closed()
            finally:
                release.set()
            assert first.result(timeout=5) == {"greeting": "Hello, pause"}
            assert loops[0].is_closed()
            assert caller.submit(ex.call, "test.module").result(timeout=5) == {"greeting": "Hello, World"}
            assert loops[1] is not loops[0]
            ex.close()
            assert loops[1].is_closed()

    def test_nested_loop_bridge_bounds_admission_across_close(self) -> None:
        entered = Barrier(5, timeout=5)
        release = Event()
        observed: list[str] = []

        class PausingModule(AsyncModule):
            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                name = inputs["name"]
                observed.append(name)
                if name.startswith("active"):
                    entered.wait()
                    assert release.wait(5)
                return await super().execute(inputs, context)

        def run_inside_loop(name: str, timeout_ms: int = 0) -> dict[str, Any]:
            async def invoke() -> dict[str, Any]:
                return ex.call("test.module", {"name": name}, timeout_ms=timeout_ms)

            return asyncio.run(invoke())

        with _make_executor(module=PausingModule()) as ex, ThreadPoolExecutor(4) as callers:
            calls = [callers.submit(run_inside_loop, f"active{i}") for i in range(4)]
            try:
                entered.wait()
                ex.close()
                with pytest.raises(ModuleTimeoutError) as caught:
                    run_inside_loop("expired", timeout_ms=40)
                assert caught.value.details["timeout_ms"] == 40
            finally:
                release.set()
            assert [call.result(timeout=5)["greeting"] for call in calls] == [f"Hello, active{i}" for i in range(4)]
            assert run_inside_loop("fresh") == {"greeting": "Hello, fresh"}
            assert "expired" not in observed

    def test_reentrant_bridge_does_not_wait_for_its_own_pool_when_saturated(self) -> None:
        entered = Barrier(4, timeout=5)

        class NestingModule(AsyncModule):
            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                entered.wait()
                try:
                    return ex.call("test.inner", timeout_ms=0)
                except ModuleError as exc:
                    assert "Sync bridge is busy" in str(exc)
                    return {"greeting": "Pool full"}

        def run_inside_loop() -> dict[str, Any]:
            async def invoke() -> dict[str, Any]:
                return ex.call("test.module", timeout_ms=1000)

            return asyncio.run(invoke())

        with _make_executor(module=NestingModule()) as ex, ThreadPoolExecutor(4) as callers:
            ex.registry.register("test.inner", AsyncModule())
            calls = [callers.submit(run_inside_loop) for _ in range(4)]
            assert "Pool full" in [call.result(timeout=5)["greeting"] for call in calls]

    def test_shared_executor_handles_repeated_sync_calls_from_worker_threads(self) -> None:
        with _make_executor(module=AsyncModule()) as ex, ThreadPoolExecutor(8) as workers:
            calls = [workers.submit(ex.call, "test.module", {"name": str(index)}) for index in range(64)]
            assert [call.result(timeout=5) for call in calls] == [
                {"greeting": f"Hello, {index}"} for index in range(len(calls))
            ]

    @pytest.mark.parametrize("global_timeout", [0, 10])
    async def test_bridge_does_not_truncate_the_pipeline_budget(self, global_timeout: int) -> None:
        class LongBudgetModule(AsyncModule):
            resources = {"timeout": 2000}

            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                await asyncio.sleep(1.05)
                return await super().execute(inputs, context)

        registry = Registry()
        registry.register("test.module", LongBudgetModule())
        config = ExecutorSettings(default_timeout_ms=10, global_timeout_ms=global_timeout)
        with Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), settings=config) as ex:
            context = Context.create(global_deadline=time.time() + 3) if global_timeout else None
            wait = ex._sync_bridge_wait(context, None)
            assert wait is None or wait * 1000 >= LongBudgetModule.resources["timeout"]
            assert ex.call("test.module", {"name": "bridge"}, context) == {"greeting": "Hello, bridge"}

    @pytest.mark.parametrize("trace", [False, True])
    async def test_bridge_uses_the_governed_executor_budget(self, trace: bool) -> None:
        class LongBudgetModule(AsyncModule):
            resources = {"timeout": 2000}

            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                await asyncio.sleep(1.05)
                return await super().execute(inputs, context)

        registry = Registry()
        registry.register("test.module", LongBudgetModule())
        settings = ExecutorSettings(global_timeout_ms=3000)
        with Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), settings=settings) as ex:
            if trace:
                result, timings = ex.call_with_trace("test.module", {})
                assert timings.success
            else:
                result = ex.call("test.module", {})
            assert result == {"greeting": "Hello, World"}

    async def test_per_call_bridge_wait_overrides_constructor(self) -> None:
        class BrieflyWaitingModule(AsyncModule):
            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                await asyncio.sleep(0.05)
                return await super().execute(inputs, context)

        registry = Registry()
        registry.register("test.module", BrieflyWaitingModule())
        with Executor(
            registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), sync_bridge_timeout_ms=5
        ) as ex:
            with pytest.raises(ModuleTimeoutError):
                ex.call("test.module", {})
            assert ex.call("test.module", {}, timeout_ms=600_000) == {"greeting": "Hello, World"}
            assert ex.call("test.module", {}, timeout_ms=0) == {"greeting": "Hello, World"}

    async def test_bridge_wait_can_be_configured_and_overridden(self) -> None:
        class BrieflyWaitingModule(AsyncModule):
            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                await asyncio.sleep(0.05)
                return await super().execute(inputs, context)

        registry = Registry()
        registry.register("test.module", BrieflyWaitingModule())
        with Executor(
            registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), sync_bridge_timeout_ms=5
        ) as ex:
            with pytest.raises(ModuleTimeoutError) as caught:
                ex.call("test.module", {})
            assert caught.value.details["timeout_ms"] == 5
            assert ex.call("test.module", {}, timeout_ms=600_000) == {"greeting": "Hello, World"}
        with Executor(
            registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), sync_bridge_timeout_ms=0
        ) as ex:
            assert ex.call("test.module", {}) == {"greeting": "Hello, World"}

    async def test_unbounded_constructor_bridge_wait_preserves_pipeline_timeout(self) -> None:
        registry = Registry()
        registry.register("test.module", SlowAsyncModule())
        config = ExecutorSettings(default_timeout_ms=10)
        with Executor(
            registry,
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            settings=config,
            sync_bridge_timeout_ms=0,
        ) as ex:
            with pytest.raises(ModuleTimeoutError) as raised:
                ex.call("test.module", {})
            assert raised.value.details["timeout_ms"] == 10

    @pytest.mark.parametrize("times_out", [False, True])
    async def test_bridge_cancels_background_tasks_after_draining_invocation(self, times_out: bool) -> None:
        from threading import Event

        started = Event()
        stopped = Event()
        completed = Event()
        loops: list[asyncio.AbstractEventLoop] = []
        tasks: list[asyncio.Task[None]] = []

        async def background() -> None:
            started.set()
            try:
                await asyncio.Future()
            finally:
                stopped.set()

        class BackgroundModule(AsyncModule):
            resources = {"timeout": 20} if times_out else {}

            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                loops.append(asyncio.get_running_loop())
                tasks.append(asyncio.create_task(background()))
                await asyncio.sleep(0.05 if times_out else 0)
                completed.set()
                return await super().execute(inputs, context)

        with _make_executor(module=BackgroundModule()) as executor:
            if times_out:
                with pytest.raises(ModuleTimeoutError):
                    executor.call("test.module", {})
            else:
                assert executor.call("test.module", {}) == {"greeting": "Hello, World"}
            assert started.is_set()
            try:
                assert stopped.wait(2)
                assert completed.is_set()
            finally:
                if not stopped.is_set():
                    loops[0].call_soon_threadsafe(tasks[0].cancel)
                    stopped.wait(1)

    def test_bridge_replaces_closed_thread_loop(self) -> None:
        loops: list[asyncio.AbstractEventLoop] = []

        class LoopModule(AsyncModule):
            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                loops.append(asyncio.get_running_loop())
                return await super().execute(inputs, context)

        with _make_executor(module=LoopModule()) as executor:
            assert executor.call("test.module", {}) == {"greeting": "Hello, World"}
            loops[0].close()

            assert executor.call("test.module", {}) == {"greeting": "Hello, World"}
            assert loops[1] is not loops[0]


# === Async middleware ===


class TestAsyncMiddleware:
    """Tests for async middleware detection and invocation."""

    @pytest.mark.asyncio
    async def test_does_not_invoke_async_before_middleware(self) -> None:
        """The former before hook is outside governed execution."""
        calls: list[str] = []

        class AsyncBeforeMW(Middleware):
            async def before(self, module_id: str, inputs: dict[str, Any], context: Context) -> dict[str, Any] | None:
                calls.append("async_before")
                return None

        reg = Registry()
        reg.register("test.module", SyncModule())
        ex = Executor(
            registry=reg, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), middlewares=[AsyncBeforeMW()]
        )
        await ex.call_async("test.module", {"name": "test"})
        assert calls == []

    @pytest.mark.asyncio
    async def test_awaits_async_after_middleware(self) -> None:
        """call_async() awaits async after() middleware."""
        calls: list[str] = []

        class AsyncAfterMW(Middleware):
            async def after(
                self,
                module_id: str,
                inputs: dict[str, Any],
                output: dict[str, Any],
                context: Context,
            ) -> dict[str, Any] | None:
                calls.append("async_after")
                return None

        reg = Registry()
        reg.register("test.module", SyncModule())
        ex = Executor(
            registry=reg, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), middlewares=[AsyncAfterMW()]
        )
        await ex.call_async("test.module", {"name": "test"})
        assert "async_after" in calls

    @pytest.mark.asyncio
    async def test_sync_middleware_called_directly(self) -> None:
        """Sync middleware is called directly without thread offload."""
        calls: list[str] = []

        class SyncMW(Middleware):
            def after(self, module_id: str, inputs: dict[str, Any], output: dict[str, Any], context: Context) -> None:
                assert asyncio.get_running_loop() is loop
                calls.append("sync_after")
                return None

        reg = Registry()
        reg.register("test.module", SyncModule())
        ex = Executor(registry=reg, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), middlewares=[SyncMW()])
        loop = asyncio.get_running_loop()
        await ex.call_async("test.module", {"name": "test"})
        assert calls == ["sync_after"]


# === Module type caching ===


class TestModuleTypeCaching:
    """Tests for _is_async_module caching."""

    @pytest.mark.asyncio
    async def test_async_module_executes_correctly(self) -> None:
        """Async module executes via pipeline without issues."""
        ex = _make_executor(module=AsyncModule())
        result = await ex.call_async("test.module", {"name": "test"})
        assert result is not None

    def test_sync_module_executes_correctly(self) -> None:
        """Sync module executes via pipeline without issues."""
        ex = _make_executor(module=SyncModule())
        result = ex.call("test.module", {"name": "test"})
        assert result is not None
