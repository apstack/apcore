"""Approval system: protocol, data types, built-in handlers, and errors."""

from __future__ import annotations

import inspect
import threading
import uuid
from collections.abc import Callable, Coroutine
from dataclasses import dataclass, field
from typing import Any, Literal, Protocol, runtime_checkable

from apcore.context import Context
from apcore.errors import (
    ApprovalDeniedError as ApprovalDeniedError,
    ApprovalError as ApprovalError,
    ApprovalPendingError as ApprovalPendingError,
    ApprovalTimeoutError as ApprovalTimeoutError,
)
from apcore.module import ModuleAnnotations

__all__ = [
    "ApprovalRequest",
    "ApprovalResult",
    "ApprovalHandler",
    "ScopedApprovalHandler",
    "ApprovalBinding",
    "ApprovalVerification",
    "ApprovalConsumeResult",
    "GovernedApprovalHandler",
    "InMemoryGovernedApprovalHandler",
    "AlwaysDenyHandler",
    "AutoApproveHandler",
    "CallbackApprovalHandler",
    "ApprovalError",
    "ApprovalDeniedError",
    "ApprovalTimeoutError",
    "ApprovalPendingError",
]


@dataclass(frozen=True)
class ApprovalRequest:
    """Carries invocation context to the approval handler.

    Attributes:
        module_id: Canonical module ID being invoked.
        arguments: Detached call arguments at the approval gate. When
            ``canonical_args_digest`` is present, these are the validated
            arguments covered by the final approval.
        context: Full execution context (trace_id, identity, call_chain).
        annotations: Module's annotation set (requires_approval is guaranteed true).
        description: Module's human-readable description.
        tags: Module's tags.
        caller_id: The invoking module's ID, from ``context.caller_id`` — ``None``
            on a top-level call (spec decision D-03, PROTOCOL_SPEC §7.3.1). Lets a
            handler (Slack approver, audit log) read who is asking without
            traversing ``context``. Defaults to ``None`` only so this field can
            follow ``tags`` in argument order; ``BuiltinApprovalGate`` always
            supplies it explicitly.
        action: The module ID being invoked — equal to ``module_id``, exposed
            under its own name so a handler can read "what is being done"
            without cross-referencing ``module_id`` (spec decision D-03).
            Defaults to ``""`` for the same field-ordering reason as
            ``caller_id``; ``BuiltinApprovalGate`` always supplies it explicitly.
        module_version: Selected module version for a final approval.
        canonical_args_digest: SHA-256 binding for a final approval's arguments.
        authority_key: Native binding for the current scoped identity.
    """

    module_id: str
    arguments: dict[str, Any]
    context: Context
    annotations: ModuleAnnotations
    description: str | None = None
    tags: list[str] = field(default_factory=list)
    caller_id: str | None = None
    action: str = ""
    module_version: str | None = None
    canonical_args_digest: str | None = field(default=None, repr=False)
    authority_key: str | None = field(default=None, repr=False)
    binding: ApprovalBinding | None = field(default=None, repr=False)


@dataclass(frozen=True)
class ApprovalResult:
    """Carries the approval handler's decision.

    Attributes:
        status: One of: "approved", "rejected", "timeout", "pending".
        approved_by: Identifier of the approver (human, agent, policy).
        reason: Human-readable explanation for the decision.
        approval_id: Phase B token for async resume.
        metadata: Additional metadata from the approval process.
        audit_id: Optional non-secret correlation ID for approval telemetry.
    """

    status: Literal["approved", "rejected", "timeout", "pending"]
    approved_by: str | None = None
    reason: str | None = None
    approval_id: str | None = None
    metadata: dict[str, Any] | None = None
    audit_id: str | None = None


@runtime_checkable
class ApprovalHandler(Protocol):
    """Protocol for pluggable approval handlers.

    Implementations receive an ApprovalRequest and return an ApprovalResult.
    Both methods are asynchronous.
    """

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        """Request approval for a module invocation."""
        ...

    async def check_approval(self, approval_id: str) -> ApprovalResult:
        """Query the status of a pending approval.

        Default implementations SHOULD return rejected.
        """
        ...


@runtime_checkable
class ScopedApprovalHandler(ApprovalHandler, Protocol):
    """An approval handler that supports resuming a specific invocation.

    Set ``supports_final_scope = True`` when issuance and resumption verify
    the version and canonical argument digest as well as the existing scope.
    Set ``supports_authority_scope = True`` when issuance and resumption
    also bind the authority key before consuming the approval.
    """

    async def check_approval_for_call(self, approval_id: str, request: ApprovalRequest) -> ApprovalResult:
        """Validate the current call's identity, target and arguments, then consume the approval."""
        ...


class AlwaysDenyHandler:
    """Built-in handler that always rejects. Safe default for enforcement."""

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        """Always reject the request."""
        return ApprovalResult(status="rejected", reason="Always denied")

    async def check_approval(self, approval_id: str) -> ApprovalResult:
        """Always reject Phase B checks."""
        return ApprovalResult(status="rejected", reason="Always denied")


