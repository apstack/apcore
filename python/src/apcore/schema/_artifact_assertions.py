"""Lower opt-in artifact keywords to standard JSON Schema assertions."""

from __future__ import annotations

from collections.abc import Iterator
from copy import copy
from typing import Any

from apcore.artifacts import _ID_PATTERN, _MAX_SIZE, _MEDIA_PATTERN, _is_canonical_media_type, _json_integer
from apcore.errors import SchemaParseError

_KEYWORDS = {"x-artifact-ref", "x-media-types", "x-max-bytes"}
_DIALECT = "https://json-schema.org/draft/2020-12/schema"
_SINGLE = (
    "items",
    "additionalItems",
    "contains",
    "additionalProperties",
    "unevaluatedProperties",
    "unevaluatedItems",
    "propertyNames",
    "not",
    "if",
    "then",
    "else",
    "contentSchema",
)
_MAP = ("properties", "patternProperties", "$defs", "definitions", "dependentSchemas", "dependencies")
_ARRAY = ("allOf", "anyOf", "oneOf", "prefixItems")


def _children(node: dict[str, Any]) -> Iterator[tuple[str, str | int | None, dict[str, Any]]]:
    for key in _SINGLE:
        child = node.get(key)
        if isinstance(child, dict):
            yield key, None, child
    for key in _MAP:
        children = node.get(key)
        if isinstance(children, dict):
            for name, child in children.items():
                if isinstance(child, dict):
                    yield key, name, child
    for key in (*_ARRAY, "items"):
        children = node.get(key)
        if isinstance(children, list):
            for index, child in enumerate(children):
                if isinstance(child, dict):
                    yield key, index, child


def _schema_nodes(schema: dict[str, Any]) -> Iterator[tuple[dict[str, Any], bool]]:
    """Visit schema positions only, including unreferenced local definitions."""
    pending = [(schema, True)]
    visited: set[tuple[int, bool]] = set()
    while pending:
        node, current = pending.pop()
        if "$schema" in node:
            dialect = node["$schema"]
            current = current and dialect in (_DIALECT, _DIALECT + "#")
        key = (id(node), current)
        if key in visited:
            continue
        visited.add(key)
        yield node, current
        pending.extend((child, current) for _, _, child in _children(node))


def _copy_schema_nodes(nodes: list[dict[str, Any]]) -> dict[int, dict[str, Any]]:
    # A dict can be shared between a schema position and a data keyword in a
    # YAML anchor or Python literal. Clone schema positions independently.
    copies = {id(node): dict(node) for node in nodes}
    for node in nodes:
        replacement = copies[id(node)]
        for key, location, child in _children(node):
            if location is None:
                replacement[key] = copies[id(child)]
            else:
                if replacement[key] is node[key]:
                    replacement[key] = copy(node[key])
                replacement[key][location] = copies[id(child)]
    return copies


def _assertion(node: dict[str, Any]) -> dict[str, Any]:
    if node.get("x-artifact-ref", True) is not True:
        raise SchemaParseError("The x-artifact-ref declaration must be true")
    media_type: dict[str, Any] = {
        "type": "string",
        "pattern": _MEDIA_PATTERN,
        # ECMAScript's `$` can also match before a trailing line terminator.
        "not": {"pattern": r"[^a-z0-9!#$&^_.+/-]"},
    }
    if "x-media-types" in node:
        types = node["x-media-types"]
        if (
            not isinstance(types, list)
            or not types
            or not all(_is_canonical_media_type(item) for item in types)
            or len(types) != len(set(types))
        ):
            raise SchemaParseError("The x-media-types declaration requires unique canonical media types")
        media_type["enum"] = list(types)
    limit = _json_integer(node.get("x-max-bytes", _MAX_SIZE))
    if type(limit) is not int or not 0 <= limit <= _MAX_SIZE:
        raise SchemaParseError("The x-max-bytes declaration requires a nonnegative safe integer")
    return {
        "type": "object",
        "required": ["id", "media_type", "size_bytes"],
        "additionalProperties": False,
        "properties": {
            "id": {"type": "string", "pattern": _ID_PATTERN, "not": {"pattern": r"[^A-Za-z0-9_-]"}},
            "media_type": media_type,
            "size_bytes": {"type": "integer", "minimum": 0, "maximum": limit},
        },
    }


def lower_artifact_assertions(schema: dict[str, Any]) -> dict[str, Any] | None:
    """Return a validation-only copy for an opted-in schema, or no replacement."""
    if not isinstance(schema, dict):
        return None
    tagged = []
    nodes = []
    for node, current in _schema_nodes(schema):
        nodes.append(node)
        if not _KEYWORDS.isdisjoint(node):
            if not current:
                raise SchemaParseError("Artifact assertions require JSON Schema Draft 2020-12")
            tagged.append(node)
    if not tagged:
        return None

    copies = _copy_schema_nodes(nodes)
    for node in tagged:
        replacement = copies[id(node)]
        conjuncts = replacement.get("allOf", [])
        if not isinstance(conjuncts, list) or ("allOf" in replacement and not conjuncts):
            raise SchemaParseError("Artifact assertions require allOf to contain schema objects")
        replacement["allOf"] = [*conjuncts, _assertion(node)]
    return copies[id(schema)]
