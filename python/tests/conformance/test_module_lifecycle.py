"""Exercise registry and host lifecycle through the public SDK."""

from __future__ import annotations

import asyncio
from pathlib import Path
from typing import Any

import pytest
from pydantic import BaseModel

from apcore import (
    APCore,
    APCoreOptions,
    CancelToken,
    Context,
    Registry,
    ShutdownOptions,
    UnregisterOptions,
)
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.errors import ApprovalDeniedError, ModuleError, ModuleNotFoundError

from .canonical_fixtures import load_fixture

# Control-plane reload and shutdown event delivery are executed in Kit.
_CORE_OPERATIONS = {
    "unregister",
    "shutdown",
    "batch",
    "batch_drain",
    "managed_shutdown_waiter",
    "managed_shutdown_shared",
    "managed_batch_budget",
    "managed_batch_stale_generation",
    "managed_force_scope",
}
CASES = [case for case in load_fixture("module_lifecycle.json")["test_cases"] if case["operation"] in _CORE_OPERATIONS]


def _client(registry: Registry | None = None) -> APCore:
    return APCore(options=APCoreOptions(
        registry=registry,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
    ))


class _Input(BaseModel):
    hold: bool = False


class _Output(BaseModel):
    count: int


class Counter:
    description = "Record module lifecycle and transfer a counter"
    input_schema = _Input
    output_schema = _Output
    event_log: Path

    def __init__(self, label: str = "") -> None:
        self.label = label
        self.count = 0
        self.entered = asyncio.Event()
        self.release = asyncio.Event()
        self.closed = False

    def record(self, event: str) -> None:
        with self.event_log.open("a", encoding="utf-8") as log:
            if self.label:
                event = f"{event}:{self.label}"
            log.write(f"{event}\n")

    def on_load(self) -> None:
        if self.label:
            self.record("load")

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, int]:
        if inputs.get("hold"):
            self.entered.set()
            await self.release.wait()
            assert not self.closed, "module resources closed during its call"
            self.count += 1
            self.record("finish")
        return {"count": self.count}

    def on_suspend(self) -> dict[str, int]:
        self.record("suspend")
        return {"count": self.count}

    def on_unload(self) -> None:
        self.closed = True
        self.record("unload")

    def on_resume(self, state: dict[str, int]) -> None:
        self.count = state["count"]
        self.record("resume")


async def _await_admission_closed(client: APCore, module_id: str) -> str:
    async with asyncio.timeout(2):
        while True:
            try:
                await client.call_async(module_id, {})
            except ModuleNotFoundError as error:
                return error.code
            except ApprovalDeniedError as error:
                assert error.details["execution_state"] == "not_executed"
                return error.code
            await asyncio.sleep(0.001)


async def _batch(client: APCore, module_id: str, other_id: str, log: Path) -> dict[str, Any]:
    modules = [Counter() for _ in range(3)]
    for module in modules:
        module.event_log = log
    with pytest.raises(ModuleError) as failure:
        client.register_many(zip((module_id, module_id, other_id), modules, strict=True))
    return {
        "batch_error": failure.value.code,
        "registered": client.list_modules(),
        "removed_items": await client.unregister_many([module_id, other_id, module_id]),
    }


async def _batch_drain(client: APCore, module_id: str, other_id: str, log: Path) -> dict[str, Any]:
    first = Counter("first")
    second = Counter("second")
    first.event_log = second.event_log = log
    client.register_many([(module_id, first), (other_id, second)])
    active = asyncio.create_task(client.call_async(module_id, {"hold": True}))
    removal: asyncio.Task[list[bool]] | None = None
    try:
        await asyncio.wait_for(first.entered.wait(), timeout=2)
        removal = asyncio.create_task(client.unregister_many([module_id, other_id]))
        new_call_error = await _await_admission_closed(client, module_id)
        other_output = await client.call_async(other_id, {})
        assert not removal.done()
        active_output = await _finish(active, first)
        return {
            "new_call_error": new_call_error,
            "other_output_during_drain": other_output,
            "active_output": active_output,
            "removed_items": await asyncio.wait_for(removal, timeout=2),
        }
    finally:
        first.release.set()
        await asyncio.gather(*(task for task in (active, removal) if task is not None), return_exceptions=True)


