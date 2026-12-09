/**
 * Portable runtime exports shared by the default entry and the core subpath.
 * Filesystem discovery, YAML config, and system modules use explicit Node entry points.
 */

// ---- Client / runtime core -----------------------------------------------
export { APCore } from '../client.js';
export type { APCoreOptions, APCorePlugin, BoundModule, DefineModuleOptions, ModuleOptions } from '../client.js';
export type { StandardSchemaInput, StandardSchemaIssue, StandardSchemaOutput, StandardSchemaV1 } from '../schema/standard.js';
export { StandardValidationError } from '../schema/standard.js';
export type { DrainAbortedContext, DrainAbortReason, DrainContext, LifecycleError, LifecycleEventFlush, LifecycleModuleReport, LifecycleOperation, LifecycleReport, LifecycleStatus, ShutdownOptions, UnregisterOptions, WatchOptions } from '../lifecycle.js';

export { Executor, REDACTED_VALUE } from '../executor.js';
export type {
  CallableDefinition, CapabilityAccessHint, CapabilityPage, CapabilitySearchOptions, CapabilitySearchProvider, ModuleSummary,
} from '../capability-discovery.js';
export type { StreamCompletion, StreamCompletionReason, StreamExecution, StreamStepOutcome } from '../stream-completion.js';

export {
  Registry,
  REGISTRY_EVENTS,
  MODULE_ID_PATTERN,
  MAX_MODULE_ID_LENGTH,
  RESERVED_WORDS,
  EPHEMERAL_NAMESPACE_PREFIX,
  isEphemeralModuleId,
} from '../registry/registry.js';
export type { Discoverer, ModuleValidator } from '../registry/registry.js';

// ---- Context / identity / cancel -----------------------------------------
export { CancelToken, ExecutionCancelledError } from '../cancel.js';
export { Context, Identity, createIdentity } from '../context.js';
export { CallBudget } from '../call-budget.js';
export type { CallBudgetOptions, CallBudgetSnapshot } from '../call-budget.js';
export { ContextKey } from '../context-key.js';
export {
  TRACING_SPANS,
  TRACING_SAMPLED,
  METRICS_STARTS,
  LOGGING_START,
  REDACTED_OUTPUT,
  RETRY_COUNT_BASE,
} from '../context-keys.js';
export type { IdentityOptions, ContextFactory, ElicitationHandler, ElicitationResult, ProgressReporter } from '../context.js';
export { TraceContext } from '../trace-context.js';
export type { TraceParent } from '../trace-context.js';

// ---- Module types & annotations ------------------------------------------
export {
  DEFAULT_ANNOTATIONS,
  createAnnotations,
  annotationsToJSON,
  annotationsFromJSON,
  createPreflightResult,
  TChange,
  TPreviewResult,
} from '../module.js';
export type {
  ModuleAnnotations,
  ModuleExample,
  ModuleDescription,
  ValidationResult,
  PreflightCheckResult,
  PreflightResult,
  Module,
  Change,
  PreviewResult,
} from '../module.js';

// ---- Decorator / FunctionModule ------------------------------------------
export { module, FunctionModule } from '../decorator.js';

// ---- Approval -------------------------------------------------------------
export {
  createApprovalRequest,
  createApprovalResult,
  AlwaysDenyHandler,
  AutoApproveHandler,
  CallbackApprovalHandler,
} from '../approval.js';
export type { ApprovalRequest, ApprovalResult, ApprovalHandler } from '../approval.js';

// ---- ACL (in-memory; ACL.load is Node-only and throws in browser) --------
export { ACL } from '../acl.js';
export type {
  AccessCheckOptions,
  AccessDecision,
  ACLApproval,
  ACLRule,
  AuditEntry,
  AuditLogger,
  ConditionOutcome,
  GovernanceProjection,
  RuleValidationFinding,
  VisibilityDecision,
} from '../acl.js';

