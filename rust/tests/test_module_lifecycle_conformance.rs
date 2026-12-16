//! Exercise registry and host lifecycle through the public SDK.

use crate::governed_client;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use apcore::errors::{ErrorCode, ModuleError};
use apcore::{
    APCore, Context, ExecutorSettings, LifecycleOperation, Module, ShutdownOptions,
    UnregisterOptions,
};
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::Notify;
use tokio::time::timeout;

use crate::conformance_env::find_fixtures_root;

type EventLog = Arc<Mutex<Vec<String>>>;

#[derive(Default)]
struct Gate {
    entered: Notify,
    release: Notify,
}

struct Counter {
    label: Option<&'static str>,
    events: EventLog,
    gate: Arc<Gate>,
    closed: AtomicBool,
    count: Arc<AtomicU64>,
}

impl Counter {
    fn new(events: &EventLog, gate: &Arc<Gate>) -> Self {
        Self {
            label: None,
            events: Arc::clone(events),
            gate: Arc::clone(gate),
            closed: AtomicBool::new(false),
            count: Arc::new(AtomicU64::new(0)),
        }
    }

    fn record(&self, event: &str) {
        let event = self
            .label
            .map_or_else(|| event.to_owned(), |label| format!("{event}:{label}"));
        self.events.lock().unwrap().push(event);
    }
}

#[async_trait]
impl Module for Counter {
    fn description(&self) -> &str {
        "Record module lifecycle and transfer a counter"
    }

    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {"hold": {"type": "boolean"}}})
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object", "properties": {"count": {"type": "integer"}}, "required": ["count"]})
    }

    fn on_load(&self) -> Result<(), ModuleError> {
        if self.label.is_some() {
            self.record("load");
        }
        Ok(())
    }

    async fn execute(&self, inputs: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        if inputs["hold"] == true {
            self.gate.entered.notify_one();
            self.gate.release.notified().await;
            assert!(
                !self.closed.load(Ordering::SeqCst),
                "module was unloaded during its call"
            );
            self.count.fetch_add(1, Ordering::SeqCst);
            self.record("finish");
        }
        Ok(json!({"count": self.count.load(Ordering::SeqCst)}))
    }

    fn on_suspend(&self) -> Option<Value> {
        self.record("suspend");
        Some(json!({"count": self.count.load(Ordering::SeqCst)}))
    }

    fn on_unload(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.record("unload");
    }

    fn on_resume(&self, state: Value) {
        self.count
            .store(state["count"].as_u64().unwrap(), Ordering::SeqCst);
        self.record("resume");
    }
}

