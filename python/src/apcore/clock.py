"""Injectable pure-memory clock abstraction for deterministic time and deadlines."""

from __future__ import annotations

import asyncio
import threading
import time
from typing import Protocol, runtime_checkable

__all__ = [
    "Clock",
    "SystemClock",
    "FakeClock",
]


@runtime_checkable
class Clock(Protocol):
    """Protocol providing monotonic time, optional wall UTC time, and deadline waits."""

    def monotonic_ms(self) -> int:
        """Return a non-decreasing monotonic timestamp in integer milliseconds."""
        ...

    def wall_utc_ms(self) -> int | None:
        """Return Unix epoch milliseconds in UTC, or None when no trusted RTC exists."""
        ...

    async def sleep_until_ms(self, deadline_ms: int) -> None:
        """Suspend until ``monotonic_ms() >= deadline_ms``."""
        ...


class SystemClock:
    """Default production clock backed by OS monotonic and wall clocks."""

    def monotonic_ms(self) -> int:
        """Return OS monotonic clock in integer milliseconds."""
        return time.monotonic_ns() // 1_000_000

    def wall_utc_ms(self) -> int | None:
        """Return OS wall UTC clock in integer milliseconds."""
        return time.time_ns() // 1_000_000

    async def sleep_until_ms(self, deadline_ms: int) -> None:
        """Sleep until ``monotonic_ms()`` reaches or passes *deadline_ms*."""
        remaining_ms = deadline_ms - self.monotonic_ms()
        if remaining_ms <= 0:
            return
        await asyncio.sleep(remaining_ms / 1000.0)


class FakeClock:
    """Deterministic controllable clock for testing and RTC-less simulation.

    ``wall_utc_ms`` defaults to ``None`` to match RTC-less edge environments.
    Advancing the monotonic clock via :meth:`advance` or :meth:`set_monotonic_ms`
    deterministically wakes awaiting :meth:`sleep_until_ms` coroutines whose
    deadline has been reached.
    """

    def __init__(
        self,
        initial_monotonic_ms: int = 0,
        *,
        wall_utc_ms: int | None = None,
    ) -> None:
        if isinstance(initial_monotonic_ms, bool) or not isinstance(initial_monotonic_ms, int):
            raise ValueError("initial_monotonic_ms must be an integer")
        self._monotonic_ms: int = initial_monotonic_ms
        self._wall_utc_ms: int | None = wall_utc_ms
        self._lock = threading.Lock()
        self._waiters: list[tuple[int, asyncio.AbstractEventLoop, asyncio.Future[None]]] = []

    def monotonic_ms(self) -> int:
        """Return the current synthetic monotonic timestamp in milliseconds."""
        with self._lock:
            return self._monotonic_ms

    def wall_utc_ms(self) -> int | None:
        """Return the configured synthetic wall UTC timestamp, or None."""
        with self._lock:
            return self._wall_utc_ms

    def set_wall_utc_ms(self, wall_utc_ms: int | None) -> None:
        """Update the synthetic wall UTC timestamp (or None for RTC-less mode)."""
        with self._lock:
            self._wall_utc_ms = wall_utc_ms

    def advance(self, delta_ms: int) -> int:
        """Advance monotonic time by *delta_ms* milliseconds and wake due waiters."""
        if isinstance(delta_ms, bool) or not isinstance(delta_ms, int) or delta_ms < 0:
            raise ValueError("delta_ms must be a non-negative integer")
        with self._lock:
            self._monotonic_ms += delta_ms
            if self._wall_utc_ms is not None:
                self._wall_utc_ms += delta_ms
            now = self._monotonic_ms
            due = self._pop_due_waiters_locked(now)
        self._resolve_waiters(due)
        return now

    def set_monotonic_ms(self, ms: int) -> int:
        """Set monotonic time to *ms* (non-decreasing) and wake due waiters."""
        if isinstance(ms, bool) or not isinstance(ms, int):
            raise ValueError("ms must be an integer")
        with self._lock:
            if ms < self._monotonic_ms:
                raise ValueError(f"Monotonic clock cannot move backwards: {ms} < {self._monotonic_ms}")
            self._monotonic_ms = ms
            due = self._pop_due_waiters_locked(ms)
        self._resolve_waiters(due)
        return ms

    async def sleep_until_ms(self, deadline_ms: int) -> None:
        """Wait until synthetic ``monotonic_ms() >= deadline_ms``."""
        loop = asyncio.get_running_loop()
        with self._lock:
            if self._monotonic_ms >= deadline_ms:
                return
            future: asyncio.Future[None] = loop.create_future()
            entry = (deadline_ms, loop, future)
            self._waiters.append(entry)
        try:
            await future
        finally:
            with self._lock:
                try:
                    self._waiters.remove(entry)
                except ValueError:
                    pass

    def _pop_due_waiters_locked(
        self, now_ms: int
    ) -> list[tuple[asyncio.AbstractEventLoop, asyncio.Future[None]]]:
        due: list[tuple[asyncio.AbstractEventLoop, asyncio.Future[None]]] = []
        remaining: list[tuple[int, asyncio.AbstractEventLoop, asyncio.Future[None]]] = []
        for deadline_ms, loop, future in self._waiters:
            if deadline_ms <= now_ms:
                due.append((loop, future))
            else:
                remaining.append((deadline_ms, loop, future))
        self._waiters = remaining
        return due

    @staticmethod
    def _resolve_waiters(waiters: list[tuple[asyncio.AbstractEventLoop, asyncio.Future[None]]]) -> None:
        try:
            running_loop: asyncio.AbstractEventLoop | None = asyncio.get_running_loop()
        except RuntimeError:
            running_loop = None
        for loop, future in waiters:
            if future.done():
                continue
            if running_loop is loop:
                future.set_result(None)
            elif not loop.is_closed():
                loop.call_soon_threadsafe(_set_future_result, future)


def _set_future_result(future: asyncio.Future[None]) -> None:
    if not future.done():
        future.set_result(None)
