"""Cooperative cancellation support for apcore module execution."""

from __future__ import annotations

import asyncio
import threading
from collections.abc import Awaitable, Callable
from contextlib import suppress
from typing import TYPE_CHECKING, Literal, TypeVar
from weakref import WeakSet

from apcore.errors import ModuleError

if TYPE_CHECKING:
    from apcore.clock import Clock

__all__ = [
    "CancelReason",
    "CancelToken",
    "ExecutionCancelledError",
    "deadline_race_error_code",
]

CancelReason = Literal[
    "caller_cancelled",
    "timeout",
    "budget_exceeded",
    "host_shutdown",
    "emergency_stop",
]

_CANCEL_REASON_SEVERITY: dict[str, int] = {
    "caller_cancelled": 1,
    "timeout": 2,
    "budget_exceeded": 3,
    "host_shutdown": 4,
    "emergency_stop": 5,
}

R = TypeVar("R")


def _higher_reason(current: CancelReason | None, incoming: CancelReason | None) -> CancelReason | None:
    if incoming is None:
        return current
    if current is None:
        return incoming
    if _CANCEL_REASON_SEVERITY.get(incoming, 0) > _CANCEL_REASON_SEVERITY.get(current, 0):
        return incoming
    return current


def deadline_race_error_code(reason: CancelReason | None) -> str:
    """Return the normative error code when a cancel reason wins a deadline race."""
    if reason in ("emergency_stop", "host_shutdown", "caller_cancelled"):
        return "EXECUTION_CANCELLED"
    if reason == "budget_exceeded":
        return "CALL_BUDGET_EXCEEDED"
    if reason == "timeout":
        return "MODULE_TIMEOUT"
    return "EXECUTION_CANCELLED"


class ExecutionCancelledError(ModuleError):
    """Raised when a module execution is cancelled via CancelToken."""

    # Class default only. InvocationOutcome controls retries for a settled attempt.
    _default_retryable = True

    def __init__(
        self,
        message: str = "Execution was cancelled",
        *,
        reason: CancelReason | None = None,
    ) -> None:
        details = {"cancel_reason": reason} if reason is not None else None
        super().__init__(code="EXECUTION_CANCELLED", message=message, details=details)
        self.reason: CancelReason | None = reason


class CancelToken:
    """Cooperative cancellation token for module execution.

    Pass to Context and check periodically during long-running operations.
    A linked parent's signal is visible here; cancelling this token never
    cancels its parent. Cancellation cannot reverse already consumed resources.
    """

    def __init__(self, parent: CancelToken | None = None) -> None:
        self._cancelled: bool = False
        self._reason: CancelReason | None = None
        self._parent = parent
        self._lock = threading.Lock()
        self._listeners: set[Callable[[], None]] = set()
        self._children: WeakSet[CancelToken] = WeakSet()
        if parent is not None:
            with parent._lock:
                parent._children.add(self)
                self._cancelled = parent._cancelled
                self._reason = parent._reason

    @property
    def is_cancelled(self) -> bool:
        """Whether cancellation has been requested."""
        return self._cancelled or (self._parent is not None and self._parent.is_cancelled)

    @property
    def reason(self) -> CancelReason | None:
        """Effective cancellation reason considering parent severity escalation."""
        parent_reason = self._parent.reason if self._parent is not None else None
        with self._lock:
            own_reason = self._reason
        effective = _higher_reason(own_reason, parent_reason)
        if effective is not None and effective != own_reason:
            with self._lock:
                self._cancelled = True
                self._reason = _higher_reason(self._reason, effective)
                effective = self._reason
        return effective

    def child(self) -> CancelToken:
        """Create a linked token; child cancellation never cancels its parent."""
        return CancelToken(parent=self)

    def cancel(self, reason: CancelReason = "caller_cancelled") -> None:
        """Request cancellation with deterministic severity escalation."""
        if reason not in _CANCEL_REASON_SEVERITY:
            raise ValueError(f"Unknown CancelReason: {reason!r}")
        pending: list[CancelToken] = [self]
        listeners: set[Callable[[], None]] = set()
        while pending:
            token = pending.pop()
            with token._lock:
                next_reason = _higher_reason(token._reason, reason)
                if token._cancelled and next_reason == token._reason:
                    continue
                token._cancelled = True
                token._reason = next_reason
                pending.extend(token._children)
                listeners.update(token._listeners)
        for listener in listeners:
            listener()

    def _listen(self, listener: Callable[[], None]) -> Callable[[], None]:
        """Watch this token and its parents until the returned unsubscribe is called."""
        with self._lock:
            self._listeners.add(listener)
            cancelled = self._cancelled
        if cancelled:
            listener()

        def unsubscribe() -> None:
            with self._lock:
                self._listeners.discard(listener)

        return unsubscribe

    def check(self) -> None:
        """Raise ExecutionCancelledError if cancelled.

        Call this periodically in long-running operations.
        """
        if self.is_cancelled:
            raise ExecutionCancelledError(reason=self.reason)

    def raise_if_cancelled(self) -> None:
        """Raise ExecutionCancelledError if cancelled.

        Canonical spec method name (`docs/features/cancellation.md`, "Contract:
        CancelToken.raise_if_cancelled"). Identical behavior to :meth:`check`,
        which is used throughout this SDK and elsewhere by external callers and
        is NOT deprecated by this method's addition — both names are supported.
        """
        self.check()

    def reset(self) -> None:
        """Reset the token for reuse."""
        with self._lock:
            self._cancelled = False
            self._reason = None


