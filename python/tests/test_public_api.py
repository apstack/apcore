"""Tests for the apcore public API surface.

Verifies that all expected names are importable from the top-level
``apcore`` package and that ``__all__`` is comprehensive.
"""

import builtins
import importlib.util
import re
import subprocess
import sys
from pathlib import Path

import apcore


class TestPublicAPIImports:
    """Every public component must be importable from ``import apcore``."""

    # -- Core --

    def test_context_importable(self):
        from apcore import Context

        assert Context is not None

    def test_identity_importable(self):
        from apcore import Identity

        assert Identity is not None

    def test_registry_importable(self):
        from apcore import Registry

        assert Registry is not None

    def test_executor_importable(self):
        from apcore import Executor

        assert Executor is not None

    # -- Module types --

    def test_module_importable(self):
        from apcore import Module

        assert Module is not None

    def test_module_annotations_importable(self):
        from apcore import ModuleAnnotations

        assert ModuleAnnotations is not None

    def test_module_example_importable(self):
        from apcore import ModuleExample

        assert ModuleExample is not None

    def test_validation_result_importable(self):
        from apcore import ValidationResult

        assert ValidationResult is not None

    def test_change_importable(self):
        from apcore import Change

        assert Change is not None

    def test_preview_result_importable(self):
        from apcore import PreviewResult

        assert PreviewResult is not None

    # -- Registry types --

    def test_module_descriptor_importable(self):
        from apcore import ModuleDescriptor

        assert ModuleDescriptor is not None

    def test_host_extensions_are_absent_from_the_core_root(self):
        for name in (
            "AsyncTaskManager",
            "BindingLoader",
            "CircuitBreakerMiddleware",
            "Config",
            "ConfigError",
            "ConfigNotFoundError",
            "ConfigKeyRestrictedError",
            "EventEmitter",
            "ExtensionManager",
            "MetricsCollector",
            "SchemaLoader",
            "TaskStoreError",
            "TracingMiddleware",
            "build_strategy_from_config",
            "discover_multi_class",
        ):
            assert not hasattr(apcore, name)

    def test_migrated_runtime_modules_are_absent(self):
        assert importlib.util.find_spec("apcore.async_task") is None
        # The whole middleware package is retired in 0.35, so there is no
        # parent package to carry the old submodules either.
        assert importlib.util.find_spec("apcore.middleware") is None
        assert not hasattr(apcore, "CircuitBreakerOpenError")

    def test_in_memory_client_does_not_import_host_assembly(self):
        source = Path(apcore.__file__).resolve().parents[1]
        subprocess.run(
            [sys.executable, "-c", """
import sys
import asyncio
sys.path.insert(0, sys.argv[1])
from apcore import APCore
client = APCore()
assert client.executor.is_governed
asyncio.run(client.shutdown())
assert not set(sys.modules).intersection({
    'apcore.config', 'apcore.pipeline_config', 'apcore.events', 'apcore.observability',
    'apcore.schema.loader', 'apcore.registry.filesystem_discovery', 'apcore.registry.watcher', 'apcore.registry.managed_removal',
    'apcore.async_task',
})
""", str(source)],
            check=True,
        )

    # -- Errors --

    def test_module_error_importable(self):
        from apcore import ModuleError

        assert ModuleError is not None

    def test_schema_validation_error_importable(self):
        from apcore import SchemaValidationError

        assert SchemaValidationError is not None

    def test_acl_denied_error_importable(self):
        from apcore import ACLDeniedError

        assert ACLDeniedError is not None

    def test_module_not_found_error_importable(self):
        from apcore import ModuleNotFoundError

        assert ModuleNotFoundError is not None

    def test_circular_dependency_error_importable(self):
        from apcore import CircularDependencyError

        assert CircularDependencyError is not None

    def test_invalid_input_error_importable(self):
        from apcore import InvalidInputError

        assert InvalidInputError is not None

    def test_module_timeout_error_importable(self):
        from apcore import ModuleTimeoutError

        assert ModuleTimeoutError is not None

    def test_call_depth_exceeded_error_importable(self):
        from apcore import CallDepthExceededError

        assert CallDepthExceededError is not None

    def test_circular_call_error_importable(self):
        from apcore import CircularCallError

        assert CircularCallError is not None

    def test_module_id_errors_importable(self):
        """A-001: ModuleIdConflictError, InvalidSegmentError, and
        IdTooLongError are exported by the TS/Rust SDKs and the errors
        submodule; they must also be importable from the top-level apcore
        package."""
        from apcore import IdTooLongError, InvalidSegmentError, ModuleIdConflictError

        assert ModuleIdConflictError is not None
        assert InvalidSegmentError is not None
        assert IdTooLongError is not None

    def test_call_frequency_exceeded_error_importable(self):
        from apcore import CallFrequencyExceededError

        assert CallFrequencyExceededError is not None

    # -- ACL --

    def test_rule_engine_is_owned_by_kit(self):
        assert importlib.util.find_spec("apcore.acl") is None
        assert importlib.util.find_spec("apcore.acl_handlers") is None
        assert importlib.util.find_spec("apcore.acl_loader") is None
        assert all(not hasattr(apcore, name) for name in ("ACL", "ACLRule", "AuditEntry", "ConditionOutcome"))

    # -- Retired Middleware & Pipeline Engine exports (§3.2) --

    def test_retired_middleware_exports_absent_from_root(self):
        for name in ("Middleware", "MiddlewareManager", "BeforeMiddleware", "AfterMiddleware"):
            assert not hasattr(apcore, name)
            assert name not in apcore.__all__

    # -- Decorators --

    def test_top_level_module_decorator_retired(self):
        assert not callable(getattr(apcore, "module", None))
        assert "module" not in apcore.__all__

    def test_function_module_importable(self):
        from apcore import FunctionModule

        assert FunctionModule is not None

    # -- Trace Context --

    def test_trace_context_importable(self):
        from apcore import TraceContext

        assert TraceContext is not None

    def test_trace_parent_importable(self):
        from apcore import TraceParent

        assert TraceParent is not None

    # -- Utilities --

    def test_redact_sensitive_importable(self):
        from apcore import redact_sensitive

        assert redact_sensitive is not None

    def test_redacted_value_importable(self):
        from apcore import REDACTED_VALUE

        assert REDACTED_VALUE == "***REDACTED***"

    # -- Registry protocols --

    def test_module_validator_importable(self):
        from apcore import ModuleValidator

        assert ModuleValidator is not None

    # NOTE (audit D1-003): the events-layer CircuitBreakerWrapper / CircuitState
    # are intentionally NOT exposed at the apcore top level (see
    # test_circuit_breaker_middleware.py::test_old_middleware_circuit_state_name_is_gone).
    # The TS/Rust root export of CircuitState is an accepted cross-language
    # divergence — Python avoids the ambiguous top-level CircuitState name.

    # -- Shadowing safety --

    def test_module_not_found_error_is_not_builtin(self):
        assert apcore.ModuleNotFoundError is not builtins.ModuleNotFoundError
        assert issubclass(apcore.ModuleNotFoundError, apcore.ModuleError)

    # -- Version --

    def test_version_is_set(self):
        assert hasattr(apcore, "__version__")
        assert isinstance(apcore.__version__, str)
        assert re.match(r"^\d+\.\d+\.\d+", apcore.__version__)

    # -- Pipeline preset builders (parity with apcore-typescript / apcore-rust) --
    # Regression for sync finding A-006: Python previously only exported
    # build_strategy_from_config; the 5 named-preset builders existed in
    # apcore.builtin_steps but were not re-exported to the package root.

    def test_pipeline_preset_builders_retired_from_package_root(self):
        for name in (
            "build_standard_strategy",
            "build_internal_strategy",
            "build_testing_strategy",
            "build_performance_strategy",
            "build_minimal_strategy",
            "ExecutionStrategy",
            "PipelineEngine",
        ):
            assert not hasattr(apcore, name)
            assert name not in apcore.__all__

    # -- ID conflict detection (D1-004) --
    # Regression: detect_id_conflicts, ConflictResult were defined in
    # apcore.registry.conflicts but not re-exported from the package root.

    def test_detect_id_conflicts_importable_from_package_root(self):
        from apcore import ConflictResult, detect_id_conflicts

        assert callable(detect_id_conflicts)
        assert ConflictResult is not None

    # -- Registry module-id constants (issue #30) --
    # Regression: MAX_MODULE_ID_LENGTH, RESERVED_WORDS, REGISTRY_EVENTS,
    # EPHEMERAL_NAMESPACE_PREFIX, DEFAULT_MODULE_VERSION and MODULE_ID_PATTERN
    # are root-public in apcore-typescript / apcore-rust but were reachable in
    # Python only via the internal module apcore.registry.registry. They must be
    # importable from both the apcore.registry package and the top-level apcore.

    _REGISTRY_CONSTANTS = (
        "MAX_MODULE_ID_LENGTH",
        "RESERVED_WORDS",
        "REGISTRY_EVENTS",
        "EPHEMERAL_NAMESPACE_PREFIX",
        "DEFAULT_MODULE_VERSION",
        "MODULE_ID_PATTERN",
    )

    def test_registry_constants_importable_from_package_root(self):
        import apcore as apcore_mod

        for name in self._REGISTRY_CONSTANTS:
            assert hasattr(apcore_mod, name), f"{name} not importable from apcore"

    def test_registry_constants_importable_from_registry_package(self):
        import apcore.registry as reg

        for name in self._REGISTRY_CONSTANTS:
            assert hasattr(reg, name), f"{name} not importable from apcore.registry"
            assert name in reg.__all__, f"{name} missing from apcore.registry.__all__"

    def test_registry_constant_values_are_consistent(self):
        """The root, the registry package, and the internal module must all
        resolve to the same object (no shadowing / divergent copies)."""
        import apcore as apcore_mod
        import apcore.registry as reg
        from apcore.registry import registry as deep

        for name in self._REGISTRY_CONSTANTS:
            assert getattr(apcore_mod, name) is getattr(deep, name)
            assert getattr(reg, name) is getattr(deep, name)

    def test_canonical_module_id_length_name_is_exported(self):
        import apcore
        from apcore.registry.validation import MAX_MODULE_ID_LENGTH

        assert apcore.MAX_MODULE_ID_LENGTH == MAX_MODULE_ID_LENGTH

    EXPECTED_NAMES = {
        "ACLDeniedError",
        "AuditApprovalStatus",
        "CallDepthExceededError",
        "CallFrequencyExceededError",
        "CircularCallError",
        "CircularDependencyError",
        "ContextBindingError",
        "ContextFactory",
        "ContextKey",
        "DEFAULT_ANNOTATIONS",
        "DEFAULT_MAX_CALL_DEPTH",
        "DEFAULT_MAX_MODULE_REPEAT",
        "DEFAULT_MODULE_VERSION",
        "DependencyInfo",
        "DependencyNotFoundError",
        "DependencyVersionMismatchError",
        "DrainAbortedContext",
        "DrainContext",
        "ErrorCodeCollisionError",
        "ErrorCodeRegistry",
        "ErrorFormatter",
        "ErrorFormatterRegistry",
        "ExecutionCancelledError",
        "FunctionModule",
        "InternalError",
        "InvalidInputError",
        "ModuleDescriptor",
        "ModuleDisabledError",
        "ModuleExample",
        "ModuleExecuteError",
        "ModuleLoadError",
        "ModuleNotFoundError",
        "ModuleReloadConflictError",
        "ModuleTimeoutError",
        "OutcomeObserver",
        "PolicyDecision",
        "PreflightCheckResult",
        "SchemaCircularRefError",
        "SchemaMaxDepthExceededError",
        "SchemaNotFoundError",
        "SchemaParseError",
        "SchemaValidationError",
        "StreamCompletionReason",
        "StreamStepOutcome",
        "StreamingInterfaceError",
        "TraceParent",
        "ValidationResult",
        "VersionConstraintError",
        "VersionIncompatibleError",
        "executed_from_state",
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
    }

    def test_all_contains_all_expected_names(self):
        actual = set(apcore.__all__)
        missing = self.EXPECTED_NAMES - actual
        assert not missing, f"Missing from __all__: {missing}"

    def test_all_has_no_unexpected_extras(self):
        actual = set(apcore.__all__)
        extra = actual - self.EXPECTED_NAMES
        assert not extra, f"Unexpected names in __all__: {extra}"

    def test_all_names_are_importable(self):
        _MISSING = object()
        for name in apcore.__all__:
            obj = getattr(apcore, name, _MISSING)
            assert obj is not _MISSING, f"Name '{name}' listed in __all__ but not found on module"

    def test_default_client_is_retired_and_local_clients_are_isolated(self):
        """§3.2: global _default_client and top-level close() are retired; APCore.local() creates isolated clients."""
        import apcore as apcore_mod

        assert not hasattr(apcore_mod, "_default_client")
        assert not hasattr(apcore_mod, "close")
        first = apcore_mod.APCore.local()
        second = apcore_mod.APCore.local()
        assert first is not second
        first.close()
        second.close()

    def test_legacy_global_subscriber_apis_removed(self):
        """Subscriber registration belongs to the host registry."""
        deprecated = (
            "register_subscriber_type",
            "unregister_subscriber_type",
            "reset_subscriber_registry",
        )
        for name in deprecated:
            assert name not in apcore.__all__, f"Deprecated {name} should not be advertised in __all__"
            assert not hasattr(apcore, name)
