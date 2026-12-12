"""Integration tests for the approval system through the full executor pipeline."""

from __future__ import annotations

from typing import Any
from unittest.mock import AsyncMock, Mock

import pytest
from pydantic import BaseModel, ConfigDict

from apcore.approval import ApprovalRequest, ApprovalResult, InMemoryGovernedApprovalHandler
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer, Authorizer, DenyAllAuthorizer
from apcore.context import Context, Identity
from apcore.errors import ACLDeniedError, ApprovalDeniedError, ApprovalPendingError
from apcore.executor import Executor
from apcore.middleware import Middleware
from apcore.module import ModuleAnnotations
from apcore.registry import Registry


# ---------------------------------------------------------------------------
# Module implementations
# ---------------------------------------------------------------------------


class PermissiveInput(BaseModel):
    model_config = ConfigDict(extra="allow")


class PermissiveOutput(BaseModel):
    model_config = ConfigDict(extra="allow")


class DestructiveModule:
    """A destructive module requiring approval."""

    input_schema = PermissiveInput
    output_schema = PermissiveOutput
    annotations = ModuleAnnotations(requires_approval=True, destructive=True)
    description = "Delete user data"
    tags = ["admin", "destructive"]

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"deleted": True, "user_id": inputs.get("user_id")}


class SafeModule:
    """A safe module not requiring approval."""

    input_schema = PermissiveInput
    output_schema = PermissiveOutput
    annotations = ModuleAnnotations(readonly=True)

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"data": "safe"}


class RecordingMiddleware(Middleware):
    """Records middleware calls for verification."""

    def __init__(self) -> None:
        self.before_calls: list[str] = []
        self.after_calls: list[str] = []
        self.error_calls: list[str] = []

    def before(self, module_id: str, inputs: dict[str, Any], context: Context) -> None:
        self.before_calls.append(module_id)
        return None

    def after(self, module_id: str, inputs: dict[str, Any], output: dict[str, Any], context: Context) -> None:
        self.after_calls.append(module_id)
        return None

    def on_error(self, module_id: str, inputs: dict[str, Any], error: Exception, context: Context) -> None:
        self.error_calls.append(module_id)
        return None


# ---------------------------------------------------------------------------
# Fixtures
# ---------------------------------------------------------------------------


@pytest.fixture
def registry() -> Registry:
    reg = Registry()
    reg.register("admin.delete_user", DestructiveModule())
    reg.register("data.read", SafeModule())
    return reg


def governed_executor(
    registry: Registry,
    handler: InMemoryGovernedApprovalHandler,
    *,
    authorizer: Authorizer | None = None,
    middleware: RecordingMiddleware | None = None,
) -> Executor:
    return Executor(
        registry=registry,
        governed=True,
        authorizer=AllowAllAuthorizer() if authorizer is None else authorizer,
        governed_approval_handler=handler,
        audit_sink=InMemoryAuditSink(),
        middlewares=[] if middleware is None else [middleware],
    )


# ---------------------------------------------------------------------------
# Integration tests
# ---------------------------------------------------------------------------


class TestApprovalWithAuthorization:
    def test_authorization_denies_before_approval(self, registry: Registry, monkeypatch: pytest.MonkeyPatch) -> None:
        handler = InMemoryGovernedApprovalHandler()
        request_approval = AsyncMock(wraps=handler.request_approval)
        monkeypatch.setattr(handler, "request_approval", request_approval)
        executor = governed_executor(registry, handler, authorizer=DenyAllAuthorizer())

        with pytest.raises(ACLDeniedError):
            executor.call("admin.delete_user", {"user_id": "123"})

        request_approval.assert_not_called()

    def test_authorization_allows_then_approval_denies(self, registry: Registry) -> None:
        executor = governed_executor(registry, InMemoryGovernedApprovalHandler(default_decision="rejected"))
        with pytest.raises(ApprovalDeniedError):
            executor.call("admin.delete_user", {"user_id": "123"})

    def test_authorization_and_approval_allow_dispatch(self, registry: Registry) -> None:
        executor = governed_executor(registry, InMemoryGovernedApprovalHandler())
        result = executor.call("admin.delete_user", {"user_id": "123"})
        assert result["deleted"] is True


