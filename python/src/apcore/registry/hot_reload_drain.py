"""Registry drain coordination, watched replacement and managed reload."""

from __future__ import annotations

import asyncio
import inspect
import logging
import threading
import time
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, Callable, Literal

from apcore.cancel import CancelToken
from apcore.errors import ErrorCodes, InvalidInputError, ModuleError, ModuleLoadError, ModuleNotFoundError
from apcore.lifecycle import (
    DrainAbortedContext,
    DrainContext,
    LifecycleError,
    LifecycleOperation,
    ReloadOptions,
    _AbortReason,
    _ReloadDrainAction,
    _lifecycle_callback,
    _validate_duration,
)
from apcore.registry.metadata import parse_dependencies
from apcore.registry.registry import (
    DEFAULT_MODULE_VERSION,
    _ModuleRegistration,
    _RegistrationSnapshot,
    _WatchedReplacement,
    _call_lifecycle_hook,
    _ensure_schema_adapter,
    _has_running_loop,
    _prepare_discovered_module,
)

from apcore.registry.validation import validate_module

if TYPE_CHECKING:
    from apcore.registry.registry import Registry, _PendingUnload
    from apcore.registry.types import DiscoveredModule

# Preserve the logger name consumed by existing hosts.
logger = logging.getLogger("apcore.registry.registry")


@dataclass
class _DrainProgress:
    finished: bool = False
    error: LifecycleError | None = None


def run_managed_drain(
    registry: Registry,
    operation: LifecycleOperation,
    index: int,
    module_id: str,
    generation: object,
    registration: _RegistrationSnapshot,
    ready: threading.Event,
    deadline: float,
    drain_timeout_ms: int,
    reason: Literal["unregister", "reload", "shutdown"],
    *,
    reload_policy: _ReloadDrainAction = "continue_waiting",
    cancel_grace_ms: int | None = None,
) -> tuple[_AbortReason | None, LifecycleError | None, bool]:
    token = CancelToken()
    context = DrainContext(operation._id, module_id, reason, token, deadline)
    registry._emit_lifecycle(
        "module_drain_started",
        operation,
        module_id,
        {
            "reason_kind": reason,
            "drain_timeout_ms": drain_timeout_ms,
        },
    )
    progress = _begin_drain_hooks(registry, operation, index, module_id, registration, context)
    with registry._lifecycle_changed:
        registry._lifecycle_changed.wait_for(
            lambda: progress.finished and (ready.is_set() or (reason == "reload" and progress.error is not None)),
            timeout=max(0, deadline - time.monotonic()),
        )
        active = registry._ref_counts.get(module_id, 0)
        error_won = reason == "reload" and progress.finished and progress.error is not None
        timed_out = not error_won and (not progress.finished or active > 0)
        hook_running = not progress.finished
        scopes = (
            tuple(registry._invocation_tokens.get(generation, ())) if timed_out and cancel_grace_ms is not None else ()
        )
    grace_deadline = None
    if timed_out:
        operation._update_module(index, drain_timed_out=True)
        action = "cancel_then_force" if cancel_grace_ms is not None else reload_policy
        registry._emit_lifecycle(
            "module_drain_timed_out",
            operation,
            module_id,
            {
                "reason_kind": reason,
                "action": action,
                "active_count": active,
            },
            severity="warn",
        )
        if hook_running:
            _signal_lifecycle_token(token)
        if cancel_grace_ms is not None:
            grace_deadline = time.monotonic() + cancel_grace_ms / 1000
            for scope in scopes:
                _signal_lifecycle_token(scope)
    with registry._lifecycle_changed:
        registry._lifecycle_changed.wait_for(lambda: progress.finished)
    if reason == "reload":
        if timed_out and reload_policy == "abort_reload":
            return "drain_timeout", LifecycleError(ErrorCodes.RELOAD_FAILED, "draining"), timed_out
        if progress.error is not None:
            return "drain_error", progress.error, timed_out
    ready.wait(timeout=None if grace_deadline is None else max(0, grace_deadline - time.monotonic()))
    return None, progress.error, timed_out


def _signal_lifecycle_token(token: CancelToken) -> None:
    try:
        token.cancel()
    except Exception as error:
        logger.warning("Lifecycle cancellation listener failed: %s", type(error).__name__)


