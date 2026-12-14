"""StreamingModule Protocol — modules that produce output incrementally.

@runtime_checkable only verifies method presence at isinstance() time.
Actual signature compliance is enforced at registration time by
Registry.register when annotations.streaming = True.
"""

from __future__ import annotations

import asyncio
import logging
import time
from collections.abc import AsyncGenerator, AsyncIterator, Callable
from contextlib import AsyncExitStack, aclosing, suppress
from copy import deepcopy
from dataclasses import dataclass
from typing import Any, Literal, Protocol, runtime_checkable

from apcore.cancel import CancelToken, ExecutionCancelledError
from apcore.context import Context
from apcore.errors import ErrorCodes, ModuleError

_logger = logging.getLogger(__name__)

StreamCompletionReason = Literal["completed", "failed", "cancelled", "timed_out", "consumer_closed"]


@dataclass(frozen=True)
class StreamStepOutcome:
    """Outcome of a configured pipeline step in a streaming execution."""

    status: Literal["passed", "failed", "skipped"]
    disposition: Literal["unhandled", "ignored", "recovered"] | None = None
    reason: Literal["not_configured", "not_reached", "no_match", "strategy_skipped"] | None = None


@dataclass(frozen=True)
class StreamCompletion:
    """Terminal execution state and output detached at the validation boundary."""

    reason: StreamCompletionReason
    output: dict[str, Any] | None
    output_validation: StreamStepOutcome
    middleware_after: StreamStepOutcome
    error_code: str | None
    execution_state: str | None = None
    commit_state: str | None = None
    executed: bool | None = None
    audit_status: str | None = None
    audit_id: str | None = None
    attempt_id: str | None = None
    trace_id: str | None = None
    idempotency_key: str | None = None
    module_outcome: str | None = None
    module_error_code: str | None = None
    retryable: bool | None = None


def _stream_error_code(error: BaseException) -> str:
    if isinstance(error, asyncio.CancelledError):
        return ErrorCodes.EXECUTION_CANCELLED
    return error.code if isinstance(error, ModuleError) else ErrorCodes.MODULE_EXECUTE_ERROR


class _StreamObservation:
    """Track the existing pipeline without exposing its mutable state."""

    def __init__(
        self,
        steps: list[str],
        monitor: Callable[[Context], None],
        interrupt: Callable[[ModuleError], None],
        captures_completion: bool,
    ) -> None:
        self.steps = steps
        self.monitor = monitor
        self._interrupt = interrupt
        self.captures_completion = captures_completion
        self.cancel_token: CancelToken | None = None
        self.output: dict[str, Any] | None = None
        self.audit_metadata: dict[str, Any] = {}
        self._governed_steps: dict[str, StreamStepOutcome] = {}
        self.deferred_cleanup: asyncio.Task[None] | None = None

    def record_audit_metadata(self, metadata: dict[str, Any]) -> None:
        self.audit_metadata = dict(metadata)

    def record_governed_output(self, output: dict[str, Any], *, valid: bool) -> None:
        if self.captures_completion:
            self.output = deepcopy(output)
        self._governed_steps["output_validation"] = (
            StreamStepOutcome("passed") if valid else StreamStepOutcome("failed", disposition="unhandled")
        )

    def record_governed_observers(self, *, failed: bool) -> None:
        self._governed_steps["middleware_after"] = (
            StreamStepOutcome("failed", disposition="ignored") if failed else StreamStepOutcome("passed")
        )

    def cancel(self) -> None:
        if self.cancel_token is not None:
            self.cancel_token.cancel()

    def outcome(self, name: str) -> StreamStepOutcome:
        if name in self._governed_steps:
            return self._governed_steps[name]
        if name not in self.steps:
            return StreamStepOutcome("skipped", reason="not_configured")
        return StreamStepOutcome("skipped", reason="not_reached")


