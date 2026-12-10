// APCore SDK for Rust — AI Partner Core protocol implementation
// Main library module — re-exports all public API
// ModuleError is intentionally large (rich structured error for an SDK); boxing it
// everywhere would change the public API, so we suppress this lint crate-wide.
#![allow(clippy::result_large_err)]
// ACL, ACL-rule, etc. are protocol-defined uppercase acronyms — matches Python/TS naming.
#![allow(clippy::upper_case_acronyms)]

/// The compile-time version of this crate, sourced from Cargo.toml.
///
/// Mirrors `apcore.__version__` in Python and `VERSION` in TypeScript.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod acl;
pub mod acl_handlers;
pub mod acl_provider;
pub mod approval;
pub mod artifacts;
pub mod async_task;
pub mod audit;
pub mod authorizer;
pub mod bindings;
pub mod builtin_steps;
mod call_budget;
pub mod cancel;
pub mod capability;
pub mod client;
pub mod clock;
pub mod config;
pub mod context;
pub mod context_key;
pub mod context_keys;
pub mod decorator;
pub mod durable_input;
pub mod error_formatter;
pub mod errors;
pub mod events;
pub mod executor;
pub mod extensions;
pub mod governed;
mod interaction;
pub mod lifecycle;
pub mod middleware;
pub mod module;
pub mod observability;
pub mod observer;
pub mod perception;
pub mod pipeline;
pub mod pipeline_config;
pub mod policy;
pub mod registry;
mod runtime;
pub mod schema;
pub mod stream_completion;
pub mod sys_modules;
pub mod trace_context;
#[cfg(feature = "macros")]
mod typed_module;
pub mod utils;
pub mod version;

