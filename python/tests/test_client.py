"""Unit tests for APCore client class."""

from __future__ import annotations

import asyncio
from typing import Any

import pytest
from pydantic import BaseModel

from apcore.approval import InMemoryGovernedApprovalHandler
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.client import APCore, APCoreOptions
from apcore.context import Context
from apcore.decorator import FunctionModule
from apcore.errors import (
    ModuleDisabledError,
    ModuleNotFoundError,
    ModuleTimeoutError,
)
from apcore.executor import Executor
from apcore.middleware import Middleware
from apcore.module import Change, PreviewResult
from apcore.registry import Registry



def _client_for_execution(registry: Registry | None = None) -> APCore:
    return APCore(options=APCoreOptions(
        registry=registry,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        approval_handler=InMemoryGovernedApprovalHandler(),
    ))


# ---------------------------------------------------------------------------
# T2: Decorator tests
# ---------------------------------------------------------------------------


class TestModuleDecorator:
    @pytest.mark.asyncio
    @pytest.mark.parametrize("entrypoint", ["client", "global", "explicit_registry"])
    async def test_public_decorators_apply_module_timeout(self, entrypoint, monkeypatch) -> None:
        import apcore

        client = _client_for_execution()
        module_id = "test.module_budget"
        if entrypoint == "client":
            decorator = client.module(id=module_id, resources={"timeout": 10})
        elif entrypoint == "global":
            monkeypatch.setattr(apcore, "_get_default_client", lambda: client)
            decorator = apcore.module(id=module_id, resources={"timeout": 10})
        else:
            decorator = apcore.module(id=module_id, resources={"timeout": 10}, registry=client.registry)

        @decorator
        async def slow() -> dict:
            await asyncio.sleep(0.1)
            return {}

        with pytest.raises(ModuleTimeoutError) as exc:
            await client.call_async(module_id, {})
        assert exc.value.details["timeout_ms"] == 10

    def test_returns_original_function(self) -> None:
        client = APCore()

        @client.module(id="math.add")
        def add(a: int, b: int) -> int:
            return a + b

        assert callable(add)
        assert add(1, 2) == 3

    def test_not_function_module(self) -> None:
        client = APCore()

        @client.module(id="math.add")
        def add(a: int, b: int) -> int:
            return a + b

        assert not isinstance(add, FunctionModule)

    def test_registers_in_registry(self) -> None:
        client = APCore()

        @client.module(id="math.add")
        def add(a: int, b: int) -> int:
            return a + b

        assert client.registry.has("math.add")

    def test_attaches_apcore_module(self) -> None:
        client = APCore()

        @client.module(id="math.add")
        def add(a: int, b: int) -> int:
            return a + b

        assert hasattr(add, "apcore_module")
        assert isinstance(add.apcore_module, FunctionModule)  # type: ignore[attr-defined]

    def test_preserves_function_name(self) -> None:
        client = APCore()

        @client.module(id="math.add")
        def add(a: int, b: int) -> int:
            return a + b

        assert add.__name__ == "add"

    def test_with_description_only(self) -> None:
        """Verify decorator works with explicit id but no description override."""
        client = APCore()

        @client.module(id="util.identity", description="identity function")
        def my_func(x: int) -> int:
            return x

        assert client.registry.count == 1
        assert callable(my_func)
        assert my_func(42) == 42
        assert my_func.apcore_module.description == "identity function"  # type: ignore[attr-defined]

    def test_custom_metadata(self) -> None:
        client = APCore()

        @client.module(
            id="math.add",
            description="Add two numbers",
            tags=["math"],
            version="2.0.0",
        )
        def add(a: int, b: int) -> int:
            return a + b

        fm = add.apcore_module  # type: ignore[attr-defined]
        assert fm.description == "Add two numbers"
        assert fm.tags == ["math"]
        assert fm.version == "2.0.0"

    @pytest.mark.asyncio
    async def test_async_function(self) -> None:
        client = APCore()

        @client.module(id="async.greet")
        async def greet(name: str) -> str:
            return f"Hello, {name}"

        assert callable(greet)
        result = await greet("World")
        assert result == "Hello, World"

    def test_global_module_decorator_returns_function(self) -> None:
        import apcore

        module_id = "global.test.add"

        @apcore.module(id=module_id)
        def add(a: int, b: int) -> int:
            return a + b

        try:
            assert callable(add)
            assert not isinstance(add, FunctionModule)
            assert add(3, 4) == 7
        finally:
            apcore._default_client.registry.unregister(module_id)


