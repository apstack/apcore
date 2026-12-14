"""Tests for ErrorHistoryObserver (successor to retired ErrorHistoryMiddleware)."""

from __future__ import annotations

import apcore.perception as perception
from apcore.perception import ErrorHistory, ErrorHistoryObserver
from apcore.resources import Observer


class TestErrorHistoryObserver:
    def test_retired_middleware_is_absent(self) -> None:
        assert not hasattr(perception, "ErrorHistoryMiddleware")

    def test_observer_inherits_base(self) -> None:
        history = ErrorHistory()
        obs = ErrorHistoryObserver(history)
        assert isinstance(obs, Observer)

    def test_observe_records_module_error(self) -> None:
        history = ErrorHistory()
        obs = ErrorHistoryObserver(history)
        obs.observe(
            {
                "module_id": "payment.charge",
                "module_outcome": "error",
                "error_code": "TIMEOUT",
                "error_message": "timed out",
            }
        )
        entries = history.entries()
        assert len(entries) == 1
        assert entries[0].module_id == "payment.charge"
        assert entries[0].error_code == "TIMEOUT"
        assert entries[0].message == "timed out"

    def test_observe_records_fallback_error_code_when_missing(self) -> None:
        history = ErrorHistory()
        obs = ErrorHistoryObserver(history)
        obs.observe(
            {
                "module_id": "payment.charge",
                "module_outcome": "error",
                "error_message": "bad",
            }
        )
        entries = history.entries()
        assert len(entries) == 1
        assert entries[0].error_code == "MODULE_EXECUTE_ERROR"
        assert entries[0].message == "bad"

    def test_observe_ignores_success_outcome(self) -> None:
        history = ErrorHistory()
        obs = ErrorHistoryObserver(history)
        result = obs.observe(
            {
                "module_id": "payment.charge",
                "module_outcome": "success",
            }
        )
        assert result is None
        assert history.entries() == []

    def test_observe_ignores_non_dict_and_missing_module_id(self) -> None:
        history = ErrorHistory()
        obs = ErrorHistoryObserver(history)
        assert obs.observe(None) is None
        assert obs.observe({"module_outcome": "error", "error_code": "ERR"}) is None
        assert history.entries() == []
