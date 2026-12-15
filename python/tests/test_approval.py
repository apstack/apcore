"""Unit tests for approval data types, error classes, and built-in handlers."""

from __future__ import annotations

import pytest

import apcore.approval as approval_mod
from apcore.approval import (
    ApprovalBinding,
    ApprovalHandler,
    ApprovalRequest,
    ApprovalResult,
    InMemoryApprovalHandler,
)
from apcore.context import Context
from apcore.approval_scope import ApprovalScope, canonicalize_authority_scope
from apcore.errors import (
    ApprovalDeniedError,
    ApprovalError,
    ApprovalPendingError,
    ApprovalTimeoutError,
    ErrorCodes,
)
from apcore.module import ModuleAnnotations


# ---------------------------------------------------------------------------
# ApprovalRequest
# ---------------------------------------------------------------------------


class TestApprovalRequest:
    def test_fields(self) -> None:
        ctx = Context.create()
        ann = ModuleAnnotations(requires_approval=True)
        req = ApprovalRequest(
            module_id="test.module",
            arguments={"key": "value"},
            context=ctx,
            annotations=ann,
            description="Test module",
            tags=["admin"],
            caller_id="agent.orchestrator",
            action="test.module",
        )
        assert req.module_id == "test.module"
        assert req.arguments == {"key": "value"}
        assert req.context is ctx
        assert req.annotations is ann
        assert req.description == "Test module"
        assert req.tags == ["admin"]
        assert req.caller_id == "agent.orchestrator"
        assert req.action == "test.module"

    def test_defaults(self) -> None:
        ctx = Context.create()
        ann = ModuleAnnotations(requires_approval=True)
        req = ApprovalRequest(
            module_id="m",
            arguments={},
            context=ctx,
            annotations=ann,
        )
        assert req.description is None
        assert req.tags == []
        assert req.caller_id is None
        assert req.action == ""

    def test_frozen(self) -> None:
        ctx = Context.create()
        ann = ModuleAnnotations(requires_approval=True)
        req = ApprovalRequest(module_id="m", arguments={}, context=ctx, annotations=ann)
        with pytest.raises(AttributeError):
            req.module_id = "other"  # type: ignore[misc]


# ---------------------------------------------------------------------------
# ApprovalResult
# ---------------------------------------------------------------------------


class TestApprovalResult:
    def test_approved(self) -> None:
        result = ApprovalResult(status="approved", approved_by="admin")
        assert result.status == "approved"
        assert result.approved_by == "admin"
        assert result.reason is None
        assert result.approval_id is None
        assert result.metadata is None

    def test_rejected_with_reason(self) -> None:
        result = ApprovalResult(status="rejected", reason="Not authorized")
        assert result.status == "rejected"
        assert result.reason == "Not authorized"

    def test_pending_with_id(self) -> None:
        result = ApprovalResult(status="pending", approval_id="tok-123")
        assert result.status == "pending"
        assert result.approval_id == "tok-123"

    def test_frozen(self) -> None:
        result = ApprovalResult(status="approved")
        with pytest.raises(AttributeError):
            result.status = "rejected"  # type: ignore[misc]


# ---------------------------------------------------------------------------
# Error classes
# ---------------------------------------------------------------------------


