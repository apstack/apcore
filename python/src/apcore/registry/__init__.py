"""In-memory module registry, validation and descriptors."""

from __future__ import annotations

from apcore.registry.validation import ConflictResult, detect_id_conflicts
from apcore.registry.registry import (
    DEFAULT_MODULE_VERSION,
    EPHEMERAL_NAMESPACE_PREFIX,
    MAX_MODULE_ID_LENGTH,
    MODULE_ID_PATTERN,
    REGISTRY_EVENTS,
    RESERVED_WORDS,
    GenerationHandle,
    Registry,
    ReloadReservation,
)
from apcore.registry.types import DependencyInfo, ModuleDescriptor
from apcore.registry.validation import validate_module

__all__ = [
    "ConflictResult",
    "DEFAULT_MODULE_VERSION",
    "DependencyInfo",
    "EPHEMERAL_NAMESPACE_PREFIX",
    "GenerationHandle",
    "MAX_MODULE_ID_LENGTH",
    "MODULE_ID_PATTERN",
    "ModuleDescriptor",
    "REGISTRY_EVENTS",
    "RESERVED_WORDS",
    "Registry",
    "ReloadReservation",
    "detect_id_conflicts",
    "validate_module",
]
