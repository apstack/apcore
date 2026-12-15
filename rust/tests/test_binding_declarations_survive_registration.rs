//! Metadata and version precedence through direct Core registration.
use apcore::{Context, Registry};
use serde_json::{json, Value};
use std::collections::HashMap;

#[test]
fn a_modules_own_version_and_examples_reach_the_descriptor() {
    use apcore::decorator::FunctionModule;
    use apcore::module::{ModuleAnnotations, ModuleExample};

    let registry = Registry::new();
    let mut example = ModuleExample::default();
    example.title = "archive one order".to_string();

    let module = FunctionModule::with_description(
        ModuleAnnotations::default(),
        json!({"type": "object"}),
        json!({"type": "object"}),
        "probe".to_string(),
        None,
        vec![],
        "2.3.0",
        HashMap::new(),
        vec![example],
        move |inputs: Value, _ctx: &Context<Value>| Box::pin(async move { Ok(inputs) }),
    );
    registry
        .register_module("executor.probe.versioned", Box::new(module))
        .expect("register module");

    let descriptor = registry
        .get_definition("executor.probe.versioned")
        .expect("lookup")
        .expect("registered");

    assert_eq!(descriptor.version, "2.3.0");
    assert_eq!(
        descriptor.examples.len(),
        1,
        "both peers merge the module's examples into the descriptor"
    );
    assert_eq!(descriptor.examples[0].title, "archive one order");
}

#[test]
fn register_versioned_prefers_its_argument_then_the_module() {
    use apcore::decorator::FunctionModule;
    use apcore::module::ModuleAnnotations;

    fn probe(version: &str) -> FunctionModule {
        FunctionModule::with_description(
            ModuleAnnotations::default(),
            json!({"type": "object"}),
            json!({"type": "object"}),
            "probe".to_string(),
            Some("module docs".to_string()),
            vec![],
            version,
            HashMap::from([(
                "dependencies".to_string(),
                json!([{"module_id": "common.util", "version": ">=1.0.0"}]),
            )]),
            Vec::new(),
            move |inputs: Value, _ctx: &Context<Value>| Box::pin(async move { Ok(inputs) }),
        )
    }

    let registry = Registry::new();

    // No explicit version: fall through to the module's own.
    registry
        .register_versioned(
            "executor.probe.fallback",
            Box::new(probe("2.3.0")),
            None,
            None,
        )
        .expect("register");
    let d = registry
        .get_definition("executor.probe.fallback")
        .expect("lookup")
        .expect("registered");
    assert_eq!(d.version, "2.3.0", "module version is the fallback");
    assert_eq!(
        d.dependencies.len(),
        1,
        "and so are the module's own dependencies — parsing only the `metadata` \
         ARGUMENT left a module that declares them on ITSELF with an empty graph, \
         which `ReloadModule::topo_sort_modules` then sorts into alphabetical order"
    );
    assert_eq!(
        d.documentation.as_deref(),
        Some("module docs"),
        "the canonical four-argument form dropped `documentation` too — and it is \
         the path registry-system.md names as the cross-language-symmetric one"
    );

    // An explicit argument wins, matching apcore-python's
    // `meta.get("version") or code_version or "1.0.0"`.
    registry
        .register_versioned(
            "executor.probe.explicit",
            Box::new(probe("2.3.0")),
            Some("4.0.0"),
            None,
        )
        .expect("register");
    assert_eq!(
        registry
            .get_definition("executor.probe.explicit")
            .expect("lookup")
            .expect("registered")
            .version,
        "4.0.0",
        "the caller's explicit version outranks the module's declaration"
    );
}