def _begin_drain_hooks(
    registry: Registry,
    operation: LifecycleOperation,
    index: int,
    module_id: str,
    registration: _RegistrationSnapshot,
    context: DrainContext,
) -> _DrainProgress:
    progress = _DrainProgress()

    def run() -> None:
        try:
            for instance in registration.instances():
                try:
                    hook = getattr(instance, "on_drain", None)
                    if callable(hook):
                        operation._update_module(index, active_hook="on_drain")
                        with _lifecycle_callback(registry, operation._id):
                            _call_lifecycle_hook(
                                hook, (context,), registration.hook_loop(instance), module_id, "on_drain"
                            )
                except BaseException as error:
                    progress.error = progress.error or LifecycleError._from_exception(error, "draining")
        finally:
            operation._update_module(index, active_hook=None)
            with registry._lifecycle_changed:
                progress.finished = True
                registry._lifecycle_changed.notify_all()

    try:
        if any(callable(getattr(instance, "on_drain", None)) for instance in registration.instances()):
            threading.Thread(target=run, name="apcore-module-drain", daemon=True).start()
        else:
            progress.finished = True
    except Exception as error:
        progress.error = LifecycleError._from_exception(error, "draining")
        progress.finished = True
    return progress


def start_managed_reload(
    registry: Registry,
    module_ids: list[str],
    drain_timeout_ms: int,
    policy: _ReloadDrainAction,
    on_reloaded: Callable[[str, str, str, str], None],
    *,
    exact: bool = False,
    prepared: _WatchedReplacement | None = None,
) -> LifecycleOperation:
    with registry._lock:
        registry._require_open()
        plan = [
            (module_id, generation, registry._snapshot_registration(module_id))
            for module_id, generation in registry._snapshot_generations(iter(module_ids))
        ]
    for module_id, generation, registration in plan:
        if generation is None or registration is None:
            if exact:
                raise ModuleNotFoundError(module_id=module_id)
            continue
        for module in registration.instances():
            if callable(getattr(module, "on_drain", None)) and not callable(getattr(module, "on_drain_aborted", None)):
                raise InvalidInputError(
                    message=f"Module '{module_id}' must pair on_drain with on_drain_aborted for managed reload"
                )
    operation = LifecycleOperation("reload", registry=registry)
    operation._set_modules(iter(module_ids))
    if not plan:
        operation._complete()
        return operation

    def run() -> None:
        try:
            for index, (module_id, generation, registration) in enumerate(plan):
                _run_managed_reload(
                    registry,
                    operation,
                    index,
                    module_id,
                    generation,
                    registration,
                    drain_timeout_ms,
                    policy,
                    on_reloaded,
                    prepared,
                )
            operation._complete()
        finally:
            if prepared is not None:
                _finish_watched_replacement(registry, prepared)

    operation._start(run, "loading")
    return operation


def _run_managed_reload(
    registry: Registry,
    operation: LifecycleOperation,
    index: int,
    module_id: str,
    generation: object | None,
    registration: _RegistrationSnapshot | None,
    timeout_ms: int,
    policy: _ReloadDrainAction,
    on_reloaded: Callable[[str, str, str, str], None],
    prepared: _WatchedReplacement | None,
) -> None:
    with registry._lock:
        if (
            registry._closed
            or generation is None
            or registration is None
            or (prepared is not None and prepared.generation is not generation)
            or registry._lease_generations.get(module_id) is not generation
            or module_id in registry._draining
            or module_id in registry._in_flight
            or module_id in registry._unavailable
            or (current := registry._snapshot_registration(module_id)) is None
            or current.module is not registration.module
            or current.versions.keys() != registration.versions.keys()
            or any(current.versions[key] is not value for key, value in registration.versions.items())
        ):
            conflict = LifecycleError(ErrorCodes.MODULE_RELOAD_CONFLICT, "draining")
            operation._update_module(index, phase="done", outcome="failed", error=conflict, compensation="not_required")
            return
        ready = registry._mark_draining(module_id)
        deadline = time.monotonic() + timeout_ms / 1000
        operation._update_module(index, phase="draining")
    abort, error, timed_out = run_managed_drain(
        registry,
        operation,
        index,
        module_id,
        generation,
        registration,
        ready,
        deadline,
        timeout_ms,
        "reload",
        reload_policy=policy,
    )
    if abort is not None:
        _recover_managed_reload(registry, operation, index, module_id, registration, abort, error)
        return

    with registry._lifecycle_changed:
        if registry._closed:
            registry._draining.discard(module_id)
            registry._drain_events.pop(module_id, None)
            registry._lifecycle_changed.notify_all()
            conflict = LifecycleError(ErrorCodes.MODULE_RELOAD_CONFLICT, "draining")
            operation._update_module(index, phase="done", outcome="failed", error=conflict, compensation="not_required")
            return
        pending = registry._detach_registration(module_id)
        registry._in_flight.add(module_id)
    assert pending is not None
    pending.drain_timed_out = timed_out
    _replace_managed_generation(registry, operation, index, module_id, pending, on_reloaded, prepared)