class StreamExecution:
    """One lazy, pull-driven execution with a separately awaitable terminal state.

    Drain ``chunks`` or explicitly close the execution before awaiting
    ``completion()``. Closing publishes the outcome before producer cleanup.
    """

    def __init__(
        self,
        source: Callable[[_StreamObservation, AsyncExitStack], AsyncGenerator[dict[str, Any], None]],
        steps: list[str],
        *,
        timeout_error: Callable[[], ModuleError],
        captures_completion: bool = True,
        await_cleanup_on_close: bool = False,
    ) -> None:
        self._source = source
        self._await_cleanup_on_close = await_cleanup_on_close
        self._observation = _StreamObservation(steps, self._monitor_context, self._interrupt, captures_completion)
        self._timeout_error = timeout_error
        self._ready = asyncio.Event()
        self._result: StreamCompletion | None = None
        self._requests: asyncio.Queue[asyncio.Future[dict[str, Any]]] = asyncio.Queue(maxsize=1)
        self._pending: asyncio.Future[dict[str, Any]] | None = None
        self._producer: asyncio.Task[None] | None = None
        self._terminal_error: Exception | None = None
        self._close_error: Exception | None = None
        self._closing = False
        self._deadline: float | None = None
        self._timer: asyncio.TimerHandle | None = None
        self._watched_token: CancelToken | None = None
        self._unsubscribe: Callable[[], None] | None = None

    @property
    def chunks(self) -> AsyncIterator[dict[str, Any]]:
        """The execution's single async chunk iterator."""
        return self

    def __aiter__(self) -> StreamExecution:
        return self

    async def __anext__(self) -> dict[str, Any]:
        if self._result is not None:
            if self._terminal_error is not None:
                error, self._terminal_error = self._terminal_error, None
                raise error
            raise StopAsyncIteration
        if self._pending is not None:
            raise RuntimeError("Cannot advance a stream execution concurrently")
        response = asyncio.get_running_loop().create_future()
        self._pending = response
        self._requests.put_nowait(response)
        if self._producer is None:
            self._producer = asyncio.create_task(self._drive())
        try:
            return await asyncio.shield(response)
        except asyncio.CancelledError as error:
            if self._finish(error=error) and self._producer is not None:
                self._producer.cancel()
            raise
        finally:
            self._pending = None

    async def completion(self) -> StreamCompletion:
        """Wait for the terminal outcome as a value, including on failure."""
        await self._ready.wait()
        assert self._result is not None
        return self._result

    async def aclose(self) -> None:
        """Close even before the first pull; in governed mode wait for outcome audit settlement first."""
        if self._await_cleanup_on_close and self._producer is not None:
            self._closing = True
            self._observation.cancel()
            self._producer.cancel()
            await asyncio.gather(self._producer, return_exceptions=True)
            self._finish(closed=True)
            return
        if self._finish(closed=True) and self._producer is not None:
            self._producer.cancel()

    async def _wait_for_cleanup(self) -> None:
        if self._producer is not None:
            await asyncio.gather(self._producer, return_exceptions=True)
        if self._observation.deferred_cleanup is not None:
            await asyncio.shield(self._observation.deferred_cleanup)
        if self._close_error is not None:
            raise self._close_error

    def _monitor_context(self, context: Context) -> None:
        if self._result is not None:
            return
        loop = asyncio.get_running_loop()
        deadline = context.global_deadline
        if deadline is not None and (self._deadline is None or deadline < self._deadline):
            if self._timer is not None:
                self._timer.cancel()
            self._deadline = deadline
            self._timer = loop.call_later(max(0, deadline - time.time()), self._expire)
        token = context.cancel_token
        if token is self._watched_token:
            return
        if self._unsubscribe is not None:
            self._unsubscribe()
        self._watched_token = token

        def signal() -> None:
            with suppress(RuntimeError):
                loop.call_soon_threadsafe(self._interrupt, ExecutionCancelledError())

        self._unsubscribe = token._listen(signal) if token is not None else None

    def _expire(self) -> None:
        if self._result is None:
            self._interrupt(self._timeout_error())

    def _interrupt(self, error: ModuleError) -> None:
        if self._finish(error=error) and self._producer is not None:
            self._producer.cancel()

    async def _drive(self) -> None:
        # One task keeps invocation and cleanup in the same async context.
        caught_error: BaseException | None = None
        try:
            async with AsyncExitStack() as scope, aclosing(self._source(self._observation, scope)) as source:
                while self._result is None:
                    response = await self._requests.get()
                    try:
                        chunk = await anext(source)
                    except StopAsyncIteration:
                        if self._observation.captures_completion and not self._await_cleanup_on_close:
                            self._finish()
                        break
                    except (Exception, asyncio.CancelledError) as error:
                        if self._await_cleanup_on_close:
                            caught_error = error
                            break
                        self._finish(error=error)
                    else:
                        if not response.done():
                            response.set_result(chunk)
            if self._closing:
                self._finish(closed=True)
            elif caught_error is not None:
                self._finish(error=caught_error)
            else:
                self._finish()
        except (Exception, asyncio.CancelledError) as error:
            if self._closing:
                self._finish(closed=True)
            elif not self._finish(error=error) and not isinstance(error, asyncio.CancelledError):
                if (
                    not self._observation.captures_completion
                    and self._result is not None
                    and (self._result.reason == "consumer_closed")
                ):
                    self._close_error = error
                else:
                    _logger.warning("Stream producer cleanup failed (%s)", type(error).__name__)

    def _finish(self, *, error: BaseException | None = None, closed: bool = False) -> bool:
        if self._result is not None:
            return False
        code = None if closed or error is None else _stream_error_code(error)
        reason: StreamCompletionReason
        if closed:
            reason = "consumer_closed"
        elif code == ErrorCodes.EXECUTION_CANCELLED:
            reason = "cancelled"
        elif code == ErrorCodes.MODULE_TIMEOUT:
            reason = "timed_out"
        else:
            reason = "failed" if code is not None else "completed"
        self._result = StreamCompletion(
            reason,
            self._observation.output,
            self._observation.outcome("output_validation"),
            self._observation.outcome("middleware_after"),
            code,
            **self._observation.audit_metadata,
        )
        if self._timer is not None:
            self._timer.cancel()
            self._timer = None
        if self._unsubscribe is not None:
            self._unsubscribe()
            self._unsubscribe = None
        self._watched_token = None
        if reason in ("consumer_closed", "cancelled", "timed_out"):
            self._observation.cancel()
        self._ready.set()
        response = self._pending
        if response is not None and not response.done():
            if isinstance(error, asyncio.CancelledError):
                response.cancel()
            else:
                response.set_exception(error if error is not None else StopAsyncIteration())
        elif isinstance(error, Exception):
            self._terminal_error = error
        return True


@runtime_checkable
class StreamingModule(Protocol):
    """Modules that produce output incrementally MUST satisfy this Protocol.

    The ``stream`` method is an async generator returning dict chunks.
    Signature validation (arity, async, return type) is checked at
    registration time when ``ModuleAnnotations.streaming = True``.
    """

    async def stream(
        self,
        inputs: dict,
        context: Context,
    ) -> AsyncIterator[dict]: ...
