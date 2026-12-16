# ruff: noqa: F401
"""apcore - Schema-driven module standard (0.35 narrow Core public surface)."""

from __future__ import annotations

from importlib.metadata import PackageNotFoundError
from importlib.metadata import version as _get_version
from typing import Any

# Approval (unified three-method ApprovalHandler)
from apcore.approval import (
    ApprovalBinding,
    ApprovalConsumeResult,
    ApprovalHandler,
    ApprovalRequest,
    ApprovalResult,
    ApprovalVerification,
    InMemoryApprovalHandler,
)
from apcore.approval_scope import (
    APPROVAL_BINDING_FORMAT_V2,
    ApprovalAuditCoordinator,
    ApprovalAuditGateState,
    ApprovalConsumptionState,
    ApprovalDecisionState,
    ApprovalScope,
    AuditGateConfirmResult,
    AuthorityScope,
    ScopedApprovalBinding,
    ScopedApprovalStore,
)
from apcore.artifacts import ArtifactContent, ArtifactRef, ArtifactStore, read_artifact
from apcore.audit import (
    AuditAck,
    AuditFailurePolicy,
    AuditOutcome,
    AuditPhase,
    AuditRecord,
    AuditRecoveryPayload,
    AuditSink,
    AuditStatus,
    CommitState,
    ExecutionState,
    InMemoryAuditSink,
    ModuleOutcome,
)
from apcore.authorizer import (
    AccessDecision as AuthorizationDecision,
    AllowAllAuthorizer,
    AuthorizationPhase,
    AuthorizationRequest,
    Authorizer,
    CallbackAuthorizer,
    DecisionVerdict,
    DenyAllAuthorizer,
    StaticAllowlistAuthorizer,
    VisibilityDecision as AuthorizerVisibilityDecision,
    VisibilityHint,
    safe_check_visibility,
)
from apcore.bound_module import AsyncBoundModule, BoundModule
from apcore.call_budget import CallBudget, CallBudgetSnapshot
from apcore.cancel import CancelReason, CancelToken, ExecutionCancelledError, deadline_race_error_code
from apcore.capabilities import AccessHint, CallableDefinition, CapabilityPage, CapabilitySearchProvider, ModuleSummary
from apcore.clock import Clock, FakeClock, SystemClock
from apcore.context import (
    Context,
    ContextFactory,
    ElicitationHandler,
    ElicitationResult,
    GovernanceProjection,
    Identity,
    ProgressReporter,
)
from apcore.context_key import ContextKey
from apcore.context_keys import (
    METRICS_STARTS,
    REDACTED_OUTPUT,
    TRACING_SAMPLED,
    TRACING_SPANS,
)
from apcore.contract import CapabilityDeclaration, capability
from apcore.decorator import FunctionModule
from apcore.durable_input import InputResume, prepare_input_resume
from apcore.entry import (
    AssemblyConfigError,
    BoundEntry,
    EntryAccessMode,
    EntryScope,
    EntrySpec,
    PublicOpenWorldGrant,
    compile_entry_scope,
    project_safe_outcome_for_model,
)
from apcore.error_formatter import ErrorFormatter, ErrorFormatterRegistry
from apcore.errors import (
    ACLDeniedError,
    ApprovalDeniedError,
    ApprovalError,
    ApprovalPendingError,
    ApprovalTimeoutError,
    AuditPostCommitError,
    AuditReservationError,
    CallBudgetExceededError,
    CallDepthExceededError,
    CallFrequencyExceededError,
    CircularCallError,
    CircularDependencyError,
    ContextBindingError,
    DependencyNotFoundError,
    DependencyVersionMismatchError,
    ErrorCodeCollisionError,
    ErrorCodeRegistry,
    ErrorCodes,
    ErrorFormatterDuplicateError,
    FRAMEWORK_ERROR_CODE_PREFIXES,
    FuncMissingReturnTypeError,
    FuncMissingTypeHintError,
    IdTooLongError,
    InputRequiredError,
    InternalError,
    InvalidInputError,
    InvalidParentIdError,
    InvalidSegmentError,
    ModuleDisabledError,
    ModuleError,
    ModuleExecuteError,
    ModuleIdConflictError,
    ModuleLoadError,
    ModuleNotFoundError,
    ModuleReloadConflictError,
    ModuleTimeoutError,
    OFFICIAL_LAYER_IDS,
    OFFICIAL_LAYER_RESERVED_CODES,
    OfficialLayerAuthority,
    OfficialLayerToken,
    PolicyDeniedError,
    PolicyEvaluationError,
    ReloadFailedError,
    SchemaCircularRefError,
    SchemaMaxDepthExceededError,
    SchemaNotFoundError,
    SchemaParseError,
    SchemaValidationError,
    StreamingInterfaceError,
    VersionConstraintError,
)
from apcore.lifecycle import (
    DrainAbortedContext,
    DrainContext,
    LifecycleError,
    LifecycleModuleReport,
    LifecycleOperation,
    LifecycleReport,
    ModuleReloader,
    ReloadOptions,
    ShutdownOptions,
    UnregisterOptions,
)
from apcore.module import (
    DEFAULT_ANNOTATIONS,
    Change,
    Module,
    ModuleAnnotations,
    ModuleExample,
    PreflightCheckResult,
    PreflightResult,
    PreviewResult,
    ValidationResult,
)
from apcore.observer import ObservationEvent, ObserverRegistry
from apcore.outcome import (
    RETRYABLE_CANDIDATE_CODES,
    InvocationOutcome,
    InvocationStatus,
    OutcomeApproval,
    OutcomeApprovalStatus,
    OutcomeError,
    OutcomeRecovery,
    RecoveryAction,
    resolve_invocation_outcome,
)
from apcore.pipeline import (
    GovernanceState,
    PipelineTrace,
    StepResult,
    StepTrace,
    StrategyInfo,
)
from apcore.policy import (
    ExecutionPolicy,
    PolicyDecision,
    PolicyEvaluationRequest,
    PolicyEvaluator,
    PolicyRule,
    PolicyVerdict,
)
from apcore.registry import (
    DEFAULT_MODULE_VERSION,
    EPHEMERAL_NAMESPACE_PREFIX,
    MAX_MODULE_ID_LENGTH,
    MODULE_ID_PATTERN,
    REGISTRY_EVENTS,
    RESERVED_WORDS,
    GenerationHandle,
    Registry,
    ReloadReservation,
)
from apcore.registry.registry import ModuleValidator
from apcore.registry.types import DependencyInfo, ModuleDescriptor
from apcore.registry.validation import (
    ConflictResult as ConflictResult,
    ConflictSeverity as ConflictSeverity,
    ConflictType as ConflictType,
    detect_id_conflicts as detect_id_conflicts,
)
from apcore.resources import (
    AdmissionGuard,
    AdmissionPermit,
    AdmissionView,
    CloseReason,
    CommitResult,
    CommitResultState,
    InjectKey,
    Normalizer,
    Observer,
    PermitOutcomeFacts,
    ResourceFactory,
    ResourceLease,
    ResourceScope,
    RollbackResult,
    RollbackResultState,
    ScopedBorrowGuard,
    ScopedViewClosedError,
    UnitOfWork,
    UnitOfWorkFactory,
)
from apcore.schema import (
    InMemoryRefResolver as InMemoryRefResolver,
    SchemaExporter as SchemaExporter,
    SchemaStrategy as SchemaStrategy,
    SchemaValidator as SchemaValidator,
    to_strict_schema as to_strict_schema,
)
from apcore.streaming import (
    StreamCompletion,
    StreamCompletionReason,
    StreamExecution,
    StreamingModule,
    StreamStepOutcome,
)
from apcore.trace_context import TraceContext, TraceParent
from apcore.utils import match_pattern as match_pattern
from apcore.utils.call_chain import (
    DEFAULT_MAX_CALL_DEPTH as DEFAULT_MAX_CALL_DEPTH,
    DEFAULT_MAX_MODULE_REPEAT as DEFAULT_MAX_MODULE_REPEAT,
    guard_call_chain as guard_call_chain,
)
from apcore.utils.error_propagation import propagate_error as propagate_error
from apcore.utils.normalize import (
    CanonicalNameError as CanonicalNameError,
    CanonicalNameResult as CanonicalNameResult,
    canonicalize_name as canonicalize_name,
    normalize_to_canonical_id as normalize_to_canonical_id,
)
from apcore.utils.pattern import calculate_specificity as calculate_specificity
from apcore.utils.redaction import REDACTED_VALUE, redact_sensitive
from apcore.version import VersionIncompatibleError as VersionIncompatibleError
from apcore.version import negotiate_version as negotiate_version
from apcore._docstrings import parse_docstring as parse_docstring

