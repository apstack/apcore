"""Edge case and integration tests for the schema system."""

from __future__ import annotations

from typing import Any

import pytest

from apcore.errors import SchemaNotFoundError
from apcore.schema import SchemaValidator
from apcore.schema.model import SchemaModelCompiler
from apcore.schema.ref_resolver import InMemoryRefResolver


# === Empty and minimal schemas ===




# === $ref edge cases ===


class TestRefEdgeCases:
    def test_ref_with_sibling_description(self) -> None:
        """$ref alongside sibling keys merges correctly via RefResolver."""

        schema = {
            "type": "object",
            "properties": {
                "address": {
                    "$ref": "#/definitions/Address",
                    "description": "Overridden description",
                },
            },
            "definitions": {
                "Address": {
                    "type": "object",
                    "properties": {"city": {"type": "string"}},
                    "description": "Original description",
                },
            },
        }
        resolver = InMemoryRefResolver()
        resolved = resolver.resolve(schema)
        addr = resolved["properties"]["address"]
        assert addr["description"] == "Overridden description"
        assert "city" in addr["properties"]


# === Type system edge cases ===


class TestTypeEdgeCases:

    def test_nullable_type_array(self) -> None:
        """type: ["string", "null"] generates Optional[str] model field."""
        schema: dict[str, Any] = {
            "type": "object",
            "properties": {
                "value": {"type": ["string", "null"]},
            },
            "required": ["value"],
        }
        loader = SchemaModelCompiler()
        model = loader.generate_model(schema, "NullableTest")
        assert model.model_validate({"value": "hello"}) is not None
        assert model.model_validate({"value": None}) is not None

    def test_enum_containing_null(self) -> None:
        """Enum with null value accepts None."""
        schema: dict[str, Any] = {
            "type": "object",
            "properties": {
                "status": {"enum": ["active", "inactive", None]},
            },
            "required": ["status"],
        }
        loader = SchemaModelCompiler()
        model = loader.generate_model(schema, "EnumNullTest")
        assert model.model_validate({"status": "active"}) is not None
        assert model.model_validate({"status": None}) is not None

    def test_format_annotations_stored_not_enforced(self) -> None:
        """Format annotations are stored but not enforced during validation."""
        schema: dict[str, Any] = {
            "type": "object",
            "properties": {
                "created_at": {"type": "string", "format": "date-time"},
                "email": {"type": "string", "format": "email"},
            },
            "required": ["created_at", "email"],
        }
        loader = SchemaModelCompiler()
        model = loader.generate_model(schema, "FormatTest")
        # Non-conforming values should still pass (format not enforced)
        instance = model.model_validate({"created_at": "not-a-date", "email": "not-an-email"})
        assert instance is not None


# === Unicode ===


class TestUnicode:
    def test_non_ascii_field_names(self) -> None:
        """Non-ASCII field names work correctly."""
        schema: dict[str, Any] = {
            "type": "object",
            "properties": {
                "nombre": {"type": "string"},
                "ciudad": {"type": "string"},
            },
            "required": ["nombre", "ciudad"],
        }
        loader = SchemaModelCompiler()
        model = loader.generate_model(schema, "UnicodeTest")
        instance = model.model_validate({"nombre": "Juan", "ciudad": "Madrid"})
        assert instance is not None


# === Definitions edge cases ===


class TestDefinitionsEdgeCases:
    def test_missing_definitions_raises(self) -> None:
        """$ref to #/definitions/Foo with no definitions key raises SchemaNotFoundError."""

        schema = {
            "type": "object",
            "properties": {
                "item": {"$ref": "#/definitions/Foo"},
            },
        }
        resolver = InMemoryRefResolver()
        with pytest.raises(SchemaNotFoundError):
            resolver.resolve(schema)



# === Large schemas ===


class TestLargeSchemas:
    def test_many_properties(self) -> None:
        """Schema with 100 properties generates model and validates."""
        props: dict[str, Any] = {}
        for i in range(100):
            props[f"field_{i}"] = {"type": "string"}
        schema: dict[str, Any] = {
            "type": "object",
            "properties": props,
            "required": list(props.keys()),
        }
        loader = SchemaModelCompiler()
        model = loader.generate_model(schema, "LargeModel")
        # Valid data
        data = {f"field_{i}": f"value_{i}" for i in range(100)}
        instance = model.model_validate(data)
        assert instance is not None
        # Missing required field
        del data["field_50"]
        validator = SchemaValidator(coerce_types=True)
        result = validator.validate(data, model)
        assert result.valid is False


# === Public API imports ===


class TestPublicApi:
    def test_all_names_importable(self) -> None:
        """The in-memory schema API is importable from apcore.schema."""
        from apcore.schema import (
            LLMExtensions,
            InMemoryRefResolver,
            ResolvedSchema,
            SchemaDefinition,
            SchemaExporter,
            SchemaStrategy,
            SchemaValidationErrorDetail,
            SchemaValidationResult,
            SchemaValidator,
            merge_annotations,
            merge_examples,
            merge_metadata,
            to_strict_schema,
        )

        # Just verify they're all not None
        assert all(
            [
                LLMExtensions,
                InMemoryRefResolver,
                ResolvedSchema,
                SchemaDefinition,
                SchemaExporter,
                SchemaStrategy,
                SchemaValidationErrorDetail,
                SchemaValidationResult,
                SchemaValidator,
                merge_annotations,
                merge_examples,
                merge_metadata,
                to_strict_schema,
            ]
        )
