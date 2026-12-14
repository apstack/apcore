"""Own the event loops and workers used by the Executor's synchronous entry points."""

from __future__ import annotations

import asyncio
import logging
import threading
import time
import weakref
from collections.abc import Coroutine, Iterable
from concurrent.futures import Future
from contextvars import copy_context
from typing import Any, TypeVar

from apcore.errors import ErrorCodes, ModuleError, ModuleTimeoutError

_NESTED_WORKERS = 4
_worker_thread = threading.local()
_logger = logging.getLogger("apcore.executor")
_R = TypeVar("_R")


class _ThreadLoop:
    def __init__(self) -> None:
        self.loop = asyncio.new_event_loop()
        self.active = False
        self.retired = False
        self.invocations: set[asyncio.Future[Any]] = set()
        self.close = weakref.finalize(self, self.loop.close)


class _SyncBridge:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._local = threading.local()
        self._loops: weakref.WeakSet[_ThreadLoop] = weakref.WeakSet()
        self._slots = threading.BoundedSemaphore(_NESTED_WORKERS)

    def close(self) -> None:
        with self._lock:
            loops = list(self._loops)
            self._loops.clear()
            for owner in loops:
                owner.retired = True
                if not owner.active:
                    owner.close()

    def run(self, coro: Coroutine[Any, Any, _R], module_id: str, wait: float | None) -> _R:
        try:
            asyncio.get_running_loop()
        except RuntimeError:
            pass
        else:
            return self._run_on_worker(coro, module_id, wait)

        try:
            with self._lock:
                owner: _ThreadLoop | None = getattr(self._local, "owner", None)
                if owner is None or owner.retired or owner.loop.is_closed():
                    owner = _ThreadLoop()
                    self._local.owner = owner
                    self._loops.add(owner)
                owner.active = True
        except BaseException:
            coro.close()
            raise

        previous_invocations = getattr(_worker_thread, "invocations", None)
        _worker_thread.invocations = owner.invocations
        try:
            task = owner.loop.create_task(coro)
            try:
                return owner.loop.run_until_complete(task)
            except KeyboardInterrupt as interrupt:
                if task.done():
                    raise
                # Let the invocation settle its outcome audit before the CLI exits.
                task.cancel()
                try:
                    owner.loop.run_until_complete(task)
                except asyncio.CancelledError:
                    if owner.invocations:
                        async def _settle_retained() -> list[Any]:
                            return await asyncio.gather(*set(owner.invocations), return_exceptions=True)

                        settled = owner.loop.run_until_complete(_settle_retained())
                        for item in settled:
                            if isinstance(item, ModuleError) and item.code in (
                                ErrorCodes.AUDIT_POST_COMMIT_FAILED,
                                ErrorCodes.AUDIT_RESERVATION_FAILED,
                                "AUDIT_PRE_DISPATCH_FAILED",
                            ):
                                raise item from None
                    raise interrupt from None
                raise
        finally:
            _worker_thread.invocations = previous_invocations
            with self._lock:
                draining = any(not invocation.done() for invocation in owner.invocations)
                owner.active = draining
                if draining:
                    owner.retired = True
                elif owner.retired:
                    owner.close()
            if draining:
                # A timed-out synchronous caller returns while the retired
                # loop still owns the module and its generation lease.
                threading.Thread(target=self._retire_loop, args=(owner,), name="apcore-sync-cleanup", daemon=True).start()

    def _retire_loop(self, owner: _ThreadLoop) -> None:
        _worker_thread.invocations = owner.invocations
        try:
            self._drain_loop(owner.loop, owner.invocations)
        finally:
            del _worker_thread.invocations
            with self._lock:
                owner.active = False
                owner.close()

    @staticmethod
    def _drain_loop(loop: asyncio.AbstractEventLoop, invocations: set[asyncio.Future[Any]]) -> None:
        async def settle(tasks: Iterable[asyncio.Future[Any]]) -> None:
            await asyncio.gather(*tasks, return_exceptions=True)

        while invocations:
            loop.run_until_complete(settle(set(invocations)))
        pending = asyncio.all_tasks(loop)
        for task in pending:
            if not task.cancelling():
                task.cancel()
        if pending:
            loop.run_until_complete(settle(set(pending)))

    @staticmethod
    def retain_invocation(task: asyncio.Future[Any] | None) -> None:
        """Let a timed-out pipeline invocation drain on its bridge worker."""
        if task is not None and not task.done():
            invocations = getattr(_worker_thread, "invocations", None)
            if invocations is not None:
                invocations.add(task)
                task.add_done_callback(invocations.discard)

    def _run_on_worker(self, coro: Coroutine[Any, Any, _R], module_id: str, wait: float | None) -> _R:
        caller_context = copy_context()
        deadline = None if wait is None else time.monotonic() + wait
        reentrant = getattr(_worker_thread, "active", False)
        # A worker waiting for another slot could deadlock the bridge. It can
        # make a nested sync call while there is spare capacity.
        admitted = self._slots.acquire(blocking=False) if reentrant else self._slots.acquire(timeout=wait)
        if not admitted:
            coro.close()
            if reentrant:
                raise ModuleError(
                    code=ErrorCodes.MODULE_EXECUTE_ERROR,
                    message="Sync bridge is busy. Await the asynchronous Executor method from a bridge worker.",
                    details={"module_id": module_id},
                )
            assert wait is not None
            raise _bridge_timeout(module_id, wait)

        result: Future[_R] = Future()
        expired = threading.Event()
        worker: tuple[asyncio.AbstractEventLoop, asyncio.Task[Any]] | None = None

        def run() -> None:
            nonlocal worker
            _worker_thread.active = True
            invocations: set[asyncio.Future[Any]] = set()
            _worker_thread.invocations = invocations
            try:
                if expired.is_set() or (deadline is not None and time.monotonic() >= deadline):
                    coro.close()
                    return
                loop = asyncio.new_event_loop()
                try:
                    task = loop.create_task(coro, context=caller_context)
                    worker = loop, task
                    if expired.is_set():
                        task.cancel()
                    result.set_result(loop.run_until_complete(task))
                except BaseException as exc:
                    result.set_exception(exc)
                finally:
                    # Publish before draining so D-133 timeout/cancellation
                    # never waits for cooperative cleanup on the caller.
                    try:
                        # Late dispatches may still need tasks they spawned.
                        # Let the invocation drain before cancelling leftovers.
                        self._drain_loop(loop, invocations)
                    finally:
                        loop.close()
            except BaseException as exc:
                if not result.done():
                    coro.close()
                    result.set_exception(exc)
                else:
                    _logger.warning("Sync bridge cleanup failed", exc_info=True)
            finally:
                _worker_thread.active = False
                del _worker_thread.invocations
                self._slots.release()

        try:
            # A timed-out caller can exit even when module cleanup is slow.
            threading.Thread(target=run, name="apcore-sync", daemon=True).start()
        except BaseException:
            self._slots.release()
            coro.close()
            raise

        remaining = None if deadline is None else max(0.0, deadline - time.monotonic())
        try:
            return result.result(remaining)
        except TimeoutError:
            if result.done() or wait is None:
                return result.result()

        expired.set()
        if worker is not None:
            loop, task = worker
            try:
                loop.call_soon_threadsafe(task.cancel)
            except RuntimeError:
                # The worker finished between the wait and the cancellation.
                pass
        raise _bridge_timeout(module_id, wait)


def _bridge_timeout(module_id: str, wait: float) -> ModuleTimeoutError:
    _logger.warning("Sync bridge wait expired for module %s", module_id)
    return ModuleTimeoutError(module_id=module_id, timeout_ms=round(wait * 1000), retryable=False)
