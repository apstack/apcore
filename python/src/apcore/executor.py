"""Executor — the module execution engine for apcore.

Resolves a module by ID, validates inputs against its schema, enforces ACL
and approval policies, runs the middleware chain, and returns the result.
Supports sync, async, and streaming execution modes.
"""

from __future__ import annotations

import logging
import threading
import time
from collections.abc import AsyncGenerator, Iterable
from contextlib import AsyncExitStack, aclosing
from typing import Any, Callable, Literal

from apcore._sync_bridge import _SyncBridge
from apcore.approval import GovernedApprovalHandler
from apcore.audit import AuditFailurePolicy, AuditSink
from apcore.authorizer import AllowAllAuthorizer, Authorizer
from apcore.builtin_steps import (
    _requires_approval,
)
from apcore.capabilities import (
    CallableDefinition,
    CapabilityPage,
    CapabilitySearchProvider,
    _CapabilityDiscovery,
    _Filters,
)
from apcore.clock import Clock
from apcore.context import Context
from apcore.errors import (
    ContextBindingError,
    ErrorCodes,
    InvalidInputError,
    ModuleTimeoutError,
)
from apcore.executor_settings import _MAX_MERGE_DEPTH, ExecutorSettings
from apcore.governed import GovernedConfig, run_governed_call, run_governed_preflight, run_governed_stream
from apcore.middleware import AfterMiddleware, BeforeMiddleware, Middleware
from apcore.middleware.manager import (
    MiddlewareManager,
)
from apcore.module import (
    ModuleAnnotations,
    PreflightCheckResult,
    PreflightResult,
)
from apcore.observer import ObservationEvent, Observer, ObserverRegistry
from apcore.pipeline import (
    GovernanceState,
    PipelineTrace,
    StrategyInfo,
)
from apcore.policy import ExecutionPolicy, strip_approval_token
from apcore.registry import MAX_MODULE_ID_LENGTH, MODULE_ID_PATTERN, Registry
from apcore.registry.types import ModuleDescriptor
from apcore.schema.annotations import governance_union
from apcore.streaming import StreamExecution, _StreamObservation

__all__ = ["Executor", "ExecutorSettings"]
# NOTE: redact_sensitive and REDACTED_VALUE are kept importable from this module
# for backward compatibility but their canonical path is apcore.utils.redaction.

_logger = logging.getLogger(__name__)

_SYNC_BRIDGE_GRACE_SECONDS = 1.0


def _validate_bridge_timeout(timeout_ms: int | None) -> None:
    if timeout_ms is not None and (type(timeout_ms) is not int or not 0 <= timeout_ms <= threading.TIMEOUT_MAX * 1000):
        raise InvalidInputError(message="Sync bridge timeout must be a non-negative integer in milliseconds")


def _deep_merge(
    base: dict[str, Any],
    override: dict[str, Any],
    *,
    _depth: int = 0,
    max_depth: int | None = None,
) -> None:
    """Recursively merge *override* into *base* in-place.

    Nested dicts are merged recursively; all other values (including lists)
    are replaced by the override value. Recursion is capped to guard against
    malicious or extremely nested streaming chunks.

    ``max_depth`` is the cap, defaulting to :data:`_MAX_MERGE_DEPTH` (32).
    PROTOCOL_SPEC §5 calls 32 the *canonical default*, which implies an
    override — and until now there was none: ``stream.max_merge_depth`` was a
    declared, schema-documented key that no code path read (apcore#118), so
    the constant WAS the contract. :meth:`Executor.stream` now resolves the key
    and passes it here.
    """
    cap = _MAX_MERGE_DEPTH if max_depth is None else max_depth
    if _depth >= cap:
        # At the depth cap, replace rather than recurse: the right value wins
        # at this level without further merging (mirrors apcore-rust).
        for key, value in override.items():
            base[key] = value
        return
    for key, value in override.items():
        if key in base and isinstance(base[key], dict) and isinstance(value, dict):
            nested = dict(base[key])
            _deep_merge(nested, value, _depth=_depth + 1, max_depth=cap)
            base[key] = nested
        else:
            base[key] = value


