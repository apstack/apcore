"""Tests for the governed Executor trace and standalone pipeline strategies."""

from __future__ import annotations

from typing import Any

import pytest

from apcore import AllowAllAuthorizer, NoopAuditSink
from apcore.builtin_steps import (
    build_internal_strategy,
    build_performance_strategy,
    build_standard_strategy,
    build_testing_strategy,
)
from apcore.context import Context
from apcore.errors import InvalidInputError, ModuleNotFoundError
from apcore.executor import Executor
from apcore.pipeline import (
    BaseStep,
    ExecutionStrategy,
    PipelineContext,
    PipelineTrace,
    StepResult,
    PipelineEngine,
)
from apcore.registry import Registry

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


class EchoModule:
    """Minimal module that echoes input."""

    input_schema = None
    output_schema = None
    annotations = None

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"echo": "hello"}


def _make_registry() -> Registry:
    """Create a minimal registry with a dummy module."""
    reg = Registry()
    reg.register("test.echo", EchoModule())
    return reg


# ---------------------------------------------------------------------------
# Task 1: executor-refactor — strategy parameter
# ---------------------------------------------------------------------------


class TestGovernedAssembly:
    @pytest.mark.parametrize("strategy", ["standard", "internal", "testing", "performance", "nonexistent"])
    def test_strategy_presets_cannot_replace_governance(self, strategy: str) -> None:
        with pytest.raises(TypeError, match="strategy"):
            Executor(registry=_make_registry(), strategy=strategy)

    def test_custom_strategy_cannot_replace_governance(self) -> None:
        strategy = build_standard_strategy(registry=_make_registry())
        with pytest.raises(TypeError, match="strategy"):
            Executor(registry=_make_registry(), strategy=strategy)

    def test_local_call_uses_explicit_providers(self) -> None:
        executor = Executor(_make_registry(), authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())
        assert executor.call("test.echo", {}) == {"echo": "hello"}


# ---------------------------------------------------------------------------
# Task 2: preset-strategies
# ---------------------------------------------------------------------------


class TestPresetStrategies:
    """Tests for build_internal/testing/performance_strategy."""

    def test_internal_strategy_steps(self) -> None:
        """Internal strategy removes acl_check and approval_gate."""
        reg = _make_registry()
        s = build_internal_strategy(registry=reg)
        assert s.name == "internal"
        names = s.step_names()
        assert "acl_check" not in names
        assert "approval_gate" not in names
        assert "context_creation" in names
        assert "execute" in names

    def test_testing_strategy_steps(self) -> None:
        """Testing strategy removes acl_check, approval_gate, safety_check."""
        reg = _make_registry()
        s = build_testing_strategy(registry=reg)
        assert s.name == "testing"
        names = s.step_names()
        assert "acl_check" not in names
        assert "approval_gate" not in names
        assert "call_chain_guard" not in names

    def test_performance_strategy_steps(self) -> None:
        """Performance strategy removes middleware_before and middleware_after."""
        reg = _make_registry()
        s = build_performance_strategy(registry=reg)
        assert s.name == "performance"
        names = s.step_names()
        assert "middleware_before" not in names
        assert "middleware_after" not in names

    def test_standard_strategy_unchanged(self) -> None:
        """Standard strategy still has 11 steps."""
        reg = _make_registry()
        s = build_standard_strategy(registry=reg)
        assert s.name == "standard"
        assert len(s.steps) == 11


# ---------------------------------------------------------------------------
# Task 3: call_with_trace
# ---------------------------------------------------------------------------


class TestCallWithTrace:
    """Tests for call_with_trace and call_async_with_trace."""

    @pytest.mark.asyncio
    async def test_call_async_with_trace_rejects_invalid_module_id(self) -> None:
        executor = Executor(registry=Registry())

        with pytest.raises(InvalidInputError) as exc_info:
            await executor.call_async_with_trace("Invalid Module", {})

        assert exc_info.value.code == "INVALID_MODULE_ID"

    def test_call_with_trace_returns_tuple(self) -> None:
        """call_with_trace returns (result, trace)."""
        reg = _make_registry()
        ex = Executor(registry=reg, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())

        result, trace = ex.call_with_trace("test.echo", {"msg": "hi"})
        assert isinstance(result, dict)
        assert isinstance(trace, PipelineTrace)
        assert trace.module_id == "test.echo"
        assert trace.success is True
        assert trace.strategy_name == "governed"
        assert len(trace.steps) > 0

    @pytest.mark.asyncio
    async def test_call_async_with_trace_returns_tuple(self) -> None:
        """call_async_with_trace returns (result, trace)."""
        reg = _make_registry()
        ex = Executor(registry=reg, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())

        result, trace = await ex.call_async_with_trace("test.echo", {"msg": "hi"})
        assert isinstance(result, dict)
        assert isinstance(trace, PipelineTrace)
        assert trace.success is True

    def test_call_with_trace_rejects_strategy_override(self) -> None:
        executor = Executor(_make_registry())
        with pytest.raises(TypeError, match="strategy"):
            executor.call_with_trace("test.echo", {}, strategy="testing")

    def test_call_with_trace_accepts_version_hint(self) -> None:
        """Sync finding A-D-005 (D-19): call_with_trace accepts and forwards
        version_hint, like call(), so the trace variant shares call()'s
        version-negotiation semantics."""
        reg = _make_registry()
        ex = Executor(registry=reg, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())

        result, trace = ex.call_with_trace("test.echo", {"msg": "hi"}, version_hint="1.0.0")
        assert isinstance(result, dict)
        assert trace.success is True

    @pytest.mark.asyncio
    async def test_call_async_with_trace_accepts_version_hint(self) -> None:
        """Async variant also accepts version_hint (A-D-005 / D-19)."""
        reg = _make_registry()
        ex = Executor(registry=reg, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())

        result, trace = await ex.call_async_with_trace("test.echo", {"msg": "hi"}, version_hint="1.0.0")
        assert isinstance(result, dict)
        assert trace.success is True


