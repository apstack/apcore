//! Schema-directed cases from the Core redaction fixture.

use apcore::executor::redact_sensitive;
use serde_json::Value;

use crate::conformance_env::find_fixtures_root;

const SCHEMA_CASES: &[&str] = &[
    "x_sensitive_inside_an_any_of_branch_is_redacted",
    "x_sensitive_in_any_branch_redacts_the_value_whichever_branch_it_matches",
    "x_sensitive_in_an_all_of_branch_is_redacted",
    "properties_declared_inside_a_branch_are_walked",
    "a_combinator_without_a_marker_stays_visible",
    "array_items_marked_inside_a_branch_are_redacted",
];

#[test]
fn schema_redaction_walks_combinator_branches() {
    let path = find_fixtures_root().join("schema_redaction.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));
    let fixture: Value = serde_json::from_str(&raw).expect("parse redaction fixture");
    let cases = fixture["test_cases"].as_array().expect("fixture cases");
    assert_eq!(
        cases
            .iter()
            .filter(|case| case.get("schema").is_some())
            .count(),
        SCHEMA_CASES.len(),
    );
    for id in SCHEMA_CASES {
        let case = cases
            .iter()
            .find(|case| case["id"].as_str() == Some(*id))
            .unwrap_or_else(|| panic!("missing schema redaction case {id}"));
        assert!(case["schema"].is_object(), "{id} must supply a schema");
        assert_eq!(
            redact_sensitive(&case["input"], &case["schema"]),
            case["expected"],
            "redaction case {}",
            case["id"]
        );
    }
}
