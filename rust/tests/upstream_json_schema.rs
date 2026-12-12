use apcore::{
    APCore, AllowAllAuthorizer, Context, GovernedClientOptions, GovernedConfig, InMemoryAuditSink,
    Module, ModuleError,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct Echo {
    input: Value,
    output: Value,
    calls: Arc<AtomicUsize>,
}
#[async_trait]
impl Module for Echo {
    fn description(&self) -> &'static str {
        "Echo the module payload"
    }
    fn input_schema(&self) -> Value {
        self.input.clone()
    }
    fn output_schema(&self) -> Value {
        self.output.clone()
    }
    async fn execute(&self, val: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(val)
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if !std::env::args().any(|arg| arg == "--from-stdin") {
        return;
    }
    let open = json!({"type":"object"});
    for line in io::stdin().lock().lines() {
        let row: Value = serde_json::from_str(&line.expect("read the upstream case"))
            .expect("upstream case must be valid JSON");
        let direction = row["direction"].as_str().unwrap();
        let (input, output) = if direction == "input" {
            (row["schema"].clone(), open.clone())
        } else {
            (open.clone(), row["schema"].clone())
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let mut governed_config = GovernedConfig::default();
        governed_config.authorizer = Some(Arc::new(AllowAllAuthorizer));
        governed_config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
        let client = APCore::in_memory_governed(GovernedClientOptions {
            governed_config,
            ..GovernedClientOptions::default()
        });
        let (phase, status, msg, keywords) =
            match client.register(
                "suite.check",
                Box::new(Echo {
                    input,
                    output,
                    calls: calls.clone(),
                }),
            ) {
                Err(e) => (
                    "register",
                    json!(e.code).as_str().unwrap_or("UNKNOWN").to_owned(),
                    e.message.clone(),
                    Value::Null,
                ),
                Ok(()) => {
                    match client
                        .call("suite.check", row["instance"].clone(), None, None)
                        .await
                    {
                        Ok(value) => (
                            "call",
                            if value == row["instance"] {
                                "accept"
                            } else {
                                "mutated"
                            }
                            .to_string(),
                            String::new(),
                            Value::Null,
                        ),
                        Err(e) => (
                            "call",
                            json!(e.code).as_str().unwrap_or("UNKNOWN").to_owned(),
                            e.message.clone(),
                            json!(e.details.get("errors").and_then(Value::as_array).map(
                                |errors| {
                                    errors.iter().map(|el| &el["keyword"]).collect::<Vec<_>>()
                                }
                            )),
                        ),
                    }
                }
            };
        println!(
            "{}",
            json!({"id":row["id"],"direction":direction,"phase":phase,"status":status,"message":msg,"keywords":keywords,"executions":calls.load(Ordering::Relaxed)})
        );
        io::stdout().flush().unwrap();
    }
}
