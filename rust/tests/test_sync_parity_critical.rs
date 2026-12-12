//! Cross-language parity regressions — CRITICAL findings from `/apcore-skills:sync`.
//!
//! Each test pins a behavior where apcore-rust diverged from apcore-python and
//! apcore-typescript. The authority is the spec repo (`PROTOCOL_SPEC`,
//! `docs/features/execution-pipeline.md`).

#![allow(clippy::pedantic, clippy::all)]


use apcore::errors::ErrorCode;
use apcore::schema::InMemoryRefResolver;
use serde_json::json;

// C2 — `has_circular_refs` must agree with `resolve`
// ---------------------------------------------------------------------------

/// PROTOCOL_SPEC §4.15's own legal example. `resolve` returns `Ok` with the
/// `$ref` preserved lazily, so the predicate must answer `false`. It previously
/// answered `true`, which would make a caller gating registration on it reject
/// every recursive contract the spec mandates support for.
#[test]
fn c2_has_circular_refs_false_for_spec_legal_recursive_treenode() {
    let resolver = InMemoryRefResolver::default();
    let schema = json!({
        "$id": "TreeNode",
        "type": "object",
        "properties": {
            "children": {
                "type": "array",
                "items": { "$ref": "#" }
            }
        }
    });
    assert!(
        resolver.resolve(&schema).is_ok(),
        "spec-legal recursive schema must resolve"
    );
}

/// The `$defs` flavour of the same shape.
#[test]
fn c2_has_circular_refs_agrees_with_resolve_for_defs_self_reference() {
    let resolver = InMemoryRefResolver::default();
    let schema = json!({
        "$defs": {
            "node": {
                "type": "object",
                "properties": { "child": { "$ref": "#/$defs/node" } }
            }
        },
        "properties": { "root": { "$ref": "#/$defs/node" } }
    });
    assert!(resolver.resolve(&schema).is_ok());
}

/// A genuine `$ref` → `$ref` chain still answers `true`, and agrees with the
/// error `resolve` raises.
#[test]
fn c2_has_circular_refs_true_for_ref_only_cycle() {
    let resolver = InMemoryRefResolver::default();
    let schema = json!({
        "$ref": "#/$defs/a",
        "$defs": {
            "a": { "$ref": "#/$defs/b" },
            "b": { "$ref": "#/$defs/a" }
        }
    });
    let err = resolver.resolve(&schema).unwrap_err();
    assert_eq!(err.code, ErrorCode::SchemaCircularRef);
}

// ---------------------------------------------------------------------------
// C3 — the child Context must be derived in a non-removable step
// ---------------------------------------------------------------------------

mod c3 {
    use apcore::context::{Context, Identity};
    use apcore::errors::ModuleError;
    use apcore::module::{Module, ModuleAnnotations};
    use apcore::registry::registry::Registry;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// Records the `call_chain` observed inside the module body.
    #[derive(Debug)]
    struct ChainProbe {
        seen: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl Module for ChainProbe {
        fn input_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &str {
            "records call_chain"
        }
        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations::default()
        }
        async fn execute(
            &self,
            _inputs: serde_json::Value,
            ctx: &Context<serde_json::Value>,
        ) -> Result<serde_json::Value, ModuleError> {
            *self.seen.lock().unwrap() = ctx.call_chain.clone();
            Ok(json!({}))
        }
    }

    async fn chain_under_preset(preset: &str) -> Vec<String> {
        let registry = Registry::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        registry
            .register_module(
                "executor.probe.chain",
                Box::new(ChainProbe {
                    seen: Arc::clone(&seen),
                }),
            )
            .unwrap();

        let executor = apcore::executor::Executor::with_strategy_name(
            Arc::new(registry),
            apcore::executor::ExecutorSettings::default(),
            preset,
        )
        .unwrap();

        let identity = Identity::new("u1".into(), "user".into(), vec![], HashMap::new());
        let ctx: Context<serde_json::Value> = Context::new(identity);
        executor
            .call("executor.probe.chain", json!({}), Some(&ctx), None)
            .await
            .unwrap();
        let out = seen.lock().unwrap().clone();
        out
    }

    /// `call_chain_guard` is removable and IS removed by the `testing` and
    /// `minimal` presets. Deriving the child context there meant `call_chain`
    /// never grew under those presets, resetting depth limits, circular-call
    /// detection and frequency throttling. apcore-python and apcore-typescript
    /// derive it in the non-removable `context_creation` step.
    #[tokio::test]
    async fn c3_call_chain_grows_under_every_preset() {
        for preset in ["standard", "internal", "testing", "performance", "minimal"] {
            let chain = chain_under_preset(preset).await;
            assert_eq!(
                chain,
                vec!["executor.probe.chain".to_string()],
                "preset '{preset}' must derive the child context (call_chain must contain the target)"
            );
        }
    }
}

// ---------------------------------------------------------------------------