# ---------------------------------------------------------------------------
# Task 4: introspection
# ---------------------------------------------------------------------------


class TestIntrospection:
    def test_describe_pipeline_lists_each_governed_stage(self) -> None:
        description = Executor(_make_registry()).describe_pipeline()
        assert description.name == "governed"
        assert description.step_count == 11
        assert description.step_names == [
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
        assert str(description).startswith("11-step pipeline:")
        assert "→" in str(description)

    def test_list_strategies_returns_only_governed_assembly(self) -> None:
        executor = Executor(_make_registry())
        assert executor.list_strategies() == [executor.describe_pipeline()]


# ---------------------------------------------------------------------------
# Regression: skip_to trace ordering (C5)
# ---------------------------------------------------------------------------


class TestSkipToTraceOrdering:
    """Verify trace ordering when a step returns action='skip_to'.

    The pipeline engine must record the skipping step itself first, then mark
    any steps between the skipper and the target as skipped, and finally
    execute the target. Regression for the "is target_idx step recorded
    twice" class of bugs in pipeline.py PipelineEngine.run.
    """

    @pytest.mark.asyncio
    async def test_skip_to_records_skipped_prelude_then_target(self) -> None:
        class SkipperStep(BaseStep):
            async def execute(self, ctx: PipelineContext) -> StepResult:
                return StepResult(action="skip_to", skip_to="target")

        class SkippedStep(BaseStep):
            called = False

            async def execute(self, ctx: PipelineContext) -> StepResult:
                type(self).called = True
                return StepResult(action="continue")

        class TargetStep(BaseStep):
            called = False

            async def execute(self, ctx: PipelineContext) -> StepResult:
                type(self).called = True
                return StepResult(action="continue")

        strategy = ExecutionStrategy(
            "skip_trace",
            [
                SkipperStep("skipper", "Skipper"),
                SkippedStep("between", "Between"),
                TargetStep("target", "Target"),
            ],
        )

        ctx = PipelineContext(module_id="x.y", inputs={}, context=None)
        engine = PipelineEngine()
        _, trace = await engine.run(strategy, ctx)

        assert TargetStep.called is True
        assert SkippedStep.called is False  # never executed

        # Trace contains all three steps, in order: skipper, between (skipped), target
        names = [s.name for s in trace.steps]
        assert names == ["skipper", "between", "target"]

        # Confirm the between step is flagged as skipped.
        between = next(s for s in trace.steps if s.name == "between")
        assert between.skipped is True

        # The target step should NOT be marked skipped — it actually ran.
        target = next(s for s in trace.steps if s.name == "target")
        assert target.skipped is False


# ---------------------------------------------------------------------------
# D-19: the trace variant shares call()'s error-recovery semantics
# ---------------------------------------------------------------------------


class _RecordingOnError:
    """Middleware that records the error it saw and optionally recovers."""

    def __init__(self, *, recover: bool = False) -> None:
        self.seen: list[Exception] = []
        self._recover = recover

    def before(self, module_id: str, inputs: dict[str, Any], context: Any) -> dict[str, Any]:
        return inputs

    def after(self, module_id: str, output: dict[str, Any], context: Any) -> dict[str, Any]:
        return output

    def on_error(self, module_id: str, inputs: dict[str, Any], error: Exception, context: Any) -> dict[str, Any] | None:
        self.seen.append(error)
        return {"recovered": True} if self._recover else None


class TestCallWithTraceErrorSemantics:
    @staticmethod
    def _executor(middleware: _RecordingOnError) -> Executor:
        class RaisingModule(EchoModule):
            def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                raise ModuleNotFoundError(module_id="missing.mod")

        registry = Registry()
        registry.register("test.echo", RaisingModule())
        return Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink()).use(middleware)

    @pytest.mark.asyncio
    async def test_caller_sees_the_typed_cause(self) -> None:
        executor = self._executor(_RecordingOnError())
        with pytest.raises(ModuleNotFoundError):
            await executor.call_async_with_trace("test.echo", {})

    @pytest.mark.asyncio
    async def test_on_error_observer_sees_the_typed_cause(self) -> None:
        middleware = _RecordingOnError()
        executor = self._executor(middleware)
        with pytest.raises(ModuleNotFoundError) as result:
            await executor.call_async_with_trace("test.echo", {})
        assert middleware.seen == [result.value]

    @pytest.mark.asyncio
    async def test_error_code_matches_the_plain_call_variant(self) -> None:
        trace_middleware = _RecordingOnError()
        plain_middleware = _RecordingOnError()
        trace_executor = self._executor(trace_middleware)
        plain_executor = self._executor(plain_middleware)
        with pytest.raises(ModuleNotFoundError) as traced:
            await trace_executor.call_async_with_trace("test.echo", {})
        with pytest.raises(ModuleNotFoundError) as plain:
            await plain_executor.call_async("test.echo", {})
        assert traced.value.code == plain.value.code
        assert trace_middleware.seen == [traced.value]
        assert plain_middleware.seen == [plain.value]

    @pytest.mark.asyncio
    async def test_observer_cannot_replace_the_error_with_a_result(self) -> None:
        middleware = _RecordingOnError(recover=True)
        executor = self._executor(middleware)
        with pytest.raises(ModuleNotFoundError) as result:
            await executor.call_async_with_trace("test.echo", {})
        assert middleware.seen == [result.value]
