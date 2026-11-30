"""Verify host-owned durable input and the fresh Core dispatch boundary."""

import json
from dataclasses import replace
from pathlib import Path
from typing import Any

import pytest

from apcore import (
    ACL,
    ACLRule,
    ApprovalPendingError,
    ApprovalRequest,
    ApprovalResult,
    Context,
    Executor,
    Identity,
    InputRequiredError,
    InputResume,
    ModuleError,
    PolicyEvaluationRequest,
    PolicyVerdict,
    Registry,
    prepare_input_resume,
)

_REQUEST_ID = "a" * 32
_MODULE = "delivery.confirm"
_OWNER = Identity("owner", issuer="issuer.example", roles=("dispatcher",))
_FIXTURE = Path(__file__).resolve().parents[2] / "conformance" / "fixtures" / "durable_input.json"
_CASES = json.loads(_FIXTURE.read_text())["test_cases"]


def _record() -> dict[str, Any]:
    return {
        "request_id": _REQUEST_ID,
        "expires_at_ms": 200,
        "module_id": _MODULE,
        "module_version": "1.0.0",
        "caller_id": None,
        "owner": {"id": _OWNER.id, "type": _OWNER.type, "issuer": _OWNER.issuer},
        "arguments": {"job": {"id": "delivery-1"}},
    }


def _request(resume: InputResume) -> PolicyEvaluationRequest:
    return PolicyEvaluationRequest(_MODULE, "1.0.0", None, _OWNER, resume.arguments, ())


def test_input_required_public_error_contains_only_the_pending_reference() -> None:
    error = InputRequiredError(_REQUEST_ID, 200)
    assert error.code == "INPUT_REQUIRED" and error.message == "Additional input is required"
    assert error.request_id == _REQUEST_ID and error.expires_at_ms == 200
    assert error.to_dict()["details"] == {"request_id": _REQUEST_ID, "expires_at_ms": 200}
    assert error.retryable is False


@pytest.mark.parametrize(("request_id", "expires_at_ms"), [("A" * 32, 1), (_REQUEST_ID, True), (_REQUEST_ID, 0)])
def test_input_required_rejects_malformed_metadata(request_id: str, expires_at_ms: int) -> None:
    with pytest.raises(ModuleError) as error:
        InputRequiredError(request_id, expires_at_ms)
    assert error.value.code == "GENERAL_INVALID_INPUT"


@pytest.mark.parametrize("case", _CASES, ids=[case["id"] for case in _CASES])
def test_shared_durable_input_fixture(case: dict[str, Any]) -> None:
    identity = Identity(**case["identity"]) if case["identity"] is not None else None
    args = (case["record"], case["answer"], identity, case["caller_id"], case["now_ms"])
    if case["expected"] == "ready":
        resume = prepare_input_resume(*args)
        assert resume.arguments == case["arguments"]
        record = case["record"]
        policy = PolicyEvaluationRequest(
            record["module_id"],
            record["module_version"],
            case["caller_id"],
            identity,
            case["arguments"],
            (),
        )
        assert resume.matches(policy, case["now_ms"])
        assert not resume.matches(policy, int(record["expires_at_ms"]))
    else:
        with pytest.raises(ModuleError) as error:
            prepare_input_resume(*args)
        expected_code = "INPUT_RESUME_UNAVAILABLE" if case["expected"] == "unavailable" else "GENERAL_INVALID_INPUT"
        assert error.value.code == expected_code
        assert not error.value.details


def test_preparation_detaches_nested_values_and_binds_exact_validated_arguments() -> None:
    record = _record()
    answer = {"destination": ["north"]}
    resume = prepare_input_resume(record, answer, _OWNER, None, 100)
    record["arguments"]["job"]["id"] = "changed"
    answer["destination"].append("south")
    copy = resume.arguments
    copy["answer"]["destination"].append("secret")
    assert resume.module_id == _MODULE
    assert resume.arguments == {
        "job": {"id": "delivery-1"},
        "input_request_id": _REQUEST_ID,
        "answer": {"destination": ["north"]},
    }
    request = _request(resume)
    assert resume.matches(request, 199)
    assert not resume.matches(request, 200)
    assert not resume.matches(request, True)
    assert not resume.matches(replace(request, module_id="delivery.other"), 100)
    assert not resume.matches(replace(request, module_version="2.0.0"), 100)
    assert not resume.matches(replace(request, caller_id="app.caller"), 100)
    assert not resume.matches(replace(request, identity=Identity("owner", issuer="foreign.example")), 100)
    assert resume.matches(replace(request, identity=replace(_OWNER, roles=("current-role",))), 100)
    override = {**request.arguments, "answer": {"destination": ["elsewhere"]}}
    assert not resume.matches(replace(request, arguments=override), 100)
    assert not resume.matches(replace(request, arguments={**request.arguments, "_approval_token": "token"}), 100)


