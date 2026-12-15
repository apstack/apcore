"""Unit tests for the approval gate in the Executor (Step 4.5)."""

from __future__ import annotations

from approval_provider_fixture import RequestOnlyApproval

from collections.abc import AsyncIterator
from typing import Any

import pytest
from pydantic import BaseModel, ConfigDict

from apcore import NoopAuditSink
from apcore.approval import (
    AlwaysDenyHandler,
    ApprovalRequest,
    ApprovalResult,
    AutoApproveHandler,
    CallbackApprovalHandler,
    InMemoryGovernedApprovalHandler,
)
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AccessDecision, AllowAllAuthorizer, CallbackAuthorizer
from apcore.context import Context
from apcore.errors import ApprovalDeniedError, ApprovalPendingError, ApprovalTimeoutError, InvalidInputError
from apcore.executor import Executor
from apcore.module import ModuleAnnotations
from apcore.policy import ExecutionPolicy
from apcore.registry import Registry

# ---------------------------------------------------------------------------
# Test module implementations
# ---------------------------------------------------------------------------


class PermissiveInput(BaseModel):
    model_config = ConfigDict(extra="allow")


class PermissiveOutput(BaseModel):
    model_config = ConfigDict(extra="allow")


class ApprovalRequiredModule:
    """Module with requires_approval=True via ModuleAnnotations dataclass."""

    input_schema = PermissiveInput
    output_schema = PermissiveOutput
    annotations = ModuleAnnotations(requires_approval=True, destructive=True)
    description = "Destructive operation"
    tags = ["admin"]

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"status": "executed"}


class ApprovalRequiredDictModule:
    """Module with requires_approval=True via dict annotations."""

    input_schema = PermissiveInput
    output_schema = PermissiveOutput
    annotations = {"requires_approval": True, "destructive": True}
    description = "Dict-annotated module"
    tags = ["admin"]

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"status": "executed"}


class NoApprovalModule:
    """Module without requires_approval."""

    input_schema = PermissiveInput
    output_schema = PermissiveOutput
    annotations = ModuleAnnotations(requires_approval=False)

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"status": "executed"}


class NoAnnotationsModule:
    """Module with no annotations attribute."""

    input_schema = PermissiveInput
    output_schema = PermissiveOutput

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"status": "executed"}


class AsyncApprovalRequiredModule:
    """Async module with requires_approval=True."""

    input_schema = PermissiveInput
    output_schema = PermissiveOutput
    annotations = ModuleAnnotations(requires_approval=True)

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"status": "async_executed"}


class ReportInput(BaseModel):
    model_config = ConfigDict(extra="forbid")
    report: str


class ReportModule:
    input_schema = ReportInput
    output_schema = PermissiveOutput
    annotations = ModuleAnnotations(streaming=True)

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return inputs

    async def stream(self, inputs: dict[str, Any], context: Context) -> AsyncIterator[dict[str, Any]]:
        yield inputs


@pytest.mark.asyncio
@pytest.mark.parametrize("stream", [False, True])
async def test_governed_resume_keeps_credentials_out_of_business_inputs(stream: bool) -> None:
    class ApprovalReport(ReportModule):
        annotations = ModuleAnnotations(streaming=True, requires_approval=True)

    class PendingHandler(InMemoryGovernedApprovalHandler):
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            self.binding = request.binding
            result = await super().request_approval(request)
            return ApprovalResult(
                status="pending",
                reason=self.last_issued_credential,
                metadata={"private_workflow_state": self.last_issued_credential},
                audit_id=result.audit_id,
            )

    registry = Registry()
    registry.register("test.report", ApprovalReport())
    observed = []

    def authorize(request):
        if request.inputs is not None:
            observed.append(dict(request.inputs))
        return AccessDecision(verdict="allow")

    approvals = PendingHandler(default_decision="pending")
    audit = InMemoryAuditSink()
    executor = Executor(
        registry=registry,
        governed=True,
        authorizer=CallbackAuthorizer(authorize),
        governed_approval_handler=approvals,
        audit_sink=audit,
    )

    async def invoke(inputs):
        if stream:
            return [chunk async for chunk in executor.stream("test.report", inputs)]
        return [await executor.call_async("test.report", inputs)]

    with pytest.raises(ApprovalPendingError) as pending:
        await invoke({"report": "weekly"})
    credential = approvals.last_issued_credential
    assert credential is not None and approvals.binding is not None
    assert credential not in repr(pending.value.to_dict())
    assert credential not in repr(pending.value.result)
    assert pending.value.result.audit_id
    approvals.issue_grant(credential, approvals.binding)

    inputs = {"report": "weekly", "_approval_token": credential}
    assert await invoke(inputs) == [{"report": "weekly"}]
    assert observed == [{"report": "weekly"}, {"report": "weekly"}]
    assert all(credential not in repr(record) for record in audit.records)
    assert inputs == {"report": "weekly", "_approval_token": credential}


