//! Cross-language conformance for two high-drift fixtures wired into the
//! data-driven runner. Pulls each fixture from the canonical `apcore` spec
//! repository (resolved via `CONFORMANCE_SPEC_REPO` or the sibling `../apcore/`
//! directory) and exercises the corresponding Rust SDK behavior.
//!
//! Fixtures:
//!   * `sensitive_keys_default` (D-54) — canonical default `sensitive_keys`
//!     list, redaction behavior, and override-replaces semantics.
//!   * `error_fingerprinting`   — UUID/timestamp/numeric normalization and
//!     fingerprint-based dedup in `ErrorHistory`.
use serde_json::Value;

use apcore::perception::error_history::{
    compute_error_fingerprint as compute_fingerprint, ErrorHistory,
};
use apcore::utils::redaction::{RedactionConfig, DEFAULT_SENSITIVE_KEYS};

// ---------------------------------------------------------------------------
// Fixture loading (mirrors conformance_test.rs::load_fixture)
// ---------------------------------------------------------------------------

use crate::conformance_env::find_fixtures_root;

fn load_fixture(name: &str) -> Value {
    let path = find_fixtures_root().join(format!("{name}.json"));
    let content = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("Failed to read fixture: {}", path.display()));
    serde_json::from_str(&content).unwrap_or_else(|e| panic!("Invalid JSON in {name}: {e}"))
}

// ---------------------------------------------------------------------------
// 1. sensitive_keys_default (D-54)
// ---------------------------------------------------------------------------

fn build_redaction(tc: &Value) -> RedactionConfig {
    match tc["construction"].as_str().unwrap_or("default") {
        "default" => RedactionConfig::with_default_sensitive_keys(),
        "override" => {
            let entries: Vec<String> = tc["override_sensitive_keys"]
                .as_array()
                .expect("override case requires override_sensitive_keys array")
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            RedactionConfig::builder().sensitive_keys(entries).build()
        }
        other => panic!("unknown construction mode: {other}"),
    }
}

#[test]
fn conformance_sensitive_keys_default() {
    let fixture = load_fixture("sensitive_keys_default");
    let cases = fixture["test_cases"].as_array().unwrap();

    for tc in cases {
        let id = tc["id"].as_str().unwrap();

        // Case 1: assert the canonical default list verbatim.
        if id == "default_list_is_canonical_16_entries" {
            let expected: Vec<String> = tc["expected"]["sensitive_keys"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            let length = usize::try_from(tc["expected"]["length"].as_u64().unwrap())
                .expect("length fits in usize");

            assert_eq!(
                DEFAULT_SENSITIVE_KEYS.len(),
                length,
                "FAIL [{id}]: DEFAULT_SENSITIVE_KEYS length"
            );
            let actual: Vec<String> = DEFAULT_SENSITIVE_KEYS
                .iter()
                .map(|s| (*s).to_string())
                .collect();
            assert_eq!(
                actual, expected,
                "FAIL [{id}]: DEFAULT_SENSITIVE_KEYS list does not match canonical order"
            );
            continue;
        }

        // Cases 2..4: redaction-behavior assertions.
        let cfg = build_redaction(tc);
        let mut input = tc["input"].clone();
        cfg.redact(&mut input);

        let expected = &tc["expected"];
        for (key, expected_value) in expected.as_object().unwrap() {
            let actual = input
                .get(key)
                .unwrap_or_else(|| panic!("FAIL [{id}]: missing key {key:?} after redact"));
            assert_eq!(actual, expected_value, "FAIL [{id}]: key {key:?} mismatch");
        }
    }
}

// ---------------------------------------------------------------------------
// 2. error_fingerprinting
// ---------------------------------------------------------------------------

#[test]
fn conformance_error_fingerprinting() {
    use std::collections::HashSet;

    let fixture = load_fixture("error_fingerprinting");
    let cases = fixture["test_cases"].as_array().unwrap();

    for tc in cases {
        let id = tc["id"].as_str().unwrap();
        let errors = tc["errors"].as_array().unwrap();
        let expected = &tc["expected"];

        // Compute fingerprints and group counts. Per the fixture description,
        // callers SHOULD substitute caller_id when stack traces are
        // unavailable; if `top_frame` is supplied we use that as the
        // top_frame_hash surrogate instead.
        let mut fp_counts: std::collections::HashMap<String, u64> =
            std::collections::HashMap::new();
        let mut fps_in_order: Vec<String> = Vec::new();
        let mut distinct: HashSet<String> = HashSet::new();

        for err in errors {
            let error_code = err["error_code"].as_str().unwrap();
            let frame = err
                .get("top_frame")
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| err["caller_id"].as_str().unwrap());
            let message = err["message"].as_str().unwrap();
            let fp = compute_fingerprint(error_code, frame, message);
            *fp_counts.entry(fp.clone()).or_insert(0) += 1;
            distinct.insert(fp.clone());
            fps_in_order.push(fp);
        }

        if let Some(expected_distinct) = expected.get("fingerprints_distinct") {
            assert_eq!(
                distinct.len() as u64,
                expected_distinct.as_u64().unwrap(),
                "FAIL [{id}]: fingerprints_distinct"
            );
        }
        if let Some(expected_entry_count) = expected.get("entry_count") {
            assert_eq!(
                distinct.len() as u64,
                expected_entry_count.as_u64().unwrap(),
                "FAIL [{id}]: entry_count (distinct fingerprints)"
            );
        }
        if let Some(expected_first_count) = expected.get("first_entry_count") {
            // first_entry_count = number of times the first-seen fingerprint
            // recurred (its count after all errors are recorded).
            let first_fp = &fps_in_order[0];
            let count = fp_counts[first_fp];
            assert_eq!(
                count,
                expected_first_count.as_u64().unwrap(),
                "FAIL [{id}]: first_entry_count"
            );
        }
    }

    let history = ErrorHistory::new(50, None);
    for message in [
        "Connection timed out for request a1b2c3d4-e5f6-7890-abcd-ef1234567890",
        "Connection timed out for request 11111111-2222-3333-4444-555555555555",
    ] {
        history.record("MODULE_EXECUTE_ERROR", "executor.db.query", message, None);
    }
    let entries = history.list_entries(Some("executor.db.query"));
    assert_eq!(entries.len(), 1, "ErrorHistory must dedup UUID-only diffs");
    assert_eq!(entries[0].count, 2, "dedup should bump count");
}