try:
    __version__ = _get_version("apcore")
except PackageNotFoundError:
    __version__ = "unknown"

__all__ = [
    "APCore",
    "APCoreOptions",
    "AccessHint",
    "AdmissionGuard",
    "AdmissionPermit",
    "AdmissionView",
    "AllowAllAuthorizer",
    "APPROVAL_BINDING_FORMAT_V2",
    "ApprovalAuditCoordinator",
    "ApprovalAuditGateState",
    "ApprovalBinding",
    "ApprovalConsumeResult",
    "ApprovalConsumptionState",
    "ApprovalDecisionState",
    "ApprovalDeniedError",
    "ApprovalError",
    "ApprovalHandler",
    "ApprovalPendingError",
    "ApprovalRequest",
    "ApprovalResult",
    "ApprovalScope",
    "ApprovalTimeoutError",
    "ApprovalVerification",
    "ArtifactContent",
    "ArtifactRef",
    "ArtifactStore",
    "AssemblyConfigError",
    "AsyncBoundModule",
    "AuditAck",
    "AuditFailurePolicy",
    "AuditGateConfirmResult",
    "AuditOutcome",
    "AuditPhase",
    "AuditPostCommitError",
    "AuditRecord",
    "AuditRecoveryPayload",
    "AuditReservationError",
    "AuditSink",
    "AuditStatus",
    "AuthorityScope",
    "AuthorizationDecision",
    "AuthorizationPhase",
    "AuthorizationRequest",
    "Authorizer",
    "AuthorizerVisibilityDecision",
    "BoundEntry",
    "BoundModule",
    "CallBudget",
    "CallBudgetExceededError",
    "CallBudgetSnapshot",
    "CallableDefinition",
    "CallbackAuthorizer",
    "CancelReason",
    "CancelToken",
    "CapabilityDeclaration",
    "CapabilityPage",
    "CapabilitySearchProvider",
    "Clock",
    "CloseReason",
    "CommitResult",
    "CommitResultState",
    "CommitState",
    "Context",
    "DecisionVerdict",
    "DenyAllAuthorizer",
    "ElicitationHandler",
    "ElicitationResult",
    "EntryAccessMode",
    "EntryScope",
    "EntrySpec",
    "ErrorCodes",
    "ExecutionPolicy",
    "ExecutionState",
    "Executor",
    "ExecutorSettings",
    "FakeClock",
    "GenerationHandle",
    "GovernanceState",
    "GovernedConfig",
    "Identity",
    "InMemoryApprovalHandler",
    "InMemoryAuditSink",
    "InMemoryRefResolver",
    "InjectKey",
    "InputRequiredError",
    "InputResume",
    "InvocationOutcome",
    "InvocationSnapshot",
    "InvocationStatus",
    "LifecycleError",
    "LifecycleModuleReport",
    "LifecycleOperation",
    "LifecycleReport",
    "ModuleReloader",
    "ReloadOptions",
    "Module",
    "ModuleAnnotations",
    "ModuleError",
    "ModuleOutcome",
    "ModuleSummary",
    "Normalizer",
    "OFFICIAL_LAYER_IDS",
    "OFFICIAL_LAYER_RESERVED_CODES",
    "ObservationEvent",
    "Observer",
    "ObserverRegistry",
    "OfficialLayerAuthority",
    "OfficialLayerToken",
    "OutcomeApproval",
    "OutcomeApprovalStatus",
    "OutcomeError",
    "OutcomeRecovery",
    "PermitOutcomeFacts",
    "PipelineTrace",
    "PolicyDeniedError",
    "PolicyEvaluationError",
    "PolicyEvaluationRequest",
    "PolicyEvaluator",
    "PolicyRule",
    "PolicyVerdict",
    "PreflightResult",
    "PreviewResult",
    "ProgressReporter",
    "PublicOpenWorldGrant",
    "RETRYABLE_CANDIDATE_CODES",
    "RecoveryAction",
    "Registry",
    "ReloadReservation",
    "ResourceFactory",
    "ResourceLease",
    "ResourceScope",
    "RollbackResult",
    "RollbackResultState",
    "SchemaExporter",
    "SchemaValidator",
    "ScopedApprovalBinding",
    "ScopedApprovalStore",
    "ScopedBorrowGuard",
    "ScopedViewClosedError",
    "ShutdownOptions",
    "StaticAllowlistAuthorizer",
    "StepResult",
    "StepTrace",
    "StrategyInfo",
    "StreamCompletion",
    "StreamExecution",
    "StreamingModule",
    "SystemClock",
    "TraceContext",
    "UnitOfWork",
    "UnitOfWorkFactory",
    "UnregisterOptions",
    "VisibilityHint",
    "capability",
    "compile_entry_scope",
    "deadline_race_error_code",
    "prepare_input_resume",
    "project_safe_outcome_for_model",
    "read_artifact",
    "redact_sensitive",
    "resolve_invocation_outcome",
    "safe_check_visibility",
    "to_strict_schema",
]

_LAZY_EXPORTS: dict[str, tuple[str, str]] = {
    "APCore": ("apcore.client", "APCore"),
    "APCoreOptions": ("apcore.client", "APCoreOptions"),
    "Executor": ("apcore.executor", "Executor"),
    "ExecutorSettings": ("apcore.executor", "ExecutorSettings"),
    "GovernedConfig": ("apcore.governed", "GovernedConfig"),
    "InvocationSnapshot": ("apcore.governed", "InvocationSnapshot"),
}


def __getattr__(name: str) -> Any:
    target = _LAZY_EXPORTS.get(name)
    if target is not None:
        import importlib

        mod = importlib.import_module(target[0])
        return getattr(mod, target[1])
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
