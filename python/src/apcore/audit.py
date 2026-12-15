"""Unified audit record, acknowledgement, recovery payload, and sink contracts."""

from __future__ import annotations

import threading
from dataclasses import dataclass
from typing import Any, Literal, Protocol, runtime_checkable

__all__ = [
    "AuditPhase",
    "ExecutionState",
    "AuditStatus",
    "ModuleOutcome",
    "AuditOutcome",
    "AuditFailurePolicy",
    "AuditAck",
    "AuditRecord",
    "AuditRecoveryPayload",
    "AuditSink",
    "InMemoryAuditSink",
    "NoopAuditSink",
]

AuditPhase = Literal["intent", "outcome"]
ExecutionState = Literal["not_executed", "executed", "unknown"]
AuditStatus = Literal["recorded", "reservation_failed", "post_commit_failed", "dropped_fail_open"]
ModuleOutcome = Literal["ok", "error", "cancelled", "unknown"]
AuditOutcome = Literal["ok", "error", "cancelled", "denied", "approval_pending", "unknown"]
AuditFailurePolicy = Literal["fail_closed", "fail_open"]


@dataclass(frozen=True)
class AuditAck:
    """Explicit acknowledgement returned by a governed AuditSink."""

    acknowledged: bool
    record_id: str | None = None


@dataclass(frozen=True)
class AuditRecord:
    """Structured audit record emitted before dispatch (intent) and upon settlement (outcome)."""

    audit_id: str
    attempt_id: str
    phase: AuditPhase
    trace_id: str
    module_id: str
    module_version: str | None
    version_slot: str | None
    registration_generation: int | None
    caller_id: str | None
    identity: dict[str, Any] | None
    idempotency_key: str | None
    canonical_args_digest: str | None
    redacted_inputs: dict[str, Any] | None
    redacted_output: dict[str, Any] | None
    auth_verdict: Literal["allow", "allow_conditional", "deny", "require_approval", "not_evaluated"]
    auth_rule_id: str | None
    approval_status: Literal["not_required", "approved", "rejected", "timeout", "pending", "expired"]
    approval_correlation_id: str | None
    execution_state: ExecutionState
    outcome: AuditOutcome
    error_code: str | None
    duration_ms: int
    monotonic_ms: int
    wall_utc_ms: int | None = None
    auth_phase: Literal["visibility", "pre_execute", "post_validation"] | None = None
    prev_hash: str | None = None
    signature: str | None = None


@dataclass(frozen=True)
class AuditRecoveryPayload:
    """Unified execution-state and recovery payload surfaced across Core and Kit."""

    audit_id: str
    attempt_id: str
    trace_id: str
    execution_state: ExecutionState
    executed: bool | None
    audit_status: AuditStatus
    module_outcome: ModuleOutcome
    retryable: bool
    idempotency_key: str | None = None
    module_error_code: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "audit_id": self.audit_id,
            "attempt_id": self.attempt_id,
            "trace_id": self.trace_id,
            "idempotency_key": self.idempotency_key,
            "execution_state": self.execution_state,
            "executed": self.executed,
            "audit_status": self.audit_status,
            "module_outcome": self.module_outcome,
            "module_error_code": self.module_error_code,
            "retryable": self.retryable,
        }


@runtime_checkable
class AuditSink(Protocol):
    """Protocol for recording pre-dispatch intent and post-dispatch outcome audit entries."""

    async def record(self, entry: AuditRecord) -> AuditAck:
        """Persist *entry* and return an explicit AuditAck."""
        ...


class InMemoryAuditSink:
    """Thread-safe pure-memory AuditSink for tests and embedded runtimes."""

    def __init__(self, *, acknowledge: bool = True) -> None:
        self._acknowledge = acknowledge
        self._lock = threading.Lock()
        self._records: list[AuditRecord] = []

    @property
    def records(self) -> list[AuditRecord]:
        with self._lock:
            return list(self._records)

    async def record(self, entry: AuditRecord) -> AuditAck:
        with self._lock:
            self._records.append(entry)
        return AuditAck(acknowledged=self._acknowledge, record_id=entry.audit_id)


class NoopAuditSink:
    """Minimal AuditSink acknowledging records without retention."""

    async def record(self, entry: AuditRecord) -> AuditAck:
        return AuditAck(acknowledged=True, record_id=entry.audit_id)
