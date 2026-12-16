// APCore Protocol — Pure in-memory JSON Schema $ref resolver (0.35 Core)
// Zero filesystem I/O, zero YAML dependency; available under `--no-default-features`.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::errors::{ErrorCode, ModuleError};

/// Pure in-memory JSON Schema `$ref` resolver with zero filesystem I/O.
///
/// Resolves local JSON Pointers (`#/...`) and pre-loaded cross-document references
/// (`doc_id` or `doc_id#/...`) from an injected document map while enforcing cycle
/// detection (`SCHEMA_CIRCULAR_REF`), maximum depth (`SCHEMA_MAX_DEPTH_EXCEEDED`),
/// and missing-target errors (`SCHEMA_NOT_FOUND`).
#[derive(Debug, Clone)]
pub struct InMemoryRefResolver {
    documents: HashMap<String, Value>,
    max_depth: usize,
}

#[derive(Clone, Copy)]
struct DocumentBase<'a> {
    document: &'a Value,
    fallback: Option<&'a Value>,
}

impl Default for InMemoryRefResolver {
    fn default() -> Self {
        Self::new(HashMap::new(), 32)
    }
}

impl InMemoryRefResolver {
    #[must_use]
    pub fn new(documents: HashMap<String, Value>, max_depth: usize) -> Self {
        Self {
            documents,
            max_depth,
        }
    }

    /// Register or replace an in-memory schema document under `doc_id`.
    pub fn add_document(&mut self, doc_id: impl Into<String>, document: Value) {
        self.documents.insert(doc_id.into(), document);
    }

    #[must_use]
    pub fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// Resolve all `$ref` nodes in `schema` purely in memory.
    ///
    /// # Errors
    /// Returns [`ErrorCode::SchemaCircularRef`], [`ErrorCode::SchemaMaxDepthExceeded`],
    /// or [`ErrorCode::SchemaNotFound`] on invalid/cyclic/deep/missing references.
    pub fn resolve(&self, schema: &Value) -> Result<Value, ModuleError> {
        self.resolve_with_base(
            schema,
            DocumentBase {
                document: schema,
                fallback: None,
            },
        )
    }

    /// Resolve a node relative to its containing document. Local pointers may
    /// fall back to the node's own definitions when the document has no target.
    /// References into another document use that document's definitions alone.
    pub fn resolve_in_document(
        &self,
        node: &Value,
        document: &Value,
        fallback: Option<&Value>,
    ) -> Result<Value, ModuleError> {
        self.resolve_with_base(node, DocumentBase { document, fallback })
    }

    fn resolve_with_base(
        &self,
        node: &Value,
        base: DocumentBase<'_>,
    ) -> Result<Value, ModuleError> {
        let root_doc_id = base
            .document
            .get("$id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .unwrap_or("");
        let mut visited: HashSet<(String, String)> = HashSet::new();
        visited.insert((root_doc_id.to_string(), String::new()));
        if !root_doc_id.is_empty() {
            visited.insert((String::new(), String::new()));
        }
        self.resolve_node(node, base, root_doc_id, root_doc_id, &visited, 0)
    }

    fn resolve_node(
        &self,
        node: &Value,
        base: DocumentBase<'_>,
        current_doc_id: &str,
        entry_root_doc_id: &str,
        visited: &HashSet<(String, String)>,
        depth: usize,
    ) -> Result<Value, ModuleError> {
        match node {
            Value::Object(map) => {
                if let Some(ref_str) = map.get("$ref").and_then(Value::as_str) {
                    let siblings: Map<String, Value> = map
                        .iter()
                        .filter(|(k, _)| k.as_str() != "$ref")
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    return self.resolve_ref(
                        ref_str,
                        base,
                        current_doc_id,
                        entry_root_doc_id,
                        visited,
                        depth,
                        &siblings,
                        false,
                    );
                }
                let mut out = Map::with_capacity(map.len());
                for (k, v) in map {
                    out.insert(
                        k.clone(),
                        self.resolve_node(
                            v,
                            base,
                            current_doc_id,
                            entry_root_doc_id,
                            visited,
                            depth,
                        )?,
                    );
                }
                Ok(Value::Object(out))
            }
            Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.resolve_node(
                        item,
                        base,
                        current_doc_id,
                        entry_root_doc_id,
                        visited,
                        depth,
                    )?);
                }
                Ok(Value::Array(out))
            }
            other => Ok(other.clone()),
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn resolve_ref(
        &self,
        ref_string: &str,
        base: DocumentBase<'_>,
        current_doc_id: &str,
        entry_root_doc_id: &str,
        visited: &HashSet<(String, String)>,
        depth: usize,
        siblings: &Map<String, Value>,
        from_ref_chain: bool,
    ) -> Result<Value, ModuleError> {
        if depth >= self.max_depth {
            return Err(ModuleError::new(
                ErrorCode::SchemaMaxDepthExceeded,
                format!(
                    "Maximum reference depth {} exceeded resolving: {ref_string}",
                    self.max_depth
                ),
            ));
        }

        let (doc_part, pointer) = match ref_string.split_once('#') {
            Some((d, p)) => (d, p),
            None => (ref_string, ""),
        };

        let (target_root, target_doc_id) = if doc_part.is_empty() {
            (base.document, current_doc_id)
        } else if let Some(doc) = self.documents.get(doc_part) {
            (doc, doc_part)
        } else if base.document.get("$id").and_then(Value::as_str) == Some(doc_part) {
            (base.document, doc_part)
        } else {
            return Err(ModuleError::new(
                ErrorCode::SchemaNotFound,
                format!("Schema not found: {ref_string}"),
            ));
        };

        let resolved_siblings: Map<String, Value> = if siblings.is_empty() {
            Map::new()
        } else {
            match self.resolve_node(
                &Value::Object(siblings.clone()),
                base,
                current_doc_id,
                entry_root_doc_id,
                visited,
                depth,
            )? {
                Value::Object(m) => m,
                _ => Map::new(),
            }
        };

        let visit_key = (target_doc_id.to_string(), pointer.to_string());
        if visited.contains(&visit_key) {
            // Direct alias cycles and recursive refs inside external documents cannot be
            // safely preserved as bare `#/...` pointers in the caller's root document.
            if from_ref_chain || target_doc_id != entry_root_doc_id {
                return Err(ModuleError::new(
                    ErrorCode::SchemaCircularRef,
                    format!("Circular schema reference detected: {ref_string}"),
                ));
            }
            let local_ref = if pointer.is_empty() {
                "#".to_string()
            } else {
                format!("#{pointer}")
            };
            let mut preserved = Map::new();
            preserved.insert("$ref".to_string(), Value::String(local_ref));
            for (k, v) in resolved_siblings {
                preserved.insert(k, v);
            }
            return Ok(Value::Object(preserved));
        }

        let target_base = DocumentBase {
            document: target_root,
            fallback: base
                .fallback
                .filter(|_| std::ptr::eq(target_root, base.document)),
        };
        let target = Self::navigate_pointer(target_root, pointer, ref_string).or_else(|error| {
            target_base
                .fallback
                .and_then(|node| Self::navigate_pointer(node, pointer, ref_string).ok())
                .ok_or(error)
        })?;
        let mut next_visited = visited.clone();
        next_visited.insert(visit_key);

        let resolved = if let Some(nested_ref) = target
            .as_object()
            .and_then(|o| o.get("$ref"))
            .and_then(Value::as_str)
        {
            let nested_siblings: Map<String, Value> = target
                .as_object()
                .map(|o| {
                    o.iter()
                        .filter(|(k, _)| k.as_str() != "$ref")
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect()
                })
                .unwrap_or_default();
            self.resolve_ref(
                nested_ref,
                target_base,
                target_doc_id,
                entry_root_doc_id,
                &next_visited,
                depth + 1,
                &nested_siblings,
                true,
            )?
        } else {
            self.resolve_node(
                target,
                target_base,
                target_doc_id,
                entry_root_doc_id,
                &next_visited,
                depth + 1,
            )?
        };

        Ok(Self::merge_siblings(resolved, resolved_siblings))
    }

