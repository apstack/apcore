"""ApprovalScope (v2 binding) and ApprovalAuditCoordinator (pending audit gate) for APCore 0.35."""

from __future__ import annotations

import copy
import threading
import uuid
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, Literal, Mapping, Protocol, Sequence, runtime_checkable

from apcore.approval import (
    ApprovalBinding,
    ApprovalConsumeResult,
    ApprovalRequest,
    ApprovalResult,
    ApprovalVerification,
)

__all__ = [
    "APPROVAL_BINDING_FORMAT_V2",
    "ApprovalDecisionState",
    "ApprovalAuditGateState",
    "ApprovalConsumptionState",
    "AuthorityScope",
    "ApprovalScope",
    "ScopedApprovalBinding",
    "AuditGateConfirmResult",
    "ApprovalAuditCoordinator",
    "ScopedApprovalStore",
    "canonicalize_authority_scope",
    "approval_scopes_equal",
    "scoped_bindings_equal",
]

APPROVAL_BINDING_FORMAT_V2 = "apcore-approval-v2"

ApprovalDecisionState = Literal["pending", "approved", "rejected", "expired"]
ApprovalAuditGateState = Literal["not_required", "pending", "confirmed", "failed"]
ApprovalConsumptionState = Literal["unused", "consumed"]


def _deep_freeze(value: Any) -> Any:
    if isinstance(value, Mapping):
        return tuple(sorted((str(k), _deep_freeze(v)) for k, v in value.items()))
    if isinstance(value, (list, tuple)):
        return tuple(_deep_freeze(v) for v in value)
    if isinstance(value, (set, frozenset)):
        return tuple(sorted(_deep_freeze(v) for v in value))
    return copy.deepcopy(value)


@dataclass(frozen=True)
class AuthorityScope:
    """Canonical, deeply frozen effective authority and delegation scope.

    Sets (`roles`, `permissions`, `scopes`) are deduplicated and canonically sorted;
    `delegation_chain` strictly preserves delegation order.
    """

    permissions: tuple[str, ...] = ()
    roles: tuple[str, ...] = ()
    scopes: tuple[str, ...] = ()
    delegation_chain: tuple[str, ...] = ()
    constraints: tuple[tuple[str, Any], ...] = ()


def canonicalize_authority_scope(
    *,
    permissions: Sequence[str] = (),
    roles: Sequence[str] = (),
    scopes: Sequence[str] = (),
    delegation_chain: Sequence[str] = (),
    constraints: Mapping[str, Any] | None = None,
) -> AuthorityScope:
    return AuthorityScope(
        permissions=tuple(sorted(set(permissions))),
        roles=tuple(sorted(set(roles))),
        scopes=tuple(sorted(set(scopes))),
        delegation_chain=tuple(delegation_chain),
        constraints=_deep_freeze(constraints or {}),
    )


@dataclass(frozen=True)
class ApprovalScope:
    """Mandatory five-field trusted scope added to 0.35 approval bindings (integration.md §2)."""

    entry_id: str
    partition_id: str
    authority_scope: AuthorityScope
    approval_requirement_digest: str
    revocation_epoch: int = 0

    def __post_init__(self) -> None:
        if not self.entry_id:
            raise ValueError("ApprovalScope.entry_id must be non-empty")
        if not self.partition_id:
            raise ValueError("ApprovalScope.partition_id must be non-empty")
        if not self.approval_requirement_digest:
            raise ValueError("ApprovalScope.approval_requirement_digest must be non-empty")
        if type(self.revocation_epoch) is not int or not 0 <= self.revocation_epoch <= (1 << 53) - 1:
            raise ValueError("ApprovalScope.revocation_epoch must be a non-negative safe integer")


@dataclass(frozen=True)
class ScopedApprovalBinding:
    """Complete 0.35 v2 approval binding: original 9 fields + required ApprovalScope."""

    core: ApprovalBinding
    scope: ApprovalScope
    binding_format_version: str = APPROVAL_BINDING_FORMAT_V2


def approval_scopes_equal(a: ApprovalScope, b: ApprovalScope) -> bool:
    return (
        a.entry_id == b.entry_id
        and a.partition_id == b.partition_id
        and a.authority_scope == b.authority_scope
        and a.approval_requirement_digest == b.approval_requirement_digest
        and a.revocation_epoch == b.revocation_epoch
    )


