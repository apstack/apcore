// APCore Protocol — Executor
// Spec reference: Module execution engine

mod schema_redaction;

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};

use futures_core::Stream;
use futures_util::StreamExt;
use serde_json::Value;

use crate::builtin_steps::{
    build_internal_strategy, build_minimal_strategy, build_performance_strategy,
    build_standard_strategy, build_testing_strategy,
};
use crate::cancel::{deadline_remaining, wait_for_cancellation, CancelToken};
use crate::context::Context;
use crate::errors::{ErrorCode, ModuleError};
use crate::middleware::adapters::{AfterMiddleware, BeforeMiddleware};
use crate::middleware::base::Middleware;
use crate::middleware::manager::{MiddlewareHandle, MiddlewareManager};
use crate::module::{PreflightCheckResult, PreflightResult};
use crate::pipeline::{ExecutionStrategy, PipelineContext, PipelineTrace, StrategyInfo};
use crate::registry::registry::{module_id_pattern, Registry};
use crate::stream_completion::{StreamChunks, StreamCompletionHandle, StreamRecorder};
use crate::utils::redaction::RedactionConfig;

/// Maximum nesting depth for deep_merge_value to prevent stack overflow on
/// adversarial or pathological inputs.
///
/// Aligned with apcore-python and apcore-typescript (32) per spec (sync STREAM-001).
const DEEP_MERGE_MAX_DEPTH: usize = 32;

/// Typed in-memory execution settings consumed by the pipeline.
///
/// Host layers compile YAML/environment into this value once; Core reads it at
/// call admission and snapshots it for the lifetime of the invocation.
#[derive(Debug, Clone)]
pub struct ExecutorSettings {
    pub default_timeout: u64,
    pub global_timeout: u64,
    pub max_call_depth: u32,
    pub max_module_repeat: u32,
    pub max_merge_depth: usize,
    pub redaction: Arc<RedactionConfig>,
}

impl ExecutorSettings {
    /// Apply one validated settings patch.
    ///
    /// Unknown paths are ignored; known keys reject invalid values.
    ///
    /// # Errors
    ///
    /// Returns a configuration error for a known key with an invalid value.
    pub fn apply(&mut self, path: &str, value: &serde_json::Value) -> Result<(), ModuleError> {
        match path {
            "executor.default_timeout" => {
                self.default_timeout = value.as_u64().ok_or_else(|| {
                    ModuleError::new(
                        ErrorCode::official("CONFIG_INVALID"),
                        "executor.default_timeout must be an integer",
                    )
                })?;
            }
            "executor.global_timeout" => {
                self.global_timeout = value.as_u64().ok_or_else(|| {
                    ModuleError::new(
                        ErrorCode::official("CONFIG_INVALID"),
                        "executor.global_timeout must be an integer",
                    )
                })?;
            }
            "executor.max_call_depth" => {
                self.max_call_depth = value
                    .as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| {
                        ModuleError::new(
                            ErrorCode::official("CONFIG_INVALID"),
                            "executor.max_call_depth must be a non-negative integer",
                        )
                    })?;
            }
            "executor.max_module_repeat" => {
                self.max_module_repeat = value
                    .as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| {
                        ModuleError::new(
                            ErrorCode::official("CONFIG_INVALID"),
                            "executor.max_module_repeat must be a non-negative integer",
                        )
                    })?;
            }
            "stream.max_merge_depth" => {
                self.max_merge_depth = value
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .filter(|v| *v >= 1)
                    .ok_or_else(|| {
                        ModuleError::new(
                            ErrorCode::official("CONFIG_INVALID"),
                            "stream.max_merge_depth must be a positive integer",
                        )
                    })?;
            }
            _ => {}
        }
        Ok(())
    }
}

impl Default for ExecutorSettings {
    fn default() -> Self {
        Self {
            default_timeout: 30_000,
            global_timeout: 60_000,
            max_call_depth: 32,
            max_module_repeat: 3,
            max_merge_depth: DEEP_MERGE_MAX_DEPTH,
            redaction: Arc::new(RedactionConfig::defaults()),
        }
    }
}

/// Deep-merge a list of JSON Value chunks into a single accumulated Value.
///
/// Retained for tests of the unchecked merge behavior. The streaming pipeline
/// checks each chunk's shape before incrementally merging it (D-58).
#[cfg(test)]
fn deep_merge_chunks(chunks: &[Value]) -> Value {
    let mut acc = Value::Null;
    for chunk in chunks {
        deep_merge_value(&mut acc, chunk, 0, DEEP_MERGE_MAX_DEPTH);
    }
    acc
}

/// Sync finding D-58: deep-merge chunks while *enforcing* that every chunk is
/// a JSON object. A non-object chunk (string, number, array, etc.) yields
/// `ModuleError::GeneralInvalidInput` with `details["code"] =
/// "STREAM_CHUNK_NOT_OBJECT"`, mirroring Python's `_deep_merge` AttributeError
/// and TypeScript's TypeError. The previous Rust path silently replaced the
/// accumulator with a non-object, leaving downstream consumers staring at
/// surprise scalars.
///
/// `chunks` may be empty; in that case the function returns an empty object
/// (mirroring Python's `accumulated: dict[str, Any] = {}` initial state).
pub fn deep_merge_chunks_checked(chunks: &[Value]) -> Result<Value, ModuleError> {
    deep_merge_chunks_checked_with_depth(chunks, DEEP_MERGE_MAX_DEPTH)
}

/// [`deep_merge_chunks_checked`] with an explicit depth cap.
///
/// The cap is `stream.max_merge_depth` (PROTOCOL_SPEC §5), resolved by
/// [`ExecutorSettings`]. The entry point above keeps the canonical
/// default so every existing caller — tests and the conformance driver
/// included — is unaffected.
pub fn deep_merge_chunks_checked_with_depth(
    chunks: &[Value],
    max_depth: usize,
) -> Result<Value, ModuleError> {
    let mut acc: Value = Value::Object(serde_json::Map::new());
    for (idx, chunk) in chunks.iter().enumerate() {
        if !chunk.is_object() {
            return Err(stream_chunk_not_object_error(idx, chunk));
        }
        deep_merge_value(&mut acc, chunk, 0, max_depth);
    }
    Ok(acc)
}

/// Build the canonical "chunk is not a JSON object" error (audit D10-001 /
/// sync finding D-58). Shared by Phase 2 reject-before-deliver in
/// [`Executor::stream`] and by [`deep_merge_chunks_checked`] so both surface an
/// identical `code` / `message` / `details` shape that cross-language consumers
/// can match (mirrors Python's `_deep_merge` AttributeError and TS's TypeError).
pub fn stream_chunk_not_object_error(idx: usize, chunk: &Value) -> ModuleError {
    let mut details = std::collections::HashMap::new();
    details.insert(
        "code".to_string(),
        Value::String("STREAM_CHUNK_NOT_OBJECT".to_string()),
    );
    details.insert(
        "chunk_index".to_string(),
        Value::Number(serde_json::Number::from(idx)),
    );
    details.insert(
        "actual_type".to_string(),
        Value::String(json_type_name(chunk).to_string()),
    );
    ModuleError::new(
        ErrorCode::GeneralInvalidInput,
        format!(
            "Streaming chunk at index {idx} is not a JSON object \
             (got {}); chunks must be objects so deep_merge can \
             accumulate them.",
            json_type_name(chunk)
        ),
    )
    .with_details(details)
}

fn json_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

pub(crate) fn deep_merge_value(base: &mut Value, overlay: &Value, depth: usize, max_depth: usize) {
    if depth >= max_depth {
        // At the depth limit, stop recursing (stack safety) but still merge
        // SHALLOWLY: assign each overlay key onto base rather than replacing
        // the whole node. Replacing dropped every base-only key, so streaming
        // chunk A `{a:{a:…{x:1}}}` followed by chunk B `{a:{a:…{y:2}}}` at
        // depth 32 accumulated to `{y:2}` in Rust where apcore-python
        // (`executor.py` `_deep_merge`) and apcore-typescript
        // (`executor.ts` `deepMerge`) both produce `{x:1,y:2}`. Machine-generated
        // deeply nested payloads are exactly where streaming accumulators hit
        // this cap.
        match (base, overlay) {
            (Value::Object(base_map), Value::Object(overlay_map)) => {
                for (k, v) in overlay_map {
                    base_map.insert(k.clone(), v.clone());
                }
            }
            (base, overlay) => {
                *base = overlay.clone();
            }
        }
        return;
    }
    match (base, overlay) {
        (Value::Object(base_map), Value::Object(overlay_map)) => {
            for (k, v) in overlay_map {
                let entry = base_map.entry(k.clone()).or_insert(Value::Null);
                deep_merge_value(entry, v, depth + 1, max_depth);
            }
        }
        (base, overlay) => {
            *base = overlay.clone();
        }
    }
}