def _recover_managed_reload(
    registry: Registry,
    operation: LifecycleOperation,
    index: int,
    module_id: str,
    registration: _RegistrationSnapshot,
    abort: _AbortReason,
    error: LifecycleError | None,
) -> None:
    operation._update_module(index, phase="recovering", abort_reason=abort)
    context = DrainAbortedContext(operation._id, module_id, abort, CancelToken())
    recovery_error = None
    for module in registration.instances():
        try:
            hook = getattr(module, "on_drain_aborted", None)
            if callable(getattr(module, "on_drain", None)) and callable(hook):
                operation._update_module(index, active_hook="on_drain_aborted")
                with _lifecycle_callback(registry, operation._id):
                    _call_lifecycle_hook(
                        hook, (context,), registration.hook_loop(module), module_id, "on_drain_aborted"
                    )
        except BaseException as failure:
            recovery_error = recovery_error or LifecycleError._from_exception(failure, "recovering")
    with registry._lifecycle_changed:
        ready = recovery_error is None and not registry._closed
        if not ready:
            registry._unavailable.add(module_id)
        registry._draining.discard(module_id)
        registry._drain_events.pop(module_id, None)
        registry._lifecycle_changed.notify_all()
    outcome = "retained_ready" if ready else "retained_unavailable"
    operation._update_module(
        index,
        phase="done",
        active_hook=None,
        outcome=outcome,
        error=recovery_error or error,
        compensation="not_required",
    )
    registry._emit_lifecycle(
        "module_drain_recovered",
        operation,
        module_id,
        {
            "abort_reason": abort,
            "outcome": outcome,
        },
        severity="info" if ready else "error",
    )


def _replace_managed_generation(
    registry: Registry,
    operation: LifecycleOperation,
    index: int,
    module_id: str,
    pending: _PendingUnload,
    on_reloaded: Callable[[str, str, str, str], None],
    prepared: _WatchedReplacement | None,
) -> None:
    old = pending.registration
    state = None
    phase = "unloading"
    try:
        operation._update_module(index, phase="unloading")
        try:
            if callable(getattr(old.module, "on_suspend", None)):
                operation._update_module(index, active_hook="on_suspend")
                with _lifecycle_callback(registry, operation._id):
                    state = registry._call_on_suspend(module_id, old.module, old.hook_loop(old.module))
        finally:
            operation._update_module(index, active_hook=None)
            unload_error = registry._finish_unload(pending, operation, index)
        if unload_error is not None:
            raise ModuleError(unload_error.code, "Module unload failed")
        phase = "loading"
        operation._update_module(index, phase="loading")
        if prepared is None:
            replacement = _replacement_snapshot(registry, module_id, old)
        else:
            with registry._lock:
                _require_current_watched_source(registry, module_id, prepared)
            replacement = prepared.registration
        _activate_managed_snapshot(registry, operation, index, module_id, replacement, state, watched=prepared)
    except BaseException as failure:
        error = (
            LifecycleError(ErrorCodes.MODULE_LOAD_ERROR, "loading")
            if phase == "loading" and not isinstance(failure, ModuleError)
            else LifecycleError._from_exception(failure, phase)
        )
        if prepared is not None and not prepared.source.is_file():
            # Deletion is terminal for this source. Never republish its old registration.
            compensation = "not_required"
        else:
            restored = _compensate_managed_reload(registry, operation, index, module_id, old, state, watched=prepared)
            compensation = "restored" if restored else "failed"
        operation._update_module(
            index, phase="done", active_hook=None, outcome="failed", error=error, compensation=compensation
        )
        registry._emit_lifecycle(
            "module_reload_failed",
            operation,
            module_id,
            {
                "phase": error.phase,
                "error_code": error.code,
                "compensation": compensation,
            },
            severity="error",
        )
        return
    finally:
        with registry._lock:
            registry._clear_loading(module_id)

    previous_version = str(old.metadata.get("version") or DEFAULT_MODULE_VERSION)
    new_version = str(replacement.metadata.get("version") or DEFAULT_MODULE_VERSION)
    operation._update_module(index, phase="done", outcome="reloaded", compensation="not_required")
    try:
        on_reloaded(module_id, previous_version, new_version, operation._id)
    except Exception as failure:
        logger.warning("Could not record successful reload of %s: %s", module_id, type(failure).__name__)


