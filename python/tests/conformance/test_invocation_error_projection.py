"""Conformance for the public structured error boundary."""

import pytest

from apcore import Executor, ModuleError, Registry
from apcore.outcome import resolve_invocation_outcome

from .canonical_fixtures import load_fixture


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "case", load_fixture("invocation_error_projection.json")["test_cases"], ids=lambda case: case["id"]
)
async def test_invocation_error_projection(case):
    if case["mode"] == "resolve":
        result = resolve_invocation_outcome(
            invocation_id="inv-1", attempt_id="att-1", trace_id="trace",
            execution_state="not_executed", module_outcome="unknown", commit_state="not_applicable",
            audit_status="disabled", error_code=case["error_code"], error_message=case["raw_message"],
        )
    else:
        assert case["mode"] == "invoke"

        class Probe:
            description = "Structured error probe"
            input_schema = {"type": "object"}
            output_schema = {"type": "object"}

            async def execute(self, inputs, context):
                raise ModuleError(case["error_code"], case["raw_message"])

        registry = Registry()
        registry.register("demo.error", Probe())
        executor = Executor(registry, audit_disabled=True, local_zero_config=True)
        result = await executor.invoke("demo.error", {})

    assert result.error is not None
    assert result.error.code == case["expected"]["code"]
    assert result.error.message == case["expected"]["message"]