async def _exercise(client: APCore, counter: Counter, module_id: str, operation: str) -> dict[str, Any]:
    active = asyncio.create_task(client.call_async(module_id, {"hold": True}))
    lifecycle: asyncio.Task[Any] | None = None
    try:
        await asyncio.wait_for(counter.entered.wait(), timeout=2)
        if operation == "unregister":
            removed = client.registry.unregister(module_id)
            return {
                "removed": removed,
                "new_call_error": await _await_admission_closed(client, module_id),
                "active_output": await _finish(active, counter),
            }
        if operation == "shutdown":
            lifecycle = asyncio.create_task(client.shutdown())
            error = await _await_admission_closed(client, module_id)
            assert not lifecycle.done()
            active_output = await _finish(active, counter)
            await asyncio.wait_for(lifecycle, timeout=2)
            await client.shutdown()
            return {"active_output": active_output, "new_call_error": error}
        pytest.fail(f"Unknown Core lifecycle operation: {operation}")
    finally:
        counter.release.set()
        pending = [task for task in (active, lifecycle) if task is not None]
        await asyncio.gather(*pending, return_exceptions=True)


async def _finish(active: asyncio.Task[dict[str, Any]], counter: Counter) -> dict[str, Any]:
    counter.release.set()
    return await asyncio.wait_for(active, timeout=2)


async def _managed_shutdown(case: dict[str, Any], log: Path) -> dict[str, Any]:
    from apcore import ShutdownOptions

    client = _client()
    counter = Counter()
    counter.event_log = log
    module_id = case["module_id"]
    client.register(module_id, counter)
    options = ShutdownOptions(drain_timeout_ms=case["drain_timeout_ms"])
    if case["operation"] == "managed_shutdown_shared":
        peer = _client(client.registry)
        operation = client.start_shutdown(options=options)
        joined = peer.start_shutdown()
        with pytest.raises(ModuleError) as conflict:
            peer.start_shutdown(options=ShutdownOptions(drain_timeout_ms=100))
        final = await asyncio.wait_for(joined.wait(), 2)
        assert await operation.wait() == final
        return {
            "same_operation": operation.snapshot().operation_id == final.operation_id,
            "conflict_error": conflict.value.code,
            "final_status": final.status,
            "outcomes": [row.outcome for row in final.modules],
        }

    active = asyncio.create_task(client.call_async(module_id, {"hold": True}))
    try:
        await asyncio.wait_for(counter.entered.wait(), timeout=2)
        operation = client.start_shutdown(options=options)
        pending = await operation.wait(wait_timeout_ms=case["wait_timeout_ms"])
        async with asyncio.timeout(2):
            while not any(row.drain_timed_out for row in operation.snapshot().modules):
                await asyncio.sleep(0.001)
        error = await _await_admission_closed(client, module_id)
        active_output = await _finish(active, counter)
        final = await asyncio.wait_for(client.start_shutdown().wait(), 2)
        return {
            "wait_status": pending.status,
            "drain_timed_out": final.modules[0].drain_timed_out,
            "new_call_error": error,
            "active_output": active_output,
            "same_operation": pending.operation_id == final.operation_id,
            "final_status": final.status,
            "outcomes": [row.outcome for row in final.modules],
        }
    finally:
        counter.release.set()
        await asyncio.gather(active, return_exceptions=True)


