# ruff: noqa: F401
"""apcore - Schema-driven module standard."""

from __future__ import annotations

import asyncio
from collections.abc import AsyncGenerator
from contextlib import aclosing
from importlib.metadata import PackageNotFoundError
from importlib.metadata import version as _get_version
from typing import Any

# Core
from apcore.approval import (
    AlwaysDenyHandler,
    ApprovalBinding,
    ApprovalConsumeResult,
    ApprovalHandler,
    ApprovalRequest,
    ApprovalResult,
    ApprovalVerification,
    AutoApproveHandler,
    CallbackApprovalHandler,
    GovernedApprovalHandler,
    InMemoryGovernedApprovalHandler,
    ScopedApprovalHandler,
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
    ExecutionState,
    InMemoryAuditSink,
    ModuleOutcome,
    NoopAuditSink,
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
from apcore.cancel import CancelReason, CancelToken, ExecutionCancelledError, deadline_race_error_code
from apcore.clock import Clock, FakeClock, SystemClock
from apcore.governed import GovernedConfig, InvocationSnapshot
from apcore.call_budget import CallBudget, CallBudgetSnapshot
from apcore.capabilities import AccessHint, CallableDefinition, CapabilityPage, CapabilitySearchProvider, ModuleSummary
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
from apcore.registry.validation import (
    ConflictResult as ConflictResult,
    ConflictSeverity as ConflictSeverity,
    ConflictType as ConflictType,
    detect_id_conflicts as detect_id_conflicts,
)
from apcore.registry.registry import ModuleValidator
from apcore.client import APCore, APCoreOptions
from apcore.observer import ObservationEvent, Observer, ObserverRegistry
from apcore.bound_module import AsyncBoundModule, BoundModule
from apcore.lifecycle import (
    DrainAbortedContext,
    DrainContext,
    LifecycleError,
    LifecycleModuleReport,
    LifecycleOperation,
    LifecycleReport,
    ShutdownOptions,
    UnregisterOptions,
)
from apcore.registry.types import DependencyInfo, ModuleDescriptor
from apcore.executor import Executor, ExecutorSettings
from apcore.durable_input import InputResume, prepare_input_resume
from apcore.utils.redaction import REDACTED_VALUE, redact_sensitive

# Module types
from apcore.module import (
    Change,
    DEFAULT_ANNOTATIONS,
    Module,
    ModuleAnnotations,
    ModuleExample,
    PreflightCheckResult,
    PreflightResult,
    PreviewResult,
    ValidationResult,
)

# Error Formatter
from apcore.error_formatter import ErrorFormatter, ErrorFormatterRegistry
from apcore.streaming import (
    StreamCompletion,
    StreamCompletionReason,
    StreamExecution,
    StreamingModule,
    StreamStepOutcome,
)

# Errors
from apcore.errors import (
    ACLDeniedError,
    StreamingInterfaceError,
    ApprovalDeniedError,
    ApprovalError,
    ApprovalPendingError,
    ApprovalTimeoutError,
    AuditPostCommitError,
    AuditReservationError,
    CallDepthExceededError,
    CallBudgetExceededError,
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
    OFFICIAL_LAYER_IDS,
    OFFICIAL_LAYER_RESERVED_CODES,
    OfficialLayerAuthority,
    OfficialLayerToken,
    FuncMissingReturnTypeError,
    FuncMissingTypeHintError,
    IdTooLongError,
    InternalError,
    InvalidInputError,
    InputRequiredError,
    InvalidParentIdError,
    InvalidSegmentError,
    ModuleDisabledError,
    ModuleIdConflictError,
    ModuleError,
    ModuleExecuteError,
    ModuleLoadError,
    ModuleNotFoundError,
    ModuleReloadConflictError,
    ModuleTimeoutError,
    PolicyDeniedError,
    PolicyEvaluationError,
    ReloadFailedError,
    SchemaCircularRefError,
    SchemaMaxDepthExceededError,
    SchemaNotFoundError,
    SchemaParseError,
    SchemaValidationError,
    VersionConstraintError,
)

# Execution-time governance policy (apcore#76 RFC pilot)
from apcore.policy import (
    ExecutionPolicy,
    PolicyDecision,
    PolicyEvaluationRequest,
    PolicyEvaluator,
    PolicyRule,
    PolicyVerdict,
)

# Middleware
from apcore.middleware import (
    AfterMiddleware,
    BeforeMiddleware,
    Middleware,
    MiddlewareChainError,
    MiddlewareManager,
    RetrySignal,
)

# Decorators
from apcore.decorator import FunctionModule
from apcore._docstrings import parse_docstring as parse_docstring

# Schema
from apcore.schema import (
    SchemaStrategy as SchemaStrategy,
    SchemaValidator as SchemaValidator,
    SchemaExporter as SchemaExporter,
    InMemoryRefResolver as InMemoryRefResolver,
    to_strict_schema as to_strict_schema,
)

# Version negotiation (A14)
from apcore.version import VersionIncompatibleError as VersionIncompatibleError
from apcore.version import negotiate_version as negotiate_version

# Utilities
from apcore.utils import match_pattern as match_pattern
from apcore.utils.call_chain import guard_call_chain as guard_call_chain
from apcore.utils.call_chain import DEFAULT_MAX_CALL_DEPTH as DEFAULT_MAX_CALL_DEPTH
from apcore.utils.call_chain import (
    DEFAULT_MAX_MODULE_REPEAT as DEFAULT_MAX_MODULE_REPEAT,
)
from apcore.utils.error_propagation import propagate_error as propagate_error
from apcore.utils.normalize import (
    CanonicalNameError as CanonicalNameError,
    CanonicalNameResult as CanonicalNameResult,
    canonicalize_name as canonicalize_name,
    normalize_to_canonical_id as normalize_to_canonical_id,
)
from apcore.utils.pattern import calculate_specificity as calculate_specificity

# Pipeline
from apcore.pipeline import (
    BaseStep,
    ConfigurationError,
    ExecutionStrategy,
    PipelineAbortError,
    PipelineContext,
    PipelineDependencyError,
    PipelineEngine,
    PipelineState,
    PipelineStepError,
    PipelineStepNotFoundError,
    PipelineTrace,
    Step,
    StepMiddleware,
    StepNameDuplicateError,
    StepNotFoundError,
    StepNotRemovableError,
    StepNotReplaceableError,
    StepResult,
    StepTrace,
    GovernanceState,
    StrategyInfo,
    StrategyNotFoundError,
)

# Pipeline Preset Builders (parity with apcore-typescript and apcore-rust)
from apcore.builtin_steps import (
    BuiltinACLCheck,
    BuiltinApprovalGate,
    BuiltinCallChainGuard,
    BuiltinContextCreation,
    BuiltinExecute,
    BuiltinInputValidation,
    BuiltinMiddlewareAfter,
    BuiltinMiddlewareBefore,
    BuiltinModuleLookup,
    BuiltinOutputValidation,
    BuiltinReturnResult,
    build_internal_strategy,
    build_minimal_strategy,
    build_performance_strategy,
    build_standard_strategy,
    build_testing_strategy,
)

# Trace Context
from apcore.trace_context import TraceContext, TraceParent

# ---------------------------------------------------------------------------
# Default client for simplified global access
# ---------------------------------------------------------------------------

# Module-level convenience wrappers — **Python-SDK-only**.
#
# These forward to a lazily-created default :class:`APCore` singleton. The
# TypeScript and Rust SDKs have no counterpart; users in those languages
# must construct a client explicitly. This is intentional — the Python
# convenience is optional syntactic sugar, not part of the cross-language
# apcore contract documented in the protocol spec.
#
# The client is allocated on first use (not at import) so
# ``import apcore`` stays cheap (no Registry/Executor instantiation, no
# cached event loop). Callers that want deterministic teardown can call
# :func:`apcore.close` to release the Executor's sync loop; a subsequent
# call reconstructs a fresh client.

# Backing cache for the lazy default client. The public name
# ``apcore._default_client`` is resolved via :func:`__getattr__` (PEP 562)
# so the attribute is *absent* until someone looks at it — preserving the
# "no work at import" guarantee.
_CACHED_DEFAULT_CLIENT: APCore | None = None


def _get_default_client() -> APCore:
    """Return the process-default APCore, creating it lazily on first use."""
    global _CACHED_DEFAULT_CLIENT
    if _CACHED_DEFAULT_CLIENT is None:
        _CACHED_DEFAULT_CLIENT = APCore()
    return _CACHED_DEFAULT_CLIENT


def close() -> None:
    """Release the default APCore client, if one was created.

    Unloads registered modules and releases the cached sync event loop.
    Inside asyncio, unloading modules with active calls is deferred until
    those calls finish. Subsequent convenience calls create a fresh client.
    """
    global _CACHED_DEFAULT_CLIENT
    client = _CACHED_DEFAULT_CLIENT
    if client is None:
        return
    _CACHED_DEFAULT_CLIENT = None
    try:
        asyncio.get_running_loop()
    except RuntimeError:
        client._shutdown()
    else:
        client.registry._stop_admission()
        for module_id in client.registry.list(visibility=["public", "hidden"]):
            client.registry.unregister(module_id)
        client.close()


def __getattr__(name: str) -> Any:
    """Allocate the process-default client only when explicitly requested."""
    if name == "_default_client":
        return _get_default_client()
    raise AttributeError(f"module 'apcore' has no attribute {name!r}")


def call(
    module_id: str,
    inputs: dict[str, Any] | None = None,
    context: Context | None = None,
    version_hint: str | None = None,
) -> dict[str, Any]:
    """Global convenience for _default_client.call()."""
    return _get_default_client().call(module_id, inputs, context, version_hint=version_hint)


async def call_async(
    module_id: str,
    inputs: dict[str, Any] | None = None,
    context: Context | None = None,
    version_hint: str | None = None,
) -> dict[str, Any]:
    """Global convenience for _default_client.call_async()."""
    return await _get_default_client().call_async(module_id, inputs, context, version_hint=version_hint)


def module(
    id: str | None = None,  # noqa: A002
    description: str | None = None,
    documentation: str | None = None,
    annotations: dict[str, Any] | None = None,
    tags: list[str] | None = None,
    version: str = "1.0.0",
    metadata: dict[str, Any] | None = None,
    display: dict[str, Any] | None = None,
    examples: list[Any] | None = None,
    registry: Any = None,
    *,
    resources: dict[str, Any] | None = None,
) -> Any:
    """Register a module on the default APCore instance.

    This wrapper accepts an extra ``registry`` keyword argument not present on
    APCore.module() — it is an intentional escape hatch that lets global-decorator
    usage target a specific Registry instance rather than the default one.
    """
    from apcore.decorator import module as original_module

    return original_module(
        id=id,
        description=description,
        documentation=documentation,
        annotations=annotations,
        tags=tags,
        version=version,
        metadata=metadata,
        display=display,
        examples=examples,
        registry=_get_default_client().registry if registry is None else registry,
        resources=resources,
    )


async def stream(
    module_id: str,
    inputs: dict[str, Any] | None = None,
    context: Context | None = None,
    version_hint: str | None = None,
) -> AsyncGenerator[dict[str, Any], None]:
    """Global convenience for _default_client.stream()."""
    async with aclosing(_get_default_client().stream(module_id, inputs, context, version_hint=version_hint)) as output:
        async for chunk in output:
            yield chunk


def validate(module_id: str, inputs: dict[str, Any] | None = None, context: Context | None = None) -> PreflightResult:
    """Global convenience for _default_client.validate()."""
    return _get_default_client().validate(module_id, inputs, context)


def register(module_id: str, module_obj: Any) -> None:
    """Global convenience for _default_client.register()."""
    _get_default_client().register(module_id, module_obj)


def describe(module_id: str) -> str:
    """Global convenience for _default_client.describe()."""
    return _get_default_client().describe(module_id)


def use(middleware: Any) -> APCore:
    """Global convenience for _default_client.use()."""
    return _get_default_client().use(middleware)


def use_before(callback: Any) -> APCore:
    """Global convenience for _default_client.use_before()."""
    return _get_default_client().use_before(callback)


def use_after(callback: Any) -> APCore:
    """Global convenience for _default_client.use_after()."""
    return _get_default_client().use_after(callback)


def remove(middleware: Any) -> bool:
    """Global convenience for _default_client.remove()."""
    return _get_default_client().remove(middleware)


def list_modules(tags: list[str] | None = None, prefix: str | None = None) -> list[str]:
    """Global convenience for _default_client.list_modules()."""
    return _get_default_client().list_modules(tags=tags, prefix=prefix)


try:
    __version__ = _get_version("apcore")
except PackageNotFoundError:
    __version__ = "unknown"

__all__ = [
    "APCore",
    "APCoreOptions",
    "ObservationEvent",
    "Observer",
    "ObserverRegistry",
    "InMemoryRefResolver",
    "OFFICIAL_LAYER_IDS",
    "OFFICIAL_LAYER_RESERVED_CODES",
    "OfficialLayerAuthority",
    "OfficialLayerToken",
    "AsyncBoundModule",
    "ApprovalDeniedError",
    "ApprovalHandler",
    "ApprovalPendingError",
    "ApprovalRequest",
    "ApprovalResult",
    "ArtifactContent",
    "ArtifactRef",
    "ArtifactStore",
    "AutoApproveHandler",
    "BoundModule",
    "read_artifact",
    "CallBudget",
    "CallBudgetExceededError",
    "CallBudgetSnapshot",
    "CancelToken",
    "AccessHint",
    "CallableDefinition",
    "CapabilityPage",
    "CapabilitySearchProvider",
    "ModuleSummary",
    "Context",
    "ElicitationHandler",
    "ElicitationResult",
    "ErrorCodes",
    "ExecutionPolicy",
    "PolicyDeniedError",
    "PolicyEvaluationError",
    "PolicyEvaluationRequest",
    "PolicyEvaluator",
    "PolicyVerdict",
    "ExecutionStrategy",
    "Executor",
    "ExecutorSettings",
    "Identity",
    "InputRequiredError",
    "InputResume",
    "Middleware",
    "Module",
    "ModuleAnnotations",
    "ModuleError",
    "PipelineEngine",
    "PreflightResult",
    "PreviewResult",
    "ProgressReporter",
    "Registry",
    "SchemaExporter",
    "SchemaValidator",
    "ScopedApprovalHandler",
    "ShutdownOptions",
    "StreamCompletion",
    "StreamExecution",
    "StreamingModule",
    "TraceContext",
    "UnregisterOptions",
    # 0.35 Core Contracts
    "AllowAllAuthorizer",
    "ApprovalBinding",
    "ApprovalConsumeResult",
    "ApprovalVerification",
    "AuditAck",
    "AuditFailurePolicy",
    "AuditOutcome",
    "AuditPhase",
    "AuditPostCommitError",
    "AuditRecord",
    "AuditRecoveryPayload",
    "AuditReservationError",
    "AuditSink",
    "AuditStatus",
    "AuthorizationDecision",
    "AuthorizationPhase",
    "AuthorizationRequest",
    "Authorizer",
    "AuthorizerVisibilityDecision",
    "CallbackAuthorizer",
    "CancelReason",
    "Clock",
    "DecisionVerdict",
    "DenyAllAuthorizer",
    "ExecutionState",
    "FakeClock",
    "GenerationHandle",
    "GovernedApprovalHandler",
    "GovernedConfig",
    "InMemoryAuditSink",
    "InMemoryGovernedApprovalHandler",
    "InvocationSnapshot",
    "ModuleOutcome",
    "NoopAuditSink",
    "ReloadReservation",
    "StaticAllowlistAuthorizer",
    "SystemClock",
    "VisibilityHint",
    "deadline_race_error_code",
    "safe_check_visibility",
    "call",
    "call_async",
    "close",
    "module",
    "redact_sensitive",
    "prepare_input_resume",
    "register",
    "stream",
    "to_strict_schema",
    "validate",
]
