"""Artifact reference validation and host reads."""

import json
from pathlib import Path
from typing import Annotated

import pytest
from pydantic import AliasChoices, AliasPath, BaseModel, ConfigDict, Field, ValidationError

from apcore import APCore, APCoreOptions, ArtifactContent, ArtifactRef, Identity, read_artifact
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.errors import SchemaParseError, SchemaValidationError
from apcore.schema.hardening import validate_schema_dict
from apcore.schema.model import SchemaModelCompiler
from apcore.schema.validator import SchemaValidator

_FIXTURE = Path(__file__).resolve().parents[2] / "conformance" / "fixtures" / "artifact_reference.json"
_CASES = json.loads(_FIXTURE.read_text())["test_cases"]
_GOOD = {"id": "preview_1", "media_type": "text/plain", "size_bytes": 3}
_BAD = {**_GOOD, "id": "private://payload-value", "media_type": "secret/invalid", "size_bytes": 42}
_NATIVE_FIELD = Annotated[
    dict[str, object], Field(json_schema_extra={"x-media-types": ["text/plain"], "x-max-bytes": 3})
]


@pytest.mark.parametrize("case", _CASES, ids=[case["id"] for case in _CASES])
def test_shared_raw_schemas(case: dict) -> None:
    schema, data, expected = case["schema"], case["data"], case["expected"]
    original = json.dumps(schema)
    if expected == "invalid_schema":
        with pytest.raises(SchemaParseError):
            validate_schema_dict(data, schema)
    else:
        assert validate_schema_dict(data, schema).valid is (expected == "valid")
    assert json.dumps(schema) == original


def test_public_validator_checks_generated_models_and_preserves_declaration() -> None:
    source = {"type": "object", "properties": {"ref": {"x-artifact-ref": True}}, "required": ["ref"]}
    model = SchemaModelCompiler().generate_model(source, "ArtifactInput")
    validator = SchemaValidator()
    assert model.model_json_schema() == source
    assert validator.validate_input({"ref": _GOOD}, model) == {"ref": _GOOD}
    result = validator.validate({"ref": _BAD}, model)
    assert not result.valid
    assert "payload-value" not in repr(result) and "secret/invalid" not in repr(result)
    with pytest.raises(SchemaValidationError):
        validator.validate_output({"ref": _BAD}, model)


def test_schema_assertions_ignore_aliased_data_and_hide_wire_values(caplog: pytest.LogCaptureFixture) -> None:
    constraint = {"x-artifact-ref": True, "properties": {"id": {"format": "email"}}}
    schema = {
        "type": "object",
        "properties": {"ref": constraint, "literal": {"const": constraint}},
    }
    assert validate_schema_dict({"ref": _GOOD, "literal": constraint}, schema).valid
    assert _GOOD["id"] not in caplog.text
    bad = validate_schema_dict({"ref": _BAD, "literal": constraint}, schema)
    assert not bad.valid and _BAD["id"] not in repr(bad)
    assert "allOf" not in constraint


def test_artifact_schema_cannot_retrieve_external_references() -> None:
    schema = {"x-artifact-ref": True, "$ref": "https://schema.invalid/artifact.json"}
    with pytest.raises(SchemaParseError, match="Unable to resolve"):
        validate_schema_dict(_GOOD, schema)


def test_untagged_legacy_resource_remains_valid_next_to_an_artifact_declaration() -> None:
    schema = {
        "type": "object",
        "properties": {
            "ref": {"x-artifact-ref": True},
            "legacy": {"$schema": "http://json-schema.org/draft-07/schema#", "type": "string"},
        },
    }
    assert validate_schema_dict({"ref": _GOOD, "legacy": "old"}, schema).valid
    assert not validate_schema_dict({"ref": _GOOD, "legacy": 99}, schema).valid


class _NativeInput(BaseModel):
    ref: _NATIVE_FIELD


