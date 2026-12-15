"""Shared contract and lifecycle tests for the opted-in streaming API."""

from __future__ import annotations

import asyncio
import time
from collections.abc import AsyncIterator
from dataclasses import asdict
from typing import Any

import pytest
from pydantic import BaseModel

from apcore import (
    APCore,
    APCoreOptions,
    AllowAllAuthorizer,
    CancelToken,
    Context,
    ExecutionCancelledError,
    ExecutorSettings,
    InMemoryAuditSink,
    ModuleError,
    ModuleExecuteError,
    ModuleTimeoutError,
)
from apcore.audit import AuditAck, AuditRecord
from apcore.clock import FakeClock
from apcore.errors import AuditPostCommitError
from apcore.middleware import Middleware
from conformance.canonical_fixtures import load_fixture


class _ValueOutput(BaseModel):
    value: int


class _FallbackModule:
    input_schema = None
    description = "Return fixture data"

    def __init__(self, case: dict[str, Any]) -> None:
        self.case = case
        self.execution_count = 0
        self.output_schema = (
            _ValueOutput if case["validation"] in {"invalid", "ignored", "recovered", "no_match", "removed"} else None
        )

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        self.execution_count += 1
        return dict(self.case["chunks"][0])


class _NativeModule(_FallbackModule):
    async def stream(self, inputs: dict[str, Any], context: Context) -> AsyncIterator[dict[str, Any]]:
        self.execution_count += 1
        for item in self.case["chunks"]:
            yield dict(item)
        action = self.case["action"]
        if action in {"fail_after_first", "recover_after_first"}:
            raise ModuleExecuteError("fixture.stream")
        if action == "timeout_after_first":
            await asyncio.Event().wait()


class _FixtureMiddleware(Middleware):
    def __init__(self, case: dict[str, Any], after_gate: tuple[asyncio.Event, asyncio.Event] | None = None) -> None:
        self.case = case
        self.after_gate = after_gate

    async def after(self, module_id: str, inputs: dict[str, Any], output: dict[str, Any], context: Context) -> None:
        after = self.case["after"]
        if after == "block":
            assert self.after_gate is not None
            entered, release = self.after_gate
            entered.set()
            await release.wait()
        if after == "mutate":
            output["value"] = 2
        if after == "fail":
            raise ModuleExecuteError(module_id)
        if after == "cancel":
            raise ExecutionCancelledError()

    def on_error(
        self, module_id: str, inputs: dict[str, Any], error: Exception, context: Context
    ) -> dict[str, Any] | None:
        return {"recovered": True} if self.case["action"] == "recover_after_first" else None


def _client(*, settings: ExecutorSettings | None = None, audit: InMemoryAuditSink | None = None) -> APCore:
    return APCore(options=APCoreOptions(
        authorizer=AllowAllAuthorizer(),
        audit_sink=audit if audit is not None else InMemoryAuditSink(),
        settings=settings,
    ))


def _fixture_client(
    case: dict[str, Any], after_gate: tuple[asyncio.Event, asyncio.Event] | None = None
) -> tuple[APCore, _FallbackModule]:
    settings = ExecutorSettings(max_stream_merge_depth=case["max_merge_depth"]) if "max_merge_depth" in case else None
    client = _client(settings=settings)
    module = _NativeModule(case) if case["mode"] == "native" else _FallbackModule(case)
    client.register("fixture.stream", module)
    client.use(_FixtureMiddleware(case, after_gate))
    return client, module


