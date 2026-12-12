//! Observe lifecycle changes directly on an in-memory Registry.
//!
//! Run with `cargo run --example events`.

use apcore::observer::ObservationEvent;
use apcore::{Context, Module, ModuleError, Registry};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// A trivial tool module returning a canned result — stands in for a real
/// `executor.*` capability so the demo exercises actual registration + calls.
#[derive(Debug)]
struct CrmRead;

#[async_trait]
impl Module for CrmRead {
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "record_id": { "type": "string" } } })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn description(&self) -> &'static str {
        "Read a single CRM record"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({ "record_id": "C-7", "name": "Acme Corp", "tier": "gold" }))
    }
}

fn main() {
    let registry = Registry::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let collected = Arc::clone(&events);
    let observer = registry.add_observer(Arc::new(move |event: &ObservationEvent| {
        collected.lock().unwrap().push(event.event_type.clone());
    }));

    let module_id = "executor.crm.read";
    registry
        .register_module(module_id, Box::new(CrmRead))
        .unwrap();
    let disabled = registry.disable_slot(module_id, None).unwrap();
    let enabled = registry.enable_slot(module_id, None).unwrap();
    assert!(enabled.generation > disabled.generation);

    registry.remove_observer(observer);
    let events = events.lock().unwrap();
    assert_eq!(
        *events,
        ["registry.register", "registry.disabled", "registry.enabled"]
    );
    for event in events.iter() {
        println!("{event}");
    }
}
