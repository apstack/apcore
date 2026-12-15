"""Public typed declaration tests through the stock client and executor."""

from __future__ import annotations

from dataclasses import asdict
from inspect import iscoroutinefunction, signature
from traceback import format_exception
from typing import Annotated, Any, Literal, assert_type
from uuid import UUID

import pytest
from pydantic import BaseModel, ConfigDict, Field, RootModel, ValidationError, field_validator
from typing_extensions import TypedDict

from apcore import (
    APCore,
    APCoreOptions,
    ApprovalRequest,
    ApprovalResult,
    Context,
    Identity,
    PreflightResult,
    PreviewResult,
)
from apcore.errors import (
    ACLDeniedError,
    ApprovalDeniedError,
    ApprovalPendingError,
    InvalidInputError,
    ModuleError,
    ModuleExecuteError,
    ModuleTimeoutError,
    PolicyEvaluationError,
    SchemaValidationError,
)
from apcore.module import Change
from apcore.audit import InMemoryAuditSink
from apcore.approval import InMemoryApprovalHandler
from apcore.authorizer import AccessDecision, AllowAllAuthorizer, AuthorizationRequest, DenyAllAuthorizer


def _client(
    authorizer: AllowAllAuthorizer | DenyAllAuthorizer | None = None,
    approval_handler: InMemoryApprovalHandler | None = None,
) -> APCore:
    return APCore(options=APCoreOptions(
        authorizer=authorizer or AllowAllAuthorizer(),
        approval_handler=approval_handler,
        audit_sink=InMemoryAuditSink(),
        audit_failure_policy="fail_open" if approval_handler is not None else "fail_closed",
    ))


class Order(BaseModel):
    model_config = ConfigDict(strict=True)
    id: UUID = Field(alias="order_id")


class Receipt(BaseModel):
    order: Order
    quantity: int


class NativePayload(BaseModel):
    value: Annotated[str | UUID, Field(union_mode="left_to_right")]


_PRIVATE_VALIDATOR_TEXT = "private-validator-payload"


class ValidatorProbe(BaseModel):
    value: str

    @field_validator("value")
    @classmethod
    def validate_value(cls, value: str) -> str:
        if value == "unexpected":
            raise RuntimeError(_PRIVATE_VALIDATOR_TEXT)
        if value == "invalid":
            raise ValueError(_PRIVATE_VALIDATOR_TEXT)
        if value == "timeout":
            raise TimeoutError(_PRIVATE_VALIDATOR_TEXT)
        if value == "domain_error":
            raise InvalidInputError("Rejected by the validator")
        if value == "missing_details":
            error = SchemaValidationError()
            error.details.clear()
            raise error
        return value


@pytest.mark.parametrize("direction", ["Input", "Output"])
@pytest.mark.parametrize(
    ("probe", "error_type", "native_type", "message"),
    [
        ("unexpected", ModuleExecuteError, RuntimeError, "validator failed"),
        ("invalid", SchemaValidationError, ValidationError, "validation failed"),
    ],
)
def test_validator_exception_is_local_to_the_typed_module_failure(
    direction: str, probe: str, error_type: type[ModuleError], native_type: type[Exception], message: str
) -> None:
    client = _client()

    @client.module("probe.validate")
    def validate(payload: ValidatorProbe) -> ValidatorProbe:
        """Validate the probe and return a payload for output validation."""
        return ValidatorProbe.model_construct(value=probe)

    value = probe if direction == "Input" else "valid"
    with pytest.raises(error_type) as caught:
        client.call("probe.validate", {"payload": {"value": value}})

    error = caught.value
    wire = error.to_dict()
    assert wire["message"] == f"{direction} {message}"
    assert "cause" not in wire
    assert _PRIVATE_VALIDATOR_TEXT not in repr(wire)
    assert _PRIVATE_VALIDATOR_TEXT not in "".join(format_exception(error))
    cause = error.validator_cause
    assert isinstance(cause, native_type)
    assert _PRIVATE_VALIDATOR_TEXT in str(cause)


