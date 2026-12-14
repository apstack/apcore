//! Typed Step 4 Normalizer + Step 11 OutcomeObserver — end-to-end demo (0.35 §3.2).
//!
//! Run (from the apcore-rust repo root):
//!     cargo run --example middleware

use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::module::Module;
use apcore::{
    APCore, AllowAllAuthorizer, GovernedClientOptions, GovernedConfig, InMemoryAuditSink,
    OutcomeObserver,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

const DEFAULT_B: i64 = 22;

type Trace = Arc<Mutex<Vec<String>>>;

#[derive(Debug)]
struct AddModule {
    trace: Trace,
}

#[async_trait]
#[allow(clippy::unnecessary_literal_bound)]
impl Module for AddModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "a": {"type": "integer"}, "b": {"type": "integer"} },
            "required": ["a", "b"],
        })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "result": {"type": "integer"} } })
    }
    fn description(&self) -> &str {
        "Add two integers"
    }
    async fn execute(&self, input: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        self.trace.lock().unwrap().push("execute".to_string());
        let a = input["a"].as_i64().unwrap_or(0);
        let b = input["b"].as_i64().unwrap_or(0);
        Ok(json!({ "result": a + b }))
    }
}

#[derive(Debug)]
struct RecordObserver {
    trace: Trace,
}

impl OutcomeObserver for RecordObserver {
    fn observe(&self, _redacted_outcome: &Value) {
        self.trace.lock().unwrap().push("observe".to_string());
    }
}

fn build_client(trace: &Trace) -> Result<APCore, ModuleError> {
    let mut governed_config = GovernedConfig::default();
    governed_config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    governed_config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let norm_trace = Arc::clone(trace);
    governed_config
        .normalizers
        .push(Arc::new(move |_mid, mut inputs, _ctx| {
            norm_trace.lock().unwrap().push("normalize".to_string());
            if inputs.get("b").is_none() {
                inputs["b"] = json!(DEFAULT_B);
            }
            inputs
        }));

    let client = APCore::in_memory_governed(GovernedClientOptions {
        registry: None,
        governed_config,
    });
    client.register(
        "executor.math.add",
        Box::new(AddModule {
            trace: Arc::clone(trace),
        }),
    )?;
    client.add_outcome_observer(Arc::new(RecordObserver {
        trace: Arc::clone(trace),
    }));
    Ok(client)
}

struct Check {
    label: &'static str,
    ok: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let trace: Trace = Arc::new(Mutex::new(Vec::new()));
    let client = match build_client(&trace) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("setup failed: {e:?}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client
        .call("executor.math.add", json!({ "a": 20 }), None, None)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("call failed: {e:?}");
            return ExitCode::FAILURE;
        }
    };

    let trace_snapshot = trace.lock().unwrap().clone();
    let expected_trace = ["normalize", "execute", "observe"];
    let expected_output = json!({ "result": 42 });
    let checks = [
        Check {
            label: "trace order is normalize -> execute -> observe",
            ok: trace_snapshot == expected_trace,
        },
        Check {
            label: "normalizer injected default b",
            ok: result["result"] == json!(42),
        },
        Check {
            label: "output matches",
            ok: result == expected_output,
        },
    ];

    let mut failures: u32 = 0;
    for c in &checks {
        if !c.ok {
            failures += 1;
        }
        println!("  {}  {}", if c.ok { "PASS" } else { "FAIL" }, c.label);
    }

    if failures > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