// ---- Errors --------------------------------------------------------------
export {
  ModuleError,
  CallBudgetExceededError,
  ConfigNotFoundError,
  ConfigError,
  ACLRuleError,
  ACLDeniedError,
  ApprovalError,
  ApprovalDeniedError,
  ApprovalTimeoutError,
  ApprovalPendingError,
  PolicyDeniedError,
  PolicyEvaluationError,
  ModuleNotFoundError,
  ModuleDisabledError,
  ModuleTimeoutError,
  SchemaValidationError,
  SchemaNotFoundError,
  SchemaParseError,
  SchemaCircularRefError,
  SchemaMaxDepthExceededError,
  CallDepthExceededError,
  CircularCallError,
  CallFrequencyExceededError,
  InvalidInputError,
  BindingInvalidTargetError,
  BindingModuleNotFoundError,
  BindingCallableNotFoundError,
  BindingNotCallableError,
  BindingSchemaMissingError,
  BindingSchemaInferenceFailedError,
  BindingSchemaModeConflictError,
  BindingStrictSchemaIncompatibleError,
  BindingFileInvalidError,
  FuncMissingTypeHintError,
  FuncMissingReturnTypeError,
  CircularDependencyError,
  DependencyNotFoundError,
  DependencyVersionMismatchError,
  ModuleLoadError,
  ReloadFailedError,
  ModuleExecuteError,
  InternalError,
  ConfigNamespaceDuplicateError,
  ConfigNamespaceReservedError,
  ConfigEnvPrefixConflictError,
  ConfigEnvMapConflictError,
  ConfigMountError,
  ConfigBindError,
  ErrorFormatterDuplicateError,
  TaskLimitExceededError,
  VersionConstraintError,
  ModuleIdConflictError,
  InvalidSegmentError,
  IdTooLongError,
  CircuitBreakerOpenError,
  ModuleReloadConflictError,
  SysModuleRegistrationError,
  SysModulesDisabledError,
  InvalidParentIdError,
  ContextBindingError,
  ErrorCodes,
} from '../errors.js';
export type { ErrorCode, ErrorOptions } from '../errors.js';

// ---- Error formatter / propagation ---------------------------------------
export { ErrorFormatterRegistry } from '../error-formatter.js';
export type { ErrorFormatter } from '../error-formatter.js';
export { propagateError } from '../utils/error-propagation.js';

// ---- Schema (pure helpers only) ------------------------------------------
export {
  jsonSchemaToTypeBox,
  contentHashAsync,
} from '../schema/loader-pure.js';
export { InputRequiredError, prepareInputResume } from '../durable-input.js';
export type { InputResume } from '../durable-input.js';

export { parseArtifactRef, readArtifact } from '../artifact.js';
export type { ArtifactRef, ArtifactContent, ArtifactStore } from '../artifact.js';

export { SchemaValidator } from '../schema/validator.js';
export { SchemaStrategy, ExportProfile } from '../schema/types.js';
export type {
  SchemaDefinition,
  ResolvedSchema,
  SchemaValidationErrorDetail,
  SchemaValidationResult,
} from '../schema/types.js';
export { toStrictSchema } from '../schema/strict.js';
export {
  assertOpenAiStrictCompatible,
  detectOpenAiStrictIncompatibilities,
} from '../schema/openai-strict.js';
export type { AssertOpenAiStrictOptions } from '../schema/openai-strict.js';

// ---- Utility helpers (pure) ----------------------------------------------
export { matchPattern, calculateSpecificity } from '../utils/pattern.js';
export { canonicalizeName, normalizeToCanonicalId } from '../utils/normalize.js';
export type { CanonicalNameError, CanonicalNameResult } from '../utils/normalize.js';
export {
  guardCallChain,
  DEFAULT_MAX_CALL_DEPTH,
  DEFAULT_MAX_MODULE_REPEAT,
} from '../utils/call-chain.js';

// ---- Registry helpers (pure) ---------------------------------------------
export { detectIdConflicts } from '../registry/conflicts.js';
export type { ConflictResult, ConflictType, ConflictSeverity } from '../registry/conflicts.js';
export type { ModuleDescriptor, DiscoveredModule, DependencyInfo, OutputDeclaration } from '../registry/types.js';
export { classNameToSegment, discoverMultiClass } from '../registry/multi-class.js';
export type { ClassDescriptor, MultiClassEntry } from '../registry/multi-class.js';

// ---- Error-code registry / version negotiation (pure) --------------------
export {
  ErrorCodeRegistry,
  ErrorCodeCollisionError,
  FRAMEWORK_ERROR_CODE_PREFIXES,
} from '../error-code-registry.js';
export { negotiateVersion, VersionIncompatibleError } from '../version.js';

// ---- Middleware (in-memory primitives) -----------------------------------
export {
  Middleware,
  RetrySignal,
  MiddlewareManager,
  MiddlewareChainError,
  BeforeMiddleware,
  AfterMiddleware,
  LoggingMiddleware,
  RetryMiddleware,
  RetryHintMiddleware,
  ErrorHistoryMiddleware,
  PlatformNotifyMiddleware,
  CircuitBreakerMiddleware,
  CircuitBreakerState,
  CTX_CIRCUIT_STATE,
  validateContextKey,
  isAsyncHandler,
} from '../middleware/index.js';
export type {
  RetryConfig,
  CircuitBreakerOptions,
  ContextKeyWriter,
  ContextKeyValidation,
} from '../middleware/index.js';