@pytest.mark.parametrize(
    ("value", "code", "message"),
    [
        ("unexpected", "MODULE_EXECUTE_ERROR", "Input validator failed"),
        ("timeout", "MODULE_TIMEOUT", "Input validator timed out"),
    ],
)
def test_preflight_hides_unexpected_validator_text(value: str, code: str, message: str) -> None:
    client = _client()

    @client.module("probe.validate")
    def validate(payload: ValidatorProbe) -> dict[str, str]:
        """Validate the probe during preflight."""
        return {"value": payload.value}

    report = client.validate("probe.validate", {"payload": {"value": value}})
    check = next(check for check in report.checks if check.check == "schema")
    assert not check.passed
    assert check.error is not None
    assert check.error["code"] == code
    assert check.error["message"] == message
    assert check.error["user_fixable"] is False
    assert _PRIVATE_VALIDATOR_TEXT not in repr(asdict(report))

    if value == "timeout":
        with pytest.raises(ModuleTimeoutError) as caught:
            client.call("probe.validate", {"payload": {"value": value}})
        wire = caught.value.to_dict()
        assert wire["message"] == message
        assert "cause" not in wire
        assert _PRIVATE_VALIDATOR_TEXT not in repr(wire)
        assert _PRIVATE_VALIDATOR_TEXT not in "".join(format_exception(caught.value))
        timeout_cause = caught.value.validator_cause
        assert isinstance(timeout_cause, TimeoutError)
        assert str(timeout_cause) == _PRIVATE_VALIDATOR_TEXT


def test_explicit_validator_errors_preserve_schema_and_domain_classification() -> None:
    client = _client()

    @client.module("probe.validate")
    def validate(payload: ValidatorProbe) -> dict[str, str]:
        """Validate the probe and return its value."""
        return {"value": payload.value}

    with pytest.raises(InvalidInputError, match="Rejected by the validator"):
        client.call("probe.validate", {"payload": {"value": "domain_error"}})
    with pytest.raises(SchemaValidationError) as malformed:
        client.call("probe.validate", {"payload": {"value": "missing_details"}})
    assert malformed.value.details["errors"] == []


def test_bound_module_preserves_native_results_and_callable_metadata() -> None:
    client = _client()

    def save(order: Order, /, quantity: int = 1, *, multiplier: int = 2) -> Receipt:
        """Save an order."""
        assert isinstance(order, Order)
        return Receipt(order=order, quantity=quantity * multiplier)

    bound = client.module("orders.save")(save)
    order = Order(order_id=UUID("23416db0-3d95-44b0-8072-578bed43391a"))
    expected = Receipt(order=order, quantity=3)

    assert assert_type(bound.invoke(order, multiplier=3), Receipt) == expected
    assert assert_type(bound.raw(order, multiplier=3), Receipt) == expected
    assert bound(order, multiplier=3) == expected
    assert bound.__name__ == save.__name__
    assert bound.__doc__ == save.__doc__
    assert signature(bound) == signature(save)
    assert bound.apcore_module is client.registry.get("orders.save")
    assert client.call("orders.save", {"order": {"order_id": str(order.id)}, "multiplier": 3}) == {
        "order": {"order_id": str(order.id)},
        "quantity": 3,
    }

    with pytest.raises(TypeError):
        bound.invoke(order=order)  # type: ignore[call-arg]
    with pytest.raises(SchemaValidationError):
        bound.invoke(order, quantity="2")  # type: ignore[arg-type]


class Coordinates(TypedDict):
    x: int
    y: int


async def test_bound_module_typed_dict_has_direct_validated_wire_shape() -> None:
    client = _client()

    @client.module("shape.coordinates")
    async def coordinates() -> Coordinates:
        return {"x": 2, "y": 3}

    assert await coordinates.invoke_async() == {"x": 2, "y": 3}
    assert await client.call_async("shape.coordinates", {}) == {"x": 2, "y": 3}
    schema = coordinates.apcore_module.output_schema.model_json_schema()
    assert schema["type"] == "object"
    assert schema["required"] == ["x", "y"]


