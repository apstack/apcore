"""Helpers shared by the fixed governed invocation path.

These were previously hosted in the editable pipeline module. They describe a
module invocation, not a pipeline step: payload validation, the declared
per-module timeout, and the ``requires_approval`` annotation read.
"""

from __future__ import annotations

import json
from typing import Any

import pydantic

from apcore.errors import (
    InvalidInputError,
    ModuleError,
    ModuleExecuteError,
    ModuleTimeoutError,
    SchemaValidationError,
)
from apcore.module import ModuleAnnotations
from apcore.schema.types import _validation_failure_message
from apcore.schema.validator import _validate_strict_model

__all__ = [
    "_read_module_timeout_ms",
    "_requires_approval",
    "_validate_module_payload",
]


def _validate_module_payload(
    schema: type[pydantic.BaseModel], data: dict[str, Any], direction: str, *, module_id: str
) -> Any:
    """Apply strict validation to a JSON value or an existing native value."""
    try:
        validate_json = getattr(schema, "model_validate_json", None)
        if callable(validate_json):
            try:
                encoded = json.dumps(data)
            except (TypeError, ValueError):
                # Native values without a JSON representation use strict native validation.
                pass
            else:
                return _validate_strict_model(schema, encoded, json_mode=True)
        return _validate_strict_model(schema, data, json_mode=False)
    except (pydantic.ValidationError, SchemaValidationError) as error:
        errors = (
            _convert_validation_errors(error)
            if isinstance(error, pydantic.ValidationError)
            else error.details.get("errors", [])
        )
        failure: ModuleError = SchemaValidationError(message=f"{direction} validation failed", errors=errors)
        if isinstance(error, pydantic.ValidationError):
            failure.validator_cause = error
    except ModuleError:
        raise
    except Exception as error:
        guidance = "Inspect the module's schema validator and its dependencies."
        if isinstance(error, TimeoutError):
            # The callback timed out independently of the framework's configured deadline.
            failure = ModuleTimeoutError(
                module_id=module_id, timeout_ms=0, message=f"{direction} validator timed out", ai_guidance=guidance
            )
        else:
            failure = ModuleExecuteError(
                module_id=module_id, message=f"{direction} validator failed", ai_guidance=guidance, user_fixable=False
            )
        failure.validator_cause = error
    # Raise outside the handler so the original exception is absent from normal tracebacks.
    raise failure


def _convert_validation_errors(error: pydantic.ValidationError) -> list[dict[str, Any]]:
    """Convert native validator failures to canonical JSON Schema details."""
    keywords = {
        "missing": "required",
        "literal_error": "enum",
        "enum": "enum",
        "greater_than_equal": "minimum",
        "greater_than": "exclusiveMinimum",
        "less_than_equal": "maximum",
        "less_than": "exclusiveMaximum",
        "string_too_short": "minLength",
        "string_too_long": "maxLength",
        "too_short": "minItems",
        "too_long": "maxItems",
        "string_pattern_mismatch": "pattern",
        "multiple_of": "multipleOf",
        "extra_forbidden": "additionalProperties",
    }
    results = []
    for item in error.errors(include_input=False, include_context=False):
        kind = item["type"]
        location = item["loc"][:-1] if kind in {"missing", "extra_forbidden"} else item["loc"]
        path = "".join("/" + str(part).replace("~", "~0").replace("/", "~1") for part in location)
        keyword = keywords.get(
            kind, "type" if kind.endswith(("_type", "_parsing")) or kind == "is_instance_of" else "format"
        )
        results.append({"path": path, "keyword": keyword, "message": _validation_failure_message(keyword, kind)})
    return results


def _read_module_timeout_ms(module: Any, module_id: str) -> int | None:
    """Read a module's declared per-module timeout in milliseconds, or None.

    The declaration lives at ``resources.timeout`` (PROTOCOL_SPEC §5.2,
    ``docs/features/core-executor.md`` §Timeout Specification). Three spellings
    are accepted, matching how each SDK's descriptor stores it:

    * ``module.resources["timeout"]`` — the direct attribute;
    * ``module.annotations.extra["resources"]["timeout"]`` — where
      ``ModuleAnnotations.from_dict`` files a non-canonical top-level key;
    * ``module.annotations["resources"]["timeout"]`` — a raw dict annotations
      block.

    Returns None when nothing is declared or the value is not a real number, so
    the caller falls back to the default. ``bool`` is excluded on purpose: it
    subclasses ``int`` in Python, and ``True`` must not become a 1 ms timeout.

    Raises:
        InvalidInputError: When a declared timeout is negative.
    """

    def read_number(value: Any) -> int | float | None:
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            return None
        if value != value or value in (float("inf"), float("-inf")):  # NaN / infinity
            return None
        if value < 0:
            raise InvalidInputError(
                message=f"Module '{module_id}' declares a negative timeout: {value}",
                code="GENERAL_INVALID_INPUT",
            )
        return value

    def read_resources(resources: Any) -> int | float | None:
        if isinstance(resources, dict):
            return read_number(resources.get("timeout"))
        if resources is not None:
            return read_number(getattr(resources, "timeout", None))
        return None

    declared = read_resources(getattr(module, "resources", None))

    if declared is None:
        annotations = getattr(module, "annotations", None)
        if isinstance(annotations, ModuleAnnotations):
            declared = read_resources(annotations.extra.get("resources"))
        elif isinstance(annotations, dict):
            declared = read_resources(annotations.get("resources"))
        elif annotations is not None:
            extra = getattr(annotations, "extra", None)
            if isinstance(extra, dict):
                declared = read_resources(extra.get("resources"))

    return None if declared is None else int(declared)


def _requires_approval(annotations: Any) -> bool:
    """Read ``requires_approval`` off an annotations value (dataclass or dict)."""
    if annotations is None:
        return False
    if isinstance(annotations, ModuleAnnotations):
        return annotations.requires_approval
    if isinstance(annotations, dict):
        return bool(annotations.get("requires_approval", False))
    return False
