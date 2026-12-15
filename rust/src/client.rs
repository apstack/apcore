// APCore Protocol — Client
// Spec reference: APCore client entry point

use std::sync::Arc;

use serde_json::Value;

use crate::approval::ApprovalHandler;
use crate::context::Context;
use crate::decorator::typed_async_handler;
use crate::decorator::FunctionModule;
use crate::errors::{ErrorCode, ModuleError};
use crate::executor::Executor;
use crate::lifecycle::{LifecycleOperation, ShutdownOptions, UnregisterOptions};
use crate::module::ModuleAnnotations;
use crate::policy::ExecutionPolicy;
use crate::registry::registry::{ModuleDescriptor, Registry, DEFAULT_MODULE_VERSION};
use crate::resources::{AdmissionGuard, OutcomeObserver, ResourceFactory, UnitOfWorkFactory};

/// Options for [`APCore::from_options`].
///
/// When [`Self::executor`] is `Some`, that preassembled executor is used as-is
/// and all other assembly options are ignored; prefer [`APCore::try_from_options`]
/// to reject conflicting combinations. Without an explicit executor, the client
/// behaves like the zero-config local assembly unless an `authorizer` or
/// `audit_sink` is supplied: `local_zero_config` defaults to
/// `authorizer.is_none()` and `audit_disabled` defaults to `audit_sink.is_none()`.
#[derive(Default)]
pub struct APCoreOptions {
    pub registry: Option<Registry>,
    pub executor: Option<Executor>,
    /// Two-phase Authorizer for the Executor built by the client.
    pub authorizer: Option<Arc<dyn crate::authorizer::Authorizer>>,
    /// Unified 0.35 approval handler for the Executor built by the client.
    pub approval_handler: Option<Arc<dyn ApprovalHandler>>,
    /// Unified audit sink for the Executor built by the client.
    pub audit_sink: Option<Arc<dyn crate::audit::AuditSink>>,
    /// Audit failure policy (defaults to fail-closed when a sink is configured).
    pub audit_failure_policy: Option<crate::audit::AuditFailurePolicy>,
    /// Execution policy for the Executor built by the client.
    pub policy: Option<ExecutionPolicy>,
    /// Injectable clock for the Executor built by the client.
    pub clock: Option<Arc<dyn crate::clock::Clock>>,
    /// Declared pure input normalizers (Step 4).
    pub normalizers: Vec<crate::governed::InputNormalizer>,
    /// Override local zero-config mode; defaults to `true` when no authorizer is set.
    pub local_zero_config: Option<bool>,
    /// Override audit-disabled mode; defaults to `true` when no audit sink is set.
    pub audit_disabled: Option<bool>,
    pub admission_guards: Vec<Arc<dyn AdmissionGuard>>,
    pub resource_factories: Vec<Arc<dyn ResourceFactory>>,
    pub unit_of_work_factory: Option<Arc<dyn UnitOfWorkFactory>>,
    pub outcome_observers: Vec<Arc<dyn OutcomeObserver>>,
    pub approval_audit_coordinator:
        Option<Arc<dyn crate::approval_scope::ApprovalAuditCoordinator>>,
}

/// Options for [`APCore::in_memory_governed`].
///
/// Constructs a pure-memory governed `APCore` client with zero filesystem
/// discovery, zero config-file parsing, and zero system-module coupling.
#[derive(Default)]
pub struct GovernedClientOptions {
    pub registry: Option<Registry>,
    pub governed_config: crate::governed::GovernedConfig,
}

/// Optional module metadata for [`APCore::typed_module`].
#[derive(Default)]
pub struct TypedModuleOptions {
    pub documentation: Option<String>,
    pub tags: Vec<String>,
    pub version: Option<String>,
    pub metadata: Option<std::collections::HashMap<String, Value>>,
    pub examples: Vec<crate::module::ModuleExample>,
    pub display: Option<Value>,
}