    fn is_annotation_key(key: &str) -> bool {
        matches!(
            key,
            "title"
                | "description"
                | "default"
                | "deprecated"
                | "readOnly"
                | "writeOnly"
                | "examples"
                | "$comment"
                | "contentEncoding"
                | "contentMediaType"
                | "contentSchema"
        ) || key.starts_with("x-")
    }

    fn is_container_key(key: &str) -> bool {
        matches!(key, "$schema" | "$id" | "$defs" | "definitions")
    }

    fn is_unevaluated_key(key: &str) -> bool {
        matches!(key, "unevaluatedProperties" | "unevaluatedItems")
    }

    fn merge_siblings(resolved: Value, resolved_siblings: Map<String, Value>) -> Value {
        if resolved_siblings.is_empty() {
            return resolved;
        }
        match resolved {
            Value::Bool(true) => Value::Object(resolved_siblings),
            Value::Bool(false) => Value::Bool(false),
            Value::Object(mut obj) => {
                let has_assertion = resolved_siblings
                    .keys()
                    .any(|k| !Self::is_annotation_key(k) && !Self::is_container_key(k));
                if !has_assertion {
                    for (k, v) in resolved_siblings {
                        obj.insert(k, v);
                    }
                    return Value::Object(obj);
                }
                // Draft 2020-12 §8.2.3.1 & §11: keep container, annotation/extension, and
                // `unevaluated*` keywords on the outer object; only remaining assertion/applicator
                // siblings form a second `allOf` branch.
                let mut combined = Map::new();
                let mut other_siblings = Map::new();
                for (k, v) in resolved_siblings {
                    if Self::is_container_key(&k)
                        || Self::is_unevaluated_key(&k)
                        || Self::is_annotation_key(&k)
                    {
                        combined.insert(k, v);
                    } else {
                        other_siblings.insert(k, v);
                    }
                }
                let mut branches = vec![Value::Object(obj)];
                if !other_siblings.is_empty() {
                    branches.push(Value::Object(other_siblings));
                }
                combined.insert("allOf".to_string(), Value::Array(branches));
                Value::Object(combined)
            }
            other => other,
        }
    }

    fn navigate_pointer<'a>(
        document: &'a Value,
        pointer: &str,
        ref_string: &str,
    ) -> Result<&'a Value, ModuleError> {
        let missing = || {
            ModuleError::new(
                ErrorCode::SchemaNotFound,
                format!("Schema not found: {ref_string}"),
            )
        };
        let mut decoded = decode_fragment(pointer).ok_or_else(&missing)?;
        if !decoded.is_empty() && !decoded.starts_with('/') {
            decoded.insert(0, '/');
        }
        document.pointer(&decoded).ok_or_else(missing)
    }
}

pub(crate) fn decode_fragment(fragment: &str) -> Option<String> {
    let encoded = fragment.as_bytes();
    let mut decoded = Vec::with_capacity(encoded.len());
    let mut index = 0;
    while index < encoded.len() {
        if encoded[index] == b'%' {
            let digits = std::str::from_utf8(encoded.get(index + 1..index + 3)?).ok()?;
            decoded.push(u8::from_str_radix(digits, 16).ok()?);
            index += 3;
        } else {
            decoded.push(encoded[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}
