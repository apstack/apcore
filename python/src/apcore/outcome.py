"""Five-dimension InvocationOutcome model and resolution rules (APCore 0.35)."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Generic, Literal, TypeVar

from apcore.audit import AuditStatus, CommitState, ExecutionState, ModuleOutcome

__all__ = [
    "InvocationStatus",
    "RecoveryAction",
    "OutcomeApprovalStatus",
    "OutcomeError",
    "OutcomeApproval",
    "OutcomeRecovery",
    "InvocationOutcome",
    "RETRYABLE_CANDIDATE_CODES",
    "executed_from_state",
    "resolve_invocation_outcome",
]

T = TypeVar("T")

InvocationStatus = Literal[
    "succeeded",
    "failed",
    "denied",
    "pending_approval",
    "cancelled",
    "timed_out",
]
RecoveryAction = Literal[
    "fix_input",
    "request_access",
    "await_approval",
    "discover_alternative",
    "retry",
    "reconcile",
    "stop",
]
OutcomeApprovalStatus = Literal[
    "not_required",
    "pending",
    "approved",
    "rejected",
    "timeout",
    "expired",
]

RETRYABLE_CANDIDATE_CODES: frozenset[str] = frozenset(
    {
        "CIRCUIT_BREAKER_OPEN",
        "POLICY_EVALUATION_ERROR",
        "GENERAL_INTERNAL_ERROR",
        "APPROVAL_TIMEOUT",
        "MODULE_TIMEOUT",
    }
)


def executed_from_state(execution_state: ExecutionState) -> bool | None:
    if execution_state == "not_executed":
        return False
    if execution_state == "executed":
        return True
    return None


@dataclass(frozen=True)
class OutcomeError:
    code: str
    message: str

    def to_dict(self) -> dict[str, str]:
        return {"code": self.code, "message": self.message}


@dataclass(frozen=True)
class OutcomeApproval:
    status: OutcomeApprovalStatus
    approval_correlation_id: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "status": self.status,
            "approval_correlation_id": self.approval_correlation_id,
        }


@dataclass(frozen=True)
class OutcomeRecovery:
    action: RecoveryAction

    def to_dict(self) -> dict[str, str]:
        return {"action": self.action}


@dataclass(frozen=True)
class InvocationOutcome(Generic[T]):
    """Authoritative five-dimension result of a single invocation attempt."""

    invocation_id: str
    attempt_id: str
    trace_id: str
    idempotency_key: str | None
    audit_id: str | None
    status: InvocationStatus
    execution_state: ExecutionState
    executed: bool | None
    module_outcome: ModuleOutcome
    commit_state: CommitState
    module_error_code: str | None
    audit_status: AuditStatus
    retryable: bool
    output: T | None = None
    error: OutcomeError | None = None
    approval: OutcomeApproval | None = None
    recovery: OutcomeRecovery | None = None
    diagnostics: tuple[dict[str, Any], ...] = ()

    def to_conformance_projection(self) -> dict[str, Any]:
        """Produce the closed JSON projection validated by invocation-outcome.schema.json."""
        proj: dict[str, Any] = {
            "invocation_id": self.invocation_id,
            "attempt_id": self.attempt_id,
            "trace_id": self.trace_id,
            "idempotency_key": self.idempotency_key,
            "audit_id": self.audit_id,
            "status": self.status,
            "execution_state": self.execution_state,
            "executed": self.executed,
            "module_outcome": self.module_outcome,
            "commit_state": self.commit_state,
            "module_error_code": self.module_error_code,
            "audit_status": self.audit_status,
            "retryable": self.retryable,
        }
        if self.status == "succeeded":
            proj["output"] = self.output if isinstance(self.output, dict) else {}
        elif self.error is not None:
            proj["error"] = self.error.to_dict()
        if self.approval is not None:
            proj["approval"] = self.approval.to_dict()
        if self.recovery is not None and self.status != "succeeded":
            proj["recovery"] = self.recovery.to_dict()
        return proj


def _default_recovery_action(
    *,
    error_code: str,
    execution_state: ExecutionState,
    commit_state: CommitState,
    audit_status: AuditStatus,
    retryable: bool,
) -> RecoveryAction:
    if (
        execution_state == "unknown"
        or commit_state == "unknown"
        or audit_status == "post_commit_failed"
        or error_code
        in {
            "AUDIT_POST_COMMIT_FAILED",
            "AUDIT_PRE_DISPATCH_FAILED",
            "TRANSACTION_COMMIT_UNKNOWN",
            "TRANSACTION_ROLLBACK_FAILED",
        }
    ):
        return "reconcile"
    if error_code == "APPROVAL_PENDING":
        return "await_approval"
    if error_code in {"SCHEMA_VALIDATION_ERROR", "GENERAL_INVALID_INPUT", "INVALID_MODULE_ID"}:
        return "fix_input"
    if error_code in {"ACL_DENIED", "POLICY_DENIED", "APPROVAL_DENIED"}:
        return "request_access"
    if error_code in {"MODULE_NOT_FOUND", "MODULE_DISABLED"}:
        return "discover_alternative"
    if retryable:
        return "retry"
    return "stop"


def _status_for_error(error_code: str) -> InvocationStatus:
    if error_code == "APPROVAL_PENDING":
        return "pending_approval"
    if error_code == "EXECUTION_CANCELLED":
        return "cancelled"
    if error_code in {"MODULE_TIMEOUT", "APPROVAL_TIMEOUT"}:
        return "timed_out"
    if error_code in {"ACL_DENIED", "POLICY_DENIED", "APPROVAL_DENIED"}:
        return "denied"
    return "failed"


def resolve_invocation_outcome(
    *,
    invocation_id: str,
    attempt_id: str,
    trace_id: str,
    idempotency_key: str | None = None,
    audit_id: str | None = None,
    execution_state: ExecutionState,
    module_outcome: ModuleOutcome,
    commit_state: CommitState,
    audit_status: AuditStatus,
    output: Any = None,
    module_error_code: str | None = None,
    error_code: str | None = None,
    error_message: str | None = None,
    approval: OutcomeApproval | None = None,
    transient_retryable: bool = False,
    pending_audit_activation_failed: bool = False,
    diagnostics: tuple[dict[str, Any], ...] = (),
) -> InvocationOutcome[Any]:
    """Resolve a five-dimension InvocationOutcome obeying all 0.35 precedence invariants.

    Precedence (integration.md §4.3 & invocation.md):
    1. Post-Step-9 mandatory audit failure -> AUDIT_POST_COMMIT_FAILED, preserving
       module_outcome, commit_state, execution_state, and original error diagnostics.
    2. Mandatory intent reservation failure -> AUDIT_RESERVATION_FAILED (not_executed).
    3. Pending approval mandatory audit/activation failure -> AUDIT_PRE_DISPATCH_FAILED,
       suppressing approval projection and requiring reconcile.
    4. Commit unknown -> execution_state=unknown, retryable=False, reconcile.
    5. Winning cancellation / timeout / transaction error / module error.
    """
    eff_exec: ExecutionState = execution_state
    eff_commit: CommitState = commit_state
    eff_mod_outcome: ModuleOutcome = module_outcome
    eff_mod_err: str | None = module_error_code if eff_mod_outcome == "error" else None
    eff_audit_id: str | None = None if audit_status == "disabled" else audit_id

    if eff_commit == "unknown":
        eff_exec = "unknown"
    if eff_exec == "not_executed":
        eff_mod_outcome = "unknown"
        eff_mod_err = None

    eff_error_code = error_code
    eff_error_msg = error_message
    eff_approval = approval
    extra_diag = list(diagnostics)

    # 1. Post-dispatch mandatory audit failure takes top-level precedence
    if audit_status == "post_commit_failed":
        if eff_error_code and eff_error_code != "AUDIT_POST_COMMIT_FAILED":
            extra_diag.append({"underlying_error_code": eff_error_code, "underlying_message": eff_error_msg})
        eff_error_code = "AUDIT_POST_COMMIT_FAILED"
        eff_error_msg = eff_error_msg or "Post-dispatch required audit write failed; reconcile before retrying."
        if eff_approval is not None and eff_approval.status == "pending":
            eff_approval = None

    # 2. Mandatory intent reservation failure
    elif audit_status == "reservation_failed":
        eff_exec = "not_executed"
        eff_mod_outcome = "unknown"
        eff_mod_err = None
        eff_error_code = "AUDIT_RESERVATION_FAILED"
        eff_error_msg = eff_error_msg or "Required pre-dispatch audit intent reservation failed."
        if eff_approval is not None and eff_approval.status == "pending":
            eff_approval = None

    # 3. Pending approval required audit write or activation gate failure
    elif pending_audit_activation_failed or (
        eff_error_code == "APPROVAL_PENDING" and audit_status == "pre_dispatch_outcome_failed"
    ):
        eff_exec = "not_executed"
        eff_mod_outcome = "unknown"
        eff_mod_err = None
        eff_error_code = "AUDIT_PRE_DISPATCH_FAILED"
        eff_error_msg = eff_error_msg or "Required pending approval audit confirmation failed; reconcile approval store."
        eff_approval = None  # Never leak pending correlation_id when gate unconfirmed

    # Determine status & retryability
    if eff_error_code is None and eff_exec == "executed" and eff_mod_outcome == "ok" and eff_commit in {"committed", "not_applicable"}:
        return InvocationOutcome(
            invocation_id=invocation_id,
            attempt_id=attempt_id,
            trace_id=trace_id,
            idempotency_key=idempotency_key,
            audit_id=eff_audit_id,
            status="succeeded",
            execution_state="executed",
            executed=True,
            module_outcome="ok",
            commit_state=eff_commit,
            module_error_code=None,
            audit_status=audit_status,
            retryable=False,
            output=output if output is not None else {},
            error=None,
            approval=eff_approval if (eff_approval is not None and eff_approval.status != "pending") else None,
            recovery=None,
            diagnostics=tuple(extra_diag),
        )

    final_code = eff_error_code or "GENERAL_INTERNAL_ERROR"
    final_msg = eff_error_msg or final_code
    status = _status_for_error(final_code)

    # Strict retryability invariant (extensions.md & schema)
    retryable = bool(
        transient_retryable
        and eff_exec == "not_executed"
        and eff_commit in {"not_applicable", "not_started"}
        and status in {"failed", "timed_out"}
        and audit_status in {"recorded", "disabled"}
        and final_code in RETRYABLE_CANDIDATE_CODES
    )

    recovery_action = _default_recovery_action(
        error_code=final_code,
        execution_state=eff_exec,
        commit_state=eff_commit,
        audit_status=audit_status,
        retryable=retryable,
    )

    return InvocationOutcome(
        invocation_id=invocation_id,
        attempt_id=attempt_id,
        trace_id=trace_id,
        idempotency_key=idempotency_key,
        audit_id=eff_audit_id,
        status=status,
        execution_state=eff_exec,
        executed=executed_from_state(eff_exec),
        module_outcome=eff_mod_outcome,
        commit_state=eff_commit,
        module_error_code=eff_mod_err,
        audit_status=audit_status,
        retryable=retryable,
        output=None,
        error=OutcomeError(code=final_code, message=final_msg),
        approval=eff_approval,
        recovery=OutcomeRecovery(action=recovery_action),
        diagnostics=tuple(extra_diag),
    )
