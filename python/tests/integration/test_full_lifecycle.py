"""Full lifecycle integration tests for the execution pipeline.

Tests exercise authorization, approval, audit, input validation, and
outcome observers through real module invocations.
"""

from __future__ import annotations

from typing import Any
from unittest.mock import AsyncMock

import pytest
from pydantic import BaseModel

from apcore.approval import InMemoryGovernedApprovalHandler
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import (
    AccessDecision,
    AllowAllAuthorizer,
    AuthorizationRequest,
    Authorizer,
    CallbackAuthorizer,
    DenyAllAuthorizer,
)
from apcore.context import Context, Identity
from apcore.errors import (
    ACLDeniedError,
    ApprovalDeniedError,
    ModuleError,
    SchemaValidationError,
)
from apcore.executor import Executor
from apcore.middleware import Middleware
from apcore.module import ModuleAnnotations
from apcore.registry import Registry


# ---------------------------------------------------------------------------
# Schemas
# ---------------------------------------------------------------------------


class GreetInput(BaseModel):
    """Input schema for the greet module."""

    name: str


class GreetOutput(BaseModel):
    """Output schema for the greet module."""

    message: str


class StrictInput(BaseModel):
    """Input schema that requires both fields."""

    name: str
    age: int


class StrictOutput(BaseModel):
    """Output schema for strict module."""

    result: str


# ---------------------------------------------------------------------------
# Tracking middleware
# ---------------------------------------------------------------------------


class TrackingMiddleware(Middleware):
    """Middleware that records before/after/on_error calls for assertions."""

    def __init__(self) -> None:
        self.before_calls: list[str] = []
        self.after_calls: list[str] = []
        self.after_trace_ids: list[str] = []
        self.error_calls: list[tuple[str, Exception]] = []

    def before(
        self,
        module_id: str,
        inputs: dict[str, Any],
        context: Any,
    ) -> dict[str, Any] | None:
        del inputs, context  # unused
        self.before_calls.append(module_id)
        return None

    def after(
        self,
        module_id: str,
        inputs: dict[str, Any],
        output: dict[str, Any],
        context: Any,
    ) -> dict[str, Any] | None:
        del inputs, output
        self.after_calls.append(module_id)
        self.after_trace_ids.append(context.trace_id)
        return None

    def on_error(
        self,
        module_id: str,
        inputs: dict[str, Any],
        error: Exception,
        context: Any,
    ) -> dict[str, Any] | None:
        del inputs, context  # unused
        self.error_calls.append((module_id, error))
        return None


# ---------------------------------------------------------------------------
# Module implementations
# ---------------------------------------------------------------------------


class ApprovalGreetModule:
    """Module that requires approval and produces a greeting."""

    input_schema = GreetInput
    output_schema = GreetOutput
    annotations = ModuleAnnotations(requires_approval=True)
    description = "Greeting module that requires approval"

    def execute(self, inputs: dict[str, Any], _context: Context) -> dict[str, Any]:
        return {"message": f"Hello, {inputs['name']}!"}


class SimpleGreetModule:
    """Module without approval requirement."""

    input_schema = GreetInput
    output_schema = GreetOutput
    annotations = ModuleAnnotations(requires_approval=False)
    description = "Simple greeting module"

    def execute(self, inputs: dict[str, Any], _context: Context) -> dict[str, Any]:
        return {"message": f"Hi, {inputs['name']}!"}


class CallerModule:
    """Module A that calls module B via context.executor."""

    input_schema = GreetInput
    output_schema = GreetOutput
    annotations = ModuleAnnotations()
    description = "Caller module"

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        result = context.executor.call("mod.b", inputs, context)
        return result


class DataSharingCallerModule:
    """Module A that sets context.data and calls module B."""

    input_schema = GreetInput
    output_schema = GreetOutput
    annotations = ModuleAnnotations()
    description = "Data sharing caller module"

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        context.data["shared_key"] = "shared_value"
        result = context.executor.call("mod.b.reader", inputs, context)
        return result


class DataReaderModule:
    """Module B that reads context.data set by module A."""

    input_schema = GreetInput
    output_schema = GreetOutput
    annotations = ModuleAnnotations()
    description = "Data reader module"

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        value = context.data.get("shared_key", "NOT_FOUND")
        return {"message": f"Read: {value}"}


class ErrorModule:
    """Module that always raises a RuntimeError."""

    input_schema = GreetInput
    output_schema = GreetOutput
    annotations = ModuleAnnotations()
    description = "Error module"

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        raise RuntimeError("intentional failure")


class ErrorCallerModule:
    """Module A that calls the error module B."""

    input_schema = GreetInput
    output_schema = GreetOutput
    annotations = ModuleAnnotations()
    description = "Error caller module"

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return context.executor.call("mod.b.error", inputs, context)


class StrictModule:
    """Module with strict input schema for validation tests."""

    input_schema = StrictInput
    output_schema = StrictOutput
    annotations = ModuleAnnotations()
    description = "Strict schema module"

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"result": f"{inputs['name']} is {inputs['age']}"}


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


def _governed_executor(
    registry: Registry,
    *,
    middleware: TrackingMiddleware | None = None,
    authorizer: Authorizer | None = None,
    approval_handler: InMemoryGovernedApprovalHandler | None = None,
    audit_sink: InMemoryAuditSink | None = None,
) -> Executor:
    return Executor(
        registry=registry,
        governed=True,
        middlewares=[middleware] if middleware is not None else [],
        authorizer=authorizer if authorizer is not None else AllowAllAuthorizer(),
        audit_sink=audit_sink if audit_sink is not None else InMemoryAuditSink(),
        governed_approval_handler=approval_handler,
    )


# ---------------------------------------------------------------------------
# Test class
# ---------------------------------------------------------------------------


