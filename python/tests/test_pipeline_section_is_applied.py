"""Standalone pipeline configuration cannot alter governed Core assembly."""

import pytest

from apcore.builtin_steps import build_standard_strategy
from apcore.executor import Executor
from apcore.registry import Registry


def test_a_host_pipeline_cannot_replace_the_governed_pipeline() -> None:
    registry = Registry()
    strategy = build_standard_strategy(registry=registry)
    with pytest.raises(TypeError, match="strategy"):
        Executor(registry, strategy=strategy)
