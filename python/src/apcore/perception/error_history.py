"""Pure-memory bounded ErrorHistory with oldest-first eviction and fingerprinting."""

from __future__ import annotations

import hashlib
import re
import threading
from collections import OrderedDict
from dataclasses import dataclass
from typing import Any

from apcore.clock import Clock, SystemClock
from apcore.resources import Observer

__all__ = [
    "ErrorEntry",
    "ErrorHistory",
    "ErrorHistoryObserver",
    "normalize_message",
    "compute_fingerprint",
]


def normalize_message(msg: str) -> str:
    """Canonical 5-step normalization for cross-language error fingerprinting."""
    msg = re.sub(
        r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}",
        "<UUID>",
        msg,
    )
    msg = re.sub(
        r"\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?)?",
        "<TIMESTAMP>",
        msg,
    )
    msg = re.sub(r"\b\d{4,}\b", "<ID>", msg)
    return msg.strip().lower()


def compute_fingerprint(error_code: str, module_id: str, message: str) -> str:
    """Compute SHA-256(error_code:module_id:normalize_message(message))."""
    raw = f"{error_code}:{module_id}:{normalize_message(message)}"
    return hashlib.sha256(raw.encode("utf-8")).hexdigest()


@dataclass
class ErrorEntry:
    """Aggregated error record keyed by canonical fingerprint."""

    fingerprint: str
    error_code: str
    module_id: str
    message: str
    count: int
    first_seen_ms: int
    last_seen_ms: int


class ErrorHistory:
    """Thread-safe bounded pure-memory error buffer (zero StorageBackend/I/O)."""

    def __init__(self, max_entries: int = 1000, *, clock: Clock | None = None) -> None:
        if max_entries <= 0:
            raise ValueError("max_entries must be a positive integer")
        self._max_entries = max_entries
        self._clock = clock if clock is not None else SystemClock()
        self._lock = threading.Lock()
        self._entries: OrderedDict[str, ErrorEntry] = OrderedDict()

    @property
    def max_entries(self) -> int:
        return self._max_entries

    def record(
        self,
        error_code: str,
        module_id: str,
        message: str,
        *,
        now_ms: int | None = None,
    ) -> ErrorEntry:
        """Record an error occurrence, deduplicating by fingerprint and evicting oldest."""
        ts = now_ms if now_ms is not None else self._clock.monotonic_ms()
        fp = compute_fingerprint(error_code, module_id, message)
        with self._lock:
            existing = self._entries.get(fp)
            if existing is not None:
                existing.count += 1
                existing.last_seen_ms = ts
                self._entries.move_to_end(fp)
                return existing
            while len(self._entries) >= self._max_entries:
                self._entries.popitem(last=False)
            entry = ErrorEntry(
                fingerprint=fp,
                error_code=error_code,
                module_id=module_id,
                message=message,
                count=1,
                first_seen_ms=ts,
                last_seen_ms=ts,
            )
            self._entries[fp] = entry
            return entry

    def entries(self) -> list[ErrorEntry]:
        """Return a snapshot of retained entries ordered oldest to newest."""
        with self._lock:
            return list(self._entries.values())

    def top(self, limit: int = 10) -> list[ErrorEntry]:
        """Return up to *limit* entries sorted by descending count."""
        with self._lock:
            return sorted(self._entries.values(), key=lambda e: (-e.count, -e.last_seen_ms))[:limit]

    def clear(self) -> None:
        with self._lock:
            self._entries.clear()

    def __len__(self) -> int:
        with self._lock:
            return len(self._entries)


class ErrorHistoryObserver(Observer):
    """Step 11 read-only observer recording module errors into pure-memory ErrorHistory."""

    def __init__(self, history: ErrorHistory) -> None:
        self._history = history

    def observe(self, redacted_outcome: Any) -> None:
        if not isinstance(redacted_outcome, dict):
            return
        error_code = redacted_outcome.get("error_code")
        module_outcome = redacted_outcome.get("module_outcome")
        if error_code is None and module_outcome != "error":
            return
        module_id = str(redacted_outcome.get("module_id", ""))
        if not module_id:
            return
        code = str(error_code or "MODULE_EXECUTE_ERROR")
        message = str(redacted_outcome.get("error_message") or code)
        self._history.record(code, module_id, message)
