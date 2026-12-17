"""Pure-memory ThresholdAlertObserver with hysteresis and callback delivery."""

from __future__ import annotations

import threading
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, Literal

from apcore.clock import Clock
from apcore.perception.usage import UsageCollector
from apcore.resources import Observer

__all__ = [
    "AlertEvent",
    "ThresholdAlertObserver",
]


@dataclass(frozen=True)
class AlertEvent:
    """Structured alert emitted when a module crosses a configured threshold."""

    module_id: str
    metric: Literal["error_rate", "avg_latency_ms"]
    value: float
    threshold: float
    total_calls: int
    timestamp_ms: int


class ThresholdAlertObserver(Observer):
    """Hysteresis threshold alert observer (zero MetricsCollector / EventEmitter deps).

    Reads windowed statistics from a pure-memory :class:`UsageCollector` (or an
    internal bounded collector if none is injected) and invokes ``on_alert`` when
    a threshold is breached. Suppresses repeated alerts until the metric recovers
    below ``clear_threshold``.
    """

    def __init__(
        self,
        *,
        on_alert: Callable[[AlertEvent], None],
        collector: UsageCollector | None = None,
        error_rate_threshold: float = 0.5,
        clear_threshold: float | None = None,
        latency_threshold_ms: float | None = None,
        latency_clear_ms: float | None = None,
        min_calls: int = 5,
        max_modules: int = 10_000,
        clock: Clock | None = None,
    ) -> None:
        if not 0.0 <= error_rate_threshold <= 1.0:
            raise ValueError("error_rate_threshold must be between 0.0 and 1.0")
        effective_clear = clear_threshold if clear_threshold is not None else error_rate_threshold * 0.5
        if effective_clear > error_rate_threshold:
            raise ValueError("clear_threshold must be <= error_rate_threshold")
        self._on_alert = on_alert
        self._collector = collector if collector is not None else UsageCollector(clock=clock)
        self._clock = clock if clock is not None else self._collector._clock
        self._owns_collector = collector is None
        self._error_rate_threshold = error_rate_threshold
        self._clear_threshold = effective_clear
        self._latency_threshold_ms = latency_threshold_ms
        self._latency_clear_ms = (
            latency_clear_ms
            if latency_clear_ms is not None
            else (latency_threshold_ms * 0.5 if latency_threshold_ms is not None else None)
        )
        self._min_calls = max(1, min_calls)
        self._max_modules = max(1, max_modules)
        self._lock = threading.Lock()
        self._active_alerts: dict[str, set[str]] = {}

    def record_outcome(self, module_id: str, *, is_error: bool, duration_ms: float = 0.0) -> None:
        """Record an outcome directly and evaluate alert thresholds."""
        if self._owns_collector:
            self._collector.record_call(module_id, is_error=is_error, duration_ms=duration_ms)
        self.evaluate(module_id)

    def evaluate(self, module_id: str) -> None:
        """Evaluate current windowed metrics for *module_id* and fire callback on transitions."""
        summary = self._collector.summary(module_id)
        if summary.total_calls < self._min_calls:
            return
        now_ms = self._clock.monotonic_ms()
        events: list[AlertEvent] = []
        with self._lock:
            active = self._active_alerts.get(module_id, set())
            if "error_rate" not in active and summary.error_rate >= self._error_rate_threshold:
                active.add("error_rate")
                events.append(
                    AlertEvent(
                        module_id=module_id,
                        metric="error_rate",
                        value=summary.error_rate,
                        threshold=self._error_rate_threshold,
                        total_calls=summary.total_calls,
                        timestamp_ms=now_ms,
                    )
                )
            elif "error_rate" in active and summary.error_rate <= self._clear_threshold:
                active.remove("error_rate")

            if self._latency_threshold_ms is not None and self._latency_clear_ms is not None:
                if "avg_latency_ms" not in active and summary.avg_latency_ms >= self._latency_threshold_ms:
                    active.add("avg_latency_ms")
                    events.append(
                        AlertEvent(
                            module_id=module_id,
                            metric="avg_latency_ms",
                            value=summary.avg_latency_ms,
                            threshold=self._latency_threshold_ms,
                            total_calls=summary.total_calls,
                            timestamp_ms=now_ms,
                        )
                    )
                elif "avg_latency_ms" in active and summary.avg_latency_ms <= self._latency_clear_ms:
                    active.remove("avg_latency_ms")

            if active:
                if module_id not in self._active_alerts and len(self._active_alerts) >= self._max_modules:
                    del self._active_alerts[next(iter(self._active_alerts))]
                self._active_alerts[module_id] = active
            else:
                self._active_alerts.pop(module_id, None)

        for event in events:
            try:
                self._on_alert(event)
            except Exception:
                continue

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
        self.record_outcome(module_id, is_error=is_error, duration_ms=duration)
