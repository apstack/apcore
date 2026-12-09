"""ID conflict detection (Algorithm A03).

Compatibility re-export: conflict checks now live in :mod:`apcore.registry.validation`.
"""

from __future__ import annotations

from apcore.registry.validation import (
    ConflictResult,
    ConflictSeverity,
    ConflictType,
    detect_id_conflicts,
)

__all__ = ["detect_id_conflicts", "ConflictResult", "ConflictSeverity", "ConflictType"]
