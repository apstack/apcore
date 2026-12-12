"""Integration tests for the registry system and public API validation."""

from __future__ import annotations

from pathlib import Path
from typing import Any
from unittest.mock import MagicMock

import yaml
from pydantic import BaseModel



# ---------------------------------------------------------------------------
# Module file helpers
# ---------------------------------------------------------------------------


def _write_module_file(
    directory: Path,
    filename: str,
    class_name: str,
    description: str = "A test module",
    tags: list[str] | None = None,
) -> Path:
    """Write a valid module .py file to a directory."""
    tags_str = repr(tags or [])
    content = f"""from pydantic import BaseModel

class TestInput(BaseModel):
    value: str

class TestOutput(BaseModel):
    result: str

class {class_name}:
    input_schema = TestInput
    output_schema = TestOutput
    description = "{description}"
    tags = {tags_str}

    def execute(self, inputs, context=None):
        return {{"result": inputs["value"]}}
"""
    file_path = directory / filename
    file_path.parent.mkdir(parents=True, exist_ok=True)
    file_path.write_text(content)
    return file_path


def _write_meta_yaml(directory: Path, module_stem: str, meta: dict[str, Any]) -> Path:
    """Write a companion _meta.yaml file."""
    meta_path = directory / f"{module_stem}_meta.yaml"
    meta_path.write_text(yaml.dump(meta, default_flow_style=False))
    return meta_path


# =========================================================================
# Public API Import Tests
# =========================================================================


class TestPublicAPI:
    def test_import_registry(self) -> None:
        """from apcore.registry import Registry works."""
        from apcore.registry import Registry

        assert Registry is not None
        assert callable(Registry)

    def test_import_module_descriptor(self) -> None:
        """from apcore.registry import ModuleDescriptor works."""
        from apcore.registry import ModuleDescriptor

        assert ModuleDescriptor is not None

    def test_import_validate_module(self) -> None:
        """from apcore.registry import validate_module works."""
        from apcore.registry import validate_module

        assert callable(validate_module)


# =========================================================================
# Integration Tests: End-to-End Flows
# =========================================================================


class TestEndToEnd:
    def test_register_unregister_callbacks(self) -> None:
        """register() -> on callback fired -> unregister() -> on callback fired."""
        from apcore.registry.registry import Registry

        reg = Registry()

        class TestMod:
            input_schema = type("I", (BaseModel,), {"__annotations__": {"value": str}})
            output_schema = type("O", (BaseModel,), {"__annotations__": {"result": str}})
            description = "test"

            def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
                return {"result": "ok"}

        register_mock = MagicMock()
        unregister_mock = MagicMock()
        reg.on("register", register_mock)
        reg.on("unregister", unregister_mock)

        mod = TestMod()
        reg.register("test.mod", mod)
        register_mock.assert_called_once_with("test.mod", mod)

        assert reg.unregister("test.mod") is True
        unregister_mock.assert_called_once_with("test.mod", mod)

    def test_conftest_fixtures_smoke(self, registry: Any, sample_module_class: type) -> None:
        """Smoke test: conftest fixtures work correctly."""
        from apcore.registry.registry import Registry

        assert isinstance(registry, Registry)
        assert hasattr(sample_module_class, "input_schema")
        assert hasattr(sample_module_class, "output_schema")
        assert hasattr(sample_module_class, "description")


class TestDiscoveryVersionedStoreParity:
    """Regression: discover() must populate _versioned_modules so version_hint resolves."""

    def test_manual_register_default_version_aligned(self) -> None:
        """register() without version= gets DEFAULT_MODULE_VERSION, matching discover()."""
        from apcore.registry.registry import DEFAULT_MODULE_VERSION, Registry

        class PlainMod:
            input_schema = type("I", (BaseModel,), {"__annotations__": {"v": str}})
            output_schema = type("O", (BaseModel,), {"__annotations__": {"r": str}})
            description = "plain"

            def execute(self, inputs: dict[str, Any], context: Any = None) -> dict[str, Any]:
                return {"r": "ok"}

        reg = Registry()
        reg.register("mod.plain", PlainMod())
        assert reg._versioned_modules.has_version("mod.plain", DEFAULT_MODULE_VERSION)
