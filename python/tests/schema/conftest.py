"""Shared pytest fixtures for schema system tests."""

from __future__ import annotations


import pytest

from apcore.schema.model import SchemaModelCompiler
from apcore.schema.types import SchemaDefinition
from apcore.schema.validator import SchemaValidator


@pytest.fixture
def schema_model_compiler() -> SchemaModelCompiler:
    return SchemaModelCompiler()


@pytest.fixture
def simple_schema_def() -> SchemaDefinition:
    """Returns a pre-built SchemaDefinition for common test use."""
    return SchemaDefinition(
        module_id="test.simple",
        description="A simple test schema",
        input_schema={
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "count": {"type": "integer"},
            },
            "required": ["name"],
        },
        output_schema={
            "type": "object",
            "properties": {
                "result": {"type": "string"},
            },
        },
        version="1.0.0",
    )


@pytest.fixture
def validator() -> SchemaValidator:
    """Returns a SchemaValidator with default coerce_types=True."""
    return SchemaValidator(coerce_types=True)


@pytest.fixture
def strict_validator() -> SchemaValidator:
    """Returns a SchemaValidator with coerce_types=False (strict mode)."""
    return SchemaValidator(coerce_types=False)
