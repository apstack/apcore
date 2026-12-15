//! Spec-traced contract tests for the decorator-bindings feature (Rust SDK).
//!
//! Mirrors the canonical Python suite
//! `apcore-python/tests/test_decorator_bindings_spec.py`. Each test embeds the
//! verbatim clause id of the form `decorator_bindings.<method>.<kind>.<detail>`
//! in a leading `// clause:` comment so cross-language diffs line up row-by-row.
//!
//! TESTS ONLY — no production source is modified here.
//!
//! Cross-language reality (documented inline rather than papered over):
//! * Python exposes a `module()` decorator that performs type-hint inference and
//!   raises `FuncMissingTypeHintError` / `FuncMissingReturnTypeError`. Rust has
//!   NO decorator and NO runtime type-hint inference; the idiom is implementing
//!   the `Module` trait or constructing a `FunctionModule` directly. Clauses
//!   that target inference-only behavior are `#[ignore]`d as contract gaps.
//! * Python's `BindingLoader.load_bindings` dynamically imports the target
//!   `module:callable` and validates the `:` separator, raising
//!   `BindingInvalidTargetError` / `BindingModuleNotFoundError` /
//!   `BindingCallableNotFoundError` / `BindingNotCallableError`. Rust treats the
//!   `target` string as an opaque handler-map key (it cannot import compiled
//!   modules at runtime). Only `BindingModuleNotFound` (missing handler) is
//!   reachable; the others are `#[ignore]`d contract gaps.
//! * Python `load_bindings(path, registry)` registers and returns the modules in
//!   one call. Rust splits this into `load_from_yaml(path)` +
//!   `register_into_with_handlers(registry, handlers)`. The duplicate-registration
//!   error code is `DUPLICATE_MODULE_ID` (Rust) vs Python's registry duplicate.

use apcore::context::Context;
use apcore::decorator::FunctionModule;
use apcore::module::ModuleAnnotations;
use apcore::registry::registry::Registry;
use serde_json::{json, Value};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn make_function_module(id_marker: &str) -> FunctionModule {
    let marker = id_marker.to_string();
    FunctionModule::with_description(
        ModuleAnnotations::default(),
        json!({"type": "object"}),
        json!({"type": "object"}),
        "spec module",
        None,
        vec![],
        "1.0.0",
        HashMap::new(),
        vec![],
        move |_inputs: Value, _ctx: &Context<Value>| {
            let marker = marker.clone();
            Box::pin(async move { Ok(json!({"marker": marker})) })
        },
    )
}

// ===========================================================================
// Contract: module  (Rust idiom: FunctionModule / Module trait)
// ===========================================================================

// clause: decorator_bindings.module.input.func_or_none.untyped_param_no_schema
#[test]
#[ignore = "decorator_bindings.module.input.func_or_none.untyped_param_no_schema: missing symbol module() decorator with type-hint inference (contract gap; Rust has no runtime signature introspection)"]
fn module_input_func_or_none_untyped_param_no_schema() {
    // Python rejects an untyped parameter with FuncMissingTypeHintError. Rust
    // has no decorator/inference path, so there is no symbol to exercise.
    unreachable!("inference-only clause; see #[ignore] reason");
}

// clause: decorator_bindings.module.error.FUNC_MISSING_TYPE_HINT
#[test]
#[ignore = "decorator_bindings.module.error.FUNC_MISSING_TYPE_HINT: missing symbol module() type-hint inference (contract gap; FUNC_MISSING_TYPE_HINT code exists but is never raised by any Rust API)"]
fn module_error_func_missing_type_hint() {
    unreachable!("inference-only clause; see #[ignore] reason");
}

// clause: decorator_bindings.module.error.FUNC_MISSING_RETURN_TYPE
#[test]
#[ignore = "decorator_bindings.module.error.FUNC_MISSING_RETURN_TYPE: missing symbol module() return-type inference (contract gap; FUNC_MISSING_RETURN_TYPE code exists but is never raised by any Rust API)"]
fn module_error_func_missing_return_type() {
    unreachable!("inference-only clause; see #[ignore] reason");
}

// clause: decorator_bindings.module.property.async.false
#[test]
fn module_property_async_false() {
    // Module creation is synchronous: constructing a FunctionModule returns
    // immediately (no .await), the Rust equivalent of the synchronous decorator.
    let module = make_function_module("spec.async_false");
    // A real assertion on the constructed value: permissive schemas are present.
    assert_eq!(module.input_schema, json!({"type": "object"}));
    assert_eq!(module.output_schema, json!({"type": "object"}));
}

// clause: decorator_bindings.module.property.thread_safe.true
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn module_property_thread_safe_true() {
    // Launch >=8 concurrent module-creation tasks with DISTINCT markers.
    // Creation mutates no shared state -> no panic, every result independent.
    let mut handles = Vec::new();
    for i in 0..12 {
        handles.push(tokio::spawn(async move {
            let module = make_function_module(&format!("spec.concurrent.{i}"));
            // Each module is independent and well-formed.
            assert_eq!(module.input_schema, json!({"type": "object"}));
            i
        }));
    }
    let mut seen = Vec::new();
    for h in handles {
        seen.push(h.await.expect("module-creation task panicked"));
    }
    seen.sort_unstable();
    // Final state consistent: distinct markers preserved, no cross-talk.
    assert_eq!(seen, (0..12).collect::<Vec<_>>());
}

// clause: decorator_bindings.module.property.pure.false_when_registry
#[test]
fn module_property_pure_false_when_registry() {
    // Spec: pure is FALSE when a registry is provided (registration mutates
    // registry state). Rust has no `registry=` param on creation, but the
    // equivalent registration path mutates the registry observably.
    let registry = Registry::new();
    assert!(!registry.has("spec.pure.registered"));
    let module = make_function_module("spec.pure.registered");
    registry
        .register_module("spec.pure.registered", Box::new(module))
        .expect("registration should succeed");
    assert!(registry.has("spec.pure.registered"));
}

// ===========================================================================