# ---------------------------------------------------------------------------
# T3: Construction tests
# ---------------------------------------------------------------------------


class TestAPCoreConstruction:
    def test_default_construction(self) -> None:
        client = APCore()
        assert isinstance(client.registry, Registry)
        assert isinstance(client.executor, Executor)
        assert client.executor.is_governed
        assert not hasattr(client, "config")

    def test_custom_registry(self) -> None:
        registry = Registry()
        client = APCore(registry=registry)
        assert client.registry is registry

    def test_custom_executor(self) -> None:
        registry = Registry()
        executor = Executor(registry=registry, governed=True)
        client = APCore(registry=registry, executor=executor)
        assert client.executor is executor

    def test_registry_controls_the_lookup_on_a_prebuilt_executor(self) -> None:
        executor = Executor(
            registry=Registry(),
            governed=True,
            authorizer=AllowAllAuthorizer(),
            audit_sink=InMemoryAuditSink(),
        )
        client = APCore(executor=executor)

        @client.module(id="test.toggle")
        def toggle_target() -> int:
            return 1

        try:
            client.registry.disable("test.toggle")
            with pytest.raises(ModuleDisabledError):
                client.call("test.toggle")
            with pytest.raises(ModuleDisabledError):
                executor.call_with_trace("test.toggle", strategy="standard")
            client.registry.enable("test.toggle")
            assert client.call("test.toggle") == {"result": 1}
        finally:
            client.close()

    def test_disabled_registration_is_isolated_to_its_own_registry(self) -> None:
        client_a = _client_for_execution()
        client_b = _client_for_execution()

        @client_a.module(id="test.toggle")
        @client_b.module(id="test.toggle")
        def toggle_target() -> int:
            return 1

        try:
            client_a.registry.disable("test.toggle")
            with pytest.raises(ModuleDisabledError):
                client_a.call("test.toggle")
            assert client_b.call("test.toggle") == {"result": 1}
        finally:
            client_a.close()
            client_b.close()


# ---------------------------------------------------------------------------
# T3: Register tests
# ---------------------------------------------------------------------------


class TestRegister:
    def test_register_class_module(self) -> None:
        client = _client_for_execution()

        class AddInput(BaseModel):
            a: int
            b: int

        class AddOutput(BaseModel):
            result: int

        class AddModule:
            input_schema = AddInput
            output_schema = AddOutput
            description = "Add two numbers"

            def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                return {"result": inputs["a"] + inputs["b"]}

        client.register("math.add", AddModule())
        assert client.registry.has("math.add")

        result = client.call("math.add", {"a": 10, "b": 5})
        assert result == {"result": 15}


# ---------------------------------------------------------------------------
# T3: Call tests
# ---------------------------------------------------------------------------


class TestCall:
    def test_call_sync(self) -> None:
        client = _client_for_execution()

        @client.module(id="math.add")
        def add(a: int, b: int) -> int:
            return a + b

        result = client.call("math.add", {"a": 10, "b": 5})
        assert result == {"result": 15}

    @pytest.mark.asyncio
    async def test_call_async(self) -> None:
        client = _client_for_execution()

        @client.module(id="math.add")
        def add(a: int, b: int) -> int:
            return a + b

        result = await client.call_async("math.add", {"a": 10, "b": 5})
        assert result == {"result": 15}

    def test_call_not_found(self) -> None:
        client = APCore()
        with pytest.raises(ModuleNotFoundError):
            client.call("nonexistent.module", {"a": 1})