/// Resolve a preset strategy by name.
///
/// Built-in names: `"standard"`, `"internal"`, `"testing"`, `"performance"`, `"minimal"`.
pub fn resolve_strategy_by_name(name: &str) -> Result<ExecutionStrategy, ModuleError> {
    match name {
        "standard" => Ok(build_standard_strategy()),
        "internal" => Ok(build_internal_strategy()),
        "testing" => Ok(build_testing_strategy()),
        "performance" => Ok(build_performance_strategy()),
        "minimal" => Ok(build_minimal_strategy()),
        _ => Err(ModuleError::strategy_not_found(format!(
            "Unknown strategy name '{name}'. Built-in presets: standard, internal, testing, performance, minimal"
        ))),
    }
}

/// Returns true if the schema is non-trivial (not null and not an empty object).
pub fn has_schema(schema: &Value) -> bool {
    if schema.is_null() {
        return false;
    }
    if let Some(obj) = schema.as_object() {
        return !obj.is_empty();
    }
    true
}

/// Sentinel value used to replace sensitive fields in redacted output.
pub const REDACTED_VALUE: &str = "***REDACTED***";

/// Validate a JSON value against a JSON Schema.
///
/// This is the module-invocation boundary — `builtin_steps.rs` calls it for both
/// input and output. It performs **no type coercion**, under any host
/// configuration: a contract that declares `integer` receives an integer, and
/// `"42"` is a type error (TYPE_MAPPING §17.3). `SchemaValidator::new()` agrees;
/// its `coerce_types` default is `false` for exactly that reason.
///
/// Returns `Ok(())` when the value is valid. On failure the [`ModuleError`]
/// carries `SCHEMA_VALIDATION_ERROR` when the *value* is at fault, or
/// `SCHEMA_PARSE_ERROR` when the *schema* could not be compiled; both spell
/// their failures out in `details.errors`.
pub fn validate_against_schema(
    value: &Value,
    schema: &Value,
    direction: &str,
) -> Result<(), ModuleError> {
    static VALIDATOR: LazyLock<crate::schema::SchemaValidator> =
        LazyLock::new(crate::schema::SchemaValidator::new);
    // If schema is null/empty, skip validation
    if !has_schema(schema) {
        return Ok(());
    }

    // Compiled through the same builder `SchemaValidator` uses, so the executor
    // and the validator can never reach opposite verdicts on one input: the
    // document's own draft is honoured and `format` stays an annotation.
    let validator = match VALIDATOR.compile_cached(schema) {
        Ok(v) => v,
        Err(e) => {
            // The *schema* is broken, not the value. SCHEMA_VALIDATION_ERROR is
            // flagged caller-fixable (`user_fixable_for_code`), which would send
            // the caller off to edit arguments that were never at fault, so this
            // branch reports SCHEMA_PARSE_ERROR — the same code
            // `SchemaValidator::validate_detailed_raw` uses for a failed compile.
            let message = format!("{direction} schema is invalid: {e}");
            let mut entry = HashMap::new();
            entry.insert("field".to_string(), String::new());
            entry.insert("message".to_string(), message.clone());
            let mut details = HashMap::new();
            details.insert(
                "errors".to_string(),
                Value::Array(vec![
                    // INVARIANT: HashMap<String, String> always serializes to a JSON object.
                    serde_json::to_value(&entry)
                        .expect("HashMap<String, String> serialization is infallible"),
                ]),
            );
            return Err(ModuleError::new(ErrorCode::SchemaParseError, message)
                .with_details(details)
                .with_ai_guidance(format!(
                    "The {direction} schema itself could not be compiled. Fix the module's schema declaration; the call arguments are not the cause."
                )));
        }
    };

    if validator.is_valid(value) {
        return Ok(());
    }

    let error_list: Vec<HashMap<String, String>> = validator
        .iter_errors(value)
        .map(|e| {
            let mut map = HashMap::new();
            map.insert("path".to_string(), e.instance_path.to_string());
            map.insert(
                "keyword".to_string(),
                crate::schema::validator::constraint_name(&e.kind).unwrap_or_else(|| {
                    e.schema_path
                        .to_string()
                        .rsplit('/')
                        .next()
                        .unwrap_or("schema")
                        .to_string()
                }),
            );
            map.insert(
                "message".to_string(),
                crate::schema::validator::safe_validation_message(&e),
            );
            map
        })
        .collect();

    let errors_json: Vec<Value> = error_list
        .iter()
        .map(|e| {
            // INVARIANT: HashMap<String, String> always serializes to a JSON object; to_value is infallible.
            serde_json::to_value(e).expect("HashMap<String, String> serialization is infallible")
        })
        .collect();
    let mut details = HashMap::new();
    details.insert("errors".to_string(), Value::Array(errors_json));

    Err(ModuleError::new(
        ErrorCode::SchemaValidationError,
        format!("{direction} validation failed"),
    )
    .with_details(details)
    .with_ai_guidance(format!(
        "{direction} failed schema validation. Check the 'errors' field in details for specific validation failures."
    )))
}

fn stream_timeout_error(
    token: Option<&CancelToken>,
    module_id: &str,
    module: &dyn crate::module::Module,
) -> ModuleError {
    let mut error =
        ModuleError::module_timeout(module_id, 0).with_retryable(module.annotations().idempotent);
    error.message = format!("Module '{module_id}' streaming aborted: global deadline exceeded");
    error.details.remove("timeout_ms");
    if let Some(token) = token {
        token.cancel_after_timeout(&error);
    }
    error
}

pub(crate) async fn open_stream(
    ctx: &PipelineContext,
    module: &Arc<dyn crate::module::Module>,
    permit: Option<Arc<crate::call_budget::BudgetPermit>>,
) -> Result<
    (
        Option<crate::module::ChunkStream>,
        Option<crate::call_budget::ActiveBudget>,
    ),
    ModuleError,
> {
    let mut context = ctx.context.clone();
    let token = context.cancel_token.clone();
    let deadline = context.global_deadline;
    let opening_module = Arc::clone(module);
    let module_id = ctx.module_id.clone();
    let inputs = ctx.inputs.clone();
    let lease = ctx.module_lease.clone();
    let span = tracing::Span::current();
    let open = move || {
        let _lease = lease;
        let _span = span.enter();
        if let Some(token) = context.cancel_token.as_ref() {
            token.check_for(&module_id)?;
        }
        if deadline
            .and_then(deadline_remaining)
            .is_some_and(|remaining| remaining.is_zero())
        {
            return Err(stream_timeout_error(
                context.cancel_token.as_ref(),
                &module_id,
                opening_module.as_ref(),
            ));
        }
        let active = permit
            .as_ref()
            .map(crate::call_budget::BudgetPermit::start)
            .transpose()?;
        if let Some(active) = active.as_ref() {
            active.bind(&mut context);
        }
        let producer = match opening_module.as_streaming() {
            Some(typed) => Some(typed.stream_typed(inputs, &context)),
            None => opening_module.stream(inputs, &context),
        };
        Ok((producer, active))
    };
    let opening = match token.as_ref() {
        Some(token) => token.spawn_blocking_tracked(open),
        None => crate::runtime::spawn_blocking(open),
    };
    tokio::select! {
        biased;
        error = wait_stream_interruption(
            token.as_ref(), deadline, &ctx.module_id, module.as_ref()
        ) => Err(error),
        result = opening => result.map_err(|error| {
            ModuleError::new(ErrorCode::GeneralInternalError, format!("Opening the stream failed: {error}"))
        })?,
    }
}

pub(crate) fn with_stream_budget(
    producer: crate::module::ChunkStream,
    active: Option<crate::call_budget::ActiveBudget>,
) -> crate::module::ChunkStream {
    let Some(active) = active else {
        return producer;
    };
    Box::pin(async_stream::stream! {
        let _active = active;
        let mut producer = producer;
        while let Some(chunk) = producer.next().await {
            yield chunk;
        }
    })
}

