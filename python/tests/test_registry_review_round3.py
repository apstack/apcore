"""Regression coverage for registration, replacement and published metadata."""

from typing import Any

import pytest

from apcore import Registry
from apcore.errors import InvalidInputError, SchemaValidationError


class Module:
    description = "Review registration"
    output_schema = {"type": "object"}

    def __init__(self, schema: dict[str, Any]) -> None:
        self.input_schema = schema

    def execute(self, inputs: dict[str, Any], context: Any) -> dict[str, Any]:
        return {}


@pytest.mark.parametrize("pattern,value", [(r"^\p{L}+$", "名字"), (r"^\cA$", "\x01")])
@pytest.mark.parametrize("keyword", ["pattern", "patternProperties"])
def test_registration_and_replacement_use_runtime_regex_dialect(pattern: str, value: str, keyword: str) -> None:
    if keyword == "pattern":
        schema = {"type": "object", "properties": {"name": {"type": "string", "pattern": pattern}}}
        valid, invalid = {"name": value}, {"name": "123"}
    else:
        schema = {"type": "object", "patternProperties": {pattern: {"type": "string"}}, "additionalProperties": False}
        valid, invalid = {value: "ok"}, {"123": "no"}
    registry = Registry()
    for publish in (registry.register, registry.replace):
        module = Module(schema)
        publish("review.pattern", module)
        module.input_schema.model_validate(valid)
        with pytest.raises(SchemaValidationError):
            module.input_schema.model_validate(invalid)


@pytest.mark.parametrize("schema", [
    {"type": "object", "patternProperties": {"[": {}}},
    {"type": "object", "properties": {"a": {"pattern": "["}}},
    {"type": "invalid"},
])
def test_invalid_schema_rejected_before_publication(schema: dict[str, Any]) -> None:
    registry = Registry()
    with pytest.raises(InvalidInputError):
        registry.register("review.invalid", Module(schema))
    original = Module({"type": "object"})
    registry.register("review.invalid", original)
    handle = registry.current_generation_handle("review.invalid")
    with pytest.raises(InvalidInputError):
        registry.replace("review.invalid", Module(schema))
    assert registry.current_generation_handle("review.invalid") == handle
    assert registry.get("review.invalid") is original


def test_metadata_access_does_not_expose_published_state() -> None:
    registry = Registry()
    name = "review.metadata"
    registry.register(name, Module({"type": "object"}), metadata={"tags": ["stable"], "metadata": {"labels": ["stable"]}})
    for replacement in (False, True):
        if replacement:
            registry.replace(name, Module({"type": "object"}))
        data = registry.get_module_metadata(name)
        data["tags"].append("changed")
        data["metadata"]["labels"].append("changed")
        assert registry.get_module_metadata(name)["tags"] == ["stable"]
        assert registry.get_definition(name).metadata["labels"] == ["stable"]