def test_governed_rejects_a_non_string_approval_credential() -> None:
    registry = Registry()
    registry.register("test.report", ReportModule())
    executor = Executor(registry=registry, governed=True, authorizer=AllowAllAuthorizer())
    with pytest.raises(InvalidInputError, match="_approval_token must be a non-empty string") as exc:
        executor.call("test.report", {"report": "weekly", "_approval_token": 1})
    assert exc.value.code == "GENERAL_INVALID_INPUT"


def test_preflight_ignores_token_and_only_reports_approval() -> None:
    registry = Registry()
    observed: list[dict[str, Any]] = []

    class ApprovalReport(ReportModule):
        annotations = ModuleAnnotations(streaming=True, requires_approval=True)

        def preflight(self, inputs: dict[str, Any], context: Context) -> list[str]:
            observed.append(dict(inputs))
            return []

        def preview(self, inputs: dict[str, Any], context: Context) -> None:
            observed.append(dict(inputs))

    async def handler(request: ApprovalRequest) -> ApprovalResult:
        pytest.fail("Preflight must not request an approval")

    registry.register("test.report", ApprovalReport())
    executor = Executor(
        authorizer=AllowAllAuthorizer(),
        audit_sink=NoopAuditSink(),
        registry=registry,
        governed_approval_handler=RequestOnlyApproval(CallbackApprovalHandler(handler).request_approval),
    )
    result = executor.validate("test.report", {"report": "weekly", "_approval_token": 1})
    assert result.valid
    assert result.requires_approval
    assert observed == [{"report": "weekly"}] * 2


