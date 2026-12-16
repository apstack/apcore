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

pub mod acl_provider;
pub mod approval;
pub mod approval_scope;
pub mod artifacts;
pub mod audit;
pub mod authorizer;
mod call_budget;
pub mod cancel;
pub mod capability;
pub mod client;
pub mod clock;
pub mod context;
pub mod context_key;
pub mod context_keys;
pub mod contract;
pub mod decorator;
pub mod durable_input;
pub mod entry;
pub mod error_formatter;
pub mod errors;
pub mod executor;
pub mod experimental;
pub mod governed;
mod interaction;
mod internal_runtime;
pub mod lifecycle;
pub mod module;
pub mod observer;
pub mod outcome;
pub mod perception;
pub(crate) mod pipeline;
pub mod policy;
pub mod registry;
pub mod resources;
pub mod runtime;
pub mod schema;
pub mod stream_completion;
pub mod trace_context;
#[cfg(feature = "macros")]
mod typed_module;
pub mod utils;
pub mod version;

// Re-export primary types at crate root for convenience.
pub use acl_provider::{AclProvider, EXTERNAL_CALLER};
#[cfg(feature = "macros")]
pub use apcore_macros::module;
pub use approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
    ApprovalVerification, InMemoryApprovalHandler,
};
pub use approval_scope::{
    ApprovalAuditCoordinator, ApprovalAuditGateState, ApprovalConsumptionState,
    ApprovalDecisionState, ApprovalScope, AuditGateConfirmResult, AuthorityScope,
    ScopedApprovalBinding, ScopedApprovalStore, APPROVAL_BINDING_FORMAT_V2,
};
pub use artifacts::{
    read_artifact, ArtifactContent, ArtifactRef, ArtifactStore, DEFAULT_ARTIFACT_READ_LIMIT,
    MAX_ARTIFACT_BYTES,
};
pub use audit::{
    AuditAck, AuditApprovalStatus, AuditFailurePolicy, AuditOutcome, AuditPhase, AuditRecord,
    AuditRecoveryPayload, AuditSink, AuditStatus, CommitState, ExecutionState, InMemoryAuditSink,
    ModuleOutcome,
};
pub use authorizer::AccessDecision;
pub use authorizer::{
    safe_check_visibility, AccessDecision as AuthorizationDecision, AllowAllAuthorizer,
    AuthorizationPhase, AuthorizationRequest, Authorizer, CallbackAuthorizer, DecisionVerdict,
    DenyAllAuthorizer, StaticAllowlistAuthorizer,
    VisibilityDecision as AuthorizerVisibilityDecision, VisibilityHint,
};
pub use call_budget::{CallBudget, CallBudgetSnapshot};
pub use cancel::{deadline_race_error_code, CancelReason, CancelToken, ExecutionCancelledError};
pub use capability::{
    AccessHint, CallableDefinition, CapabilityPage, CapabilityQuery, CapabilitySearchProvider,
    ModuleSummary,
};
pub use client::{APCore, APCoreOptions, GovernedClientOptions, TypedModuleOptions};
pub use clock::{Clock, FakeClock, SystemClock};
#[doc(hidden)]
pub use context::ContextRuntime;
pub use context::{Context, ContextFactory, Identity};
pub use context_key::ContextKey;
pub use context_keys::{
    LOGGING_START, METRICS_STARTS, REDACTED_OUTPUT, TRACING_SAMPLED, TRACING_SPANS,
};
pub use decorator::FunctionModule;
pub use durable_input::{prepare_input_resume, InputRequiredError, InputResume};
pub use entry::{
    compile_entry_scope, evaluate_assembly_matrix_case, project_safe_outcome_for_model,
    AclRootState, AuditDeclaration, BoundEntry, EffectiveAccessSource, EffectiveAuditMode,
    EntryAccessMode, EntryScope, EntrySpec, ImplicitAclState, PublicCatalogueState,
    PublicOpenWorldGrant,
};
pub use error_formatter::{ErrorFormatter, ErrorFormatterRegistry};
pub use errors::{
    official_layer_reserved_codes, ErrorCode, ErrorCodeRegistry, ModuleError,
    OfficialLayerAuthority, OfficialLayerToken, VersionIncompatibleError,
    AUDIT_POST_COMMIT_FAILED_CODE, AUDIT_RESERVATION_FAILED_CODE, FRAMEWORK_ERROR_CODE_PREFIXES,
    OFFICIAL_LAYER_IDS,
};
pub use executor::{redact_sensitive, Executor, ExecutorSettings, GovernanceState, REDACTED_VALUE};
pub use governed::{
    canonical_args_digest, GovernedConfig, InputNormalizer, InvocationSnapshot,
    DIGEST_ENCODING_VERSION,
};
pub use interaction::{
    ElicitationHandler, ElicitationRequest, ElicitationResult, ProgressReporter, ProgressUpdate,
};
pub use lifecycle::{
    DrainAbortReason, DrainAbortedContext, DrainContext, DrainReasonKind, DrainTimeoutPolicy,
    LifecycleCompensation, LifecycleEventFlush, LifecycleFailure, LifecycleHook, LifecycleKind,
    LifecycleModuleReport, LifecycleOperation, LifecycleOutcome, LifecyclePhase, LifecycleReport,
    LifecycleStatus, LifecycleStopReason, ModuleReloader, ReloadOptions, ReloadTimeoutPolicy,
    ShutdownOptions, UnregisterOptions,
};
pub use module::{
    AsyncLifecycleModule, Change, ChunkStream, DrainableModule, Module, ModuleAnnotations,
    ModuleExample, PreflightCheckResult, PreflightResult, PreviewResult, StreamingModule,
    ValidationErrorDetail, ValidationResult, ACL_CHECK_NAME, DEFAULT_ANNOTATIONS,
    MODULE_PREFLIGHT_CHECK_NAME, MODULE_PREVIEW_CHECK_NAME,
};
pub use observer::{ObservationEvent, Observer, ObserverRegistry};
pub use outcome::{
    executed_from_state, resolve_invocation_outcome, InvocationOutcome, InvocationStatus,
    OutcomeApproval, OutcomeApprovalStatus, OutcomeError, OutcomeRecovery, RecoveryAction,
    ResolveOutcomeInput, RETRYABLE_CANDIDATE_CODES,
};
pub use pipeline::{PipelineTrace, StepResult, StepTrace, StrategyInfo};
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
pub use registry::{detect_id_conflicts, ConflictResult, ConflictSeverity, ConflictType};
pub use resources::{
    AdmissionGuard, AdmissionPermit, AdmissionView, CloseReason, CommitResult, CommitResultState,
    InjectKey, Normalizer, OutcomeObserver, PermitOutcomeFacts, ReadonlyResourceMap,
    ResourceFactory, ResourceLease, ResourceScope, RollbackResult, RollbackResultState,
    ScopedBorrowGuard, ScopedBorrowToken, ScopedViewClosedError, UnitOfWork, UnitOfWorkFactory,
};
pub use schema::{
    export_generic, to_strict_schema, InMemoryRefResolver, SchemaDefinition, SchemaValidator,
};
pub use stream_completion::{
    StreamChunks, StreamCompletion, StreamCompletionHandle, StreamEndReason,
    StreamFailureDisposition, StreamSkipReason, StreamStepOutcome,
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
