"""Exercise registration and teardown through the Python SDK's public APIs."""

from __future__ import annotations

import asyncio
import subprocess
import sys
from collections.abc import Iterator
from dataclasses import FrozenInstanceError
from typing import Any

import pytest

import apcore
from apcore import (
    APCore,
    APCoreOptions,
    InvalidInputError,
    LifecycleOperation,
    ModuleNotFoundError,
    Registry,
    ShutdownOptions,
    UnregisterOptions,
)
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.context import Context
from apcore.errors import ApprovalDeniedError, ModuleError, ModuleReloadConflictError
from apcore.module import ModuleAnnotations


def _client(registry: Registry | None = None) -> APCore:
    return APCore(options=APCoreOptions(
        registry=registry,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
    ))


class RecordingModule:
    description = "Record module lifecycle"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}

    def __init__(self, *, hidden: bool = False) -> None:
        self.annotations = ModuleAnnotations(discoverable=not hidden)
        self.started = asyncio.Event()
        self.finish = asyncio.Event()
        self.loaded = 0
        self.unloaded = 0

    def on_load(self) -> None:
        self.loaded += 1

    def on_unload(self) -> None:
        self.unloaded += 1

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        self.started.set()
        if inputs.get("hold"):
            await self.finish.wait()
        return {"unloaded": self.unloaded}


async def test_shutdown_preserves_registry_failure_and_retries_cleanup(monkeypatch: pytest.MonkeyPatch) -> None:
    client = _client()
    module = RecordingModule()
    client.register("fixture.active", module)
    failure = RuntimeError("registry removal could not start")

    def fail_removals(*args: Any, **kwargs: Any) -> None:
        raise failure

    def fail_close() -> None:
        raise RuntimeError("executor cleanup failed")

    with monkeypatch.context() as patches:
        patches.setattr(client.registry, "_run_removals", fail_removals)
        patches.setattr(client.executor, "close", fail_close)
        with pytest.raises(RuntimeError) as error:
            await client.shutdown()
        assert error.value is failure

    await client.shutdown()
    assert module.unloaded == 1
    assert not client.registry.has("fixture.active")


def test_owned_shutdown_survives_cancelling_waiter_and_closing_its_loop() -> None:
    client = _client()
    module = RecordingModule()
    client.register("fixture.active", module)
    with pytest.raises(InvalidInputError, match="running asyncio loop"):
        client.start_shutdown()

    async def start() -> LifecycleOperation:
        operation = client.start_shutdown(options=ShutdownOptions(drain_timeout_ms=0))
        waiter = asyncio.create_task(operation.wait())
        await asyncio.sleep(0)
        waiter.cancel()
        with pytest.raises(asyncio.CancelledError):
            await waiter
        assert (await operation.wait(wait_timeout_ms=1)).status == "pending"
        return operation

    with client.registry.acquire("fixture.active"):
        operation = asyncio.run(start())
        snapshot = operation.snapshot()
        assert snapshot.status == "pending"
        assert module.unloaded == 0

    async def rejoin() -> None:
        assert client.start_shutdown() is operation
        final = await asyncio.wait_for(operation.wait(), 2)
        assert final.status == "completed"
        assert final.operation_id == snapshot.operation_id
        assert [row.outcome for row in final.modules] == ["removed"]
        assert snapshot.status == "pending"
        with pytest.raises(FrozenInstanceError):
            setattr(final, "status", "failed")

    asyncio.run(rejoin())
    assert module.unloaded == 1


