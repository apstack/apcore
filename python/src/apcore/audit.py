"""Unified audit record, acknowledgement, recovery payload, and sink contracts."""

from __future__ import annotations

import threading
from dataclasses import dataclass
from typing import Any, Literal, Protocol, runtime_checkable

__all__ = [
    "AuditPhase",
    "ExecutionState",
    "CommitState",
    "AuditStatus",
    "ModuleOutcome",
    "AuditOutcome",
    "AuditApprovalStatus",
    "AuditFailurePolicy",
    "AuditAck",
    "AuditRecord",
    "AuditRecoveryPayload",
    "AuditSink",
    "InMemoryAuditSink",
    "NoopAuditSink",
    "is_discarding_audit_sink",
]

AuditPhase = Literal["intent", "outcome"]
ExecutionState = Literal["not_executed", "executed", "unknown"]
CommitState = Literal["not_applicable", "not_started", "committed", "rolled_back", "unknown"]
AuditStatus = Literal[
    "disabled",
    "recorded",
    "reservation_failed",
    "pre_dispatch_outcome_failed",
    "post_commit_failed",
    "dropped_fail_open",
]
ModuleOutcome = Literal["ok", "error", "cancelled", "unknown"]
AuditOutcome = Literal["ok", "error", "cancelled", "denied", "unknown"]
AuditApprovalStatus = Literal["not_required", "approved", "rejected", "timeout", "pending", "expired"]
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
    approval_status: AuditApprovalStatus
    approval_correlation_id: str | None
    execution_state: ExecutionState
    outcome: AuditOutcome
    error_code: str | None
    duration_ms: int
    monotonic_ms: int
    wall_utc_ms: int | None = None
    auth_phase: Literal["visibility", "pre_execute", "post_validation"] | None = None
    commit_state: CommitState = "not_applicable"
    prev_hash: str | None = None
    signature: str | None = None


@dataclass(frozen=True)
class AuditRecoveryPayload:
    """Unified execution-state and recovery payload surfaced across Core and Kit."""

    audit_id: str | None
    attempt_id: str
    trace_id: str
    execution_state: ExecutionState
    executed: bool | None
    audit_status: AuditStatus
    module_outcome: ModuleOutcome
    retryable: bool
    idempotency_key: str | None = None
    module_error_code: str | None = None
    commit_state: CommitState = "not_applicable"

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
            "commit_state": self.commit_state,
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

    def __init__(self, *, acknowledge: bool = True, max_entries: int | None = None) -> None:
        if max_entries is not None and (type(max_entries) is not int or max_entries <= 0):
            from apcore.errors import InvalidInputError

            raise InvalidInputError(
                f"InMemoryAuditSink max_entries must be a positive integer, got {max_entries!r}"
            )
        self._acknowledge = acknowledge
        self._max_entries = max_entries
        self._lock = threading.Lock()
        self._records: list[AuditRecord] = []

    @property
    def records(self) -> list[AuditRecord]:
        with self._lock:
            return list(self._records)

    def set_acknowledge(self, acknowledge: bool) -> None:
        with self._lock:
            self._acknowledge = acknowledge

    def clear(self) -> None:
        with self._lock:
            self._records.clear()

    async def record(self, entry: AuditRecord) -> AuditAck:
        with self._lock:
            if self._max_entries is not None:
                while len(self._records) >= self._max_entries:
                    self._records.pop(0)
            self._records.append(entry)
            ack = self._acknowledge
        return AuditAck(acknowledged=ack, record_id=entry.audit_id)


class NoopAuditSink:
    """Minimal AuditSink acknowledging records without retention.

    Discards records (`discards_records = True`) and is rejected by 0.35
    entry assembly whenever an audit sink is explicitly configured.
    """

    discards_records: bool = True

    async def record(self, entry: AuditRecord) -> AuditAck:
        return AuditAck(acknowledged=True, record_id=entry.audit_id)


def _safe_audit_rule_id(value: str | None) -> str | None:
    if value and len(value) <= 64 and value.isascii() and value[0].isalnum() and all(
        char.isalnum() or char in "_.:-" for char in value
    ):
        return value
    return None


def is_discarding_audit_sink(sink: Any) -> bool:
    """Return True if *sink* is a known discarding / no-op audit sink."""
    if sink is None:
        return False
    return isinstance(sink, NoopAuditSink) or bool(getattr(sink, "discards_records", False))