@pytest.mark.parametrize("case", load_fixture("stream_completion.json")["test_cases"], ids=lambda case: case["id"])
async def test_stream_completion_shared_contract(case: dict[str, Any]) -> None:
    inputs = case["input"]
    expected = case["expected"] | case.get("governed_expected", {})
    action = inputs["action"]
    blocked_after = action in {"timeout_during_after", "cancel_during_after"}
    after_gate = (asyncio.Event(), asyncio.Event()) if blocked_after else None
    client, module = _fixture_client(inputs, after_gate)
    token = CancelToken()
    deadline = time.time() + 0.2 if action in {"timeout_after_first", "timeout_during_after"} else None
    context = Context.create(cancel_token=token, global_deadline=deadline)
    execution = client.stream_with_completion("fixture.stream", {}, context)
    chunks = []
    async with asyncio.timeout(2):
        try:
            if action == "close_before_first":
                await execution.aclose()
            elif after_gate is not None:
                entered, release = after_gate
                if inputs["mode"] == "native":
                    chunks.append(await anext(execution.chunks))
                pull = asyncio.create_task(anext(execution.chunks))
                try:
                    await entered.wait()
                    if action == "cancel_during_after":
                        token.cancel()
                    try:
                        chunks.append(await pull)
                    except StopAsyncIteration:
                        pass
                    else:
                        assert [chunk async for chunk in execution.chunks] == []
                finally:
                    release.set()
            else:
                async for chunk in execution.chunks:
                    chunks.append(chunk)
                    if len(chunks) == 1 and action == "close_after_first":
                        await execution.aclose()
                    if len(chunks) == 1 and action == "cancel_after_first":
                        token.cancel()
        except ModuleError:
            pass
        completion = await execution.completion()
        assert await execution.completion() is completion
    assert completion.reason == expected["reason"]
    assert completion.output == expected["output"]
    assert {key: value for key, value in asdict(completion.output_validation).items() if value is not None} == expected[
        "output_validation"
    ]
    assert {key: value for key, value in asdict(completion.middleware_after).items() if value is not None} == expected[
        "middleware_after"
    ]
    assert completion.error_code == expected["error_code"]
    assert module.execution_count == expected["execution_count"]
    assert chunks == expected["chunks"]
    if action not in {"cancel_after_first", "cancel_during_after"}:
        assert not token.is_cancelled


async def test_governed_close_records_outcome_while_cleanup_keeps_the_lease() -> None:
    entered, cleanup_started, release_cleanup, cleanup_finished = [asyncio.Event() for _ in range(4)]
    token = CancelToken()

    class SlowCleanup(_NativeModule):
        child_token: CancelToken | None = None

        async def stream(self, inputs: dict[str, Any], context: Context) -> AsyncIterator[dict[str, Any]]:
            self.child_token = context.cancel_token
            try:
                yield {"value": 1}
                entered.set()
                await asyncio.Event().wait()
                yield {"value": 2}
            finally:
                cleanup_started.set()
                await release_cleanup.wait()
                cleanup_finished.set()

    module = SlowCleanup({"validation": "pass"})
    audit = InMemoryAuditSink()
    client = _client(audit=audit)
    client.register("fixture.close", module)
    generation = client.registry.current_generation_handle("fixture.close")
    execution = client.executor.stream_with_completion("fixture.close", context=Context.create(cancel_token=token))
    async with asyncio.timeout(2):
        assert await anext(execution.chunks) == {"value": 1}
        pull = asyncio.create_task(anext(execution.chunks))
        await entered.wait()
        try:
            await execution.aclose()
            assert (await execution.completion()).reason == "consumer_closed"
            await cleanup_started.wait()
            assert not cleanup_finished.is_set()
            assert client.registry.active_leases(generation) == 1
            assert module.child_token is not None and module.child_token.is_cancelled
            assert not token.is_cancelled
            assert [(record.phase, record.outcome) for record in audit.records] == [
                ("intent", "unknown"), ("outcome", "cancelled")
            ]
        finally:
            release_cleanup.set()
        with pytest.raises(StopAsyncIteration):
            await pull
        await cleanup_finished.wait()
        await execution._wait_for_cleanup()
        assert client.registry.active_leases(generation) == 0


async def test_governed_fallback_captures_validated_output_after_audit() -> None:
    audit = InMemoryAuditSink()
    client = _client(audit=audit)
    client.register(
        "fixture.stream", _FallbackModule({"validation": "pass", "chunks": [{"value": 1}]})
    )
    execution = client.stream_with_completion("fixture.stream")

    chunk = await anext(execution.chunks)
    assert [record.phase for record in audit.records] == ["intent", "outcome"]
    assert chunk == {"value": 1}
    chunk["value"] = 2
    assert [other async for other in execution.chunks] == []

    completion = await execution.completion()
    assert completion.reason == "completed"
    assert completion.output == {"value": 1}
    assert completion.output_validation.status == "passed"
    assert completion.audit_status == "recorded"