def scoped_bindings_equal(a: ScopedApprovalBinding | None, b: ScopedApprovalBinding | None) -> bool:
    if a is None or b is None:
        return False
    if a.binding_format_version != APPROVAL_BINDING_FORMAT_V2 or b.binding_format_version != APPROVAL_BINDING_FORMAT_V2:
        return False
    return a.core == b.core and approval_scopes_equal(a.scope, b.scope)


@dataclass(frozen=True)
class AuditGateConfirmResult:
    confirmed: bool
    gate_state: ApprovalAuditGateState
    reason: str | None = None


@runtime_checkable
class ApprovalAuditCoordinator(Protocol):
    """Trusted Step 11 coordinator that idempotently opens a pending approval's audit gate."""

    async def confirm_approval_audit(
        self,
        correlation_id: str,
        attempt_id: str,
        audit_id: str,
        receipt: str | None,
    ) -> AuditGateConfirmResult: ...


@dataclass
class _ScopedGrantRecord:
    credential: str
    correlation_id: str
    attempt_id: str
    operation_key: str | None
    binding: ScopedApprovalBinding | None
    decision: ApprovalDecisionState
    audit_gate: ApprovalAuditGateState
    consumption: ApprovalConsumptionState
    expires_at_ms: int | None
    confirmed_audit_id: str | None = None
    confirmed_receipt: str | None = None