def _compensate_managed_reload(
    registry: Registry,
    operation: LifecycleOperation,
    index: int,
    module_id: str,
    registration: _RegistrationSnapshot,
    state: dict[str, Any] | None,
    *,
    watched: _WatchedReplacement | None = None,
) -> bool:
    try:
        with registry._lock:
            registry._require_open()
        _activate_managed_snapshot(registry, operation, index, module_id, registration, state, watched=watched)
        return True
    except BaseException as failure:
        logger.error("Managed reload compensation failed for %s: %s", module_id, type(failure).__name__)
        return False


def _activate_managed_snapshot(
    registry: Registry,
    operation: LifecycleOperation,
    index: int,
    module_id: str,
    registration: _RegistrationSnapshot,
    state: dict[str, Any] | None,
    *,
    watched: _WatchedReplacement | None = None,
) -> None:
    initialized = []
    try:
        with _lifecycle_callback(registry, operation._id):
            for module in registration.instances():
                loop = registration.hook_loop(module)
                registry._validate_hook_adapter(module_id, module, loop)
                hook = getattr(module, "on_load", None)
                if callable(hook):
                    operation._update_module(index, phase="loading", active_hook="on_load")
                    _call_lifecycle_hook(hook, (), loop, module_id, "on_load")
                initialized.append(module)
                if module is registration.module and state is not None and callable(getattr(module, "on_resume", None)):
                    operation._update_module(index, phase="resuming", active_hook="on_resume")
                    registry._call_on_resume(module_id, module, state, loop)
            operation._update_module(index, active_hook=None)
            with registry._lock:
                registry._require_open()
                if watched is not None and registration is watched.registration:
                    _require_current_watched_source(registry, module_id, watched)
                elif watched is not None and not watched.source.is_file():
                    raise ModuleLoadError(module_id, "Watched module source was deleted before restoration")
                registry._publish_snapshot(module_id, registration)
            registry._trigger_event("register", module_id, registration.module)
    except BaseException:
        with _lifecycle_callback(registry, operation._id):
            for module in reversed(initialized):
                registry._call_on_unload(module_id, module, hook_loop=registration.hook_loop(module))
        raise


