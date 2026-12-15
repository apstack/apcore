"""Tests for built-in context key constants."""

from apcore.context_key import ContextKey
from apcore.context_keys import (
    METRICS_STARTS,
    REDACTED_OUTPUT,
    TRACING_SAMPLED,
    TRACING_SPANS,
)


class TestBuiltinKeys:
    def test_tracing_spans_name(self) -> None:
        assert TRACING_SPANS.name == "_apcore.mw.tracing.spans"

    def test_tracing_sampled_name(self) -> None:
        assert TRACING_SAMPLED.name == "_apcore.mw.tracing.sampled"

    def test_metrics_starts_name(self) -> None:
        assert METRICS_STARTS.name == "_apcore.mw.metrics.starts"

    def test_redacted_output_name(self) -> None:
        assert REDACTED_OUTPUT.name == "_apcore.executor.redacted_output"

    def test_all_keys_are_context_key_instances(self) -> None:
        for key in [
            TRACING_SPANS,
            TRACING_SAMPLED,
            METRICS_STARTS,
            REDACTED_OUTPUT,
        ]:
            assert isinstance(key, ContextKey)