async def test_shutdown_unload_hook_and_unregister_callback_can_snapshot_but_cannot_wait() -> None:
    client = _client()
    observed: list[tuple[str, str]] = []

    def inspect_operation(label: str) -> None:
        async def attempt() -> None:
            operation = client.start_shutdown()
            snapshot = await operation.wait(wait_timeout_ms=0)
            assert snapshot.status == "pending"
            with pytest.raises(InvalidInputError, match="A lifecycle callback cannot wait for its own operation"):
                await operation.wait()
            observed.append((label, snapshot.modules[0].active_hook or "none"))

        asyncio.run(attempt())

    class InspectsShutdown(RecordingModule):
        def on_unload(self) -> None:
            inspect_operation("hook")
            super().on_unload()

    module = InspectsShutdown()
    client.register("fixture.inspect", module)
    client.registry.on("unregister", lambda module_id, module: inspect_operation("callback"))

    operation = client.start_shutdown()
    final = await asyncio.wait_for(operation.wait(), 2)
    assert final.status == "completed"
    assert module.unloaded == 1
    assert observed == [("hook", "on_unload"), ("callback", "none")]


async def test_shutdown_reports_unload_failure_and_attempts_other_registrations() -> None:
    client = _client()

    class RaisesOnUnload(RecordingModule):
        def on_unload(self) -> None:
            super().on_unload()
            raise RuntimeError("sensitive exception contents")

    healthy = RecordingModule()
    failing = RaisesOnUnload()
    client.register_many([("fixture.healthy", healthy), ("fixture.failing", failing)])

    final = await asyncio.wait_for(client.start_shutdown().wait(), 2)
    assert final.status == "failed"
    assert [row.outcome for row in final.modules] == ["failed", "removed"]
    assert final.error == final.modules[0].error
    assert final.error is not None and final.error.phase == "unloading"
    assert "sensitive exception contents" not in repr(final)
    await client.shutdown()
    assert (healthy.unloaded, failing.unloaded) == (1, 1)


async def test_shutdown_keeps_existing_removal_observable_and_takes_remaining_batch_entries() -> None:
    client = _client()
    first = RecordingModule()
    second = RecordingModule()
    client.register_many([("fixture.first", first), ("fixture.second", second)])
    with client.registry.acquire("fixture.first"), client.registry.acquire("fixture.second"):
        batch = client.registry.start_unregister_many(
            ["fixture.first", "fixture.second"], options=UnregisterOptions(drain_timeout_ms=0)
        )
        await wait_for_drain(client.registry, "fixture.first")
        shutdown = client.start_shutdown()
        with pytest.raises(InvalidInputError, match="shut down"):
            client.start_unregister_many(["fixture.second"])
        rows = {row.module_id: row for row in shutdown.snapshot().modules}
        assert rows["fixture.first"].phase == "draining"
        assert rows["fixture.second"].phase == "pending"

    batch_report, shutdown_report = await asyncio.wait_for(asyncio.gather(batch.wait(), shutdown.wait()), 2)
    assert batch_report.modules[0].outcome == "removed"
    assert batch_report.modules[1].outcome in {"already_removing", "absent"}
    assert [row.outcome for row in shutdown_report.modules] == ["removed", "removed"]
    assert (first.unloaded, second.unloaded) == (1, 1)


async def test_owned_shutdown_joins_detached_registration_until_its_lease_settles() -> None:
    client = _client()
    module = RecordingModule()
    client.register("fixture.detached", module)
    with client.registry.acquire("fixture.detached"):
        assert client.registry.unregister("fixture.detached")
        shutdown = client.start_shutdown()
        pending = await shutdown.wait(wait_timeout_ms=1)
        assert pending.status == "pending"
        assert [row.phase for row in pending.modules] == ["draining"]
        assert module.unloaded == 0

    final = await asyncio.wait_for(shutdown.wait(), 2)
    assert [row.outcome for row in final.modules] == ["removed"]
    assert module.unloaded == 1


