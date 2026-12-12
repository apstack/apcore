//! Executor diagnostic coverage.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use apcore::executor::ExecutorSettings;
use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::executor::Executor;
use apcore::module::Module;
use apcore::registry::registry::{ModuleDescriptor, Registry, DEFAULT_MODULE_VERSION};
use async_trait::async_trait;
use serde_json::{json, Value};

const MODULE_ID: &str = "demo.login";
const INPUT_SECRET: &str = "hunter2-input-secret";
const OUTPUT_SECRET: &str = "tok-output-secret";

#[derive(Debug)]
struct Login {
    declares_schema: bool,
}

fn input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "username": {"type": "string"},
            "passphrase": {"type": "string", "x-sensitive": true}
        }
    })
}

fn output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "user": {"type": "string"},
            "session": {"type": "string", "x-sensitive": true}
        }
    })
}

#[async_trait]
impl Module for Login {
    fn input_schema(&self) -> Value {
        if self.declares_schema {
            input_schema()
        } else {
            json!({})
        }
    }
    fn output_schema(&self) -> Value {
        if self.declares_schema {
            output_schema()
        } else {
            json!({})
        }
    }
    fn description(&self) -> &'static str {
        "returns a session for a passphrase"
    }
    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let field = if self.declares_schema {
            "session"
        } else {
            "_secret_session"
        };
        Ok(json!({"user": inputs["username"], (field): OUTPUT_SECRET}))
    }
}

fn executor() -> Executor {
    executor_with_schema(true)
}

fn executor_with_schema(declares_schema: bool) -> Executor {
    let reg = Arc::new(Registry::new());
    let login = Login { declares_schema };
    let descriptor = ModuleDescriptor {
        module_id: MODULE_ID.to_string(),
        name: None,
        description: "returns a session for a passphrase".to_string(),
        documentation: None,
        input_schema: login.input_schema(),
        output_schema: login.output_schema(),
        version: DEFAULT_MODULE_VERSION.to_string(),
        tags: vec![],
        annotations: None,
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    reg.register(MODULE_ID, Box::new(login), descriptor)
        .expect("register");
    Executor::with_settings(reg, ExecutorSettings::default())
}

#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl Buf {
    fn text(&self) -> String {
        String::from_utf8_lossy(
            &self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
        .into_owned()
    }
}

impl std::io::Write for Buf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for Buf {
    type Writer = Self;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

fn inputs() -> Value {
    json!({"username": "alice", "passphrase": INPUT_SECRET})
}

#[tokio::test]
async fn test_executor_warns_once_about_ignored_version_hints_across_call_and_stream() {
    use futures_util::StreamExt;

    let buf = Buf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let executor = executor();
    executor
        .call(MODULE_ID, inputs(), None, None)
        .await
        .unwrap();
    assert!(!buf.text().contains("version_hint is deprecated"));
    executor
        .call(MODULE_ID, inputs(), None, Some("1.0.0"))
        .await
        .unwrap();
    let mut result = executor.stream(MODULE_ID, inputs(), None, Some("2.0.0"));
    assert!(result.next().await.unwrap().is_ok());
    assert_eq!(buf.text().matches("version_hint is deprecated").count(), 1);
}
