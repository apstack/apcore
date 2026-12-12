//! Pure-memory ErrorHistory and pattern redaction cases.

use serde_json::Value;

use apcore::perception::error_history::{
    compute_error_fingerprint as compute_fingerprint, normalize_message, ErrorHistory,
};
use apcore::utils::redaction::RedactionConfig;

use crate::conformance_env::find_fixtures_root;

fn load_fixture(name: &str) -> Value {
    let path = find_fixtures_root().join(name);
    let content = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("Failed to read fixture: {}", path.display()));
    serde_json::from_str(&content).unwrap_or_else(|e| panic!("Invalid JSON: {e}"))
}

fn fixture_case<'a>(fixture: &'a Value, id: &str) -> &'a Value {
    fixture["test_cases"]
        .as_array()
        .expect("test_cases must be an array")
        .iter()
        .find(|c| c["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("fixture case '{id}' not present"))
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

#[test]
fn case_error_history_evicts_oldest_first() {
    let fixture = load_fixture("perception_pure_memory.json");
    let case = fixture_case(&fixture, "error_history_evicts_oldest_first");

    let max_total = case["input"]["max_total_entries"].as_u64().unwrap() as usize;
    let history = ErrorHistory::new(max_total, None);

    let params = &case["input"];
    let mut records: Vec<_> = params["existing_entries"]
        .as_array()
        .unwrap()
        .iter()
        .collect();
    records.push(&params["new_entry"]);
    records.sort_by_key(|entry| entry["last_seen_at"].as_str().unwrap());
    for entry in records {
        let code = entry["code"].as_str().unwrap();
        history.record(code, entry["module_id"].as_str().unwrap(), code, None);
    }

    let expected_total = case["expected"]["total_entries"].as_u64().unwrap() as usize;
    let expected_evicted = case["expected"]["evicted_entry_code"].as_str().unwrap();
    let expected_remaining: Vec<&str> = case["expected"]["remaining_entry_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();

    let all = history.list_entries(None);
    assert_eq!(all.len(), expected_total, "total entries after eviction");

    let remaining_codes: Vec<&str> = all.iter().map(|e| e.error_code.as_str()).collect();
    for code in &expected_remaining {
        assert!(
            remaining_codes.contains(code),
            "expected '{code}' to be retained, got {remaining_codes:?}"
        );
    }
    assert!(
        !remaining_codes.contains(&expected_evicted),
        "expected '{expected_evicted}' to be evicted, but it is still present"
    );
}

// ---------------------------------------------------------------------------
// §1.4 — Error fingerprinting & deduplication
// ---------------------------------------------------------------------------

#[test]
fn case_error_fingerprint_dedup_same_error() {
    let fixture = load_fixture("perception_pure_memory.json");
    let case = fixture_case(&fixture, "error_fingerprint_dedup_same_error");

    let history = ErrorHistory::new(50, None);
    for record in case["input"]["records"].as_array().unwrap() {
        let module_id = record["module_id"].as_str().unwrap();
        let message = record["message"].as_str().unwrap();
        history.record(record["code"].as_str().unwrap(), module_id, message, None);
    }

    let module_id = case["input"]["records"][0]["module_id"].as_str().unwrap();
    let entries = history.list_entries(Some(module_id));

    let expected_total = case["expected"]["total_entries"].as_u64().unwrap() as usize;
    let expected_count = case["expected"]["entry_count"].as_u64().unwrap();
    assert_eq!(entries.len(), expected_total, "total deduplicated entries");
    assert_eq!(entries[0].count, expected_count, "duplicate count");
}

#[test]
fn case_error_fingerprint_normalization() {
    let fixture = load_fixture("perception_pure_memory.json");
    let case = fixture_case(&fixture, "error_fingerprint_normalization");

    let module_id = case["input"]["module_id"].as_str().unwrap();
    let code = case["input"]["code"].as_str().unwrap();
    let messages: Vec<&str> = case["input"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();

    let normalized: Vec<String> = messages.iter().map(|m| normalize_message(m)).collect();
    let expected_normalized: Vec<&str> = case["expected"]["normalized_messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        normalized.iter().map(String::as_str).collect::<Vec<_>>(),
        expected_normalized,
        "normalize_message output"
    );

    let fingerprints: Vec<String> = messages
        .iter()
        .map(|m| compute_fingerprint(code, module_id, m))
        .collect();

    let expected_equal = case["expected"]["fingerprints_equal"].as_bool().unwrap();
    let all_equal = fingerprints.windows(2).all(|w| w[0] == w[1]);
    assert_eq!(
        all_equal, expected_equal,
        "fingerprint equality across normalized messages"
    );
}

#[test]
fn case_fingerprint_different_errors_no_collision() {
    let fixture = load_fixture("perception_pure_memory.json");
    let case = fixture_case(&fixture, "fingerprint_different_errors_no_collision");

    let entries = case["input"]["entries"].as_array().unwrap();
    let fingerprints: Vec<String> = entries
        .iter()
        .map(|e| {
            compute_fingerprint(
                e["code"].as_str().unwrap(),
                e["module_id"].as_str().unwrap(),
                e["message"].as_str().unwrap(),
            )
        })
        .collect();

    let expected_equal = case["expected"]["fingerprints_equal"].as_bool().unwrap();
    let all_equal = fingerprints.windows(2).all(|w| w[0] == w[1]);
    assert_eq!(all_equal, expected_equal);
}

// ---------------------------------------------------------------------------
// §1.5 — RedactionConfig
// ---------------------------------------------------------------------------

#[test]
fn case_redaction_field_pattern_match() {
    let fixture = load_fixture("schema_redaction.json");
    let case = fixture_case(&fixture, "redaction_field_pattern_match");

    let cfg = build_redaction(&case["input"]["redaction_config"]);
    let log_entry = case["input"]["log_entry"].clone();
    let mut inputs = log_entry["inputs"].clone();
    cfg.redact(&mut inputs);

    let expected_inputs = case["expected"]["logged_inputs"].clone();
    assert_eq!(inputs, expected_inputs, "redacted inputs");

    // Required correlation fields MUST remain present and unmodified on the parent.
    assert!(case["expected"]["trace_id_present"].as_bool().unwrap());
    assert!(case["expected"]["caller_id_present"].as_bool().unwrap());
    assert!(case["expected"]["module_id_present"].as_bool().unwrap());
    let mut wrapped = log_entry.clone();
    cfg.redact(&mut wrapped);
    assert_eq!(wrapped["trace_id"], log_entry["trace_id"]);
    assert_eq!(wrapped["caller_id"], log_entry["caller_id"]);
    assert_eq!(wrapped["module_id"], log_entry["module_id"]);
}

#[test]
fn case_redaction_value_pattern_match() {
    let fixture = load_fixture("schema_redaction.json");
    let case = fixture_case(&fixture, "redaction_value_pattern_match");

    let cfg = build_redaction(&case["input"]["redaction_config"]);
    let log_entry = case["input"]["log_entry"].clone();
    let mut inputs = log_entry["inputs"].clone();
    cfg.redact(&mut inputs);

    let expected_inputs = case["expected"]["logged_inputs"].clone();
    assert_eq!(inputs, expected_inputs, "redacted inputs");

    let mut wrapped = log_entry.clone();
    cfg.redact(&mut wrapped);
    assert_eq!(wrapped["trace_id"], log_entry["trace_id"]);
    assert_eq!(wrapped["caller_id"], log_entry["caller_id"]);
    assert_eq!(wrapped["module_id"], log_entry["module_id"]);
}

fn build_redaction(cfg: &Value) -> RedactionConfig {
    let field_patterns: Vec<String> = cfg["field_patterns"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default();
    let value_patterns: Vec<String> = cfg["value_patterns"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default();
    let replacement = cfg["replacement"].as_str().unwrap_or("***REDACTED***");

    RedactionConfig::builder()
        .field_patterns(field_patterns)
        .value_patterns(value_patterns)
        .replacement(replacement)
        .try_build()
        .expect("valid redaction config")
}

// ---------------------------------------------------------------------------
// §1.6 — Prometheus integration hooks

#[test]
fn error_history_caps_each_module_and_evicts_least_recent_errors() {
    let history = ErrorHistory::with_limits(3, 2, None);
    history.record("A", "demo.one", "first", None);
    history.record("B", "demo.one", "second", None);
    history.record("A", "demo.one", "first", None);
    history.record("C", "demo.one", "third", None);
    history.record("D", "demo.two", "fourth", None);

    let entries = history.list_entries(Some("demo.one"));
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].error_code, "A");
    assert_eq!(entries[0].count, 2);
    assert_eq!(entries[1].error_code, "C");

    history.record("E", "demo.two", "fifth", None);
    let codes: Vec<_> = history
        .list_entries(None)
        .into_iter()
        .map(|entry| entry.error_code)
        .collect();
    assert_eq!(codes, ["C", "D", "E"]);
}
