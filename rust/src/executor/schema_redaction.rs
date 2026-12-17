//! Local-reference traversal for schema-driven redaction.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::schema::in_memory_ref_resolver::decode_fragment;

const LOCAL_ROOT_URI: &str = "apcore://local/redaction-root";

struct LocalSchemas<'a> {
    bases: HashMap<*const Value, String>,
    drafts: HashMap<*const Value, referencing::Draft>,
    resources: HashMap<String, &'a Value>,
    anchors: HashMap<String, &'a Value>,
}

impl<'a> LocalSchemas<'a> {
    fn new(root: &'a Value) -> Self {
        let mut local = Self {
            bases: HashMap::new(),
            drafts: HashMap::new(),
            resources: HashMap::from([(LOCAL_ROOT_URI.to_string(), root)]),
            anchors: HashMap::new(),
        };
        local.index_schema(root, LOCAL_ROOT_URI, referencing::Draft::Draft202012);
        local
    }

    fn index_schema(
        &mut self,
        schema: &'a Value,
        parent_base: &str,
        parent_draft: referencing::Draft,
    ) {
        let draft = parent_draft.detect(schema).unwrap_or(parent_draft);
        self.drafts.insert(std::ptr::from_ref(schema), draft);
        let identifier = schema.get("$id").and_then(Value::as_str);
        let resolved = identifier.and_then(|id| resolve_uri(id, parent_base));
        let base = resolved.as_deref().unwrap_or(parent_base);
        let (resource, fragment) = base.split_once('#').unwrap_or((base, ""));
        if resolved.is_some() {
            if fragment.is_empty() {
                self.resources.insert(resource.to_string(), schema);
            } else {
                self.anchors.insert(base.to_string(), schema);
            }
        }
        self.bases
            .insert(std::ptr::from_ref(schema), resource.to_string());
        if let Some(anchor) = schema.get("$anchor").and_then(Value::as_str) {
            self.anchors.insert(format!("{resource}#{anchor}"), schema);
        }
        if draft == referencing::Draft::Draft202012 {
            if let Some(anchor) = schema.get("$dynamicAnchor").and_then(Value::as_str) {
                self.anchors.insert(format!("{resource}#{anchor}"), schema);
            }
        }
        for child in draft.subresources_of(schema) {
            self.index_schema(child, resource, draft);
        }
    }

    fn resolve_dynamic(
        &self,
        schema: &Value,
        reference: &str,
        scope: &[String],
    ) -> Option<&'a Value> {
        let initial = self.resolve(schema, reference)?;
        let anchor = reference
            .split_once('#')
            .and_then(|(_, fragment)| decode_fragment(fragment));
        let Some(anchor) = anchor.filter(|name| self.is_dynamic_anchor(initial, name)) else {
            return Some(initial);
        };
        for resource in scope {
            if let Some(candidate) = self.anchors.get(&format!("{resource}#{anchor}")) {
                if self.is_dynamic_anchor(candidate, &anchor) {
                    return Some(candidate);
                }
            }
        }
        Some(initial)
    }

    fn is_dynamic_anchor(&self, schema: &Value, name: &str) -> bool {
        self.drafts.get(&std::ptr::from_ref(schema)) == Some(&referencing::Draft::Draft202012)
            && schema.get("$dynamicAnchor").and_then(Value::as_str) == Some(name)
    }

    fn resolve(&self, schema: &Value, reference: &str) -> Option<&'a Value> {
        let base = self.bases.get(&std::ptr::from_ref(schema))?;
        let resolved = resolve_uri(reference, base)?;
        let (resource, fragment) = resolved.split_once('#').unwrap_or((&resolved, ""));
        let root = self.resources.get(resource)?;
        let fragment = decode_fragment(fragment)?;
        if fragment.is_empty() {
            Some(root)
        } else if fragment.starts_with('/') {
            root.pointer(&fragment)
        } else {
            self.anchors.get(&format!("{resource}#{fragment}")).copied()
        }
    }
}

fn resolve_uri(reference: &str, base: &str) -> Option<String> {
    let base = referencing::Uri::parse(base).ok()?;
    let reference = referencing::UriRef::parse(reference).ok()?;
    Some(
        reference
            .resolve_against(&base)
            .ok()?
            .normalize()
            .to_string(),
    )
}

pub(super) fn redact(value: &mut Value, schema: &Value, replacement: &str) {
    let preserve_object_root = value.is_object();
    SchemaTraversal {
        local: LocalSchemas::new(schema),
        replacement,
        patterns: HashMap::new(),
    }
    .visit(value, schema, preserve_object_root, &[]);
}

struct SchemaTraversal<'a> {
    local: LocalSchemas<'a>,
    replacement: &'a str,
    patterns: HashMap<String, Option<jsonschema::Validator>>,
}

