// Regression tests: enum wire-format serialization (D2-001)
//
// Each test verifies that a Rust enum variant serializes to the exact JSON string
// expected by the Python and TypeScript SDKs on the wire.

use apcore::registry::validation::{ConflictSeverity, ConflictType};

// ---------------------------------------------------------------------------
// ConflictType — snake_case wire format
// ---------------------------------------------------------------------------

#[test]
fn conflict_type_duplicate_id_serializes_to_snake_case() {
    let json = serde_json::to_string(&ConflictType::DuplicateId).unwrap();
    assert_eq!(json, r#""duplicate_id""#);
}

#[test]
fn conflict_type_reserved_word_serializes_to_snake_case() {
    let json = serde_json::to_string(&ConflictType::ReservedWord).unwrap();
    assert_eq!(json, r#""reserved_word""#);
}

#[test]
fn conflict_type_case_collision_serializes_to_snake_case() {
    let json = serde_json::to_string(&ConflictType::CaseCollision).unwrap();
    assert_eq!(json, r#""case_collision""#);
}

#[test]
fn conflict_type_deserializes_from_snake_case() {
    let value: ConflictType = serde_json::from_str(r#""duplicate_id""#).unwrap();
    assert_eq!(value, ConflictType::DuplicateId);

    let value: ConflictType = serde_json::from_str(r#""reserved_word""#).unwrap();
    assert_eq!(value, ConflictType::ReservedWord);

    let value: ConflictType = serde_json::from_str(r#""case_collision""#).unwrap();
    assert_eq!(value, ConflictType::CaseCollision);
}

// ---------------------------------------------------------------------------
// ConflictSeverity — snake_case wire format
// ---------------------------------------------------------------------------

#[test]
fn conflict_severity_error_serializes_to_snake_case() {
    let json = serde_json::to_string(&ConflictSeverity::Error).unwrap();
    assert_eq!(json, r#""error""#);
}

#[test]
fn conflict_severity_warning_serializes_to_snake_case() {
    let json = serde_json::to_string(&ConflictSeverity::Warning).unwrap();
    assert_eq!(json, r#""warning""#);
}

#[test]
fn conflict_severity_deserializes_from_snake_case() {
    let value: ConflictSeverity = serde_json::from_str(r#""error""#).unwrap();
    assert_eq!(value, ConflictSeverity::Error);

    let value: ConflictSeverity = serde_json::from_str(r#""warning""#).unwrap();
    assert_eq!(value, ConflictSeverity::Warning);
}

// ---------------------------------------------------------------------------
// ConflictResult round-trip
// ---------------------------------------------------------------------------

#[test]
fn conflict_result_round_trips_via_json() {
    use apcore::registry::validation::ConflictResult;

    let original = ConflictResult {
        conflict_type: ConflictType::DuplicateId,
        severity: ConflictSeverity::Error,
        message: "Module ID 'foo.bar' is already registered".to_string(),
    };

    let json = serde_json::to_string(&original).unwrap();
    assert!(
        json.contains(r#""duplicate_id""#),
        "expected snake_case conflict_type in JSON"
    );
    assert!(
        json.contains(r#""error""#),
        "expected snake_case severity in JSON"
    );

    let restored: ConflictResult = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, original);
}