def test_approval_request_arguments_are_detached_after_normalization(registry: Registry) -> None:
    captured: list[ApprovalRequest] = []

    async def handler(request: ApprovalRequest) -> ApprovalResult:
        captured.append(request)
        return ApprovalResult(status="approved")

    def normalize(module_id: str, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        inputs["settings"]["columns"].append("subtotal")
        return inputs

    executor = Executor(
        registry,
        authorizer=AllowAllAuthorizer(),
        audit_sink=NoopAuditSink(),
        governed_approval_handler=RequestOnlyApproval(handler),
        normalizers=[normalize],
    )
    inputs = {"settings": {"columns": ["date"]}}
    assert executor.call("test.approval_required", inputs) == {"status": "executed"}
    assert inputs["settings"]["columns"] == ["date"]
    assert captured[0].arguments == {"settings": {"columns": ["date", "subtotal"]}}


class _ResumableApproval(InMemoryGovernedApprovalHandler):
    def __init__(self) -> None:
        super().__init__(default_decision="pending")
        self.request = None

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        self.request = request
        return await super().request_approval(request)

    def grant_pending(self) -> str:
        credential = self.last_issued_credential
        assert credential is not None
        assert self.request is not None and self.request.binding is not None
        self.issue_grant(credential, self.request.binding)
        return credential


# ---------------------------------------------------------------------------
# Fixtures
# ---------------------------------------------------------------------------


@pytest.fixture
def registry() -> Registry:
    reg = Registry()
    reg.register("test.approval_required", ApprovalRequiredModule())
    reg.register("test.approval_dict", ApprovalRequiredDictModule())
    reg.register("test.no_approval", NoApprovalModule())
    reg.register("test.no_annotations", NoAnnotationsModule())
    reg.register("test.async_approval", AsyncApprovalRequiredModule())
    return reg


# ---------------------------------------------------------------------------
# Sync call() tests
# ---------------------------------------------------------------------------


class TestApprovalGateSync:
    def test_missing_handler_fails_closed(self, registry: Registry) -> None:
        """A non-strict flag cannot override governed approval."""
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            policy=ExecutionPolicy(strict=False),
        )
        with pytest.raises(ApprovalDeniedError, match="no ApprovalHandler"):
            executor.call("test.approval_required")

    def test_gate_skipped_no_requires_approval(self, registry: Registry) -> None:
        """Gate is skipped when module does not require approval."""
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AutoApproveHandler().request_approval),
        )
        result = executor.call("test.no_approval")
        assert result["status"] == "executed"

    def test_gate_skipped_no_annotations(self, registry: Registry) -> None:
        """Gate is skipped when module has no annotations."""
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AutoApproveHandler().request_approval),
        )
        result = executor.call("test.no_annotations")
        assert result["status"] == "executed"

    def test_approved_proceeds(self, registry: Registry) -> None:
        """Approved result allows execution to proceed."""
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AutoApproveHandler().request_approval),
        )
        result = executor.call("test.approval_required")
        assert result["status"] == "executed"

    def test_denied_raises_error(self, registry: Registry) -> None:
        """Rejected result raises ApprovalDeniedError."""
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AlwaysDenyHandler().request_approval),
        )
        with pytest.raises(ApprovalDeniedError) as exc_info:
            executor.call("test.approval_required")
        assert exc_info.value.code == "APPROVAL_DENIED"
        assert exc_info.value.result.status == "rejected"

    def test_timeout_raises_error(self, registry: Registry) -> None:
        """Timeout result raises ApprovalTimeoutError."""

        async def timeout_handler(request: ApprovalRequest) -> ApprovalResult:
            return ApprovalResult(status="timeout")

        handler = CallbackApprovalHandler(timeout_handler)
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(handler.request_approval),
        )
        with pytest.raises(ApprovalTimeoutError) as exc_info:
            executor.call("test.approval_required")
        assert exc_info.value.code == "APPROVAL_TIMEOUT"

    def test_pending_raises_error(self, registry: Registry) -> None:
        """Pending reports correlation while withholding the resume credential."""

        async def pending_handler(request: ApprovalRequest) -> ApprovalResult:
            return ApprovalResult(status="pending", approval_id="tok-abc", audit_id="approval-correlation")

        handler = CallbackApprovalHandler(pending_handler)
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(handler.request_approval),
        )
        with pytest.raises(ApprovalPendingError) as exc_info:
            executor.call("test.approval_required")
        assert exc_info.value.approval_id is None
        assert exc_info.value.result.audit_id == "approval-correlation"
        assert "tok-abc" not in repr(exc_info.value.to_dict())

    def test_dict_annotations_trigger_gate(self, registry: Registry) -> None:
        """Dict-form annotations trigger the approval gate."""
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AlwaysDenyHandler().request_approval),
        )
        with pytest.raises(ApprovalDeniedError):
            executor.call("test.approval_dict")

    def test_dict_annotations_approved(self, registry: Registry) -> None:
        """Dict-form annotations with auto-approve allow execution."""
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AutoApproveHandler().request_approval),
        )
        result = executor.call("test.approval_dict")
        assert result["status"] == "executed"

    def test_bind_approval_handler_once(self, registry: Registry) -> None:
        """A host can bind an approval provider once during assembly."""
        executor = Executor(authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), registry=registry)
        with pytest.raises(ApprovalDeniedError):
            executor.call("test.approval_required")

        executor.bind_governed_approval_handler(InMemoryGovernedApprovalHandler())
        assert executor.call("test.approval_required")["status"] == "executed"

        with pytest.raises(ValueError, match="already has an approval handler"):
            executor.bind_governed_approval_handler(InMemoryGovernedApprovalHandler(default_decision="rejected"))
        assert executor.call("test.approval_required")["status"] == "executed"

    def test_approval_request_carries_context(self, registry: Registry) -> None:
        """ApprovalRequest carries correct module metadata."""
        captured_requests: list[ApprovalRequest] = []

        async def capture_handler(request: ApprovalRequest) -> ApprovalResult:
            captured_requests.append(request)
            return ApprovalResult(status="approved", approved_by="test")

        handler = CallbackApprovalHandler(capture_handler)
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(handler.request_approval),
        )
        executor.call("test.approval_required", {"key": "val"})

        assert len(captured_requests) == 1
        req = captured_requests[0]
        assert req.module_id == "test.approval_required"
        assert req.arguments == {"key": "val"}
        assert req.annotations.requires_approval is True
        assert req.annotations.destructive is True
        assert req.description == "Destructive operation"
        assert req.tags == ["admin"]
        assert req.context.trace_id is not None
        # Spec decision D-03 (2026-05-decision-log.md, PROTOCOL_SPEC §7.3.1):
        # a top-level call (no incoming Context) has no caller, and `action`
        # always names the module actually being invoked.
        assert req.caller_id is None
        assert req.action == "test.approval_required"

    def test_approval_request_caller_id_is_the_invoking_module_on_a_nested_call(self, registry: Registry) -> None:
        """The other half of D-03: `caller_id` names the calling module, not `None`, on a nested call.

        `Context.child()` sets `caller_id` from the parent's `call_chain`, and
        `BuiltinApprovalGate` reads it straight off `Context.caller_id` with no
        substitution — never the ``"@external"`` sentinel ACL evaluation uses
        internally for a context-less caller.
        """
        captured_requests: list[ApprovalRequest] = []

        async def capture_handler(request: ApprovalRequest) -> ApprovalResult:
            captured_requests.append(request)
            return ApprovalResult(status="approved", approved_by="test")

        class CallerModule:
            input_schema = PermissiveInput
            output_schema = PermissiveOutput

            def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                return context.executor.call("test.approval_required", inputs, context)

        registry.register("test.caller", CallerModule())

        handler = CallbackApprovalHandler(capture_handler)
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(handler.request_approval),
        )
        executor.call("test.caller", {"key": "val"})

        assert len(captured_requests) == 1
        req = captured_requests[0]
        assert req.caller_id == "test.caller"
        assert req.action == "test.approval_required"
        assert req.action == req.module_id

    def test_approval_token_is_consumed_without_mutating_the_callers_dict(self, registry: Registry) -> None:
        seen_by_module: list[dict[str, Any]] = []

        class RecordingModule(ApprovalRequiredModule):
            def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                seen_by_module.append(dict(inputs))
                return {"status": "executed"}

        registry.unregister("test.approval_required")
        registry.register("test.approval_required", RecordingModule())

        approval = _ResumableApproval()
        executor = Executor(
            registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), governed_approval_handler=approval
        )
        with pytest.raises(ApprovalPendingError):
            executor.call("test.approval_required", {"data": "value"})
        credential = approval.grant_pending()
        inputs = {"_approval_token": credential, "data": "value"}
        assert executor.call("test.approval_required", inputs)["status"] == "executed"
        assert approval.is_consumed(credential)
        assert seen_by_module == [{"data": "value"}]
        assert inputs == {"_approval_token": credential, "data": "value"}

    def test_from_registry_with_handler(self, registry: Registry) -> None:
        """from_registry() passes approval_handler through."""
        executor = Executor.from_registry(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AlwaysDenyHandler().request_approval),
        )
        with pytest.raises(ApprovalDeniedError):
            executor.call("test.approval_required")

    def test_unknown_status_treated_as_denied(self, registry: Registry) -> None:
        """Unknown status value is treated as denial with a warning."""

        async def unknown_handler(request: ApprovalRequest) -> ApprovalResult:
            return ApprovalResult(status="unknown_value")

        handler = CallbackApprovalHandler(unknown_handler)
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(handler.request_approval),
        )
        with pytest.raises(ApprovalDeniedError):
            executor.call("test.approval_required")

    def test_handler_exception_fails_closed_without_details(self, registry: Registry) -> None:
        """A faulty provider must deny admission without disclosing provider internals."""

        async def broken_handler(request: ApprovalRequest) -> ApprovalResult:
            raise RuntimeError("handler crashed")

        handler = CallbackApprovalHandler(broken_handler)
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(handler.request_approval),
        )
        with pytest.raises(ApprovalDeniedError, match="could not request approval") as caught:
            executor.call("test.approval_required")
        assert "handler crashed" not in repr(caught.value.to_dict())


