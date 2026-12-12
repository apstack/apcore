"""Module validation and ID conflict detection for the registry system."""

from __future__ import annotations

import inspect
import re
from dataclasses import dataclass
from enum import StrEnum
from typing import Any

from pydantic import BaseModel

from apcore.errors import ErrorCodes, InvalidInputError

__all__ = [
    "validate_module",
    "validate_module_id",
    "detect_id_conflicts",
    "ConflictResult",
    "ConflictSeverity",
    "ConflictType",
]


MODULE_ID_PATTERN = re.compile(r"^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$")
MAX_MODULE_ID_LENGTH = 192
RESERVED_WORDS = frozenset({"system", "internal", "core", "apcore", "plugin", "schema", "acl"})


def validate_module_id(module_id: str, *, allow_reserved: bool = False) -> None:
    """Validate a module ID against PROTOCOL_SPEC §2.7 in canonical order.

    Order: empty → pattern → length → reserved (first-segment).
    Duplicate detection is the caller's responsibility (it requires registry
    state).

    Args:
        module_id: Candidate module ID to validate.
        allow_reserved: When True, the first-segment reserved word check is
            skipped — used by ``Registry.register_internal`` to allow sys
            modules to use the ``system.*`` prefix. All other validations
            (empty, pattern, length) still apply.

    Raises:
        InvalidInputError: On any validation failure.

    Aligned with ``apcore-typescript._validateModuleId`` and
    ``apcore::registry::registry::validate_module_id``.
    """
    # 1. empty check
    if not isinstance(module_id, str) or not module_id:
        raise InvalidInputError(
            message="module_id must be a non-empty string",
            code=ErrorCodes.INVALID_MODULE_ID,
        )

    # 2. EBNF pattern check
    if not MODULE_ID_PATTERN.fullmatch(module_id):
        raise InvalidInputError(
            f"Invalid module ID: '{module_id}'. Must match pattern: "
            f"{MODULE_ID_PATTERN.pattern} (lowercase, digits, underscores, dots only; no hyphens)",
            code=ErrorCodes.INVALID_MODULE_ID,
        )

    # 3. length check
    if len(module_id) > MAX_MODULE_ID_LENGTH:
        raise InvalidInputError(
            f"Module ID exceeds maximum length of {MAX_MODULE_ID_LENGTH}: {len(module_id)}",
            code=ErrorCodes.INVALID_MODULE_ID,
        )

    # 4. reserved word first-segment check (skipped for register_internal)
    if not allow_reserved:
        first_segment = module_id.split(".")[0]
        if first_segment in RESERVED_WORDS:
            raise InvalidInputError(
                f"Module ID contains reserved word: '{first_segment}'",
                code=ErrorCodes.INVALID_MODULE_ID,
            )


class ConflictSeverity(StrEnum):
    """Severity level for a detected module ID conflict."""

    ERROR = "error"
    WARNING = "warning"


class ConflictType(StrEnum):
    """Category of a detected module ID conflict."""

    DUPLICATE_ID = "duplicate_id"
    RESERVED_WORD = "reserved_word"
    CASE_COLLISION = "case_collision"


@dataclass(frozen=True)
class ConflictResult:
    """Result of an ID conflict check.

    Use :class:`ConflictType` and :class:`ConflictSeverity` members to compare
    ``type`` and ``severity`` values (e.g. ``result.severity == ConflictSeverity.ERROR``).
    """

    type: str  # one of the ConflictType values
    severity: str  # one of the ConflictSeverity values
    message: str


def detect_id_conflicts(
    new_id: str,
    existing_ids: set[str],
    reserved_words: frozenset[str],
    *,
    lowercase_map: dict[str, str] | None = None,
) -> ConflictResult | None:
    """Check if a new module ID conflicts with existing IDs or reserved words (Algorithm A03).

    Steps:
        1. Exact duplicate detection.
        2. Reserved word detection (first segment).
        3. Case collision detection.
    """
    if new_id in existing_ids:
        return ConflictResult(
            type=ConflictType.DUPLICATE_ID,
            severity=ConflictSeverity.ERROR,
            message=f"Module ID '{new_id}' is already registered",
        )

    first_segment = new_id.split(".")[0]
    if first_segment in reserved_words:
        return ConflictResult(
            type=ConflictType.RESERVED_WORD,
            severity=ConflictSeverity.ERROR,
            message=f"Module ID '{new_id}' contains reserved word '{first_segment}'",
        )

    normalized_new = new_id.lower()
    if lowercase_map is not None:
        if normalized_new in lowercase_map and lowercase_map[normalized_new] != new_id:
            existing = lowercase_map[normalized_new]
            return ConflictResult(
                type=ConflictType.CASE_COLLISION,
                severity=ConflictSeverity.WARNING,
                message=f"Module ID '{new_id}' has a case collision with existing '{existing}'",
            )
    else:
        for existing_id in existing_ids:
            if existing_id.lower() == normalized_new and existing_id != new_id:
                return ConflictResult(
                    type=ConflictType.CASE_COLLISION,
                    severity=ConflictSeverity.WARNING,
                    message=f"Module ID '{new_id}' has a case collision with existing '{existing_id}'",
                )

    return None


def validate_module(module_or_class: type | Any, *, programmatic: bool = False) -> list[str]:
    """Validate that a module class implements the required module interface.

    Discovery validates the class. Programmatic registration validates the
    supplied instance and permits explicitly permissive and JSON schemas.
    Returns a list of validation error strings. Empty list means valid.
    """
    subject = module_or_class if programmatic or inspect.isclass(module_or_class) else type(module_or_class)
    errors: list[str] = []

    missing = object()
    for attr in ("input_schema", "output_schema"):
        schema = getattr(subject, attr, missing)
        if inspect.isclass(schema) and issubclass(schema, BaseModel):
            continue
        if programmatic and (
            schema is None
            or isinstance(schema, dict)
            or (
                callable(getattr(schema, "model_json_schema", None))
                and callable(getattr(schema, "model_validate", None))
            )
        ):
            continue
        requirement = "a JSON Schema object or a BaseModel subclass" if programmatic else "a BaseModel subclass"
        errors.append(f"Missing or invalid {attr}: must be {requirement}")

    # Check description
    description = getattr(subject, "description", None)
    if not programmatic and (not description or not isinstance(description, str)):
        errors.append("Missing or empty description")

    # Check execute
    execute = getattr(subject, "execute", None)
    if execute is None or not callable(execute):
        errors.append("Missing execute method")

    return errors
