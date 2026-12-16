"""Drive schema-directed capture cases from the Core redaction fixture."""

from __future__ import annotations

from typing import Any

import pytest

from apcore.utils.redaction import AuditRedactionSettings, compile_value_regexes
from apcore.utils.redaction import DEFAULT_SENSITIVE_KEYS, redact_sensitive

from .canonical_fixtures import load_fixture

FIXTURE = load_fixture("schema_redaction.json")
SCHEMA_CASES: list[dict[str, Any]] = [case for case in FIXTURE["test_cases"] if "schema" in case]


def _build_config(case: dict[str, Any]) -> AuditRedactionSettings:
    """Turn a fixture ``redaction_config`` block into a AuditRedactionSettings."""
    spec = case["redaction_config"]
    keys = spec.get("sensitive_keys")
    if spec.get("use_defaults") or keys is None:
        # `use_defaults: true` / `sensitive_keys: null` means "the canonical
        # default list", not "no key matching".
        keys = DEFAULT_SENSITIVE_KEYS
    # `regex_patterns` is a CONSTRUCTOR argument, not an attribute to assign
    # afterwards: AuditRedactionSettings compiles it once in `__post_init__`
    # (PROTOCOL_SPEC 10.6.1 requirement 5), so a later assignment leaves the
    # compiled list behind and the value rule silently matches nothing. This
    # driver did assign it, and every regex case here went green anyway while
    # the old code recompiled per record — which is the same shape as the
    # defect the fixture exists to catch, in the harness.
    return AuditRedactionSettings(
        sensitive_keys=tuple(keys),
        compiled_regex_patterns=tuple(compile_value_regexes(spec.get("regex_patterns") or [])[0]),
        replacement=spec["replacement"],
    )


def _run_redact_sensitive(
    config: AuditRedactionSettings, payload: dict[str, Any], schema: dict[str, Any]
) -> dict[str, Any]:
    """Walk the case's schema alongside its configured redaction rules."""
    return redact_sensitive(
        dict(payload),
        schema,
        sensitive_keys=config.sensitive_keys,
        regex_patterns=config.compiled_regex_patterns,
        replacement=config.replacement,
    )


class TestRedactionViaRedactSensitive:
    """Executor capture path: Algorithm A13 `redact_sensitive`."""

    @pytest.mark.parametrize("case", SCHEMA_CASES, ids=lambda c: c["id"])
    def test_case(self, case: dict[str, Any]) -> None:
        got = _run_redact_sensitive(_build_config(case), case["input"], case["schema"])
        assert got == case["expected"]


def test_fixture_case_ids_are_covered() -> None:
    """A new fixture case must fail here rather than land undriven."""
    driven = {
        # PROTOCOL_SPEC 10.6 / A13 — x-sensitive inside combinator branches (D-152).
        "deep_capture_preserves_correlation_and_redacts_sensitive_fields",
        "dynamic_reference_uses_outer_redaction_anchor",
        "custom_capture_replacement_preserves_null_and_matches_unicode",
        "x_sensitive_inside_an_any_of_branch_is_redacted",
        "x_sensitive_in_any_branch_redacts_the_value_whichever_branch_it_matches",
        "x_sensitive_in_an_all_of_branch_is_redacted",
        "properties_declared_inside_a_branch_are_walked",
        "a_combinator_without_a_marker_stays_visible",
        "array_items_marked_inside_a_branch_are_redacted",
    }
    ids = {c["id"] for c in SCHEMA_CASES}
    assert ids == driven, (
        f"schema_redaction.json cases without a driver: {sorted(ids - driven)}; "
        f"drivers with no matching case: {sorted(driven - ids)}"
    )
