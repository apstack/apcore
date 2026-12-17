"""High-level client for apcore to simplify interaction.

Cross-language note — sync vs async divergence
-----------------------------------------------
The TypeScript and Rust SDKs expose ``call()`` and ``validate()`` as *async* functions (``Promise``/``Future``).  The Python SDK
keeps these methods *synchronous* for ergonomics: internally they run the async
pipeline on a cached event loop (or a background thread when a loop is already
running — the "sync-in-thread" model).

Async Python callers can use ``call_async()`` for calls, ``validate_async()``
for preflight, and ``stream()`` for chunked results.
"""

from __future__ import annotations

import dataclasses
import logging
import threading
from collections.abc import AsyncGenerator, Awaitable, Iterable
from contextlib import aclosing
from typing import Any, Callable, cast

from apcore.approval import ApprovalHandler
from apcore.audit import AuditFailurePolicy, AuditSink
from apcore.authorizer import Authorizer
from apcore.bound_module import _BoundModuleDecorator, _bind_module
from apcore.capabilities import CallableDefinition, CapabilityPage, CapabilitySearchProvider
from apcore.clock import Clock
from apcore.context import Context
from apcore.errors import InvalidInputError
from apcore.decorator import FunctionModule, _make_auto_id
from apcore.executor import Executor, ExecutorSettings
from apcore.lifecycle import (
    LifecycleError,
    LifecycleOperation,
    ShutdownOptions,
    UnregisterOptions,
    _require_lifecycle_loop,
    _validate_drain_options,
)
from apcore.module import ModuleAnnotations, ModuleExample, PreflightResult, PreviewResult
from apcore.policy import ExecutionPolicy
from apcore.registry import Registry
from apcore.registry.types import ModuleDescriptor
from apcore.streaming import StreamExecution


logger = logging.getLogger(__name__)


@dataclasses.dataclass(frozen=True)
class APCoreOptions:
    """Typed options for the governed Core client.

    Assembles a pure-memory ``Registry`` and governed ``Executor`` with zero implicit
    ``Config``, ``ACL``, ``Metrics``, ``Tracing``, ``sys_modules``, or ``EventEmitter``
    coupling.
    """

    registry: Registry | None = None
    executor: Executor | None = None
    authorizer: Authorizer | None = None
    approval_handler: ApprovalHandler | None = None
    audit_sink: AuditSink | None = None
    audit_failure_policy: AuditFailurePolicy | None = None
    policy: ExecutionPolicy | None = None
    clock: Clock | None = None
    normalizers: tuple[Callable[[str, dict[str, Any], Context[Any]], dict[str, Any]], ...] = ()
    admission_guards: tuple[Any, ...] = ()
    resource_factories: tuple[Any, ...] = ()
    unit_of_work_factory: Any = None
    outcome_observers: tuple[Any, ...] = ()
    approval_audit_coordinator: Any = None
    settings: ExecutorSettings | None = None
    capability_search_provider: CapabilitySearchProvider | None = None


