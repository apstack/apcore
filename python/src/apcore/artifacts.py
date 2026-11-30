"""Opaque artifact references and bounded, host-owned reads."""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Any, Protocol

from pydantic import BaseModel, ConfigDict, Field, ValidationError, field_validator

from apcore.context import Identity

__all__ = ["ArtifactContent", "ArtifactRef", "ArtifactStore", "read_artifact"]

_MAX_SIZE = 9_007_199_254_740_991
_ID_PATTERN = r"^[A-Za-z0-9_-]{1,128}$"
_MEDIA_NAME = r"[a-z0-9][a-z0-9!#$&^_.+-]{0,126}"
_MEDIA_PATTERN = rf"^{_MEDIA_NAME}/{_MEDIA_NAME}$"
_MEDIA_RE = re.compile(_MEDIA_PATTERN)


def _is_canonical_media_type(value: Any) -> bool:
    return isinstance(value, str) and _MEDIA_RE.fullmatch(value) is not None


def _json_integer(value: Any) -> Any:
    return int(value) if isinstance(value, float) and value.is_integer() else value


class ArtifactRef(BaseModel):
    """Closed JSON metadata for an artifact in the selected host store."""

    model_config = ConfigDict(
        extra="forbid",
        frozen=True,
        strict=True,
        revalidate_instances="always",
        hide_input_in_errors=True,
        json_schema_extra={"x-artifact-ref": True},
    )

    id: str = Field(pattern=_ID_PATTERN)
    media_type: str = Field(pattern=_MEDIA_PATTERN)
    size_bytes: int = Field(ge=0, le=_MAX_SIZE)

    @field_validator("size_bytes", mode="before")
    @classmethod
    def _normalize_json_integer(cls, value: Any) -> Any:
        return _json_integer(value)


@dataclass(frozen=True, slots=True)
class ArtifactContent:
    """The host's authoritative metadata and immutable bytes."""

    ref: ArtifactRef
    content: bytes


class ArtifactStore(Protocol):
    """A host store enforcing identity, liveness, and byte limits on each read."""

    async def read(self, artifact_id: str, identity: Identity, max_bytes: int) -> ArtifactContent | None:
        """Return an authorized live artifact within the bound, or no result."""
        ...


async def read_artifact(
    reference: ArtifactRef,
    identity: Identity,
    store: ArtifactStore,
    *,
    max_bytes: int = 8 * 1024 * 1024,
) -> ArtifactContent | None:
    """Resolve a reference with a trusted identity and verify the returned bytes."""
    if type(max_bytes) is not int or not 0 <= max_bytes <= _MAX_SIZE:
        raise ValueError("The artifact read limit must be a nonnegative safe integer")
    if not isinstance(identity, Identity) or not isinstance(identity.id, str) or not identity.id:
        raise ValueError("An authenticated identity is required for artifact reads")
    if not isinstance(reference, ArtifactRef):
        raise ValueError("Invalid artifact reference")
    try:
        validated = ArtifactRef.model_validate(reference)
    except ValidationError:
        raise ValueError("Invalid artifact reference") from None
    if validated.size_bytes > max_bytes:
        return None

    artifact = await store.read(validated.id, identity, validated.size_bytes)
    if not isinstance(artifact, ArtifactContent) or type(artifact.content) is not bytes:
        return None
    if not isinstance(artifact.ref, ArtifactRef) or len(artifact.content) != validated.size_bytes:
        return None
    try:
        actual = ArtifactRef.model_validate(artifact.ref)
    except ValidationError:
        return None
    return artifact if actual == validated else None
