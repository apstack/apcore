//! Validation-only lowering of the Draft 2020-12 artifact profile.

use serde_json::{json, Map, Value};
use std::collections::HashSet;

use crate::artifacts::{is_media_type, MAX_ARTIFACT_BYTES};
use crate::utils::helpers::safe_json_u64;

const MEDIA_PATTERN: &str =
    r"^[a-z0-9][a-z0-9!#$&^_.+-]{0,126}/[a-z0-9][a-z0-9!#$&^_.+-]{0,126}(?![\s\S])";
const TAG: &str = "x-artifact-ref";
const MEDIA: &str = "x-media-types";
const MAX_BYTES: &str = "x-max-bytes";

enum SchemaChildren {
    Map,
    Array,
    TupleOrSchema,
    Single,
}

fn child_kind(keyword: &str) -> Option<SchemaChildren> {
    match keyword {
        "properties" | "patternProperties" | "definitions" | "$defs" | "dependentSchemas"
        | "dependencies" => Some(SchemaChildren::Map),
        "allOf" | "anyOf" | "oneOf" | "prefixItems" => Some(SchemaChildren::Array),
        "items" => Some(SchemaChildren::TupleOrSchema),
        "additionalProperties"
        | "propertyNames"
        | "additionalItems"
        | "contains"
        | "not"
        | "if"
        | "then"
        | "else"
        | "unevaluatedItems"
        | "unevaluatedProperties"
        | "contentSchema" => Some(SchemaChildren::Single),
        // Data and annotation keywords such as examples, enum and default
        // are not schema positions.
        _ => None,
    }
}

fn has_local_declaration(fields: &Map<String, Value>) -> bool {
    [TAG, MEDIA, MAX_BYTES]
        .iter()
        .any(|keyword| fields.contains_key(*keyword))
}

pub(super) fn has_artifact_declaration(schema: &Value) -> bool {
    schema.as_object().is_some_and(|fields| {
        has_local_declaration(fields)
            || fields
                .iter()
                .any(|(keyword, child)| match child_kind(keyword) {
                    Some(SchemaChildren::Map) => child
                        .as_object()
                        .is_some_and(|entries| entries.values().any(has_artifact_declaration)),
                    Some(SchemaChildren::Array) => child
                        .as_array()
                        .is_some_and(|entries| entries.iter().any(has_artifact_declaration)),
                    Some(SchemaChildren::TupleOrSchema) => child.as_array().map_or_else(
                        || has_artifact_declaration(child),
                        |entries| entries.iter().any(has_artifact_declaration),
                    ),
                    Some(SchemaChildren::Single) => has_artifact_declaration(child),
                    None => false,
                })
    })
}

/// Add standard assertions only to actual schema positions. The supplied tree
/// is for validation, while descriptors and schema exports keep the original.
pub(super) fn lower_artifact_references(schema: &mut Value) -> Result<bool, String> {
    lower_node(schema, true)
}

fn lower_node(schema: &mut Value, inherited_2020: bool) -> Result<bool, String> {
    let Some(fields) = schema.as_object_mut() else {
        return Ok(false);
    };
    // A tagged declaration belongs to its resource's dialect. Inspect the
    // original dialect scopes before Core removes nested declarations from
    // the validation-only tree.
    let supported = inherited_2020
        && fields.get("$schema").is_none_or(|uri| {
            matches!(
                uri.as_str(),
                Some(
                    "https://json-schema.org/draft/2020-12/schema"
                        | "https://json-schema.org/draft/2020-12/schema#"
                )
            )
        });
    let mut tagged = false;
    for (keyword, child) in &mut *fields {
        match child_kind(keyword) {
            Some(SchemaChildren::Map) => {
                if let Some(entries) = child.as_object_mut() {
                    for node in entries.values_mut() {
                        tagged |= lower_node(node, supported)?;
                    }
                }
            }
            Some(SchemaChildren::Array) => {
                if let Some(entries) = child.as_array_mut() {
                    for node in entries {
                        tagged |= lower_node(node, supported)?;
                    }
                }
            }
            Some(SchemaChildren::TupleOrSchema) => {
                if let Some(entries) = child.as_array_mut() {
                    for node in entries {
                        tagged |= lower_node(node, supported)?;
                    }
                } else {
                    tagged |= lower_node(child, supported)?;
                }
            }
            Some(SchemaChildren::Single) => tagged |= lower_node(child, supported)?,
            None => {}
        }
    }
    if !has_local_declaration(fields) {
        return Ok(tagged);
    }
    if !supported {
        return Err("Artifact reference assertions require Draft 2020-12".to_owned());
    }
    let assertion = artifact_assertion(fields)?;
    match fields.get_mut("allOf") {
        None => {
            fields.insert("allOf".to_owned(), Value::Array(vec![assertion]));
        }
        // Preserve the original schema's draft validity. The meta-schema
        // rejects allOf arrays that are empty or malformed.
        Some(Value::Array(clauses)) if !clauses.is_empty() => clauses.push(assertion),
        Some(_) => return Err("Artifact reference schema has an invalid allOf".to_owned()),
    }
    Ok(true)
}

fn artifact_assertion(fields: &Map<String, Value>) -> Result<Value, String> {
    if fields
        .get(TAG)
        .is_some_and(|value| value != &Value::Bool(true))
    {
        return Err("x-artifact-ref must be true".to_owned());
    }
    let max_bytes = fields
        .get(MAX_BYTES)
        .map_or(Ok(MAX_ARTIFACT_BYTES), |value| {
            safe_json_u64(value)
                .ok_or_else(|| "x-max-bytes must be a nonnegative safe integer".to_owned())
        })?;
    let mut media = json!({"type": "string", "pattern": MEDIA_PATTERN});
    if let Some(value) = fields.get(MEDIA) {
        let mut distinct = HashSet::new();
        if !value.as_array().is_some_and(|items| {
            !items.is_empty()
                && items.iter().all(|item| {
                    item.as_str()
                        .is_some_and(|name| is_media_type(name) && distinct.insert(name))
                })
        }) {
            return Err(
                "x-media-types must be a nonempty array of unique canonical media types".to_owned(),
            );
        }
        media["enum"] = value.clone();
    }
    Ok(json!({
        "type": "object",
        "required": ["id", "media_type", "size_bytes"],
        // The three required names and size cap close the object without
        // echoing unknown names in additionalProperties errors.
        "maxProperties": 3,
        "properties": {
            "id": {"type": "string", "minLength": 1, "maxLength": 128, "not": {"pattern": "[^A-Za-z0-9_-]"}},
            "media_type": media,
            "size_bytes": {"type": "integer", "minimum": 0, "maximum": max_bytes},
        }
    }))
}
