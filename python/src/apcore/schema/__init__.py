"""apcore schema system -- public API.

Re-exports all public classes, functions, and types from schema submodules.

Example usage::

    from apcore.schema import SchemaValidator, SchemaExporter
    from apcore.schema import to_strict_schema, merge_annotations
"""

from __future__ import annotations

from apcore.schema.annotations import (
    governance_union,
    merge_annotations,
    merge_examples,
    merge_metadata,
)
from apcore.schema.exporter import SchemaExporter
from apcore.schema.model import SchemaModelCompiler
from apcore.schema.ref_resolver import InMemoryRefResolver
from apcore.schema.strict import to_strict_schema
from apcore.schema.types import (
    LLMExtensions,
    ResolvedSchema,
    SchemaDefinition,
    SchemaStrategy,
    SchemaValidationErrorDetail,
    SchemaValidationResult,
)
from apcore.schema.validator import SchemaValidator

__all__ = [
    "SchemaStrategy",
    "SchemaDefinition",
    "ResolvedSchema",
    "SchemaValidationResult",
    "SchemaValidationErrorDetail",
    "LLMExtensions",
    "InMemoryRefResolver",
    "SchemaValidator",
    "SchemaExporter",
    "SchemaModelCompiler",
    "to_strict_schema",
    "governance_union",
    "merge_annotations",
    "merge_examples",
    "merge_metadata",
]
