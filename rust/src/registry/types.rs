// APCore Protocol — Registry types
// Spec reference: DiscoveredFile, DepInfo

use serde::{Deserialize, Serialize};

/// Parsed dependency information from module metadata.
///
/// Aligned with `apcore-python.DependencyInfo` and
/// `apcore-typescript.DependencyInfo`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DepInfo {
    pub module_id: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub optional: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::ModuleDescriptor;

    // -------------------------------------------------------------------------
    // ModuleDescriptor
    // -------------------------------------------------------------------------

    #[test]
    fn module_descriptor_serializes_and_deserializes() {
        let desc = ModuleDescriptor {
            module_id: "math.add".to_string(),
            name: Some("Add".to_string()),
            description: "Adds two numbers".to_string(),
            documentation: Some("## Details\nAdds a and b.".to_string()),
            input_schema: serde_json::json!({"type": "object"}),
            output_schema: serde_json::json!({"type": "object"}),
            version: "1.2.3".to_string(),
            tags: vec!["math".to_string()],
            annotations: None,
            examples: vec![],
            metadata: std::collections::HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };

        let json = serde_json::to_string(&desc).expect("should serialize");
        let restored: ModuleDescriptor = serde_json::from_str(&json).expect("should deserialize");

        assert_eq!(restored.module_id, "math.add");
        assert_eq!(restored.version, "1.2.3");
        assert_eq!(restored.tags, vec!["math"]);
    }

    #[test]
    fn module_descriptor_default_version_is_1_0_0() {
        let json_str = r#"{
            "module_id": "test.module",
            "description": "A test module",
            "input_schema": {},
            "output_schema": {}
        }"#;
        let desc: ModuleDescriptor = serde_json::from_str(json_str).expect("should deserialize");
        assert_eq!(desc.version, "1.0.0");
    }

    #[test]
    fn module_descriptor_optional_fields_default_to_none_or_empty() {
        let json_str = r#"{
            "module_id": "test.module",
            "description": "A test",
            "input_schema": {},
            "output_schema": {}
        }"#;
        let desc: ModuleDescriptor = serde_json::from_str(json_str).expect("should deserialize");
        assert!(desc.name.is_none());
        assert!(desc.documentation.is_none());
        assert!(desc.annotations.is_none());
        assert!(desc.examples.is_empty());
        assert!(desc.metadata.is_empty());
        assert!(desc.sunset_date.is_none());
    }

    // -------------------------------------------------------------------------
    // DepInfo
    // -------------------------------------------------------------------------

    #[test]
    fn dep_info_serializes_and_deserializes() {
        let dep = DepInfo {
            module_id: "email.smtp".to_string(),
            version: Some("^2.0.0".to_string()),
            optional: false,
        };
        let json = serde_json::to_string(&dep).expect("should serialize");
        let restored: DepInfo = serde_json::from_str(&json).expect("should deserialize");
        assert_eq!(restored.module_id, "email.smtp");
        assert_eq!(restored.version.as_deref(), Some("^2.0.0"));
        assert!(!restored.optional);
    }

    #[test]
    fn dep_info_optional_field_defaults_to_false() {
        let json_str = r#"{"module_id": "some.dep"}"#;
        let dep: DepInfo = serde_json::from_str(json_str).expect("should deserialize");
        assert!(!dep.optional);
        assert!(dep.version.is_none());
    }

    #[test]
    fn dep_info_clone_produces_equal_value() {
        let dep = DepInfo {
            module_id: "a.b".to_string(),
            version: None,
            optional: true,
        };
        let cloned = dep.clone();
        assert_eq!(cloned.module_id, dep.module_id);
        assert_eq!(cloned.optional, dep.optional);
    }
}