class Executor:
    """Central execution engine that orchestrates the module call pipeline.

    The Executor implements a robust execution flow: context creation, safety checks,
    module lookup, ACL enforcement, approval gate, input validation with
    redaction, middleware before chain, module execution, output validation,
    middleware after chain, and result return.
    """

    def __init__(
        self,
        registry: Registry,
        *,
        middlewares: list[Middleware] | None = None,
        policy: ExecutionPolicy | None = None,
        capability_search_provider: CapabilitySearchProvider | None = None,
        sync_bridge_timeout_ms: int | None = None,
        governed: Literal[True] = True,
        settings: ExecutorSettings | None = None,
        settings_provider: Callable[[], ExecutorSettings] | None = None,
        authorizer: Authorizer | None = None,
        audit_sink: AuditSink | None = None,
        audit_failure_policy: AuditFailurePolicy = "fail_closed",
        governed_approval_handler: GovernedApprovalHandler | None = None,
        clock: Clock | None = None,
        normalizers: list[Callable[..., dict[str, Any]]] | None = None,
    ) -> None:
        """Assemble the fixed governed pipeline with explicit providers."""
        if governed is not True:
            raise InvalidInputError("Executor requires Governed Assembly")
        if audit_failure_policy not in ("fail_closed", "fail_open"):
            raise InvalidInputError("audit_failure_policy must be fail_closed or fail_open")
        if settings is not None and settings_provider is not None:
            raise InvalidInputError("Choose either settings or settings_provider")
        if governed_approval_handler is not None and not isinstance(governed_approval_handler, GovernedApprovalHandler):
            raise InvalidInputError("A GovernedApprovalHandler is required")
        _validate_bridge_timeout(sync_bridge_timeout_ms)
        self._settings = settings if settings is not None else ExecutorSettings()
        self._settings_provider = settings_provider
        self._sync_bridge_timeout_ms = sync_bridge_timeout_ms
        self._registry = registry
        self._middleware_manager = MiddlewareManager()
        self._core_observers = ObserverRegistry()
        self._capability_discovery = _CapabilityDiscovery()
        self.set_capability_search_provider(capability_search_provider)
        for middleware in middlewares or ():
            self._middleware_manager.add(middleware)

        self._sync_bridge = _SyncBridge()
        self._approval_assembly_lock = threading.Lock()
        self._governed_config = GovernedConfig(
            authorizer=authorizer,
            audit_sink=audit_sink,
            audit_failure_policy=audit_failure_policy,
            approval_handler=governed_approval_handler,
            policy=policy,
            clock=clock,
            normalizers=tuple(normalizers or ()),
        )

    @property
    def is_governed(self) -> bool:
        """Report that this executor uses Governed Assembly."""
        return True

    @property
    def remote_governance_ready(self) -> bool:
        """Whether a host has configured an authorizer for remote exposure."""
        authorizer = self._governed_config.authorizer
        return authorizer is not None and not isinstance(authorizer, AllowAllAuthorizer)

    @classmethod
    def from_registry(cls, registry: Registry, **options: Any) -> Executor:
        """Assemble a governed Executor from a Registry and constructor options."""
        return cls(registry, **options)

    @property
    def registry(self) -> Registry:
        """Return the Registry instance."""
        return self._registry

    def add_observer(self, observer: Observer) -> None:
        """Register a dependency-free Core observer on this Executor."""
        self._core_observers.add(observer)

    def remove_observer(self, observer: Observer) -> bool:
        """Unregister a Core observer from this Executor."""
        return self._core_observers.remove(observer)

    def _notify_observer(self, event_type: str, module_id: str | None = None, payload: dict[str, Any] | None = None) -> None:
        self._core_observers.notify(
            ObservationEvent(event_type=event_type, module_id=module_id, payload=payload or {})
        )

    @property
    def middlewares(self) -> list[Middleware]:
        """Return a copy of the current middleware list."""
        return self._middleware_manager.snapshot()

    def bind_governed_approval_handler(self, handler: GovernedApprovalHandler) -> None:
        """Install a governed approval provider once during host assembly."""
        if not isinstance(handler, GovernedApprovalHandler):
            raise ValueError("A GovernedApprovalHandler is required")
        with self._approval_assembly_lock:
            if self._governed_config.approval_handler is not None:
                raise ValueError("The supplied Core executor already has an approval handler")
            self._governed_config.approval_handler = handler

    def set_capability_search_provider(self, provider: CapabilitySearchProvider | None) -> None:
        """Install a ranker for new discovery queries, or restore lexical matching."""
        if provider is not None and not callable(getattr(provider, "search", None)):
            raise InvalidInputError("Capability search provider must implement search()")
        self._capability_discovery.provider = provider

    def use(self, middleware: Middleware) -> Executor:
        """Add class-based middleware with duplicate detection and return self for chaining."""
        self._middleware_manager.use(middleware)
        return self

    def use_before(self, callback: Callable[..., Any]) -> Executor:
        """Wrap callback in BeforeMiddleware adapter and add it."""
        wrapped = BeforeMiddleware(callback)
        self._middleware_manager.use(wrapped, identity_key=f"apcore.before.{id(callback)}")
        return self

    def use_after(self, callback: Callable[..., Any]) -> Executor:
        """Wrap callback in AfterMiddleware adapter and add it."""
        wrapped = AfterMiddleware(callback)
        self._middleware_manager.use(wrapped, identity_key=f"apcore.after.{id(callback)}")
        return self

    def remove(self, middleware: Middleware) -> bool:
        """Remove middleware by identity. Returns True if found and removed."""
        return self._middleware_manager.remove(middleware)

    def close(self) -> None:
        """Release synchronous call resources.

        Safe to call multiple times. Later calls create new loops and workers
        as needed. In-flight calls release their resources when they finish.
        """
        self._sync_bridge.close()

    def __enter__(self) -> Executor:
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    async def __aenter__(self) -> Executor:
        return self

    async def __aexit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    def call(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        version_hint: str | None = None,
        *,
        timeout_ms: int | None = None,
    ) -> dict[str, Any]:
        """Execute a module through the execution pipeline.

        Sync wrapper around :meth:`call_async`. Each thread caches its own
        loop for synchronous calls. A call made inside a running loop uses a
        background worker, with a bound on concurrent workers.

        Args:
            module_id: The module to execute.
            inputs: Input data dict. None is treated as {}.
            context: Optional execution context. Auto-created if None.
            version_hint: Optional semver hint for version negotiation.
            timeout_ms: Optional per-call thread-bridge wait in milliseconds.
                A value of 0 disables the bridge wait limit.

        Returns:
            The module output dict.
        """
        bridge_wait = self._sync_bridge_wait(context, timeout_ms)
        return self._sync_bridge.run(
            self.call_async(module_id, inputs, context, version_hint),
            module_id,
            bridge_wait,
        )

    def _sync_bridge_wait(self, context: Context[Any] | None, timeout_ms: int | None) -> float | None:
        _validate_bridge_timeout(timeout_ms)
        configured = self._sync_bridge_timeout_ms if timeout_ms is None else timeout_ms
        if configured is not None:
            return configured / 1000.0 if configured else None

        if context is not None and context._governed_deadline_ms is not None and context.clock is not None:
            remaining = max(0, context._governed_deadline_ms - context.clock.monotonic_ms()) / 1000.0
        elif context is not None and context.global_deadline is not None:
            remaining = max(0.0, context.global_deadline - time.time())
        elif self._settings_provider is None and self._settings.global_timeout_ms > 0:
            remaining = self._settings.global_timeout_ms / 1000.0
        else:
            return None
        wait = remaining + _SYNC_BRIDGE_GRACE_SECONDS
        return wait if wait <= threading.TIMEOUT_MAX else None

    def validate(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        *,
        timeout_ms: int | None = None,
        version_hint: str | None = None,
    ) -> PreflightResult:
        """Run authorization and validation without dispatching the module.

        Args:
            module_id: The module to validate against.
            inputs: Input data to validate. None is treated as {}.
            context: Optional context for call-chain checks.
            timeout_ms: Optional per-call thread-bridge wait in milliseconds.
            version_hint: Optional semver hint, resolved as in ``call()``.

        Returns:
            PreflightResult with per-check status.
        """
        bridge_wait = self._sync_bridge_wait(context, timeout_ms)
        return self._sync_bridge.run(
            self.validate_async(module_id, inputs, context, version_hint=version_hint),
            module_id,
            bridge_wait,
        )

    async def validate_async(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        *,
        version_hint: str | None = None,
    ) -> PreflightResult:
        """Run preflight checks and optional module hooks on the current event loop."""
        business_inputs = strip_approval_token(inputs)
        inputs = business_inputs if business_inputs is not None else {}

        checks: list[PreflightCheckResult] = []

        # Check 0: module_id format (before pipeline)
        try:
            self._validate_module_id(module_id)
            checks.append(PreflightCheckResult(check="module_id", passed=True))
        except InvalidInputError as e:
            checks.append(PreflightCheckResult(check="module_id", passed=False, error=e.to_dict()))

        # PROTOCOL_SPEC §"Contract: Executor binding to Context": bind self
        # to the Context before pipeline step 1 (also applies to dry-run
        # validation, since the pipeline expects a bound Context).
        # A-D-008: validate() MUST be non-throwing. A Context already bound to
        # a DIFFERENT executor raises ContextBindingError on bind; surface that
        # as a failed check rather than letting it escape (mirrors Rust).
        if context is None:
            context = Context.create()
        try:
            context.bind_executor(self)
        except ContextBindingError as e:
            checks.append(
                PreflightCheckResult(
                    check="executor_binding",
                    passed=False,
                    error=e.to_dict(),
                )
            )
            return PreflightResult(valid=False, checks=checks)

        if any(not c.passed for c in checks):
            return PreflightResult(valid=False, checks=checks)
        settings = self._governed_settings()
        return await run_governed_preflight(
            registry=self._registry,
            config=self._governed_config,
            module_id=module_id,
            inputs=inputs,
            context=context,
            version_hint=version_hint,
            redaction_config=settings.audit_redaction,
            global_timeout_ms=settings.global_timeout_ms,
            max_call_depth=settings.max_call_depth,
            max_module_repeat=settings.max_module_repeat,
        )

    @staticmethod
    def _validate_module_id(module_id: str) -> None:
        """Validate module_id format at public entry points.

        The length bound is checked here and not only in the registry (D-75):
        ``Contract: Executor.call`` requires empty, over-length and malformed
        IDs alike to be rejected *before* the ``PipelineContext`` is built. A
        well-formed but over-length ID otherwise reached the registry lookup
        and came back as ``MODULE_NOT_FOUND`` instead of ``INVALID_MODULE_ID``.
        """
        if not module_id or not MODULE_ID_PATTERN.match(module_id):
            raise InvalidInputError(
                message=f"Invalid module ID: '{module_id}'. Must match pattern: {MODULE_ID_PATTERN.pattern}",
                code=ErrorCodes.INVALID_MODULE_ID,
            )
        if len(module_id) > MAX_MODULE_ID_LENGTH:
            raise InvalidInputError(
                message=f"Module ID exceeds maximum length of {MAX_MODULE_ID_LENGTH}: {len(module_id)}",
                code=ErrorCodes.INVALID_MODULE_ID,
            )

    async def call_async(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        version_hint: str | None = None,
    ) -> dict[str, Any]:
        """Execute the module on the current event loop.

        Args:
            module_id: The module to execute.
            inputs: Input data dict. None is treated as {}.
            context: Optional execution context. Auto-created if None.
            version_hint: Optional semver hint for version negotiation.

        Returns:
            The module output dict.
        """
        return await self._run_call(module_id, inputs, context, version_hint)

    def _governed_settings(self) -> ExecutorSettings:
        if self._settings_provider is not None:
            return self._settings_provider()
        return self._settings

    async def _run_call(
        self,
        module_id: str,
        inputs: dict[str, Any] | None,
        context: Any | None,
        version_hint: str | None,
        *,
        trace: PipelineTrace | None = None,
    ) -> dict[str, Any]:
        try:
            self._validate_module_id(module_id)
        except BaseException as exc:
            self._notify_observer(
                "executor.call_failed",
                module_id=module_id,
                payload={"error_code": getattr(exc, "code", None), "trace_id": getattr(context, "trace_id", None)},
            )
            raise
        if context is None:
            context = Context.create()
        context.bind_executor(self)
        settings = self._governed_settings()
        try:
            output = await run_governed_call(
                registry=self._registry,
                config=self._governed_config,
                middleware_manager=self._middleware_manager,
                module_id=module_id,
                inputs=inputs,
                context=context,
                version_hint=version_hint,
                redaction_config=settings.audit_redaction,
                default_timeout_ms=settings.default_timeout_ms,
                global_timeout_ms=settings.global_timeout_ms,
                max_call_depth=settings.max_call_depth,
                max_module_repeat=settings.max_module_repeat,
                trace=trace,
            )
        except BaseException as exc:
            self._notify_observer(
                "executor.call_failed",
                module_id=module_id,
                payload={"error_code": getattr(exc, "code", None), "trace_id": context.trace_id},
            )
            raise
        self._notify_observer(
            "executor.call_completed",
            module_id=module_id,
            payload={"trace_id": context.trace_id},
        )
        return output

    async def stream(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        version_hint: str | None = None,
    ) -> AsyncGenerator[dict[str, Any], None]:
        """Async generator that streams module output chunks.

        Phase 1: Pipeline runs steps 1-7 (context, guard, lookup, ACL, approval,
        middleware_before, input_validation). Step 8 (execute) sets up the stream
        or falls back to single-chunk mode.
        Phase 2: After streaming, runs output_validation + middleware_after on
        accumulated output.

        Args:
            module_id: The module to execute.
            inputs: Input data dict. None is treated as {}.
            context: Optional execution context. Auto-created if None.
            version_hint: Optional semver hint for version negotiation.

        Yields:
            Dict chunks from the module's stream() or a single call_async() result.
        """
        execution = self._open_stream(module_id, inputs, context, version_hint, capture=False)
        try:
            async with aclosing(execution):
                async for chunk in execution.chunks:
                    yield chunk
        except GeneratorExit:
            # Keep the ordinary stream's explicit close contract. Timeout
            # and cancellation still report before detached cleanup finishes.
            await execution._wait_for_cleanup()
            raise

    def stream_with_completion(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        version_hint: str | None = None,
    ) -> StreamExecution:
        """Open one lazy stream with a separately observable completion."""
        return self._open_stream(module_id, inputs, context, version_hint, capture=True)

    def _open_stream(
        self,
        module_id: str,
        inputs: dict[str, Any] | None,
        context: Context[Any] | None,
        version_hint: str | None,
        *,
        capture: bool,
    ) -> StreamExecution:
        def source(observation: _StreamObservation, _scope: AsyncExitStack) -> AsyncGenerator[dict[str, Any], None]:
            return self._stream(module_id, inputs, context, version_hint, observation)

        return StreamExecution(
            source,
            ["output_validation", "middleware_after"],
            timeout_error=lambda _: ModuleTimeoutError(module_id, self._settings.global_timeout_ms),
            captures_completion=capture,
            await_cleanup_on_close=True,
        )

    async def _stream(
        self,
        module_id: str,
        inputs: dict[str, Any] | None,
        context: Context[Any] | None,
        version_hint: str | None,
        observation: _StreamObservation,
    ) -> AsyncGenerator[dict[str, Any], None]:
        try:
            self._validate_module_id(module_id)
        except BaseException as exc:
            self._notify_observer(
                "executor.call_failed",
                module_id=module_id,
                payload={"error_code": getattr(exc, "code", None), "trace_id": getattr(context, "trace_id", None)},
            )
            raise
        if context is None:
            context = Context.create()
        context.bind_executor(self)
        settings = self._governed_settings()
        async with aclosing(
            run_governed_stream(
                registry=self._registry,
                config=self._governed_config,
                middleware_manager=self._middleware_manager,
                module_id=module_id,
                inputs=inputs,
                context=context,
                version_hint=version_hint,
                stream_observation=observation,
                redaction_config=settings.audit_redaction,
                default_timeout_ms=settings.default_timeout_ms,
                global_timeout_ms=settings.global_timeout_ms,
                max_call_depth=settings.max_call_depth,
                max_module_repeat=settings.max_module_repeat,
                max_merge_depth=settings.max_stream_merge_depth,
            )
        ) as governed_chunks:
            async for chunk in governed_chunks:
                yield chunk
        return

    def call_with_trace(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        *,
        version_hint: str | None = None,
        timeout_ms: int | None = None,
    ) -> tuple[dict[str, Any], PipelineTrace]:
        """Execute a governed call and return its result and trace."""
        return self._sync_bridge.run(
            self.call_async_with_trace(module_id, inputs, context, version_hint=version_hint),
            module_id,
            self._sync_bridge_wait(context, timeout_ms),
        )

    async def call_async_with_trace(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        *,
        version_hint: str | None = None,
    ) -> tuple[dict[str, Any], PipelineTrace]:
        """Execute a governed call on the current event loop and return its trace."""
        trace = PipelineTrace(module_id=module_id, strategy_name="governed")
        output = await self._run_call(module_id, inputs, context, version_hint, trace=trace)
        return output, trace

    # -------------------------------------------------------------------------
    # Introspection
    # -------------------------------------------------------------------------

    def list_callable(
        self,
        context: Context[Any] | None = None,
        *,
        query: str | None = None,
        prefix: str | None = None,
        tags: Iterable[str] | None = None,
        readonly: bool | None = None,
        limit: int = 20,
        cursor: str | None = None,
        include_approval_required: bool = True,
    ) -> CapabilityPage:
        """List public modules whose ACL or governed Authorizer proves visibility for this caller frame."""
        filters = _Filters.create(query, prefix, tags, readonly, limit, include_approval_required)
        return self._capability_discovery.list(
            self, context if context is not None else Context.create(), filters, cursor
        )

    def get_callable_descriptor(
        self, module_id: str, context: Context[Any] | None = None, *, version_hint: str | None = None
    ) -> ModuleDescriptor | None:
        """Return a detached, authorized descriptor for trusted host projections."""
        return self._capability_discovery.descriptor(
            self, module_id, context if context is not None else Context.create(), version_hint
        )

    def get_callable_definition(
        self, module_id: str, context: Context[Any] | None = None, *, version_hint: str | None = None
    ) -> CallableDefinition | None:
        """Expand one ACL-visible module to its complete input and output schemas."""
        descriptor = self.get_callable_descriptor(module_id, context, version_hint=version_hint)
        if descriptor is None:
            return None
        return CallableDefinition(
            descriptor.module_id, descriptor.version, descriptor.input_schema, descriptor.output_schema
        )

    def get_callable_definitions(
        self, module_ids: Iterable[str], context: Context[Any] | None = None
    ) -> list[CallableDefinition]:
        """Expand visible IDs in request order, suppressing absent and ineligible IDs."""
        if isinstance(module_ids, (str, bytes)):
            raise InvalidInputError("Discovery module IDs must be a collection of strings")
        parent = context if context is not None else Context.create()
        definitions = []
        for module_id in dict.fromkeys(module_ids):
            definition = self.get_callable_definition(module_id, parent)
            if definition is not None:
                definitions.append(definition)
        return definitions

    def list_strategies(self) -> list[StrategyInfo]:
        """Return a description of the fixed governed pipeline."""
        return [self.describe_pipeline()]

    def _module_governance_annotations(self, module_id: str) -> ModuleAnnotations | None:
        return governance_union(
            getattr(self._registry.get(module_id), "annotations", None),
            self._registry.get_declared_annotations(module_id),
        )

    def ungated_approval_modules(self) -> list[str]:
        """Return an empty list because every approval requirement is enforced."""
        return []

    def governance_state(self) -> GovernanceState:
        """Return what is actually gating this executor (PROTOCOL_SPEC 6.6.5).

        A **pure read**: it never enforces, warns, throws or mutates. What to do
        about an unprotected control surface belongs to the caller -- a
        serve-time adapter may warn or refuse, a test may assert, a health
        endpoint may report. Putting the reaction here would make it
        unavoidable and untestable.

        Returns:
            A :class:`~apcore.pipeline.GovernanceState` of eight observations
            plus one derived flag.
        """
        all_ids = self._registry.list(visibility=["public", "hidden"])
        control_ids = [mid for mid in all_ids if mid.startswith("system.control.")]
        read_modules_registered = any(
            mid.startswith(("system.health.", "system.usage.", "system.manifest.")) for mid in all_ids
        )
        all_control_require_approval = bool(control_ids) and all(
            _requires_approval(self._module_governance_annotations(mid)) for mid in control_ids
        )
        acl_configured = self._governed_config.authorizer is not None
        handler_configured = self._governed_config.approval_handler is not None
        # Governed Assembly Mode always wires built-in authorization and strict approval enforcement.
        unprotected = (
            bool(control_ids)
            and not acl_configured
            and not all_control_require_approval
        )
        return GovernanceState(
            control_modules_registered=bool(control_ids),
            read_modules_registered=read_modules_registered,
            acl_configured=acl_configured,
            builtin_acl_gate_wired=True,
            approval_handler_configured=handler_configured,
            builtin_approval_gate_wired=True,
            policy_strict=True,
            all_control_modules_require_approval=all_control_require_approval,
            unprotected_control_surface=unprotected,
            governed_assembly=True,
        )

    def describe_pipeline(self) -> StrategyInfo:
        """Return an introspectable description of the governed pipeline."""
        steps = [
            "context_creation", "module_lookup", "pre_execute_authorization", "input_normalization",
            "input_validation", "post_validation_authorization", "approval_verification", "dispatch_admission",
            "execute", "output_validation", "audit_outcome",
        ]
        return StrategyInfo("governed", len(steps), steps, "Fixed governed execution pipeline")
