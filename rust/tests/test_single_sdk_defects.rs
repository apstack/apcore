//! Single-SDK defects tracked in aiperceivable/apcore#123.
//!
//! Each test reproduces one defect an audit found by reading this crate's
//! source, against the behaviour apcore-python and apcore-typescript already
//! have. They are grouped by subsystem, not by finding number.

use crate::governed_client;

use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use serde_json::{json, Value};

use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::executor::ExecutorSettings;
use apcore::module::Module;
use apcore::registry::registry::Registry;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Capture(Arc<StdMutex<Vec<u8>>>);

impl Capture {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// A module answering with a fixed value, so a test can tell instances apart.
struct Fixed {
    value: Value,
}

#[async_trait]
impl Module for Fixed {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "fixed"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(self.value.clone())
    }
}

fn fixed(value: Value) -> Box<dyn Module> {
    Box::new(Fixed { value })
}

// ---------------------------------------------------------------------------
// Observability
// ---------------------------------------------------------------------------

#[test]
fn builder_value_patterns_are_case_insensitive() {
    use apcore::utils::redaction::RedactionConfig;

    let built = RedactionConfig::builder()
        .value_patterns([r"secret-\d+"])
        .build();
    assert!(built.value_matches("SECRET-42"));
}

struct Outer;

#[async_trait]
impl Module for Outer {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "calls probe.inner"
    }
    async fn execute(&self, _inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let executor = ctx.executor().ok_or_else(|| {
            ModuleError::new(
                ErrorCode::GeneralInternalError,
                "no executor on the context",
            )
        })?;
        let inner = executor
            .call("probe.inner", json!({}), Some(ctx), None)
            .await?;
        Ok(json!({"inner": inner}))
    }
}

struct Inner;

#[async_trait]
impl Module for Inner {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "reports its call chain"
    }
    async fn execute(&self, _inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"call_chain": ctx.call_chain, "caller_id": ctx.caller_id}))
    }
}

#[tokio::test]
async fn a_module_registered_through_apcore_can_call_another() {
    let client = governed_client::governed_client();
    client.register("probe.outer", Box::new(Outer)).unwrap();
    client.register("probe.inner", Box::new(Inner)).unwrap();

    let out = client
        .call("probe.outer", json!({}), None, None)
        .await
        .unwrap();
    assert_eq!(
        out["inner"]["call_chain"],
        json!(["probe.outer", "probe.inner"])
    );
    assert_eq!(out["inner"]["caller_id"], json!("probe.outer"));
}

