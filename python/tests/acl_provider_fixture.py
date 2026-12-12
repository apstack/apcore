"""Small deterministic PDP fixture for Core tests."""

from __future__ import annotations

from dataclasses import dataclass
from fnmatch import fnmatchcase
from typing import Any

from apcore.acl_provider import VisibilityDecision
from apcore.authorizer import AccessDecision, AuthorizationRequest
from apcore.authorizer import VisibilityDecision as GovernedVisibilityDecision
from apcore.context import Context
from apcore.registry.types import ModuleDescriptor


@dataclass(frozen=True)
class Decision:
    access: str
    approval_required: bool = False


@dataclass(frozen=True)
class ProviderRule:
    callers: list[str]
    targets: list[str]
    effect: str
    conditions: dict[str, Any] | None = None
    approval: str | None = None


class MemoryAclProvider:
    """Model only the fixed policy responses needed by Core integration tests."""

    def __init__(self, rules: list[ProviderRule] | None = None, default_effect: str = "deny") -> None:
        self.rules = rules or []
        self.default_effect = default_effect

    def _candidates(self, caller_id: str | None, target_id: str, context: Context | None):
        identity = context.identity if context is not None else None
        for rule in self.rules:
            if not any(
                (identity is not None and identity.type == "system")
                if pattern == "@system"
                else fnmatchcase(caller_id or "@external", pattern)
                for pattern in rule.callers
            ):
                continue
            if not any(fnmatchcase(target_id, pattern) for pattern in rule.targets):
                continue
            conditions = rule.conditions or {}
            if "identity_types" in conditions and (
                identity is None or identity.type not in conditions["identity_types"]
            ):
                continue
            if "roles" in conditions and (
                identity is None or not set(identity.roles).intersection(conditions["roles"])
            ):
                continue
            if "max_call_depth" in conditions and (
                context is None or len(context.call_chain) > conditions["max_call_depth"]
            ):
                continue
            yield rule

    def check_access(self, caller_id, target_id, context=None, *, projection=None) -> Decision:
        del projection
        for rule in self._candidates(caller_id, target_id, context):
            if (rule.conditions or {}).keys() - {"identity_types", "roles", "max_call_depth"}:
                continue
            return Decision(rule.effect, rule.approval == "required")
        return Decision(self.default_effect)

    def evaluate_visibility(self, caller_id, target_id, context=None) -> VisibilityDecision:
        conditional = False
        for rule in self._candidates(caller_id, target_id, context):
            if (rule.conditions or {}).keys() - {"identity_types", "roles", "max_call_depth"}:
                if rule.effect == "deny":
                    return VisibilityDecision(False)
                conditional |= rule.approval == "required"
                continue
            return VisibilityDecision(rule.effect == "allow", rule.approval == "required", conditional)
        return VisibilityDecision(self.default_effect == "allow", approval_conditional=conditional)

    async def authorize(self, request: AuthorizationRequest) -> AccessDecision:
        if request.phase == "pre_execute":
            decision = self.check_visibility(request.module_id, None, request.context)
            match decision.access_hint:
                case "conditional":
                    return AccessDecision(verdict="allow_conditional")
                case "requires_approval":
                    return AccessDecision(verdict="require_approval")
            return AccessDecision(verdict="allow" if decision.visible else "deny")
        access = self.check_access(request.caller_id, request.module_id, request.context)
        if access.access != "allow":
            return AccessDecision(verdict="deny")
        return AccessDecision(verdict="require_approval" if access.approval_required else "allow")

    def check_visibility(
        self, module_id: str, descriptor: ModuleDescriptor | None, context: Context
    ) -> GovernedVisibilityDecision:
        decision = self.evaluate_visibility(context.caller_id, module_id, context)
        if not decision.visible:
            return GovernedVisibilityDecision(False, "denied")
        if decision.approval_conditional:
            return GovernedVisibilityDecision(True, "conditional")
        if decision.approval_required:
            return GovernedVisibilityDecision(True, "requires_approval")
        return GovernedVisibilityDecision(True, "allowed")
