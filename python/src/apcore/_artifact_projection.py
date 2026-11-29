"""Safe projection of direct output fields that declare a Core ArtifactRef."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from pydantic import ValidationError

if TYPE_CHECKING:
    from apcore.artifacts import ArtifactRef

_ASSERTIONS = frozenset({"x-artifact-ref", "x-media-types", "x-max-bytes"})
_DIRECT_FIELD_KEYS = _ASSERTIONS | {
    "type",
    "title",
    "description",
    "x-sensitive",
}
_ROOT_APPLICATORS = frozenset(
    {
        "$ref",
        "$dynamicRef",
        "$recursiveRef",
        "allOf",
        "anyOf",
        "oneOf",
        "if",
        "then",
        "else",
        "dependentSchemas",
        "dependencies",
        "patternProperties",
    }
)


def is_direct_artifact_reference(root: dict[str, Any], field: dict[str, Any]) -> bool:
    """Reject ambiguous declarations before exposing a host-issued link."""
    return (
        root.get("type") == "object"
        and not root.get("x-sensitive")
        and _ROOT_APPLICATORS.isdisjoint(root)
        and not field.get("x-sensitive")
        and field.get("type") in (None, "object")
        and not _ASSERTIONS.isdisjoint(field)
        and all(key in _DIRECT_FIELD_KEYS or key.startswith("x-") for key in field)
    )


def parse_artifact_reference(value: Any, field: dict[str, Any]) -> ArtifactRef | None:
    """Validate the final field value against its declared media limits."""
    from apcore.artifacts import ArtifactRef

    from apcore.schema.hardening import validate_schema_dict

    try:
        if validate_schema_dict(value, field).valid:
            return ArtifactRef.model_validate(value)
    except ValidationError:
        pass
    return None