async fn wait_stream_interruption(
    token: Option<&CancelToken>,
    global_deadline: Option<f64>,
    module_id: &str,
    module: &dyn crate::module::Module,
) -> ModuleError {
    let timeout = async {
        let remaining = global_deadline.and_then(deadline_remaining);
        match remaining {
            Some(delta) if delta.is_zero() => {}
            Some(delta) => tokio::time::sleep(delta).await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        biased;
        () = wait_for_cancellation(token) => {
            // The unary fallback's execute step signals its token on timeout.
            // Preserve that error if the pipeline is still unwinding hooks.
            token.and_then(CancelToken::timeout_error).cloned().unwrap_or_else(|| {
                crate::cancel::ExecutionCancelledError::new(
                    module_id, "Execution was cancelled",
                ).into()
            })
        }
        () = timeout => stream_timeout_error(token, module_id, module),
    }
}

/// Redact fields marked with `x-sensitive: true` in the schema.
///
/// Returns a deep copy of `data` with sensitive values replaced by `"***REDACTED***"`.
/// Also redacts any keys starting with `_secret_` regardless of schema.
/// Local `$ref` definitions, JSON Pointers, anchors and root `$id` references
/// participate in redaction. Recursive schemas are traversed without reference
/// loops; external references are never fetched.
///
/// Applies §10.6's schema rule ONLY. The executor's capture point must apply
/// the configured `obs.redaction.*` rules as well — use
/// [`redact_sensitive_with`] there. This signature is kept because it is the
/// published §10.6 algorithm and public API.
#[must_use]
pub fn redact_sensitive(data: &Value, schema: &Value) -> Value {
    let mut redacted = data.clone();
    schema_redaction::redact(&mut redacted, schema);
    match &mut redacted {
        Value::Object(object) => redact_secret_prefix(object),
        Value::Array(items) => redact_secret_prefix_in_list(items),
        _ => {}
    }
    redacted
}

pub(crate) fn schema_sensitive_fields(data: &Value, schema: &Value) -> Vec<String> {
    schema_redaction::sensitive_fields(data, schema)
}

/// Redact for the executor's input/output capture point.
///
/// PROTOCOL_SPEC §10.6.1 "Where the rules apply": the union of §10.6's
/// `x-sensitive` rule and the two configured `obs.redaction.*` rules MUST hold
/// at BOTH log emission and this capture point, with the same rules at each.
/// Until `rules` existed the capture point had no parameter for them at all —
/// the signature was `(data, schema)`, faithfully mirroring §10.6's published
/// algorithm — so an operator's `regex_patterns` entry redacted a bearer token
/// in the log line they were watching and stored it in the audit record they
/// were not (aiperceivable/apcore#120).
///
/// `rules` of `None` means the spec DEFAULTS, per requirement 3: "no
/// configuration" means the defaults, never no redaction. That is what this
/// path did before, so an unconfigured caller sees no change.
#[must_use]
pub fn redact_sensitive_with(
    data: &Value,
    schema: &Value,
    rules: Option<&RedactionConfig>,
) -> Value {
    let mut redacted = data.clone();
    schema_redaction::redact(&mut redacted, schema);
    match rules {
        Some(cfg) => cfg.redact(&mut redacted),
        None => RedactionConfig::defaults().redact(&mut redacted),
    }
    redacted
}

/// In-place redaction of keys starting with `_secret_`, at any depth.
///
/// A-D-003: recurses into both nested objects AND array elements so sensitive
/// keys inside objects nested in arrays are redacted. Mirrors apcore-python
/// `utils/redaction.py` (`_redact_by_keys_and_regex` + `_redact_in_list`).
fn redact_secret_prefix(data: &mut serde_json::Map<String, Value>) {
    let keys: Vec<String> = data.keys().cloned().collect();
    for key in keys {
        if key.starts_with("_secret_") {
            if let Some(val) = data.get(&key) {
                if !val.is_null() {
                    data.insert(key, Value::String(REDACTED_VALUE.to_string()));
                }
            }
        } else if let Some(val) = data.get_mut(&key) {
            match val {
                Value::Object(obj) => redact_secret_prefix(obj),
                Value::Array(arr) => redact_secret_prefix_in_list(arr),
                _ => {}
            }
        }
    }
}

/// Traverse a list, redacting `_secret_`-prefixed keys in dict children and
/// recursing into nested lists. Mirrors apcore-python `_redact_in_list`.
fn redact_secret_prefix_in_list(items: &mut [Value]) {
    for item in items.iter_mut() {
        match item {
            Value::Object(obj) => redact_secret_prefix(obj),
            Value::Array(nested) => redact_secret_prefix_in_list(nested),
            _ => {}
        }
    }
}

// PreflightResult is re-exported from module.rs — used as the return type for Executor::validate().

/// The configured posture of an executor’s fixed governance pipeline.
// Nine booleans is the shape PROTOCOL_SPEC 6.6.5.1 mandates, field for field,
// so that an adapter reads the same facts from all three SDKs. Collapsing any
// pair into an enum would make apcore-rust the only SDK where the accessor
// answers a different set of questions.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GovernanceState {
    /// At least one `system.control.*` module is in the registry.
    pub control_modules_registered: bool,
    /// At least one read-only `system.*` module is in the registry.
    pub read_modules_registered: bool,
    /// An ACL is in force: attached to the executor, which is what the
    /// built-in ACL gate reads on every call (PROTOCOL_SPEC 6.6.5.5).
    pub acl_configured: bool,
    /// The running strategy contains the built-in ACL gate, matched by capability.
    pub builtin_acl_gate_wired: bool,
    /// An `ApprovalHandler` is in force: attached to the executor, which is
    /// what the built-in approval gate reads on every call.
    pub approval_handler_configured: bool,
    /// The running strategy contains the built-in approval gate, matched by capability.
    pub builtin_approval_gate_wired: bool,
    /// The effective policy uses strict approval enforcement.
    pub policy_strict: bool,
    /// Every registered `system.control.*` module declares `requires_approval`.
    ///
    /// Required by the derived flag because the two gates are not symmetric
    /// (PROTOCOL_SPEC 6.6.5.1.1): `acl_check` evaluates every call, but
    /// `approval_gate` resolves per module and returns before consulting the
    /// handler when the module does not need approval. `false` when no control
    /// module is registered.
    pub all_control_modules_require_approval: bool,
    /// Control modules are registered and no recognised built-in gate engages.
    ///
    /// Reports the **absence of a gate**, never the presence of protection: a
    /// wired ACL that permits every call still yields `false`. And `true` does
    /// not mean the call will succeed — a custom step, custom middleware or an
    /// upstream gateway is invisible here by construction.
    pub unprotected_control_surface: bool,
    /// True when running in 0.35 Governed Assembly Mode; false for legacy pipeline mode.
    pub governed_assembly: bool,
}

/// The payload of an Executor's identity handle.
///
/// `Context::executor` is type-erased so `Context` stays independent of the
/// Executor type; its identity is the handle's allocation. The weak reference
/// is what makes the handle usable for a nested call without a reference
/// cycle: an Executor holds its handle, a Context holds the handle, and
/// neither keeps the Executor alive.
#[derive(Debug, Default)]
pub struct ExecutorHandle {
    executor: std::sync::OnceLock<std::sync::Weak<Executor>>,
}

impl ExecutorHandle {
    /// The Executor this handle identifies, if it is shared and still alive.
    #[must_use]
    pub fn executor(&self) -> Option<Arc<Executor>> {
        self.executor.get().and_then(std::sync::Weak::upgrade)
    }
}

/// Responsible for executing modules with middleware, ACL, and context management.
#[derive(Debug)]
pub struct Executor {
    pub registry: Arc<Registry>,
    /// Typed execution settings (host-compiled; updated in memory).
    settings: Arc<parking_lot::RwLock<ExecutorSettings>>,
    pub(crate) capability_discovery: crate::capability::DiscoveryState,
    pub middleware_manager: Arc<MiddlewareManager>,
    /// Read-only descriptor for the fixed governed execution path.
    strategy: ExecutionStrategy,
    /// Unique per-Executor identity handle bound to `context.executor` at
    /// pipeline entry (apcore Issue #66 / `core-executor.md` §"Contract:
    /// Executor binding to Context"). Two `Executor` instances are
    /// distinguished by `Arc::ptr_eq` on this handle; cloning an `Executor`
    /// would produce a fresh handle by design — Executors are meant to be
    /// shared via `Arc<Executor>`, not duplicated.
    ///
    /// Once the Executor is shared (see [`Executor::into_shared`]) the handle
    /// also leads back to it, which is how a module reaches the Executor for a
    /// nested call through [`Context::executor`].
    instance_handle: Arc<ExecutorHandle>,
    pub(crate) governed_config: crate::governed::GovernedConfig,
    /// Dependency-free Core observation callbacks (0.35 Core Decoupling).
    core_observers: crate::observer::ObserverRegistry,
}

impl Executor {
    /// Create a fail-closed executor with default in-memory settings.
    pub fn new_default(registry: impl Into<Arc<Registry>>) -> Self {
        Self::with_settings(registry, ExecutorSettings::default())
    }

    /// Create a fail-closed executor from typed, in-memory settings.
    #[must_use]
    pub fn with_settings(registry: impl Into<Arc<Registry>>, settings: ExecutorSettings) -> Self {
        Self::in_memory_governed_with_settings(
            registry,
            crate::governed::GovernedConfig::default(),
            settings,
        )
    }

    /// Create an in-memory governed executor with default settings.
    #[must_use]
    pub fn in_memory_governed(
        registry: impl Into<Arc<Registry>>,
        governed: crate::governed::GovernedConfig,
    ) -> Self {
        Self::in_memory_governed_with_settings(registry, governed, ExecutorSettings::default())
    }

