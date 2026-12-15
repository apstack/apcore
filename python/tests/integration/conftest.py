"""Shared fixtures for integration tests."""

from __future__ import annotations

import sys
from importlib import import_module

import pytest

from apcore import AllowAllAuthorizer, NoopAuditSink
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import StaticAllowlistAuthorizer
from apcore.context import Context
from apcore.executor import Executor
from apcore.registry import Registry


# --- Module file templates ---

GREET_MODULE = """\
from pydantic import BaseModel


class GreetInput(BaseModel):
    name: str


class GreetOutput(BaseModel):
    message: str


class GreetModule:
    input_schema = GreetInput
    output_schema = GreetOutput
    description = "Greet module"
    tags = ["greet"]

    def execute(self, inputs, context=None):
        return {"message": f"Hello, {inputs['name']}!"}
"""

FAILING_MODULE = """\
from pydantic import BaseModel, ConfigDict


class FailingInput(BaseModel):
    model_config = ConfigDict(extra="allow")


class FailingOutput(BaseModel):
    model_config = ConfigDict(extra="allow")


class FailingModule:
    input_schema = FailingInput
    output_schema = FailingOutput
    description = "Failing module"
    tags = ["failing"]

    def execute(self, inputs, context=None):
        raise RuntimeError("module execution failed")
"""

ASYNC_GREET_MODULE = """\
from pydantic import BaseModel


class AsyncGreetInput(BaseModel):
    name: str


class AsyncGreetOutput(BaseModel):
    message: str


class AsyncGreetModule:
    input_schema = AsyncGreetInput
    output_schema = AsyncGreetOutput
    description = "Async greet module"
    tags = ["greet", "async"]

    async def execute(self, inputs, context=None):
        return {"message": f"Hello, {inputs['name']}!"}
"""

# --- Fixtures ---


@pytest.fixture
def int_extensions_dir(tmp_path):
    """Create a temp directory with importable integration test module files."""
    ext_dir = tmp_path / "int_extensions"
    ext_dir.mkdir()

    (ext_dir / "greet.py").write_text(GREET_MODULE)
    (ext_dir / "failing.py").write_text(FAILING_MODULE)
    (ext_dir / "async_greet.py").write_text(ASYNC_GREET_MODULE)

    sys.path.insert(0, str(ext_dir))
    yield ext_dir
    sys.path.remove(str(ext_dir))
    for name in ["greet", "failing", "async_greet"]:
        sys.modules.pop(name, None)


@pytest.fixture
def int_registry(int_extensions_dir):
    """Registry with discovered integration test modules."""
    registry = Registry()
    for module_id, name in (
        ("greet", "GreetModule"),
        ("failing", "FailingModule"),
        ("async_greet", "AsyncGreetModule"),
    ):
        loaded = import_module(module_id)
        registry.register(module_id, getattr(loaded, name)())
    return registry


@pytest.fixture
def int_executor(int_registry):
    """Executor with integration test registry, no ACL."""
    return Executor(registry=int_registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())


@pytest.fixture
def int_authorized_executor(int_registry: Registry) -> Executor:
    """Governed executor allowing an external caller to invoke greet."""
    return Executor(
        registry=int_registry,
        governed=True,
        authorizer=StaticAllowlistAuthorizer([(None, "greet")]),
        audit_sink=InMemoryAuditSink(),
    )


@pytest.fixture
def int_context():
    """Fresh context for integration tests."""
    return Context.create()
