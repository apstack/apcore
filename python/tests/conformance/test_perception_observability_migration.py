"""Drive pure-memory ErrorHistory and pattern redaction cases."""

import pytest

from apcore.perception.error_history import ErrorHistory, compute_fingerprint, normalize_message
from apcore.utils.redaction import redact_sensitive

from .canonical_fixtures import load_fixture

CASES = {case["id"]: case for case in load_fixture("perception_pure_memory.json")["test_cases"]}
REDACTION_CASES = {case["id"]: case for case in load_fixture("schema_redaction.json")["test_cases"]}


def test_error_history_eviction() -> None:
    case = CASES["error_history_evicts_oldest_first"]
    params, expected = case["input"], case["expected"]
    history = ErrorHistory(max_entries=params["max_total_entries"])
    records = [*params["existing_entries"], params["new_entry"]]
    for now_ms, record in enumerate(sorted(records, key=lambda entry: entry["last_seen_at"])):
        history.record(record["code"], record["module_id"], record["code"], now_ms=now_ms)

    codes = [entry.error_code for entry in history.entries()]
    assert len(codes) == expected["total_entries"]
    assert codes == expected["remaining_entry_codes"]
    assert expected["evicted_entry_code"] not in codes


def test_error_history_deduplication() -> None:
    case = CASES["error_fingerprint_dedup_same_error"]
    history = ErrorHistory()
    for record in case["input"]["records"]:
        history.record(record["code"], record["module_id"], record["message"])

    expected = case["expected"]
    assert len(history) == expected["total_entries"]
    assert history.top(1)[0].count == expected["entry_count"]


def test_fingerprint_normalization() -> None:
    case = CASES["error_fingerprint_normalization"]
    params, expected = case["input"], case["expected"]
    assert [normalize_message(message) for message in params["messages"]] == expected["normalized_messages"]
    fingerprints = {compute_fingerprint(params["code"], params["module_id"], message) for message in params["messages"]}
    assert (len(fingerprints) == 1) is expected["fingerprints_equal"]


def test_distinct_error_fingerprints() -> None:
    case = CASES["fingerprint_different_errors_no_collision"]
    fingerprints = {
        compute_fingerprint(entry["code"], entry["module_id"], entry["message"]) for entry in case["input"]["entries"]
    }
    assert (len(fingerprints) == 1) is case["expected"]["fingerprints_equal"]


@pytest.mark.parametrize("case_id", ["redaction_field_pattern_match", "redaction_value_pattern_match"])
def test_redaction_preserves_correlation(case_id: str) -> None:
    case = REDACTION_CASES[case_id]
    params, expected = case["input"], case["expected"]
    settings = params["redaction_config"]
    entry = params["log_entry"]
    result = redact_sensitive(
        entry,
        {},
        sensitive_keys=settings["field_patterns"],
        regex_patterns=settings["value_patterns"],
        replacement=settings["replacement"],
    )
    assert result["inputs"] == expected["logged_inputs"]
    for field in ("trace_id", "caller_id", "module_id"):
        assert (result.get(field) == entry[field]) is expected[f"{field}_present"]