class TestValidate:
    async def test_validate_async_runs_preview_on_the_callers_loop(self) -> None:
        client = _client_for_execution()
        loop = asyncio.get_running_loop()
        pending_summary: asyncio.Future[str] = loop.create_future()

        class PreviewModule:
            description = "Preview an inventory update"
            input_schema = {"type": "object"}
            output_schema = {"type": "object"}

            def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                raise AssertionError("Preflight must skip module execution")

            async def preview(self, inputs: dict[str, Any], context: Context) -> PreviewResult:
                return PreviewResult(
                    changes=[Change(action="update", target="inventory", summary=await pending_summary)]
                )

        client.register("inventory.update", PreviewModule())
        loop.call_soon(pending_summary.set_result, "Update stock count")

        result = await client.validate_async("inventory.update")

        assert result.valid
        assert [change.summary for change in result.predicted_changes] == ["Update stock count"]

    async def test_version_hint_selects_the_same_schema_and_governance_as_call(self) -> None:
        registry = Registry()
        client = _client_for_execution(registry)
        module_id = "inventory.update"

        def update_count(count: int) -> int:
            return count

        def update_name(name: str) -> str:
            return name

        registry.register(
            module_id,
            FunctionModule(update_count, module_id),
            version="1.0.0",
            metadata={"annotations": {"requires_approval": True}},
        )
        registry.register(module_id, FunctionModule(update_name, module_id), version="2.0.0")

        inputs = {"count": 7}
        assert not client.validate(module_id, inputs).valid
        result = client.validate(module_id, inputs, version_hint="<2.0.0")
        assert result.valid
        assert result.requires_approval
        assert await client.validate_async(module_id, inputs, version_hint="<2.0.0") == result
        assert await client.call_async(module_id, inputs, version_hint="<2.0.0") == {"result": 7}

        missing = await client.validate_async(module_id, inputs, version_hint=">=3.0.0")
        assert not missing.valid
        assert any(check.check == "module_lookup" and not check.passed for check in missing.checks)


# ---------------------------------------------------------------------------
# T3: Use (middleware) tests
# ---------------------------------------------------------------------------


class TestUse:
    def test_use_returns_self(self) -> None:
        client = APCore()
        mw = _TrackingMiddleware()
        result = client.use(mw)
        assert result is client

    def test_use_chaining(self) -> None:
        client = APCore()
        mw1 = _TrackingMiddleware()
        mw2 = _TrackingMiddleware()
        result = client.use(mw1).use(mw2)
        assert result is client

    def test_governed_use_invokes_after_observer(self) -> None:
        client = _client_for_execution()
        mw = _TrackingMiddleware()
        client.use(mw)

        @client.module(id="math.add")
        def add(a: int, b: int) -> int:
            return a + b

        client.call("math.add", {"a": 1, "b": 2})
        assert not mw.before_called
        assert mw.after_called


# ---------------------------------------------------------------------------
# T4: ListModules tests
# ---------------------------------------------------------------------------


class TestListModules:
    def test_empty(self) -> None:
        client = APCore()
        assert client.list_modules() == []

    def test_with_entries(self) -> None:
        client = APCore()

        @client.module(id="math.add")
        def add(a: int, b: int) -> int:
            return a + b

        @client.module(id="greet.hello")
        def hello(name: str) -> str:
            return f"Hello, {name}"

        modules = client.list_modules()
        assert modules == ["greet.hello", "math.add"]

    def test_filter_prefix(self) -> None:
        client = APCore()

        @client.module(id="math.add")
        def add(a: int, b: int) -> int:
            return a + b

        @client.module(id="greet.hello")
        def hello(name: str) -> str:
            return f"Hello, {name}"

        modules = client.list_modules(prefix="math")
        assert modules == ["math.add"]

    def test_filter_tags(self) -> None:
        client = APCore()

        @client.module(id="math.add", tags=["math", "core"])
        def add(a: int, b: int) -> int:
            return a + b

        @client.module(id="greet.hello", tags=["greet"])
        def hello(name: str) -> str:
            return f"Hello, {name}"

        modules = client.list_modules(tags=["math"])
        assert modules == ["math.add"]


# ---------------------------------------------------------------------------
# T4: Global convenience functions
# ---------------------------------------------------------------------------


class TestGlobalConvenience:
    def test_global_list_modules(self) -> None:
        import apcore

        assert hasattr(apcore, "list_modules")
        assert callable(apcore.list_modules)


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


class _TrackingMiddleware(Middleware):
    """Simple middleware that records whether before/after were called."""

    def __init__(self) -> None:
        self.before_called = False
        self.after_called = False

    def before(self, module_id: str, inputs: dict[str, Any], context: Context) -> None:
        self.before_called = True

    def after(
        self,
        module_id: str,
        inputs: dict[str, Any],
        output: dict[str, Any],
        context: Context,
    ) -> None:
        self.after_called = True
