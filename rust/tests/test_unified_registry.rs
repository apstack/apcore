//! Core Registry enablement and concurrency through the executor.

#[path = "governed_client.rs"]
mod governed_client;

use std::sync::Arc;

use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::module::Module;
use async_trait::async_trait;
use serde_json::{json, Value};

// ---------------------------------------------------------------------------
// Test module
// ---------------------------------------------------------------------------

struct Dummy;

#[async_trait]
impl Module for Dummy {
    fn description(&self) -> &'static str {
        "dummy"
    }
    fn input_schema(&self) -> Value {
        json!({})
    }
    fn output_schema(&self) -> Value {
        json!({})
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"ok": true}))
    }
}

#[tokio::test]
async fn apcore_constructor_works_inside_tokio_runtime() {
    let client = governed_client::governed_client();
    client.register("demo.module", Box::new(Dummy)).unwrap();
    assert_eq!(
        client
            .call("demo.module", json!({}), None, None)
            .await
            .unwrap(),
        json!({"ok": true})
    );
}

// ---------------------------------------------------------------------------
// Registry enablement applies to subsequent calls.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn registry_disable_is_observed_by_executor() {
    let module_id = "demo.module.disable_observed";
    let apcore = governed_client::governed_client();
    apcore
        .register(module_id, Box::new(Dummy))
        .expect("register should succeed");

    // Disable through the owning registry.
    let res = apcore.registry().disable(module_id);
    assert!(res.is_ok(), "disable should succeed: {res:?}");

    // Subsequent call must be blocked by the pipeline's module_lookup step.
    let err = apcore
        .call(module_id, json!({}), None, None)
        .await
        .expect_err("call on disabled module must fail");
    assert_eq!(err.code, ErrorCode::ModuleDisabled);
}

#[tokio::test]
async fn registry_enable_restores_execution() {
    let module_id = "demo.module.enable_restores";
    let apcore = governed_client::governed_client();
    apcore
        .register(module_id, Box::new(Dummy))
        .expect("register should succeed");

    apcore
        .registry()
        .disable(module_id)
        .expect("disable should succeed");
    apcore
        .registry()
        .enable(module_id)
        .expect("enable should succeed");

    let ok = apcore
        .call(module_id, json!({}), None, None)
        .await
        .expect("call after re-enable should succeed");
    assert_eq!(ok["ok"], true);
}

// ---------------------------------------------------------------------------
// Concurrency: interior mutability must allow concurrent register + read.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_register_and_list_no_deadlock() {
    let apcore = Arc::new(governed_client::governed_client());

    let mut handles = Vec::new();

    // 100 writers (register) with yield points to force task interleaving.
    for i in 0..100 {
        let ac = Arc::clone(&apcore);
        handles.push(tokio::spawn(async move {
            if i % 10 == 0 {
                tokio::task::yield_now().await;
            }
            let id = format!("demo.module_{i}");
            ac.register(&id, Box::new(Dummy)).expect("register");
        }));
    }

    // 200 readers (list) with a yield up front to widen the interleaving window.
    for _ in 0..200 {
        let ac = Arc::clone(&apcore);
        handles.push(tokio::spawn(async move {
            tokio::task::yield_now().await;
            let _ = ac.list_modules(None, None);
        }));
    }

    // Wait for all tasks with a generous timeout — a deadlock manifests as a
    // timeout here on the multi-threaded runtime.
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        futures_util::future::join_all(handles),
    )
    .await;

    let joined = result.expect("concurrent operations timed out — possible deadlock");
    for h in joined {
        h.expect("task must not panic");
    }

    let modules = apcore.list_modules(None, Some("demo."));
    assert_eq!(
        modules.len(),
        100,
        "all 100 demo modules should be registered"
    );
}

// ---------------------------------------------------------------------------
// A failed disable must leave a later registration enabled.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn registry_disable_of_unknown_module_does_not_affect_later_registration() {
    let apcore = governed_client::governed_client();

    // Attempt to disable a non-existent module — must fail.
    let result = apcore.registry().disable("does.not.exist");
    assert!(result.is_err(), "disable of nonexistent module should fail");

    // Now register a module with the same ID and verify it executes.
    apcore
        .register("does.not.exist", Box::new(Dummy))
        .expect("register after failed disable should succeed");

    let ok = apcore
        .call("does.not.exist", json!({}), None, None)
        .await
        .expect("call should succeed — module must not be stuck in disabled state");
    assert_eq!(ok["ok"], true);
}