class TestApprovalWithMiddleware:
    def test_outcome_observer_runs_after_approval(self, registry: Registry, monkeypatch: pytest.MonkeyPatch) -> None:
        mw = RecordingMiddleware()
        handler = InMemoryGovernedApprovalHandler()
        sequence = Mock()
        request_approval = AsyncMock(wraps=handler.request_approval)
        after = Mock(wraps=mw.after)
        sequence.attach_mock(request_approval, "request_approval")
        sequence.attach_mock(after, "after")
        monkeypatch.setattr(handler, "request_approval", request_approval)
        monkeypatch.setattr(mw, "after", after)
        executor = governed_executor(registry, handler, middleware=mw)
        result = executor.call("admin.delete_user", {"user_id": "123"})
        assert result["deleted"] is True
        assert not mw.before_calls
        assert mw.after_calls == ["admin.delete_user"]
        request_approval.assert_awaited_once()
        assert [entry[0] for entry in sequence.mock_calls] == ["request_approval", "after"]

    def test_middleware_not_reached_on_approval_deny(self, registry: Registry) -> None:
        mw = RecordingMiddleware()
        executor = governed_executor(
            registry, InMemoryGovernedApprovalHandler(default_decision="rejected"), middleware=mw
        )
        with pytest.raises(ApprovalDeniedError):
            executor.call("admin.delete_user", {"user_id": "123"})

        assert not mw.before_calls
        assert not mw.after_calls
        assert not mw.error_calls

    def test_safe_module_runs_without_requesting_approval(
        self, registry: Registry, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        mw = RecordingMiddleware()
        handler = InMemoryGovernedApprovalHandler(default_decision="rejected")
        request_approval = AsyncMock(wraps=handler.request_approval)
        monkeypatch.setattr(handler, "request_approval", request_approval)
        executor = governed_executor(registry, handler, middleware=mw)
        result = executor.call("data.read")
        assert result["data"] == "safe"
        assert not mw.before_calls
        assert mw.after_calls == ["data.read"]
        request_approval.assert_not_called()


class TestApprovalHandler:
    def test_handler_receives_identity(self, registry: Registry, monkeypatch: pytest.MonkeyPatch) -> None:
        handler = InMemoryGovernedApprovalHandler()
        request_approval = AsyncMock(wraps=handler.request_approval)
        monkeypatch.setattr(handler, "request_approval", request_approval)
        executor = governed_executor(registry, handler)
        identity = Identity(id="user-42", type="user", roles=("admin",))
        ctx = Context.create(identity=identity)

        executor.call("admin.delete_user", {"user_id": "123"}, context=ctx)

        request_approval.assert_awaited_once()
        request = request_approval.await_args.args[0]
        assert request.context.identity == identity
        assert request.binding.resolved_module_id == "admin.delete_user"

    def test_handler_conditional_approval(self, registry: Registry, monkeypatch: pytest.MonkeyPatch) -> None:
        async def conditional(request: ApprovalRequest) -> ApprovalResult:
            if request.context.identity and "admin" in request.context.identity.roles:
                return ApprovalResult(status="approved", approved_by="policy")
            return ApprovalResult(status="rejected", reason="Admin role required")

        handler = InMemoryGovernedApprovalHandler()
        monkeypatch.setattr(handler, "request_approval", conditional)
        executor = governed_executor(registry, handler)

        # Admin user → approved
        admin_ctx = Context.create(
            identity=Identity(id="admin-1", roles=("admin",)),
        )
        result = executor.call("admin.delete_user", {"user_id": "123"}, context=admin_ctx)
        assert result["deleted"] is True

        # Regular user → denied
        user_ctx = Context.create(
            identity=Identity(id="user-1", roles=("viewer",)),
        )
        with pytest.raises(ApprovalDeniedError) as exc_info:
            executor.call("admin.delete_user", {"user_id": "123"}, context=user_ctx)
        assert "Admin role required" in exc_info.value.message


class TestGovernedApprovalResumption:
    def test_pending_grant_can_resume_only_one_matching_call(
        self, registry: Registry, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        handler = InMemoryGovernedApprovalHandler(default_decision="pending")
        request_approval = AsyncMock(wraps=handler.request_approval)
        monkeypatch.setattr(handler, "request_approval", request_approval)
        observer = RecordingMiddleware()
        executor = governed_executor(registry, handler, middleware=observer)
        caller_context = Context.create(identity=Identity(id="operator", type="user"))
        with pytest.raises(ApprovalPendingError) as exc_info:
            executor.call("admin.delete_user", {"user_id": "123"}, context=caller_context)

        credential = handler.last_issued_credential
        assert credential is not None
        assert exc_info.value.approval_id is None
        correlation_id = exc_info.value.result.audit_id
        assert correlation_id and correlation_id != credential
        assert not observer.after_calls
        request_approval.assert_awaited_once()
        request = request_approval.await_args.args[0]
        assert request.binding is not None
        handler.issue_grant(credential, request.binding, correlation_id=correlation_id)

        inputs = {"user_id": "123", "_approval_token": credential}
        with pytest.raises(ApprovalDeniedError, match="binding mismatch"):
            executor.call(
                "admin.delete_user", {"user_id": "456", "_approval_token": credential}, context=caller_context
            )
        with pytest.raises(ApprovalDeniedError, match="binding mismatch"):
            executor.call(
                "admin.delete_user", inputs, context=Context.create(identity=Identity(id="other", type="user"))
            )
        assert not handler.is_consumed(credential)
        assert not observer.after_calls

        assert executor.call("admin.delete_user", inputs, context=caller_context) == {"deleted": True, "user_id": "123"}
        assert handler.is_consumed(credential)
        with pytest.raises(ApprovalDeniedError, match="already consumed"):
            executor.call("admin.delete_user", inputs, context=caller_context)
        assert observer.after_calls == ["admin.delete_user"]
        request_approval.assert_awaited_once()


class TestLegacyApprovalBridge:
    def test_legacy_handler_is_status_only(self, registry: Registry) -> None:
        from apcore.approval import AutoApproveHandler

        executor = Executor(registry=registry, approval_handler=AutoApproveHandler())
        assert executor.call("admin.delete_user", {"user_id": "123"})["deleted"] is True
        with pytest.raises(ApprovalDeniedError, match="scoped resumption"):
            executor.call("admin.delete_user", {"user_id": "123", "_approval_token": "test-resume-credential"})


class TestApprovalImports:
    def test_governed_approval_types_importable_from_apcore(self) -> None:
        from apcore import (
            ApprovalBinding,
            ApprovalConsumeResult,
            ApprovalDeniedError,
            ApprovalError,
            ApprovalPendingError,
            ApprovalRequest,
            ApprovalResult,
            ApprovalTimeoutError,
            ApprovalVerification,
            GovernedApprovalHandler,
            InMemoryGovernedApprovalHandler,
        )

        # Verify they are the correct types
        assert ApprovalBinding is not None
        assert ApprovalConsumeResult is not None
        assert ApprovalDeniedError is not None
        assert ApprovalError is not None
        assert ApprovalPendingError is not None
        assert ApprovalRequest is not None
        assert ApprovalResult is not None
        assert ApprovalTimeoutError is not None
        assert ApprovalVerification is not None
        assert GovernedApprovalHandler is not None
        assert InMemoryGovernedApprovalHandler is not None