async def test_async_initialization_after_shutdown_is_cleaned_without_publication() -> None:
    client = _client()
    entered, release = asyncio.Event(), asyncio.Event()
    registrations = []
    client.registry.on("register", lambda module_id, module: registrations.append(module_id))

    class AsyncLoad(RecordingModule):
        async def on_load(self) -> None:
            entered.set()
            await release.wait()
            super().on_load()

        async def on_unload(self) -> None:
            super().on_unload()

    module = AsyncLoad()
    registering = asyncio.create_task(client.register_async("fixture.async_load", module))
    try:
        await asyncio.wait_for(entered.wait(), 2)
        assert client.registry.get("fixture.async_load") is None
        shutdown = client.start_shutdown()
        assert shutdown.snapshot().status == "pending"
        release.set()
        with pytest.raises(InvalidInputError, match="shut down"):
            await asyncio.wait_for(registering, 2)
        assert (await asyncio.wait_for(shutdown.wait(), 2)).status == "completed"
        assert registrations == []
        assert (module.loaded, module.unloaded) == (1, 1)
    finally:
        release.set()
        await asyncio.gather(registering, return_exceptions=True)


def test_async_hook_does_not_enable_async_lifecycle_in_nested_sync_registration() -> None:
    probe = """
import asyncio
from apcore import APCore
from apcore.errors import ModuleError

client = APCore()

class AsyncChild:
    description = "Async nested registration"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}

    def execute(self, inputs, context):
        return {}

    async def on_load(self):
        raise AssertionError("synchronous register must reject this hook before running it")

class Parent(AsyncChild):
    async def on_load(self):
        try:
            client.register("fixture.child", AsyncChild())
        except ModuleError as error:
            assert error.code == "MODULE_LOAD_ERROR"
        else:
            raise AssertionError("expected nested synchronous registration to fail")

async def main():
    await client.register_async("fixture.parent", Parent())
    assert client.registry.has("fixture.parent")
    assert not client.registry.has("fixture.child")
    await client.shutdown()

asyncio.run(main())
"""
    result = subprocess.run([sys.executable, "-c", probe], capture_output=True, text=True, timeout=5)
    assert result.returncode == 0, result.stderr


async def test_forced_removal_keeps_late_cleanup_visible_to_shutdown_owner() -> None:
    class SlowCleanupModule(RecordingModule):
        async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            try:
                return await super().execute(inputs, context)
            except asyncio.CancelledError:
                await self.finish.wait()
                raise

    client = _client()
    old = SlowCleanupModule()
    client.register("fixture.held", old)
    active = asyncio.create_task(client.call_async("fixture.held", {"hold": True}))
    try:
        await asyncio.wait_for(old.started.wait(), 2)
        removing = client.start_unregister_many(
            ["fixture.held"],
            options=UnregisterOptions(drain_timeout_ms=0, on_drain_timeout="cancel_then_force", cancel_grace_ms=0),
        )
        async with asyncio.timeout(2):
            while not removing.snapshot().modules[0].cleanup_pending:
                await asyncio.sleep(0.001)
        assert old.unloaded == 1
        shutdown = client.start_shutdown()
        snapshot = shutdown.snapshot()
        assert snapshot.status == "pending"
        row = snapshot.modules[0]
        assert row.outcome == "forced_removed" and row.cleanup_pending
        assert row.active_at_unload == 1
        old.finish.set()
        await asyncio.gather(active, return_exceptions=True)
        results = await asyncio.wait_for(asyncio.gather(removing.wait(), shutdown.wait()), 2)
        assert all(report.status == "completed" and not report.modules[0].cleanup_pending for report in results)
        assert old.unloaded == 1
    finally:
        old.finish.set()
        await asyncio.gather(active, return_exceptions=True)


async def wait_for_drain(registry: Registry, module_id: str) -> None:
    async with asyncio.timeout(2):
        while not registry.is_draining(module_id):
            await asyncio.sleep(0)