# ---------------------------------------------------------------------------
# Async call_async() tests
# ---------------------------------------------------------------------------


class TestApprovalGateAsync:
    @pytest.mark.asyncio
    async def test_missing_handler_fails_closed(self, registry: Registry) -> None:
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            policy=ExecutionPolicy(strict=False),
        )
        with pytest.raises(ApprovalDeniedError, match="no ApprovalHandler"):
            await executor.call_async("test.approval_required")

    @pytest.mark.asyncio
    async def test_approved_proceeds(self, registry: Registry) -> None:
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AutoApproveHandler().request_approval),
        )
        result = await executor.call_async("test.approval_required")
        assert result["status"] == "executed"

    @pytest.mark.asyncio
    async def test_denied_raises_error(self, registry: Registry) -> None:
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AlwaysDenyHandler().request_approval),
        )
        with pytest.raises(ApprovalDeniedError):
            await executor.call_async("test.approval_required")

    @pytest.mark.asyncio
    async def test_async_module_approved(self, registry: Registry) -> None:
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AutoApproveHandler().request_approval),
        )
        result = await executor.call_async("test.async_approval")
        assert result["status"] == "async_executed"

    @pytest.mark.asyncio
    async def test_async_module_denied(self, registry: Registry) -> None:
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AlwaysDenyHandler().request_approval),
        )
        with pytest.raises(ApprovalDeniedError):
            await executor.call_async("test.async_approval")

    @pytest.mark.asyncio
    async def test_approval_token_async(self, registry: Registry) -> None:
        approval = _ResumableApproval()
        executor = Executor(
            registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), governed_approval_handler=approval
        )
        with pytest.raises(ApprovalPendingError):
            await executor.call_async("test.approval_required")
        credential = approval.grant_pending()
        assert await executor.call_async("test.approval_required", {"_approval_token": credential}) == {
            "status": "executed"
        }
        assert approval.is_consumed(credential)
        with pytest.raises(ApprovalDeniedError):
            await executor.call_async("test.approval_required", {"_approval_token": credential})

    @pytest.mark.asyncio
    async def test_dict_annotations_async(self, registry: Registry) -> None:
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AlwaysDenyHandler().request_approval),
        )
        with pytest.raises(ApprovalDeniedError):
            await executor.call_async("test.approval_dict")


