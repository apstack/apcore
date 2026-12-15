"""Module execution respects the enabled state of the resolved Registry slot."""

from __future__ import annotations

from typing import Any

import pytest

from apcore import AllowAllAuthorizer, InMemoryAuditSink
from apcore.errors import ModuleDisabledError
from apcore.executor import Executor
from apcore.registry import Registry


class _EchoModule:
    description = "echo"
    input_schema = None
    output_schema = None

    def execute(self, inputs: dict[str, Any], context: Any) -> dict[str, Any]:
        return {"echoed": inputs}


class TestModuleDisabledPipeline:
    def test_disabled_module_raises_module_disabled_error(self) -> None:
        """Calling a disabled module MUST raise ModuleDisabledError."""
        registry = Registry()
        registry.register("math.add", _EchoModule())
        executor = Executor(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink(), registry=registry)

        registry.disable("math.add")

        with pytest.raises(ModuleDisabledError):
            executor.call("math.add", {"x": 1})

    def test_enabled_module_executes_normally(self) -> None:
        """A non-disabled module must execute normally."""
        registry = Registry()
        registry.register("math.add", _EchoModule())
        executor = Executor(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink(), registry=registry)

        result = executor.call("math.add", {"x": 1})
        assert result == {"echoed": {"x": 1}}

    def test_re_enabled_module_executes_after_toggle(self) -> None:
        """After re-enabling, the module should execute normally again."""
        registry = Registry()
        registry.register("math.add", _EchoModule())
        executor = Executor(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink(), registry=registry)

        registry.disable("math.add")
        with pytest.raises(ModuleDisabledError):
            executor.call("math.add", {})

        registry.enable("math.add")
        result = executor.call("math.add", {})
        assert result == {"echoed": {}}

    def test_only_the_resolved_version_is_disabled(self) -> None:
        registry = Registry()
        registry.register("math.add", _EchoModule(), version="1.0.0")
        registry.register("math.add", _EchoModule(), version="2.0.0")
        registry.disable("math.add", version_slot="1.0.0")
        executor = Executor(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink(), registry=registry)

        with pytest.raises(ModuleDisabledError):
            executor.call("math.add", {}, version_hint="1.0.0")
        assert executor.call("math.add", {}, version_hint="2.0.0") == {"echoed": {}}
