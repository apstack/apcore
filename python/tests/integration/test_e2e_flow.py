"""End-to-end integration tests for the apcore pipeline."""

from __future__ import annotations

import re

from apcore import AllowAllAuthorizer, InMemoryAuditSink, Observer
from apcore.context import Context
from apcore.executor import Executor


class _TraceRecorder(Observer):
    """Captures trace IDs from Step 11 outcome observations."""

    def __init__(self):
        self.trace_ids: list[str] = []

    def observe(self, redacted_outcome):
        self.trace_ids.append(redacted_outcome["trace_id"])


class TestEndToEndFlow:
    """Full pipeline: discover -> register -> call -> verify."""

    def test_discover_register_call_verify(self, int_executor):
        result = int_executor.call("greet", {"name": "Alice"})
        assert result == {"message": "Hello, Alice!"}

    def test_trace_id_is_32_hex_format(self, int_registry):
        recorder = _TraceRecorder()
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=InMemoryAuditSink(),
            registry=int_registry,
            outcome_observers=[recorder],
        )
        executor.call("greet", {"name": "Alice"})
        assert len(recorder.trace_ids) == 1
        trace_id = recorder.trace_ids[0]
        pattern = r"^[0-9a-f]{32}$"
        assert re.match(pattern, trace_id)

    def test_trace_id_propagates_through_nested_calls(self):
        ctx = Context.create()
        child = ctx.child("module.a")
        assert child.trace_id == ctx.trace_id
        grandchild = child.child("module.b")
        assert grandchild.trace_id == ctx.trace_id

    def test_call_chain_grows_with_nested_calls(self):
        ctx = Context.create()
        child = ctx.child("module.a")
        assert child.call_chain == ["module.a"]
        grandchild = child.child("module.b")
        assert grandchild.call_chain == ["module.a", "module.b"]

    def test_fresh_context_no_state_leakage(self, int_registry):
        recorder = _TraceRecorder()
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=InMemoryAuditSink(),
            registry=int_registry,
            outcome_observers=[recorder],
        )
        executor.call("greet", {"name": "Alice"})
        executor.call("greet", {"name": "Bob"})
        assert len(recorder.trace_ids) == 2
        assert recorder.trace_ids[0] != recorder.trace_ids[1]