# ---------------------------------------------------------------------------
# Stream tests
# ---------------------------------------------------------------------------


class TestApprovalGateStream:
    @pytest.mark.asyncio
    async def test_stream_approved(self, registry: Registry) -> None:
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AutoApproveHandler().request_approval),
        )
        chunks = []
        async for chunk in executor.stream("test.approval_required"):
            chunks.append(chunk)
        assert len(chunks) == 1
        assert chunks[0]["status"] == "executed"

    @pytest.mark.asyncio
    async def test_stream_denied(self, registry: Registry) -> None:
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AlwaysDenyHandler().request_approval),
        )
        with pytest.raises(ApprovalDeniedError):
            async for _ in executor.stream("test.approval_required"):
                pass

    @pytest.mark.asyncio
    async def test_stream_skipped_no_approval(self, registry: Registry) -> None:
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            governed_approval_handler=RequestOnlyApproval(AlwaysDenyHandler().request_approval),
        )
        chunks = []
        async for chunk in executor.stream("test.no_approval"):
            chunks.append(chunk)
        assert len(chunks) == 1
        assert chunks[0]["status"] == "executed"


# ---------------------------------------------------------------------------
# Audit event tests
# ---------------------------------------------------------------------------


class TestApprovalAuditEvents:
    @pytest.mark.parametrize(
        ("decision", "error", "execution_state"),
        [
            ("approved", None, "executed"),
            ("rejected", ApprovalDeniedError, "not_executed"),
            ("pending", ApprovalPendingError, "not_executed"),
            ("timeout", ApprovalTimeoutError, "not_executed"),
        ],
    )
    @pytest.mark.asyncio
    async def test_audit_outcome_records_approval_status(self, registry, decision, error, execution_state):
        credential = "private-resume-credential"

        async def request_approval(request: ApprovalRequest) -> ApprovalResult:
            return ApprovalResult(
                decision,
                approval_id=credential if decision == "pending" else None,
                audit_id="public-correlation",
            )

        audit = InMemoryAuditSink()
        events = []
        context = Context.create()
        executor = Executor(
            registry,
            authorizer=AllowAllAuthorizer(),
            audit_sink=audit,
            governed_approval_handler=RequestOnlyApproval(request_approval),
        )
        executor.add_observer(events.append)
        if error is None:
            assert await executor.call_async("test.approval_required", context=context) == {"status": "executed"}
        else:
            with pytest.raises(error) as caught:
                await executor.call_async("test.approval_required", context=context)
            assert credential not in repr(caught.value.to_dict())

        [outcome] = [record for record in audit.records if record.phase == "outcome"]
        assert outcome.approval_status == decision
        assert outcome.execution_state == execution_state
        assert outcome.approval_correlation_id == "public-correlation"
        assert outcome.trace_id == context.trace_id
        assert credential not in repr(audit.records)
        assert credential not in repr(events)

    def test_audit_distinguishes_ungated_calls(self, registry: Registry) -> None:
        audit = InMemoryAuditSink()
        executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=audit)
        assert executor.call("test.no_approval") == {"status": "executed"}
        [outcome] = [record for record in audit.records if record.phase == "outcome"]
        assert outcome.approval_status == "not_required"
        assert outcome.approval_correlation_id is None