/// Main entry point for interacting with the `APCore` system.
pub struct APCore {
    /// Shared so a module this client runs can reach it for a nested call
    /// through `ctx.executor()`.
    executor: Arc<Executor>,
    registry: Arc<Registry>,
}

impl std::fmt::Debug for APCore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("APCore")
            .field("executor", &"<Executor>")
            .field("registry", &self.registry)
            .finish()
    }
}

impl Default for APCore {
    fn default() -> Self {
        Self::new()
    }
}

impl APCore {
    /// Create a zero-config local single-principal client (0.35 PG-01).
    ///
    /// Performs zero implicit ACL, Identity, or AuditSink construction
    /// (`audit_status = disabled`, `audit_id = None`).
    pub fn new() -> Self {
        Self::local()
    }

    /// Explicit local single-principal client (equivalent to [`Self::new`]).
    #[must_use]
    pub fn local() -> Self {
        let mut cfg = crate::governed::GovernedConfig::default();
        cfg.local_zero_config = true;
        cfg.audit_disabled = true;
        Self::in_memory_governed(GovernedClientOptions {
            governed_config: cfg,
            ..GovernedClientOptions::default()
        })
    }

    /// Structured 0.35 invocation entry returning a five-dimension [`crate::outcome::InvocationOutcome`].
    pub async fn invoke(
        &self,
        module_id: &str,
        inputs: Value,
        ctx: Option<&Context<Value>>,
        version_hint: Option<&str>,
    ) -> crate::outcome::InvocationOutcome<Value> {
        self.executor
            .invoke(module_id, inputs, ctx, version_hint)
            .await
    }

    /// Structured 0.35 invocation entry with an optional logical `invocation_id` (shared across retries).
    pub async fn invoke_with_id(
        &self,
        module_id: &str,
        inputs: Value,
        ctx: Option<&Context<Value>>,
        version_hint: Option<&str>,
        invocation_id: Option<&str>,
    ) -> crate::outcome::InvocationOutcome<Value> {
        self.executor
            .invoke_with_id(module_id, inputs, ctx, version_hint, invocation_id)
            .await
    }

