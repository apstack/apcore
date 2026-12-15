//! Typed, in-memory overrides for pipeline step metadata.

use crate::errors::ModuleError;

use super::Step;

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