#[tokio::test]
async fn an_executor_placed_in_an_arc_is_reachable_from_the_context() {
    let registry = Arc::new(Registry::new());
    registry
        .register_module("probe.outer", Box::new(Outer))
        .unwrap();
    registry
        .register_module("probe.inner", Box::new(Inner))
        .unwrap();
    let executor = governed_client::governed_executor_with_settings(
        Arc::clone(&registry),
        ExecutorSettings::default(),
    )
    .into_shared();

    let out = executor
        .call("probe.outer", json!({}), None, None)
        .await
        .unwrap();
    assert_eq!(out["inner"]["caller_id"], json!("probe.outer"));
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

#[test]
fn register_versioned_accepts_a_second_version_and_get_returns_the_latest() {
    let registry = Registry::new();
    registry
        .register_versioned("probe.v", fixed(json!({"v": 1})), Some("1.0.0"), None)
        .unwrap();
    registry
        .register_versioned("probe.v", fixed(json!({"v": 2})), Some("2.0.0"), None)
        .expect("a second version of the same module is multi-version registration");
    assert_eq!(
        registry.get_definition("probe.v").unwrap().unwrap().version,
        "2.0.0"
    );

    // An older version added later does not displace the latest.
    registry
        .register_versioned("probe.v", fixed(json!({"v": 15})), Some("1.5.0"), None)
        .unwrap();
    assert_eq!(
        registry.get_definition("probe.v").unwrap().unwrap().version,
        "2.0.0"
    );

    // The same version twice is still a duplicate.
    let err = registry
        .register_versioned("probe.v", fixed(json!({})), Some("2.0.0"), None)
        .expect_err("same id and version");
    assert_eq!(err.code, ErrorCode::DuplicateModuleId);

    // Unregister removes every version.
    assert!(registry.unregister("probe.v").unwrap());
    assert!(registry.get("probe.v").unwrap().is_none());
    registry
        .register_versioned("probe.v", fixed(json!({})), Some("0.1.0"), None)
        .unwrap();
    assert_eq!(
        registry.get_definition("probe.v").unwrap().unwrap().version,
        "0.1.0"
    );
}

#[test]
fn a_custom_validator_rejection_is_invalid_input() {
    use apcore::module::ValidationResult;
    use apcore::registry::registry::ModuleValidator;

    struct RejectAll;
    impl ModuleValidator for RejectAll {
        fn validate(
            &self,
            _module: &dyn Module,
            _descriptor: Option<&apcore::registry::registry::ModuleDescriptor>,
        ) -> ValidationResult {
            let mut result = ValidationResult::default();
            result.valid = false;
            result
        }
    }

    let registry = Registry::new();
    registry.set_validator(Box::new(RejectAll));
    let err = registry
        .register_module("probe.rejected", fixed(json!({})))
        .expect_err("validator rejects");
    assert_eq!(err.code, ErrorCode::GeneralInvalidInput);
}

// ---------------------------------------------------------------------------
// Executor
// ---------------------------------------------------------------------------

#[test]
fn an_unknown_strategy_name_is_strategy_not_found() {
    let err =
        apcore::executor::resolve_strategy_by_name("no-such-strategy").expect_err("unknown name");
    assert_eq!(err.code, ErrorCode::StrategyNotFound);
}

#[tokio::test]
async fn stream_fallback_runs_a_replaced_execute_step() {
    use apcore::pipeline::{PipelineContext, Step, StepResult};
    use futures_util::StreamExt;

    struct ReplacedExecute;

    #[async_trait]
    impl Step for ReplacedExecute {
        fn name(&self) -> &'static str {
            "execute"
        }
        fn description(&self) -> &'static str {
            "replaced"
        }
        fn removable(&self) -> bool {
            false
        }
        fn replaceable(&self) -> bool {
            true
        }
        async fn execute(&self, ctx: &mut PipelineContext) -> Result<StepResult, ModuleError> {
            ctx.output = Some(json!({"replaced": true}));
            Ok(StepResult::continue_step())
        }
    }

    let registry = Arc::new(Registry::new());
    registry
        .register_module("probe.unary", fixed(json!({"replaced": false})))
        .unwrap();
    let mut strategy = apcore::builtin_steps::build_standard_strategy();
    strategy
        .replace("execute", Box::new(ReplacedExecute))
        .unwrap();
    let executor = governed_client::governed_executor(registry);
    let error = executor
        .call_with_trace("probe.unary", json!({}), None, None, Some(&strategy))
        .await
        .unwrap_err();
    assert_eq!(error.code, apcore::ErrorCode::PipelineConfigurationError);

    let chunks: Vec<Value> = executor
        .stream("probe.unary", json!({}), None, None)
        .map(|c| c.unwrap())
        .collect()
        .await;
    assert_eq!(chunks, vec![json!({"replaced": false})]);
}

#[tokio::test]
async fn apcore_use_middleware_detects_a_duplicate_identity() {
    use apcore::middleware::base::Middleware;

    #[derive(Debug)]
    struct Named;

    #[async_trait]
    impl Middleware for Named {
        fn name(&self) -> &'static str {
            "probe-duplicate"
        }
        async fn before(
            &self,
            _: &str,
            _: Value,
            _: &Context<Value>,
        ) -> Result<Option<Value>, ModuleError> {
            Ok(None)
        }
        async fn after(
            &self,
            _: &str,
            _: Value,
            _: Value,
            _: &Context<Value>,
        ) -> Result<Option<Value>, ModuleError> {
            Ok(None)
        }
        async fn on_error(
            &self,
            _: &str,
            _: Value,
            _: &ModuleError,
            _: &Context<Value>,
        ) -> Result<Option<Value>, ModuleError> {
            Ok(None)
        }
    }

    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(capture.clone())
        .with_ansi(false)
        .finish();
    let client = governed_client::governed_client();
    tracing::subscriber::with_default(subscriber, || {
        client.use_middleware(Box::new(Named)).unwrap();
        client.use_middleware(Box::new(Named)).unwrap();
    });
    assert!(
        capture.text().contains("duplicate middleware registration"),
        "{}",
        capture.text()
    );
}
