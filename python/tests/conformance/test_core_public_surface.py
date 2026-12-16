"""Verify the shared Core public entry surfaces."""

from importlib import import_module
from typing import Any

import pytest

from conformance.canonical_fixtures import load_fixture


@pytest.mark.parametrize("case", load_fixture("core_public_surface.json")["test_cases"], ids=lambda case: case["id"])
def test_core_public_surface(case: dict[str, Any]) -> None:
    surface = case["surface"]
    module = import_module("apcore" if surface == "root" else f"apcore.{surface}")
    name = case["python"]
    assert (name in module.__all__ and getattr(module, name, None) is not None) is case["expected"]["available"]