class AutoApproveHandler:
    """Built-in handler that always approves. For testing and development."""

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        """Always approve the request."""
        return ApprovalResult(status="approved", approved_by="auto")

    async def check_approval(self, approval_id: str) -> ApprovalResult:
        """Always approve Phase B checks."""
        return ApprovalResult(status="approved", approved_by="auto")


class CallbackApprovalHandler:
    """Built-in handler that delegates to a user-provided **async** callback.

    The callback must be asynchronous — the same contract apcore-typescript's
    ``CallbackApprovalHandler`` declares. An approval decision is an I/O-bound
    round-trip (a Slack message, a ticket, a human), and the
    :class:`ApprovalHandler` protocol this wraps is async in both directions;
    a synchronous convenience form would be weaker than the contract it stands
    in for (apcore#104).

    Args:
        callback: Async function that receives an ApprovalRequest and returns
            an ApprovalResult. A plain (non-async) function raises
            :class:`TypeError` from :meth:`request_approval` — see below.

    Example::

        async def ask_slack(request: ApprovalRequest) -> ApprovalResult:
            ok = await slack.ask(request.module_id, request.arguments)
            return ApprovalResult(status="approved" if ok else "rejected")

        handler = CallbackApprovalHandler(ask_slack)

    To reuse an existing synchronous decision function, wrap it::

        handler = CallbackApprovalHandler(lambda req: asyncio.to_thread(decide, req))
    """

    def __init__(
        self,
        callback: Callable[[ApprovalRequest], Coroutine[Any, Any, ApprovalResult]],
    ) -> None:
        self._callback = callback

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        """Delegate to the user-provided callback.

        Raises:
            TypeError: When the callback is not asynchronous. Awaiting its
                return value would otherwise fail with the opaque
                ``object ApprovalResult can't be used in 'await' expression``
                (apcore#104), which names neither the callback nor the fix.
        """
        result = self._callback(request)
        if not inspect.isawaitable(result):
            name = getattr(self._callback, "__qualname__", None) or repr(self._callback)
            raise TypeError(
                f"CallbackApprovalHandler requires an async callback, but {name} returned "
                f"{type(result).__name__!r}, which is not awaitable. Declare the callback with "
                "'async def', or wrap a synchronous one — "
                "CallbackApprovalHandler(lambda req: asyncio.to_thread(decide, req)). "
                "For a fixed verdict use AutoApproveHandler or AlwaysDenyHandler instead."
            )
        return await result

    async def check_approval(self, approval_id: str) -> ApprovalResult:
        """Default Phase B check: return rejected."""
        return ApprovalResult(status="rejected", reason="Phase B not supported by callback handler")


@dataclass(frozen=True)
class ApprovalBinding:
    """Complete 9-field approval binding tuple (0.35 Core Contracts §2.5.B)."""

    registry_namespace: str
    resolved_module_id: str
    module_version: str
    version_slot: str
    registration_generation: int
    caller_id: str | None
    identity_projection: str | None
    canonical_args_digest: str
    digest_encoding_version: str = "apcore-canon-v1"


@dataclass(frozen=True)
class ApprovalVerification:
    """Result of Step 7 strictly read-only credential verification."""

    valid: bool
    status: Literal["approved", "pending", "rejected", "expired", "consumed", "mismatch"]
    reason: str | None = None
    approval_correlation_id: str | None = None
    expires_at_ms: int | None = None


@dataclass(frozen=True)
class ApprovalConsumeResult:
    """Result of Step 8 atomic single-use credential consumption."""

    consumed: bool
    status: Literal["consumed", "rejected", "expired", "already_consumed", "mismatch"]
    reason: str | None = None
    approval_correlation_id: str | None = None


@runtime_checkable
class GovernedApprovalHandler(Protocol):
    """Governed two-phase approval handler separating Step 7 verify from Step 8 consume."""

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        """Request approval for a module invocation."""
        ...

    async def verify_approval(
        self,
        credential: str,
        binding: ApprovalBinding,
        now_ms: int,
    ) -> ApprovalVerification:
        """Step 7 read-only check: MUST NOT consume the grant."""
        ...

    async def consume_approval(
        self,
        credential: str,
        binding: ApprovalBinding,
        now_ms: int,
    ) -> ApprovalConsumeResult:
        """Step 8 atomic single-use compare-and-consume."""
        ...


@dataclass
class _GrantRecord:
    credential: str
    binding: ApprovalBinding
    correlation_id: str
    status: Literal["pending", "approved", "rejected", "expired", "consumed"]
    expires_at_ms: int | None