    /// Assemble a governed executor with host-compiled, in-memory settings.
    #[must_use]
    pub fn in_memory_governed_with_settings(
        registry: impl Into<Arc<Registry>>,
        governed: crate::governed::GovernedConfig,
        settings: ExecutorSettings,
    ) -> Self {
        Self {
            registry: registry.into(),
            settings: Arc::new(parking_lot::RwLock::new(settings)),
            capability_discovery: crate::capability::DiscoveryState::default(),
            middleware_manager: Arc::new(MiddlewareManager::new()),
            strategy: ExecutionStrategy::new("governed", Vec::new())
                .expect("fixed strategy descriptor"),
            instance_handle: Arc::new(ExecutorHandle::default()),
            governed_config: governed,
            core_observers: crate::observer::ObserverRegistry::new(),
        }
    }

    /// Replace the governance configuration during executor assembly.
    #[must_use]
    pub fn with_governed(mut self, governed: crate::governed::GovernedConfig) -> Self {
        self.governed_config = governed;
        self
    }

    /// Inspect the fixed governed assembly configuration.
    #[must_use]
    pub fn governed_config(&self) -> Option<&crate::governed::GovernedConfig> {
        Some(&self.governed_config)
    }

    /// Register a dependency-free Core observer on this Executor.
    pub fn add_observer(&self, observer: crate::observer::Observer) -> u64 {
        self.core_observers.add(observer)
    }

    /// Remove a previously registered Core observer by handle ID.
    pub fn remove_observer(&self, id: u64) -> bool {
        self.core_observers.remove(id)
    }

    /// Get a reference to the registry.
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// Get the names of all middlewares in pipeline order.
    pub fn middlewares(&self) -> Vec<String> {
        self.middleware_manager.snapshot()
    }

    /// Find the first middleware in the chain whose name matches.
    pub fn find_middleware(&self, name: &str) -> Option<Arc<dyn Middleware>> {
        self.middleware_manager.find_by_name(name)
    }

    /// Add a middleware to the pipeline.
    ///
    /// Returns an error if the middleware's priority exceeds the allowed range.
    ///
    /// Takes `&self` — `MiddlewareManager` uses interior mutability, so the
    /// executor can be held behind a shared reference and still have
    /// middleware added after construction. This removes the previous
    /// `Arc::get_mut` hack that panicked once the middleware manager was
    /// cloned into a pipeline context.
    ///
    /// Returns the [`MiddlewareHandle`] for this registration. Keep it to remove
    /// exactly this middleware later via [`Self::remove_handle`]; `remove(name)`
    /// cannot, because duplicate registration only warns and two instances
    /// answering the same `name()` is a reachable state (sync finding A-C-001).
    /// Discarding the handle with `?;` stays valid, so existing callers are
    /// unaffected.
    ///
    /// A second middleware with the same `name()` is registered and warned
    /// about, as apcore-python and apcore-typescript warn on a duplicate
    /// identity (see [`MiddlewareManager::add_detecting_duplicates`]).
    #[track_caller]
    pub fn use_middleware(
        &self,
        middleware: Box<dyn Middleware>,
    ) -> Result<MiddlewareHandle, ModuleError> {
        self.middleware_manager.add_detecting_duplicates(middleware)
    }

    /// Add an already-shared middleware handle to the pipeline.
    ///
    /// The counterpart to [`Self::use_middleware`] for callers that keep their
    /// own reference (D-78).
    ///
    /// # Errors
    ///
    /// Returns [`ModuleError`] if the middleware's priority exceeds the
    /// allowed range.
    pub fn use_middleware_shared(
        &self,
        middleware: Arc<dyn Middleware>,
    ) -> Result<MiddlewareHandle, ModuleError> {
        self.middleware_manager.add_shared(middleware)
    }

    /// Remove a middleware by name.
    ///
    /// Removes the FIRST match in pipeline order. When the caller means one
    /// specific instance, use [`Self::remove_handle`] — that is the
    /// identity-based removal `Contract: APCore.remove` describes, which
    /// apcore-python and apcore-typescript get from comparing the object itself.
    pub fn remove(&self, name: &str) -> bool {
        self.middleware_manager.remove(name)
    }

    /// Remove exactly the middleware that [`Self::use_middleware`] returned
    /// `handle` for. Returns `false` if it is no longer registered.
    pub fn remove_handle(&self, handle: MiddlewareHandle) -> bool {
        self.middleware_manager.remove_handle(handle)
    }

    /// Remove a middleware by name (legacy alias).
    pub fn remove_middleware(&self, name: &str) -> bool {
        self.remove(name)
    }

    /// Validate module_id format before pipeline setup.
    ///
    /// Mirrors `apcore-python.Executor._validate_module_id` and
    /// `apcore-typescript.Executor.validateModuleId`. Fails fast with
    /// `InvalidInput` rather than letting the pipeline's module-lookup step
    /// produce a generic "not found" error for a malformed ID.
    fn validate_module_id(module_id: &str) -> Result<(), ModuleError> {
        if module_id.is_empty() || !module_id_pattern().is_match(module_id) {
            return Err(ModuleError::new(
                ErrorCode::InvalidModuleId,
                format!(
                    "Invalid module ID: '{}'. Must match pattern: {}",
                    module_id,
                    crate::registry::registry::MODULE_ID_PATTERN,
                ),
            ));
        }
        // `Contract: Executor.call` requires over-length IDs to be rejected
        // here, before the PipelineContext is built (D-75). The registry
        // enforces the same bound one step later; without this check a
        // 300-character well-formed ID reached the pipeline and came back as
        // MODULE_NOT_FOUND instead of INVALID_MODULE_ID.
        if module_id.len() > crate::registry::registry::MAX_MODULE_ID_LENGTH {
            return Err(ModuleError::new(
                ErrorCode::InvalidModuleId,
                format!(
                    "Module ID exceeds maximum length of {}: {}",
                    crate::registry::registry::MAX_MODULE_ID_LENGTH,
                    module_id.len()
                ),
            ));
        }
        Ok(())
    }

    /// Execute (call) a module by ID with the given inputs and context.
    ///
    /// Runs the fixed governed execution path.
    pub async fn call(
        &self,
        module_id: &str,
        inputs: serde_json::Value,
        ctx: Option<&Context<serde_json::Value>>,
        version_hint: Option<&str>,
    ) -> Result<serde_json::Value, ModuleError> {
        self.execute_call(module_id, inputs, ctx, version_hint)
            .await
            .map(|(output, _)| output)
    }

    async fn execute_call(
        &self,
        module_id: &str,
        inputs: Value,
        context: Option<&Context<Value>>,
        version_hint: Option<&str>,
    ) -> Result<(Value, PipelineTrace), ModuleError> {
        if let Err(err) = Self::validate_module_id(module_id) {
            let trace_id = context.map_or("", |c| c.trace_id.as_str());
            return Err(self
                .record_call_observation(module_id, trace_id, Err(err))
                .unwrap_err());
        }
        let mut parent = context.cloned().unwrap_or_else(Context::anonymous);
        parent.bind_executor(self.instance_handle())?;
        let settings = self.settings();
        let result = crate::governed::run_governed_call(
            &self.registry,
            &self.governed_config,
            &self.middleware_manager,
            settings.as_ref(),
            module_id,
            inputs,
            &parent,
            version_hint,
        )
        .await;
        let output = self.record_call_observation(module_id, &parent.trace_id, result)?;
        let mut trace = PipelineTrace::new(module_id.to_string(), "governed".to_string());
        trace.success = true;
        Ok((output, trace))
    }

    fn record_call_observation(
        &self,
        module_id: &str,
        trace_id: &str,
        result: Result<Value, ModuleError>,
    ) -> Result<Value, ModuleError> {
        match &result {
            Ok(_) => self
                .core_observers
                .notify(&crate::observer::ObservationEvent::new(
                    "executor.call_completed",
                    Some(module_id.to_string()),
                    serde_json::json!({ "trace_id": trace_id }),
                )),
            Err(err) => self
                .core_observers
                .notify(&crate::observer::ObservationEvent::new(
                    "executor.call_failed",
                    Some(module_id.to_string()),
                    serde_json::json!({
                        "error_code": err.wire_code(),
                        "trace_id": trace_id,
                    }),
                )),
        }
        result
    }

    /// Run governed preflight without invoking the target module.
    pub async fn validate(
        &self,
        module_id: &str,
        inputs: &serde_json::Value,
        ctx: Option<&Context<serde_json::Value>>,
    ) -> Result<PreflightResult, ModuleError> {
        // Sync finding A-D-010: validate() is a NON-THROWING preflight —
        // a malformed module_id MUST be reported as a failed check, not
        // bubble up as a `ModuleError`. apcore-python and apcore-typescript
        // return a structured PreflightResult with `valid=false` for the
        // module_id check; previously Rust used `?` on validate_module_id
        // which broke that contract for callers expecting validate() to
        // never throw on input-shape errors.
        if let Err(err) = Self::validate_module_id(module_id) {
            let check = PreflightCheckResult {
                check: "module_id".to_string(),
                passed: false,
                error: Some(err.to_dict()),
                warnings: vec![],
            };
            return Ok(PreflightResult {
                valid: false,
                checks: vec![check],
                requires_approval: false,
                predicted_changes: vec![],
            });
        }
        // D-103: no synthetic principal for a call that supplied none.
        let context = ctx
            .cloned()
            .unwrap_or_else(Context::<serde_json::Value>::anonymous);
        let settings = self.settings();
        Ok(crate::governed::run_governed_preflight(
            &self.registry,
            &self.governed_config,
            settings.as_ref(),
            module_id,
            inputs.clone(),
            &context,
            None,
        )
        .await)
    }