def _replacement_snapshot(registry: Registry, module_id: str, old: _RegistrationSnapshot) -> _RegistrationSnapshot:
    loop = old.hook_loop(old.module)
    source = None
    metadata: dict[str, Any] = {}
    if registry._custom_discoverer is not None:
        roots = [str(root["root"]) for root in registry._extension_roots]
        modules = registry._custom_discoverer.discover(roots)
        match = next(
            (entry for entry in modules if isinstance(entry, dict) and entry.get("module_id") == module_id), None
        )
        if match is None or "module" not in match:
            raise ModuleLoadError(module_id, "The replacement was not discovered")
        module = match["module"]
        errors = validate_module(module, programmatic=True)
        if not errors and registry._custom_validator is not None:
            errors = registry._custom_validator.validate(module)
        if errors:
            raise ModuleLoadError(module_id, "The replacement is not a valid module")
        _ensure_schema_adapter(module, normalize_legacy_none=True)
    else:
        candidates = (
            [_watched_candidate(registry, old.source_path)]
            if old.source_path is not None
            else _reload_source_candidates(registry, module_id)
        )
        target = next((item for item in candidates if item is not None and item.canonical_id == module_id), None)
        if target is None:
            raise ModuleLoadError(module_id, "The replacement source was not discovered")
        selected = registry._filesystem_discovery().load_candidates([target])
        if not selected:
            raise ModuleLoadError(module_id, "The replacement source was invalid")
        source = target.file_path
        metadata = selected[0].metadata
        module = selected[0].entry_point()
    merged = _prepare_discovered_module(module_id, module, metadata)
    version = registry._effective_version(module, metadata)
    deps = parse_dependencies(metadata.get("dependencies"))
    with registry._lock:
        failure = registry._discovery_dependency_error(module_id, deps)
    if failure is not None:
        raise failure
    registration = _ModuleRegistration(module, merged, metadata, loop)
    return _RegistrationSnapshot(module, merged, {version: registration}, source)


def _reload_source_candidates(registry: Registry, module_id: str) -> list[DiscoveredModule]:
    return registry._filesystem_discovery().reload_source_candidates(module_id)


def watch(registry: Registry, *, lifecycle: ReloadOptions | None = None) -> None:
    """Start watching extension directories for file changes.

    Requires the optional ``watchdog`` dependency.
    Raises ImportError if watchdog is not installed.
    """
    hook_loop = None
    if lifecycle is not None:
        if not isinstance(lifecycle, ReloadOptions):
            raise InvalidInputError(message="Expected ReloadOptions for watch lifecycle")
        _validate_duration("drain_timeout_ms", lifecycle.drain_timeout_ms)
        if lifecycle.drain_timeout_ms is None or lifecycle.on_drain_timeout not in (
            "continue_waiting",
            "abort_reload",
        ):
            raise InvalidInputError(message="Invalid watch lifecycle policy")
        if _has_running_loop():
            hook_loop = asyncio.get_running_loop()
    from apcore.registry.watcher import load_observer_factory

    create_observer = load_observer_factory()

    with registry._lock:
        registry._require_open()
        if registry._observer is not None:
            return
        observer = create_observer(registry, registry._extension_roots)
        registry._watch_lifecycle = lifecycle
        registry._watch_hook_loop = hook_loop
        observer.start()
        registry._observer = observer


def unwatch(registry: Registry) -> None:
    """Stop watching extension directories for file changes."""
    with registry._lock:
        observer = registry._observer
        registry._observer = None
        registry._watch_lifecycle = None
        registry._watch_hook_loop = None
        registry._watched_replacements.clear()
    if observer is not None:
        observer.stop()
        observer.join()


def _watched_candidate(registry: Registry, path: Path) -> DiscoveredModule | None:
    return registry._filesystem_discovery().watched_candidate(path)


