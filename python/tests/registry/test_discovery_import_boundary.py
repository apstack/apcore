"""The default Registry imports filesystem orchestration only when asked to discover."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path


def test_in_memory_registry_does_not_load_filesystem_or_hot_reload(tmp_path: Path) -> None:
    code = """
import sys
from apcore import Registry

class Module:
    description = "An in-memory module"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}

    def execute(self, inputs, context):
        return inputs

registry = Registry(extensions_dir=sys.argv[1])
registry.register("test.module", Module())
assert registry.has("test.module")
assert registry.unregister("test.module")
assert "apcore.registry.filesystem_discovery" not in sys.modules
assert "apcore.registry.hot_reload_drain" not in sys.modules
assert "watchdog" not in sys.modules
assert "yaml" not in sys.modules

assert registry.discover() == 0
assert "apcore.registry.filesystem_discovery" in sys.modules
assert "apcore.registry.hot_reload_drain" not in sys.modules
assert "watchdog" not in sys.modules
"""
    result = subprocess.run([sys.executable, "-c", code, str(tmp_path)], capture_output=True, text=True, check=False)
    assert result.returncode == 0, result.stderr
