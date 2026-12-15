// Integration tests for pipeline tasks:
// executor-refactor, preset-strategies, call-with-trace, introspection

use apcore::errors::ModuleError;
use apcore::executor::ExecutorSettings;
use apcore::pipeline::{ExecutionStrategy, PipelineContext, PipelineEngine, Step, StepResult};
use apcore::registry::registry::Registry;
use apcore::{
    build_internal_strategy, build_performance_strategy, build_standard_strategy,
    build_testing_strategy, Executor,
};
use async_trait::async_trait;
use serde_json::Value;

// ---------------------------------------------------------------------------
// Test helper: step that sets ctx.output
// ---------------------------------------------------------------------------

struct OutputStep {
    output: Value,
}

impl OutputStep {
    fn new(output: Value) -> Self {
        Self { output }
    }
}

#[async_trait]
impl Step for OutputStep {
    fn name(&self) -> &'static str {
        "output_step"
    }
    fn description(&self) -> &'static str {
        "Sets output on the pipeline context"
    }
    fn removable(&self) -> bool {
        true
    }
    fn replaceable(&self) -> bool {
        true
    }
    async fn execute(&self, ctx: &mut PipelineContext) -> Result<StepResult, ModuleError> {
        ctx.output = Some(self.output.clone());
        Ok(StepResult::continue_step())
    }
}

// ---------------------------------------------------------------------------
// Task 2: preset-strategies
// ---------------------------------------------------------------------------

#[test]
fn test_preset_internal_strategy() {
    let strategy = build_internal_strategy();
    assert_eq!(strategy.name(), "internal");
    assert_eq!(strategy.steps().len(), 9);
    // Internal skips ACL and approval
    let names = strategy.step_names();
    assert!(names.contains(&"context_creation".to_string()));
    assert!(names.contains(&"execute".to_string()));
    assert!(!names.contains(&"acl_check".to_string()));
    assert!(!names.contains(&"approval_gate".to_string()));
}

#[test]
fn test_preset_testing_strategy() {
    let strategy = build_testing_strategy();
    assert_eq!(strategy.name(), "testing");
    assert_eq!(strategy.steps().len(), 8);
    let names = strategy.step_names();
    assert!(names.contains(&"context_creation".to_string()));
    assert!(names.contains(&"execute".to_string()));
    assert!(!names.contains(&"call_chain_guard".to_string()));
    assert!(!names.contains(&"acl_check".to_string()));
    assert!(!names.contains(&"approval_gate".to_string()));
}

#[test]
fn test_preset_performance_strategy() {
    let strategy = build_performance_strategy();
    assert_eq!(strategy.name(), "performance");
    assert_eq!(strategy.steps().len(), 9);
    let names = strategy.step_names();
    assert!(names.contains(&"context_creation".to_string()));
    assert!(names.contains(&"execute".to_string()));
    assert!(!names.contains(&"middleware_before".to_string()));
    assert!(!names.contains(&"middleware_after".to_string()));
}

// ---------------------------------------------------------------------------
// Task 3: call_with_trace
// ---------------------------------------------------------------------------

#[tokio::test]
async fn custom_steps_run_in_the_standalone_pipeline_engine() {
    let strategy = ExecutionStrategy::new(
        "simple",
        vec![Box::new(OutputStep::new(serde_json::json!({"result": 42})))],
    )
    .unwrap();
    let inputs = serde_json::json!({});
    let mut context = PipelineContext::new(
        "test_mod",
        inputs.clone(),
        apcore::Context::anonymous(),
        strategy.name(),
    );
    let (output, trace) = PipelineEngine::run(&strategy, &mut context).await.unwrap();
    assert_eq!(output, Some(serde_json::json!({"result": 42})));
    assert!(trace.success);
    assert_eq!(trace.steps[0].name, "output_step");
    assert_eq!(trace.strategy_name, "simple");

    let executor = Executor::new_default(Registry::new());
    let error = executor
        .call_with_trace("test_mod", inputs, None, None, Some(&strategy))
        .await
        .unwrap_err();
    assert_eq!(error.code, apcore::ErrorCode::PipelineConfigurationError);
}

#[tokio::test]
async fn trace_calls_share_governed_module_lookup() {
    let executor = Executor::with_settings(Registry::new(), ExecutorSettings::default());
    let result = executor
        .call_with_trace(
            "nonexistent",
            serde_json::json!({}),
            None,
            Some("1.0.0"),
            None,
        )
        .await;
    let error = result.unwrap_err();
    assert_eq!(error.code, apcore::ErrorCode::ModuleNotFound);
}

#[test]
fn strategy_introspection_is_executor_local() {
    let first = Executor::new_default(Registry::new());
    let second = Executor::with_settings(Registry::new(), ExecutorSettings::default());
    for executor in [&first, &second] {
        let strategies = executor.list_strategies();
        assert_eq!(strategies.len(), 1);
        assert_eq!(strategies[0].name, "governed");
        assert_eq!(strategies[0].name, executor.describe_pipeline().name);
    }
}

#[test]
fn test_describe_pipeline() {
    let strategy = build_standard_strategy();
    let info = strategy.info();
    assert_eq!(info.name, "standard");
    assert_eq!(info.step_count, 11);
    assert!(info.description.contains("context_creation"));
    assert!(info.description.contains("execute"));
}
