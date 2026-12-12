"""Core reads a host-compiled pipeline only through an explicit strategy."""

from apcore.builtin_steps import BuiltinApprovalGate, build_standard_strategy
from apcore.executor import Executor
from apcore.policy import ExecutionPolicy
from apcore.registry import Registry


def test_an_explicit_strategy_keeps_the_governance_wiring() -> None:
    registry = Registry()
    strategy = build_standard_strategy(registry=registry)
    policy = ExecutionPolicy()

    executor = Executor(
        registry,
        strategy=strategy,
        policy=policy,
    )

    gate = next(step for step in executor.current_strategy.steps if isinstance(step, BuiltinApprovalGate))
    assert gate._policy is policy
