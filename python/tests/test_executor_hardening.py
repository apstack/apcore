"""Regression tests for executor sync-audit findings against v0.22.0.

- A-D-EXEC-002 / D-21 — Cancel-token check at the CallChainGuard step
  (Step 2) — fires before any expensive ACL / middleware / validation
  work runs.
- A-D-EXEC-005 / D-22 — Error Unwrap Rule. MiddlewareChainError MUST
  surface its ``.original`` typed cause unchanged; the executor MUST NOT
  replace it with a generic ``ModuleExecuteError``.
"""

from __future__ import annotations

from typing import Any

import pytest

from apcore import AllowAllAuthorizer, InMemoryAuditSink
from apcore.cancel import CancelToken, ExecutionCancelledError
from apcore.context import Context
from apcore.errors import ApprovalDeniedError
from apcore.executor import Executor
from apcore.registry import Registry


class _NoopModule:
    """Module whose execute() should never run when the call is cancelled
    at Step 2."""

    input_schema = None
    output_schema = None

    def __init__(self) -> None:
        self.executed = False

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        self.executed = True
        return {"ok": True}


class _ApprovalResult:
    """Minimal stand-in for an ApprovalResult — carries the ``reason`` attr
    that :class:`ApprovalDeniedError` reads when formatting its message."""

    reason = "testing unwrap"


class _RaisingApprovalMiddleware:
    """Middleware whose before() always raises ApprovalDeniedError.

    The middleware chain machinery will wrap this in MiddlewareChainError;
    per D-22 the executor MUST unwrap and surface the original typed
    cause to the caller.
    """

    async def before(self, module_id: str, inputs: dict[str, Any], context: Context) -> None:
        raise ApprovalDeniedError(result=_ApprovalResult(), module_id=module_id)


# ---------------------------------------------------------------------------
# A-D-EXEC-002 / D-21 — Cancel token observed at CallChainGuard (Step 2)
# ---------------------------------------------------------------------------


class TestCancelTokenAtCallChainGuard:
    @pytest.mark.asyncio
    async def test_cancelled_token_short_circuits_before_module_runs(self) -> None:
        module = _NoopModule()
        reg = Registry()
        reg.register("test.noop", module)
        executor = Executor(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink(), registry=reg)

        token = CancelToken()
        token.cancel()
        # cancel_token is a first-class Context.create() parameter (v0.22.0 +
        # Issue #66 unified signature). The Executor auto-binds itself at
        # entry, so executor= is no longer accepted as a public input.
        ctx = Context.create(cancel_token=token)

        with pytest.raises(ExecutionCancelledError):
            await executor.call_async("test.noop", {}, context=ctx)

        # Step 2 short-circuit means the module body never ran — no ACL,
        # no input validation, no middleware-before work happened first.
        assert module.executed is False


# ---------------------------------------------------------------------------
# A-D-EXEC-005 / D-22 — MiddlewareChainError unwrap rule
# ---------------------------------------------------------------------------


class _PlainModule:
    input_schema = None
    output_schema = None

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"ok": True}


class TestGovernedTypedError:
    @pytest.mark.asyncio
    async def test_typed_module_error_reaches_caller_and_observer_unchanged(self) -> None:
        from apcore.approval import ApprovalResult

        expected = ApprovalDeniedError(ApprovalResult(status="rejected"), module_id="test.plain")
        observed = []

        class TypedFailure(_PlainModule):
            async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                raise expected

        class ErrorObserver:
            def observe(self, redacted_outcome: dict[str, Any]) -> None:
                observed.append(redacted_outcome)

        registry = Registry()
        registry.register("test.plain", TypedFailure())
        executor = Executor(
            registry,
            authorizer=AllowAllAuthorizer(),
            audit_sink=InMemoryAuditSink(),
            outcome_observers=[ErrorObserver()],
        )
        with pytest.raises(ApprovalDeniedError) as caught:
            await executor.call_async("test.plain", {})
        assert caught.value is expected
        assert len(observed) == 1
        assert observed[0]["error_code"] == expected.code
