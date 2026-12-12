// APCore Protocol — Client
// Spec reference: APCore client entry point

use std::sync::Arc;

use serde_json::Value;

use crate::approval::ApprovalHandler;
use crate::decorator::typed_async_handler;
use crate::context::Context;
use crate::decorator::FunctionModule;
use crate::errors::ModuleError;
use crate::executor::Executor;
use crate::lifecycle::{LifecycleOperation, ShutdownOptions, UnregisterOptions};
use crate::middleware::adapters::{AfterMiddleware, BeforeMiddleware};
use crate::middleware::base::Middleware;
use crate::middleware::manager::MiddlewareHandle;
use crate::module::ModuleAnnotations;
use crate::policy::ExecutionPolicy;
use crate::registry::registry::{ModuleDescriptor, Registry, DEFAULT_MODULE_VERSION};

/// Options for [`APCore::from_options`].
#[derive(Default)]
pub struct APCoreOptions {
    pub registry: Option<Registry>,
    pub executor: Option<Executor>,
    /// Approval handler for the Executor built by the client.
    pub approval_handler: Option<Box<dyn ApprovalHandler>>,
    /// Execution policy for the Executor built by the client.
    pub policy: Option<ExecutionPolicy>,
}

/// Options for [`APCore::in_memory_governed`].
///
/// Constructs a pure-memory governed `APCore` client with zero filesystem
/// discovery, zero config-file parsing, and zero system-module coupling.
#[derive(Default)]
pub struct GovernedClientOptions {
    pub registry: Option<Registry>,
    pub governed_config: crate::governed::GovernedConfig,
    pub middlewares: Vec<Box<dyn Middleware>>,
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
    /// Create an empty governed client with in-memory defaults.
    ///
    /// Install an authorizer and audit sink using [`Self::in_memory_governed`]
    /// before invoking registered modules.
    pub fn new() -> Self {
        Self::in_memory()
    }