class _AwaitDeadlineExpired(TimeoutError):
    """The framework's deadline elapsed while an asynchronous callback ran."""


async def _await_with_cancellation(
    operation: Callable[[], Awaitable[R]],
    token: CancelToken | None,
    timeout: float | None,
    *,
    clock: Clock | None = None,
    deadline_ms: int | None = None,
) -> R:
    """Bound an async operation independently of its cancellation cooperation."""
    if token is not None:
        token.check()
    if timeout is not None and timeout <= 0:
        raise _AwaitDeadlineExpired()
    loop = asyncio.get_running_loop()
    expires_at = loop.time() + timeout if timeout is not None else None
    cancelled = loop.create_future()

    def expired() -> bool:
        return (expires_at is not None and loop.time() >= expires_at) or (
            clock is not None and deadline_ms is not None and clock.monotonic_ms() >= deadline_ms
        )

    def report_cancellation() -> None:
        if not cancelled.done():
            cancelled.set_result(None)

    def signal_cancellation() -> None:
        with suppress(RuntimeError):
            loop.call_soon_threadsafe(report_cancellation)

    async def run() -> R:
        if token is not None:
            token.check()
        if expired():
            raise _AwaitDeadlineExpired()
        return await operation()

    unsubscribe = token._listen(signal_cancellation) if token is not None else None
    task = asyncio.create_task(run())
    timer = asyncio.create_task(clock.sleep_until_ms(deadline_ms)) if clock is not None and deadline_ms is not None else None
    waiters = (task, cancelled, timer) if timer is not None else (task, cancelled)
    try:
        await asyncio.wait(waiters, timeout=timeout, return_when=asyncio.FIRST_COMPLETED)
        if token is not None:
            token.check()
        if cancelled.done():
            raise ExecutionCancelledError()
        if expired() or not task.done():
            raise _AwaitDeadlineExpired()
        return task.result()
    finally:
        if unsubscribe is not None:
            unsubscribe()
        cancelled.cancel()
        if timer is not None:
            timer.cancel()
            timer.add_done_callback(_consume_task_result)
        if not task.done():
            task.cancel()
            task.add_done_callback(_consume_task_result)
        else:
            _consume_task_result(task)


def _consume_task_result(task: asyncio.Future[R]) -> None:
    if not task.cancelled():
        task.exception()
