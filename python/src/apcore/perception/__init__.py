"""Pure-memory, zero-I/O opt-in runtime perception components (0.35 Core Contracts §6)."""

from apcore.perception.error_history import (
    ErrorEntry,
    ErrorHistory,
    ErrorHistoryMiddleware,
    compute_fingerprint,
    normalize_message,
)
from apcore.perception.threshold_alert import AlertEvent, ThresholdAlertMiddleware
from apcore.perception.usage import UsageCollector, UsageMiddleware, UsageSummary

__all__ = [
    "ErrorEntry",
    "ErrorHistory",
    "ErrorHistoryMiddleware",
    "compute_fingerprint",
    "normalize_message",
    "UsageSummary",
    "UsageCollector",
    "UsageMiddleware",
    "AlertEvent",
    "ThresholdAlertMiddleware",
]
