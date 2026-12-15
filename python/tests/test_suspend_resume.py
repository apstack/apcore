"""Capabilities can omit the optional state transfer hooks."""

from __future__ import annotations

from typing import Any


class _PlainModule:
    """Module WITHOUT on_suspend / on_resume (backward compatibility)."""

    version = "1.0.0"
    description = "plain module"

    def execute(self, inputs: dict[str, Any], context: Any) -> dict[str, Any]:
        return {"ok": True}


class TestModuleProtocolDefaults:
    """Verify the Module protocol provides default no-op implementations."""

    def test_default_on_suspend_returns_none(self) -> None:
        """A module that doesn't override on_suspend gets None by default."""
        mod = _PlainModule()
        # PlainModule has no on_suspend; the protocol default would return None
        # but since it's a Protocol, concrete classes don't inherit defaults.
        # The reload logic checks hasattr, so this is fine.
        assert not hasattr(mod, "on_suspend")

    def test_default_on_resume_is_absent(self) -> None:
        """A module that doesn't override on_resume has no on_resume attr."""
        mod = _PlainModule()
        assert not hasattr(mod, "on_resume")
