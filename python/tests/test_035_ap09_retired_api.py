"""AP-09 & §3.2 retirement verification for APCore 0.35 Python Core."""

from __future__ import annotations

import subprocess
import sys

import pytest

import apcore
import apcore.perception as perception
from apcore import APCore, APCoreOptions, Executor, InMemoryAuditSink, Registry
from apcore.errors import ModuleDisabledError, ModuleNotFoundError
from apcore.perception import (
    ErrorHistory,
    ErrorHistoryObserver,
    ThresholdAlertObserver,
    UsageCollector,
    UsageObserver,
)


def test_retired_root_exports_are_absent() -> None:
    retired = (
        "_default_client",
        "call",
        "call_async",
        "close",
        "describe",
        "list_modules",
        "register",
        "remove",
        "stream",
        "use",
        "use_after",
        "use_before",
        "validate",
        "Middleware",
        "BeforeMiddleware",
        "AfterMiddleware",
        "MiddlewareManager",
        "RetrySignal",
        "ExecutionStrategy",
        "PipelineEngine",
        "AlwaysDenyHandler",
        "AutoApproveHandler",
        "CallbackApprovalHandler",
        "GovernedApprovalHandler",
        "InMemoryGovernedApprovalHandler",
        "NoopAuditSink",
    )
    for name in retired:
        assert not hasattr(apcore, name), f"Retired symbol apcore.{name} must not exist"
        assert name not in apcore.__all__, f"Retired symbol {name} must not be in apcore.__all__"
    assert not callable(getattr(apcore, "module", None)), "Top-level @apcore.module decorator must be retired"
    assert "module" not in apcore.__all__


def test_retired_subpath_imports_are_blocked() -> None:
    with pytest.raises(ImportError):
        from apcore.middleware.base import Middleware, RetrySignal  # noqa: F401
    with pytest.raises(ImportError):
        from apcore.middleware import Middleware as RootMiddleware  # noqa: F401
    with pytest.raises(ImportError):
        from apcore.pipeline import ExecutionStrategy, PipelineEngine  # noqa: F401


def test_retired_executor_and_client_methods_are_absent() -> None:
    for method in ("use", "use_before", "use_after", "remove", "middlewares", "bind_governed_approval_handler"):
        assert not hasattr(Executor, method), f"Retired method Executor.{method} must not exist"
    for method in ("use", "use_before", "use_after", "remove"):
        assert not hasattr(APCore, method), f"Retired method APCore.{method} must not exist"


def test_retired_perception_middlewares_are_absent_and_observers_work() -> None:
    for name in ("ErrorHistoryMiddleware", "UsageMiddleware", "ThresholdAlertMiddleware"):
        assert not hasattr(perception, name), f"Retired perception.{name} must not exist"

    history = ErrorHistory()
    usage = UsageCollector()
    alerts: list[object] = []

    app = APCore(
        options=APCoreOptions(
            outcome_observers=(
                ErrorHistoryObserver(history),
                UsageObserver(usage),
                ThresholdAlertObserver(
                    on_alert=alerts.append,
                    collector=usage,
                    error_rate_threshold=0.5,
                    min_calls=2,
                ),
            )
        )
    )

    @app.module(id="demo.ok", description="succeeds")
    def ok() -> dict[str, int]:
        return {"v": 1}

    @app.module(id="demo.fail", description="fails")
    def fail() -> dict[str, int]:
        raise RuntimeError("boom")

    assert app.call("demo.ok", {}) == {"v": 1}
    with pytest.raises(Exception):
        app.call("demo.fail", {})
    with pytest.raises(Exception):
        app.call("demo.fail", {})

    assert usage.summary("demo.ok").total_calls == 1
    assert usage.summary("demo.fail").error_count == 2
    assert len(history.entries()) == 1
    assert len(alerts) == 1


def test_core_errors_contain_no_system_tool_names() -> None:
    not_found = ModuleNotFoundError("missing.cap")
    disabled = ModuleDisabledError("disabled.cap")
    assert "system." not in (not_found.ai_guidance or "")
    assert "system." not in (disabled.ai_guidance or "")


def test_contract_import_purity_does_not_load_executor_or_governed() -> None:
    code = (
        "import sys, apcore.contract as c; "
        "assert 'apcore.executor' not in sys.modules; "
        "assert 'apcore.governed' not in sys.modules; "
        "assert hasattr(c, 'capability'); "
        "assert hasattr(c, 'ApprovalHandler')"
    )
    proc = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, check=False)
    assert proc.returncode == 0, proc.stderr