async def test_unregister_drains_the_removed_registration_without_touching_its_replacement() -> None:
    client = _client()
    old = RecordingModule()
    replacement = RecordingModule()
    client.register("fixture.busy", old)
    call = asyncio.create_task(client.call_async("fixture.busy", {"hold": True}))
    await asyncio.wait_for(old.started.wait(), 2)
    try:
        assert client.registry.unregister("fixture.busy")
        assert client.registry.get("fixture.busy") is None
        assert not client.registry.unregister("fixture.busy")
        with pytest.raises(ModuleNotFoundError):
            await client.call_async("fixture.busy")
        with pytest.raises(InvalidInputError) as reused:
            client.register("fixture.busy", old)
        assert reused.value.code == "DUPLICATE_MODULE_ID"
        client.register("fixture.busy", replacement)
        assert await client.call_async("fixture.busy") == {"unloaded": 0}
    finally:
        old.finish.set()
        result = await asyncio.wait_for(call, 2)
    assert result == {"unloaded": 0}
    assert old.unloaded == 1
    assert replacement.unloaded == 0


async def test_safe_unregister_requires_the_async_waiter_for_active_calls_on_a_loop() -> None:
    client = _client()
    module = RecordingModule()
    client.register("fixture.busy", module)
    call = asyncio.create_task(client.call_async("fixture.busy", {"hold": True}))
    await asyncio.wait_for(module.started.wait(), 2)
    unregister = None
    try:
        with pytest.raises(InvalidInputError, match="safe_unregister_async"):
            client.registry.safe_unregister("fixture.busy")
        assert client.registry.get("fixture.busy") is module
        unregister = asyncio.create_task(client.registry.safe_unregister_async("fixture.busy"))
        await wait_for_drain(client.registry, "fixture.busy")
    finally:
        module.finish.set()
        assert await asyncio.wait_for(call, 2) == {"unloaded": 0}
        if unregister is not None:
            assert await asyncio.wait_for(unregister, 2)
    assert module.unloaded == 1


@pytest.mark.parametrize("wait", [False, True])
def test_unregister_unloads_each_registered_version(wait: bool) -> None:
    registry = Registry()
    first = RecordingModule()
    second = RecordingModule()
    registry.register("fixture.versions", first, version="1.0.0")
    registry.register("fixture.versions", second, version="2.0.0")
    unregister = registry.safe_unregister if wait else registry.unregister

    assert unregister("fixture.versions")
    assert not unregister("fixture.versions")
    assert (first.unloaded, second.unloaded) == (1, 1)


def test_duplicate_version_rejected_before_load() -> None:
    registry = Registry()
    original = RecordingModule()
    duplicate = RecordingModule()
    registry.register("fixture.versions", original, version="1.0.0")
    with pytest.raises(InvalidInputError) as error:
        registry.register("fixture.versions", duplicate, version="1.0.0")

    assert error.value.code == "DUPLICATE_MODULE_ID"
    assert duplicate.loaded == 0
    assert registry.get("fixture.versions") is original


@pytest.mark.parametrize("declare_in", ["code", "metadata"])
def test_registration_rejects_invalid_streaming_module(declare_in: str) -> None:
    module = RecordingModule()
    metadata = {"annotations": {"streaming": True}} if declare_in == "metadata" else None
    if declare_in == "code":
        module.annotations = {"streaming": True}
    registry = Registry()
    with pytest.raises(ModuleError) as rejected:
        registry.register("counter", module, metadata=metadata)
    assert rejected.value.code == "STREAMING_INTERFACE_MISMATCH"
    assert registry.get("counter") is None


async def test_batch_registration_and_removal_preserve_input_order() -> None:
    client = _client()
    first = RecordingModule()
    duplicate = RecordingModule()
    skipped = RecordingModule()
    with pytest.raises(InvalidInputError):
        client.register_many([("fixture.first", first), ("fixture.first", duplicate), ("fixture.skip", skipped)])
    assert client.registry.get("fixture.first") is first
    assert (first.loaded, duplicate.loaded, skipped.loaded) == (1, 0, 0)
    assert await client.unregister_many(["fixture.missing", "fixture.first", "fixture.first"]) == [False, True, False]
    assert first.unloaded == 1