class APCore:
    """A high-level client that manages Registry and Executor.

    This class provides a unified entry point for apcore, making it easier
    for beginners to get started without manually managing multiple objects.
    """

    def __init__(
        self,
        registry: Registry | None = None,
        executor: Executor | None = None,
        *,
        options: APCoreOptions | None = None,
        policy: ExecutionPolicy | None = None,
        capability_search_provider: CapabilitySearchProvider | None = None,
    ) -> None:
        """Assemble a governed client using an in-memory registry."""
        if options is not None and any(
            value is not None for value in (registry, executor, policy, capability_search_provider)
        ):
            raise InvalidInputError("APCore options cannot be combined with separate assembly arguments")
        opts = options or APCoreOptions(
            registry=registry,
            executor=executor,
            policy=policy,
            capability_search_provider=capability_search_provider,
        )
        self._shutdown_lock = threading.Lock()
        self._shutdown_operation: LifecycleOperation | None = None

        if opts.executor is not None:
            if not opts.executor.is_governed:
                raise InvalidInputError(message="APCore requires a governed Executor")
            conflicting = [
                name
                for name, present in (
                    ("registry", opts.registry is not None and opts.registry is not opts.executor.registry),
                    ("authorizer", opts.authorizer is not None),
                    ("approval_handler", opts.approval_handler is not None),
                    ("audit_sink", opts.audit_sink is not None),
                    ("audit_failure_policy", opts.audit_failure_policy is not None),
                    ("policy", opts.policy is not None),
                    ("clock", opts.clock is not None),
                    ("normalizers", bool(opts.normalizers)),
                    ("admission_guards", bool(opts.admission_guards)),
                    ("resource_factories", bool(opts.resource_factories)),
                    ("unit_of_work_factory", opts.unit_of_work_factory is not None),
                    ("outcome_observers", bool(opts.outcome_observers)),
                    ("approval_audit_coordinator", opts.approval_audit_coordinator is not None),
                    ("settings", opts.settings is not None),
                    ("capability_search_provider", opts.capability_search_provider is not None),
                )
                if present
            ]
            if conflicting:
                raise InvalidInputError(
                    message=(
                        "APCore cannot combine an explicit executor with "
                        f"governance/assembly options: {', '.join(conflicting)}"
                    )
                )
        if opts.executor is not None:
            self.executor = opts.executor
            self.registry = opts.executor.registry
        else:
            if opts.audit_sink is not None and getattr(opts.audit_sink, "discards_records", False):
                from apcore.entry import AssemblyConfigError

                raise AssemblyConfigError(
                    "Discarding audit sinks (including NoopAuditSink) are rejected",
                    field_name="audit_sink",
                )
            self.registry = opts.registry or Registry()
            local_zero = opts.authorizer is None
            audit_disabled = opts.audit_sink is None
            self.executor = Executor(
                registry=self.registry,
                policy=opts.policy,
                capability_search_provider=opts.capability_search_provider,
                settings=opts.settings,
                authorizer=opts.authorizer,
                approval_handler=opts.approval_handler,
                audit_sink=opts.audit_sink,
                audit_failure_policy=opts.audit_failure_policy if opts.audit_failure_policy is not None else "fail_closed",
                clock=opts.clock,
                normalizers=list(opts.normalizers),
                local_zero_config=local_zero,
                audit_disabled=audit_disabled,
                admission_guards=list(opts.admission_guards),
                resource_factories=list(opts.resource_factories),
                unit_of_work_factory=opts.unit_of_work_factory,
                outcome_observers=list(opts.outcome_observers),
                approval_audit_coordinator=opts.approval_audit_coordinator,
            )

    @classmethod
    def local(cls, options: APCoreOptions | None = None) -> APCore:
        """Explicit local single-principal client (equivalent to zero-arg APCore())."""
        return cls(options=options)

    async def invoke(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        version_hint: str | None = None,
        *,
        invocation_id: str | None = None,
    ) -> Any:
        """Structured 0.35 invocation returning a five-dimension InvocationOutcome."""
        return await self.executor.invoke(
            module_id,
            inputs,
            context=context,
            version_hint=version_hint,
            invocation_id=invocation_id,
        )

    @classmethod
    def in_memory(cls, options: APCoreOptions | None = None) -> APCore:
        """Assemble a governed client using an in-memory registry."""
        return cls(options=options)

    def module(
        self,
        id: str | None = None,  # noqa: A002
        description: str | None = None,
        documentation: str | None = None,
        annotations: ModuleAnnotations | dict[str, Any] | None = None,
        tags: list[str] | None = None,
        version: str = "1.0.0",
        metadata: dict[str, Any] | None = None,
        display: dict[str, Any] | None = None,
        examples: list[ModuleExample] | None = None,
        *,
        resources: dict[str, Any] | None = None,
        destructive: bool | None = None,
        requires_approval: bool | None = None,
        preview: Callable[[dict[str, Any], Context[Any]], PreviewResult | Awaitable[PreviewResult]] | None = None,
    ) -> _BoundModuleDecorator:
        """Decorator to register a function as a module in this client's registry.

        ``resources["timeout"]`` sets the module's execution budget in milliseconds.
        Use ``invoke`` for governed execution and ``raw`` for direct execution.
        Calling the decorated function directly retains its original behavior.

        Usage:
            @client.module(id="math.add")
            def add(a: int, b: int) -> int:
                return a + b
        """

        def decorator(func: Callable[..., Any], /) -> Callable[..., Any]:
            flags = {
                key: value
                for key, value in (("destructive", destructive), ("requires_approval", requires_approval))
                if value is not None
            }
            if not flags:
                merged_annotations = annotations
            elif isinstance(annotations, ModuleAnnotations):
                merged_annotations = dataclasses.replace(
                    annotations,
                    destructive=flags.get("destructive", annotations.destructive),
                    requires_approval=flags.get("requires_approval", annotations.requires_approval),
                )
            else:
                merged_annotations = {**(annotations or {}), **flags}
            module_id = id if id is not None else _make_auto_id(func)
            module = FunctionModule(
                func=func,
                module_id=module_id,
                description=description,
                documentation=documentation,
                annotations=merged_annotations,
                tags=tags,
                version=version,
                metadata=metadata,
                display=display,
                examples=examples,
                resources=resources,
                preview=preview,
            )
            bound = _bind_module(self, func, module)
            self.registry.register(module_id, module)
            return bound

        return cast(_BoundModuleDecorator, decorator)

    def register(self, module_id: Any, module_obj: Any = None) -> None:
        """Register a pure `@capability` declaration or a `(module_id, module_obj)` pair."""
        if module_obj is None and hasattr(module_id, "module") and hasattr(module_id, "module_id"):
            self.registry.register(module_id.module_id, module_id.module)
            return
        if module_obj is None:
            raise TypeError("register() requires a CapabilityDeclaration or both (module_id, module_obj)")
        self.registry.register(module_id, module_obj)

    def register_many(self, entries: Iterable[tuple[str, Any]]) -> None:
        """Register modules in order, retaining entries loaded before an error."""
        self.registry.register_many(entries)

    async def register_async(self, module_id: str, module_obj: Any) -> None:
        """Register an async-capable module on the running lifecycle loop."""
        await self.registry.register_async(module_id, module_obj)

    async def register_many_async(self, entries: Iterable[tuple[str, Any]]) -> None:
        """Register async-capable modules in order."""
        await self.registry.register_many_async(entries)

    async def unregister_many(self, module_ids: Iterable[str], *, timeout_ms: int = 5000) -> list[bool]:
        """Drain and unload modules in order, with one result per ID."""
        return await self.registry.unregister_many(module_ids, timeout_ms=timeout_ms)

    def start_unregister_many(
        self, module_ids: Iterable[str], *, options: UnregisterOptions | None = None
    ) -> LifecycleOperation:
        """Start ordered, generation-bound removal and return its operation handle."""
        return self.registry.start_unregister_many(module_ids, options=options)

    def call(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        version_hint: str | None = None,
        *,
        timeout_ms: int | None = None,
    ) -> dict[str, Any]:
        """Execute a module call.

        Args:
            module_id: The ID of the module to call.
            inputs: Input arguments for the module.
            context: Optional execution context.
            version_hint: Optional semver hint for version negotiation.
            timeout_ms: Optional per-call wait limit for the sync thread bridge.

        Returns:
            The module output.

        Cross-language note:
            TypeScript and Rust expose this as an async method (``await client.call(...)``).
            Python keeps it synchronous using the sync-in-thread model; do not ``await`` it.
            Use ``call_async()`` instead when calling from an async context.
        """
        if timeout_ms is None:
            return self.executor.call(module_id, inputs, context, version_hint=version_hint)
        return self.executor.call(module_id, inputs, context, version_hint=version_hint, timeout_ms=timeout_ms)

    async def call_async(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        version_hint: str | None = None,
    ) -> dict[str, Any]:
        """Execute an asynchronous module call.

        Args:
            module_id: The ID of the module to call.
            inputs: Input arguments for the module.
            context: Optional execution context.
            version_hint: Optional semver hint for version negotiation.

        Returns:
            The module output.
        """
        return await self.executor.call_async(module_id, inputs, context, version_hint=version_hint)

    async def stream(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        version_hint: str | None = None,
    ) -> AsyncGenerator[dict[str, Any], None]:
        """Stream module output chunk by chunk.

        Args:
            module_id: The ID of the module to stream.
            inputs: Input arguments for the module.
            context: Optional execution context.
            version_hint: Optional semver hint for version negotiation.

        Yields:
            Dict chunks from the module's stream() or a single call result.
        """
        async with aclosing(self.executor.stream(module_id, inputs, context, version_hint=version_hint)) as output:
            async for chunk in output:
                yield chunk

    def stream_with_completion(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        version_hint: str | None = None,
    ) -> StreamExecution:
        """Open one lazy stream with a separately observable completion."""
        return self.executor.stream_with_completion(module_id, inputs, context, version_hint=version_hint)

    def validate(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        *,
        timeout_ms: int | None = None,
        version_hint: str | None = None,
    ) -> PreflightResult:
        """Non-destructive preflight check without execution.

        Args:
            module_id: The module to validate against.
            inputs: Input data to validate.
            context: Optional context for call-chain checks.
            timeout_ms: Optional per-call wait limit for the sync thread bridge.
            version_hint: Optional semver hint, resolved as in ``call()``.

        Returns:
            PreflightResult with per-check status.

        Cross-language note:
            TypeScript and Rust expose this as an async method.
            From async Python code, use ``validate_async()``.
        """
        if version_hint is not None:
            return self.executor.validate(module_id, inputs, context, timeout_ms=timeout_ms, version_hint=version_hint)
        if timeout_ms is None:
            return self.executor.validate(module_id, inputs, context)
        return self.executor.validate(module_id, inputs, context, timeout_ms=timeout_ms)

    async def validate_async(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Context[Any] | None = None,
        *,
        version_hint: str | None = None,
    ) -> PreflightResult:
        """Run preflight on the current event loop, with the same checks as ``validate()``."""
        return await self.executor.validate_async(module_id, inputs, context, version_hint=version_hint)

    def describe(self, module_id: str) -> str:
        """Get module description info (for AI/LLM use).

        Args:
            module_id: The module to describe.

        Returns:
            Human-readable description of the module.
        """
        return self.registry.describe(module_id)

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
        """List public modules whose ACL proves visibility for this caller frame."""
        return self.executor.list_callable(
            context,
            query=query,
            prefix=prefix,
            tags=tags,
            readonly=readonly,
            limit=limit,
            cursor=cursor,
            include_approval_required=include_approval_required,
        )

    def get_callable_definition(
        self, module_id: str, context: Context[Any] | None = None, *, version_hint: str | None = None
    ) -> CallableDefinition | None:
        """Expand one visible module to its complete schemas."""
        return self.executor.get_callable_definition(module_id, context, version_hint=version_hint)

    def get_callable_definitions(
        self, module_ids: Iterable[str], context: Context[Any] | None = None
    ) -> list[CallableDefinition]:
        """Expand visible module IDs in request order."""
        return self.executor.get_callable_definitions(module_ids, context)

    def get_callable_descriptor(
        self, module_id: str, context: Context[Any] | None = None, *, version_hint: str | None = None
    ) -> ModuleDescriptor | None:
        """Return a detached, authorized descriptor for trusted host projections."""
        return self.executor.get_callable_descriptor(module_id, context, version_hint=version_hint)

    def add_outcome_observer(self, observer: Any) -> APCore:
        """Attach a read-only Step 11 OutcomeObserver. Returns self for chaining."""
        self.executor.add_outcome_observer(observer)
        return self

    def remove_outcome_observer(self, observer: Any) -> bool:
        """Remove a Step 11 OutcomeObserver by identity."""
        return self.executor.remove_outcome_observer(observer)

    def list_modules(
        self,
        tags: list[str] | None = None,
        prefix: str | None = None,
    ) -> list[str]:
        """Return sorted list of registered module IDs, optionally filtered.

        Args:
            tags: Only include modules with all specified tags.
            prefix: Only include modules whose ID starts with this prefix.

        Returns:
            Sorted list of module ID strings.
        """
        return self.registry.list(tags=tags, prefix=prefix)

    # ------------------------------------------------------------------
    # Events
    # ------------------------------------------------------------------

    def close(self) -> None:
        """Release the executor resources owned by this client."""
        self.executor.close()

    async def shutdown(self) -> None:
        """Stop admitting calls and unload all modules, including hidden modules.

        Shut down only when every user of the underlying registry is ready to
        stop, including users of an explicitly supplied registry or executor.
        Hosts manage resources they create separately, such as task managers.
        """
        operation = self._start_shutdown(ShutdownOptions(), legacy=True)
        await operation.wait()
        if operation._failure is not None:
            raise operation._failure

    def start_shutdown(self, *, options: ShutdownOptions | None = None) -> LifecycleOperation:
        """Start or rejoin Registry shutdown and close the executor once it drains."""
        _require_lifecycle_loop()
        if options is not None and not isinstance(options, ShutdownOptions):
            raise InvalidInputError(message="Expected ShutdownOptions")
        options = ShutdownOptions() if options is None else options
        _validate_drain_options(options)
        return self._start_shutdown(options, legacy=False)

    def _shutdown(self) -> None:
        operation = self._start_shutdown(ShutdownOptions(), legacy=True)
        operation._join_blocking()
        if operation._failure is not None:
            raise operation._failure

    def _start_shutdown(self, options: ShutdownOptions, *, legacy: bool) -> LifecycleOperation:
        with self._shutdown_lock:
            existing = self._shutdown_operation
            if existing is not None:
                if not legacy or existing._failure is None:
                    self.registry._start_shutdown(
                        options.drain_timeout_ms, options.on_drain_timeout, options.cancel_grace_ms, legacy=False
                    )
                    return existing

            operation = LifecycleOperation("shutdown", event_flush="not_applicable", registry=self.registry)
            operation._start(lambda: self._finish_shutdown(operation), "event_flush")
            source = self.registry._start_shutdown(
                options.drain_timeout_ms, options.on_drain_timeout, options.cancel_grace_ms, legacy=legacy
            )
            operation._attach_source(source)
            self._shutdown_operation = operation
            return operation

    def _finish_shutdown(self, operation: LifecycleOperation) -> None:
        # Do not begin the client stage until Registry ownership is assigned.
        with self._shutdown_lock:
            source = operation._source
        if source is None:
            return
        registry_report = source._join_blocking()
        failure = source._failure
        error = registry_report.error
        try:
            self.close()
        except Exception as cleanup_error:
            logger.exception("Could not release client resources during shutdown")
            error = error or LifecycleError._from_exception(cleanup_error, "event_flush")
            failure = failure or cleanup_error
        operation._complete(error=error, failure=failure, event_flush="not_applicable")
