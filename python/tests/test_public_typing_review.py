"""Check public SDK calls from a typed consumer, independently of library-only mypy."""

import subprocess
import sys
from pathlib import Path


def test_consumer_context_and_function_module(tmp_path: Path) -> None:
    consumer = tmp_path / "consumer.py"
    consumer.write_text('''
from typing import Any, assert_type
from apcore import Context
from apcore.decorator import FunctionModule

class Services:
    def ping(self) -> int: return 42

ctx = Context.deserialize({"trace_id": "t"})
assert_type(ctx.services, None)
assert_type(Context[Services].deserialize({"trace_id": "t"}).services, None)

async def echo(message: str) -> str:
    return message

def sync_echo(message: str) -> str:
    return message

async def invoke() -> None:
    fm = FunctionModule(echo, "demo.async")
    assert_type(await fm.execute(inputs={"message": "ok"}, context=ctx), dict[str, Any])
    assert_type(await fm.execute({"message": "ok"}, ctx), dict[str, Any])
    sm = FunctionModule(sync_echo, "demo.sync")
    assert_type(sm.execute(inputs={"message": "ok"}, context=ctx), dict[str, Any])
''', encoding="utf-8")
    result = subprocess.run(
        [sys.executable, "-m", "mypy", "--strict", "--follow-imports=silent", str(consumer)],
        cwd=Path(__file__).resolve().parents[1], text=True, capture_output=True,
    )
    assert result.returncode == 0, result.stdout + result.stderr