impl<'a> SchemaTraversal<'a> {
    fn visit(
        &mut self,
        value: &mut Value,
        schema: &'a Value,
        preserve_object_root: bool,
        outer_scope: &[String],
    ) {
        let mut pending = vec![(schema, outer_scope.to_vec())];
        let mut visited = HashSet::new();
        while let Some((schema, mut scope)) = pending.pop() {
            let key = std::ptr::from_ref(schema);
            if let Some(resource) = self
                .local
                .bases
                .get(&key)
                .filter(|uri| !scope.contains(uri))
            {
                scope.push(resource.clone());
            }
            if !visited.insert((key, scope.clone())) {
                continue;
            }
            if !preserve_object_root && schema.get("x-sensitive") == Some(&Value::Bool(true)) {
                if !value.is_null() {
                    *value = Value::String(self.replacement.to_string());
                }
                return;
            }
            if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
                if let Some(target) = self.local.resolve(schema, reference) {
                    pending.push((target, scope.clone()));
                }
            }
            if self.local.drafts.get(&key) == Some(&referencing::Draft::Draft202012) {
                if let Some(reference) = schema.get("$dynamicRef").and_then(Value::as_str) {
                    if let Some(target) = self.local.resolve_dynamic(schema, reference, &scope) {
                        pending.push((target, scope.clone()));
                    }
                }
            }
            for keyword in ["allOf", "anyOf", "oneOf"] {
                if let Some(branches) = schema.get(keyword).and_then(Value::as_array) {
                    pending.extend(branches.iter().map(|branch| (branch, scope.clone())));
                }
            }
            match value {
                Value::Object(object) => {
                    let mut matched_keys: HashSet<String> = HashSet::new();
                    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
                        for (name, field_schema) in properties {
                            if let Some(field) = object.get_mut(name) {
                                matched_keys.insert(name.clone());
                                self.visit(field, field_schema, false, &scope);
                            }
                        }
                    }
                    if let Some(pattern_props) =
                        schema.get("patternProperties").and_then(Value::as_object)
                    {
                        for (pat, field_schema) in pattern_props {
                            // Always use jsonschema's exact ECMA-262 engine so patternProperties
                            // matching is 100% identical to SchemaValidator (including \s, lookaheads, etc.).
                            // Compile each pattern once per redaction traversal, not once per object node.
                            if !self.patterns.contains_key(pat) {
                                let compiled = jsonschema::options()
                                    .build(&serde_json::json!({ "type": "string", "pattern": pat }))
                                    .ok();
                                self.patterns.insert(pat.clone(), compiled);
                            }
                            let matching_names: Vec<String> = {
                                let Some(pat_validator) =
                                    self.patterns.get(pat).and_then(Option::as_ref)
                                else {
                                    continue;
                                };
                                object
                                    .keys()
                                    .filter(|k| {
                                        pat_validator.is_valid(&Value::String((*k).clone()))
                                    })
                                    .cloned()
                                    .collect()
                            };
                            for name in matching_names {
                                matched_keys.insert(name.clone());
                                if let Some(field) = object.get_mut(&name) {
                                    self.visit(field, field_schema, false, &scope);
                                }
                            }
                        }
                    }
                    if let Some(additional_schema) =
                        schema.get("additionalProperties").filter(|v| v.is_object())
                    {
                        let extra_names: Vec<String> = object
                            .keys()
                            .filter(|k| !matched_keys.contains(*k))
                            .cloned()
                            .collect();
                        for name in extra_names {
                            if let Some(field) = object.get_mut(&name) {
                                self.visit(field, additional_schema, false, &scope);
                            }
                        }
                    }
                }
                Value::Array(items) => self.visit_items(items, schema, &scope),
                _ => {}
            }
        }
    }

    fn visit_items(&mut self, items: &mut [Value], schema: &'a Value, scope: &[String]) {
        let modern_items = self.local.drafts.get(&std::ptr::from_ref(schema))
            == Some(&referencing::Draft::Draft202012);
        let prefix = modern_items
            .then(|| schema.get("prefixItems").and_then(Value::as_array))
            .flatten();
        if let Some(prefix) = prefix {
            for (item, item_schema) in items.iter_mut().zip(prefix) {
                self.visit(item, item_schema, false, scope);
            }
        }
        match schema.get("items") {
            Some(Value::Array(tuple)) if !modern_items => {
                for (item, item_schema) in items.iter_mut().zip(tuple) {
                    self.visit(item, item_schema, false, scope);
                }
                if let Some(additional) = schema.get("additionalItems") {
                    for item in items.iter_mut().skip(tuple.len()) {
                        self.visit(item, additional, false, scope);
                    }
                }
            }
            Some(Value::Array(_)) | None => {}
            Some(item_schema) => {
                for item in items.iter_mut().skip(prefix.map_or(0, Vec::len)) {
                    self.visit(item, item_schema, false, scope);
                }
            }
        }
    }
}
