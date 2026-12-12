"""The default Registry imports filesystem orchestration only when asked to discover."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path


def test_registry_has_no_core_filesystem_watcher() -> None:
    from importlib.util import find_spec

    from apcore import Registry

    assert not hasattr(Registry, "watch")
    assert not hasattr(Registry, "unwatch")
    assert find_spec("apcore.registry.watcher") is None


def test_in_memory_registry_does_not_load_filesystem_or_managed_removal(tmp_path: Path) -> None:
    code = """
import sys
from apcore import Registry

class Module:
    description = "An in-memory module"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}

    def execute(self, inputs, context):
        return inputs

registry = Registry()
registry.register("test.module", Module())
assert registry.has("test.module")
assert registry.unregister("test.module")
assert "apcore.registry.filesystem_discovery" not in sys.modules
assert "apcore.registry.managed_removal" not in sys.modules
assert "watchdog" not in sys.modules
assert "yaml" not in sys.modules

assert not hasattr(registry, "discover")
assert "apcore.registry.filesystem_discovery" not in sys.modules
assert "apcore.registry.managed_removal" not in sys.modules
assert "watchdog" not in sys.modules
"""
    result = subprocess.run([sys.executable, "-c", code, str(tmp_path)], capture_output=True, text=True, check=False)
    assert result.returncode == 0, result.stderr
