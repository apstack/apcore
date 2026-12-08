"""Pure-memory ThresholdAlertMiddleware with hysteresis and callback delivery."""

from __future__ import annotations

import threading
import time
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, Literal

from apcore.middleware.base import Middleware
from apcore.perception.usage import UsageCollector

__all__ = [
    "AlertEvent",
    "ThresholdAlertMiddleware",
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


class ThresholdAlertMiddleware(Middleware):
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
    ) -> None:
        if not 0.0 <= error_rate_threshold <= 1.0:
            raise ValueError("error_rate_threshold must be between 0.0 and 1.0")
        effective_clear = clear_threshold if clear_threshold is not None else error_rate_threshold * 0.5
        if effective_clear > error_rate_threshold:
            raise ValueError("clear_threshold must be <= error_rate_threshold")
        self._on_alert = on_alert
        self._collector = collector if collector is not None else UsageCollector()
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
        self._active_alerts: dict[tuple[str, str], None] = {}
        self._starts: dict[int, int] = {}

    def _mark_active(self, key: tuple[str, str]) -> None:
        while len(self._active_alerts) >= self._max_modules and key not in self._active_alerts:
            oldest = next(iter(self._active_alerts))
            del self._active_alerts[oldest]
        self._active_alerts[key] = None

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
        now_ms = time.monotonic_ns() // 1_000_000
        events: list[AlertEvent] = []
        with self._lock:
            err_key = (module_id, "error_rate")
            if err_key not in self._active_alerts and summary.error_rate >= self._error_rate_threshold:
                self._mark_active(err_key)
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
            elif err_key in self._active_alerts and summary.error_rate <= self._clear_threshold:
                self._active_alerts.pop(err_key, None)

            if self._latency_threshold_ms is not None and self._latency_clear_ms is not None:
                lat_key = (module_id, "avg_latency_ms")
                if lat_key not in self._active_alerts and summary.avg_latency_ms >= self._latency_threshold_ms:
                    self._mark_active(lat_key)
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
                elif lat_key in self._active_alerts and summary.avg_latency_ms <= self._latency_clear_ms:
                    self._active_alerts.pop(lat_key, None)

        for event in events:
            self._on_alert(event)

    def before(self, module_id: str, inputs: dict[str, Any], context: Any) -> dict[str, Any] | None:
        del module_id, inputs
        with self._lock:
            self._starts[id(context)] = time.monotonic_ns() // 1_000_000
        return None

    def after(
        self,
        module_id: str,
        inputs: dict[str, Any],
        output: dict[str, Any],
        context: Any,
    ) -> dict[str, Any] | None:
        del inputs, output
        duration = self._pop_duration(context)
        self.record_outcome(module_id, is_error=False, duration_ms=duration)
        return None

    def on_error(
        self,
        module_id: str,
        inputs: dict[str, Any],
        error: Exception,
        context: Any,
    ) -> Any:
        del inputs, error
        duration = self._pop_duration(context)
        self.record_outcome(module_id, is_error=True, duration_ms=duration)
        return None

    def _pop_duration(self, context: Any) -> float:
        data = getattr(context, "data", None)
        if isinstance(data, dict):
            gov_dur = data.get("_apcore.governed.duration_ms")
            if isinstance(gov_dur, (int, float)) and not isinstance(gov_dur, bool):
                return float(max(0.0, float(gov_dur)))
        now_ms = time.monotonic_ns() // 1_000_000
        with self._lock:
            start_ms = self._starts.pop(id(context), now_ms)
        return float(max(0, now_ms - start_ms))
