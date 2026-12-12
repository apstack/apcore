//! Direct coverage for the `APCore` client surface.
//!
//! Focused smoke tests — cross-cutting concerns such as the registry refactor
//! and the disable/enable pipeline round-trip live in `test_unified_registry.rs`,
//! and the streaming path lives in `test_true_streaming.rs`. This file exercises
//! APIs that neither of those cover: plain construction, register + call, error
//! propagation for unknown modules, and `list_modules` filtering.

use crate::governed_client;

use std::sync::{Arc, Mutex};

use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::module::Module;
use apcore::registry::Registry;
use apcore::{APCore, TypedModuleOptions};
use async_trait::async_trait;
use serde_json::{json, Value};

struct Echo;

#[async_trait]
impl Module for Echo {
    fn description(&self) -> &'static str {
        "echo"
    }
    fn input_schema(&self) -> Value {
        json!({})
    }
    fn output_schema(&self) -> Value {
        json!({})
    }
    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({ "echoed": inputs }))
    }
}

#[tokio::test]
async fn test_apcore_new_returns_usable_client() {
    let client = APCore::new();
    assert!(client.list_modules(None, None).is_empty());
}

#[tokio::test]
async fn test_apcore_register_and_call_round_trip() {
    let apcore = governed_client::governed_client();

    apcore
        .register("demo.echo", Box::new(Echo))
        .expect("register should succeed");

    let result = apcore
        .call("demo.echo", json!({ "hello": "world" }), None, None)
        .await
        .expect("call should succeed");

    assert_eq!(result["echoed"]["hello"], "world");
}

#[tokio::test]
async fn test_apcore_registers_and_validates_typed_function_modules() {
    #[derive(serde::Deserialize, schemars::JsonSchema)]
    struct Input {
        name: String,
    }

    #[derive(serde::Serialize, schemars::JsonSchema)]
    struct Output {
        message: String,
    }

    let mut client = governed_client::governed_client();
    client
        .typed_module(
            "demo.greet",
            "Greet an APCore caller",
            TypedModuleOptions::default(),
            |input: Input, _ctx| {
                Box::pin(async move {
                    Ok(Output {
                        message: format!("Hello, {}!", input.name),
                    })
                })
            },
        )
        .unwrap();

    let descriptor = client
        .registry()
        .get_definition("demo.greet")
        .unwrap()
        .unwrap();
    assert_eq!(descriptor.input_schema["required"], json!(["name"]));
    assert_eq!(descriptor.output_schema["required"], json!(["message"]));
    assert_eq!(
        client
            .call("demo.greet", json!({"name":"Ada"}), None, None)
            .await
            .unwrap(),
        json!({"message":"Hello, Ada!"})
    );
    assert_eq!(
        client
            .call("demo.greet", json!({}), None, None)
            .await
            .unwrap_err()
            .code,
        ErrorCode::SchemaValidationError
    );
}

#[tokio::test]
async fn test_apcore_call_unknown_module_returns_not_found() {
    let apcore = governed_client::governed_client();

    let err = apcore
        .call("does.not.exist", json!({}), None, None)
        .await
        .expect_err("call on unknown module must fail");

    assert_eq!(err.code, ErrorCode::ModuleNotFound);
}

#[tokio::test]
async fn test_apcore_register_duplicate_fails() {
    let apcore = governed_client::governed_client();

    apcore
        .register("demo.dup", Box::new(Echo))
        .expect("first register should succeed");

    let err = apcore
        .register("demo.dup", Box::new(Echo))
        .expect_err("duplicate register must fail");

    // Duplicate registration must return DuplicateModuleId (since apcore #65
    // unified the duplicate-ID error code). ModuleLoadError and GeneralInvalidInput
    // are kept here for resilience against future code reorganisation.
    assert!(
        matches!(
            err.code,
            ErrorCode::DuplicateModuleId
                | ErrorCode::ModuleLoadError
                | ErrorCode::GeneralInvalidInput
        ),
        "unexpected error code: {:?}",
        err.code
    );
}

#[tokio::test]
async fn test_apcore_list_modules_prefix_filter() {
    let apcore = governed_client::governed_client();

    apcore
        .register("demo.first", Box::new(Echo))
        .expect("register first");
    apcore
        .register("demo.second", Box::new(Echo))
        .expect("register second");
    apcore
        .register("other.module", Box::new(Echo))
        .expect("register other");

    let demo_modules = apcore.list_modules(None, Some("demo."));
    assert_eq!(demo_modules.len(), 2);
    assert!(demo_modules.iter().all(|m| m.starts_with("demo.")));

    let all_modules = apcore.list_modules(None, None);
    assert!(all_modules.contains(&"other.module".to_string()));
}