    /// Share this Executor and make it reachable from the contexts it binds.
    ///
    /// A module makes a nested call with the Executor running it
    /// (PROTOCOL_SPEC §5.7): `ctx.executor()` returns it, and passing `ctx` on
    /// propagates the call chain, identity, deadline and cancel token. That
    /// needs a shared Executor, and this is where one becomes shared.
    /// [`APCore`](crate::APCore) does this for the Executor it owns.
    #[must_use]
    pub fn into_shared(self) -> Arc<Self> {
        let shared = Arc::new(self);
        shared.enable_nested_calls();
        shared
    }

    /// Make an Executor already held in an `Arc` reachable from its contexts.
    ///
    /// The counterpart of [`Self::into_shared`] for a caller that built the
    /// `Arc` itself. Idempotent; an Executor can only live in one `Arc`.
    pub fn enable_nested_calls(self: &Arc<Self>) {
        let _ = self.instance_handle.executor.set(Arc::downgrade(self));
    }

    /// Incrementally stream the output of a governed invocation.
    pub fn stream<'a>(
        &'a self,
        module_id: &str,
        inputs: Value,
        ctx: Option<&Context<Value>>,
        version_hint: Option<&str>,
    ) -> Pin<Box<dyn Stream<Item = Result<Value, ModuleError>> + Send + 'a>> {
        let close_slot = crate::governed::new_stream_close_slot();
        let inner = self.stream_impl(
            module_id,
            inputs,
            ctx.cloned(),
            version_hint,
            None,
            Some(Arc::clone(&close_slot)),
        );
        Box::pin(crate::governed::GovernedPlainStream::new(inner, close_slot))
    }

    /// Stream an invocation with a separate completion result.
    ///
    /// Drive the returned chunks to exhaustion or call `close()` before
    /// awaiting the handle. Dropping the chunks also closes the invocation
    /// and signals its own cancellation scope.
    pub fn stream_with_completion<'a>(
        &'a self,
        module_id: &str,
        inputs: Value,
        ctx: Option<&Context<Value>>,
        version_hint: Option<&str>,
    ) -> (StreamChunks<'a>, StreamCompletionHandle) {
        let mut context = ctx.cloned().unwrap_or_else(Context::anonymous);
        let token = context
            .cancel_token
            .as_ref()
            .map_or_else(CancelToken::new, CancelToken::child);
        context.cancel_token = Some(token.clone());
        let (recorder, completion) = StreamRecorder::new(true, true);
        let close_slot = crate::governed::new_stream_close_slot();
        let close_slot_for_handler = Arc::clone(&close_slot);
        let stream = self.stream_impl(
            module_id,
            inputs,
            Some(context),
            version_hint,
            Some(recorder.clone()),
            Some(close_slot),
        );
        let chunks = StreamChunks::with_close_handler(
            stream,
            recorder,
            token,
            Box::new(move |rec, _tok| {
                crate::governed::finalize_closed_governed_stream(&close_slot_for_handler, rec);
            }),
        );
        (chunks, completion)
    }

    #[allow(clippy::too_many_lines)]
    fn stream_impl<'a>(
        &'a self,
        module_id: &str,
        inputs: Value,
        initial_context: Option<Context<Value>>,
        version_hint: Option<&str>,
        recorder: Option<StreamRecorder>,
        close_slot: Option<crate::governed::GovernedStreamCloseSlot>,
    ) -> Pin<Box<dyn Stream<Item = Result<Value, ModuleError>> + Send + 'a>> {
        // Capture by value so the returned Stream is `'a` (only borrowing &self).
        let module_id_owned = module_id.to_string();
        let version_hint_owned = version_hint.map(str::to_string);

        Box::pin(async_stream::try_stream! {
            // Fail fast for invalid module IDs before setting up any pipeline state.
            if let Err(err) = Self::validate_module_id(&module_id_owned) {
                let trace_id = initial_context.as_ref().map_or("", |c| c.trace_id.as_str());
                Err(self
                    .record_call_observation(&module_id_owned, trace_id, Err(err))
                    .unwrap_err())?;
            }

            {
                let mut context = initial_context.unwrap_or_else(Context::<Value>::anonymous);
                context.bind_executor(self.instance_handle())?;
                let settings = self.settings();
                let merge_depth = settings.max_merge_depth;
                let mut stream = crate::governed::run_governed_stream(
                    &self.registry,
                    &self.governed_config,
                    &self.middleware_manager,
                    settings,
                    module_id_owned.clone(),
                    inputs,
                    context,
                    version_hint_owned,
                    recorder.clone(),
                    close_slot,
                );
                let mut accumulated = Value::Object(serde_json::Map::new());
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(chunk) => {
                            if chunk.is_object() {
                                deep_merge_value(&mut accumulated, &chunk, 0, merge_depth);
                            }
                            yield chunk;
                        }
                        Err(err) => {
                            Err(err)?;
                            return;
                        }
                    }
                }
                if let Some(recorder) = recorder.as_ref() {
                    recorder.capture_if_missing(&accumulated);
                }
                return;
            }

        })
    }

    /// Get a reference to the executor's execution strategy.
    pub fn strategy(&self) -> &ExecutionStrategy {
        &self.strategy
    }

    /// Report modules whose approval declaration is not wired. The governed gate is mandatory.
    #[must_use]
    pub fn ungated_approval_modules(&self) -> Vec<String> {
        Vec::new()
    }

    /// Return what is actually gating this executor (PROTOCOL_SPEC 6.6.5).
    ///
    /// A **pure read**: it never enforces, warns, panics or mutates. What to do
    /// about an unprotected control surface belongs to the caller — a
    /// serve-time adapter may warn or refuse, a test may assert, a health
    /// endpoint may report. Putting the reaction here would make it
    /// unavoidable and untestable.
    ///
    /// Computed fresh on every call, so attaching an ACL or swapping the
    /// strategy is visible in the next one.
    #[must_use]
    pub fn governance_state(&self) -> GovernanceState {
        let governed = &self.governed_config;
        let all_ids = self.registry.list(None, None, Some(&["public", "hidden"]));
        let control_ids: Vec<&String> = all_ids
            .iter()
            .filter(|id| id.starts_with("system.control."))
            .collect();
        let read_modules_registered = all_ids.iter().any(|id| {
            id.starts_with("system.health.")
                || id.starts_with("system.usage.")
                || id.starts_with("system.manifest.")
        });
        let all_control_modules_require_approval = !control_ids.is_empty()
            && control_ids.iter().all(|id| {
                self.registry
                    .governance_annotations(id)
                    .is_some_and(|a| a.requires_approval)
            });
        let acl_configured = governed.authorizer.is_some();
        let approval_handler_configured = governed.approval_handler.is_some();
        let unprotected_control_surface =
            !control_ids.is_empty() && !acl_configured && !all_control_modules_require_approval;
        GovernanceState {
            control_modules_registered: !control_ids.is_empty(),
            read_modules_registered,
            acl_configured,
            builtin_acl_gate_wired: true,
            approval_handler_configured,
            builtin_approval_gate_wired: true,
            policy_strict: true,
            all_control_modules_require_approval,
            unprotected_control_surface,
            governed_assembly: true,
        }
    }

    /// Return structured info about the configured pipeline.
    ///
    /// Returns a [`StrategyInfo`] describing the strategy name, step count,
    /// step names, and auto-generated description. This matches the spec and
    /// aligns with the Python and TypeScript SDK return types.
    ///
    /// Use `.to_string()` on the result for a human-readable summary.
    pub fn describe_pipeline(&self) -> StrategyInfo {
        self.strategy.info()
    }

    /// Strategy summary for this executor's configured pipeline.
    pub fn list_strategies(&self) -> Vec<StrategyInfo> {
        vec![self.describe_pipeline()]
    }

    /// Execute a governed call and return its trace descriptor.
    pub async fn call_with_trace(
        &self,
        module_id: &str,
        inputs: Value,
        ctx: Option<&Context<Value>>,
        version_hint: Option<&str>,
        strategy: Option<&ExecutionStrategy>,
    ) -> Result<(Value, PipelineTrace), ModuleError> {
        if strategy.is_some() {
            return Err(ModuleError::new(
                ErrorCode::PipelineConfigurationError,
                "Governed calls do not accept a strategy override",
            ));
        }
        self.execute_call(module_id, inputs, ctx, version_hint)
            .await
    }

    /// Snapshot of the typed execution settings for one invocation.
    #[must_use]
    pub fn settings(&self) -> Arc<ExecutorSettings> {
        Arc::new(self.settings.read().clone())
    }

    /// Apply an in-memory settings update.
    ///
    /// Unknown paths are ignored so host layers can share one update entry
    /// point for both execution settings and their own namespaces.
    ///
    /// # Errors
    ///
    /// Returns a configuration error when a known key has an invalid value.
    pub fn update_setting(&self, path: &str, value: &Value) -> Result<(), ModuleError> {
        self.settings.write().apply(path, value)
    }

    /// Type-erased Executor identity handle.
    ///
    /// Returned as `Arc<dyn Any + Send + Sync>` because `Context::executor` is
    /// non-generic over the Executor type. Two Executors are considered the
    /// same instance iff the underlying `Arc`s point to the same allocation
    /// (`Arc::ptr_eq`). The pointed-to payload is opaque to callers — only
    /// the identity matters.
    ///
    /// Marked `doc(hidden)` because it exists to support binding-aware
    /// integrations (e.g. test fixtures, distributed runtimes injecting a
    /// pre-bound Context); application code SHOULD let the Executor bind
    /// itself implicitly at pipeline entry instead.
    #[doc(hidden)]
    #[must_use]
    pub fn instance_handle(&self) -> Arc<dyn std::any::Any + Send + Sync> {
        // Coerce `Arc<()>` → `Arc<dyn Any + Send + Sync>` via the implicit
        // unsized cast performed by `let` annotation; this preserves identity
        // because `Arc::clone` increments the same strong-count.
        let h: Arc<dyn std::any::Any + Send + Sync> = self.instance_handle.clone();
        h
    }

    /// Add a before middleware.
    pub fn use_before(
        &self,
        middleware: Box<dyn BeforeMiddleware>,
    ) -> Result<MiddlewareHandle, ModuleError> {
        self.middleware_manager
            .add(Box::new(BoxedBeforeMiddlewareAdapter(middleware)))
    }

    /// Add an after middleware.
    pub fn use_after(
        &self,
        middleware: Box<dyn AfterMiddleware>,
    ) -> Result<MiddlewareHandle, ModuleError> {
        self.middleware_manager
            .add(Box::new(BoxedAfterMiddlewareAdapter(middleware)))
    }
}