class InMemoryGovernedApprovalHandler:
    """Thread-safe pure-memory reference GovernedApprovalHandler with atomic single-use consumption."""

    def __init__(self, *, default_decision: Literal["approved", "rejected", "pending"] = "approved") -> None:
        self._default_decision = default_decision
        self._lock = threading.Lock()
        self._grants: dict[str, _GrantRecord] = {}
        self._last_issued_credential: str | None = None

    @property
    def last_issued_credential(self) -> str | None:
        """Return the most recently issued pending resume credential (out-of-band channel)."""
        with self._lock:
            return self._last_issued_credential

    def issue_grant(
        self,
        credential: str,
        binding: ApprovalBinding,
        *,
        status: Literal["pending", "approved", "rejected"] = "approved",
        expires_at_ms: int | None = None,
        correlation_id: str | None = None,
    ) -> str:
        """Issue or seed an approval grant bound to *binding* and return its correlation ID."""
        corr = correlation_id or f"corr-{uuid.uuid4().hex[:12]}"
        with self._lock:
            self._grants[credential] = _GrantRecord(
                credential=credential,
                binding=binding,
                correlation_id=corr,
                status=status,
                expires_at_ms=expires_at_ms,
            )
            self._last_issued_credential = credential
        return corr

    def is_consumed(self, credential: str) -> bool:
        with self._lock:
            rec = self._grants.get(credential)
            return rec is not None and rec.status == "consumed"

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        corr = f"corr-{uuid.uuid4().hex[:12]}"
        if self._default_decision == "approved":
            return ApprovalResult(status="approved", approved_by="in_memory", audit_id=corr)
        if self._default_decision == "pending":
            cred = f"cred-{uuid.uuid4().hex}"
            if request.binding is not None:
                self.issue_grant(cred, request.binding, status="pending", correlation_id=corr)
            else:
                with self._lock:
                    self._last_issued_credential = cred
            # Never place the redeemable bearer credential into public approval_id or audit_id.
            return ApprovalResult(status="pending", approval_id=None, audit_id=corr)
        return ApprovalResult(status="rejected", reason="Rejected by InMemoryGovernedApprovalHandler", audit_id=corr)

    async def verify_approval(
        self,
        credential: str,
        binding: ApprovalBinding,
        now_ms: int,
    ) -> ApprovalVerification:
        with self._lock:
            rec = self._grants.get(credential)
            if rec is None:
                return ApprovalVerification(valid=False, status="rejected", reason="Unknown credential")
            if rec.binding != binding:
                return ApprovalVerification(
                    valid=False,
                    status="mismatch",
                    reason="Approval binding mismatch",
                    approval_correlation_id=rec.correlation_id,
                )
            if rec.status == "consumed":
                return ApprovalVerification(
                    valid=False,
                    status="consumed",
                    reason="Approval grant already consumed",
                    approval_correlation_id=rec.correlation_id,
                )
            if rec.status == "rejected":
                return ApprovalVerification(
                    valid=False,
                    status="rejected",
                    reason="Approval grant rejected",
                    approval_correlation_id=rec.correlation_id,
                )
            if rec.status == "pending":
                return ApprovalVerification(
                    valid=False,
                    status="pending",
                    reason="Approval still pending",
                    approval_correlation_id=rec.correlation_id,
                )
            if rec.expires_at_ms is not None and now_ms >= rec.expires_at_ms:
                rec.status = "expired"
                return ApprovalVerification(
                    valid=False,
                    status="expired",
                    reason="Approval grant expired",
                    approval_correlation_id=rec.correlation_id,
                    expires_at_ms=rec.expires_at_ms,
                )
            return ApprovalVerification(
                valid=True,
                status="approved",
                approval_correlation_id=rec.correlation_id,
                expires_at_ms=rec.expires_at_ms,
            )

    async def consume_approval(
        self,
        credential: str,
        binding: ApprovalBinding,
        now_ms: int,
    ) -> ApprovalConsumeResult:
        with self._lock:
            rec = self._grants.get(credential)
            if rec is None:
                return ApprovalConsumeResult(consumed=False, status="rejected", reason="Unknown credential")
            if rec.binding != binding:
                return ApprovalConsumeResult(
                    consumed=False,
                    status="mismatch",
                    reason="Approval binding mismatch",
                    approval_correlation_id=rec.correlation_id,
                )
            if rec.status == "consumed":
                return ApprovalConsumeResult(
                    consumed=False,
                    status="already_consumed",
                    reason="Approval grant already consumed",
                    approval_correlation_id=rec.correlation_id,
                )
            if rec.status != "approved":
                return ApprovalConsumeResult(
                    consumed=False,
                    status="rejected",
                    reason=f"Grant not approved (status={rec.status})",
                    approval_correlation_id=rec.correlation_id,
                )
            if rec.expires_at_ms is not None and now_ms >= rec.expires_at_ms:
                rec.status = "expired"
                return ApprovalConsumeResult(
                    consumed=False,
                    status="expired",
                    reason="Approval grant expired before atomic commit",
                    approval_correlation_id=rec.correlation_id,
                )
            rec.status = "consumed"
            return ApprovalConsumeResult(
                consumed=True,
                status="consumed",
                approval_correlation_id=rec.correlation_id,
            )