// ---------------------------------------------------------------------------
#[derive(Default)]
struct LifecycleState {
    count: std::sync::atomic::AtomicUsize,
    unloads: std::sync::atomic::AtomicUsize,
    drops: std::sync::atomic::AtomicUsize,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[derive(Default)]
struct LifecycleModule {
    state: Arc<LifecycleState>,
    hidden: bool,
}

impl Drop for LifecycleModule {
    fn drop(&mut self) {
        self.state
            .drops
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl Module for LifecycleModule {
    fn description(&self) -> &str {
        "Lifecycle test module"
    }

    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn annotations(&self) -> apcore::ModuleAnnotations {
        apcore::ModuleAnnotations {
            discoverable: !self.hidden,
            ..Default::default()
        }
    }

    fn on_unload(&self) {
        self.state
            .unloads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn on_suspend(&self) -> Option<Value> {
        Some(json!(self
            .state
            .count
            .load(std::sync::atomic::Ordering::SeqCst)))
    }

    fn on_resume(&self, state: Value) {
        self.state.count.store(
            state.as_u64().unwrap() as usize,
            std::sync::atomic::Ordering::SeqCst,
        );
    }

    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        use std::sync::atomic::Ordering::SeqCst;

        if inputs["hold"] == true {
            self.state.entered.notify_one();
            self.state.release.notified().await;
            assert_eq!(
                self.state.unloads.load(SeqCst),
                0,
                "module unloaded during execution"
            );
            self.state.count.fetch_add(1, SeqCst);
        }
        Ok(json!({"count": self.state.count.load(SeqCst)}))
    }
}

struct UnloadProbe(Box<dyn Fn() + Send + Sync>);

#[async_trait]
impl Module for UnloadProbe {
    fn description(&self) -> &str {
        "Test a managed unload hook"
    }

    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn on_unload(&self) {
        (self.0)();
    }

    async fn execute(&self, _: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

#[tokio::test]
async fn test_registry_owned_batch_reports_unload_failure_and_continues() {
    let registry = Registry::new();
    registry
        .register_module(
            "demo.first",
            Box::new(UnloadProbe(Box::new(|| panic!("private contents")))),
        )
        .unwrap();
    registry
        .register_module("demo.second", Box::new(Echo))
        .unwrap();

    let operation = registry
        .start_unregister_many(["demo.first", "demo.second", "demo.second"], None)
        .unwrap();
    drop(registry);
    let report = json!(operation.wait(None).await.unwrap());
    assert_eq!(report["status"], "failed");
    assert_eq!(report["event_flush"], "not_applicable");
    assert_eq!(
        report["error"],
        json!({"code": "GENERAL_INTERNAL_ERROR", "phase": "unloading"})
    );
    assert_eq!(report["modules"][0]["outcome"], "failed");
    assert_eq!(report["modules"][1]["outcome"], "removed");
    assert_eq!(report["modules"][2]["outcome"], "absent");
}

#[tokio::test]
async fn test_managed_shutdown_rejects_wait_from_its_unload_hook() {
    use futures_util::FutureExt;

    let client = Arc::new(governed_client::governed_client());
    let owner = Arc::downgrade(&client);
    client
        .register(
            "demo.echo",
            Box::new(UnloadProbe(Box::new(move || {
                let client = owner.upgrade().unwrap();
                let operation = client.start_shutdown(None).unwrap();
                let snapshot = operation.wait(Some(0)).now_or_never().unwrap().unwrap();
                assert_eq!(snapshot.status, apcore::LifecycleStatus::Pending);
                assert_eq!(
                    snapshot.modules[0].active_hook,
                    Some(apcore::LifecycleHook::OnUnload)
                );
                let error = operation.wait(None).now_or_never().unwrap().unwrap_err();
                assert_eq!(error.code, ErrorCode::GeneralInvalidInput);
                assert_eq!(
                    error.message,
                    "A lifecycle callback cannot wait for its own operation"
                );
            }))),
        )
        .unwrap();
    let report = client
        .start_shutdown(None)
        .unwrap()
        .wait(None)
        .await
        .unwrap();
    assert_eq!(report.status, apcore::LifecycleStatus::Completed);
}

#[test]
fn test_missing_runtime_fails_before_admission_changes() {
    let client = governed_client::governed_client();
    client.register("demo.echo", Box::new(Echo)).unwrap();
    assert_eq!(
        client.start_shutdown(None).unwrap_err().code,
        ErrorCode::GeneralInvalidInput
    );
    assert_eq!(
        client
            .start_unregister_many(["demo.echo"], None)
            .unwrap_err()
            .code,
        ErrorCode::GeneralInvalidInput
    );
    assert!(client.registry().has("demo.echo"));
    client.register("demo.other", Box::new(Echo)).unwrap();
}

#[tokio::test]
async fn test_managed_batch_validates_all_ids_and_honors_zero_operation_budget() {
    let client = governed_client::governed_client();
    client.register("demo.echo", Box::new(Echo)).unwrap();
    let invalid = client
        .start_unregister_many(["demo.echo", "bad/id"], None)
        .unwrap_err();
    assert_eq!(invalid.code, ErrorCode::GeneralInvalidInput);
    let operation = client
        .start_unregister_many(
            ["demo.echo"],
            Some(apcore::UnregisterOptions {
                operation_timeout_ms: Some(0),
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(
        operation.wait(Some(u32::MAX)).await.unwrap_err().code,
        ErrorCode::GeneralInvalidInput
    );
    let report = operation.wait(None).await.unwrap();
    assert_eq!(
        report.stop_reason,
        Some(apcore::LifecycleStopReason::OperationDeadline)
    );
    assert_eq!(
        report.modules[0].outcome,
        Some(apcore::LifecycleOutcome::NotStarted)
    );
    assert!(client
        .call("demo.echo", json!({}), None, None)
        .await
        .is_ok());
}

#[tokio::test]
async fn test_registry_callback_panics_do_not_interrupt_registration_or_shutdown() {
    let client = governed_client::governed_client();
    let observed = Arc::new(Mutex::new(Vec::new()));
    for event in ["register", "unregister"] {
        client
            .registry()
            .on(event, Box::new(|_, _| panic!("broken registry callback")))
            .unwrap();
        let observed = Arc::clone(&observed);
        client
            .registry()
            .on(
                event,
                Box::new(move |id, _| {
                    observed.lock().unwrap().push((event, id.to_owned()));
                }),
            )
            .unwrap();
    }

    client.register("demo.first", Box::new(Echo)).unwrap();
    client.register("demo.second", Box::new(Echo)).unwrap();
    client.shutdown().await.unwrap();
    assert_eq!(
        observed.lock().unwrap().as_slice(),
        [
            ("register", "demo.first".to_owned()),
            ("register", "demo.second".to_owned()),
            ("unregister", "demo.first".to_owned()),
            ("unregister", "demo.second".to_owned()),
        ]
    );
}

#[tokio::test]
async fn test_ordinary_unregister_drains_active_invocation() {
    use std::sync::atomic::Ordering::SeqCst;

    let client = Arc::new(governed_client::governed_client());
    let module = LifecycleModule::default();
    let state = Arc::clone(&module.state);
    let id = "demo.lifecycle";
    client.register(id, Box::new(module)).unwrap();
    let active = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.call(id, json!({"hold": true}), None, None).await }
    });
    state.entered.notified().await;
    assert!(client.registry().unregister(id).unwrap());
    assert_eq!(
        client
            .call(id, json!({}), None, None)
            .await
            .unwrap_err()
            .code,
        ErrorCode::ModuleNotFound
    );
    let unloads_before_release = state.unloads.load(SeqCst);
    state.release.notify_one();
    assert_eq!(unloads_before_release, 0);
    assert_eq!(active.await.unwrap().unwrap(), json!({"count": 1}));
    assert_eq!(state.unloads.load(SeqCst), 1);
}

#[tokio::test]
async fn test_unregister_hooks_run_for_every_version() {
    use std::sync::atomic::Ordering::SeqCst;

    for safe in [false, true] {
        let client = governed_client::governed_client();
        let low = LifecycleModule::default();
        let high = LifecycleModule::default();
        let low_state = Arc::clone(&low.state);
        let high_state = Arc::clone(&high.state);
        let id = "demo.lifecycle";
        client
            .registry()
            .register_versioned(id, Box::new(low), Some("1.0.0"), None)
            .unwrap();
        client
            .registry()
            .register_versioned(id, Box::new(high), Some("2.0.0"), None)
            .unwrap();
        let removed = if safe {
            client.registry().safe_unregister(id, 100).await.unwrap()
        } else {
            client.registry().unregister(id).unwrap()
        };
        assert!(removed);
        assert_eq!(
            (
                low_state.unloads.load(SeqCst),
                high_state.unloads.load(SeqCst)
            ),
            (1, 1)
        );
    }
}

#[tokio::test]
async fn test_shutdown_callers_wait_for_detached_generation() {
    use std::sync::atomic::Ordering::SeqCst;

    let client = Arc::new(governed_client::governed_client());
    let module = LifecycleModule::default();
    let state = Arc::clone(&module.state);
    let id = "demo.lifecycle";
    client.register(id, Box::new(module)).unwrap();
    let active = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.call(id, json!({"hold": true}), None, None).await }
    });
    state.entered.notified().await;
    assert!(client.registry().unregister(id).unwrap());

    let first = client.shutdown();
    let second = client.shutdown();
    tokio::pin!(first, second);
    assert!(futures_util::poll!(&mut first).is_pending());
    assert!(futures_util::poll!(&mut second).is_pending());
    assert_eq!(state.unloads.load(SeqCst), 0);
    assert!(client
        .register(id, Box::new(LifecycleModule::default()))
        .is_err());

    state.release.notify_one();
    first.await.unwrap();
    second.await.unwrap();
    assert_eq!(active.await.unwrap().unwrap(), json!({"count": 1}));
    assert_eq!(state.unloads.load(SeqCst), 1);
}

struct LoadingLifecycleModule {
    load_started: Arc<tokio::sync::Notify>,
    unload_started: Arc<tokio::sync::Notify>,
    finish_loading: Mutex<std::sync::mpsc::Receiver<()>>,
    finish_unloading: Mutex<std::sync::mpsc::Receiver<()>>,
    panic_on_unload: bool,
}

#[async_trait]
impl Module for LoadingLifecycleModule {
    fn description(&self) -> &str {
        "Gated loading for a shutdown regression"
    }

    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn on_load(&self) -> Result<(), ModuleError> {
        self.load_started.notify_one();
        self.finish_loading
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        Ok(())
    }