class TestApprovalErrors:
    def test_approval_denied_error(self) -> None:
        result = ApprovalResult(status="rejected", reason="Policy violation")
        err = ApprovalDeniedError(result=result, module_id="test.mod")
        assert err.code == "APPROVAL_DENIED"
        assert "test.mod" in err.message
        assert "Policy violation" in err.message
        assert err.result is result
        assert err.module_id == "test.mod"
        assert isinstance(err, ApprovalError)

    def test_approval_timeout_error(self) -> None:
        result = ApprovalResult(status="timeout")
        err = ApprovalTimeoutError(result=result, module_id="test.mod")
        assert err.code == "APPROVAL_TIMEOUT"
        assert "test.mod" in err.message
        assert err.result is result

    def test_approval_pending_error(self) -> None:
        result = ApprovalResult(status="pending", approval_id="abc-123")
        err = ApprovalPendingError(result=result, module_id="test.mod")
        assert err.code == "APPROVAL_PENDING"
        assert err.approval_id == "abc-123"
        assert err.result is result

    def test_error_codes_exist(self) -> None:
        assert ErrorCodes.APPROVAL_DENIED == "APPROVAL_DENIED"
        assert ErrorCodes.APPROVAL_TIMEOUT == "APPROVAL_TIMEOUT"
        assert ErrorCodes.APPROVAL_PENDING == "APPROVAL_PENDING"

    def test_approval_error_inherits_module_error(self) -> None:
        result = ApprovalResult(status="rejected")
        err = ApprovalDeniedError(result=result)
        assert isinstance(err, ApprovalError)
        assert hasattr(err, "timestamp")
        assert hasattr(err, "code")

    def test_reason_property_returns_result_reason(self) -> None:
        """e.reason shortcut matches e.result.reason (per executor-api.md pattern)."""
        result = ApprovalResult(status="rejected", reason="Policy violation")
        err = ApprovalDeniedError(result=result, module_id="test.mod")
        assert err.reason == "Policy violation"

    def test_reason_property_none_when_no_reason(self) -> None:
        result = ApprovalResult(status="timeout")
        err = ApprovalTimeoutError(result=result, module_id="test.mod")
        assert err.reason is None

    def test_reason_property_on_pending_error(self) -> None:
        result = ApprovalResult(status="pending", reason="Awaiting manager", approval_id="tok-1")
        err = ApprovalPendingError(result=result, module_id="test.mod")
        assert err.reason == "Awaiting manager"


# ---------------------------------------------------------------------------
# Unified ApprovalHandler & InMemoryApprovalHandler (0.35 §3.2)
# ---------------------------------------------------------------------------


def _sample_binding(module_id: str = "test.mod") -> ApprovalBinding:
    return ApprovalBinding(
        registry_namespace="default",
        resolved_module_id=module_id,
        module_version="1.0.0",
        version_slot="1.0.0",
        registration_generation=1,
        caller_id=None,
        identity_projection=None,
        canonical_args_digest="sha256:0000",
        scope=ApprovalScope("default", "default", canonicalize_authority_scope(), "test-policy"),
    )


class TestRetiredApprovalHandlers:
    def test_legacy_two_method_handlers_are_retired(self) -> None:
        for name in ("AlwaysDenyHandler", "AutoApproveHandler", "CallbackApprovalHandler"):
            assert not hasattr(approval_mod, name)


class TestInMemoryApprovalHandler:
    @pytest.mark.asyncio
    async def test_request_approval_rejected_mode(self) -> None:
        handler = InMemoryApprovalHandler(default_decision="rejected")
        ctx = Context.create()
        request = ApprovalRequest(
            module_id="test.mod",
            arguments={},
            context=ctx,
            annotations=ModuleAnnotations(requires_approval=True),
        )
        result = await handler.request_approval(request)
        assert result.status == "rejected"
        assert result.reason is not None

    @pytest.mark.asyncio
    async def test_request_approval_approved_mode(self) -> None:
        handler = InMemoryApprovalHandler(default_decision="approved")
        ctx = Context.create()
        request = ApprovalRequest(
            module_id="test.mod",
            arguments={},
            context=ctx,
            annotations=ModuleAnnotations(requires_approval=True),
        )
        result = await handler.request_approval(request)
        assert result.status == "approved"
        assert result.approved_by == "in_memory"

    @pytest.mark.asyncio
    async def test_verify_and_consume_single_use_grant(self) -> None:
        handler = InMemoryApprovalHandler(default_decision="pending")
        binding = _sample_binding()
        corr = handler.issue_grant("cred-1", binding, status="approved")

        verification = await handler.verify_approval("cred-1", binding, now_ms=100)
        assert verification.valid is True
        assert verification.status == "approved"
        assert verification.approval_correlation_id == corr
        assert not handler.is_consumed("cred-1")

        consumed = await handler.consume_approval("cred-1", binding, now_ms=101)
        assert consumed.consumed is True
        assert consumed.status == "consumed"
        assert handler.is_consumed("cred-1")

        replay = await handler.consume_approval("cred-1", binding, now_ms=102)
        assert replay.consumed is False
        assert replay.status == "already_consumed"

    def test_satisfies_protocol(self) -> None:
        handler = InMemoryApprovalHandler()
        assert isinstance(handler, ApprovalHandler)
