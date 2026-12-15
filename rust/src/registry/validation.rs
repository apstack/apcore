// APCore Protocol — Registry validation & ID conflict detection utilities
// Spec reference: Module interface validation & Algorithm A03

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Category of a detected module ID conflict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictType {
    /// The exact ID is already registered.
    DuplicateId,
    /// The first ID segment matches a reserved word.
    ReservedWord,
    /// The ID differs only in case from an existing ID.
    CaseCollision,
}

/// Severity level of a detected module ID conflict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictSeverity {
    /// The conflict is a hard error — registration must be rejected.
    Error,
    /// The conflict is a warning — registration is allowed but discouraged.
    Warning,
}

/// Result of an ID conflict check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictResult {
    /// The category of conflict that was detected.
    pub conflict_type: ConflictType,
    /// How severe the conflict is.
    pub severity: ConflictSeverity,
    /// Human-readable conflict description.
    pub message: String,
}

/// Check if a new module ID conflicts with existing IDs or reserved words (Algorithm A03).
#[allow(clippy::implicit_hasher)]
#[must_use]
pub fn detect_id_conflicts(
    new_id: &str,
    existing_ids: &HashSet<String>,
    reserved_words: &[&str],
    lowercase_map: Option<&HashMap<String, String>>,
) -> Option<ConflictResult> {
    if existing_ids.contains(new_id) {
        return Some(ConflictResult {
            conflict_type: ConflictType::DuplicateId,
            severity: ConflictSeverity::Error,
            message: format!("Module ID '{new_id}' is already registered"),
        });
    }

    if let Some(first_segment) = new_id.split('.').next() {
        if reserved_words.contains(&first_segment) {
            return Some(ConflictResult {
                conflict_type: ConflictType::ReservedWord,
                severity: ConflictSeverity::Error,
                message: format!("Module ID '{new_id}' contains reserved word '{first_segment}'"),
            });
        }
    }

    let normalized_new = new_id.to_lowercase();
    if let Some(lc_map) = lowercase_map {
        if let Some(existing) = lc_map.get(&normalized_new) {
            if existing != new_id {
                return Some(ConflictResult {
                    conflict_type: ConflictType::CaseCollision,
                    severity: ConflictSeverity::Warning,
                    message: format!(
                        "Module ID '{new_id}' has a case collision with existing '{existing}'"
                    ),
                });
            }
        }
    } else {
        for existing_id in existing_ids {
            if existing_id.to_lowercase() == normalized_new && existing_id != new_id {
                return Some(ConflictResult {
                    conflict_type: ConflictType::CaseCollision,
                    severity: ConflictSeverity::Warning,
                    message: format!(
                        "Module ID '{new_id}' has a case collision with existing '{existing_id}'"
                    ),
                });
            }
        }
    }

    None
}

/// Validate that a module descriptor contains the required fields.
///
/// Returns a list of validation error strings. Empty list means valid.
///
/// This is the Rust equivalent of the Python/TypeScript `validate_module`
/// function. Since Rust modules are statically typed, the primary use case
/// is validating dynamically loaded descriptors or JSON-based module
/// definitions rather than runtime type inspection.
///
/// Aligned with `apcore-python.validate_module` and
/// `apcore-typescript.validateModule`.
#[must_use]
pub fn validate_descriptor(descriptor: &serde_json::Value) -> Vec<String> {
    let mut errors = Vec::new();

    // Check input_schema
    match descriptor
        .get("input_schema")
        .or_else(|| descriptor.get("inputSchema"))
    {
        None => {
            errors
                .push("Missing or invalid input_schema: must be a JSON Schema object".to_string());
        }
        Some(v) if !v.is_object() => {
            errors
                .push("Missing or invalid input_schema: must be a JSON Schema object".to_string());
        }
        _ => {}
    }

    // Check output_schema
    match descriptor
        .get("output_schema")
        .or_else(|| descriptor.get("outputSchema"))
    {
        None => errors
            .push("Missing or invalid output_schema: must be a JSON Schema object".to_string()),
        Some(v) if !v.is_object() => errors
            .push("Missing or invalid output_schema: must be a JSON Schema object".to_string()),
        _ => {}
    }

    // Check description
    match descriptor.get("description") {
        None => errors.push("Missing or empty description".to_string()),
        Some(v) => {
            if let Some(s) = v.as_str() {
                if s.is_empty() {
                    errors.push("Missing or empty description".to_string());
                }
            } else {
                errors.push("Missing or empty description".to_string());
            }
        }
    }

    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_descriptor() {
        let desc = serde_json::json!({
            "input_schema": {"type": "object"},
            "output_schema": {"type": "object"},
            "description": "A test module"
        });
        assert_eq!(validate_descriptor(&desc), Vec::<String>::new());
    }

    #[test]
    fn test_missing_input_schema() {
        let desc = serde_json::json!({
            "output_schema": {"type": "object"},
            "description": "A test module"
        });
        let errors = validate_descriptor(&desc);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("input_schema"));
    }

    #[test]
    fn test_missing_description() {
        let desc = serde_json::json!({
            "input_schema": {"type": "object"},
            "output_schema": {"type": "object"}
        });
        let errors = validate_descriptor(&desc);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("description"));
    }

    #[test]
    fn test_empty_description() {
        let desc = serde_json::json!({
            "input_schema": {"type": "object"},
            "output_schema": {"type": "object"},
            "description": ""
        });
        let errors = validate_descriptor(&desc);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("description"));
    }

    #[test]
    fn test_all_missing() {
        let desc = serde_json::json!({});
        let errors = validate_descriptor(&desc);
        assert_eq!(errors.len(), 3);
    }
}
