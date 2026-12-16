"""Typed Step 4/8/9/11 extension contracts (APCore 0.35).

Replaces arbitrary onion-model Middleware and never exposes ExecutionWrapper,
Next, or CheckedHandle. Runtime exclusively owns Step 9 business dispatch.
"""

from __future__ import annotations

import asyncio
from collections.abc import Mapping
from dataclasses import dataclass
from types import MappingProxyType
from typing import Any, Generic, Literal, Protocol, TypeVar, runtime_checkable

from apcore.audit import AuditStatus, CommitState, ExecutionState, ModuleOutcome
from apcore.cancel import CancelToken

__all__ = [
    "CloseReason",
    "CommitResultState",
    "RollbackResultState",
    "AdmissionView",
    "PermitOutcomeFacts",
    "AdmissionPermit",
    "AdmissionGuard",
    "Normalizer",
    "Observer",
    "InjectKey",
    "ResourceScope",
    "ResourceLease",
    "ResourceFactory",
    "CommitResult",
    "RollbackResult",
    "UnitOfWork",
    "UnitOfWorkFactory",
    "ScopedBorrowGuard",
    "ScopedViewClosedError",
]

T = TypeVar("T")
T_co = TypeVar("T_co", covariant=True)

CloseReason = Literal["completed", "error", "cancelled", "timeout", "acquisition_failed"]
CommitResultState = Literal["committed", "rolled_back", "unknown"]
RollbackResultState = Literal["rolled_back", "unknown"]


@dataclass(frozen=True)
class AdmissionView:
    """Frozen, credential-free, raw-input-free view supplied to Step 8 AdmissionGuards."""

    partition_id: str
    module_id: str
    caller_id: str | None
    attempt_id: str
    generation: int
    remaining_ms: int | None


@dataclass(frozen=True)
class PermitOutcomeFacts:
    """Facts delivered once to AdmissionPermit.record_outcome() during settle_once()."""

    dispatched: bool
    execution_state: ExecutionState
    module_outcome: ModuleOutcome
    commit_state: CommitState
    audit_status: AuditStatus
    error_code: str | None = None
    timed_out: bool = False
    cancelled: bool = False


@runtime_checkable
class AdmissionPermit(Protocol):
    """Reversible in-memory Step 8 admission permit."""

    def record_outcome(self, facts: PermitOutcomeFacts) -> None:
        """Record settled business facts once during settle_once()."""
        ...

    def release_capacity(self) -> None:
        """Release capacity/probe slot once during release_once() after work stops.

        Must be idempotent on repeated calls.
        """
        ...


@runtime_checkable
class AdmissionGuard(Protocol):
    """Synchronous, pure-memory Step 8 admission guard (e.g., circuit breaker, limiter)."""

    def acquire(self, view: AdmissionView) -> AdmissionPermit:
        """Synchronously acquire a reversible permit or raise a registered ModuleError."""
        ...


@runtime_checkable
class Normalizer(Protocol):
    """Step 4 pure input normalizer receiving a detached, credential-free copy of inputs."""

    def normalize(self, module_id: str, detached_inputs: dict[str, Any]) -> dict[str, Any]:
        """Return normalized business inputs without side effects."""
        ...


@runtime_checkable
class Observer(Protocol):
    """Step 11 read-only post-audit observer receiving a redacted outcome snapshot."""

    def observe(self, redacted_outcome: Any) -> None:
        """Observe a settled redacted outcome. Must be non-blocking; exceptions are isolated."""
        ...


@dataclass(frozen=True)
class InjectKey(Generic[T]):
    """Typed dependency injection key for Step 9 managed resources and UnitOfWork views.

    Never enters business schema, canonical_args_digest, audit payloads, or model outputs.
    """

    name: str
    value_type: type[T] | None = None


@dataclass(frozen=True)
class ResourceScope:
    """Read-only scope passed to Step 9 ResourceFactory.open() and UnitOfWorkFactory.begin().

    Exposes trusted metadata only — never raw Context, business inputs, digests,
    approval credentials, or mutable outputs.
    """

    partition_id: str
    module_id: str
    caller_id: str | None
    attempt_id: str
    generation: int
    deadline_ms: int | None
    cancel_token: CancelToken


@runtime_checkable
class ResourceLease(Protocol[T_co]):
    """Attempt-owned lease returned by ResourceFactory.open()."""

    @property
    def value(self) -> T_co: ...

    async def close(self, reason: CloseReason) -> None: ...


@runtime_checkable
class ResourceFactory(Protocol[T]):
    """Step 9 resource factory managed by the runtime."""

    @property
    def inject_key(self) -> InjectKey[T]: ...

    @property
    def depends_on(self) -> tuple[InjectKey[Any], ...]: ...

    async def open(
        self,
        scope: ResourceScope,
        resources: Mapping[InjectKey[Any], Any],
    ) -> ResourceLease[T]: ...


@dataclass(frozen=True)
class CommitResult:
    state: CommitResultState
    diagnostic: str | None = None


@dataclass(frozen=True)
class RollbackResult:
    state: RollbackResultState
    diagnostic: str | None = None


@runtime_checkable
class UnitOfWork(Protocol[T_co]):
    """Single-owner Step 9/10 transaction handle owned exclusively by the runtime.

    `value` MUST be a scoped business view (e.g., repository/session) that never
    exposes commit(), rollback(), or close() to business modules.
    Views that support concurrent borrows expose their ScopedBorrowGuard as
    `borrow_guard` on the transaction handle for runtime-managed finalization.
    """

    @property
    def value(self) -> T_co: ...

    async def commit(self) -> CommitResult: ...

    async def rollback(self) -> RollbackResult: ...


@runtime_checkable
class UnitOfWorkFactory(Protocol[T]):
    """Factory creating at most one UnitOfWork per non-streaming Step 9 attempt."""

    @property
    def inject_key(self) -> InjectKey[T]: ...

    @property
    def depends_on(self) -> tuple[InjectKey[Any], ...]: ...

    async def begin(
        self,
        scope: ResourceScope,
        resources: Mapping[InjectKey[Any], Any],
    ) -> UnitOfWork[T]: ...


class ScopedViewClosedError(RuntimeError):
    """Raised when a scoped business view is accessed after its attempt sealed or closed."""


class ScopedBorrowGuard:
    """Enforces borrow sealing and active-user draining before Runtime commits or rolls back."""

    def __init__(self) -> None:
        self._sealed = False
        self._active = 0
        self._zero_event = asyncio.Event()
        self._zero_event.set()

    def enter(self) -> None:
        if self._sealed:
            raise ScopedViewClosedError("Scoped business view is sealed/closed and cannot be accessed")
        self._active += 1
        self._zero_event.clear()

    def exit(self) -> None:
        if self._active > 0:
            self._active -= 1
            if self._active == 0:
                self._zero_event.set()

    @property
    def is_sealed(self) -> bool:
        return self._sealed

    @property
    def active_borrows(self) -> int:
        return self._active

    def seal(self) -> None:
        """Prevent new borrows while existing users drain."""
        self._sealed = True

    async def seal_and_wait(self) -> None:
        """Prevent new borrows and wait until all active in-flight borrows finish."""
        self.seal()
        await self._zero_event.wait()


def make_readonly_resource_map(
    entries: Mapping[InjectKey[Any], Any],
    allowed_deps: tuple[InjectKey[Any], ...],
) -> Mapping[InjectKey[Any], Any]:
    """Expose only declared dependency values to a ResourceFactory or UnitOfWorkFactory."""
    return MappingProxyType({k: entries[k] for k in allowed_deps if k in entries})
