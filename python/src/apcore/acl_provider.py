"""Structural contracts for hosts using the legacy ACL gate during migration."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Protocol, runtime_checkable

from apcore.context import Context, GovernanceProjection


class AccessDecision(Protocol):
    @property
    def access(self) -> str: ...

    @property
    def approval_required(self) -> bool: ...


@dataclass(frozen=True)
class VisibilityDecision:
    visible: bool
    approval_required: bool = False
    approval_conditional: bool = False


@runtime_checkable
class AclProvider(Protocol):
    def check_access(
        self,
        caller_id: str | None,
        target_id: str,
        context: Context[Any] | None = None,
        *,
        projection: GovernanceProjection | None = None,
    ) -> AccessDecision: ...