def test_delegated_identity_is_ineligible_even_with_same_effective_id() -> None:
    parent = Identity("parent", issuer="issuer.example", scopes=("delivery",))
    delegate = replace(_OWNER, scopes=("delivery",), on_behalf_of=parent)
    with pytest.raises(ModuleError) as unavailable:
        prepare_input_resume(_record(), "north", delegate, None, 100)
    assert unavailable.value.code == "INPUT_RESUME_UNAVAILABLE"
    resume = prepare_input_resume(_record(), "north", _OWNER, None, 100)
    assert not resume.matches(replace(_request(resume), identity=delegate), 100)


class _Work:
    description = "Confirm a delivery once the answer is accepted"
    input_schema = {
        "type": "object",
        "properties": {
            "input_request_id": {"type": "string"},
            "job": {"type": "object"},
            "answer": {"type": "string", "enum": ["north", "south"]},
        },
        "required": ["input_request_id", "job", "answer"],
        "additionalProperties": False,
    }
    output_schema = {"type": "object"}

    def __init__(self) -> None:
        self.effects = 0

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        self.effects += 1
        return {"route": inputs["answer"]}


class _Review:
    supports_final_scope = True

    def __init__(self) -> None:
        self.pending: tuple[str | None, str | None] | None = None

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        self.pending = request.module_version, request.canonical_args_digest
        return ApprovalResult("pending", approval_id="private-test-token")

    async def check_approval(self, approval_id: str) -> ApprovalResult:
        pytest.fail("Checking status must not authorize the effect")

    async def check_approval_for_call(self, approval_id: str, request: ApprovalRequest) -> ApprovalResult:
        if approval_id != "private-test-token" or self.pending != (
            request.module_version,
            request.canonical_args_digest,
        ):
            return ApprovalResult("rejected")
        self.pending = None
        return ApprovalResult("approved")


async def test_resume_uses_current_pipeline_validation_acl_policy_and_scoped_approval() -> None:
    now = 100
    prepared = prepare_input_resume(_record(), "north", _OWNER, None, now)

    class Guard:
        async def evaluate(self, request: PolicyEvaluationRequest) -> PolicyVerdict:
            return PolicyVerdict("require_approval" if prepared.matches(request, now) else "deny")

    registry = Registry()
    original, latest = _Work(), _Work()
    await registry.register_async(_MODULE, original, version="1.0.0")
    await registry.register_async(_MODULE, latest, version="2.0.0")
    acl = ACL([ACLRule(["@external"], [_MODULE], "allow", conditions={"roles": ["dispatcher"]})], default_effect="deny")
    with Executor(registry, acl=acl, policy_evaluator=Guard(), approval_handler=_Review()) as executor:
        revoked = replace(_OWNER, roles=())
        for arguments, actor, version, error in (
            (prepared.arguments, revoked, "1.0.0", "ACL_DENIED"),
            (dict(prepared.arguments, answer=True), _OWNER, "1.0.0", "SCHEMA_VALIDATION_ERROR"),
            (dict(prepared.arguments, answer="south"), _OWNER, "1.0.0", "POLICY_DENIED"),
            (prepared.arguments, _OWNER, "2.0.0", "POLICY_DENIED"),
        ):
            with pytest.raises(ModuleError) as denied:
                await executor.call_async(_MODULE, arguments, Context.create(actor), version_hint=version)
            assert denied.value.code == error

        with pytest.raises(ApprovalPendingError) as waiting:
            await executor.call_async(_MODULE, prepared.arguments, Context.create(_OWNER), version_hint="1.0.0")
        assert original.effects == latest.effects == 0
        with pytest.raises(ModuleError) as wrong_token:
            await executor.call_async(
                _MODULE,
                dict(prepared.arguments, _approval_token="unrelated"),
                Context.create(_OWNER),
                version_hint="1.0.0",
            )
        assert wrong_token.value.code == "APPROVAL_DENIED"
        retry = dict(prepared.arguments, _approval_token=waiting.value.approval_id)
        assert "_approval_token" not in prepared.arguments
        assert await executor.call_async(_MODULE, retry, Context.create(_OWNER), version_hint="1.0.0") == {
            "route": "north"
        }

        now = 200
        with pytest.raises(ModuleError) as expired:
            await executor.call_async(_MODULE, prepared.arguments, Context.create(_OWNER), version_hint="1.0.0")
        assert expired.value.code == "POLICY_DENIED"
    assert original.effects == 1 and latest.effects == 0