class ScopedApprovalStore:
    """Reference atomic pure-memory approval store implementing both 3-method approval
    and ApprovalAuditCoordinator with independent decision / audit_gate / consumption states.
    """

    def __init__(self, *, authoritative_now_ms: Callable[[], int] | None = None) -> None:
        self._lock = threading.Lock()
        self._by_credential: dict[str, _ScopedGrantRecord] = {}
        self._by_correlation: dict[str, _ScopedGrantRecord] = {}
        self._by_op_key: dict[str, _ScopedGrantRecord] = {}
        self._revocation_epochs: dict[str, int] = {}
        self._authoritative_now_ms = authoritative_now_ms
        self._last_issued_credential: str | None = None

    @property
    def last_issued_credential(self) -> str | None:
        """Return the most recently issued pending resume credential (out-of-band channel)."""
        with self._lock:
            return self._last_issued_credential

    def _store_now_ms(self, fallback_ms: int) -> int:
        if callable(self._authoritative_now_ms):
            return int(self._authoritative_now_ms())
        return fallback_ms

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        """Three-method ApprovalHandler entry point: create a non-redeemable pending grant."""
        scoped = _scoped_binding_from_core(request.binding)
        cred, corr = self.create_pending_grant(
            binding=scoped,
            attempt_id=request.attempt_id or "",
            required_audit=request.audit_required,
        )
        with self._lock:
            self._last_issued_credential = cred
        return ApprovalResult(status="pending", approval_id=None, audit_id=corr)

    async def verify_approval(
        self,
        credential: str,
        binding: ApprovalBinding | ScopedApprovalBinding,
        now_ms: int,
    ) -> ApprovalVerification:
        """Step 7 read-only verification adapted from ApprovalBinding.scope."""
        scoped = _scoped_binding_from_core(binding)
        if scoped is None:
            return ApprovalVerification(
                valid=False,
                status="mismatch",
                reason="Legacy approval binding without ApprovalScope is rejected",
            )
        return await self.verify_scoped(credential, scoped, now_ms)

    async def consume_approval(
        self,
        credential: str,
        binding: ApprovalBinding | ScopedApprovalBinding,
        now_ms: int,
    ) -> ApprovalConsumeResult:
        """Step 8 atomic single-use consumption adapted from ApprovalBinding.scope."""
        scoped = _scoped_binding_from_core(binding)
        if scoped is None:
            return ApprovalConsumeResult(
                consumed=False,
                status="mismatch",
                reason="Legacy approval binding without ApprovalScope is rejected",
            )
        return await self.consume_scoped(credential, scoped, now_ms)

    def current_revocation_epoch(self, revocation_scope: str) -> int:
        with self._lock:
            return self._revocation_epochs.get(revocation_scope, 0)

    def bump_revocation_epoch(self, revocation_scope: str) -> int:
        with self._lock:
            nxt = self._revocation_epochs.get(revocation_scope, 0) + 1
            if nxt > (1 << 53) - 1:
                raise OverflowError("Approval revocation epoch exhausted")
            self._revocation_epochs[revocation_scope] = nxt
            return nxt

    def create_pending_grant(
        self,
        *,
        binding: ScopedApprovalBinding | None,
        attempt_id: str,
        required_audit: bool,
        expires_at_ms: int | None = None,
        operation_key: str | None = None,
        credential: str | None = None,
        correlation_id: str | None = None,
    ) -> tuple[str, str]:
        """Create (or idempotently return by operation_key) a pending grant.

        Under `required_audit=True`, `audit_gate` starts as `"pending"` (non-redeemable
        even if a human approves immediately before Step 11 audit ACK confirmation).
        """
        with self._lock:
            if operation_key is not None and operation_key in self._by_op_key:
                existing = self._by_op_key[operation_key]
                return existing.credential, existing.correlation_id
            cred = credential or f"cred-{uuid.uuid4().hex}"
            corr = correlation_id or f"corr-{uuid.uuid4().hex[:12]}"
            rec = _ScopedGrantRecord(
                credential=cred,
                correlation_id=corr,
                attempt_id=attempt_id,
                operation_key=operation_key,
                binding=binding,
                decision="pending",
                audit_gate="pending" if required_audit else "not_required",
                consumption="unused",
                expires_at_ms=expires_at_ms,
            )
            self._by_credential[cred] = rec
            self._by_correlation[corr] = rec
            if operation_key is not None:
                self._by_op_key[operation_key] = rec
            return cred, corr

    def record_human_decision(
        self, correlation_id: str, decision: Literal["approved", "rejected"]
    ) -> bool:
        """Record a human/approver decision without touching audit_gate or consumption."""
        with self._lock:
            rec = self._by_correlation.get(correlation_id)
            if rec is None or rec.consumption == "consumed" or rec.decision != "pending":
                return False
            if (
                rec.expires_at_ms is not None
                and self._authoritative_now_ms is not None
                and self._authoritative_now_ms() >= rec.expires_at_ms
            ):
                rec.decision = "expired"
                return False
            rec.decision = decision
            return True

    async def confirm_approval_audit(
        self,
        correlation_id: str,
        attempt_id: str,
        audit_id: str,
        receipt: str | None,
    ) -> AuditGateConfirmResult:
        """Idempotently confirm the pending audit gate using verified Step 11 ACK receipt."""
        with self._lock:
            rec = self._by_correlation.get(correlation_id)
            if rec is None:
                return AuditGateConfirmResult(False, "failed", "Unknown approval correlation_id")
            if not attempt_id or rec.attempt_id != attempt_id:
                return AuditGateConfirmResult(False, rec.audit_gate, "Mismatched attempt_id")
            if not audit_id:
                return AuditGateConfirmResult(False, rec.audit_gate, "Missing audit_id")
            if rec.decision in {"expired", "rejected"} or rec.consumption == "consumed":
                return AuditGateConfirmResult(
                    False, rec.audit_gate, "Cannot activate expired, rejected, or consumed grant"
                )
            if rec.audit_gate == "confirmed":
                if rec.confirmed_audit_id == audit_id and rec.confirmed_receipt == receipt:
                    return AuditGateConfirmResult(True, "confirmed")
                return AuditGateConfirmResult(False, "confirmed", "Conflicting audit acknowledgment")
            if rec.audit_gate == "not_required":
                return AuditGateConfirmResult(True, "not_required")
            if rec.audit_gate == "failed":
                return AuditGateConfirmResult(False, "failed", "Audit gate permanently failed")
            rec.audit_gate = "confirmed"
            rec.confirmed_audit_id = audit_id
            rec.confirmed_receipt = receipt
            return AuditGateConfirmResult(True, "confirmed")

    def mark_audit_gate_failed(self, correlation_id: str) -> None:
        with self._lock:
            rec = self._by_correlation.get(correlation_id)
            if rec is not None and rec.audit_gate == "pending":
                rec.audit_gate = "failed"

    def get_state(self, correlation_id: str) -> tuple[ApprovalDecisionState, ApprovalAuditGateState, ApprovalConsumptionState] | None:
        with self._lock:
            rec = self._by_correlation.get(correlation_id)
            if rec is None:
                return None
            return (rec.decision, rec.audit_gate, rec.consumption)

    def _check_redeemable_locked(
        self,
        rec: _ScopedGrantRecord,
        binding: ScopedApprovalBinding | None,
        now_ms: int,
        revocation_scope: str | None,
    ) -> tuple[bool, Literal["approved", "pending", "rejected", "expired", "consumed", "mismatch"], str | None]:
        if rec.binding is None or binding is None:
            return False, "mismatch", "Legacy approval binding without ApprovalScope is rejected"
        if not scoped_bindings_equal(rec.binding, binding):
            return False, "mismatch", "Approval binding or scope mismatch"
        scope = rec.binding.scope
        if scope.revocation_epoch != self._revocation_epochs.get(scope.partition_id, 0) or (
            revocation_scope is not None
            and scope.revocation_epoch != self._revocation_epochs.get(revocation_scope, 0)
        ):
            return False, "mismatch", "Approval grant revoked or epoch unavailable"
        if rec.consumption == "consumed":
            return False, "consumed", "Approval grant already consumed"
        store_now = self._store_now_ms(now_ms)
        if rec.expires_at_ms is not None and store_now >= rec.expires_at_ms:
            return False, "expired", "Approval grant expired"
        if rec.decision == "expired":
            return False, "expired", "Approval grant expired"
        if rec.decision == "rejected":
            return False, "rejected", "Approval grant rejected"
        if rec.decision == "pending":
            return False, "pending", "Approval still pending human decision"
        # decision == "approved" — now enforce audit_gate!
        if rec.audit_gate not in {"confirmed", "not_required"}:
            return False, "rejected", f"Approval audit_gate is '{rec.audit_gate}' (not confirmed)"
        return True, "approved", None

    async def verify_scoped(
        self,
        credential: str,
        binding: ScopedApprovalBinding | None,
        now_ms: int,
        *,
        revocation_scope: str | None = None,
    ) -> ApprovalVerification:
        with self._lock:
            rec = self._by_credential.get(credential)
            if rec is None:
                return ApprovalVerification(valid=False, status="rejected", reason="Unknown credential")
            ok, status, reason = self._check_redeemable_locked(rec, binding, now_ms, revocation_scope)
            return ApprovalVerification(
                valid=ok,
                status=status,
                reason=reason,
                approval_correlation_id=rec.correlation_id,
                expires_at_ms=rec.expires_at_ms,
            )

    async def consume_scoped(
        self,
        credential: str,
        binding: ScopedApprovalBinding | None,
        now_ms: int,
        *,
        revocation_scope: str | None = None,
    ) -> ApprovalConsumeResult:
        with self._lock:
            rec = self._by_credential.get(credential)
            if rec is None:
                return ApprovalConsumeResult(consumed=False, status="rejected", reason="Unknown credential")
            ok, status, reason = self._check_redeemable_locked(rec, binding, now_ms, revocation_scope)
            if not ok:
                mapped: Literal["consumed", "rejected", "expired", "already_consumed", "mismatch"]
                if status == "consumed":
                    mapped = "already_consumed"
                elif status == "expired":
                    mapped = "expired"
                elif status == "mismatch":
                    mapped = "mismatch"
                else:
                    mapped = "rejected"
                return ApprovalConsumeResult(
                    consumed=False,
                    status=mapped,
                    reason=reason,
                    approval_correlation_id=rec.correlation_id,
                )
            rec.consumption = "consumed"
            return ApprovalConsumeResult(
                consumed=True,
                status="consumed",
                approval_correlation_id=rec.correlation_id,
            )



def _scoped_binding_from_core(
    binding: ApprovalBinding | ScopedApprovalBinding | None,
) -> ScopedApprovalBinding | None:
    if binding is None:
        return None
    if isinstance(binding, ScopedApprovalBinding):
        return binding
    scope = getattr(binding, "scope", None)
    if not isinstance(scope, ApprovalScope):
        return None
    return ScopedApprovalBinding(core=binding, scope=scope)
