"""Integration tests for normalizers and Step 11 OutcomeObservers through the Executor."""

from __future__ import annotations

import pytest

from apcore import AllowAllAuthorizer, InMemoryAuditSink, Observer
from apcore.errors import ModuleExecuteError
from apcore.executor import Executor


class _RecordingObserver(Observer):
    """Observer that records outcomes in registration order."""

    def __init__(self, name: str, log: list):
        self.name = name
        self.log = log

    def observe(self, redacted_outcome):
        self.log.append(f"{self.name}.{redacted_outcome.get('module_outcome')}")


class TestMiddlewareChain:
    """Normalizer and OutcomeObserver ordering and isolation integration tests."""

    def test_normalizers_execute_in_registration_order(self, int_registry):
        log = []

        def first(module_id, inputs, context):
            log.append("first")
            return inputs

        def second(module_id, inputs, context):
            log.append("second")
            return inputs

        executor = Executor(
            int_registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink(), normalizers=[first, second]
        )
        executor.call("greet", {"name": "Alice"})
        assert log == ["first", "second"]

    def test_outcome_observers_execute_in_registration_order(self, int_registry):
        log = []
        obs_a = _RecordingObserver("A", log)
        obs_b = _RecordingObserver("B", log)
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=InMemoryAuditSink(),
            registry=int_registry,
            outcome_observers=[obs_a, obs_b],
        )
        executor.call("greet", {"name": "Alice"})
        assert log == ["A.ok", "B.ok"]

    def test_normalizer_can_modify_inputs(self, int_registry):
        def normalize(module_id, inputs, context):
            return {"name": "Modified"}

        executor = Executor(
            int_registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink(), normalizers=[normalize]
        )
        result = executor.call("greet", {"name": "Original"})
        assert result == {"message": "Hello, Modified!"}

    def test_outcome_observer_cannot_modify_output(self, int_registry):
        class OutputModifier(Observer):
            def observe(self, redacted_outcome):
                if isinstance(redacted_outcome.get("redacted_output"), dict):
                    redacted_outcome["redacted_output"]["message"] += " [modified]"
                return {"message": "hijacked"}

        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=InMemoryAuditSink(),
            registry=int_registry,
            outcome_observers=[OutputModifier()],
        )
        result = executor.call("greet", {"name": "Alice"})
        assert result == {"message": "Hello, Alice!"}

    def test_outcome_observer_cannot_suppress_error(self, int_registry):
        class RecoveryObserver(Observer):
            def observe(self, redacted_outcome):
                return {"recovered": True}

        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=InMemoryAuditSink(),
            registry=int_registry,
            outcome_observers=[RecoveryObserver()],
        )
        with pytest.raises(ModuleExecuteError, match="module execution failed"):
            executor.call("failing", {})

    def test_error_observers_all_run_in_registration_order(self, int_registry):
        log = []

        class FirstObserver(Observer):
            def observe(self, redacted_outcome):
                log.append("first.error")
                return {"recovered": "first"}

        class SecondObserver(Observer):
            def observe(self, redacted_outcome):
                log.append("second.error")
                return {"recovered": "second"}

        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=InMemoryAuditSink(),
            registry=int_registry,
            outcome_observers=[FirstObserver(), SecondObserver()],
        )
        with pytest.raises(ModuleExecuteError, match="module execution failed"):
            executor.call("failing", {})
        assert log == ["first.error", "second.error"]
