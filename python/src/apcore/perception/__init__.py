"""Pure-memory, zero-I/O opt-in runtime perception components (0.35 Core Contracts §6)."""

from apcore.perception.error_history import (
    ErrorEntry,
    ErrorHistory,
    ErrorHistoryObserver,
    compute_fingerprint,
    normalize_message,
)
from apcore.perception.threshold_alert import AlertEvent, ThresholdAlertObserver
from apcore.perception.usage import UsageCollector, UsageObserver, UsageSummary

__all__ = [
    "ErrorEntry",
    "ErrorHistory",
    "ErrorHistoryObserver",
    "compute_fingerprint",
    "normalize_message",
    "UsageSummary",
    "UsageCollector",
    "UsageObserver",
    "AlertEvent",
    "ThresholdAlertObserver",
]