    /// Assemble a client from an empty registry and in-memory defaults.
    /// File discovery and config-driven integrations are skipped during startup.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::local()
    }

    /// Assemble a pure-memory governed client (0.35 Core Decoupling).
    ///
    /// Performs zero filesystem discovery, zero config-file parsing, and zero
    /// system-module registration.
    #[must_use]
    pub fn in_memory_governed(options: GovernedClientOptions) -> Self {
        let GovernedClientOptions {
            registry,
            governed_config,
        } = options;
        let registry = Arc::new(registry.unwrap_or_default());
        let executor = Executor::in_memory_governed(Arc::clone(&registry), governed_config);
        Self::with_executor(executor)
    }

    /// Assemble a client from an executor supplied by its host.
    #[must_use]
    pub fn with_executor(executor: Executor) -> Self {
        let registry = Arc::clone(&executor.registry);
        Self {
            executor: executor.into_shared(),
            registry,
        }
    }

    /// Assemble a client from explicit in-memory options.
    ///
    /// If `options.executor` is `Some`, it is adopted as-is and the remaining
    /// assembly options are ignored (see [`Self::try_from_options`] for a
    /// validating variant).
    #[must_use]
    pub fn from_options(options: APCoreOptions) -> Self {
        let APCoreOptions {
            registry,
            executor,
            authorizer,
            approval_handler,
            audit_sink,
            audit_failure_policy,
            policy,
            clock,
            normalizers,
            local_zero_config,
            audit_disabled,
            admission_guards,
            resource_factories,
            unit_of_work_factory,
            outcome_observers,
            approval_audit_coordinator,
        } = options;
        if let Some(executor) = executor {
            return Self::with_executor(executor);
        }
        let has_authorizer = authorizer.is_some();
        let has_audit_sink = audit_sink.is_some();
        let mut governed_config = crate::governed::GovernedConfig::default();
        governed_config.authorizer = authorizer;
        governed_config.audit_sink = audit_sink;
        if let Some(policy) = audit_failure_policy {
            governed_config.audit_failure_policy = policy;
        }
        governed_config.policy = policy.map(Arc::new);
        governed_config.clock = clock;
        governed_config.normalizers = normalizers;
        governed_config.local_zero_config = local_zero_config.unwrap_or(!has_authorizer);
        governed_config.audit_disabled = audit_disabled.unwrap_or(!has_audit_sink);
        governed_config.approval_handler = approval_handler;
        governed_config.admission_guards = admission_guards;
        governed_config.resource_factories = resource_factories;
        governed_config.unit_of_work_factory = unit_of_work_factory;
        governed_config.outcome_observers = outcome_observers;
        governed_config.approval_audit_coordinator = approval_audit_coordinator;
        Self::in_memory_governed(GovernedClientOptions {
            registry,
            governed_config,
        })
    }

    /// Validate and assemble a client from explicit in-memory options.
    ///
    /// Rejects a discarding audit sink with `CONFIG_INVALID`, and rejects
    /// combining an explicit `executor` with separate governance/assembly options.
    pub fn try_from_options(options: APCoreOptions) -> Result<Self, ModuleError> {
        let config_invalid = |message: &str| {
            ModuleError::new(ErrorCode::Official("CONFIG_INVALID"), message)
                .with_retryable(false)
                .with_user_fixable(true)
        };
        if let Some(executor) = options.executor.as_ref() {
            let registry_conflict = options
                .registry
                .as_ref()
                .is_some_and(|registry| !std::ptr::eq(executor.registry(), registry));
            let conflicting = registry_conflict
                || options.authorizer.is_some()
                || options.approval_handler.is_some()
                || options.audit_sink.is_some()
                || options.audit_failure_policy.is_some()
                || options.policy.is_some()
                || options.clock.is_some()
                || !options.normalizers.is_empty()
                || options.local_zero_config.is_some()
                || options.audit_disabled.is_some()
                || !options.admission_guards.is_empty()
                || !options.resource_factories.is_empty()
                || options.unit_of_work_factory.is_some()
                || !options.outcome_observers.is_empty()
                || options.approval_audit_coordinator.is_some();
            if conflicting {
                return Err(config_invalid(
                    "APCore cannot combine an explicit executor with governance/assembly options",
                ));
            }
        } else if options
            .audit_sink
            .as_ref()
            .is_some_and(|sink| sink.discards_records())
        {
            return Err(config_invalid(
                "Discarding audit sinks (including NoopAuditSink) are rejected",
            ));
        }
        Ok(Self::from_options(options))
    }

    /// Register a function as a module — convenience wrapper that creates a
    /// [`FunctionModule`] and registers it in a single call.
    ///
    /// This mirrors the `module()` helper available in the Python and TypeScript
    /// SDKs. The handler closure must be an async function that takes
    /// `(serde_json::Value, &Context<serde_json::Value>)` and returns
    /// `Result<serde_json::Value, ModuleError>`.
    ///
    /// # Example
    ///
    /// ```ignore
    /// client.module(
    ///     "math.add",
    ///     "Add two numbers",
    ///     serde_json::json!({"type": "object"}),
    ///     serde_json::json!({"type": "object"}),
    ///     None,  // documentation
    ///     vec![], // tags
    ///     None,  // version
    ///     None,  // metadata
    ///     vec![], // examples
    ///     |inputs, _ctx| Box::pin(async move { Ok(inputs) }),
    /// )?;
    /// ```
    #[allow(clippy::too_many_arguments)]
    pub fn module<F>(
        &mut self,
        module_id: &str,
        description: &str,
        input_schema: serde_json::Value,
        output_schema: serde_json::Value,
        documentation: Option<String>,
        tags: Vec<String>,
        version: Option<&str>,
        metadata: Option<std::collections::HashMap<String, serde_json::Value>>,
        examples: Vec<crate::module::ModuleExample>,
        display: Option<&serde_json::Value>,
        handler: F,
    ) -> Result<&mut Self, ModuleError>
    where
        F: for<'a> Fn(
                serde_json::Value,
                &'a Context<serde_json::Value>,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = Result<serde_json::Value, ModuleError>>
                        + Send
                        + 'a,
                >,
            > + Send
            + Sync
            + 'static,
    {
        let resolved_version = version.unwrap_or(DEFAULT_MODULE_VERSION).to_string();
        let resolved_metadata = metadata.unwrap_or_default();
        let descriptor = ModuleDescriptor {
            module_id: module_id.to_string(),
            name: None,
            description: description.to_string(),
            documentation: documentation.clone(),
            input_schema: input_schema.clone(),
            output_schema: output_schema.clone(),
            version: resolved_version.clone(),
            tags: tags.clone(),
            annotations: Some(ModuleAnnotations::default()),
            examples: examples.clone(),
            metadata: resolved_metadata.clone(),
            display: display.cloned(),
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };
        let func_module = FunctionModule::with_description(
            ModuleAnnotations::default(),
            input_schema,
            output_schema,
            description,
            documentation,
            tags,
            &resolved_version,
            resolved_metadata,
            examples,
            handler,
        );
        self.registry
            .register(module_id, Box::new(func_module), descriptor)?;
        Ok(self)
    }

    /// Register a function module whose schemas derive from its input and output types.
    /// The input type must implement `Deserialize` and `JsonSchema`. The output type
    /// must implement `Serialize` and `JsonSchema`.
    pub fn typed_module<I, O>(
        &mut self,
        module_id: &str,
        description: &str,
        options: TypedModuleOptions,
        handler: impl for<'a> Fn(
                I,
                &'a Context<Value>,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<O, ModuleError>> + Send + 'a>,
            > + Send
            + Sync
            + 'static,
    ) -> Result<&mut Self, ModuleError>
    where
        I: schemars::JsonSchema + serde::de::DeserializeOwned + Send + 'static,
        O: schemars::JsonSchema + serde::Serialize + Send + 'static,
    {
        let (handler, input_schema, output_schema) = typed_async_handler(handler);
        self.module(
            module_id,
            description,
            input_schema,
            output_schema,
            options.documentation,
            options.tags,
            options.version.as_deref(),
            options.metadata,
            options.examples,
            options.display.as_ref(),
            move |inputs, ctx| handler(inputs, ctx),
        )
    }

    /// Install or remove a provider for capability search.
    pub fn set_capability_search_provider(
        &self,
        provider: Option<Arc<dyn crate::CapabilitySearchProvider>>,
    ) {
        self.executor.set_capability_search_provider(provider);
    }

    /// List public capability summaries for the supplied caller.
    pub fn list_callable(
        &self,
        context: Option<&Context<Value>>,
        query: crate::CapabilityQuery,
    ) -> Result<crate::CapabilityPage, ModuleError> {
        self.executor.list_callable(context, query)
    }

    /// Expand selected callable definitions for this caller.
    #[must_use]
    pub fn get_callable_definitions<S: AsRef<str>>(
        &self,
        module_ids: &[S],
        context: Option<&Context<Value>>,
    ) -> Vec<crate::CallableDefinition> {
        self.executor.get_callable_definitions(module_ids, context)
    }

    /// Read the current governed descriptor for an adapter projection.
    #[must_use]
    pub fn get_callable_descriptor(
        &self,
        module_id: &str,
        expected_version: Option<&str>,
        context: Option<&Context<Value>>,
    ) -> Option<ModuleDescriptor> {
        self.executor
            .get_callable_descriptor(module_id, expected_version, context)
    }

    /// Call (execute) a module by ID with the given inputs.
    ///
    /// `inputs` accepts either a `serde_json::Value` directly or `None`.
    /// When `None` is passed, an empty JSON object `{}` is used, matching
    /// the Python and TypeScript SDKs where inputs can be `None`/`undefined`.
    ///
    /// In Rust, `call()` is already async — there is no separate sync variant.
    /// This method is the equivalent of both `call()` and `call_async()` in the
    /// Python and TypeScript SDKs.
    #[doc(alias = "call_async")]
    pub async fn call(
        &self,
        module_id: &str,
        inputs: impl Into<Option<serde_json::Value>>,
        ctx: Option<&Context<serde_json::Value>>,
        version_hint: Option<&str>,
    ) -> Result<serde_json::Value, ModuleError> {
        let resolved_inputs = inputs.into().unwrap_or_else(|| serde_json::json!({}));
        self.executor
            .call(module_id, resolved_inputs, ctx, version_hint)
            .await
    }

    /// Validate module inputs without executing (spec §12.3).
    ///
    /// `inputs` is optional -- pass `None` to validate with an empty `{}`
    /// object, matching the Python and TypeScript SDKs where inputs can be
    /// `None`/`undefined`. A `&serde_json::Value` reference is also accepted
    /// directly for backward compatibility.
    ///
    /// Returns a `PreflightResult` with per-check status. `ctx` enables
    /// call-chain checks against real caller state; pass `None` to validate
    /// from an anonymous external context.
    pub async fn validate<'v>(
        &self,
        module_id: &str,
        inputs: impl Into<Option<&'v serde_json::Value>>,
        ctx: Option<&crate::context::Context<serde_json::Value>>,
    ) -> Result<crate::module::PreflightResult, ModuleError> {
        let empty = serde_json::json!({});
        let resolved_inputs = inputs.into().unwrap_or(&empty);
        self.executor
            .validate(module_id, resolved_inputs, ctx)
            .await
    }

    /// Register a module with the given `module_id`.
    pub fn register(
        &self,
        module_id: &str,
        module: Box<dyn crate::module::Module>,
    ) -> Result<(), ModuleError> {
        self.registry.register_module(module_id, module)
    }

    /// Register modules in input order. The first error stops the batch; earlier successes remain.
    pub fn register_many<I, S>(&self, modules: I) -> Result<(), ModuleError>
    where
        I: IntoIterator<Item = (S, Box<dyn crate::module::Module>)>,
        S: AsRef<str>,
    {
        self.registry.register_many(modules)
    }

    /// Drain and unregister modules in input order, returning one result per ID.
    pub async fn unregister_many<I, S>(&self, module_ids: I) -> Result<Vec<bool>, ModuleError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.registry.unregister_many(module_ids).await
    }

    /// Start an ordered batch and observe its progress through an operation handle.
    pub fn start_unregister_many<I, S>(
        &self,
        module_ids: I,
        options: Option<UnregisterOptions>,
    ) -> Result<LifecycleOperation, ModuleError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.registry.start_unregister_many(module_ids, options)
    }

    /// Register a module with its asynchronous lifecycle adapter.
    pub async fn register_async(
        &self,
        module_id: &str,
        module: Box<dyn crate::module::Module>,
    ) -> Result<(), ModuleError> {
        self.registry.register_async(module_id, module).await
    }

    /// Register modules in order, awaiting each asynchronous load.
    pub async fn register_many_async<I, S>(&self, modules: I) -> Result<(), ModuleError>
    where
        I: IntoIterator<Item = (S, Box<dyn crate::module::Module>)>,
        S: AsRef<str>,
    {
        self.registry.register_many_async(modules).await
    }

    /// Close admission and start or join Registry shutdown.
    pub fn start_shutdown(
        &self,
        options: Option<ShutdownOptions>,
    ) -> Result<LifecycleOperation, ModuleError> {
        let options = options.unwrap_or_default();
        options.validate()?;
        self.registry.start_owned_shutdown(options, false)
    }

    /// Permanently close the registry, drain current executions, and unload modules.
    pub async fn shutdown(&self) -> Result<(), ModuleError> {
        self.registry
            .start_owned_shutdown(ShutdownOptions::default(), true)?
            .wait(None)
            .await?;
        Ok(())
    }

    /// List all registered modules, optionally filtered by tags and/or prefix.
    pub fn list_modules(&self, tags: Option<&[&str]>, prefix: Option<&str>) -> Vec<String> {
        self.registry.list(tags, prefix, None)
    }

    /// Register a post-settlement read-only [`OutcomeObserver`] (0.35 Step 11).
    pub fn add_outcome_observer(&self, observer: Arc<dyn OutcomeObserver>) -> u64 {
        self.executor.add_outcome_observer(observer)
    }

    /// Remove a previously registered [`OutcomeObserver`] by handle ID.
    pub fn remove_outcome_observer(&self, id: u64) -> bool {
        self.executor.remove_outcome_observer(id)
    }

    /// Get a reference to the registry.
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// Get the shared registry as an `Arc<Registry>` (for handing out to
    /// components that need to share ownership).
    pub fn registry_arc(&self) -> Arc<Registry> {
        Arc::clone(&self.registry)
    }

    /// Get a reference to the executor.
    pub fn executor(&self) -> &Executor {
        &self.executor
    }

    /// Get a shared handle to the executor for host-managed invocations.
    #[must_use]
    pub fn executor_arc(&self) -> Arc<Executor> {
        Arc::clone(&self.executor)
    }

    /// Stream execution of a module.
    ///
    /// `inputs` accepts either a `serde_json::Value` directly or `None`.
    /// When `None` is passed, an empty JSON object `{}` is used, matching
    /// the Python and TypeScript SDKs where inputs can be `None`/`undefined`.
    ///
    /// Returns an async `Stream` of chunks. Each chunk is delivered to the
    /// caller as soon as it is produced by the underlying module -- true
    /// incremental streaming, no buffering. Phase 3 validation runs after
    /// the inner stream is exhausted; the chunks are already delivered, so a
    /// failure is not yielded but published as
    /// `apcore.stream.post_validation_failed`. See [`Executor::stream`].
    pub fn stream<'a>(
        &'a self,
        module_id: &str,
        inputs: impl Into<Option<Value>>,
        ctx: Option<&Context<Value>>,
        version_hint: Option<&str>,
    ) -> std::pin::Pin<Box<dyn futures_core::Stream<Item = Result<Value, ModuleError>> + Send + 'a>>
    {
        let resolved_inputs = inputs.into().unwrap_or_else(|| serde_json::json!({}));
        self.executor
            .stream(module_id, resolved_inputs, ctx, version_hint)
    }

    /// Stream an invocation and receive its separate completion result.
    /// Drain, close or drop the chunks before awaiting the completion handle.
    /// See [`Executor::stream_with_completion`] for lifecycle semantics.
    pub fn stream_with_completion<'a>(
        &'a self,
        module_id: &str,
        inputs: impl Into<Option<Value>>,
        ctx: Option<&Context<Value>>,
        version_hint: Option<&str>,
    ) -> (
        crate::stream_completion::StreamChunks<'a>,
        crate::stream_completion::StreamCompletionHandle,
    ) {
        let resolved_inputs = inputs.into().unwrap_or_else(|| serde_json::json!({}));
        self.executor
            .stream_with_completion(module_id, resolved_inputs, ctx, version_hint)
    }

    /// Describe a module by ID.
    ///
    /// Delegates to [`Registry::describe`](crate::registry::registry::Registry::describe),
    /// which builds the cross-SDK Markdown envelope. Per the spec contract,
    /// `describe` MUST raise `ModuleNotFoundError` for a missing module rather
    /// than returning a sentinel string — matching apcore-python /
    /// apcore-typescript, whose `APCore.describe` is the same thin delegation.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::ModuleNotFound`](crate::errors::ErrorCode::ModuleNotFound)
    /// when `module_id` is not registered.
    pub fn describe(&self, module_id: &str) -> Result<String, ModuleError> {
        self.registry.describe(module_id)
    }
}