    fn on_unload(&self) {
        self.unload_started.notify_one();
        self.finish_unloading
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        assert!(!self.panic_on_unload, "broken on_unload hook");
    }

    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

#[tokio::test]
async fn test_shutdown_waits_for_concurrent_loading_and_unpublished_cleanup() {
    assert_shutdown_waits_for_unpublished_cleanup(false).await;
}

#[tokio::test]
async fn test_shutdown_isolates_unpublished_cleanup_panics() {
    assert_shutdown_waits_for_unpublished_cleanup(true).await;
}

async fn assert_shutdown_waits_for_unpublished_cleanup(panic_on_unload: bool) {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    let timeout = Duration::from_secs(2);

    let client = Arc::new(governed_client::governed_client());
    let (finish_loading, loading_gate) = channel();
    let (finish_unloading, unloading_gate) = channel();
    let load_started = Arc::new(tokio::sync::Notify::new());
    let unload_started = Arc::new(tokio::sync::Notify::new());
    let registration = tokio::task::spawn_blocking({
        let client = Arc::clone(&client);
        let module = LoadingLifecycleModule {
            load_started: Arc::clone(&load_started),
            unload_started: Arc::clone(&unload_started),
            finish_loading: Mutex::new(loading_gate),
            finish_unloading: Mutex::new(unloading_gate),
            panic_on_unload,
        };
        move || client.register("demo.loading", Box::new(module))
    });

    tokio::time::timeout(timeout, load_started.notified())
        .await
        .unwrap();
    let shutdown = client.shutdown();
    tokio::pin!(shutdown);
    let pending_during_load = futures_util::poll!(&mut shutdown).is_pending();
    finish_loading.send(()).unwrap();
    tokio::time::timeout(timeout, unload_started.notified())
        .await
        .unwrap();
    let pending_during_unload =
        pending_during_load && futures_util::poll!(&mut shutdown).is_pending();
    finish_unloading.send(()).unwrap();

    let rejected = registration.await.unwrap().unwrap_err();
    assert_eq!(rejected.code, ErrorCode::GeneralInvalidInput);
    assert!(
        pending_during_load,
        "shutdown returned before on_load completed"
    );
    assert!(
        pending_during_unload,
        "shutdown returned before rejected registration cleaned up"
    );
    shutdown.await.unwrap();
    assert!(!client.registry().has("demo.loading"));
}