async def test_governed_fallback_withholds_output_when_final_audit_fails() -> None:
    class IntentOnlyAudit(InMemoryAuditSink):
        async def record(self, entry: AuditRecord) -> AuditAck:
            if entry.phase == "outcome":
                return AuditAck(acknowledged=False)
            return await super().record(entry)

    client = _client(audit=IntentOnlyAudit())
    client.register("fixture.stream", _FallbackModule({"validation": "pass", "chunks": [{"value": 1}]}))
    execution = client.stream_with_completion("fixture.stream")

    with pytest.raises(AuditPostCommitError):
        await anext(execution.chunks)

    completion = await execution.completion()
    assert completion.reason == "failed"
    assert completion.audit_status == "post_commit_failed"
    assert completion.execution_state == "executed"
    assert completion.retryable is False
    assert completion.output is None


async def test_stream_factory_cannot_hold_first_pull_past_global_deadline() -> None:
    entered, release = asyncio.Event(), asyncio.Event()

    class SlowFactory(_NativeModule):
        async def stream(self, inputs: dict[str, Any], context: Context) -> AsyncIterator[dict[str, Any]]:
            entered.set()
            try:
                await release.wait()
            except asyncio.CancelledError:
                await release.wait()

            async def chunks() -> AsyncIterator[dict[str, Any]]:
                yield {"value": 1}

            return chunks()

    client = _client()
    client.register("fixture.factory", SlowFactory({"validation": "pass"}))
    generation = client.registry.current_generation_handle("fixture.factory")
    global_deadline = time.time() + 0.05
    execution = client.stream_with_completion(
        "fixture.factory", context=Context.create(global_deadline=global_deadline)
    )
    pull = asyncio.create_task(anext(execution.chunks))
    try:
        await asyncio.wait_for(entered.wait(), 1)
        done, _ = await asyncio.wait({pull}, timeout=0.5)
        assert pull in done, "factory cleanup cannot keep the consumer blocked"
        with pytest.raises(ModuleError) as error:
            await pull
        assert error.value.code == "MODULE_TIMEOUT"
        assert (await execution.completion()).reason == "timed_out"
        assert client.registry.active_leases(generation) == 1
    finally:
        release.set()
        await execution.aclose()
        await asyncio.gather(pull, return_exceptions=True)
        await execution._wait_for_cleanup()
    assert client.registry.active_leases(generation) == 0


async def test_stream_suppresses_a_ready_chunk_at_the_deadline() -> None:
    clock = FakeClock(100)
    finalized = asyncio.Event()
    audit = InMemoryAuditSink()

    class ReadyStream(_NativeModule):
        resources = {"timeout": 20}

        async def stream(self, inputs, context):
            try:
                yield {"value": 1}
                clock.advance(20)
                yield {"value": 2}
            finally:
                finalized.set()

    client = _client(audit=audit)
    client.register("fixture.ready", ReadyStream({"validation": "pass"}))
    generation = client.registry.current_generation_handle("fixture.ready")
    execution = client.stream_with_completion("fixture.ready", context=Context.create(clock=clock))
    assert await anext(execution.chunks) == {"value": 1}
    with pytest.raises(ModuleTimeoutError):
        await anext(execution.chunks)
    completion = await execution.completion()
    assert completion.reason == "timed_out"
    assert completion.audit_status == "recorded"
    assert [record.error_code for record in audit.records] == [None, "MODULE_TIMEOUT"]
    await asyncio.wait_for(finalized.wait(), 1)
    await execution._wait_for_cleanup()
    assert client.registry.active_leases(generation) == 0


async def test_cancel_while_waiting_for_final_eof() -> None:
    entered, release = asyncio.Event(), asyncio.Event()

    class SlowEnd(_NativeModule):
        async def stream(self, inputs: dict[str, Any], context: Context) -> AsyncIterator[dict[str, Any]]:
            yield {"value": 1}
            entered.set()
            await release.wait()

    client = _client()
    client.register("fixture.end", SlowEnd({"validation": "pass"}))
    parent = CancelToken()
    execution = client.stream_with_completion("fixture.end", context=Context.create(cancel_token=parent))
    assert await anext(execution.chunks) == {"value": 1}
    pull = asyncio.create_task(anext(execution.chunks))
    try:
        await asyncio.wait_for(entered.wait(), 1)
        parent.cancel()
        release.set()
        with pytest.raises(ModuleError) as error:
            await asyncio.wait_for(pull, 0.5)
        assert error.value.code == "EXECUTION_CANCELLED"
        assert (await execution.completion()).reason == "cancelled"
    finally:
        release.set()
        await execution.aclose()
        await asyncio.gather(pull, return_exceptions=True)