def test_bound_module_root_models_preserve_native_and_wire_shapes() -> None:
    client = _client()

    @client.module("shape.list")
    def list_root() -> RootModel[list[int]]:
        return RootModel[list[int]]([2, 3])

    @client.module("shape.mapping")
    def object_root() -> RootModel[dict[str, int]]:
        return RootModel[dict[str, int]]({"count": 2})

    assert list_root.invoke().root == [2, 3]
    assert client.call("shape.list", {}) == {"result": [2, 3]}
    assert object_root.invoke().root == {"count": 2}
    assert client.call("shape.mapping", {}) == {"count": 2}


def test_bound_module_keeps_the_raw_native_union_branch() -> None:
    client = _client()

    @client.module("payload.classify")
    def classify(payload: NativePayload) -> str:
        return type(payload.value).__name__

    value = UUID("23416db0-3d95-44b0-8072-578bed43391a")
    payload = NativePayload(value=value)
    assert classify.raw(payload) == "UUID"
    assert classify.invoke(NativePayload(value=str(value))) == "str"


def test_final_policy_rejects_a_native_union_branch_with_a_colliding_json_projection() -> None:
    calls: list[dict[str, Any]] = []

    class RecordingAuthorizer(AllowAllAuthorizer):
        async def authorize(self, request: AuthorizationRequest) -> AccessDecision:
            if request.phase == "post_validation":
                assert request.inputs is not None
                calls.append(request.inputs)
            return AccessDecision("allow")

    client = _client(RecordingAuthorizer())

    @client.module("payload.classify")
    def classify(payload: NativePayload) -> str:
        return type(payload.value).__name__

    value = UUID("23416db0-3d95-44b0-8072-578bed43391a")
    assert classify.invoke(NativePayload(value=str(value))) == "str"
    calls.clear()
    payload = NativePayload(value=value)
    preflight = classify.validate(payload)
    assert [error["code"] for error in preflight.errors] == ["POLICY_EVALUATION_ERROR"]
    with pytest.raises(PolicyEvaluationError):
        client.call("payload.classify", {"payload": payload})
    with pytest.raises(PolicyEvaluationError):
        classify.invoke(payload)
    assert calls == []


def test_bound_module_routes_acl_approval_and_preview_through_executor() -> None:
    class SystemAuthorizer(AllowAllAuthorizer):
        async def authorize(self, request: AuthorizationRequest) -> AccessDecision:
            identity = request.context.identity
            return AccessDecision("allow" if identity is not None and identity.type == "system" else "deny")

    class SwitchableApproval(InMemoryApprovalHandler):
        approved = False

        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            return ApprovalResult("approved" if self.approved else "rejected")

    handler = SwitchableApproval()
    client = _client(SystemAuthorizer(), handler)
    executions: list[int] = []
    previews: list[int] = []

    def preview(inputs: dict[str, Any], context: Context[Any]) -> PreviewResult:
        assert context.identity is not None and context.identity.type == "system"
        previews.append(inputs["quantity"])
        return PreviewResult(changes=[Change(action="update", target="inventory", summary="Update the quantity")])

    @client.module("inventory.update", destructive=True, requires_approval=True, preview=preview)
    def update(quantity: int) -> int:
        executions.append(quantity)
        return quantity

    assert not update.validate(3).valid
    assert update.preview(3).changes == []
    with pytest.raises(ACLDeniedError):
        update.invoke(3)
    assert previews == executions == []

    context: Context[Any] = Context.create(identity=Identity(id="stock-system", type="system"))
    authorized = update.with_context(context)
    validation = assert_type(authorized.validate(quantity=3), PreflightResult)
    assert validation.valid and validation.requires_approval
    assert [change.summary for change in authorized.preview(3).changes] == ["Update the quantity"]
    assert previews == [3, 3]
    with pytest.raises(ApprovalDeniedError):
        authorized.invoke(3)
    assert executions == []

    handler.approved = True
    assert authorized.invoke(3) == 3
    assert update.raw(4) == 4
    assert executions == [3, 4]