def handle_file_change(registry: Registry, path: str) -> None:
    """Handle a file modification or creation event.

    Performs arbitrary-Python import (``resolve_entry_point``) and user
    hooks (``on_suspend``/``on_unload``/``on_resume``) OUTSIDE
    ``registry._lock`` so a slow or re-entrant module cannot block unrelated
    registry queries or deadlock a callback that calls back into the
    registry. Lock is acquired only for the two short atomic sections:
    capturing the old module's snapshot + state maps, and inserting the
    new instance into all internal maps (``_modules``, ``_module_meta``,
    ``_lowercase_map``, ``_versioned_modules``).
    """
    if defer_watched_change(registry, path):
        return
    # Phase 1 (outside lock): compile + instantiate + validate new module.
    try:
        candidate = _watched_candidate(registry, Path(path))
        if candidate is None:
            return
        new_id = candidate.canonical_id
        source = candidate.file_path
        with registry._lock:
            if new_id in registry._modules and registry._module_sources.get(new_id) != source:
                logger.warning("Hot reload skipped '%s' because it is registered from another source", new_id)
                return
            managed = registry._watch_lifecycle is not None
        revision = _source_revision(source) if managed else None
        metadata, cls = registry._filesystem_discovery().load_watched_entry_point(candidate)
    except Exception as e:
        logger.warning("Hot reload failed to resolve entry point for %s: %s", path, e)
        return

    try:
        instance = cls()
    except Exception as e:
        logger.warning("Hot reload failed to instantiate class from %s: %s", path, e)
        return

    validation_errors = validate_module(instance)
    if validation_errors:
        logger.warning(
            "Hot reload rejected module from %s: validation failed (%s)",
            path,
            "; ".join(validation_errors),
        )
        return

    try:
        effective_version = registry._effective_version(instance, metadata)
        merged_meta = _prepare_discovered_module(new_id, instance, metadata)
    except Exception as error:
        logger.warning("Hot reload rejected module from %s: %s", path, error)
        return

    if registry._custom_validator is not None:
        try:
            errors = registry._custom_validator.validate(instance)
        except Exception as e:
            logger.warning(
                "Hot reload rejected module from %s: custom validator raised: %s",
                path,
                e,
            )
            return
        if errors:
            logger.warning("Hot reload rejected module from %s: %s", path, "; ".join(errors))
            return

    # Reuse the registration's adapter on the watcher thread. An opted-in
    # watcher can also introduce async-capable registrations on its loop.
    with registry._lock:
        if registry._closed or new_id in registry._in_flight or new_id in registry._draining:
            return
        exists = new_id in registry._modules
        current = registry._snapshot_registration(new_id)
        hook_loop = current.hook_loop(current.module) if current is not None else registry._watch_hook_loop
        options = registry._watch_lifecycle
        if exists and options is not None:
            watched_generation = registry._lease_generations.setdefault(new_id, object())
        else:
            watched_generation = None
        if not exists:
            registry._in_flight.add(new_id)
    if watched_generation is not None and options is not None:
        _start_watched_replacement(
            registry,
            new_id,
            instance,
            source,
            effective_version,
            metadata,
            merged_meta,
            hook_loop,
            watched_generation,
            options,
            revision,
        )
        return
    old_registration: _RegistrationSnapshot | None = None
    suspended_state: dict[str, Any] | None = None
    if exists:
        detached = registry._detach_after_drain(new_id, reserve_replacement=True, source_path=source)
        if detached is None:
            return
        pending, clean = detached
        old_registration = pending.registration
        # Phase 3: run hooks on the old module outside the registry lock.
        suspended_state = registry._capture_state_and_unload(pending, clean)

    with registry._resume_on_load(new_id, suspended_state):
        if not registry._invoke_on_load(new_id, instance, hook_loop=hook_loop):
            _restore_after_failed_hot_reload(registry, new_id, old_registration, suspended_state)
            return
        with registry._ready_to_publish(new_id, instance, hook_loop=hook_loop) as admitted:
            if not admitted:
                return
            registration = _ModuleRegistration(instance, merged_meta, metadata, hook_loop)
            registry._publish_snapshot(
                new_id, _RegistrationSnapshot(instance, merged_meta, {effective_version: registration}, source)
            )

    # Phase 5 (outside lock): notify observers of the initialized module.
    registry._trigger_event("register", new_id, instance)


def _start_watched_replacement(
    registry: Registry,
    module_id: str,
    module: Any,
    source: Path,
    version: str,
    metadata: dict[str, Any],
    merged_meta: dict[str, Any],
    loop: asyncio.AbstractEventLoop | None,
    generation: object,
    options: ReloadOptions,
    revision: tuple[int, int, int, int] | None,
) -> None:
    try:
        registry._validate_hook_adapter(module_id, module, loop)
        if inspect.iscoroutinefunction(getattr(module, "on_load", None)) and (loop is None or not loop.is_running()):
            raise ModuleLoadError(module_id, "Async on_load requires an available lifecycle event loop")
        registration = _ModuleRegistration(module, merged_meta, metadata, loop)
        replacement = _RegistrationSnapshot(module, merged_meta, {version: registration}, source)
        watched = _WatchedReplacement(generation, replacement, source, revision)
        with registry._lock:
            if registry._closed or registry._watch_lifecycle is not options or source in registry._watched_replacements:
                return
            registry._watched_replacements[source] = watched
        try:
            registry._start_managed_reload(
                [module_id],
                options.drain_timeout_ms,
                options.on_drain_timeout,
                lambda *_: None,
                exact=True,
                prepared=watched,
            )
        except BaseException:
            with registry._lock:
                if registry._watched_replacements.get(source) is watched:
                    registry._watched_replacements.pop(source)
            raise
    except Exception as error:
        logger.warning("Watcher could not start reload for '%s': %s", module_id, type(error).__name__)