async def _managed_batch(case: dict[str, Any], log: Path) -> dict[str, Any]:
    from apcore import UnregisterOptions

    client = _client()
    first, second = Counter("first"), Counter("second")
    first.event_log = second.event_log = log
    module_id, other_id = case["module_id"], case["other_module_id"]
    client.register_many([(module_id, first), (other_id, second)])
    active = asyncio.create_task(client.call_async(module_id, {"hold": True}))
    try:
        await asyncio.wait_for(first.entered.wait(), 2)
        operation = client.start_unregister_many(
            [module_id, other_id], options=UnregisterOptions(operation_timeout_ms=case.get("operation_timeout_ms"))
        )
        await _await_admission_closed(client, module_id)
        if case["operation"] == "managed_batch_budget":
            pending = await operation.wait(wait_timeout_ms=1)
            other_output = await client.call_async(other_id, {})
            async with asyncio.timeout(2):
                while not operation.snapshot().modules[0].drain_timed_out:
                    await asyncio.sleep(0.001)
            active_output = await _finish(active, first)
            final = await asyncio.wait_for(operation.wait(), 2)
            return {
                "wait_status": pending.status,
                "drain_timed_out": final.modules[0].drain_timed_out,
                "other_output_during_drain": other_output,
                "active_output": active_output,
                "final_status": final.status,
                "stop_reason": final.stop_reason,
                "outcomes": [row.outcome for row in final.modules],
                "other_output_after": await client.call_async(other_id, {}),
            }

        assert client.registry.unregister(other_id)
        replacement = Counter("replacement")
        replacement.event_log = log
        client.register(other_id, replacement)
        await _finish(active, first)
        final = await asyncio.wait_for(operation.wait(), 2)
        return {
            "final_status": final.status,
            "outcomes": [row.outcome for row in final.modules],
            "replacement_output": await client.call_async(other_id, {}),
        }
    finally:
        first.release.set()
        await asyncio.gather(active, return_exceptions=True)


async def _phase_b_force(case: dict[str, Any], log: Path) -> dict[str, Any]:
    client = _client()
    target_id = case["module_id"]
    sibling_id = case["other_module_id"]
    parent = CancelToken()
    context = Context.create(cancel_token=parent)

    class Cancellable(Counter):
        async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, int]:
            self.entered.set()
            assert context.cancel_token is not None
            while not self.release.is_set():
                context.cancel_token.check()
                await asyncio.sleep(0.001)
            return {"count": 0}

    target, sibling = Cancellable(), Counter()
    target.event_log = sibling.event_log = log
    client.register_many([(target_id, target), (sibling_id, sibling)])
    target_call = asyncio.create_task(client.call_async(target_id, {"hold": True}, context))
    other = asyncio.create_task(client.call_async(sibling_id, {"hold": True}, context))
    try:
        await asyncio.wait_for(asyncio.gather(target.entered.wait(), sibling.entered.wait()), 2)
        operation = client.start_unregister_many(
            [target_id],
            options=UnregisterOptions(
                drain_timeout_ms=case["drain_timeout_ms"],
                on_drain_timeout="cancel_then_force",
                cancel_grace_ms=case["cancel_grace_ms"],
            ),
        )
        with pytest.raises(ModuleError) as failure:
            await asyncio.wait_for(asyncio.shield(target_call), 2)
        final = await asyncio.wait_for(operation.wait(), 2)
        return {
            "target_cancel_error": failure.value.code,
            "parent_cancelled": parent.is_cancelled,
            "other_output_after": await _finish(other, sibling),
            "final_status": final.status,
            "unload_count": log.read_text(encoding="utf-8").splitlines().count("unload"),
        }
    finally:
        target.release.set()
        sibling.release.set()
        await asyncio.gather(target_call, other, return_exceptions=True)
        await client.shutdown()


@pytest.mark.parametrize("case", CASES, ids=lambda case: case["id"])
async def test_module_lifecycle(case: dict[str, Any], tmp_path: Path) -> None:
    module_id = case["module_id"]
    operation = case["operation"]
    log = tmp_path / "events.log"
    if operation == "managed_force_scope":
        assert await _phase_b_force(case, log) == case["expected"]
        return
    if operation in {"managed_shutdown_waiter", "managed_shutdown_shared"}:
        actual = await _managed_shutdown(case, log)
    elif operation in {"managed_batch_budget", "managed_batch_stale_generation"}:
        actual = await _managed_batch(case, log)
    elif operation == "batch":
        actual = await _batch(_client(), module_id, case["other_module_id"], log)
    elif operation == "batch_drain":
        actual = await _batch_drain(_client(), module_id, case["other_module_id"], log)
    else:
        counter = Counter()
        counter.event_log = log
        client = _client()
        client.register(module_id, counter)
        actual = await _exercise(client, counter, module_id, operation)
    expected = case.get("governed_expected", case["expected"])
    assert {**actual, "events": log.read_text(encoding="utf-8").splitlines()} == expected