async def test_async_bound_method_preserves_raw_awaitability_and_governed_result() -> None:
    client = _client()

    class Greeter:
        prefix = "hello"

        async def greet(self, name: str, **labels: str) -> str:
            return f"{self.prefix}, {labels['title']} {name}"

    greet = client.module("greet.person")(Greeter().greet)

    assert iscoroutinefunction(greet)
    assert await greet("Ada", title="Dr") == "hello, Dr Ada"
    assert await greet.raw("Ada", title="Dr") == "hello, Dr Ada"
    assert assert_type(await greet.invoke_async("Ada", title="Dr"), str) == "hello, Dr Ada"
    assert (await greet.validate_async("Ada", title="Dr")).valid
    assert (await greet.preview_async("Ada", title="Dr")).changes == []


def test_multiple_bindings_of_same_function_keep_independent_clients() -> None:
    first = _client(DenyAllAuthorizer())
    second = _client()

    def get() -> int:
        return 1

    blocked = first.module("test.get")(get)
    allowed = second.module("test.get")(get)

    with pytest.raises(ACLDeniedError):
        blocked.invoke()
    assert allowed.invoke() == 1
    assert blocked() == 1


def test_bound_module_injects_typed_context_outside_the_input_schema() -> None:
    client = _client()

    @client.module("test.identify")
    def identify(context: Context[Any], /, fallback: str = "anonymous") -> str:
        return context.identity.id if context.identity is not None else fallback

    context: Context[Any] = Context.create(identity=Identity(id="operator"))
    assert identify.invoke(context) == "operator"
    assert identify.invoke(fallback="guest") == "guest"  # type: ignore[call-arg]
    assert identify.with_context(context).invoke() == "operator"  # type: ignore[call-arg]
    assert identify.raw(context) == "operator"
    assert client.call("test.identify", {}) == {"result": "anonymous"}


@pytest.mark.asyncio
async def test_bound_module_reuses_the_final_policy_and_approval_snapshot() -> None:
    order = Order(order_id=UUID("23416db0-3d95-44b0-8072-578bed43391a"))
    expected = {"order": {"order_id": str(order.id)}, "quantity": 3}
    decisions: list[str] = []
    invocations: list[Receipt] = []

    class SnapshotAuthorizer(AllowAllAuthorizer):
        async def authorize(self, request: AuthorizationRequest) -> AccessDecision:
            if request.phase == "pre_execute":
                return AccessDecision("allow_conditional")
            decision: Literal["require_approval", "deny"] = (
                "require_approval" if request.inputs == expected else "deny"
            )
            decisions.append(decision)
            return AccessDecision(decision)

    class Handler(InMemoryApprovalHandler):
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            assert request.arguments == expected
            assert request.binding is not None
            assert request.canonical_args_digest == request.binding.canonical_args_digest
            correlation_id = self.issue_grant("resume-test", request.binding)
            return ApprovalResult("pending", audit_id=correlation_id)

    handler = Handler()
    client = _client(SnapshotAuthorizer(), handler)

    @client.module("orders.process", destructive=True)
    def process(order: Order, quantity: int) -> Receipt:
        result = Receipt(order=order, quantity=quantity)
        invocations.append(result)
        return result

    assert (await process.validate_async(order, 3)).requires_approval
    with pytest.raises(ACLDeniedError):
        await process.invoke_async(order, 4)
    with pytest.raises(ApprovalPendingError) as pending:
        await process.invoke_async(order, 3)
    assert invocations == []
    assert pending.value.approval_id is None
    receipt = await process.with_approval_token("resume-test").invoke_async(order, 3)
    assert handler.is_consumed("resume-test")
    assert invocations == [receipt] == [Receipt(order=order, quantity=3)]
    assert decisions == ["require_approval", "deny", "require_approval", "require_approval"]
