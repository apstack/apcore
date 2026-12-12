"""Dependency-free Core observation callback seam (0.35 Core Decoupling).

Provides a lightweight, pure-memory observer interface for ``Registry`` and
``Executor`` lifecycle notifications without importing ``EventEmitter`` or
any external event-bus subsystem.
"""

from __future__ import annotations

import logging
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from typing import Any

__all__ = ["ObservationEvent", "Observer", "ObserverRegistry"]

logger = logging.getLogger(__name__)


@dataclass(frozen=True)
class ObservationEvent:
    """Lightweight in-memory observation event emitted by Core primitives."""

    event_type: str
    module_id: str | None = None
    payload: dict[str, Any] = field(default_factory=dict)
    monotonic_ms: int = field(default_factory=lambda: int(time.monotonic() * 1000))
    severity: str | None = None


Observer = Callable[[ObservationEvent], None]


class ObserverRegistry:
    """Thread-safe, fail-safe collection of synchronous Core observers.

    Snapshots listeners before notification so observer registration or removal
    during a callback never mutates the iterated tuple, and catches observer
    exceptions so telemetry failures never disrupt Core execution or registry
    state transitions.
    """

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._observers: list[Observer] = []

    def add(self, observer: Observer) -> None:
        """Register an observer callback (idempotent by object identity)."""
        if not callable(observer):
            raise TypeError("Observer must be callable")
        with self._lock:
            if not any(existing is observer for existing in self._observers):
                self._observers.append(observer)

    def remove(self, observer: Observer) -> bool:
        """Remove a previously registered observer callback by object identity."""
        with self._lock:
            for idx, existing in enumerate(self._observers):
                if existing is observer:
                    del self._observers[idx]
                    return True
            return False

    def clear(self) -> None:
        """Remove all observers."""
        with self._lock:
            self._observers.clear()

    def count(self) -> int:
        """Return the number of active observers."""
        with self._lock:
            return len(self._observers)

    def notify(self, event: ObservationEvent) -> None:
        """Deliver *event* to all active observers, isolating failures."""
        with self._lock:
            snapshot = tuple(self._observers)
        for observer in snapshot:
            try:
                observer(event)
            except Exception as exc:  # pragma: no cover - defensive isolation
                logger.warning("Core observer failed for event '%s': %s", event.event_type, exc)
