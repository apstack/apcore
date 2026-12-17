"""Exercise the policy gate through public execution entry points."""

from __future__ import annotations

from typing import Any

import pytest

from apcore import ApprovalRequest, ApprovalResult, Context, Executor, ModuleAnnotations, InMemoryAuditSink, Registry
from apcore.approval import ApprovalBinding, ApprovalVerification, InMemoryApprovalHandler
from apcore.authorizer import AccessDecision, AuthorizationRequest, CallbackAuthorizer
from apcore.errors import ApprovalPendingError, ModuleError
from conformance.canonical_fixtures import case_ids, load_fixture

FIXTURE = "post_validation_policy.json"


@pytest.mark.asyncio
@pytest.mark.parametrize("case", load_fixture(FIXTURE)["test_cases"], ids=case_ids(FIXTURE))
async def test_post_validation_policy(case: dict[str, Any]) -> None:
    contract = load_fixture(FIXTURE)["driver_contract"]
    module_id, version = contract["module_id"], contract["module_version"]
    starts: list[int] = []
    evaluated: list[int] = []
    approvals: list[int] = []
    resume_checks: list[str] = []
    token = "fixture-policy-approval"

    class Operation:
        description = "Test the final invocation"
        input_schema = contract["input_schema"]
        output_schema = {"type": "object"}
        annotations = ModuleAnnotations(requires_approval=case.get("requires_approval", False))

        async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            assert "_approval_token" not in inputs
            starts.append(inputs["amount"])
            return {"amount": inputs["amount"]}

        async def stream(self, inputs: dict[str, Any], context: Context) -> Any:
            starts.append(inputs["amount"])
            yield {"amount": inputs["amount"]}

    async def authorize(request: AuthorizationRequest) -> AccessDecision:
        assert request.module_version == version
        assert request.module_id == module_id
        if request.phase == "pre_execute":
            assert request.inputs is None
            return AccessDecision("allow")
        assert request.phase == "post_validation"
        assert request.inputs is not None
        assert "_approval_token" not in request.inputs
        assert request.canonical_args_digest is not None
        evaluated.append(request.inputs["amount"])
        if case["verdict"] == "throw":
            raise RuntimeError(contract["business_input"]["secret"])
        request.inputs["amount"] = -1
        return AccessDecision(case["verdict"])

    class Handler(InMemoryApprovalHandler):
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            assert request.module_version == version
            assert request.canonical_args_digest is not None
            assert request.binding is not None
            assert "_approval_token" not in request.arguments
            approvals.append(request.arguments["amount"])
            if case["entry"] == "resume":
                correlation = self.issue_grant(token, request.binding)
                return ApprovalResult("pending", audit_id=correlation)
            return await super().request_approval(request)

        async def verify_approval(self, credential: str, binding: ApprovalBinding, now_ms: int) -> ApprovalVerification:
            resume_checks.append(credential)
            return await super().verify_approval(credential, binding, now_ms)

    def rewrite(module_id: str, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        assert "_approval_token" not in inputs
        return {**inputs, "amount": case["rewrite_amount"]}

    registry = Registry()
    await registry.register_async(module_id, Operation(), version=version)
    handler = Handler(default_decision="approved")
    executor = Executor(
        registry,
        authorizer=CallbackAuthorizer(authorize),
        audit_sink=InMemoryAuditSink(),
        audit_failure_policy="fail_open",
        approval_handler=handler,
        normalizers=[rewrite] if "rewrite_amount" in case else (),
    )
    supplied = {**contract["business_input"], **case.get("inputs", {})}
    result = None
    error = None
    try:
        if case["entry"] == "preflight":
            result = await executor.validate_async(module_id, {**supplied, "_approval_token": token})
        elif case["entry"] == "stream":
            async for _ in executor.stream(module_id, supplied):
                pass
        elif case["entry"] == "resume":
            with pytest.raises(ApprovalPendingError) as pending:
                await executor.call_async(module_id, supplied)
            assert pending.value.approval_id is None
            assert token not in repr(pending.value.to_dict())
            await executor.call_async(module_id, {**supplied, **case.get("retry_inputs", {}), "_approval_token": token})
        else:
            await executor.call_async(module_id, supplied)
    except ModuleError as exc:
        error = exc
    finally:
        executor.close()

    expected = case["expected"]
    # Governed preflight uses the same pure input normalizers as dispatch.
    if case["entry"] == "preflight" and "rewrite_amount" in case:
        expected = {**expected, "evaluated_amount": case["rewrite_amount"]}
    if expected.get("error_code") == "POLICY_DENIED":
        expected = {**expected, "error_code": "ACL_DENIED"}
    assert len(starts) == expected["module_starts"]
    assert (evaluated[-1] if evaluated else None) == expected["evaluated_amount"]
    assert len(approvals) == expected["approval_requests"]
    if starts:
        assert starts == [expected["evaluated_amount"]]
    if "approved_amount" in expected:
        assert approvals == [expected["approved_amount"]]
    if "requires_approval" in expected:
        assert result is not None and result.valid
        assert result.requires_approval is expected["requires_approval"]
    if "resume_checks" in expected:
        assert resume_checks == [token] * expected["resume_checks"]
        assert handler.is_consumed(token) is bool(starts)
    if "error_code" in expected:
        assert error is not None and error.code == expected["error_code"]
        assert contract["business_input"]["secret"] not in str(error.to_dict())
    elif not evaluated:
        assert error is not None
    else:
        assert error is None
