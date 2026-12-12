"""PROTOCOL_SPEC §5.16.1 (D-130) — a governance gate cannot be weakened by configure.

The canonical YAML cases are in ``conformance/fixtures/gate_step_configure.json``
(driven by ``tests/conformance/test_gate_step_configure.py``). These cover the
programmatic door the fixture cannot reach — assigning the field on the step
object — and the Executor's own ``pipeline:`` section path.
"""

from __future__ import annotations

from typing import Any

import pytest

from apcore import Executor, Registry
from apcore.builtin_steps import BuiltinACLCheck, BuiltinApprovalGate, build_standard_strategy
from apcore.pipeline import ConfigurationError


def _gate(kind: type) -> Any:
    strategy = build_standard_strategy(registry=Registry())
    return next(step for step in strategy.steps if isinstance(step, kind))


@pytest.mark.parametrize("kind", [BuiltinACLCheck, BuiltinApprovalGate])
@pytest.mark.parametrize(
    ("key", "value"),
    [("ignore_errors", True), ("match_modules", ("public.*",)), ("match_modules", ())],
)
def test_programmatic_assignment_cannot_weaken_a_gate(kind: type, key: str, value: Any) -> None:
    gate = _gate(kind)
    before = getattr(gate, key)
    with pytest.raises(ConfigurationError) as excinfo:
        setattr(gate, key, value)
    assert excinfo.value.code == "PIPELINE_CONFIGURATION_ERROR"
    assert gate.name in str(excinfo.value)
    assert key in str(excinfo.value)
    assert getattr(gate, key) == before, "a rejected value must not have been applied"


def test_programmatic_pure_true_on_approval_gate_rejected() -> None:
    gate = _gate(BuiltinApprovalGate)
    with pytest.raises(ConfigurationError) as excinfo:
        gate.pure = True
    assert excinfo.value.code == "PIPELINE_CONFIGURATION_ERROR"
    assert "approval_gate" in str(excinfo.value) and "pure" in str(excinfo.value)
    assert gate.pure is False


@pytest.mark.parametrize("kind", [BuiltinACLCheck, BuiltinApprovalGate])
def test_default_values_and_timeout_stay_configurable(kind: type) -> None:
    gate = _gate(kind)
    gate.ignore_errors = False
    gate.match_modules = None
    gate.pure = False
    gate.timeout_ms = 500
    assert (gate.ignore_errors, gate.match_modules, gate.pure, gate.timeout_ms) == (False, None, False, 500)


def test_executor_requires_host_pipeline_compilation() -> None:
    with pytest.raises(TypeError, match="config"):
        Executor(Registry(), config={"pipeline": {"strategy": "standard"}})


def test_non_gate_step_programmatic_assignment_unaffected() -> None:
    strategy = build_standard_strategy(registry=Registry())
    step = next(s for s in strategy.steps if s.name == "input_validation")
    step.ignore_errors = True
    step.match_modules = ("a.*",)
    step.pure = True
    assert (step.ignore_errors, step.match_modules, step.pure) == (True, ("a.*",), True)