def test_public_validator_checks_native_annotations() -> None:
    validator = SchemaValidator()
    assert validator.validate({"ref": _GOOD}, _NativeInput).valid
    assert not validator.validate({"ref": _BAD}, _NativeInput).valid
    with pytest.raises(SchemaValidationError):
        validator.validate_input({"ref": _BAD}, _NativeInput)


async def test_native_artifact_assertions_follow_pydantic_field_resolution() -> None:
    class Payload(BaseModel):
        model_config = ConfigDict(populate_by_name=True)
        reference: _NATIVE_FIELD | None = Field(
            default=None,
            validation_alias=AliasChoices("wireRef", AliasPath("files", 0)),
            serialization_alias="savedRef",
        )

    class Request(BaseModel):
        payloads: list[Payload]

    class Module:
        input_schema = Request
        output_schema = _NativeInput
        description = "Accept a nested artifact reference"

        def execute(self, inputs, context):
            return {"ref": _GOOD}

    core = APCore(options=APCoreOptions(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()))
    core.register("artifact.aliases", Module())
    validator = SchemaValidator()
    try:
        for key in ("reference", "wireRef", "files"):
            good = {"payloads": [{key: [_GOOD] if key == "files" else _GOOD}]}
            bad = {"payloads": [{key: [_BAD] if key == "files" else _BAD}]}
            assert validator.validate(good, Request).valid
            assert not validator.validate(bad, Request).valid
            with pytest.raises(SchemaValidationError):
                validator.validate_input(bad, Request)
            with pytest.raises(SchemaValidationError, match="Input validation failed"):
                await core.call_async("artifact.aliases", bad)
            assert await core.call_async("artifact.aliases", good) == {"ref": _GOOD}
        # Pydantic gives the selected alias precedence over the field name.
        assert validator.validate({"payloads": [{"wireRef": _GOOD, "reference": _BAD}]}, Request).valid
        # Native Pydantic validation may fail first. Instance data must remain private.
        bad = {"payloads": [{"reference": ["private-native-value"]}]}
        result = validator.validate(bad, Request)
        assert not result.valid
        assert [error.constraint for error in result.errors] == ["x-artifact-ref"]
        for validate in (validator.validate_input, validator.validate_output):
            with pytest.raises(SchemaValidationError) as error:
                validate(bad, Request)
            assert error.value.details["errors"][0]["keyword"] == "x-artifact-ref"
            assert "private-native-value" not in repr(error.value.details)
        with pytest.raises(SchemaValidationError, match="Input validation failed") as error:
            await core.call_async("artifact.aliases", bad)
        assert error.value.details["errors"][0]["keyword"] == "x-artifact-ref"
        assert "private-native-value" not in repr(error.value.details)
    finally:
        await core.shutdown()


def test_artifact_field_name_ignored_when_only_the_alias_is_enabled() -> None:
    class Payload(BaseModel):
        model_config = ConfigDict(extra="allow")
        reference: _NATIVE_FIELD | None = Field(default=None, alias="wireRef")

    validator = SchemaValidator()
    assert validator.validate({"reference": _BAD}, Payload).valid
    assert validator.validate({"reference": _BAD, "wireRef": _GOOD}, Payload).valid
    assert not validator.validate({"reference": _GOOD, "wireRef": _BAD}, Payload).valid


def test_unexportable_model_rejects_explicit_artifact_annotations() -> None:
    class NativeObject:
        pass

    class NativeOnly(BaseModel):
        model_config = ConfigDict(arbitrary_types_allowed=True)
        native: NativeObject = Field(default_factory=NativeObject)

    class ArtifactModel(NativeOnly):
        ref: _NATIVE_FIELD

    validator = SchemaValidator()
    assert validator.validate({}, NativeOnly).valid
    with pytest.raises(SchemaParseError, match="Unable to generate the artifact-enabled model schema"):
        validator.validate({"ref": _BAD}, ArtifactModel)