async fn admission_closed(client: &APCore, module_id: &str) -> String {
    timeout(Duration::from_secs(2), async {
        loop {
            match client.call(module_id, json!({}), None, None).await {
                Err(error) if error.code == ErrorCode::ModuleNotFound => {
                    return error.wire_code().into_owned();
                }
                Err(error)
                    if error.code == ErrorCode::ModuleReloadConflict
                        && error.details.get("execution_state") == Some(&json!("not_executed")) => {
                }
                outcome => assert!(outcome.is_ok(), "unexpected error: {outcome:?}"),
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("module should stop accepting calls")
}

fn counter_box(events: &EventLog, gate: &Arc<Gate>) -> Box<dyn Module> {
    Box::new(Counter::new(events, gate))
}

async fn exercise_batch(
    client: &APCore,
    module_id: &str,
    other_id: &str,
    events: &EventLog,
) -> Value {
    let gate = Arc::new(Gate::default());
    let error = client
        .register_many([
            (module_id, counter_box(events, &gate)),
            (module_id, counter_box(events, &gate)),
            (other_id, counter_box(events, &gate)),
        ])
        .unwrap_err();
    let registered = client.list_modules(None, None);
    let removed = client
        .unregister_many([module_id, other_id, module_id])
        .await
        .unwrap();
    json!({"batch_error": error.wire_code(), "registered": registered, "removed_items": removed})
}

async fn exercise_batch_drain(
    client: Arc<APCore>,
    module_id: &str,
    other_id: &str,
    events: &EventLog,
) -> Value {
    let gate = Arc::new(Gate::default());
    let first: Box<dyn Module> = Box::new(Counter {
        label: Some("first"),
        ..Counter::new(events, &gate)
    });
    let second: Box<dyn Module> = Box::new(Counter {
        label: Some("second"),
        ..Counter::new(events, &Arc::new(Gate::default()))
    });
    client
        .register_many([(module_id, first), (other_id, second)])
        .unwrap();
    let owner = Arc::clone(&client);
    let id = module_id.to_owned();
    let active =
        tokio::spawn(async move { owner.call(&id, json!({"hold": true}), None, None).await });
    timeout(Duration::from_secs(2), gate.entered.notified())
        .await
        .unwrap();
    let owner = Arc::clone(&client);
    let ids = [module_id.to_owned(), other_id.to_owned()];
    let batch = tokio::spawn(async move { owner.unregister_many(ids).await });
    let new_call_error = admission_closed(&client, module_id).await;
    let other_output = client.call(other_id, json!({}), None, None).await.unwrap();
    assert!(!batch.is_finished());
    gate.release.notify_one();
    let active_output = active.await.unwrap().unwrap();
    let removed = timeout(Duration::from_secs(2), batch)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    json!({
        "new_call_error": new_call_error,
        "other_output_during_drain": other_output,
        "active_output": active_output,
        "removed_items": removed
    })
}

async fn exercise(
    client: Arc<APCore>,
    module_id: &str,
    operation: &str,
    events: &EventLog,
) -> Value {
    let gate = Arc::new(Gate::default());
    client
        .register(module_id, counter_box(events, &gate))
        .unwrap();
    let owner = Arc::clone(&client);
    let id = module_id.to_owned();
    let active =
        tokio::spawn(async move { owner.call(&id, json!({"hold": true}), None, None).await });
    timeout(Duration::from_secs(2), gate.entered.notified())
        .await
        .unwrap();

    if operation == "unregister" {
        let removed = client.registry().unregister(module_id).unwrap();
        let new_call_error = admission_closed(&client, module_id).await;
        gate.release.notify_one();
        let active_output = active.await.unwrap().unwrap();
        return json!({"removed": removed, "new_call_error": new_call_error, "active_output": active_output});
    }
    if operation == "shutdown" {
        let owner = Arc::clone(&client);
        let shutdown = tokio::spawn(async move { owner.shutdown().await });
        let new_call_error = admission_closed(&client, module_id).await;
        assert!(!shutdown.is_finished());
        gate.release.notify_one();
        let active_output = active.await.unwrap().unwrap();
        timeout(Duration::from_secs(2), shutdown)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        client.shutdown().await.unwrap();
        return json!({"new_call_error": new_call_error, "active_output": active_output});
    }

    panic!("unexpected Core lifecycle operation {operation}")
}

async fn begin_held_call(
    client: &Arc<APCore>,
    id: &str,
    gate: &Gate,
) -> tokio::task::JoinHandle<Result<Value, ModuleError>> {
    let owner = Arc::clone(client);
    let id = id.to_owned();
    let active =
        tokio::spawn(async move { owner.call(&id, json!({"hold": true}), None, None).await });
    timeout(Duration::from_secs(2), gate.entered.notified())
        .await
        .unwrap();
    active
}

async fn drain_expired(operation: &LifecycleOperation) -> Value {
    timeout(Duration::from_secs(2), async {
        loop {
            let report = json!(operation.snapshot());
            if report["modules"][0]["drain_timed_out"] == true {
                return report;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("operation should record its drain deadline")
}

async fn final_report(operation: &LifecycleOperation) -> Value {
    json!(timeout(Duration::from_secs(2), operation.wait(None))
        .await
        .unwrap()
        .unwrap())
}

fn outcomes(report: &Value) -> Vec<Value> {
    report["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["outcome"].clone())
        .collect()
}

async fn exercise_managed_shutdown_waiter(
    client: Arc<APCore>,
    case: &Value,
    events: &EventLog,
) -> Value {
    let id = case["module_id"].as_str().unwrap();
    let gate = Arc::new(Gate::default());
    client.register(id, counter_box(events, &gate)).unwrap();
    let active = begin_held_call(&client, id, &gate).await;
    let timeout_ms = case["drain_timeout_ms"]
        .as_u64()
        .unwrap()
        .try_into()
        .unwrap();
    let operation = client
        .start_shutdown(Some(ShutdownOptions {
            drain_timeout_ms: Some(timeout_ms),
            ..Default::default()
        }))
        .unwrap();
    let abandoned = tokio::spawn({
        let operation = operation.clone();
        async move { operation.wait(None).await }
    });
    tokio::task::yield_now().await;
    abandoned.abort();
    assert!(abandoned.await.unwrap_err().is_cancelled());
    let new_call_error = admission_closed(&client, id).await;
    let wait_ms = case["wait_timeout_ms"]
        .as_u64()
        .unwrap()
        .try_into()
        .unwrap();
    let waiter = json!(operation.wait(Some(wait_ms)).await.unwrap());
    let drain = drain_expired(&operation).await;
    assert_eq!(drain["modules"][0]["phase"], "draining");
    gate.release.notify_one();
    let active_output = active.await.unwrap().unwrap();
    timeout(Duration::from_secs(2), async {
        while !events.lock().unwrap().contains(&"unload".to_owned()) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("owner should finish without a waiter");
    let joined = client.start_shutdown(None).unwrap();
    let report = final_report(&joined).await;
    json!({
        "wait_status": waiter["status"],
        "drain_timed_out": drain["modules"][0]["drain_timed_out"],
        "new_call_error": new_call_error,
        "active_output": active_output,
        "same_operation": report["operation_id"] == waiter["operation_id"],
        "final_status": report["status"],
        "outcomes": outcomes(&report)
    })
}

async fn exercise_managed_shutdown_shared(
    client: &APCore,
    case: &Value,
    events: &EventLog,
) -> Value {
    let id = case["module_id"].as_str().unwrap();
    client
        .register(id, counter_box(events, &Arc::new(Gate::default())))
        .unwrap();
    let peer = APCore::with_executor(governed_client::governed_executor_with_settings(
        client.registry_arc(),
        ExecutorSettings::default(),
    ));
    let timeout_ms: u32 = case["drain_timeout_ms"]
        .as_u64()
        .unwrap()
        .try_into()
        .unwrap();
    let options = ShutdownOptions {
        drain_timeout_ms: Some(timeout_ms),
        ..Default::default()
    };
    let operation = client.start_shutdown(Some(options)).unwrap();
    let joined = peer.start_shutdown(Some(options)).unwrap();
    let conflict = peer
        .start_shutdown(Some(ShutdownOptions {
            drain_timeout_ms: Some(timeout_ms + 1),
            ..options
        }))
        .err()
        .expect("conflicting Registry policy");
    let report = final_report(&joined).await;
    let original = final_report(&operation).await;
    json!({
        "same_operation": report["operation_id"] == original["operation_id"],
        "conflict_error": conflict.wire_code(),
        "final_status": report["status"],
        "outcomes": outcomes(&report)
    })
}

async fn exercise_managed_batch(client: Arc<APCore>, case: &Value, events: &EventLog) -> Value {
    let id = case["module_id"].as_str().unwrap();
    let other = case["other_module_id"].as_str().unwrap();
    let gate = Arc::new(Gate::default());
    for (module_id, label) in [(id, "first"), (other, "second")] {
        client
            .register(
                module_id,
                Box::new(Counter {
                    label: Some(label),
                    ..Counter::new(events, &gate)
                }),
            )
            .unwrap();
    }
    let active = begin_held_call(&client, id, &gate).await;
    let deadline = case["operation_timeout_ms"]
        .as_u64()
        .map(|value| value.try_into().unwrap());
    let operation = client
        .start_unregister_many(
            [id, other],
            Some(UnregisterOptions {
                operation_timeout_ms: deadline,
                ..Default::default()
            }),
        )
        .unwrap();
    admission_closed(&client, id).await;
    let mut actual = if deadline.is_some() {
        let waiter = json!(operation.wait(Some(0)).await.unwrap());
        assert_eq!(waiter["modules"][1]["phase"], "pending");
        let output = client.call(other, json!({}), None, None).await.unwrap();
        let drain = drain_expired(&operation).await;
        json!({
            "wait_status": waiter["status"],
            "drain_timed_out": drain["modules"][0]["drain_timed_out"],
            "other_output_during_drain": output
        })
    } else {
        assert!(client.registry().unregister(other).unwrap());
        client
            .register(
                other,
                Box::new(Counter {
                    label: Some("replacement"),
                    ..Counter::new(events, &gate)
                }),
            )
            .unwrap();
        json!({})
    };
    gate.release.notify_one();
    let active_output = active.await.unwrap().unwrap();
    let report = final_report(&operation).await;
    actual["final_status"] = report["status"].clone();
    actual["outcomes"] = json!(outcomes(&report));
    let other_output = client.call(other, json!({}), None, None).await.unwrap();
    if deadline.is_some() {
        actual["active_output"] = active_output;
        actual["stop_reason"] = report["stop_reason"].clone();
        actual["other_output_after"] = other_output;
    } else {
        actual["replacement_output"] = other_output;
    }
    actual
}

struct CancellableCounter(Counter);

#[async_trait]
impl Module for CancellableCounter {
    fn description(&self) -> &str {
        self.0.description()
    }

    fn input_schema(&self) -> Value {
        self.0.input_schema()
    }

    fn output_schema(&self) -> Value {
        self.0.output_schema()
    }

    fn on_unload(&self) {
        self.0.on_unload();
    }

    async fn execute(&self, inputs: Value, context: &Context<Value>) -> Result<Value, ModuleError> {
        let token = context.cancel_token.as_ref().unwrap();
        self.0.gate.entered.notify_one();
        token.cancelled().await;
        token.check()?;
        self.0.execute(inputs, context).await
    }
}

async fn run_managed_force(client: Arc<APCore>, case: &Value, events: &EventLog) -> Value {
    let target = case["module_id"].as_str().unwrap();
    let other = case["other_module_id"].as_str().unwrap();
    let target_gate = Arc::new(Gate::default());
    let other_gate = Arc::new(Gate::default());
    client
        .register(
            target,
            Box::new(CancellableCounter(Counter::new(events, &target_gate))),
        )
        .unwrap();
    client
        .register(other, counter_box(events, &other_gate))
        .unwrap();
    let parent_token = apcore::CancelToken::new();
    let mut context = Context::anonymous();
    context.cancel_token = Some(parent_token.clone());
    let spawn_invocation = |name: &str| {
        let owner = Arc::clone(&client);
        let name = name.to_owned();
        let context = context.clone();
        tokio::spawn(async move {
            owner
                .call(&name, json!({"hold": true}), Some(&context), None)
                .await
        })
    };
    let target_call = spawn_invocation(target);
    let other_call = spawn_invocation(other);
    timeout(Duration::from_secs(2), target_gate.entered.notified())
        .await
        .unwrap();
    timeout(Duration::from_secs(2), other_gate.entered.notified())
        .await
        .unwrap();
    let operation = client
        .start_unregister_many(
            [target],
            Some(UnregisterOptions {
                drain_timeout_ms: Some(
                    case["drain_timeout_ms"]
                        .as_u64()
                        .unwrap()
                        .try_into()
                        .unwrap(),
                ),
                cancel_grace_ms: Some(
                    case["cancel_grace_ms"]
                        .as_u64()
                        .unwrap()
                        .try_into()
                        .unwrap(),
                ),
                on_drain_timeout: Some(apcore::DrainTimeoutPolicy::CancelThenForce),
                ..Default::default()
            }),
        )
        .unwrap();
    let code = timeout(Duration::from_secs(2), target_call)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err()
        .wire_code()
        .into_owned();
    let report = final_report(&operation).await;
    assert!(!other_call.is_finished());
    other_gate.release.notify_one();
    let other_result = other_call.await.unwrap().unwrap();
    json!({
        "target_cancel_error": code, "parent_cancelled": parent_token.is_cancelled(),
        "other_output_after": other_result, "final_status": report["status"],
        "unload_count": events.lock().unwrap().iter().filter(|event| event.as_str() == "unload").count(),
    })
}

#[tokio::test]
async fn conformance_module_lifecycle() {
    let source = std::fs::read(find_fixtures_root().join("module_lifecycle.json")).unwrap();
    let fixture: Value = serde_json::from_slice(&source).unwrap();
    for case in fixture["test_cases"].as_array().unwrap() {
        let module_id = case["module_id"].as_str().unwrap();
        let operation = case["operation"].as_str().unwrap();
        if matches!(
            operation,
            "reload" | "reload_bulk" | "toggle_self" | "reload_self" | "managed_shutdown_event"
        ) || operation.starts_with("managed_reload_")
        {
            continue;
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let client = Arc::new(governed_client::governed_client());
        let mut actual = match operation {
            "batch" => {
                exercise_batch(
                    &client,
                    module_id,
                    case["other_module_id"].as_str().unwrap(),
                    &events,
                )
                .await
            }
            "batch_drain" => {
                exercise_batch_drain(
                    client,
                    module_id,
                    case["other_module_id"].as_str().unwrap(),
                    &events,
                )
                .await
            }
            "managed_shutdown_waiter" => {
                exercise_managed_shutdown_waiter(client, case, &events).await
            }
            "managed_shutdown_shared" => {
                exercise_managed_shutdown_shared(&client, case, &events).await
            }
            "managed_batch_budget" | "managed_batch_stale_generation" => {
                exercise_managed_batch(client, case, &events).await
            }
            "managed_force_scope" => run_managed_force(client, case, &events).await,
            _ => exercise(client, module_id, operation, &events).await,
        };
        let expected = case["expected"].as_object().unwrap();
        if expected.contains_key("events") {
            actual["events"] = json!(&*events.lock().unwrap());
        }
        for (key, want) in expected {
            assert_eq!(&actual[key], want, "case {} field {key}", case["id"]);
        }
        assert_eq!(actual, case["expected"], "case {}", case["id"]);
    }
}

struct AsyncProbe {
    loading: Arc<Gate>,
    unloading: Arc<Gate>,
}

#[async_trait]
impl Module for AsyncProbe {
    fn description(&self) -> &str {
        "Async lifecycle probe"
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn as_async_lifecycle(&self) -> Option<&dyn apcore::AsyncLifecycleModule> {
        Some(self)
    }
    fn on_load(&self) -> Result<(), ModuleError> {
        panic!("sync load selected for an async adapter")
    }
    fn on_unload(&self) {
        panic!("sync unload selected for an async adapter");
    }
    async fn execute(&self, _: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

#[async_trait]
impl apcore::AsyncLifecycleModule for AsyncProbe {
    async fn on_load_async(&self) -> Result<(), ModuleError> {
        self.loading.entered.notify_one();
        self.loading.release.notified().await;
        Ok(())
    }
    async fn on_unload_async(&self) -> Result<(), ModuleError> {
        self.unloading.entered.notify_one();
        self.unloading.release.notified().await;
        Ok(())
    }
}

#[tokio::test]
async fn async_registration_outlives_its_waiter_and_ordinary_unload_is_joinable() {
    let client = Arc::new(governed_client::governed_client());
    let loading = Arc::new(Gate::default());
    let unloading = Arc::new(Gate::default());
    let new_probe = || {
        Box::new(AsyncProbe {
            loading: Arc::clone(&loading),
            unloading: Arc::clone(&unloading),
        })
    };
    let id = "lifecycle.async_probe";
    let error = client.register(id, new_probe()).unwrap_err();
    assert_eq!(error.code, ErrorCode::ModuleLoadError);
    let waiter = tokio::spawn({
        let client = Arc::clone(&client);
        let probe = new_probe();
        async move { client.register_async(id, probe).await }
    });
    timeout(Duration::from_secs(2), loading.entered.notified())
        .await
        .unwrap();
    assert!(!client.registry().has(id));
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    loading.release.notify_one();
    timeout(Duration::from_secs(2), async {
        while !client.registry().has(id) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(client.registry().unregister(id).unwrap());
    assert!(!client.registry().has(id));
    timeout(Duration::from_secs(2), unloading.entered.notified())
        .await
        .unwrap();
    let operation = client.start_shutdown(None).unwrap();
    assert_eq!(
        operation.wait(Some(1)).await.unwrap().status,
        apcore::LifecycleStatus::Pending
    );
    unloading.release.notify_one();
    let report = final_report(&operation).await;
    assert_eq!(report["status"], "completed");
    assert_eq!(report["modules"][0]["outcome"], "already_removing");
}

#[tokio::test]
async fn safe_unregister_cleanup_outlives_its_waiter() {
    let client = governed_client::governed_client();
    let loading = Arc::new(Gate::default());
    let unloading = Arc::new(Gate::default());
    let id = "lifecycle.async_probe";
    loading.release.notify_one();
    client
        .register_async(
            id,
            Box::new(AsyncProbe {
                loading,
                unloading: Arc::clone(&unloading),
            }),
        )
        .await
        .unwrap();

    let registry = client.registry_arc();
    let waiter = tokio::spawn(async move { registry.safe_unregister(id, 500).await });
    timeout(Duration::from_secs(2), unloading.entered.notified())
        .await
        .unwrap();
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    let shutdown = client.start_shutdown(None).unwrap();
    assert_eq!(
        shutdown.wait(Some(5)).await.unwrap().status,
        apcore::LifecycleStatus::Pending
    );
    unloading.release.notify_one();
    assert_eq!(
        final_report(&shutdown).await["modules"][0]["outcome"],
        "already_removing"
    );
}

#[test]
fn ordinary_async_cleanup_survives_the_registration_runtime() {
    let client = governed_client::governed_client();
    let loading = Arc::new(Gate::default());
    let unloading = Arc::new(Gate::default());
    let id = "lifecycle.async_probe";
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    loading.release.notify_one();
    runtime
        .block_on(client.register_async(
            id,
            Box::new(AsyncProbe {
                loading,
                unloading: Arc::clone(&unloading),
            }),
        ))
        .unwrap();
    drop(runtime);
    assert!(client.registry().unregister(id).unwrap());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        timeout(Duration::from_secs(2), unloading.entered.notified())
            .await
            .unwrap();
        let shutdown = client.start_shutdown(None).unwrap();
        unloading.release.notify_one();
        assert_eq!(
            final_report(&shutdown).await["modules"][0]["outcome"],
            "already_removing"
        );
    });
}

#[test]
fn lifecycle_budgets_use_timers_on_a_host_runtime_without_time() {
    let client = governed_client::governed_client();
    let events = Arc::new(Mutex::new(Vec::new()));
    let gate = Arc::new(Gate::default());
    let id = "lifecycle.counter";
    client.register(id, counter_box(&events, &gate)).unwrap();
    let registry = client.registry();
    let _lease = registry.acquire(id).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        let shutdown = client
            .start_shutdown(Some(ShutdownOptions {
                drain_timeout_ms: Some(100),
                ..Default::default()
            }))
            .unwrap();
        assert_eq!(
            shutdown.wait(Some(5)).await.unwrap().status,
            apcore::LifecycleStatus::Pending
        );
        registry.release(id);
        assert_eq!(
            shutdown.wait(Some(1000)).await.unwrap().status,
            apcore::LifecycleStatus::Completed
        );
    });
}

struct RetiringStream {
    gate: Arc<Gate>,
    cleanup: Arc<Gate>,
    counter: Counter,
}

#[async_trait]
impl Module for RetiringStream {
    fn description(&self) -> &str {
        self.counter.description()
    }
    fn input_schema(&self) -> Value {
        self.counter.input_schema()
    }
    fn output_schema(&self) -> Value {
        self.counter.output_schema()
    }

    fn on_unload(&self) {
        self.counter.on_unload();
    }

    async fn execute(&self, _: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        unreachable!("use the native streaming adapter")
    }

    fn stream(&self, _: Value, context: &Context<Value>) -> Option<apcore::ChunkStream> {
        let token = context.cancel_token.clone().unwrap();
        let stream = Arc::clone(&self.gate);
        let cleanup = Arc::clone(&self.cleanup);
        Some(Box::pin(async_stream::stream! {
            stream.entered.notify_one();
            token.cancelled().await;
            cleanup.entered.notify_one();
            cleanup.release.notified().await;
            yield Ok(json!({"count":1}));
        }))
    }
}

#[tokio::test]
async fn retiring_native_stream_keeps_its_lease_during_cooperative_cleanup() {
    exercise_retiring_native_stream(false).await;
}

#[tokio::test]
async fn forced_native_stream_removal_keeps_tracking_late_cleanup() {
    exercise_retiring_native_stream(true).await;
}

async fn exercise_retiring_native_stream(force: bool) {
    let client = Arc::new(governed_client::governed_client());
    let events = Arc::new(Mutex::new(Vec::new()));
    let stream = Arc::new(Gate::default());
    let cleanup = Arc::new(Gate::default());
    let id = "lifecycle.native_stream";
    client
        .register(
            id,
            Box::new(RetiringStream {
                gate: Arc::clone(&stream),
                cleanup: Arc::clone(&cleanup),
                counter: Counter::new(&events, &stream),
            }),
        )
        .unwrap();
    let caller = tokio::spawn({
        let client = Arc::clone(&client);
        async move {
            let (mut chunks, completion) = client.stream_with_completion(id, json!({}), None, None);
            assert_eq!(
                chunks.next().await.unwrap().unwrap_err().code,
                ErrorCode::ExecutionCancelled
            );
            assert_eq!(completion.await.reason, apcore::StreamEndReason::Cancelled);
        }
    });
    timeout(Duration::from_secs(2), stream.entered.notified())
        .await
        .unwrap();
    let retiring = client
        .start_unregister_many(
            [id],
            Some(UnregisterOptions {
                drain_timeout_ms: Some(0),
                cancel_grace_ms: Some(if force { 0 } else { 1000 }),
                on_drain_timeout: Some(apcore::DrainTimeoutPolicy::CancelThenForce),
                ..Default::default()
            }),
        )
        .unwrap();
    timeout(Duration::from_secs(2), caller)
        .await
        .unwrap()
        .unwrap();
    timeout(Duration::from_secs(2), cleanup.entered.notified())
        .await
        .unwrap();
    if force {
        let snapshot = timeout(Duration::from_secs(2), async {
            loop {
                let snapshot = retiring.snapshot();
                if snapshot.modules[0].outcome == Some(apcore::LifecycleOutcome::ForcedRemoved) {
                    break snapshot;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(snapshot.status, apcore::LifecycleStatus::Pending);
        assert_eq!(snapshot.modules[0].active_at_unload, Some(1));
        assert_eq!(snapshot.modules[0].cleanup_pending, Some(true));
        assert_eq!(&*events.lock().unwrap(), &["unload"]);
    } else {
        assert_eq!(
            retiring.wait(Some(5)).await.unwrap().status,
            apcore::LifecycleStatus::Pending
        );
        assert!(events.lock().unwrap().is_empty());
    }
    cleanup.release.notify_one();
    let report = final_report(&retiring).await;
    let row = &report["modules"][0];
    if force {
        assert_eq!(row["outcome"], "forced_removed");
        assert_eq!(row["cleanup_pending"], false);
    } else {
        assert_eq!(row["outcome"], "removed");
    }
    assert_eq!(&*events.lock().unwrap(), &["unload"]);
}
