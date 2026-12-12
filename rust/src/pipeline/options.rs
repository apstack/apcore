//! Typed, in-memory overrides for pipeline step metadata.

use crate::builtin_steps::{BuiltinContextCreation, BuiltinExecute};
use crate::errors::ModuleError;

use super::{ExecutionStrategy, Step};

/// Optional overrides applied to a pipeline step. Omitted values retain the
/// step's defaults. The step's implementation and capability contract stay intact.
#[derive(Debug, Clone, Default)]
pub struct StepOverrides {
    pub match_modules: Option<Vec<String>>,
    pub ignore_errors: Option<bool>,
    pub pure: Option<bool>,
    pub timeout_ms: Option<u64>,
}

impl StepOverrides {
    /// Apply metadata and an optional name to a step before inserting it into a strategy.
    pub fn wrap(self, step: Box<dyn Step>, name: Option<String>) -> Box<dyn Step> {
        wrap_step(step, name, self)
    }
}

pub(crate) fn wrap_step(
    inner: Box<dyn Step>,
    name_override: Option<String>,
    options: StepOverrides,
) -> Box<dyn Step> {
    Box::new(ConfiguredStep {
        name_override,
        match_modules: options.match_modules,
        ignore_errors: options
            .ignore_errors
            .unwrap_or_else(|| inner.ignore_errors()),
        pure: options.pure.unwrap_or_else(|| inner.pure()),
        timeout_ms: options.timeout_ms.unwrap_or_else(|| inner.timeout_ms()),
        inner,
    })
}

/// Wrap a step while preserving its implementation and capability contract.
struct ConfiguredStep {
    inner: Box<dyn Step>,
    name_override: Option<String>,
    match_modules: Option<Vec<String>>,
    ignore_errors: bool,
    pure: bool,
    timeout_ms: u64,
}

pub(crate) fn builtin_context_creation_applies(step: &dyn Step, module_id: &str) -> bool {
    // The outermost overlay supplies the engine's matcher. Inspect wrapped
    // steps only for their implementation identity.
    builtin_step_applies::<BuiltinContextCreation>(step, module_id)
}

pub(crate) fn builtin_budget_steps_apply(strategy: &ExecutionStrategy, module_id: &str) -> bool {
    let mut guard_ready = false;
    for step in strategy.steps().iter().map(Box::as_ref) {
        if !step_applies(step, module_id) {
            continue;
        }
        if step.name() == "execute" {
            return guard_ready && is_builtin_step::<BuiltinExecute>(step) && !step.ignore_errors();
        }
        if is_builtin_step::<crate::BuiltinCallChainGuard>(step) {
            guard_ready = !step.ignore_errors();
        }
    }
    false
}

fn builtin_step_applies<T: Step>(step: &dyn Step, module_id: &str) -> bool {
    step_applies(step, module_id) && is_builtin_step::<T>(step)
}

fn step_applies(step: &dyn Step, module_id: &str) -> bool {
    step.match_modules().is_none_or(|patterns| {
        patterns
            .iter()
            .any(|pattern| crate::utils::helpers::match_pattern(pattern, module_id))
    })
}

fn is_builtin_step<T: Step>(step: &dyn Step) -> bool {
    let implementation = step as &dyn std::any::Any;
    implementation.downcast_ref::<ConfiguredStep>().map_or_else(
        || implementation.is::<T>(),
        |configured| is_builtin_step::<T>(configured.inner.as_ref()),
    )
}

#[async_trait::async_trait]
impl Step for ConfiguredStep {
    fn name(&self) -> &str {
        self.name_override
            .as_deref()
            .unwrap_or_else(|| self.inner.name())
    }
    fn description(&self) -> &str {
        self.inner.description()
    }
    fn removable(&self) -> bool {
        self.inner.removable()
    }
    fn replaceable(&self) -> bool {
        self.inner.replaceable()
    }
    fn match_modules(&self) -> Option<&[String]> {
        self.match_modules
            .as_deref()
            .or_else(|| self.inner.match_modules())
    }
    fn ignore_errors(&self) -> bool {
        self.ignore_errors
    }
    fn pure(&self) -> bool {
        self.pure
    }
    fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }
    // The overlay changes the four configurable fields and nothing else. The
    // gate identity and the capability contract belong to the implementation
    // (PROTOCOL_SPEC 6.6.5.2, §5.16.1): dropping `builtin_gate` made a gate
    // configured with nothing but `timeout_ms` read as unwired in
    // `governance_state()`, and dropping `requires` / `provides` exempted a
    // configured step from the `PIPELINE_DEPENDENCY_ERROR` check.
    fn builtin_gate(&self) -> Option<crate::pipeline::BuiltinGate> {
        self.inner.builtin_gate()
    }
    fn builtin_module_lookup_applies(&self, module_id: &str) -> Option<bool> {
        self.inner
            .builtin_module_lookup_applies(module_id)
            .map(|enabled| {
                enabled
                    && self.match_modules().is_none_or(|patterns| {
                        patterns
                            .iter()
                            .any(|pattern| crate::utils::helpers::match_pattern(pattern, module_id))
                    })
            })
    }
    fn requires(&self) -> &[&str] {
        self.inner.requires()
    }
    fn provides(&self) -> &[&str] {
        self.inner.provides()
    }
    async fn execute(
        &self,
        ctx: &mut crate::pipeline::PipelineContext,
    ) -> Result<crate::pipeline::StepResult, ModuleError> {
        self.inner.execute(ctx).await
    }
}