class TestFullLifecycle:
    """Integration tests for the complete execution pipeline."""

    def test_full_pipeline_all_gates_enabled(self) -> None:
        """An approved call records its intent and outcome and returns its result."""
        registry = Registry()
        registry.register("mod.greet", ApprovalGreetModule())

        middleware = TrackingMiddleware()
        audit_sink = InMemoryAuditSink()
        executor = _governed_executor(
            registry,
            middleware=middleware,
            approval_handler=InMemoryGovernedApprovalHandler(default_decision="approved"),
            audit_sink=audit_sink,
        )

        result = executor.call("mod.greet", {"name": "Alice"})

        assert result == {"message": "Hello, Alice!"}
        assert middleware.before_calls == []
        assert middleware.after_calls == ["mod.greet"]
        assert middleware.error_calls == []
        assert [(record.phase, record.approval_status) for record in audit_sink.records] == [
            ("intent", "approved"),
            ("outcome", "approved"),
        ]

    def test_full_pipeline_authorization_denies_before_approval(self, monkeypatch: pytest.MonkeyPatch) -> None:
        registry = Registry()
        registry.register("mod.greet", ApprovalGreetModule())

        middleware = TrackingMiddleware()
        handler = InMemoryGovernedApprovalHandler(default_decision="approved")
        request_approval = AsyncMock(wraps=handler.request_approval)
        monkeypatch.setattr(handler, "request_approval", request_approval)
        executor = _governed_executor(
            registry,
            middleware=middleware,
            authorizer=DenyAllAuthorizer(),
            approval_handler=handler,
        )

        with pytest.raises(ACLDeniedError):
            executor.call("mod.greet", {"name": "Alice"})

        request_approval.assert_not_called()
        assert middleware.before_calls == []
        assert middleware.after_calls == []
        assert middleware.error_calls == []

    def test_full_pipeline_approval_denied_before_middleware(self) -> None:
        """Approval denies: middleware must NOT be called, module NOT executed."""
        registry = Registry()
        registry.register("mod.greet", ApprovalGreetModule())

        middleware = TrackingMiddleware()
        executor = _governed_executor(
            registry,
            middleware=middleware,
            approval_handler=InMemoryGovernedApprovalHandler(default_decision="rejected"),
        )

        with pytest.raises(ApprovalDeniedError):
            executor.call("mod.greet", {"name": "Alice"})

        assert middleware.before_calls == []
        assert middleware.after_calls == []
        assert middleware.error_calls == []

    def test_nested_module_call_full_lifecycle(self) -> None:
        """Module A calls Module B; trace_id shared, middleware runs for both."""
        registry = Registry()
        registry.register("mod.a", CallerModule())
        registry.register("mod.b", SimpleGreetModule())

        middleware = TrackingMiddleware()
        executor = _governed_executor(registry, middleware=middleware)
        context = Context.create()

        result = executor.call("mod.a", {"name": "Bob"}, context=context)

        assert result == {"message": "Hi, Bob!"}
        assert middleware.before_calls == []
        assert middleware.after_calls == ["mod.b", "mod.a"]
        assert middleware.after_trace_ids == [context.trace_id, context.trace_id]

    def test_context_data_shared_between_nested_calls(self) -> None:
        """Module A sets context.data; Module B reads the same data (reference semantics)."""
        registry = Registry()
        registry.register("mod.a.writer", DataSharingCallerModule())
        registry.register("mod.b.reader", DataReaderModule())

        executor = _governed_executor(registry)

        result = executor.call("mod.a.writer", {"name": "X"})

        assert result == {"message": "Read: shared_value"}

    def test_error_in_nested_call_propagates_correctly(self) -> None:
        """Module A calls Module B which errors; error wraps with trace_id, middleware on_error fires."""
        registry = Registry()
        registry.register("mod.a.caller", ErrorCallerModule())
        registry.register("mod.b.error", ErrorModule())

        middleware = TrackingMiddleware()
        executor = _governed_executor(registry, middleware=middleware)

        with pytest.raises(ModuleError) as exc_info:
            executor.call("mod.a.caller", {"name": "Z"})

        error = exc_info.value
        assert error.trace_id is not None
        assert [module_id for module_id, _ in middleware.error_calls] == ["mod.b.error", "mod.a.caller"]
        assert middleware.after_calls == []

    def test_schema_validation_in_full_pipeline(self) -> None:
        """Input validation rejects malformed calls before outcome observers."""
        registry = Registry()
        registry.register("mod.strict", StrictModule())

        middleware = TrackingMiddleware()
        executor = _governed_executor(registry, middleware=middleware)

        with pytest.raises(SchemaValidationError):
            executor.call("mod.strict", {"name": "Alice"})

        assert middleware.before_calls == []
        assert middleware.after_calls == []
        assert middleware.error_calls == []

    def test_full_pipeline_with_identity_based_authorization(self) -> None:
        registry = Registry()
        registry.register("mod.cond", SimpleGreetModule())

        def authorize(request: AuthorizationRequest) -> AccessDecision:
            identity = request.context.identity
            return AccessDecision(verdict="allow" if identity is not None and identity.type == "service" else "deny")

        executor = _governed_executor(registry, authorizer=CallbackAuthorizer(authorize))

        # Call with matching identity type: should succeed
        service_ctx = Context.create(
            identity=Identity(id="svc-1", type="service"),
        )
        result = executor.call("mod.cond", {"name": "Svc"}, context=service_ctx)
        assert result == {"message": "Hi, Svc!"}

        # Call with non-matching identity type: should be denied
        user_ctx = Context.create(
            identity=Identity(id="user-1", type="user"),
        )
        with pytest.raises(ACLDeniedError):
            executor.call("mod.cond", {"name": "User"}, context=user_ctx)