def _source_revision(source: Path) -> tuple[int, int, int, int] | None:
    try:
        details = source.stat()
    except OSError:
        return None
    return (details.st_dev, details.st_ino, details.st_mtime_ns, details.st_size)


def defer_watched_change(registry: Registry, path: str) -> bool:
    """Keep one pending refresh per source while its replacement owns admission."""
    with registry._lock:
        if not registry._watched_replacements:
            return False
    try:
        source = Path(path).resolve()
    except (OSError, RuntimeError):
        return False
    with registry._lock:
        watched = registry._watched_replacements.get(source)
        if watched is None:
            return False
        watched.refresh |= _source_revision(source) != watched.revision
        return True


def _require_current_watched_source(registry: Registry, module_id: str, watched: _WatchedReplacement) -> None:
    """Check the candidate revision and watcher ownership under the Registry lock."""
    if registry._watched_replacements.get(watched.source) is not watched:
        raise ModuleLoadError(module_id, "Watcher stopped before module replacement")
    watched.refresh |= _source_revision(watched.source) != watched.revision
    if watched.refresh or watched.revision is None:
        raise ModuleLoadError(module_id, "Watched module source changed during replacement")


def _finish_watched_replacement(registry: Registry, watched: _WatchedReplacement) -> None:
    with registry._lock:
        if registry._watched_replacements.get(watched.source) is not watched:
            return
        registry._watched_replacements.pop(watched.source)
        if registry._closed or registry._watch_lifecycle is None:
            return
        revision = _source_revision(watched.source)
        if not watched.refresh and revision == watched.revision:
            return
    if revision is None:
        registry._handle_file_deletion(str(watched.source))
    else:
        registry._handle_file_change(str(watched.source))


def _restore_after_failed_hot_reload(
    registry: Registry,
    module_id: str,
    registration: _RegistrationSnapshot | None,
    suspended_state: dict[str, Any] | None,
) -> None:
    """Republish the previous instance after a hot reload failed to load.

    D-123, applying D-112 rules 2-4 to the watch-driven path. Phase 2 has
    already unregistered the old instance and Phase 3 has already run its
    ``on_unload``, so restoring it means re-running ``on_load`` — a module
    republished without it would be visible but torn down, which D-112 rule
    2 names as the state this whole decision exists to avoid.

    When the restoring load ALSO fails the module stays unavailable
    (D-112 rule 3): there is no good state left to return to, and publishing
    a module whose load hook failed is the defect the deferred-publish rule
    exists to prevent. Nothing is restored when the reload created a module
    that did not previously exist — there is no previous instance to return
    to, and the file simply failed to load.
    """
    if registration is None:
        logger.error(
            "Hot reload of '%s' failed its on_load() and there was no previous "
            "instance to restore; the module is not registered.",
            module_id,
        )
        return

    if not registry._restore_registration(module_id, registration, suspended_state):
        logger.error(
            "Hot reload of '%s' failed its on_load(), and re-loading the previous "
            "instance failed as well; the module stays unavailable (D-112 rule 3).",
            module_id,
        )
        return

    logger.warning(
        "Hot reload of '%s' failed its on_load(); the previous instance was restored.",
        module_id,
    )


def handle_file_deletion(registry: Registry, path: str) -> None:
    """Drain the module, then unload it when its source file is deleted."""
    if defer_watched_change(registry, path):
        return
    try:
        source = Path(path).resolve()
    except (OSError, RuntimeError):
        logger.warning("Hot reload could not resolve deleted path %s", path)
        return
    if source.exists():
        return
    with registry._lock:
        module_ids = [module_id for module_id, file_path in registry._module_sources.items() if file_path == source]
    for module_id in module_ids:
        detached = registry._detach_after_drain(module_id, source_path=source)
        if detached is not None:
            registry._finish_unload(detached[0])