// These boxed adapters wrap `Box<dyn BeforeMiddleware>` / `Box<dyn AfterMiddleware>`
// (unsized trait objects) into the full `Middleware` trait. They are private to
// this module because they are only needed by `Executor::use_before` /
// `Executor::use_after`.

/// Wraps a boxed BeforeMiddleware into a full Middleware trait object.
struct BoxedBeforeMiddlewareAdapter(Box<dyn BeforeMiddleware>);

impl std::fmt::Debug for BoxedBeforeMiddlewareAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoxedBeforeMiddlewareAdapter")
            .field("name", &self.0.name())
            .finish()
    }
}

#[async_trait::async_trait]
impl Middleware for BoxedBeforeMiddlewareAdapter {
    fn name(&self) -> &str {
        self.0.name()
    }

    async fn before(
        &self,
        module_id: &str,
        inputs: serde_json::Value,
        ctx: &Context<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, ModuleError> {
        self.0.before(module_id, inputs, ctx).await
    }

    async fn after(
        &self,
        _module_id: &str,
        _inputs: serde_json::Value,
        _output: serde_json::Value,
        _ctx: &Context<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, ModuleError> {
        Ok(None)
    }

    async fn on_error(
        &self,
        _module_id: &str,
        _inputs: serde_json::Value,
        _error: &ModuleError,
        _ctx: &Context<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, ModuleError> {
        Ok(None)
    }
}

/// Wraps a boxed AfterMiddleware into a full Middleware trait object.
struct BoxedAfterMiddlewareAdapter(Box<dyn AfterMiddleware>);

impl std::fmt::Debug for BoxedAfterMiddlewareAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoxedAfterMiddlewareAdapter")
            .field("name", &self.0.name())
            .finish()
    }
}

#[async_trait::async_trait]
impl Middleware for BoxedAfterMiddlewareAdapter {
    fn name(&self) -> &str {
        self.0.name()
    }

