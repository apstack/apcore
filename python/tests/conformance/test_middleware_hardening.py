"""Drive Core middleware registration and async detection from the Core fixture."""

from __future__ import annotations

import inspect
from typing import Any

import pytest

from apcore.context import Context
from apcore.executor import Executor, ExecutorSettings
from apcore.registry import Registry

from .canonical_fixtures import load_fixture

FIXTURE = load_fixture("middleware_lifecycle.json")
CASES = {case["id"]: case for case in FIXTURE["test_cases"]}


def _resolve_inspect_method(case: dict[str, Any], name: str) -> Any:
    """Resolve the `inspect` predicate the fixture names, e.g. `iscoroutinefunction`.

    The fixture may spell it bare or module-qualified (`inspect.isawaitable`).
    A name `inspect` does not expose fails loudly rather than falling back.
    """
    attr = name.split(".")[-1]
    method = getattr(inspect, attr, None)
    assert callable(method), (
        f"[{case['id']}] the fixture names detection method {name!r}, which `inspect` " f"does not expose"
    )
    return method


def test_async_detection_coroutine_function() -> None:
    case = CASES["async_detection_coroutine_function"]
    expected = case["expected"]
    # Driver-applicability precondition (NOT an SDK expectation): a case
    # retargeted at another language must not keep silently passing here.
    assert case["input"]["language"] == "python", (
        f"[{case['id']}] this is the Python driver; case declares " f"language={case['input']['language']!r}"
    )
    # RESOLVE the detector the fixture names instead of asserting its name
    # against a literal copy of itself — using the value is what makes a fixture
    # change bite here (apcore-python#32 / aiperceivable/apcore#81).
    detect = _resolve_inspect_method(case, case["input"]["detection_method"])

    async def async_handler() -> None:
        return None

    def sync_handler() -> None:
        return None

    assert (
        detect(async_handler) is expected["is_async"]
    ), f"[{case['id']}] {case['input']['detection_method']} must detect an async def handler"
    assert (
        detect(sync_handler) is False
    ), f"[{case['id']}] {case['input']['detection_method']} must reject a plain def handler"

    wrong = expected["incorrect_method_result"]
    detect_wrong = _resolve_inspect_method(case, wrong["method"])
    assert detect_wrong(async_handler) is wrong["result_on_uncalled_function"], f"[{case['id']}] {wrong['note']}"

    coroutine = async_handler()
    try:
        assert detect_wrong(coroutine) is True, (
            f"[{case['id']}] isawaitable is only true once the function has been CALLED — "
            f"which is why it cannot be used for handler detection"
        )
    finally:
        coroutine.close()


def test_every_fixture_case_has_a_driver() -> None:
    assert set(CASES) == {
        "async_detection_coroutine_function",
        "remove_clears_the_duplicate_identity_entry",
        "use_twice_still_warns_about_the_duplicate",
    }


class TestRemoveClearsTheDuplicateIdentityEntry:
    """D-114, driven from `middleware_lifecycle.json`.

    The registry records the FIRST registration so a duplicate can be traced back
    to it. A stale entry corrupts that record in both directions: it names a
    registration that no longer exists, and it teaches the operator to ignore a
    warning that will next fire for a genuine duplicate.
    """

    class _MW:
        name = "audit"
        priority = 0

        async def before(self, ctx: Any) -> None:  # pragma: no cover - never invoked
            return None

    @staticmethod
    def _duplicate_warnings(caplog: pytest.LogCaptureFixture) -> int:
        return sum(1 for r in caplog.records if "uplicate" in r.getMessage())

    def _run(self, sequence: list[str], caplog: pytest.LogCaptureFixture) -> int:
        executor = Executor(registry=Registry(), settings=ExecutorSettings())
        middleware = self._MW()
        # Only the steps AFTER the first `use` are observed: the first
        # registration never warns, and counting it would make both cases 1.
        executor.use(middleware)
        caplog.clear()
        for step in sequence[1:]:
            if step == "use":
                executor.use(middleware)
            elif step == "remove":
                executor.remove(middleware)
            else:  # pragma: no cover - the fixture declares only these two
                raise AssertionError(f"unknown step {step!r}")
        return self._duplicate_warnings(caplog)

    def test_remove_clears_the_duplicate_identity_entry(self, caplog: pytest.LogCaptureFixture) -> None:
        case = CASES["remove_clears_the_duplicate_identity_entry"]
        with caplog.at_level("WARNING"):
            count = self._run(case["input"]["sequence"], caplog)
        assert count == case["expected"]["duplicate_warnings"], (
            f"[{case['id']}] a removed registration must not be reported as the duplicate "
            f"a later `use` collides with; got {count} warning(s)"
        )

    def test_use_twice_still_warns_about_the_duplicate(self, caplog: pytest.LogCaptureFixture) -> None:
        # The control. Without it an SDK that simply stopped warning passes, and
        # the decision is about CLEARING the entry, not dropping the warning.
        case = CASES["use_twice_still_warns_about_the_duplicate"]
        with caplog.at_level("WARNING"):
            count = self._run(case["input"]["sequence"], caplog)
        assert (
            count == case["expected"]["duplicate_warnings"]
        ), f"[{case['id']}] a genuine duplicate must still warn; got {count} warning(s)"