async def test_batch_unregistration_consumes_ids_between_unload_hooks() -> None:
    client = _client()
    first = RecordingModule()
    second = RecordingModule()
    client.register_many([("fixture.first", first), ("fixture.second", second)])
    caller_loop = asyncio.get_running_loop()

    def module_ids() -> Iterator[str]:
        yield "fixture.first"
        assert asyncio.get_running_loop() is caller_loop
        assert first.unloaded == 1
        assert second.unloaded == 0
        yield "fixture.second"

    assert await client.unregister_many(module_ids()) == [True, True]
    assert second.unloaded == 1


async def test_host_shutdown_waits_for_inflight_calls_and_unloads_hidden_modules() -> None:
    client = _client()
    active = RecordingModule()
    hidden = RecordingModule(hidden=True)
    client.register("fixture.active", active)
    client.register("fixture.hidden", hidden)
    assert "fixture.hidden" not in client.list_modules()
    call = asyncio.create_task(client.call_async("fixture.active", {"hold": True}))
    await asyncio.wait_for(active.started.wait(), 2)
    shutdown = None
    try:
        shutdown = asyncio.create_task(client.shutdown())
        await wait_for_drain(client.registry, "fixture.active")
        with pytest.raises(ApprovalDeniedError) as rejected:
            await client.call_async("fixture.active")
        assert rejected.value.details["execution_state"] == "not_executed"
        with pytest.raises(InvalidInputError, match="shut down"):
            client.register("fixture.extra", RecordingModule())
    finally:
        active.finish.set()
        assert await asyncio.wait_for(call, 2) == {"unloaded": 0}
        if shutdown is not None:
            await asyncio.wait_for(shutdown, 2)
    await client.shutdown()
    assert client.registry.list(visibility=["public", "hidden"]) == []
    assert (active.unloaded, hidden.unloaded) == (1, 1)
    with pytest.raises(ModuleNotFoundError):
        await client.call_async("fixture.active")


async def test_host_shutdown_joins_a_detached_registration() -> None:
    client = _client()
    module = RecordingModule()
    client.register("fixture.detached", module)
    call = asyncio.create_task(client.call_async("fixture.detached", {"hold": True}))
    await asyncio.wait_for(module.started.wait(), 2)
    shutdown = None
    try:
        assert client.registry.unregister("fixture.detached")
        shutdown = asyncio.create_task(client.shutdown())
        completed, _ = await asyncio.wait({shutdown}, timeout=0.05)
        assert not completed
        assert module.unloaded == 0
    finally:
        module.finish.set()
        assert await asyncio.wait_for(call, 2) == {"unloaded": 0}
        if shutdown is not None:
            await asyncio.wait_for(shutdown, 2)
    assert module.unloaded == 1


async def test_shutdown_rejects_publication_from_an_open_reload() -> None:
    client = _client()
    module = RecordingModule()
    client.register("fixture.selected", module)
    client.register("fixture.other", RecordingModule())

    with client.registry.own_reload("fixture.selected") as reservation:
        shutdown = client.start_shutdown()
        with pytest.raises(ModuleReloadConflictError):
            client.registry.commit_replace(reservation, RecordingModule())
        with pytest.raises(ModuleReloadConflictError):
            client.registry.begin_reload("fixture.other")
        assert client.registry.get("fixture.selected") is module
        assert not client.registry.admissions_open(reservation.handle)

    await shutdown.wait()
    assert module.unloaded == 1


async def test_closing_the_default_client_unloads_idle_modules() -> None:
    assert not hasattr(apcore, "close")
    client = APCore.local()
    module = RecordingModule()
    client.register("fixture.default", module)
    await client.shutdown()
    await client.shutdown()
    assert module.unloaded == 1
    assert "fixture.default" not in client.list_modules()