    async fn before(
        &self,
        _module_id: &str,
        _inputs: serde_json::Value,
        _ctx: &Context<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, ModuleError> {
        Ok(None)
    }

    async fn after(
        &self,
        module_id: &str,
        inputs: serde_json::Value,
        output: serde_json::Value,
        ctx: &Context<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, ModuleError> {
        self.0.after(module_id, inputs, output, ctx).await
    }

    async fn on_error(
        &self,
        _module_id: &str,
        _inputs: serde_json::Value,
        _error: &ModuleError,
        _ctx: &Context<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, ModuleError> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Context;
    use crate::errors::ErrorCode;
    use crate::module::{Module, ModuleAnnotations};
    use crate::registry::registry::{ModuleDescriptor, Registry};
    use async_trait::async_trait;
    use serde_json::json;

    // ── Mock module ──────────────────────────────────────────────────

    struct MockModule {
        input_schema: Value,
        output_schema: Value,
        output: Value,
    }

    impl MockModule {
        fn new(input_schema: Value, output_schema: Value, output: Value) -> Self {
            Self {
                input_schema,
                output_schema,
                output,
            }
        }

        fn echo() -> Self {
            Self::new(json!({}), json!({}), json!({"ok": true}))
        }
    }

    #[async_trait]
    impl Module for MockModule {
        fn input_schema(&self) -> Value {
            self.input_schema.clone()
        }
        fn output_schema(&self) -> Value {
            self.output_schema.clone()
        }
        fn description(&self) -> &'static str {
            "mock module"
        }
        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, ModuleError> {
            Ok(self.output.clone())
        }
    }

    // ── Helper: build executor with a registered module ──────────────

    /// Wraps a test module so its LIVE `annotations()` reports the declared
    /// governance values. `BuiltinApprovalGate` and `validate()` both read
    /// `module.annotations()` (PROTOCOL_SPEC §7.4 Step 5), so putting the
    /// annotations only on the descriptor would declare nothing they consult.
    struct AnnotatedModule<M: Module> {
        inner: M,
        annotations: ModuleAnnotations,
    }

    #[async_trait]
    impl<M: Module> Module for AnnotatedModule<M> {
        fn input_schema(&self) -> Value {
            self.inner.input_schema()
        }
        fn output_schema(&self) -> Value {
            self.inner.output_schema()
        }
        fn description(&self) -> &str {
            self.inner.description()
        }
        fn annotations(&self) -> ModuleAnnotations {
            self.annotations.clone()
        }
        async fn execute(&self, inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
            self.inner.execute(inputs, ctx).await
        }
    }

    fn build_executor_with_module<M: Module + 'static>(
        module: M,
        annotations: ModuleAnnotations,
    ) -> Executor {
        let registry = Registry::new();
        let module = AnnotatedModule {
            inner: module,
            annotations: annotations.clone(),
        };
        let descriptor = ModuleDescriptor {
            module_id: "test_mod".to_string(),
            name: None,
            description: module.description().to_string(),
            documentation: None,
            input_schema: module.input_schema(),
            output_schema: module.output_schema(),
            version: "1.0.0".to_string(),
            tags: vec![],
            annotations: Some(annotations),
            examples: vec![],
            metadata: std::collections::HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };
        registry
            .register("test_mod", Box::new(module), descriptor)
            .unwrap();
        Executor::new_default(registry)
    }

    // ═══════════════════════════════════════════════════════════════════
    // deep_merge depth cap (sync STREAM-001)
    // ═══════════════════════════════════════════════════════════════════

    /// Build a chain of N nested objects: {"a": {"a": {"a": {... value}}}}.
    fn build_nested(depth: usize, leaf_key: &str, leaf_val: &serde_json::Value) -> Value {
        let mut current = serde_json::json!({ leaf_key: leaf_val });
        for _ in 0..depth {
            current = serde_json::json!({ "a": current });
        }
        current
    }

    #[test]
    fn test_deep_merge_depth_cap_is_32_aligned_with_python_typescript() {
        // Confirm constant value matches spec (sync STREAM-001).
        assert_eq!(DEEP_MERGE_MAX_DEPTH, 32);
    }

    #[test]
    fn test_deep_merge_caps_recursion_at_max_depth() {
        // Two chunks, each 33 levels deep, with conflicting leaves. Once the
        // merge crosses DEEP_MERGE_MAX_DEPTH (32), the second chunk's value
        // replaces the first wholesale instead of recursing further. This
        // guarantees no stack overflow on adversarial inputs.
        let chunk_a = build_nested(33, "x", &serde_json::json!(1));
        let chunk_b = build_nested(33, "y", &serde_json::json!(2));
        // Should not stack-overflow; the deeper merge replaces rather than recurses.
        let merged = deep_merge_chunks(&[chunk_a, chunk_b]);
        // Walking 32 levels of "a" should still yield an object (the cap node).
        let mut cursor = &merged;
        for _ in 0..32 {
            cursor = cursor.get("a").expect("nested 'a' should exist within cap");
        }
        // At/above the cap, the second chunk replaces the first verbatim, so
        // the leaf key from chunk_b dominates.
        let inner_str = cursor.to_string();
        assert!(
            inner_str.contains("\"y\""),
            "at depth >= cap, the later chunk should fully replace the earlier one; got {inner_str}"
        );
    }

    // ═══════════════════════════════════════════════════════════════════
    // validate_against_schema
    // ═══════════════════════════════════════════════════════════════════

    #[test]
    fn test_validate_against_schema_valid_input_passes() {
        let schema = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"}
            },
            "required": ["name"]
        });
        let value = json!({"name": "Alice"});
        assert!(validate_against_schema(&value, &schema, "Input").is_ok());
    }

    #[test]
    fn test_validate_against_schema_invalid_input_returns_error_with_details() {
        let schema = json!({
            "type": "object",
            "properties": {
                "age": {"type": "integer"}
            },
            "required": ["age"]
        });
        let value = json!({"age": "not-a-number"});
        let err = validate_against_schema(&value, &schema, "Input").unwrap_err();
        assert_eq!(err.code, ErrorCode::SchemaValidationError);
        let detail = &err.to_dict()["details"]["errors"][0];
        assert_eq!(detail["path"], "/age");
        assert_eq!(detail["keyword"], "type");
        assert_eq!(detail["message"], "value is not of type \"integer\"");
    }

    #[test]
    fn test_validate_against_schema_null_schema_skips() {
        let value = json!({"anything": 123});
        assert!(validate_against_schema(&value, &Value::Null, "Input").is_ok());
    }

    #[test]
    fn test_validate_against_schema_empty_object_schema_skips() {
        let value = json!({"anything": 123});
        assert!(validate_against_schema(&value, &json!({}), "Input").is_ok());
    }

    // ═══════════════════════════════════════════════════════════════════
    // redact_sensitive
    // ═══════════════════════════════════════════════════════════════════

    #[test]
    fn configured_capture_uses_the_same_key_rules_as_structured_logging() {
        let input = json!({"_secret_example": "placeholder", "display_name": "example"});
        let rules = RedactionConfig::builder()
            .sensitive_keys(["display_name"])
            .build();

        let mut logged = input.clone();
        rules.redact(&mut logged);
        assert_eq!(
            logged,
            json!({"_secret_example": "placeholder", "display_name": REDACTED_VALUE})
        );
        assert_eq!(
            redact_sensitive_with(&input, &Value::Null, Some(&rules)),
            logged
        );
        assert_eq!(
            redact_sensitive_with(&input, &Value::Null, None)["_secret_example"],
            REDACTED_VALUE
        );
    }

    #[test]
    fn test_redact_sensitive_preserves_object_root_with_sensitive_ref_and_composition() {
        let data = json!({"public":"visible","nested":{"private":"canary"}});
        let schema = json!({"x-sensitive":true,"$ref":"#/$defs/root", "$defs":{"root":{
            "x-sensitive":true,"allOf":[{"properties":{"nested":{"x-sensitive":true}}}]}}});
        let expected = json!({"public":"visible","nested":REDACTED_VALUE});
        assert_eq!(redact_sensitive(&data, &schema), expected);
        assert_eq!(redact_sensitive_with(&data, &schema, None), expected);
        assert_eq!(data["nested"]["private"], "canary");
    }

    #[test]
    fn test_redact_sensitive_ignores_prefix_items_in_legacy_dialects() {
        for dialect in [
            "http://json-schema.org/draft-07/schema#",
            "https://json-schema.org/draft/2019-09/schema",
        ] {
            let schema = json!({"$schema":dialect,"properties":{"rows":{"items":{
                "prefixItems":[{"type":"string"}], "items":{"x-sensitive":true}}}}});
            assert_eq!(
                redact_sensitive(&json!({"rows":[["canary","canary"]]}), &schema),
                json!({"rows":[[REDACTED_VALUE,REDACTED_VALUE]]})
            );
        }
    }

    #[test]
    fn test_redact_sensitive_ignores_unknown_schema_keyword_anchor_shadows() {
        for keyword in ["definitions", "dependencies"] {
            let mut schema = json!({"properties":{"schemaField":{"$anchor":"private","x-sensitive":true},
                "value":{"$ref":"#private"}}});
            schema[keyword] = json!({"opaque":{"$anchor":"private","x-sensitive":false}});
            assert_eq!(
                redact_sensitive(&json!({"value":"canary"}), &schema),
                json!({"value":REDACTED_VALUE})
            );
        }
    }

    #[test]
    fn test_redact_sensitive_resolves_refs_and_escaped_pointers() {
        let schema = json!({"$defs":{
            "Secret/Value~":{"x-sensitive":true}, "Space Name":{"x-sensitive":true}},
            "properties":{"token":{"$ref":"#/$defs/Secret~1Value~0"},
                "encoded":{"$ref":"#/$defs/Space%20Name"}, "public":{"type":"string"}}});
        let data = json!({"token":"private","encoded":"private","public":"visible"});
        let original_schema = schema.clone();
        let result = redact_sensitive(&data, &schema);
        assert_eq!(result["token"], REDACTED_VALUE);
        assert_eq!(result["encoded"], REDACTED_VALUE);
        assert_eq!(result["public"], "visible");
        assert_eq!(data["token"], "private");
        assert_eq!(schema, original_schema);
    }

    #[test]
    fn test_redact_sensitive_resolves_anchors_root_ids_and_siblings() {
        let schema = json!({"$id":"https://local.example/schema", "$defs":{
            "Secret":{"$anchor":"secret","x-sensitive":true}}, "properties":{
            "anchor":{"$ref":"#secret"}, "absolute":{"$ref":"https://local.example/schema#secret"},
            "sibling":{"$ref":"#/$defs/Missing","x-sensitive":true},
            "external":{"$ref":"file:///unavailable/schema"}}});
        let data = json!({"anchor":"private","absolute":"private","sibling":"private","external":"visible"});
        let result = redact_sensitive(&data, &schema);
        for name in ["anchor", "absolute", "sibling"] {
            assert_eq!(result[name], REDACTED_VALUE);
        }
        assert_eq!(result["external"], "visible");
    }

    #[test]
    fn test_redact_sensitive_handles_recursive_refs_and_compositions() {
        let schema = json!({"$ref":"#/$defs/Node", "$defs":{
            "Secret":{"x-sensitive":true},
            "LoopA":{"$ref":"#/$defs/LoopB"},
            "LoopB":{"anyOf":[{"$ref":"#/$defs/LoopA"},{"x-sensitive":true}]},
            "Node":{"allOf":[{"properties":{"token":{"$ref":"#/$defs/Secret"}}},
                {"properties":{"child":{"$ref":"#/$defs/Node"},"loop":{"$ref":"#/$defs/LoopA"}}}]}}});
        let data = json!({"token":"private","child":{"token":"nested","child":null},"loop":"private","public":"visible"});
        let result = redact_sensitive(&data, &schema);
        assert_eq!(result["token"], REDACTED_VALUE);
        assert_eq!(result["child"]["token"], REDACTED_VALUE);
        assert!(result["child"]["child"].is_null());
        assert_eq!(result["loop"], REDACTED_VALUE);
        assert_eq!(result["public"], "visible");
    }

    #[test]
    fn test_redact_sensitive_handles_referenced_root_arrays_and_scalars() {
        let schema =
            json!({"$defs":{"Secret":{"x-sensitive":true}},"items":{"$ref":"#/$defs/Secret"}});
        assert_eq!(
            redact_sensitive(&json!(["private", null]), &schema),
            json!([REDACTED_VALUE, null])
        );
        let schema = json!({"$defs":{"Secret":{"x-sensitive":true}},"$ref":"#/$defs/Secret"});
        assert_eq!(
            redact_sensitive(&json!("private"), &schema),
            json!(REDACTED_VALUE)
        );
        assert!(redact_sensitive(&Value::Null, &schema).is_null());
        assert_eq!(
            redact_sensitive(
                &json!([{"_secret_token":"private","public":"visible"}]),
                &json!({})
            ),
            json!([{"_secret_token":REDACTED_VALUE,"public":"visible"}])
        );
    }

    #[test]
    fn test_redact_sensitive_with_refs_preserves_configured_rules() {
        let schema = json!({"$defs":{"Credentials":{"properties":{"token":{"x-sensitive":true}}}},
            "properties":{"profile":{"$ref":"#/$defs/Credentials"}}});
        let data = json!({"profile":{"token":"private"},"password":"configured","_secret_other":"prefix","public":"visible"});
        let result = redact_sensitive_with(&data, &schema, None);
        assert_eq!(result["profile"]["token"], REDACTED_VALUE);
        assert_eq!(result["password"], REDACTED_VALUE);
        assert_eq!(result["_secret_other"], REDACTED_VALUE);
        assert_eq!(result["public"], "visible");
        assert_eq!(data["profile"]["token"], "private");
    }

    #[test]
    fn test_redact_sensitive_resolves_embedded_resource_ids() {
        let schema = json!({"$id":"https://example.test/root", "$defs":{
            "child":{"$id":"child","$anchor":"secret","type":"object",
                "$defs":{"Sensitive":{"type":"string","x-sensitive":true}},
                "properties":{"value":{"$ref":"#/$defs/Sensitive"}}}},
            "properties":{"payload":{"$ref":"child#secret"}}});
        let data = json!({"payload":{"value":"scope-canary"},"public":"visible"});
        let result = redact_sensitive(&data, &schema);
        assert_eq!(result["payload"]["value"], REDACTED_VALUE);
        assert_eq!(result["public"], "visible");
        assert_eq!(data["payload"]["value"], "scope-canary");
    }

    #[test]
    fn test_redact_sensitive_keeps_embedded_anchor_scopes_distinct() {
        let schema = json!({"$id":"https://example.test/root", "$defs":{
            "first":{"$id":"one", "$anchor":"same", "$defs":{"Secret":{"x-sensitive":true}},
                "properties":{"value":{"$ref":"#/$defs/Secret"}}},
            "second":{"$id":"nested/two", "$anchor":"same", "properties":{"value":{"type":"string"}}}},
            "properties":{"first":{"$ref":"one#same"},"second":{"$ref":"nested/two#same"}},
            "default":{"$id":"one","$anchor":"same","$ref":"https://unavailable.invalid/data"}});
        let result = redact_sensitive(
            &json!({"first":{"value":"private"},"second":{"value":"visible"}}),
            &schema,
        );
        assert_eq!(result["first"]["value"], REDACTED_VALUE);
        assert_eq!(result["second"]["value"], "visible");
    }

    #[test]
    fn test_redact_sensitive_resolves_modern_positional_and_tail_refs() {
        let schema = json!({"$schema":"https://json-schema.org/draft/2020-12/schema",
            "$defs":{"Sensitive":{"type":"string","x-sensitive":true}},
            "properties":{"values":{"type":"array","prefixItems":[{"$ref":"#/$defs/Sensitive"},{"type":"string"}],
                "items":{"$ref":"#/$defs/Sensitive"}}}});
        let data = json!({"values":["position-canary","visible","tail-canary"]});
        let original_schema = schema.clone();
        assert_eq!(
            redact_sensitive(&data, &schema),
            json!({"values":[REDACTED_VALUE,"visible",REDACTED_VALUE]})
        );
        assert_eq!(data["values"][0], "position-canary");
        assert_eq!(schema, original_schema);
    }

    #[test]
    fn test_redact_sensitive_resolves_legacy_tuple_and_additional_refs() {
        let schema = json!({"$schema":"http://json-schema.org/draft-07/schema#",
            "definitions":{"Sensitive":{"type":"string","x-sensitive":true}},
            "properties":{"values":{"type":"array","items":[{"$ref":"#/definitions/Sensitive"},{"type":"string"}],
                "additionalItems":{"$ref":"#/definitions/Sensitive"}}}});
        let data = json!({"values":["position-canary","visible","tail-canary"]});
        let original_schema = schema.clone();
        assert_eq!(
            redact_sensitive(&data, &schema),
            json!({"values":[REDACTED_VALUE,"visible",REDACTED_VALUE]})
        );
        assert_eq!(data["values"][0], "position-canary");
        assert_eq!(schema, original_schema);
    }

    #[test]
    fn test_redact_sensitive_basic_field() {
        let schema = json!({
            "properties": {
                "password": {"type": "string", "x-sensitive": true},
                "username": {"type": "string"}
            }
        });
        let data = json!({"password": "s3cret", "username": "alice"});
        let result = redact_sensitive(&data, &schema);
        assert_eq!(result["password"], REDACTED_VALUE);
        assert_eq!(result["username"], "alice");
    }

    #[test]
    fn test_redact_sensitive_nested_object() {
        let schema = json!({
            "properties": {
                "credentials": {
                    "type": "object",
                    "properties": {
                        "token": {"type": "string", "x-sensitive": true},
                        "scope": {"type": "string"}
                    }
                }
            }
        });
        let data = json!({"credentials": {"token": "abc123", "scope": "read"}});
        let result = redact_sensitive(&data, &schema);
        assert_eq!(result["credentials"]["token"], REDACTED_VALUE);
        assert_eq!(result["credentials"]["scope"], "read");
    }

    #[test]
    fn test_redact_sensitive_array_items() {
        let schema = json!({
            "properties": {
                "tokens": {
                    "type": "array",
                    "items": {"type": "string", "x-sensitive": true}
                }
            }
        });
        let data = json!({"tokens": ["a", "b", "c"]});
        let result = redact_sensitive(&data, &schema);
        let arr = result["tokens"].as_array().unwrap();
        for item in arr {
            assert_eq!(item, REDACTED_VALUE);
        }
    }

    #[test]
    fn test_redact_sensitive_secret_prefix_keys() {
        let schema = json!({});
        let data = json!({
            "_secret_api_key": "key123",
            "public_field": "visible"
        });
        let result = redact_sensitive(&data, &schema);
        assert_eq!(result["_secret_api_key"], REDACTED_VALUE);
        assert_eq!(result["public_field"], "visible");
    }

    #[test]
    fn test_redact_secret_prefix_recurses_into_arrays() {
        // A-D-003: the _secret_ prefix walk must recurse into ARRAY elements,
        // not only objects — mirroring apcore-python `_redact_in_list`.
        let schema = json!({});
        let data = json!({
            "items": [
                { "_secret_api_key": "k", "name": "ok" },
                { "nested": { "_secret_token": "t" } }
            ]
        });
        let result = redact_sensitive(&data, &schema);
        let arr = result["items"].as_array().unwrap();
        assert_eq!(arr[0]["_secret_api_key"], REDACTED_VALUE);
        assert_eq!(arr[0]["name"], "ok");
        assert_eq!(arr[1]["nested"]["_secret_token"], REDACTED_VALUE);
    }

    #[test]
    fn test_redact_secret_prefix_recurses_into_nested_arrays() {
        // Arrays nested inside arrays must also be traversed.
        let schema = json!({});
        let data = json!({ "outer": [[{ "_secret_x": "v" }]] });
        let result = redact_sensitive(&data, &schema);
        assert_eq!(result["outer"][0][0]["_secret_x"], REDACTED_VALUE);
    }

    #[test]
    fn test_redact_sensitive_null_values_preserved() {
        let schema = json!({
            "properties": {
                "password": {"type": "string", "x-sensitive": true}
            }
        });
        let data = json!({"password": null});
        let result = redact_sensitive(&data, &schema);
        assert!(result["password"].is_null());
    }

    #[test]
    fn test_redact_sensitive_no_schema_no_redaction() {
        let data = json!({"password": "s3cret"});
        let result = redact_sensitive(&data, &Value::Null);
        assert_eq!(result, data);
    }

    // ═══════════════════════════════════════════════════════════════════
    // _approval_token Phase B
    // ═══════════════════════════════════════════════════════════════════

    #[tokio::test]
    async fn default_executor_has_no_implicit_authority() {
        let executor = build_executor_with_module(MockModule::echo(), ModuleAnnotations::default());
        assert!(executor.governance_state().governed_assembly);
        assert!(executor
            .call("test_mod", json!({}), None, None)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn explicit_local_authority_still_requires_a_configured_approval_handler() {
        let executor = build_executor_with_module(
            MockModule::echo(),
            ModuleAnnotations {
                requires_approval: true,
                ..Default::default()
            },
        );
        let mut governance = crate::governed::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(crate::AllowAllAuthorizer));
        governance.audit_sink = Some(Arc::new(crate::NoopAuditSink));
        let executor = executor.with_governed(governance);
        let error = executor
            .call("test_mod", json!({}), None, None)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::ApprovalDenied);
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn update_setting_changes_the_next_invocation_snapshot() {
        let executor = Executor::new_default(Arc::new(Registry::new()));
        executor
            .update_setting("executor.default_timeout", &serde_json::json!(42))
            .expect("valid timeout");
        executor
            .update_setting("stream.max_merge_depth", &serde_json::json!(4))
            .expect("valid merge depth");
        let snapshot = executor.settings();
        assert_eq!(snapshot.default_timeout, 42);
        assert_eq!(snapshot.max_merge_depth, 4);
    }

    #[test]
    fn update_setting_rejects_invalid_values() {
        let executor = Executor::new_default(Arc::new(Registry::new()));
        assert!(executor
            .update_setting("stream.max_merge_depth", &serde_json::json!(0))
            .is_err());
        assert!(executor
            .update_setting("executor.max_call_depth", &serde_json::json!("deep"))
            .is_err());
    }
}
