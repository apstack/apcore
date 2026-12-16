"""Pure-memory bounded windowed UsageCollector (zero StorageBackend/UsageExporter/Prometheus)."""

from __future__ import annotations

import threading
from collections import deque
from dataclasses import dataclass
from typing import Any

from apcore.clock import Clock, SystemClock
from apcore.resources import Observer

__all__ = [
    "UsageSummary",
    "UsageCollector",
    "UsageObserver",
]


@dataclass(frozen=True)
class UsageSummary:
    """Bounded pure-memory usage summary for a module or aggregate."""

    total_calls: int
    error_count: int
    error_rate: float
    avg_latency_ms: float


class UsageCollector:
    """Thread-safe pure-memory sliding-window usage collector."""

    def __init__(
        self, max_samples: int = 10_000, window_ms: int | None = None, *, clock: Clock | None = None
    ) -> None:
        if max_samples <= 0:
            raise ValueError("max_samples must be a positive integer")
        self._max_samples = max_samples
        self._window_ms = window_ms
        self._clock = clock if clock is not None else SystemClock()
        self._lock = threading.Lock()
        # Each sample: (timestamp_ms, module_id, is_error, duration_ms)
        self._samples: deque[tuple[int, str, bool, float]] = deque(maxlen=max_samples)

    def record_call(
        self,
        module_id: str,
        *,
        is_error: bool = False,
        duration_ms: float = 0.0,
        now_ms: int | None = None,
    ) -> None:
        """Record a single invocation outcome and duration."""
        ts = now_ms if now_ms is not None else self._clock.monotonic_ms()
        with self._lock:
            self._samples.append((ts, module_id, is_error, float(duration_ms)))
            self._prune_locked(ts)

    def summary(self, module_id: str | None = None, *, now_ms: int | None = None) -> UsageSummary:
        """Return bounded windowed call/error/latency statistics."""
        ts = now_ms if now_ms is not None else self._clock.monotonic_ms()
        with self._lock:
            self._prune_locked(ts)
            selected = [s for s in self._samples if module_id is None or s[1] == module_id]
        total = len(selected)
        if total == 0:
            return UsageSummary(total_calls=0, error_count=0, error_rate=0.0, avg_latency_ms=0.0)
        errors = sum(1 for s in selected if s[2])
        avg_lat = sum(s[3] for s in selected) / total
        return UsageSummary(
            total_calls=total,
            error_count=errors,
            error_rate=errors / total,
            avg_latency_ms=avg_lat,
        )

    def clear(self) -> None:
        with self._lock:
            self._samples.clear()

    def _prune_locked(self, now_ms: int) -> None:
        if self._window_ms is None:
            return
        cutoff = now_ms - self._window_ms
        while self._samples and self._samples[0][0] < cutoff:
            self._samples.popleft()


class UsageObserver(Observer):
    """Step 11 read-only observer feeding pure-memory UsageCollector."""

    def __init__(self, collector: UsageCollector) -> None:
        self._collector = collector

    def observe(self, redacted_outcome: Any) -> None:
        if not isinstance(redacted_outcome, dict):
            return
        module_id = str(redacted_outcome.get("module_id", ""))
        if not module_id:
            return
        is_error = (
            redacted_outcome.get("module_outcome") != "ok"
            or redacted_outcome.get("error_code") is not None
        )
        duration = float(redacted_outcome.get("duration_ms") or 0.0)
        self._collector.record_call(module_id, is_error=is_error, duration_ms=duration)
