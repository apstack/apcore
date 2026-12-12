// Integration tests for programmatic pipeline fail-fast validation (Issue #33 §2.1).
//
// §2.1: Strategy construction with unmet `requires`/`provides` MUST fail
//       with a `PipelineDependencyError`-style error rather than a warning.

use apcore::errors::{ErrorCode, ModuleError};
use apcore::pipeline::{ExecutionStrategy, PipelineContext, Step, StepResult};
use async_trait::async_trait;

// ---------------------------------------------------------------------------
// Test step helpers
// ---------------------------------------------------------------------------

struct DepStep {
    name: String,
    requires: Vec<&'static str>,
    provides: Vec<&'static str>,
}

impl DepStep {
    fn boxed(
        name: &str,
        requires: Vec<&'static str>,
        provides: Vec<&'static str>,
    ) -> Box<dyn Step> {
        Box::new(Self {
            name: name.to_string(),
            requires,
            provides,
        })
    }
}

#[async_trait]
impl Step for DepStep {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.name
    }
    fn removable(&self) -> bool {
        true
    }
    fn replaceable(&self) -> bool {
        true
    }
    fn requires(&self) -> &[&'static str] {
        &self.requires
    }
    fn provides(&self) -> &[&'static str] {
        &self.provides
    }
    async fn execute(&self, _ctx: &mut PipelineContext) -> Result<StepResult, ModuleError> {
        Ok(StepResult::continue_step())
    }
}

// ---------------------------------------------------------------------------
// §2.1 strategy construction fail-fast
// ---------------------------------------------------------------------------

#[tokio::test]
async fn strategy_new_returns_error_when_required_field_not_provided() {
    // Step "b" requires "x" but no preceding step provides "x".
    let steps = vec![
        DepStep::boxed("a", vec![], vec!["y"]),
        DepStep::boxed("b", vec!["x"], vec![]),
    ];

    let result = ExecutionStrategy::new("dep_test", steps);
    let err = result.expect_err("strategy with unmet requires must fail-fast");
    assert_eq!(
        err.code,
        ErrorCode::PipelineDependencyError,
        "expected PipelineDependencyError, got {:?}",
        err.code
    );
    assert!(err.message.contains('x'));
    assert!(err.message.contains('b'));
}

#[tokio::test]
async fn strategy_new_succeeds_when_provides_satisfies_requires() {
    let steps = vec![
        DepStep::boxed("a", vec![], vec!["x"]),
        DepStep::boxed("b", vec!["x"], vec![]),
    ];

    let result = ExecutionStrategy::new("ok_test", steps);
    assert!(result.is_ok());
}

// ---------------------------------------------------------------------------
// §1.2 YAML config fail-fast on nonexistent step
// ---------------------------------------------------------------------------
