"""Prepare and bind a host-owned durable input request to a fresh Core call."""

from __future__ import annotations

from copy import deepcopy
from dataclasses import dataclass, field
from typing import Any, TypeGuard

from apcore._post_validation_policy import _argument_digest
from apcore.context import Identity, _APPROVAL_TOKEN_KEY
from apcore.errors import (
    ErrorCodes,
    InvalidInputError,
    ModuleError,
    PolicyEvaluationError,
    _valid_input_milliseconds,
    _valid_input_request_id,
)
from apcore.policy import PolicyEvaluationRequest

__all__ = ["InputResume", "prepare_input_resume"]

_RECORD_FIELDS = {"request_id", "expires_at_ms", "module_id", "module_version", "caller_id", "owner", "arguments"}
_OWNER_FIELDS = {"issuer", "type", "id"}
_RESERVED_ARGUMENTS = {"input_request_id", "answer", _APPROVAL_TOKEN_KEY}


def _nonempty_string(value: object) -> TypeGuard[str]:
    return type(value) is str and bool(value)


def _direct_principal(identity: Identity | None) -> tuple[str, str, str] | None:
    if not isinstance(identity, Identity) or identity.on_behalf_of is not None:
        return None
    issuer, kind, principal = identity.issuer, identity.type, identity.id
    if not (_nonempty_string(issuer) and _nonempty_string(kind) and _nonempty_string(principal)):
        return None
    return issuer, kind, principal


def _matches_owner(owner: Any, principal: tuple[str, str, str]) -> bool:
    return (
        type(owner) is dict
        and owner.keys() == _OWNER_FIELDS
        and all(_nonempty_string(value) for value in owner.values())
        and (owner["issuer"], owner["type"], owner["id"]) == principal
    )


def _unavailable() -> ModuleError:
    return ModuleError(ErrorCodes.INPUT_RESUME_UNAVAILABLE, "Input request is unavailable", retryable=False)


@dataclass(frozen=True, slots=True)
class InputResume:
    """A prepared invocation that the host checks again at final policy."""

    module_id: str
    _module_version: str = field(repr=False)
    _caller_id: str | None = field(repr=False)
    _owner: tuple[str, str, str] = field(repr=False)
    _expires_at_ms: int = field(repr=False)
    _arguments: dict[str, Any] = field(repr=False)
    _digest: str = field(repr=False)

    @property
    def arguments(self) -> dict[str, Any]:
        """Return an independent copy of the prepared call arguments."""
        return deepcopy(self._arguments)

    def matches(self, policy_request: PolicyEvaluationRequest, now_ms: int) -> bool:
        """Compare a preflight or final policy snapshot against this invocation."""
        if (
            not isinstance(policy_request, PolicyEvaluationRequest)
            or not _valid_input_milliseconds(now_ms, minimum=0)
            or now_ms >= self._expires_at_ms
            or policy_request.module_id != self.module_id
            or policy_request.module_version != self._module_version
            or policy_request.caller_id != self._caller_id
            or _direct_principal(policy_request.identity) != self._owner
            or type(policy_request.arguments) is not dict
        ):
            return False
        try:
            return _argument_digest(policy_request.arguments) == self._digest
        except PolicyEvaluationError:
            return False


def prepare_input_resume(
    record: dict[str, Any] | None,
    answer: Any,
    identity: Identity | None,
    caller_id: str | None,
    now_ms: int,
) -> InputResume:
    """Bind a closed persisted record and input to the current caller and clock."""
    if not _valid_input_milliseconds(now_ms, minimum=0):
        raise InvalidInputError("Invalid input resume clock")
    try:
        _argument_digest({"answer": answer})
        answer = deepcopy(answer)
    except (PolicyEvaluationError, RecursionError):
        raise InvalidInputError("The submitted answer must be a canonical JSON value") from None

    if type(record) is not dict or record.keys() != _RECORD_FIELDS:
        raise _unavailable()
    request_id, expires_at_ms = record["request_id"], record["expires_at_ms"]
    # JSON numbers such as 2e3 are decoded as floats even when integral.
    if type(expires_at_ms) is float and expires_at_ms.is_integer():
        expires_at_ms = int(expires_at_ms)
    module_id, module_version = record["module_id"], record["module_version"]
    owner, arguments, stored_caller = record["owner"], record["arguments"], record["caller_id"]
    principal = _direct_principal(identity)
    if (
        not _valid_input_request_id(request_id)
        or not _valid_input_milliseconds(expires_at_ms)
        or now_ms >= expires_at_ms
        or not _nonempty_string(module_id)
        or not _nonempty_string(module_version)
        or (caller_id is not None and not _nonempty_string(caller_id))
        or (stored_caller is not None and not _nonempty_string(stored_caller))
        or stored_caller != caller_id
        or principal is None
        or not _matches_owner(owner, principal)
        or type(arguments) is not dict
        or not _RESERVED_ARGUMENTS.isdisjoint(arguments)
    ):
        raise _unavailable()

    expanded = {**arguments, "input_request_id": request_id, "answer": answer}
    try:
        _argument_digest(expanded)
        snapshot = deepcopy(expanded)
        digest = _argument_digest(snapshot)
    except (PolicyEvaluationError, RecursionError):
        raise _unavailable() from None
    return InputResume(module_id, module_version, caller_id, principal, expires_at_ms, snapshot, digest)
