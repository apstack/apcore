use super::Registry;
use crate::context::Context;
use crate::errors::ModuleError;
use crate::module::Module;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashMap;

struct Noop;

#[async_trait]
impl Module for Noop {
    fn input_schema(&self) -> Value {
        json!({})
    }
    fn output_schema(&self) -> Value {
        json!({})
    }
    fn description(&self) -> &'static str {
        "noop"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

#[test]
fn output_declaration_does_not_follow_the_same_module_arc_across_registration() {
    let registry = Registry::new();
    let name = "test.declaration";
    registry.register_module(name, Box::new(Noop)).unwrap();
    let original = registry.capture_output_declaration(name).unwrap();
    assert_eq!(original.schema(), &json!({}));
    assert!(!original.is_streaming());
    assert!(original.is_current());

    let module = registry.get(name).unwrap().unwrap();
    let descriptor = registry.get_definition(name).unwrap().unwrap();
    assert!(registry.unregister(name).unwrap());
    registry
        .reinstate_internal(name, module, descriptor)
        .unwrap();
    assert!(!original.is_current());
    assert!(registry
        .capture_output_declaration(name)
        .unwrap()
        .is_current());
}

#[test]
fn output_declaration_rejects_schema_mismatch_and_version_promotion() {
    let registry = Registry::new();
    let name = "test.declaration";
    registry.register_module(name, Box::new(Noop)).unwrap();
    let original = registry.capture_output_declaration(name).unwrap();
    registry
        .register_versioned(name, Box::new(Noop), Some("2.0.0"), None)
        .unwrap();
    assert!(!original.is_current());
    assert!(registry
        .capture_output_declaration(name)
        .unwrap()
        .is_current());

    let mut descriptor = registry.get_definition(name).unwrap().unwrap();
    descriptor.output_schema = json!({"type": "object"});
    assert!(registry.unregister(name).unwrap());
    registry.register(name, Box::new(Noop), descriptor).unwrap();
    assert!(!registry
        .capture_output_declaration(name)
        .unwrap()
        .is_current());
}

fn deprecation_metadata() -> HashMap<String, Value> {
    let mut metadata = HashMap::new();
    metadata.insert(
        "x-deprecation".to_string(),
        json!({
            "deprecated_since": "0.9.0",
            "sunset_version": "1.0.0",
            "sunset_date": "2027-01-31",
            "migration_guide": "Use executor.email.send_email_v2",
        }),
    );
    metadata
}

#[test]
fn sunset_date_is_derived_from_x_deprecation() {
    // apcore-python reads `sunset_date` out of the `x-deprecation` block;
    // every Rust descriptor builder used to hard-code `None`, so a
    // deprecated module reported no sunset date at all.
    let registry = Registry::new();
    registry
        .register_versioned(
            "executor.email.send_email",
            Box::new(Noop),
            Some("0.9.0"),
            Some(deprecation_metadata()),
        )
        .expect("register");

    let desc = registry
        .get_definition("executor.email.send_email")
        .expect("get_definition")
        .expect("descriptor");
    assert_eq!(desc.sunset_date.as_deref(), Some("2027-01-31"));
}

#[test]
fn sunset_date_stays_none_without_x_deprecation() {
    let registry = Registry::new();
    registry
        .register_versioned("executor.email.send", Box::new(Noop), None, None)
        .expect("register");

    let desc = registry
        .get_definition("executor.email.send")
        .expect("get_definition")
        .expect("descriptor");
    assert!(desc.sunset_date.is_none());
}

#[test]
fn an_explicit_sunset_date_is_not_overwritten() {
    let registry = Registry::new();
    let descriptor = crate::registry::registry::ModuleDescriptor {
        module_id: "executor.email.legacy".to_string(),
        name: None,
        description: "noop".to_string(),
        documentation: None,
        input_schema: json!({}),
        output_schema: json!({}),
        version: "0.9.0".to_string(),
        tags: vec![],
        annotations: None,
        examples: vec![],
        metadata: deprecation_metadata(),
        display: None,
        sunset_date: Some("2026-12-01".to_string()),
        dependencies: vec![],
        enabled: true,
    };
    registry
        .register("executor.email.legacy", Box::new(Noop), descriptor)
        .expect("register");

    let desc = registry
        .get_definition("executor.email.legacy")
        .expect("get_definition")
        .expect("descriptor");
    assert_eq!(desc.sunset_date.as_deref(), Some("2026-12-01"));
}

#[test]
fn deprecation_warning_fires_on_the_read_not_on_registration() {
    // D-89 / spec v1.59.0. This crate used to record the marker (and emit)
    // from the shared REGISTRATION core, and its reads never warned at all
    // — which loses the notice outright for a host that registers before
    // installing a `tracing` subscriber, because the marker is written
    // whether or not anything was listening and no later read can re-emit.
    //
    // This test reads the private marker set, so it proves WHERE the entry
    // is recorded, not that a subscriber received anything. The emitted
    // warning is counted in tests/test_deprecation_warning_cadence.rs,
    // which is the assertion that survives deleting the `tracing::warn!`.
    let registry = Registry::new();

    registry
        .register_versioned(
            "executor.email.send_email",
            Box::new(Noop),
            Some("0.9.0"),
            Some(deprecation_metadata()),
        )
        .expect("register");
    assert!(
        registry.deprecation_warned.lock().is_empty(),
        "registration must not consume the once-per-notice budget"
    );

    // The first read records it; further reads do not.
    for _ in 0..5 {
        let _ = registry.get_definition("executor.email.send_email");
    }
    assert_eq!(registry.deprecation_warned.lock().len(), 1);
}

#[test]
fn the_deprecation_dedupe_key_carries_the_notice_and_survives_unregister() {
    // D-89 / spec v1.59.0. A re-registration carrying the SAME notice is
    // silent — `watch()` re-runs discovery as an unregister + re-register,
    // so clearing the key there re-warns for every deprecated module on
    // every hot reload. A re-registration carrying a CHANGED notice warns,
    // which is what keying on the block buys and what this crate used to
    // swallow.
    let registry = Registry::new();

    let register = |version: &str, metadata: HashMap<String, Value>| {
        registry
            .register_versioned(
                "executor.email.send_email",
                Box::new(Noop),
                Some(version),
                Some(metadata),
            )
            .expect("register");
        let _ = registry.get_definition("executor.email.send_email");
    };

    register("0.9.0", deprecation_metadata());
    assert_eq!(registry.deprecation_warned.lock().len(), 1);

    // Same notice, same version: no new entry.
    registry
        .unregister("executor.email.send_email")
        .expect("unregister");
    register("0.9.0", deprecation_metadata());
    assert_eq!(
        registry.deprecation_warned.lock().len(),
        1,
        "an unchanged notice must not be recorded twice"
    );

    // Changed notice, same version: a new entry.
    registry
        .unregister("executor.email.send_email")
        .expect("unregister");
    let mut changed = HashMap::new();
    changed.insert(
        "x-deprecation".to_string(),
        json!({
            "deprecated_since": "0.9.0",
            "sunset_version": "0.10.0",
            "sunset_date": "2026-06-30",
            "migration_guide": "Use executor.email.send_email_v2",
        }),
    );
    register("0.9.0", changed);
    assert_eq!(
        registry.deprecation_warned.lock().len(),
        2,
        "a CHANGED notice on a re-registered module must warn"
    );

    // A different VERSION is still a different notice.
    registry
        .unregister("executor.email.send_email")
        .expect("unregister");
    register("0.10.0", deprecation_metadata());
    assert_eq!(registry.deprecation_warned.lock().len(), 3);
}