async def test_pipeline_checks_annotated_inputs_and_outputs() -> None:
    core = APCore(options=APCoreOptions(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()))
    calls = []

    @core.module("artifact.checked")
    def checked(ref: _NATIVE_FIELD, break_output: bool = False) -> _NativeInput:
        calls.append(ref)
        return _NativeInput(ref=_BAD if break_output else ref)

    try:
        with pytest.raises(SchemaValidationError, match="Input validation failed") as invalid_input:
            await core.call_async("artifact.checked", {"ref": _BAD})
        assert "payload-value" not in repr(invalid_input.value.details)
        assert not calls
        assert await core.call_async("artifact.checked", {"ref": _GOOD}) == {"ref": _GOOD}
        with pytest.raises(SchemaValidationError, match="Output validation failed"):
            await core.call_async("artifact.checked", {"ref": _GOOD, "break_output": True})
        assert len(calls) == 2
    finally:
        await core.shutdown()


async def test_native_artifact_values_remain_typed_at_module_entry() -> None:
    core = APCore(options=APCoreOptions(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()))

    @core.module("artifact.typed")
    def accept(reference: ArtifactRef) -> ArtifactRef:
        assert isinstance(reference, ArtifactRef)
        return reference

    reference = ArtifactRef.model_validate(_GOOD)
    try:
        assert await accept.invoke_async(reference) == reference
        assert await core.call_async("artifact.typed", {"reference": _GOOD}) == _GOOD
    finally:
        await core.shutdown()


async def test_artifact_model_and_host_reads() -> None:
    reference = ArtifactRef.model_validate(_GOOD)
    assert reference.model_dump() == _GOOD
    for invalid in (_BAD, {**_GOOD, "id": "id\n"}, {**_GOOD, "size_bytes": True}, {**_GOOD, "extra": 0}):
        with pytest.raises(ValidationError):
            ArtifactRef.model_validate(invalid)

    owner = Identity(id="owner", issuer="test")
    visitor = Identity(id="owner", issuer="foreign")

    class Store:
        response: ArtifactContent | None = ArtifactContent(ref=reference, content=b"xyz")
        requests: list[tuple[str, Identity, int]] = []

        async def read(self, artifact_id: str, identity: Identity, max_bytes: int) -> ArtifactContent | None:
            self.requests.append((artifact_id, identity, max_bytes))
            return self.response if identity == owner else None

    store = Store()
    assert await read_artifact(reference, owner, store, max_bytes=2) is None
    assert not store.requests
    with pytest.raises(ValueError):
        await read_artifact(reference, owner, store, max_bytes=True)
    with pytest.raises(ValueError):
        await read_artifact(ArtifactRef.model_construct(**_BAD), owner, store)
    assert not store.requests
    assert await read_artifact(reference, owner, store, max_bytes=8) == store.response
    assert store.requests[-1] == (reference.id, owner, reference.size_bytes)
    assert await read_artifact(reference, visitor, store) is None
    store.response = ArtifactContent(ref=reference, content=b"wrong length")
    assert await read_artifact(reference, owner, store) is None
    wrong = ArtifactRef.model_validate({**_GOOD, "id": "different"})
    store.response = ArtifactContent(ref=wrong, content=b"xyz")
    assert await read_artifact(reference, owner, store) is None
    store.response = None
    assert await read_artifact(reference, owner, store) is None
    empty = ArtifactRef.model_validate({**_GOOD, "size_bytes": 0})
    store.response = ArtifactContent(ref=empty, content=b"")
    assert await read_artifact(empty, owner, store, max_bytes=0) == store.response
    assert store.requests[-1] == (empty.id, owner, 0)

    class Unavailable:
        async def read(self, artifact_id: str, identity: Identity, max_bytes: int) -> ArtifactContent | None:
            raise OSError("backend failure")

    with pytest.raises(OSError, match="backend failure"):
        await read_artifact(reference, owner, Unavailable())