// Re-export primary types at crate root for convenience.
pub use acl::{
    ACLRule, AccessDecision, ApprovalRequirement, AuditEntry, GovernanceProjection, JsonType,
    RuleValidationFinding, ACL, EXTERNAL_CALLER,
};
pub use acl_handlers::{ACLConditionHandler, ConditionOutcome};
#[cfg(feature = "macros")]
pub use apcore_macros::module;
pub use approval::{
    AlwaysDenyHandler, ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest,
    ApprovalResult, ApprovalVerification, AutoApproveHandler, CallbackApprovalHandler,
    GovernedApprovalHandler, InMemoryGovernedApprovalHandler,
};
pub use artifacts::{
    read_artifact, ArtifactContent, ArtifactRef, ArtifactStore, DEFAULT_ARTIFACT_READ_LIMIT,
    MAX_ARTIFACT_BYTES,
};
pub use audit::{
    AuditAck, AuditApprovalStatus, AuditFailurePolicy, AuditOutcome, AuditPhase, AuditRecord,
    AuditRecoveryPayload, AuditSink, AuditStatus, ExecutionState, InMemoryAuditSink, ModuleOutcome,
    NoopAuditSink,
};
pub use authorizer::{
    safe_check_visibility, AccessDecision as AuthorizationDecision, AllowAllAuthorizer,
    AuthorizationPhase, AuthorizationRequest, Authorizer, CallbackAuthorizer, DecisionVerdict,
    DenyAllAuthorizer, StaticAllowlistAuthorizer,
    VisibilityDecision as AuthorizerVisibilityDecision, VisibilityHint,
};
pub use capability::{
    AccessHint, CallableDefinition, CapabilityPage, CapabilityQuery, CapabilitySearchProvider,
    ModuleSummary,
};
pub use clock::{Clock, FakeClock, SystemClock};
pub use governed::{
    canonical_args_digest, GovernedConfig, InputNormalizer, InvocationSnapshot,
    DIGEST_ENCODING_VERSION,
};
// Note: `async_task::RetryConfig` is re-exported at the crate root as
// `AsyncRetryConfig` to avoid colliding with `middleware::RetryConfig`,
// mirroring the Python/TypeScript SDKs which both rename-export the same
// class as `AsyncRetryConfig`. The fully qualified path
// `apcore::async_task::RetryConfig` remains available for callers that
// prefer the nested form.
pub use async_task::{
    AsyncTaskManager, InMemoryTaskStore, ReaperConfig, ReaperHandle,
    RetryConfig as AsyncRetryConfig, TaskInfo, TaskStatus, TaskStore,
};
#[cfg(feature = "config")]
pub use bindings::BindingLoader;
pub use bindings::{
    typed_handler, AutoSchemaValue, BindingEntry, BindingHandler, BindingsFile, TypedBindingHandler,
};
pub use builtin_steps::{
    build_internal_strategy, build_minimal_strategy, build_performance_strategy,
    build_standard_strategy, build_standard_strategy_with_toggle, build_testing_strategy,
    BuiltinACLCheck, BuiltinApprovalGate, BuiltinCallChainGuard, BuiltinContextCreation,
    BuiltinExecute, BuiltinInputValidation, BuiltinMiddlewareAfter, BuiltinMiddlewareBefore,
    BuiltinModuleLookup, BuiltinOutputValidation, BuiltinReturnResult,
};
pub use call_budget::{CallBudget, CallBudgetSnapshot};
pub use cancel::{deadline_race_error_code, CancelReason, CancelToken, ExecutionCancelledError};
pub use client::{
    APCore, APCoreOptions, APCoreStartupError, GovernedClientOptions, TypedModuleOptions,
};
pub use config::{
    Config, ConfigMode, EnvStyle, ExecutorConfig, MetricsConfig, MountSource, NamespaceInfo,
    NamespaceRegistration, ObservabilityConfig, TracingConfig, RESERVED_NAMESPACES,
};
#[doc(hidden)]
pub use context::ContextRuntime;
pub use context::{Context, ContextFactory, Identity};
pub use context_key::ContextKey;
pub use context_keys::{
    LOGGING_START, METRICS_STARTS, REDACTED_OUTPUT, RETRY_COUNT_BASE, TRACING_SAMPLED,
    TRACING_SPANS,
};
pub use decorator::FunctionModule;
pub use durable_input::{prepare_input_resume, InputRequiredError, InputResume};
pub use error_formatter::{ErrorFormatter, ErrorFormatterRegistry};
pub use errors::{
    official_layer_reserved_codes, ErrorCode, ErrorCodeRegistry, ModuleError,
    OfficialLayerAuthority, OfficialLayerToken, VersionIncompatibleError,
    AUDIT_POST_COMMIT_FAILED_CODE, AUDIT_RESERVATION_FAILED_CODE, FRAMEWORK_ERROR_CODE_PREFIXES,
    OFFICIAL_LAYER_IDS,
};
pub use events::circuit_breaker::{
    CircuitBreakerWrapper, CircuitEventSink, CircuitState, DEFAULT_OPEN_THRESHOLD,
    DEFAULT_RECOVERY_WINDOW_MS, DEFAULT_TIMEOUT_MS,
};
pub use events::emitter::{ApCoreEvent, EventEmitter};
pub use events::retry::EventRetryConfig;
#[cfg(feature = "events-file")]
pub use events::subscribers::FileSubscriber;
pub use events::subscribers::{
    create_subscriber, EventSubscriber, FilterSubscriber, OutputFormat, StdoutSubscriber,
    SubscriberRegistry, WebhookSubscriber,
};
pub use executor::{
    list_strategies, redact_sensitive, register_strategy, Executor, GovernanceState, REDACTED_VALUE,
};
pub use extensions::{ExtensionKind, ExtensionManager, ExtensionPoint};
pub use interaction::{
    ElicitationHandler, ElicitationRequest, ElicitationResult, ProgressReporter, ProgressUpdate,
};
pub use lifecycle::{
    DrainAbortReason, DrainAbortedContext, DrainContext, DrainReasonKind, DrainTimeoutPolicy,
    LifecycleCompensation, LifecycleEventFlush, LifecycleFailure, LifecycleHook, LifecycleKind,
    LifecycleModuleReport, LifecycleOperation, LifecycleOutcome, LifecyclePhase, LifecycleReport,
    LifecycleStatus, LifecycleStopReason, ReloadOptions, ReloadTimeoutPolicy, ShutdownOptions,
    UnregisterOptions,
};
pub use middleware::{
    AfterMiddleware, BeforeMiddleware, CircuitBreakerBuilder, CircuitBreakerConfig,
    CircuitBreakerMiddleware, CircuitBreakerMiddlewareConfig, CircuitBreakerState, ContextWriter,
    CustomMiddlewareConfig, CustomMiddlewareFactory, LoggingMiddleware, LoggingMiddlewareConfig,
    Middleware, MiddlewareChainConfig, MiddlewareConfig, MiddlewareFactory, MiddlewareHandle,
    MiddlewareManager, MiddlewareRegistration, NamespaceCheck, OnErrorOutcome,
    PlatformNotifyMiddleware, RetryConfig, RetryMiddleware, RetrySignal, TracingMiddlewareConfig,
    APCORE_KEY_PREFIX, EXT_KEY_PREFIX,
};
pub use module::{
    AsyncLifecycleModule, Change, ChunkStream, DrainableModule, Module, ModuleAnnotations,
    ModuleExample, PreflightCheckResult, PreflightResult, PreviewResult, StreamingModule,
    ValidationErrorDetail, ValidationResult, ACL_CHECK_NAME, DEFAULT_ANNOTATIONS,
    MODULE_PREFLIGHT_CHECK_NAME, MODULE_PREVIEW_CHECK_NAME,
};
pub use observability::error_history::{
    compute_fingerprint, compute_fingerprint_from_error, normalize_message, ErrorEntry,
    ErrorHistory, ErrorHistoryMiddleware,
};
pub use observability::exporters::{InMemoryExporter, OTLPExporter, StdoutExporter};
pub use observability::logging::{ContextLogger, ObsLoggingMiddleware};
pub use observability::metrics::{
    MetricsCollector, MetricsMiddleware, METRIC_CALLS_TOTAL, METRIC_DURATION_SECONDS,
};
pub use observability::processor::{
    BatchSpanProcessor, BatchSpanProcessorBuilder, BatchSpanProcessorConfig, SimpleSpanProcessor,
    SpanProcessor,
};
pub use observability::render_prometheus_metrics;
pub use observability::span::{Span, SpanExporter};
pub use observability::storage::{
    default_storage_backend, InMemoryStorageBackend, StorageBackend, StorageError,
};
pub use observability::store::{InMemoryObservabilityStore, MetricPoint, ObservabilityStore};
pub use observability::tracing_middleware::{SamplingStrategy, TracingMiddleware};
pub use observability::usage::{UsageCollector, UsageMiddleware, UsageStats};
pub use observability::usage_exporter::{NoopUsageExporter, PeriodicUsageExporter, UsageExporter};
pub use observer::{ObservationEvent, Observer, ObserverRegistry};
pub use pipeline::{
    BuiltinGate, ExecutionStrategy, PipelineContext, PipelineEngine, PipelineState, PipelineTrace,
    RunOptions, RunUntilPredicate, Step, StepMiddleware, StepResult, StepTrace, StrategyInfo,
};
pub use pipeline_config::{
    build_strategy_from_config, build_strategy_from_config_with_toggle, register_step_type,
    registered_step_types, unregister_step_type,
};
pub use policy::{
    ExecutionPolicy, PolicyDecision, PolicyEffect, PolicyEvaluationRequest, PolicyEvaluator,
    PolicyRule, PolicyVerdict,
};
pub use registry::registry::{
    is_ephemeral_module_id, module_id_pattern, registry_events, GenerationHandle, GenerationLease,
    OutputDeclaration, Registry, RegistryEvents, SlotReloadReservation, DEFAULT_MODULE_VERSION,
    EPHEMERAL_NAMESPACE_PREFIX, MAX_MODULE_ID_LENGTH, MODULE_ID_PATTERN, REGISTRY_EVENTS,
    RESERVED_WORDS,
};
pub use registry::{
    class_name_to_segment, compute_base_id, derive_module_ids, detect_id_conflicts, ConflictResult,
    ConflictSeverity, ConflictType, DiscoveredClass, DiscoveryConfig, MultiClassEntry,
    MAX_MODULE_ID_LEN,
};
#[cfg(feature = "discovery")]
pub use registry::{DefaultDiscoverer, ModuleFactory};
pub use schema::{
    assert_openai_strict_compatible, detect_openai_strict_incompatibilities, export_generic,
    to_strict_schema, InMemoryRefResolver, SchemaDefinition, SchemaValidator,
};
#[cfg(feature = "config")]
pub use schema::{RefResolver, SchemaLoader, SchemaStrategy};
pub use stream_completion::{
    StreamChunks, StreamCompletion, StreamCompletionHandle, StreamEndReason,
    StreamFailureDisposition, StreamSkipReason, StreamStepOutcome,
};
#[cfg(feature = "sys-modules")]
pub use sys_modules::control::UpdateConfigModule;
#[cfg(feature = "sys-modules")]
pub use sys_modules::overrides::{
    FileOverridesStore, InMemoryOverridesStore, OverridesError, OverridesStore,
};
pub use sys_modules::{
    check_module_disabled, is_module_disabled, SysModuleError, SysModulesContext, ToggleState,
};
#[cfg(feature = "sys-modules")]
pub use sys_modules::{
    register_sys_modules, register_sys_modules_with_options, HealthModule, HealthSummaryModule,
    ManifestFullModule, ManifestModule, ReloadModule, SysModulesOptions, ToggleFeatureModule,
    UsageModule, UsageSummaryModule,
};
pub use trace_context::{TraceContext, TraceParent};
#[doc(hidden)]
#[cfg(feature = "macros")]
pub use typed_module::__declare_module;
#[cfg(feature = "macros")]
pub use typed_module::{ModuleDeclaration, ModulePack, TypedHandle, TypedModuleSerdeDiagnostic};
pub use utils::redaction::{RedactionConfig, RedactionConfigBuilder, RedactionConfigError};
pub use utils::{
    calculate_specificity, canonicalize_name, guard_call_chain, guard_call_chain_for_context,
    guard_call_chain_with_repeat, match_pattern, normalize_to_canonical_id, propagate_error,
    propagate_module_error, CanonicalNameError, CanonicalNameResult, DEFAULT_MAX_CALL_DEPTH,
    DEFAULT_MAX_MODULE_REPEAT,
};
pub use version::negotiate_version;
