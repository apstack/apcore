"""Tests for ErrorHistoryMiddleware."""

from __future__ import annotations

from unittest.mock import MagicMock

from apcore.errors import ModuleError, ModuleNotFoundError
from apcore.middleware.base import Middleware
from apcore.perception import ErrorHistory, ErrorHistoryMiddleware


class TestErrorHistoryMiddleware:
    def test_middleware_inherits_base(self) -> None:
        history = ErrorHistory()
        mw = ErrorHistoryMiddleware(history)
        assert isinstance(mw, Middleware)

    def test_on_error_records_module_error(self) -> None:
        history = ErrorHistory()
        mw = ErrorHistoryMiddleware(history)
        error = ModuleError(code="TIMEOUT", message="timed out", ai_guidance="retry")
        mw.on_error("payment.charge", {}, error, MagicMock())
        entries = history.entries()
        assert len(entries) == 1
        assert entries[0].module_id == "payment.charge"
        assert entries[0].error_code == "TIMEOUT"
        assert entries[0].message == str(error)

    def test_on_error_records_generic_exception_by_type(self) -> None:
        history = ErrorHistory()
        mw = ErrorHistoryMiddleware(history)
        mw.on_error("payment.charge", {}, ValueError("bad"), MagicMock())
        entries = history.entries()
        assert len(entries) == 1
        assert entries[0].error_code == "ValueError"

    def test_on_error_records_module_error_subclass(self) -> None:
        history = ErrorHistory()
        mw = ErrorHistoryMiddleware(history)
        error = ModuleNotFoundError(module_id="x")
        mw.on_error("x", {}, error, MagicMock())
        entries = history.entries()
        assert len(entries) == 1

    def test_on_error_returns_none(self) -> None:
        history = ErrorHistory()
        mw = ErrorHistoryMiddleware(history)
        result = mw.on_error("m", {}, ModuleError(code="E", message="e"), MagicMock())
        assert result is None

    def test_on_error_returns_none_for_generic(self) -> None:
        history = ErrorHistory()
        mw = ErrorHistoryMiddleware(history)
        result = mw.on_error("m", {}, ValueError("x"), MagicMock())
        assert result is None

    def test_before_returns_none(self) -> None:
        history = ErrorHistory()
        mw = ErrorHistoryMiddleware(history)
        assert mw.before("m", {}, MagicMock()) is None

    def test_after_returns_none(self) -> None:
        history = ErrorHistory()
        mw = ErrorHistoryMiddleware(history)
        assert mw.after("m", {}, {}, MagicMock()) is None
