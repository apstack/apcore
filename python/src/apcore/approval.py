"""Approval system: unified three-method ApprovalHandler protocol, data types, and in-memory reference store."""

from __future__ import annotations

import threading
import uuid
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
    "ApprovalBinding",
    "ApprovalVerification",
    "ApprovalConsumeResult",
    "InMemoryApprovalHandler",
    "ApprovalError",
    "ApprovalDeniedError",
    "ApprovalTimeoutError",
    "ApprovalPendingError",
]


@dataclass(frozen=True)
class ApprovalRequest:
    """Carries invocation context to the approval handler."""

    module_id: str
    arguments: dict[str, Any]
    context: Context[Any]
    annotations: ModuleAnnotations
    description: str | None = None
    tags: list[str] = field(default_factory=list)
    caller_id: str | None = None
    action: str = ""
    module_version: str | None = None
    canonical_args_digest: str | None = field(default=None, repr=False)
    authority_key: str | None = field(default=None, repr=False)
    binding: ApprovalBinding | None = field(default=None, repr=False)
    attempt_id: str | None = None
    audit_required: bool = False


@dataclass(frozen=True)
class ApprovalResult:
    """Carries the approval handler's decision."""

    status: Literal["approved", "rejected", "timeout", "pending"]
    approved_by: str | None = None
    reason: str | None = None
    approval_id: str | None = None
    metadata: dict[str, Any] | None = None
    audit_id: str | None = None


@dataclass(frozen=True)
class ApprovalBinding:
    """Complete 0.35 v2 approval binding tuple: 9 core fields + ApprovalScope."""

    registry_namespace: str
    resolved_module_id: str
    module_version: str
    version_slot: str
    registration_generation: int
    caller_id: str | None
    identity_projection: str | None
    canonical_args_digest: str
    digest_encoding_version: str = "apcore-canon-v1"
    scope: Any = None
    binding_format_version: str = "apcore-approval-v2"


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
class ApprovalHandler(Protocol):
    """Unified three-method approval protocol separating Step 7 verify from Step 8 consume."""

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


class InMemoryApprovalHandler:
    """Thread-safe pure-memory reference ApprovalHandler with atomic single-use consumption."""

    def __init__(
        self, *, default_decision: Literal["approved", "rejected", "pending", "timeout"] = "rejected",
    ) -> None:
        self._default_decision = default_decision
        self._lock = threading.Lock()
        self._grants: dict[str, _GrantRecord] = {}
        self._revocation_epochs: dict[str, int] = {}
        self._last_issued_credential: str | None = None

    def bump_revocation_epoch(self, partition_id: str) -> int:
        """Advance the authoritative epoch for a trusted partition in this store."""
        with self._lock:
            epoch = self._revocation_epochs.get(partition_id, 0) + 1
            if epoch > (1 << 53) - 1:
                raise OverflowError("Approval revocation epoch exhausted")
            self._revocation_epochs[partition_id] = epoch
            return epoch

    def _epoch_matches_locked(self, binding: ApprovalBinding) -> bool:
        scope = binding.scope
        return scope is not None and scope.revocation_epoch == self._revocation_epochs.get(scope.partition_id, 0)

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
        if self._default_decision == "timeout":
            return ApprovalResult(status="timeout", reason="Approval timed out", audit_id=corr)
        return ApprovalResult(status="rejected", reason="Rejected by InMemoryApprovalHandler", audit_id=corr)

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
            if rec.binding != binding or not self._epoch_matches_locked(binding):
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
            if rec.expires_at_ms is not None and now_ms >= rec.expires_at_ms:
                return ApprovalVerification(
                    valid=False,
                    status="expired",
                    reason="Approval grant expired",
                    approval_correlation_id=rec.correlation_id,
                    expires_at_ms=rec.expires_at_ms,
                )
            if rec.status != "approved":
                return ApprovalVerification(
                    valid=False,
                    status=rec.status,
                    reason=f"Approval grant status is {rec.status}",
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
            if rec.binding != binding or not self._epoch_matches_locked(binding):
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
            if rec.expires_at_ms is not None and now_ms >= rec.expires_at_ms:
                rec.status = "expired"
                return ApprovalConsumeResult(
                    consumed=False,
                    status="expired",
                    reason="Approval grant expired",
                    approval_correlation_id=rec.correlation_id,
                )
            if rec.status != "approved":
                return ApprovalConsumeResult(
                    consumed=False,
                    status="rejected",
                    reason=f"Approval grant status is {rec.status}",
                    approval_correlation_id=rec.correlation_id,
                )
            rec.status = "consumed"
            return ApprovalConsumeResult(
                consumed=True,
                status="consumed",
                approval_correlation_id=rec.correlation_id,
            )
