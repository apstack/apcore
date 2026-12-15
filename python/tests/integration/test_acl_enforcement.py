"""Integration tests for authorization through the governed Executor."""

from __future__ import annotations

import pytest

from apcore.context import Context
from apcore.errors import ACLDeniedError
from apcore.executor import Executor


class TestGovernedAuthorization:
    """Governed authorization integration tests."""

    def test_allowed_call_succeeds(self, int_authorized_executor: Executor) -> None:
        result = int_authorized_executor.call("greet", {"name": "Alice"})
        assert result == {"message": "Hello, Alice!"}

    def test_denied_call_identifies_caller_and_target(self, int_authorized_executor: Executor) -> None:
        ctx = Context.create()
        ctx.caller_id = "unauthorized.caller"
        ctx.call_chain = ["unauthorized.caller"]
        with pytest.raises(ACLDeniedError) as exc_info:
            int_authorized_executor.call("greet", {"name": "Alice"}, context=ctx)
        assert exc_info.value.caller_id == "unauthorized.caller"
        assert exc_info.value.target_id == "greet"

    def test_default_deny_for_unlisted_target(self, int_authorized_executor: Executor) -> None:
        with pytest.raises(ACLDeniedError) as exc_info:
            int_authorized_executor.call("async_greet", {"name": "Alice"})
        assert exc_info.value.caller_id is None
        assert exc_info.value.target_id == "async_greet"