// ---- Pipeline ------------------------------------------------------------
export {
  ExecutionStrategy,
  PipelineEngine,
  PipelineAbortError,
  StepNotFoundError,
  StepNotRemovableError,
  StepNotReplaceableError,
  StepNameDuplicateError,
  StrategyNotFoundError,
  PipelineStepError,
  PipelineStepNotFoundError,
  PipelineDependencyError,
} from '../pipeline.js';
export type {
  Step,
  StepResult,
  PipelineContext,
  PipelineState,
  StepTrace,
  PipelineTrace,
  StrategyInfo,
  StepMiddleware,
} from '../pipeline.js';

// ---- Built-in pipeline steps ---------------------------------------------
export {
  BuiltinContextCreation,
  BuiltinCallChainGuard,
  BuiltinModuleLookup,
  BuiltinACLCheck,
  BuiltinApprovalGate,
  BuiltinInputValidation,
  BuiltinMiddlewareBefore,
  BuiltinExecute,
  BuiltinOutputValidation,
  BuiltinMiddlewareAfter,
  BuiltinReturnResult,
  buildStandardStrategy,
  buildInternalStrategy,
  buildTestingStrategy,
  buildPerformanceStrategy,
  buildMinimalStrategy,
} from '../builtin-steps.js';
export type { StandardStrategyDeps } from '../builtin-steps.js';

// ---- Pipeline configuration ----------------------------------------------
export {
  registerStepType,
  unregisterStepType,
  registeredStepTypes,
  buildStrategyFromConfig,
  ConfigurationError,
} from '../pipeline-config.js';

// ---- 0.35 Core Contracts -------------------------------------------------
export { SystemClock, FakeClock } from '../clock.js';
export type { Clock } from '../clock.js';
export {
  AllowAllAuthorizer,
  DenyAllAuthorizer,
  CallbackAuthorizer,
  StaticAllowlistAuthorizer,
  safeCheckVisibility,
} from '../authorizer.js';
export type {
  AuthorizationPhase,
  DecisionVerdict,
  VisibilityHint,
  AuthorizationRequest,
  AccessDecision as AuthorizationDecision,
  VisibilityDecision as AuthorizerVisibilityDecision,
  Authorizer,
} from '../authorizer.js';
export {
  InMemoryAuditSink,
  NoopAuditSink,
  auditRecoveryToDetails,
} from '../audit.js';
export type {
  AuditPhase,
  AuditOutcome,
  ExecutionState,
  AuditStatus,
  ModuleOutcome,
  AuditFailurePolicy,
  AuditApprovalStatus,
  AuditRecord,
  AuditAck,
  AuditRecoveryPayload,
  AuditSink,
} from '../audit.js';
export {
  approvalBindingsEqual,
  InMemoryGovernedApprovalHandler,
} from '../approval.js';
export type {
  ApprovalBinding,
  ApprovalVerification,
  ApprovalConsumeResult,
  GovernedApprovalHandler,
} from '../approval.js';
export {
  CANCEL_REASON_PRECEDENCE,
  deadlineRaceErrorCode,
} from '../cancel.js';
export type { CancelReason } from '../cancel.js';
export { AuditReservationError, AuditPostCommitError } from '../errors.js';
export type {
  GenerationHandle,
  SlotReloadReservation,
  GenerationLease,
} from '../registry/registry.js';
export { canonicalArgsDigest } from '../governed.js';
export type {
  GovernedConfig,
  InputNormalizer,
  InvocationSnapshot,
} from '../governed.js';
export {
  ErrorHistory,
  ErrorHistoryPerceptionMiddleware,
  UsageCollector,
  UsageMiddleware,
  ThresholdAlertMiddleware,
} from '../perception/index.js';
export type {
  ErrorHistoryEntry,
  ModuleUsageStats,
  AlertEvent,
  AlertThreshold,
} from '../perception/index.js';
export {
  OFFICIAL_LAYER_IDS,
  OFFICIAL_LAYER_RESERVED_CODES,
  OfficialLayerAuthority,
} from '../error-code-registry.js';
export type {
  OfficialLayerId,
  OfficialLayerToken,
} from '../error-code-registry.js';
export {
  ObserverRegistry,
  createObservationEvent,
} from '../observer.js';
export type {
  ObservationEvent,
  Observer,
} from '../observer.js';
export { InMemoryRefResolver } from '../schema/in-memory-ref-resolver.js';
export type { APCoreInMemoryOptions } from '../client.js';

// ---- VERSION -------------------------------------------------------------
export { VERSION } from '../generated/version.js';
