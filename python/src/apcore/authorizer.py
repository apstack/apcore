"""Unified two-phase PEP/PDP authorization contract and built-in pure-memory stubs."""

from __future__ import annotations

import inspect
from collections.abc import Awaitable, Callable, Iterable
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Literal, Protocol, runtime_checkable

if TYPE_CHECKING:
    from apcore.context import Context
    from apcore.module import ModuleAnnotations
    from apcore.registry.types import ModuleDescriptor

__all__ = [
    "AuthorizationPhase",
    "DecisionVerdict",
    "VisibilityHint",
    "AuthorizationRequest",
    "AccessDecision",
    "VisibilityDecision",
    "Authorizer",
    "AllowAllAuthorizer",
    "DenyAllAuthorizer",
    "CallbackAuthorizer",
    "StaticAllowlistAuthorizer",
    "safe_check_visibility",
]

AuthorizationPhase = Literal["visibility", "pre_execute", "post_validation"]
DecisionVerdict = Literal["allow", "allow_conditional", "deny", "require_approval"]
VisibilityHint = Literal["allowed", "requires_approval", "conditional", "denied", "unknown"]

_VALID_HINTS: frozenset[str] = frozenset({"allowed", "requires_approval", "conditional", "denied", "unknown"})
_VALID_VERDICTS: frozenset[str] = frozenset({"allow", "allow_conditional", "deny", "require_approval"})


@dataclass(frozen=True)
class AuthorizationRequest:
    """Normalized request passed to an Authorizer in pre_execute or post_validation."""

    module_id: str
    module_version: str
    annotations: ModuleAnnotations
    context: Context[Any]
    phase: AuthorizationPhase
    inputs: dict[str, Any] | None = None
    canonical_args_digest: str | None = None
    caller_id: str | None = None


@dataclass(frozen=True)
class AccessDecision:
    """Authorization verdict returned by a Policy Decision Point."""

    verdict: DecisionVerdict
    reason: str | None = None
    rule_id: str | None = None
    approval_metadata: dict[str, Any] | None = None
    approval_required: bool = False


@dataclass(frozen=True)
class VisibilityDecision:
    """Synchronous capability visibility decision for discovery APIs."""

    visible: bool
    access_hint: VisibilityHint = "unknown"
    reason: str | None = None


@runtime_checkable
class Authorizer(Protocol):
    """Unified two-phase PDP interface (0.35 Core Contracts §2.2)."""

    async def authorize(self, request: AuthorizationRequest) -> AccessDecision:
        """Evaluate pre_execute or post_validation access."""
        ...

    def check_visibility(
        self,
        module_id: str,
        descriptor: ModuleDescriptor,
        context: Context[Any],
    ) -> VisibilityDecision:
        """Synchronously evaluate capability visibility and access hint."""
        ...


class AllowAllAuthorizer:
    """Minimal pure-memory stub permitting all calls (local/testing only)."""

    async def authorize(self, request: AuthorizationRequest) -> AccessDecision:
        del request
        return AccessDecision(verdict="allow")

    def check_visibility(
        self,
        module_id: str,
        descriptor: ModuleDescriptor,
        context: Context[Any],
    ) -> VisibilityDecision:
        del module_id, descriptor, context
        return VisibilityDecision(visible=True, access_hint="allowed")


class DenyAllAuthorizer:
    """Minimal fail-closed stub denying all calls and hiding all modules."""

    def __init__(self, reason: str = "Access denied by DenyAllAuthorizer") -> None:
        self._reason = reason

    async def authorize(self, request: AuthorizationRequest) -> AccessDecision:
        del request
        return AccessDecision(verdict="deny", reason=self._reason, rule_id="deny_all")

    def check_visibility(
        self,
        module_id: str,
        descriptor: ModuleDescriptor,
        context: Context[Any],
    ) -> VisibilityDecision:
        del module_id, descriptor, context
        return VisibilityDecision(visible=False, access_hint="denied", reason=self._reason)


class CallbackAuthorizer:
    """Pure-memory stub delegating authorize and optional check_visibility to callables."""

    def __init__(
        self,
        authorize_fn: Callable[[AuthorizationRequest], AccessDecision | Awaitable[AccessDecision]],
        visibility_fn: Callable[[str, ModuleDescriptor, Context[Any]], VisibilityDecision] | None = None,
    ) -> None:
        self._authorize_fn = authorize_fn
        self._visibility_fn = visibility_fn

    async def authorize(self, request: AuthorizationRequest) -> AccessDecision:
        result = self._authorize_fn(request)
        if inspect.isawaitable(result):
            return await result
        return result

    def check_visibility(
        self,
        module_id: str,
        descriptor: ModuleDescriptor,
        context: Context[Any],
    ) -> VisibilityDecision:
        if self._visibility_fn is None:
            return VisibilityDecision(visible=True, access_hint="unknown")
        return self._visibility_fn(module_id, descriptor, context)


class StaticAllowlistAuthorizer:
    """Minimal allowlist stub matching exact (caller_id, module_id) pairs."""

    def __init__(self, allowed_pairs: Iterable[tuple[str | None, str]]) -> None:
        self._allowed: frozenset[tuple[str | None, str]] = frozenset(allowed_pairs)

    async def authorize(self, request: AuthorizationRequest) -> AccessDecision:
        if (request.caller_id, request.module_id) in self._allowed:
            return AccessDecision(verdict="allow", rule_id="static_allowlist")
        return AccessDecision(
            verdict="deny",
            reason=f"Caller {request.caller_id!r} not allowlisted for {request.module_id!r}",
            rule_id="static_allowlist_deny",
        )

    def check_visibility(
        self,
        module_id: str,
        descriptor: ModuleDescriptor,
        context: Context[Any],
    ) -> VisibilityDecision:
        del descriptor
        if (context.caller_id, module_id) in self._allowed:
            return VisibilityDecision(visible=True, access_hint="allowed")
        return VisibilityDecision(visible=False, access_hint="denied")


def safe_check_visibility(
    authorizer: Authorizer | None,
    module_id: str,
    descriptor: ModuleDescriptor,
    context: Context[Any],
) -> VisibilityDecision:
    """Invoke check_visibility() fail-closed on exception or invalid decision shape."""
    if authorizer is None:
        return VisibilityDecision(visible=False, access_hint="denied", reason="No Authorizer configured")
    try:
        decision = authorizer.check_visibility(module_id, descriptor, context)
    except Exception:
        return VisibilityDecision(visible=False, access_hint="denied", reason="Visibility check failed")
    if not isinstance(decision, VisibilityDecision) or decision.access_hint not in _VALID_HINTS:
        return VisibilityDecision(visible=False, access_hint="denied", reason="Invalid visibility decision")
    return decision