    /// Assemble a client from an empty registry and in-memory defaults.
    /// File discovery and config-driven integrations are skipped during startup.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::in_memory_governed(GovernedClientOptions::default())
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
            middlewares,
        } = options;
        let registry = Arc::new(registry.unwrap_or_default());
        let executor = Executor::in_memory_governed(Arc::clone(&registry), governed_config);
        for mw in middlewares {
            if let Err(err) = executor.use_middleware(mw) {
                tracing::warn!("Skipping middleware during in_memory_governed construction: {err}");
            }
        }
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
    #[must_use]
    pub fn from_options(options: APCoreOptions) -> Self {
        let APCoreOptions {
            registry,
            executor,
            approval_handler,
            policy,
            ..
        } = options;
        if let Some(executor) = executor {
            return Self::with_executor(executor);
        }
        if let Some(handler) = approval_handler {
            let mut executor = Executor::new_default(registry.unwrap_or_default());
            executor.set_approval_handler(handler);
            executor.set_policy(policy);
            return Self::with_executor(executor);
        }
        let mut governed_config = crate::governed::GovernedConfig::default();
        governed_config.policy = policy.map(Arc::new);
        Self::in_memory_governed(GovernedClientOptions {
            registry,
            governed_config,
            ..GovernedClientOptions::default()
        })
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

    /// Register a middleware in the execution pipeline.
    ///
    /// Returns an error if the middleware's priority exceeds the allowed range.
    /// Returns `&Self` for chaining. Takes `&self` — the underlying
    /// `MiddlewareManager` uses interior mutability, so middleware can be
    /// added after `APCore` has been shared behind an `Arc` or a shared
    /// reference.
    ///
    /// **Cross-language note:** The Python and TypeScript SDKs expose this
    /// method as `use()`. Rust names it `use_middleware` because `use` is a
    /// reserved keyword.
    #[track_caller]
    pub fn use_middleware(
        &self,
        middleware: Box<dyn Middleware>,
    ) -> Result<&Self, crate::errors::ModuleError> {
        self.executor.use_middleware(middleware)?;
        Ok(self)
    }

    /// Add a middleware and keep a token that names exactly this registration.
    ///
    /// The chaining form above returns `&Self`, which is what most call sites
    /// want; this one returns the [`MiddlewareHandle`] instead, for a caller
    /// that intends to remove this specific middleware later via
    /// [`remove_handle`](Self::remove_handle).
    ///
    /// `Contract: APCore.remove` removes by IDENTITY — apcore-python and
    /// apcore-typescript take the middleware object back and compare it with
    /// `is` / `===`. Rust cannot: `use_middleware` consumes the `Box`, so the
    /// caller has no object left to hand back. The handle is that identity.
    /// It matters because duplicate registration only WARNS — it never fails —
    /// so two instances answering the same `name()` is a reachable state, and
    /// [`remove`](Self::remove) drops whichever comes first in pipeline order
    /// rather than the one the caller meant (sync finding A-C-001).
    #[track_caller]
    pub fn use_middleware_handle(
        &self,
        middleware: Box<dyn Middleware>,
    ) -> Result<MiddlewareHandle, crate::errors::ModuleError> {
        self.executor.use_middleware(middleware)
    }

    /// Remove exactly the middleware that
    /// [`use_middleware_handle`](Self::use_middleware_handle) returned `handle`
    /// for. Returns `false` if it is no longer registered — idempotent, like
    /// the two peer SDKs' `remove`.
    pub fn remove_handle(&self, handle: MiddlewareHandle) -> bool {
        self.executor.remove_handle(handle)
    }

    /// Remove a middleware by its name string.
    ///
    /// This is a Rust-specific convenience that accepts a `&str` directly.
    /// For an API closer to Python/TypeScript (which accept the middleware
    /// object), see [`remove_middleware`](Self::remove_middleware).
    ///
    /// **Deprecation notice (D1-006):** the Python and TypeScript SDKs expose
    /// `remove(middleware)` accepting the middleware object — not a name string.
    /// Prefer [`remove_middleware`](Self::remove_middleware) for cross-language
    /// consistency. The name-based form will be removed in a future major release.
    pub fn remove(&self, name: &str) -> bool {
        self.executor.remove(name)
    }

    /// Remove a middleware by reference, extracting its name via
    /// [`Middleware::name()`].
    ///
    /// This mirrors the shape of the Python and TypeScript `remove(middleware)`
    /// API, which accept the middleware object directly — but not its
    /// semantics: the middleware is matched by its
    /// [`name()`](Middleware::name), so with two instances answering the same
    /// name it removes whichever comes first in pipeline order, not the one
    /// passed in.
    ///
    /// The reason is NOT that trait objects cannot be compared by identity —
    /// `Arc::ptr_eq` has ignored vtable metadata since Rust 1.76, below this
    /// crate's MSRV. It is that [`use_middleware`](Self::use_middleware)
    /// consumes the `Box`, so by the time a caller wants to remove one it holds
    /// no pointer to compare against. For identity-exact removal, register with
    /// [`use_middleware_handle`](Self::use_middleware_handle) and remove with
    /// [`remove_handle`](Self::remove_handle) (sync finding A-C-001).
    pub fn remove_middleware(&self, middleware: &dyn Middleware) -> bool {
        self.executor.remove(middleware.name())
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

    /// Add a before callback middleware. Returns `&Self` for chaining.
    pub fn use_before(
        &self,
        middleware: Box<dyn BeforeMiddleware>,
    ) -> Result<&Self, crate::errors::ModuleError> {
        self.executor.use_before(middleware)?;
        Ok(self)
    }

    /// Add an after callback middleware. Returns `&Self` for chaining.
    pub fn use_after(
        &self,
        middleware: Box<dyn AfterMiddleware>,
    ) -> Result<&Self, crate::errors::ModuleError> {
        self.executor.use_after(middleware)?;
        Ok(self)
    }
}