async def test_unary_none_reports_a_module_execution_error() -> None:
    class Empty(_FallbackModule):
        async def execute(self, inputs: dict[str, Any], context: Context) -> Any:
            return None

    client = _client()
    client.register("fixture.empty", Empty({"validation": "pass"}))
    execution = client.stream_with_completion("fixture.empty")
    with pytest.raises(ModuleExecuteError):
        await anext(execution.chunks)
    completion = await execution.completion()
    assert completion.output is None
    assert completion.error_code == "MODULE_EXECUTE_ERROR"
    assert completion.output_validation.status == "skipped"


@pytest.mark.parametrize("with_completion", [False, True])
async def test_unary_module_timeout_survives_suspending_on_error(with_completion: bool) -> None:
    release = asyncio.Event()
    finished = asyncio.Event()
    parent = CancelToken()

    class SlowFallback(_FallbackModule):
        resources = {"timeout": 15}

        async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            try:
                await release.wait()
                assert context.cancel_token is not None and context.cancel_token.is_cancelled
                return {"value": 1}
            finally:
                finished.set()

    class ObserveError(Middleware):
        async def on_error(self, module_id: str, inputs: dict[str, Any], error: Exception, context: Context) -> None:
            await asyncio.sleep(0)

    client = _client()
    client.register("fixture.slow", SlowFallback({"validation": "pass"}))
    client.use(ObserveError())
    context = Context.create(cancel_token=parent)
    execution = client.stream_with_completion("fixture.slow", context=context) if with_completion else None
    chunks = execution.chunks if execution is not None else client.stream("fixture.slow", context=context)
    try:
        with pytest.raises(ModuleTimeoutError):
            await asyncio.wait_for(anext(chunks), 1)
        if execution is not None:
            completion = await execution.completion()
            assert completion.reason == "timed_out"
            assert completion.error_code == "MODULE_TIMEOUT"
        assert not parent.is_cancelled
    finally:
        release.set()
        await asyncio.wait_for(finished.wait(), 1)


async def test_governed_after_observer_runs_once_after_native_chunks_and_audit() -> None:
    audit = InMemoryAuditSink()
    observed = []

    class ObserveAfter(Middleware):
        def after(self, module_id: str, inputs: dict[str, Any], output: dict[str, Any], context: Context) -> None:
            observed.append((output, [record.phase for record in audit.records]))

    client = _client(audit=audit)
    client.register("fixture.stream", _NativeModule({
        "validation": "pass", "after": "pass", "action": "drain", "chunks": [{"value": 1}],
    }))
    client.use(ObserveAfter())
    execution = client.stream_with_completion("fixture.stream")
    assert await anext(execution.chunks) == {"value": 1}
    assert observed == []
    assert [chunk async for chunk in execution.chunks] == []
    assert (await execution.completion()).reason == "completed"
    assert observed == [({"value": 1}, ["intent", "outcome"])]


async def test_native_output_is_detached_before_yield() -> None:
    client, _ = _fixture_client(
        {
            "mode": "native",
            "validation": "pass",
            "after": "pass",
            "action": "drain",
            "chunks": [{"nested": {"value": 1}}],
        }
    )
    execution = client.stream_with_completion("fixture.stream")
    chunk = await anext(execution.chunks)
    chunk["nested"]["value"] = 2
    assert [next_chunk async for next_chunk in execution.chunks] == []
    assert (await execution.completion()).output == {"nested": {"value": 1}}


async def test_governed_close_only_cancels_the_child_context() -> None:
    closed = asyncio.Event()

    class ProbeToken(_NativeModule):
        seen: CancelToken | None = None

        async def stream(self, inputs: dict[str, Any], context: Context) -> AsyncIterator[dict[str, Any]]:
            self.seen = context.cancel_token
            try:
                yield {"value": 1}
            finally:
                closed.set()

    module = ProbeToken({"validation": "pass"})
    client = _client()
    client.register("fixture.close", module)
    parent = CancelToken()
    execution = client.stream_with_completion("fixture.close", context=Context.create(cancel_token=parent))
    async with asyncio.timeout(2):
        assert await anext(execution.chunks) == {"value": 1}
        await execution.aclose()
        assert (await execution.completion()).reason == "consumer_closed"
        await closed.wait()
    assert module.seen is not None and module.seen is not parent and module.seen.is_cancelled
    assert not parent.is_cancelled
