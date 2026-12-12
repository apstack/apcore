"""Small deterministic PDP fixture for tests of Core's legacy provider seam."""

from __future__ import annotations

from dataclasses import dataclass
from fnmatch import fnmatchcase
from typing import Any

from apcore.acl_provider import VisibilityDecision
from apcore.context import Context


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
            if "identity_types" in conditions and (identity is None or identity.type not in conditions["identity_types"]):
                continue
            if "roles" in conditions and (identity is None or not set(identity.roles).intersection(conditions["roles"])):
                continue
            if "max_call_depth" in conditions and (context is None or len(context.call_chain) > conditions["max_call_depth"]):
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
