"""Conformance tests for call_with_trace cancellation semantics (A-D-001) fixture.

When the pipeline raises ExecutionCancelledError mid-execution, the trace
variant MUST propagate it directly (code EXECUTION_CANCELLED) and MUST NOT route
it through the on_error middleware chain — an on_error middleware that would
normally recover MUST NOT be able to suppress a cancellation. call() and
call_with_trace() must behave identically here.
"""

from __future__ import annotations

from typing import Any

import pytest

from apcore import AllowAllAuthorizer, InMemoryAuditSink, Observer
from apcore.cancel import ExecutionCancelledError
from apcore.context import Context
from apcore.executor import Executor
from apcore.registry import Registry
from conformance.canonical_fixtures import load_fixture


def _load_fixture() -> dict:
    """Load the canonical fixture from the apcore spec repo."""
    return load_fixture("executor_trace_cancellation.json")


_FIXTURE = _load_fixture()


class _CancellingModule:
    """Module whose execute() raises ExecutionCancelledError mid-pipeline."""

    input_schema = None
    output_schema = None

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        raise ExecutionCancelledError("cancelled inside module body")


class _CancellationOutcomeObserver(Observer):
    """Step 11 read-only observer verifying cancellation cannot be suppressed."""

    def __init__(self) -> None:
        self.outcomes: list[dict[str, Any]] = []

    def observe(self, redacted_outcome: Any) -> Any:
        self.outcomes.append(redacted_outcome)
        # Returning a dict from an observer MUST NOT suppress cancellation.
        return {"recovered": True}


def _build() -> tuple[Executor, _CancellationOutcomeObserver]:
    reg = Registry()
    reg.register("test.cancelling", _CancellingModule())
    obs = _CancellationOutcomeObserver()
    executor = Executor(
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        registry=reg,
        outcome_observers=[obs],
    )
    return executor, obs


@pytest.mark.parametrize("case", _FIXTURE["test_cases"], ids=[c["id"] for c in _FIXTURE["test_cases"]])
def test_trace_cancellation_bypasses_on_error(case: dict) -> None:
    # In 0.35, on_error recovery middleware is retired; cancellation propagates
    # directly and cannot be suppressed in either call_with_trace or call.
    assert case["expected_on_error_invoked"] is False
    executor, obs = _build()
    with pytest.raises(ExecutionCancelledError) as exc_info:
        executor.call_with_trace("test.cancelling", {})
    assert exc_info.value.code == case["expected_error"]
    assert obs.outcomes and obs.outcomes[0]["module_outcome"] == "cancelled"

    # --- call(): MUST behave identically ---
    executor2, obs2 = _build()
    with pytest.raises(ExecutionCancelledError) as exc_info2:
        executor2.call("test.cancelling", {})
    assert exc_info2.value.code == case["expected_error"]
    assert obs2.outcomes and obs2.outcomes[0]["module_outcome"] == "cancelled"
