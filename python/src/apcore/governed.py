"""0.35 Governed Assembly Mode PEP engine (P0-1 & P0-2 normative pipeline)."""

from __future__ import annotations

import asyncio
import inspect
import json
import logging
import uuid
from collections import OrderedDict
from collections.abc import AsyncGenerator, Awaitable, Callable
from copy import deepcopy
from dataclasses import dataclass, field, replace
from datetime import datetime
from enum import Enum
from functools import partial
from typing import Any, NoReturn, get_args, get_origin

from pydantic import AliasPath, BaseModel
from pydantic_core import PydanticUndefined

from apcore._post_validation_policy import (
    _argument_digest,
    _native_annotation,
    _project_function_arguments,
    _project_function_value,
)
from apcore._sync_bridge import _SyncBridge
from apcore.approval import (
    ApprovalBinding,
    ApprovalRequest,
    ApprovalResult,
    GovernedApprovalHandler,
)
from apcore.audit import (
    AuditAck,
    AuditFailurePolicy,
    AuditOutcome,
    AuditRecord,
    AuditRecoveryPayload,
    AuditSink,
    ExecutionState,
    ModuleOutcome,
)
from apcore.authorizer import (
    AccessDecision,
    AuthorizationPhase,
    AuthorizationRequest,
    Authorizer,
)
from apcore.builtin_steps import _read_module_timeout_ms, _validate_module_payload
from apcore.cancel import (
    ExecutionCancelledError,
    _await_with_cancellation,
    _AwaitDeadlineExpired,
    _consume_task_result,
    deadline_race_error_code,
)
from apcore.clock import Clock, SystemClock
from apcore.context import _APPROVAL_TOKEN_KEY, Context
from apcore.decorator import FunctionModule
from apcore.errors import (
    ACLDeniedError,
    ApprovalDeniedError,
    ApprovalPendingError,
    ApprovalTimeoutError,
    AuditPostCommitError,
    AuditReservationError,
    CallBudgetExceededError,
    InvalidInputError,
    ModuleDisabledError,
    ModuleError,
    ModuleExecuteError,
    ModuleTimeoutError,
    PolicyEvaluationError,
    SchemaValidationError,
)
from apcore.middleware import Middleware
from apcore.middleware.manager import MiddlewareManager
from apcore.module import ModuleAnnotations, PreflightCheckResult, PreflightResult, PreviewResult
from apcore.pipeline import PipelineTrace, StepResult, StepTrace
from apcore.policy import ExecutionPolicy, strip_approval_token
from apcore.registry.registry import GenerationHandle, Registry
from apcore.schema.annotations import governance_union
from apcore.schema.hardening import validate_schema_dict, warn_format_violations
from apcore.streaming import _StreamObservation
from apcore.utils.call_chain import DEFAULT_MAX_CALL_DEPTH, DEFAULT_MAX_MODULE_REPEAT, guard_call_chain
from apcore.utils.error_propagation import propagate_error
from apcore.utils.module_output import _validation_property_name, normalize_module_output
from apcore.utils.redaction import redact_sensitive

__all__ = [
    "InvocationSnapshot",
    "GovernedConfig",
    "run_governed_call",
    "run_governed_preflight",
    "run_governed_stream",
]

_DIGEST_ENCODING_VERSION = "apcore-canon-v1"
_VALID_PHASE1_VERDICTS = frozenset({"allow", "allow_conditional", "deny", "require_approval"})
_VALID_PHASE2_VERDICTS = frozenset({"allow", "deny", "require_approval"})
_MAX_DIAGNOSTICS = 1024
_logger = logging.getLogger(__name__)


@dataclass(frozen=True)
class InvocationSnapshot:
    """Detached, immutable invocation snapshot created at Step 5 (0.35 Core Contracts §2.4)."""

    registry_namespace: str
    resolved_module_id: str
    module_version: str
    version_slot: str
    registration_generation: int
    caller_id: str | None
    identity_projection: str | None
    inputs: dict[str, Any]
    canonical_args_digest: str
    redacted_inputs: dict[str, Any]
    digest_encoding_version: str = _DIGEST_ENCODING_VERSION
    _native_inputs: dict[str, Any] | None = field(default=None, repr=False, compare=False)
    _approval_description: str | None = field(default=None, repr=False, compare=False)
    _approval_tags: tuple[str, ...] = field(default=(), repr=False, compare=False)

    def _inputs_for_dispatch(self) -> dict[str, Any]:
        return deepcopy(self.inputs if self._native_inputs is None else self._native_inputs)


@dataclass
class GovernedConfig:
    """Configuration for Governed Assembly Mode on Executor."""

    authorizer: Authorizer | None = None
    audit_sink: AuditSink | None = None
    audit_failure_policy: AuditFailurePolicy = "fail_closed"
    approval_handler: GovernedApprovalHandler | None = None
    policy: ExecutionPolicy | None = None
    clock: Clock | None = None
    normalizers: tuple[Callable[[str, dict[str, Any], Context[Any]], dict[str, Any]], ...] = ()
    last_diagnostic: AuditRecoveryPayload | None = None
    diagnostics: OrderedDict[str, AuditRecoveryPayload] = field(default_factory=OrderedDict)
    _slot_locks: dict[tuple[str, str], asyncio.Lock] = field(default_factory=dict, repr=False)
    _execution_cleanup_tasks: set[asyncio.Task[None]] = field(default_factory=set, init=False, repr=False)

    def record_diagnostic(self, context: Context[Any], payload: AuditRecoveryPayload) -> None:
        self.last_diagnostic = payload
        context._audit_diagnostic = payload
        if context._active_audit_capture is not None:
            context._active_audit_capture.payload = payload
        diags = context.data.setdefault("_apcore.audit_diagnostics", {})
        if isinstance(diags, dict):
            diags[payload.attempt_id] = payload.to_dict()
        self.diagnostics[payload.attempt_id] = payload
        self.diagnostics.move_to_end(payload.attempt_id)
        while len(self.diagnostics) > _MAX_DIAGNOSTICS:
            self.diagnostics.popitem(last=False)

    def diagnostic_for(self, attempt_id: str) -> AuditRecoveryPayload | None:
        return self.diagnostics.get(attempt_id)

    def slot_lock(self, slot_key: tuple[str, str]) -> asyncio.Lock:
        lock = self._slot_locks.get(slot_key)
        if lock is None:
            lock = asyncio.Lock()
            self._slot_locks[slot_key] = lock
        return lock


def _identity_projection(context: Context[Any]) -> str | None:
    ident = context.identity
    if ident is None:
        return None
    auth_key = ident.authority_key()
    # Canonical JSON array encoding prevents colon-delimiter collision between distinct identity tuples.
    return json.dumps([ident.type, ident.id, auth_key], separators=(",", ":"), ensure_ascii=False)


def _monotonic_deadline_ms(deadline_epoch_s: float, clock: Clock) -> int:
    wall = clock.wall_utc_ms()
    target_ms = int(deadline_epoch_s * 1000)
    if wall is not None:
        return clock.monotonic_ms() + (target_ms - wall)
    return target_ms


def _set_global_timeout(context: Context[Any], clock: Clock, timeout_ms: int) -> None:
    context.clock = clock
    if context._governed_deadline_ms is not None:
        return
    if context.global_deadline is not None:
        context._governed_deadline_ms = _monotonic_deadline_ms(context.global_deadline, clock)
    elif timeout_ms > 0:
        now = clock.monotonic_ms()
        wall = clock.wall_utc_ms()
        context._governed_deadline_ms = now + timeout_ms
        context.global_deadline = ((now if wall is None else wall) + timeout_ms) / 1000


def _execution_deadline(context: Context[Any], clock: Clock, timeout_ms: int) -> tuple[int | None, int]:
    global_deadline = context._governed_deadline_ms
    execution_start = clock.monotonic_ms()
    deadline = global_deadline
    if timeout_ms > 0:
        module_deadline = execution_start + timeout_ms
        deadline = module_deadline if global_deadline is None else min(module_deadline, global_deadline)
    return deadline, max(0, deadline - execution_start) if deadline is not None else 0


def _deep_merge_chunk(target: dict[str, Any], chunk: dict[str, Any], depth: int = 0, max_depth: int = 32) -> None:
    if depth >= max_depth:
        target.update(deepcopy(chunk))
        return
    for key, val in chunk.items():
        existing = target.get(key)
        if isinstance(existing, dict) and isinstance(val, dict):
            _deep_merge_chunk(existing, val, depth + 1, max_depth)
        else:
            target[key] = deepcopy(val)


def _invalid_stream_chunk(index: int, value: Any) -> InvalidInputError:
    actual_type = {bool: "bool", int: "number", float: "number", str: "string", list: "array", type(None): "null"}
    return InvalidInputError(
        message=f"Streaming chunk at index {index} is not a JSON object",
        details={
            "code": "STREAM_CHUNK_NOT_OBJECT",
            "chunk_index": index,
            "actual_type": actual_type.get(type(value), type(value).__name__),
        },
    )


def _normalize_execution_output(module_id: str, output: Any) -> dict[str, Any]:
    normalized = normalize_module_output(output)
    if normalized is None:
        raise ModuleExecuteError(module_id=module_id, message="Return value cannot be None")
    if not isinstance(normalized, dict):
        raise ModuleExecuteError(module_id=module_id, message="Return value must be Map")
    return normalized


async def _execute_module(module: Any, inputs: dict[str, Any], context: Context[Any]) -> Any:
    execute = module.execute

    def invoke() -> Any:
        if context.cancel_token is not None:
            context.cancel_token.check()
        return execute(inputs, context)

    result = invoke() if inspect.iscoroutinefunction(execute) else await asyncio.to_thread(invoke)
    return await result if inspect.isawaitable(result) else result


def _track_execution_cleanup(config: GovernedConfig, cleanup: asyncio.Task[None]) -> None:
    config._execution_cleanup_tasks.add(cleanup)
    cleanup.add_done_callback(config._execution_cleanup_tasks.discard)
    _SyncBridge.retain_invocation(cleanup)


def _identity_dict(context: Context[Any]) -> dict[str, Any] | None:
    ident = context.identity
    if ident is None:
        return None
    return {
        "id": ident.id,
        "type": ident.type,
        "roles": list(ident.roles),
    }


def _extract_credential(raw_inputs: dict[str, Any] | None) -> tuple[dict[str, Any], str | None]:
    if not raw_inputs:
        return {}, None
    if _APPROVAL_TOKEN_KEY in raw_inputs:
        cred = raw_inputs[_APPROVAL_TOKEN_KEY]
        if not isinstance(cred, str) or not cred.strip():
            raise InvalidInputError(message="_approval_token must be a non-empty string")
        cleaned = strip_approval_token(raw_inputs) or {}
        return deepcopy(cleaned), cred
    return deepcopy(raw_inputs), None


def _validate_against_schema(schema: Any, data: dict[str, Any], *, label: str, module_id: str) -> dict[str, Any]:
    if schema is None:
        return deepcopy(data)
    if isinstance(schema, dict):
        result = validate_schema_dict(data, schema)
        if not result.valid:
            err_dicts = [
                {"path": e.path, "keyword": e.constraint or "type", "message": e.message}
                for e in result.errors
            ]
            raise SchemaValidationError(
                message="; ".join(e.message for e in result.errors) if result.errors else f"{label} schema validation failed",
                errors=err_dicts,
            )
        return deepcopy(data)
    if hasattr(schema, "model_validate"):
        _validate_module_payload(schema, data, label, module_id=module_id)
        warn_format_violations(data, schema)
    return deepcopy(data)


def _project_class_native_value(value: Any, annotation: Any = Any) -> Any:
    """Project known Python types without invoking module serializers."""
    if type(value) in (datetime, uuid.UUID) or isinstance(value, Enum):
        return _project_function_value(value, annotation)
    annotation = _native_annotation(annotation)
    if isinstance(value, BaseModel):
        fields = type(value).model_fields
        stored = vars(value)
        if type(value) is not annotation or value.__pydantic_private__ or stored.keys() != fields.keys():
            raise PolicyEvaluationError()
        projected = {key: _project_class_native_value(item) for key, item in (value.model_extra or {}).items()}
        for name, definition in fields.items():
            if name not in value.model_fields_set:
                default = definition.default
                factory = definition.default_factory
                if factory in (list, dict):
                    default = factory()
                if default is PydanticUndefined or type(stored[name]) is not type(default) or stored[name] != default:
                    raise PolicyEvaluationError()
                continue
            if isinstance(definition.validation_alias, AliasPath):
                raise PolicyEvaluationError()
            key = _validation_property_name(name, definition.validation_alias, name)
            if key in projected:
                raise PolicyEvaluationError()
            projected[key] = _project_class_native_value(stored[name], definition.annotation)
        return projected
    parameters = get_args(annotation)
    if type(value) is dict:
        item_type = parameters[1] if get_origin(annotation) is dict and parameters else Any
        return {key: _project_class_native_value(item, item_type) for key, item in value.items()}
    if type(value) is list:
        item_type = parameters[0] if get_origin(annotation) is list and parameters else Any
        return [_project_class_native_value(item, item_type) for item in value]
    return value


def _prepare_inputs(
    module: Any, schema: Any, data: dict[str, Any], module_id: str
) -> tuple[dict[str, Any], dict[str, Any] | None]:
    function_module = isinstance(module, FunctionModule)
    if not (function_module or getattr(module, "native_inputs", False) is True) or not (
        isinstance(schema, type) and issubclass(schema, BaseModel)
    ) or isinstance(getattr(schema, "__apcore_source_schema__", None), dict):
        return _validate_against_schema(schema, data, label="Input", module_id=module_id), None

    validated = _validate_module_payload(schema, data, "Input", module_id=module_id)
    warn_format_violations(data, schema)
    if function_module:
        native = deepcopy(module._validated_call_inputs(data, validated))
        return _project_function_arguments(native, type(validated).model_fields), native

    fields = type(validated).model_fields
    native = deepcopy({
        **(validated.model_extra or {}),
        **{key: vars(validated)[key] for key in fields.keys() & validated.model_fields_set},
    })
    # Match aliases in the input schema while hashing the actual validated values.
    projected = {key: _project_class_native_value(value) for key, value in (validated.model_extra or {}).items()}
    for name in fields.keys() & validated.model_fields_set:
        definition = fields[name]
        if isinstance(definition.validation_alias, AliasPath):
            raise PolicyEvaluationError()
        key = _validation_property_name(name, definition.validation_alias, name)
        if key in projected:
            raise PolicyEvaluationError()
        projected[key] = _project_class_native_value(native[name], definition.annotation)
    return projected, native


def _redact(
    data: dict[str, Any] | None,
    schema: Any,
    redaction_config: Any = None,
) -> dict[str, Any] | None:
    if data is None:
        return None
    if isinstance(schema, dict):
        schema_dict: dict[str, Any] = schema
    elif hasattr(schema, "model_json_schema"):
        schema_dict = schema.model_json_schema()
    else:
        schema_dict = {}
    if redaction_config is not None:
        return redact_sensitive(
            data,
            schema_dict,
            sensitive_keys=redaction_config.sensitive_keys,
            regex_patterns=redaction_config.compiled_regex_patterns,
            replacement=redaction_config.replacement,
            max_regex_scan_length=redaction_config.max_regex_scan_length,
        )
    return redact_sensitive(data, schema_dict)


def _safe_correlation_id(
    cid: str | None,
    credential: str | None,
    handler: Any = None,
) -> str | None:
    """Scrub correlation ID if a misbehaving handler echoed the bearer credential."""
    if cid is None:
        return None
    if credential is not None and cid == credential:
        return None
    issued = getattr(handler, "last_issued_credential", None)
    if isinstance(issued, str) and issued and cid == issued:
        return None
    return cid


async def _emit_audit(
    sink: AuditSink | None,
    record: AuditRecord,
    *,
    context: Context[Any] | None = None,
    clock: Clock | None = None,
    strict_deadline: bool = True,
) -> bool:
    if sink is None:
        return False
    dl_ms: int | None = None
    if context is not None and clock is not None and context._governed_deadline_ms is not None:
        raw_dl = context._governed_deadline_ms
        now = clock.monotonic_ms()
        if strict_deadline:
            if now >= raw_dl:
                return False
            dl_ms = raw_dl
        elif raw_dl > now:
            dl_ms = raw_dl
        else:
            # Post-dispatch outcome after Step 9 timeout: allow fast sinks to commit,
            # while still bounding stalled sinks against the injected clock.
            dl_ms = now + 5000
    try:
        rec_coro = sink.record(record)
        r_task: asyncio.Task[Any] = asyncio.ensure_future(rec_coro)
        wait_tasks: set[asyncio.Future[Any]] = {r_task}
        t_task: asyncio.Task[None] | None = None
        cancel_fut: asyncio.Future[None] | None = None
        unsub_cancel: Callable[[], None] | None = None
        if dl_ms is not None and clock is not None:
            t_task = asyncio.create_task(clock.sleep_until_ms(dl_ms))
            wait_tasks.add(t_task)
        if strict_deadline and context is not None and context.cancel_token is not None:
            loop = asyncio.get_running_loop()
            cancel_fut = loop.create_future()

            def _on_cancel() -> None:
                if cancel_fut is not None and not cancel_fut.done():
                    loop.call_soon_threadsafe(cancel_fut.set_result, None)

            unsub_cancel = context.cancel_token._listen(_on_cancel)
            if context.cancel_token.is_cancelled and not cancel_fut.done():
                cancel_fut.set_result(None)
            wait_tasks.add(cancel_fut)
        try:
            if len(wait_tasks) > 1:
                done, pending = await asyncio.wait(wait_tasks, return_when=asyncio.FIRST_COMPLETED)
                for p in pending:
                    p.cancel()
                if r_task not in done:
                    return False
                ack = r_task.result()
            else:
                ack = await r_task
        finally:
            if unsub_cancel is not None:
                unsub_cancel()
    except BaseException:
        return False
    acknowledged = isinstance(ack, AuditAck) and ack.acknowledged is True
    if acknowledged and record.phase == "outcome" and context is not None:
        if context._active_audit_capture is not None:
            context._active_audit_capture.settled_execution_state = record.execution_state
    return acknowledged


def _make_audit_record(
    *,
    attempt_id: str,
    phase: str,
    context: Context[Any],
    module_id: str,
    handle: GenerationHandle | None,
    module_version: str | None,
    canonical_digest: str | None,
    redacted_inputs: dict[str, Any] | None,
    redacted_output: dict[str, Any] | None,
    auth_verdict: str,
    auth_rule_id: str | None,
    auth_phase: AuthorizationPhase | None,
    approval_status: str,
    approval_correlation_id: str | None,
    execution_state: ExecutionState,
    outcome: AuditOutcome,
    error_code: str | None,
    start_ms: int,
    clock: Clock,
) -> AuditRecord:
    now_ms = clock.monotonic_ms()
    return AuditRecord(
        audit_id=f"aud-{uuid.uuid4().hex[:16]}",
        attempt_id=attempt_id,
        phase=phase,  # type: ignore[arg-type]
        trace_id=context.trace_id,
        module_id=module_id,
        module_version=module_version,
        version_slot=handle.version_slot if handle is not None else None,
        registration_generation=handle.generation if handle is not None else None,
        caller_id=context.caller_id,
        identity=_identity_dict(context),
        idempotency_key=context.idempotency_key,
        canonical_args_digest=canonical_digest,
        redacted_inputs=redacted_inputs,
        redacted_output=redacted_output,
        auth_verdict=auth_verdict,  # type: ignore[arg-type]
        auth_rule_id=auth_rule_id,
        auth_phase=auth_phase,
        approval_status=approval_status,  # type: ignore[arg-type]
        approval_correlation_id=approval_correlation_id,
        execution_state=execution_state,
        outcome=outcome,
        error_code=error_code,
        duration_ms=max(0, now_ms - start_ms),
        monotonic_ms=now_ms,
        wall_utc_ms=clock.wall_utc_ms(),
    )


async def _authorize_phase(
    authorizer: Authorizer | None,
    request: AuthorizationRequest,
    clock: Clock,
) -> AccessDecision:
    if authorizer is None:
        return AccessDecision(verdict="deny", reason="No Authorizer configured (fail-closed)")
    context = request.context
    token = context.cancel_token
    deadline = context._governed_deadline_ms
    remaining = max(0, deadline - clock.monotonic_ms()) if deadline is not None else 0
    try:
        decision = await _await_with_cancellation(
            lambda: authorizer.authorize(request), token, None, clock=clock, deadline_ms=deadline,
        )
    except _AwaitDeadlineExpired:
        if token is not None:
            token.cancel("timeout")
        _raise_for_deadline_race(request.module_id, context, remaining)
    except ExecutionCancelledError:
        if token is not None and token.is_cancelled:
            if deadline is not None and clock.monotonic_ms() >= deadline:
                token.cancel("timeout")
            _raise_for_deadline_race(request.module_id, context, remaining)
        raise PolicyEvaluationError() from None
    except Exception:
        raise PolicyEvaluationError() from None
    valid = _VALID_PHASE1_VERDICTS if request.phase == "pre_execute" else _VALID_PHASE2_VERDICTS
    if not isinstance(decision, AccessDecision) or decision.verdict not in valid:
        raise PolicyEvaluationError(f"Authorizer returned invalid {request.phase} verdict")
    return decision


def _raise_for_deadline_race(module_id: str, context: Context[Any], timeout_ms: int) -> NoReturn:
    reason = context.cancel_token.reason if context.cancel_token is not None else None
    code = deadline_race_error_code(reason)
    if code == "CALL_BUDGET_EXCEEDED":
        raise CallBudgetExceededError(dimension="calls")
    if code == "MODULE_TIMEOUT":
        raise ModuleTimeoutError(module_id=module_id, timeout_ms=timeout_ms)
    raise ExecutionCancelledError(reason=reason)


async def _admit_steps_1_to_6(
    *,
    registry: Registry,
    config: GovernedConfig,
    module_id: str,
    inputs: dict[str, Any] | None,
    context: Context[Any],
    version_hint: str | None,
    attempt_id: str,
    start_ms: int,
    clock: Clock,
    redaction_config: Any = None,
    max_call_depth: int = DEFAULT_MAX_CALL_DEPTH,
    max_module_repeat: int = DEFAULT_MAX_MODULE_REPEAT,
    record_step: Callable[[str], None] | None = None,
) -> tuple[Any, ModuleAnnotations, GenerationHandle, InvocationSnapshot, AccessDecision, AccessDecision, str | None]:
    # Invocation guard: call-chain depth / cycle check when called nested.
    if context.call_chain:
        guard_call_chain(
            module_id, context.call_chain, max_call_depth=max_call_depth, max_module_repeat=max_module_repeat,
        )

    # Step 1: Strip and validate credential format before any downstream step.
    business_inputs, credential = _extract_credential(inputs)
    if context.cancel_token is not None and context.cancel_token.is_cancelled:
        await _emit_audit(
            config.audit_sink,
            _make_audit_record(
                attempt_id=attempt_id,
                phase="outcome",
                context=context,
                module_id=module_id,
                handle=None,
                module_version=None,
                canonical_digest=None,
                redacted_inputs=None,
                redacted_output=None,
                auth_verdict="not_evaluated",
                auth_rule_id=None,
                auth_phase=None,
                approval_status="not_required",
                approval_correlation_id=None,
                execution_state="not_executed",
                outcome="cancelled",
                error_code="EXECUTION_CANCELLED",
                start_ms=start_ms,
                clock=clock,
            ),
            context=context,
            clock=clock,
            strict_deadline=True,
        )
        context.cancel_token.check()

    if record_step is not None:
        record_step("context_creation")

    # Step 2: Atomic coherent (module, descriptor, handle) resolution.
    try:
        module, definition, handle = registry.resolve_slot_snapshot(module_id, version_hint=version_hint)
    except ModuleError as exc:
        await _emit_audit(
            config.audit_sink,
            _make_audit_record(
                attempt_id=attempt_id,
                phase="outcome",
                context=context,
                module_id=module_id,
                handle=None,
                module_version=None,
                canonical_digest=None,
                redacted_inputs=None,
                redacted_output=None,
                auth_verdict="not_evaluated",
                auth_rule_id=None,
                auth_phase=None,
                approval_status="not_required",
                approval_correlation_id=None,
                execution_state="not_executed",
                outcome="error",
                error_code=exc.code,
                start_ms=start_ms,
                clock=clock,
            ),
            context=context,
            clock=clock,
            strict_deadline=True,
        )
        raise
    module_version = handle.version_slot
    declared_ann = getattr(definition, "annotations", None) if definition is not None else None
    merged_ann = governance_union(getattr(module, "annotations", None), declared_ann)
    if not isinstance(merged_ann, ModuleAnnotations):
        merged_ann = ModuleAnnotations()

    # Capture admission principal frame BEFORE Step 3 so normalizers cannot mutate principal between phases.
    initial_caller_id = context.caller_id
    initial_identity_proj = _identity_projection(context)

    if record_step is not None:
        record_step("module_lookup")

    # Step 3: Pre-Admission Authorization (phase="pre_execute", inputs=None).
    p1_req = AuthorizationRequest(
        module_id=module_id,
        module_version=module_version,
        annotations=merged_ann,
        context=context,
        phase="pre_execute",
        inputs=None,
        canonical_args_digest=None,
        caller_id=context.caller_id,
    )
    try:
        p1_decision = await _authorize_phase(config.authorizer, p1_req, clock)
    except (PolicyEvaluationError, ExecutionCancelledError, ModuleTimeoutError, CallBudgetExceededError) as exc:
        await _emit_audit(
            config.audit_sink,
            _make_audit_record(
                attempt_id=attempt_id,
                phase="outcome",
                context=context,
                module_id=module_id,
                handle=handle,
                module_version=module_version,
                canonical_digest=None,
                redacted_inputs=None,
                redacted_output=None,
                auth_verdict="not_evaluated",
                auth_rule_id=None,
                auth_phase="pre_execute",
                approval_status="not_required",
                approval_correlation_id=None,
                execution_state="not_executed",
                outcome="error",
                error_code=exc.code,
                start_ms=start_ms,
                clock=clock,
            ),
            context=context,
            clock=clock,
            strict_deadline=True,
        )
        raise
    if p1_decision.verdict == "deny":
        # Safe allowlist: no unvalidated inputs or digest in pre-admission denial audit.
        await _emit_audit(
            config.audit_sink,
            _make_audit_record(
                attempt_id=attempt_id,
                phase="outcome",
                context=context,
                module_id=module_id,
                handle=handle,
                module_version=module_version,
                canonical_digest=None,
                redacted_inputs=None,
                redacted_output=None,
                auth_verdict="deny",
                auth_rule_id=p1_decision.rule_id,
                auth_phase="pre_execute",
                approval_status="not_required",
                approval_correlation_id=None,
                execution_state="not_executed",
                outcome="denied",
                error_code="ACL_DENIED",
                start_ms=start_ms,
                clock=clock,
            ),
            context=context,
            clock=clock,
            strict_deadline=True,
        )
        raise ACLDeniedError(caller_id=context.caller_id, target_id=module_id)

    # Mask MODULE_DISABLED until Step 6 when Phase 1 returned allow_conditional.
    is_disabled = not registry.is_enabled(module_id, version_slot=handle.version_slot)
    if is_disabled and p1_decision.verdict != "allow_conditional":
        await _emit_audit(
            config.audit_sink,
            _make_audit_record(
                attempt_id=attempt_id,
                phase="outcome",
                context=context,
                module_id=module_id,
                handle=handle,
                module_version=module_version,
                canonical_digest=None,
                redacted_inputs=None,
                redacted_output=None,
                auth_verdict=p1_decision.verdict,
                auth_rule_id=p1_decision.rule_id,
                auth_phase="pre_execute",
                approval_status="not_required",
                approval_correlation_id=None,
                execution_state="not_executed",
                outcome="error",
                error_code="MODULE_DISABLED",
                start_ms=start_ms,
                clock=clock,
            ),
            context=context,
            clock=clock,
            strict_deadline=True,
        )
        raise ModuleDisabledError(module_id=module_id)

    if record_step is not None:
        record_step("pre_execute_authorization")

    # Step 4: Declared pure input normalization (never sees credential).
    normalized = deepcopy(business_inputs)
    for normalizer in config.normalizers:
        normalized = deepcopy(normalizer(module_id, normalized, context))

    # Revalidate principal frame after normalizers before Phase 2.
    if context.caller_id != initial_caller_id or _identity_projection(context) != initial_identity_proj:
        raise PolicyEvaluationError("Admission principal mutated during input normalization")

    if record_step is not None:
        record_step("input_normalization")

    # Step 5: Input schema validation & detached immutable InvocationSnapshot.
    input_schema = getattr(module, "input_schema", None)
    try:
        validated, native = _prepare_inputs(module, input_schema, normalized, module_id)
        digest = _argument_digest(validated)
    except RecursionError:
        raise PolicyEvaluationError() from None
    redacted_in = _redact(validated, input_schema, redaction_config) or {}
    snapshot = InvocationSnapshot(
        registry_namespace=registry.registry_namespace,
        resolved_module_id=module_id,
        module_version=module_version,
        version_slot=handle.version_slot,
        registration_generation=handle.generation,
        caller_id=context.caller_id,
        identity_projection=_identity_projection(context),
        inputs=deepcopy(validated),
        canonical_args_digest=digest,
        redacted_inputs=redacted_in,
        _native_inputs=native,
        _approval_description=definition.description if definition is not None else None,
        _approval_tags=tuple(definition.tags) if definition is not None else (),
    )

    if record_step is not None:
        record_step("input_validation")

    # Step 6: Post-Validation Authorization (rejects allow_conditional with PolicyEvaluationError).
    p2_req = AuthorizationRequest(
        module_id=module_id,
        module_version=module_version,
        annotations=merged_ann,
        context=context,
        phase="post_validation",
        inputs=deepcopy(snapshot.inputs),
        canonical_args_digest=snapshot.canonical_args_digest,
        caller_id=context.caller_id,
    )
    try:
        p2_decision = await _authorize_phase(config.authorizer, p2_req, clock)
    except (PolicyEvaluationError, ExecutionCancelledError, ModuleTimeoutError, CallBudgetExceededError) as exc:
        await _emit_audit(
            config.audit_sink,
            _make_audit_record(
                attempt_id=attempt_id,
                phase="outcome",
                context=context,
                module_id=module_id,
                handle=handle,
                module_version=module_version,
                canonical_digest=snapshot.canonical_args_digest,
                redacted_inputs=snapshot.redacted_inputs,
                redacted_output=None,
                auth_verdict="not_evaluated",
                auth_rule_id=p1_decision.rule_id,
                auth_phase="post_validation",
                approval_status="not_required",
                approval_correlation_id=None,
                execution_state="not_executed",
                outcome="error",
                error_code=exc.code,
                start_ms=start_ms,
                clock=clock,
            ),
            context=context,
            clock=clock,
            strict_deadline=True,
        )
        raise
    if p2_decision.verdict == "deny":
        await _emit_audit(
            config.audit_sink,
            _make_audit_record(
                attempt_id=attempt_id,
                phase="outcome",
                context=context,
                module_id=module_id,
                handle=handle,
                module_version=module_version,
                canonical_digest=snapshot.canonical_args_digest,
                redacted_inputs=snapshot.redacted_inputs,
                redacted_output=None,
                auth_verdict="deny",
                auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                auth_phase="post_validation",
                approval_status="not_required",
                approval_correlation_id=None,
                execution_state="not_executed",
                outcome="denied",
                error_code="ACL_DENIED",
                start_ms=start_ms,
                clock=clock,
            ),
            context=context,
            clock=clock,
            strict_deadline=True,
        )
        raise ACLDeniedError(caller_id=context.caller_id, target_id=module_id)

    # Deferred MODULE_DISABLED check after allow_conditional passes Step 6.
    if not registry.is_enabled(module_id, version_slot=handle.version_slot):
        raise ModuleDisabledError(module_id=module_id)

    if record_step is not None:
        record_step("post_validation_authorization")
    return module, merged_ann, handle, snapshot, p1_decision, p2_decision, credential


class _EnteredLease:
    """Wrapper around an already-entered generation lease context manager with idempotent release."""

    def __init__(self, cm: Any) -> None:
        self._cm = cm
        self._released = False
        self._deferred = False
        self.handle = cm.__enter__()

    def release(self) -> None:
        if not self._released:
            self._released = True
            self._cm.__exit__(None, None, None)

    def __enter__(self) -> Any:
        return self.handle

    def release_after(self, cleanup: Callable[[], Awaitable[None]]) -> asyncio.Task[None]:
        async def finish() -> None:
            try:
                await cleanup()
            except Exception as exc:
                _logger.warning("Detached invocation cleanup failed (%s)", type(exc).__name__)
            finally:
                self.release()

        task = asyncio.create_task(finish())
        self._deferred = True
        return task

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if not self._deferred:
            self.release()


async def _admit_steps_7_and_8(
    *,
    registry: Registry,
    config: GovernedConfig,
    module_id: str,
    merged_ann: ModuleAnnotations,
    handle: GenerationHandle,
    snapshot: InvocationSnapshot,
    p1_decision: AccessDecision,
    p2_decision: AccessDecision,
    credential: str | None,
    context: Context[Any],
    attempt_id: str,
    start_ms: int,
    clock: Clock,
    record_step: Callable[[str], None] | None = None,
) -> tuple[str, str | None, Any]:
    # Step 7: Merged Approval Gate & Read-Only Credential Verification (PROTOCOL_SPEC §7.9.2: gate_destructive defaults True).
    effective_policy = config.policy if config.policy is not None else ExecutionPolicy()
    pol_res = effective_policy.resolve(module_id, merged_ann, arguments=deepcopy(snapshot.inputs), context=context)
    policy_requires = bool(pol_res.needs_approval)
    needs_approval = bool(
        merged_ann.requires_approval
        or policy_requires
        or p1_decision.verdict == "require_approval"
        or p1_decision.approval_required
        or p2_decision.verdict == "require_approval"
        or p2_decision.approval_required
    )

    binding = ApprovalBinding(
        registry_namespace=snapshot.registry_namespace,
        resolved_module_id=snapshot.resolved_module_id,
        module_version=snapshot.module_version,
        version_slot=snapshot.version_slot,
        registration_generation=snapshot.registration_generation,
        caller_id=snapshot.caller_id,
        identity_projection=snapshot.identity_projection,
        canonical_args_digest=snapshot.canonical_args_digest,
        digest_encoding_version=snapshot.digest_encoding_version,
    )
    approval_correlation_id: str | None = None
    approval_status: str = "not_required"

    async def reject_approval(reason: str) -> NoReturn:
        await _emit_audit(
            config.audit_sink,
            _make_audit_record(
                attempt_id=attempt_id,
                phase="outcome",
                context=context,
                module_id=module_id,
                handle=handle,
                module_version=snapshot.module_version,
                canonical_digest=snapshot.canonical_args_digest,
                redacted_inputs=snapshot.redacted_inputs,
                redacted_output=None,
                auth_verdict=p2_decision.verdict,
                auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                auth_phase="post_validation",
                approval_status="rejected",
                approval_correlation_id=approval_correlation_id,
                execution_state="not_executed",
                outcome="denied",
                error_code="APPROVAL_DENIED",
                start_ms=start_ms,
                clock=clock,
            ),
            context=context,
            clock=clock,
            strict_deadline=False,
        )
        raise ApprovalDeniedError(ApprovalResult(status="rejected", reason=reason), module_id=module_id) from None

    if credential is not None:
        if config.approval_handler is None:
            await reject_approval("Resume credential supplied but no GovernedApprovalHandler is configured")
        try:
            ver = await config.approval_handler.verify_approval(credential, binding, clock.monotonic_ms())
        except Exception:
            await reject_approval("Approval provider could not verify the credential")
        approval_correlation_id = _safe_correlation_id(
            ver.approval_correlation_id, credential, config.approval_handler
        )
        if not ver.valid:
            await _emit_audit(
                config.audit_sink,
                _make_audit_record(
                    attempt_id=attempt_id,
                    phase="outcome",
                    context=context,
                    module_id=module_id,
                    handle=handle,
                    module_version=snapshot.module_version,
                    canonical_digest=snapshot.canonical_args_digest,
                    redacted_inputs=snapshot.redacted_inputs,
                    redacted_output=None,
                    auth_verdict=p2_decision.verdict,
                    auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                    auth_phase="post_validation",
                    approval_status="rejected",
                    approval_correlation_id=approval_correlation_id,
                    execution_state="not_executed",
                    outcome="denied",
                    error_code="APPROVAL_DENIED",
                    start_ms=start_ms,
                    clock=clock,
                ),
                context=context,
                clock=clock,
                strict_deadline=True,
            )
            raise ApprovalDeniedError(
                ApprovalResult(status="rejected", reason=ver.reason or f"Approval {ver.status}"),
                module_id=module_id,
            )
        approval_status = "approved"
    elif needs_approval:
        if config.approval_handler is None:
            await reject_approval("Approval required but no ApprovalHandler is configured")
        req = ApprovalRequest(
            module_id=module_id,
            arguments=deepcopy(snapshot.redacted_inputs),
            context=context,
            annotations=replace(
                merged_ann, requires_approval=True, destructive=merged_ann.destructive or pol_res.destructive
            ),
            description=snapshot._approval_description,
            tags=list(snapshot._approval_tags),
            caller_id=context.caller_id,
            action=module_id,
            module_version=snapshot.module_version,
            canonical_args_digest=snapshot.canonical_args_digest,
            authority_key=snapshot.identity_projection,
            binding=binding,
        )
        try:
            res = await config.approval_handler.request_approval(req)
        except Exception:
            await reject_approval("Approval provider could not request approval")
        approval_correlation_id = _safe_correlation_id(
            res.audit_id,
            getattr(res, "approval_id", None) or credential,
            config.approval_handler,
        )
        if res.status == "approved":
            approval_status = "approved"
        elif res.status == "pending":
            await _emit_audit(
                config.audit_sink,
                _make_audit_record(
                    attempt_id=attempt_id,
                    phase="outcome",
                    context=context,
                    module_id=module_id,
                    handle=handle,
                    module_version=snapshot.module_version,
                    canonical_digest=snapshot.canonical_args_digest,
                    redacted_inputs=snapshot.redacted_inputs,
                    redacted_output=None,
                    auth_verdict=p2_decision.verdict,
                    auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                    auth_phase="post_validation",
                    approval_status="pending",
                    approval_correlation_id=approval_correlation_id,
                    execution_state="not_executed",
                    outcome="approval_pending",
                    error_code="APPROVAL_PENDING",
                    start_ms=start_ms,
                    clock=clock,
                ),
                context=context,
                clock=clock,
                strict_deadline=False,
            )
            # Only the public audit identifier crosses the pending error boundary.
            safe_res = ApprovalResult(status="pending", audit_id=approval_correlation_id)
            raise ApprovalPendingError(safe_res, module_id=module_id)
        elif res.status == "timeout":
            await _emit_audit(
                config.audit_sink,
                _make_audit_record(
                    attempt_id=attempt_id,
                    phase="outcome",
                    context=context,
                    module_id=module_id,
                    handle=handle,
                    module_version=snapshot.module_version,
                    canonical_digest=snapshot.canonical_args_digest,
                    redacted_inputs=snapshot.redacted_inputs,
                    redacted_output=None,
                    auth_verdict=p2_decision.verdict,
                    auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                    auth_phase="post_validation",
                    approval_status="timeout",
                    approval_correlation_id=approval_correlation_id,
                    execution_state="not_executed",
                    outcome="error",
                    error_code="APPROVAL_TIMEOUT",
                    start_ms=start_ms,
                    clock=clock,
                ),
                context=context,
                clock=clock,
                strict_deadline=False,
            )
            raise ApprovalTimeoutError(res, module_id=module_id)
        else:
            await _emit_audit(
                config.audit_sink,
                _make_audit_record(
                    attempt_id=attempt_id,
                    phase="outcome",
                    context=context,
                    module_id=module_id,
                    handle=handle,
                    module_version=snapshot.module_version,
                    canonical_digest=snapshot.canonical_args_digest,
                    redacted_inputs=snapshot.redacted_inputs,
                    redacted_output=None,
                    auth_verdict=p2_decision.verdict,
                    auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                    auth_phase="post_validation",
                    approval_status="rejected",
                    approval_correlation_id=approval_correlation_id,
                    execution_state="not_executed",
                    outcome="error",
                    error_code="APPROVAL_DENIED",
                    start_ms=start_ms,
                    clock=clock,
                ),
                context=context,
                clock=clock,
                strict_deadline=False,
            )
            raise ApprovalDeniedError(res, module_id=module_id)

    # Fail fast with MODULE_TIMEOUT before Step 8 intent reservation if deadline already expired.
    if context._governed_deadline_ms is not None:
        dl_pre = context._governed_deadline_ms
        if clock.monotonic_ms() >= dl_pre:
            if context.cancel_token is not None:
                context.cancel_token.cancel("timeout")
            try:
                _raise_for_deadline_race(module_id, context, 0)
            except ModuleError as dl_exc:
                await _emit_audit(
                    config.audit_sink,
                    _make_audit_record(
                        attempt_id=attempt_id,
                        phase="outcome",
                        context=context,
                        module_id=module_id,
                        handle=handle,
                        module_version=snapshot.module_version,
                        canonical_digest=snapshot.canonical_args_digest,
                        redacted_inputs=snapshot.redacted_inputs,
                        redacted_output=None,
                        auth_verdict=p2_decision.verdict,
                        auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                        auth_phase="post_validation",
                        approval_status=approval_status,
                        approval_correlation_id=approval_correlation_id,
                        execution_state="not_executed",
                        outcome="cancelled" if isinstance(dl_exc, ExecutionCancelledError) else "error",
                        error_code=dl_exc.code,
                        start_ms=start_ms,
                        clock=clock,
                    ),
                    context=context,
                    clock=clock,
                    strict_deadline=False,
                )
                raise

    if record_step is not None:
        record_step("approval_verification")

    # Step 8: Pre-Dispatch Audit Reservation & Serialized Atomic Admission Commit.
    intent_record = _make_audit_record(
        attempt_id=attempt_id,
        phase="intent",
        context=context,
        module_id=module_id,
        handle=handle,
        module_version=snapshot.module_version,
        canonical_digest=snapshot.canonical_args_digest,
        redacted_inputs=snapshot.redacted_inputs,
        redacted_output=None,
        auth_verdict=p2_decision.verdict,
        auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
        auth_phase="post_validation",
        approval_status=approval_status,
        approval_correlation_id=approval_correlation_id,
        execution_state="not_executed",
        outcome="unknown",
        error_code=None,
        start_ms=start_ms,
        clock=clock,
    )
    if config.audit_failure_policy == "fail_closed":
        acked = await _emit_audit(config.audit_sink, intent_record, context=context, clock=clock, strict_deadline=True)
        if not acked:
            await _emit_audit(
                config.audit_sink,
                _make_audit_record(
                    attempt_id=attempt_id,
                    phase="outcome",
                    context=context,
                    module_id=module_id,
                    handle=handle,
                    module_version=snapshot.module_version,
                    canonical_digest=snapshot.canonical_args_digest,
                    redacted_inputs=snapshot.redacted_inputs,
                    redacted_output=None,
                    auth_verdict=p2_decision.verdict,
                    auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                    auth_phase="post_validation",
                    approval_status=approval_status,
                    approval_correlation_id=approval_correlation_id,
                    execution_state="not_executed",
                    outcome="error",
                    error_code="AUDIT_RESERVATION_FAILED",
                    start_ms=start_ms,
                    clock=clock,
                ),
                context=context,
                clock=clock,
                strict_deadline=True,
            )
            recovery = AuditRecoveryPayload(
                audit_id=intent_record.audit_id,
                attempt_id=attempt_id,
                trace_id=context.trace_id,
                idempotency_key=context.idempotency_key,
                execution_state="not_executed",
                executed=False,
                audit_status="reservation_failed",
                module_outcome="unknown",
                retryable=False,
            )
            config.record_diagnostic(context, recovery)
            raise AuditReservationError(details=recovery.to_dict())
    else:
        acked = await _emit_audit(config.audit_sink, intent_record, context=context, clock=clock, strict_deadline=True)
        if not acked:
            config.record_diagnostic(
                context,
                AuditRecoveryPayload(
                    audit_id=intent_record.audit_id,
                    attempt_id=attempt_id,
                    trace_id=context.trace_id,
                    idempotency_key=context.idempotency_key,
                    execution_state="not_executed",
                    executed=False,
                    audit_status="dropped_fail_open",
                    module_outcome="unknown",
                    retryable=False,
                ),
            )

    # Revalidate immutable snapshot frame & serialize admission commit per slot.
    async with config.slot_lock((handle.module_id, handle.version_slot)):
        if context.cancel_token is not None:
            context.cancel_token.check()
        if (
            context.caller_id != snapshot.caller_id
            or _identity_projection(context) != snapshot.identity_projection
        ):
            raise PolicyEvaluationError("Admission context mutated before Step 8 commit")
        if context._governed_deadline_ms is not None:
            dl_check = context._governed_deadline_ms
            if clock.monotonic_ms() >= dl_check:
                if context.cancel_token is not None:
                    context.cancel_token.cancel("timeout")
                _raise_for_deadline_race(module_id, context, 0)

        # Register Step 8 admission commit under Registry's atomic lock WITHOUT acquiring an
        # execution lease (active_leases stays strictly 0 until consume_approval succeeds, per §2.5.B).
        try:
            commit_guard = _EnteredLease(
                registry.begin_admission_commit(handle, cancel_token=context.cancel_token)
            )
        except Exception as exc:
            await _emit_audit(
                config.audit_sink,
                _make_audit_record(
                    attempt_id=attempt_id,
                    phase="outcome",
                    context=context,
                    module_id=module_id,
                    handle=handle,
                    module_version=snapshot.module_version,
                    canonical_digest=snapshot.canonical_args_digest,
                    redacted_inputs=snapshot.redacted_inputs,
                    redacted_output=None,
                    auth_verdict=p2_decision.verdict,
                    auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                    auth_phase="post_validation",
                    approval_status="rejected",
                    approval_correlation_id=approval_correlation_id,
                    execution_state="not_executed",
                    outcome="error",
                    error_code="APPROVAL_DENIED",
                    start_ms=start_ms,
                    clock=clock,
                ),
                context=context,
                clock=clock,
                strict_deadline=False,
            )
            err = ApprovalDeniedError(
                ApprovalResult(status="rejected", reason="Registration disabled, draining, or generation stale"),
                module_id=module_id,
            )
            err.details.update(
                {
                    "execution_state": "not_executed",
                    "executed": False,
                    "attempt_id": attempt_id,
                    "trace_id": context.trace_id,
                }
            )
            raise err from exc

        try:
            if credential is not None and config.approval_handler is not None:
                try:
                    consume_coro = config.approval_handler.consume_approval(credential, binding, clock.monotonic_ms())
                    c_task: asyncio.Task[Any] = asyncio.ensure_future(consume_coro)
                    wait_tasks: set[asyncio.Future[Any]] = {c_task}
                    t_task: asyncio.Task[None] | None = None
                    cancel_fut: asyncio.Future[None] | None = None
                    unsub_cancel: Callable[[], None] | None = None
                    if context._governed_deadline_ms is not None:
                        dl_ms = context._governed_deadline_ms
                        if clock.monotonic_ms() >= dl_ms:
                            c_task.cancel()
                            c_task.add_done_callback(
                                lambda t: None if t.cancelled() else (t.exception() and None)
                            )
                            raise TimeoutError("deadline expired before approval consumption")
                        t_task = asyncio.create_task(clock.sleep_until_ms(dl_ms))
                        wait_tasks.add(t_task)
                    if context.cancel_token is not None:
                        loop = asyncio.get_running_loop()
                        cancel_fut = loop.create_future()

                        def _on_cancel() -> None:
                            if cancel_fut is not None and not cancel_fut.done():
                                loop.call_soon_threadsafe(cancel_fut.set_result, None)

                        unsub_cancel = context.cancel_token._listen(_on_cancel)
                        if context.cancel_token.is_cancelled and not cancel_fut.done():
                            cancel_fut.set_result(None)
                        wait_tasks.add(cancel_fut)
                    try:
                        if len(wait_tasks) > 1:
                            done, pending = await asyncio.wait(wait_tasks, return_when=asyncio.FIRST_COMPLETED)
                            for p in pending:
                                p.cancel()
                                if p is c_task:
                                    # Do NOT await a potentially non-cooperative consume_approval handler;
                                    # consume any late exception so denial and its audit fire immediately.
                                    c_task.add_done_callback(
                                        lambda t: None if t.cancelled() else (t.exception() and None)
                                    )
                            if t_task is not None and t_task in pending:
                                await asyncio.gather(t_task, return_exceptions=True)
                            if c_task not in done:
                                raise TimeoutError("cancelled or deadline expired during approval consumption")
                            consumed = c_task.result()
                        else:
                            consumed = await c_task
                    finally:
                        if unsub_cancel is not None:
                            unsub_cancel()
                except BaseException as exc:
                    fail_rec = _make_audit_record(
                        attempt_id=attempt_id,
                        phase="outcome",
                        context=context,
                        module_id=module_id,
                        handle=handle,
                        module_version=snapshot.module_version,
                        canonical_digest=snapshot.canonical_args_digest,
                        redacted_inputs=snapshot.redacted_inputs,
                        redacted_output=None,
                        auth_verdict=p2_decision.verdict,
                        auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                        auth_phase="post_validation",
                        approval_status="rejected",
                        approval_correlation_id=approval_correlation_id,
                        execution_state="not_executed",
                        outcome="error",
                        error_code="APPROVAL_DENIED",
                        start_ms=start_ms,
                        clock=clock,
                    )
                    await _emit_audit(
                        config.audit_sink, fail_rec, context=context, clock=clock, strict_deadline=False
                    )
                    # Fixed safe reason: never interpolate raw exception text that might contain a bearer credential.
                    err = ApprovalDeniedError(
                        ApprovalResult(status="rejected", reason="Approval consumption failed or timed out"),
                        module_id=module_id,
                    )
                    err.details.update(
                        {
                            "execution_state": "not_executed",
                            "executed": False,
                            "attempt_id": attempt_id,
                            "trace_id": context.trace_id,
                        }
                    )
                    raise err from exc
                if getattr(consumed, "consumed", False) is not True:
                    await _emit_audit(
                        config.audit_sink,
                        _make_audit_record(
                            attempt_id=attempt_id,
                            phase="outcome",
                            context=context,
                            module_id=module_id,
                            handle=handle,
                            module_version=snapshot.module_version,
                            canonical_digest=snapshot.canonical_args_digest,
                            redacted_inputs=snapshot.redacted_inputs,
                            redacted_output=None,
                            auth_verdict=p2_decision.verdict,
                            auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                            auth_phase="post_validation",
                            approval_status="rejected",
                            approval_correlation_id=_safe_correlation_id(
                                getattr(consumed, "approval_correlation_id", None),
                                credential,
                                config.approval_handler,
                            )
                            or approval_correlation_id,
                            execution_state="not_executed",
                            outcome="error",
                            error_code="APPROVAL_DENIED",
                            start_ms=start_ms,
                            clock=clock,
                        ),
                        context=context,
                        clock=clock,
                        strict_deadline=False,
                    )
                    err = ApprovalDeniedError(
                        ApprovalResult(
                            status="rejected",
                            reason=getattr(consumed, "reason", None)
                            or f"Approval consume failed ({getattr(consumed, 'status', 'rejected')})",
                        ),
                        module_id=module_id,
                    )
                    err.details.update(
                        {
                            "execution_state": "not_executed",
                            "executed": False,
                            "attempt_id": attempt_id,
                            "trace_id": context.trace_id,
                        }
                    )
                    raise err
                safe_cid = _safe_correlation_id(
                    consumed.approval_correlation_id, credential, config.approval_handler
                )
                if safe_cid is not None:
                    approval_correlation_id = safe_cid
                if context.cancel_token is not None and context.cancel_token.is_cancelled:
                    await _emit_audit(
                        config.audit_sink,
                        _make_audit_record(
                            attempt_id=attempt_id,
                            phase="outcome",
                            context=context,
                            module_id=module_id,
                            handle=handle,
                            module_version=snapshot.module_version,
                            canonical_digest=snapshot.canonical_args_digest,
                            redacted_inputs=snapshot.redacted_inputs,
                            redacted_output=None,
                            auth_verdict=p2_decision.verdict,
                            auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                            auth_phase="post_validation",
                            approval_status="rejected",
                            approval_correlation_id=approval_correlation_id,
                            execution_state="not_executed",
                            outcome="cancelled",
                            error_code="APPROVAL_DENIED",
                            start_ms=start_ms,
                            clock=clock,
                        ),
                        context=context,
                        clock=clock,
                        strict_deadline=False,
                    )
                    err = ApprovalDeniedError(
                        ApprovalResult(
                            status="rejected",
                            reason="Cancelled or slot changed during approval consumption",
                        ),
                        module_id=module_id,
                    )
                    err.details.update(
                        {
                            "execution_state": "not_executed",
                            "executed": False,
                            "attempt_id": attempt_id,
                            "trace_id": context.trace_id,
                        }
                    )
                    raise err

            # Promote to execution GenerationLease ONLY AFTER consumption succeeded (§2.5.B).
            try:
                lease = _EnteredLease(registry.acquire_generation_lease(handle, cancel_token=context.cancel_token))
            except Exception as exc:
                await _emit_audit(
                    config.audit_sink,
                    _make_audit_record(
                        attempt_id=attempt_id,
                        phase="outcome",
                        context=context,
                        module_id=module_id,
                        handle=handle,
                        module_version=snapshot.module_version,
                        canonical_digest=snapshot.canonical_args_digest,
                        redacted_inputs=snapshot.redacted_inputs,
                        redacted_output=None,
                        auth_verdict=p2_decision.verdict,
                        auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
                        auth_phase="post_validation",
                        approval_status="rejected",
                        approval_correlation_id=approval_correlation_id,
                        execution_state="not_executed",
                        outcome="error",
                        error_code="APPROVAL_DENIED",
                        start_ms=start_ms,
                        clock=clock,
                    ),
                    context=context,
                    clock=clock,
                    strict_deadline=False,
                )
                err = ApprovalDeniedError(
                    ApprovalResult(
                        status="rejected",
                        reason="Cancelled or slot changed during approval consumption",
                    ),
                    module_id=module_id,
                )
                err.details.update(
                    {
                        "execution_state": "not_executed",
                        "executed": False,
                        "attempt_id": attempt_id,
                        "trace_id": context.trace_id,
                    }
                )
                raise err from exc
        finally:
            commit_guard.release()

    if record_step is not None:
        record_step("dispatch_admission")
    return approval_status, approval_correlation_id, lease


async def _settle_outcome(
    *,
    config: GovernedConfig,
    middlewares: list[Middleware],
    module_id: str,
    handle: GenerationHandle,
    snapshot: InvocationSnapshot,
    p1_decision: AccessDecision,
    p2_decision: AccessDecision,
    approval_status: str,
    approval_correlation_id: str | None,
    execution_state: ExecutionState,
    module_outcome: ModuleOutcome,
    module_output: dict[str, Any] | None,
    module_error: Exception | None,
    output_schema: Any,
    context: Context[Any],
    attempt_id: str,
    start_ms: int,
    clock: Clock,
    audit_observer: Callable[[dict[str, Any]], None] | None = None,
    stream_observation: _StreamObservation | None = None,
    redaction_config: Any = None,
    record_step: Callable[[str], None] | None = None,
) -> tuple[dict[str, Any] | None, Exception | None]:
    # Step 10: Output schema validation (preserving execution_state="executed" on failure) + redaction.
    reached_validation = module_error is None
    validated_output = module_output
    if module_error is None:
        try:
            normalized = _normalize_execution_output(module_id, module_output)
            validated_output = (
                normalized if output_schema is None else
                _validate_against_schema(output_schema, normalized, label="Output", module_id=module_id)
            )
        except Exception as exc:
            module_error = exc
            module_outcome = "error"
            validated_output = None
    if stream_observation is not None and reached_validation and isinstance(module_output, dict):
        stream_observation.record_governed_output(module_output, valid=module_error is None)

    redacted_out = (
        _redact(validated_output, output_schema, redaction_config) if isinstance(validated_output, dict) else None
    )

    if record_step is not None:
        record_step("output_validation")

    # Step 11.1: Finalize outcome audit FIRST (strictly before on_error / after observers).
    err_code = (
        module_error.code
        if isinstance(module_error, ModuleError)
        else ("MODULE_EXECUTE_ERROR" if module_error is not None else None)
    )
    audit_outcome: AuditOutcome = (
        "ok" if module_outcome == "ok" else ("cancelled" if module_outcome == "cancelled" else "error")
    )
    outcome_record = _make_audit_record(
        attempt_id=attempt_id,
        phase="outcome",
        context=context,
        module_id=module_id,
        handle=handle,
        module_version=snapshot.module_version,
        canonical_digest=snapshot.canonical_args_digest,
        redacted_inputs=snapshot.redacted_inputs,
        redacted_output=redacted_out,
        auth_verdict=p2_decision.verdict,
        auth_rule_id=p2_decision.rule_id or p1_decision.rule_id,
        auth_phase="post_validation",
        approval_status=approval_status,
        approval_correlation_id=approval_correlation_id,
        execution_state=execution_state,
        outcome=audit_outcome,
        error_code=err_code,
        start_ms=start_ms,
        clock=clock,
    )
    outcome_acked = await _emit_audit(
        config.audit_sink,
        outcome_record,
        context=context,
        clock=clock,
        strict_deadline=False,
    )
    executed_bool: bool | None = (
        False if execution_state == "not_executed" else (True if execution_state == "executed" else None)
    )

    final_error: Exception | None = module_error
    audit_status_str = "recorded"
    intent_diagnostic = context._audit_diagnostic
    if not outcome_acked and config.audit_failure_policy == "fail_closed":
        audit_status_str = "post_commit_failed"
        recovery = AuditRecoveryPayload(
            audit_id=outcome_record.audit_id,
            attempt_id=attempt_id,
            trace_id=context.trace_id,
            idempotency_key=context.idempotency_key,
            execution_state=execution_state,
            executed=executed_bool,
            audit_status="post_commit_failed",
            module_outcome=module_outcome,
            module_error_code=err_code,
            retryable=False,
        )
        config.record_diagnostic(context, recovery)
        final_error = AuditPostCommitError(details=recovery.to_dict())
    elif not outcome_acked or (
        intent_diagnostic is not None and intent_diagnostic.audit_status == "dropped_fail_open"
    ):
        audit_status_str = "dropped_fail_open"
        recovery = AuditRecoveryPayload(
            audit_id=intent_diagnostic.audit_id if outcome_acked and intent_diagnostic else outcome_record.audit_id,
            attempt_id=attempt_id,
            trace_id=context.trace_id,
            idempotency_key=context.idempotency_key,
            execution_state=execution_state,
            executed=executed_bool,
            audit_status="dropped_fail_open",
            module_outcome=module_outcome,
            module_error_code=err_code,
            retryable=False,
        )
        config.record_diagnostic(context, recovery)
        if final_error is not None:
            if isinstance(final_error, ModuleError):
                if execution_state != "not_executed":
                    final_error.retryable = False
                final_error.details.update(recovery.to_dict())
            else:
                wrapped = propagate_error(final_error, module_id, context)
                wrapped.retryable = False
                wrapped.details.update(recovery.to_dict())
                final_error = wrapped
    elif final_error is not None and not isinstance(final_error, ModuleError):
        final_error = propagate_error(final_error, module_id, context)

    if context._active_audit_capture is not None:
        context._active_audit_capture.settled_execution_state = execution_state

    if audit_status_str == "recorded" and module_outcome == "cancelled" and context._active_audit_capture is not None:
        context._active_audit_capture.payload = AuditRecoveryPayload(
            audit_id=outcome_record.audit_id,
            attempt_id=attempt_id,
            trace_id=context.trace_id,
            idempotency_key=context.idempotency_key,
            execution_state=execution_state,
            executed=executed_bool,
            audit_status="recorded",
            module_outcome=module_outcome,
            module_error_code=err_code,
            retryable=False,
        )

    if stream_observation is not None:
        audit_observer = stream_observation.record_audit_metadata
    if audit_observer is not None:
        eff_retryable: bool | None = (
            False
            if (audit_status_str != "recorded" and execution_state != "not_executed")
            else (getattr(final_error, "retryable", None) if isinstance(final_error, ModuleError) else None)
        )
        audit_observer(
            {
                "execution_state": execution_state,
                "executed": executed_bool,
                "audit_status": audit_status_str,
                "audit_id": context._audit_diagnostic.audit_id if context._audit_diagnostic else outcome_record.audit_id,
                "attempt_id": attempt_id,
                "trace_id": context.trace_id,
                "idempotency_key": context.idempotency_key,
                "module_outcome": module_outcome,
                "module_error_code": err_code,
                "retryable": eff_retryable,
            }
        )

    # Step 11.2: Observer-only middleware after / on_error (strictly AFTER audit settles, redacted inputs/output only).
    context.redacted_inputs = deepcopy(snapshot.redacted_inputs)
    context.redacted_output = deepcopy(redacted_out)
    observer_deadline = context._governed_deadline_ms

    async def settle_observer(result: Any) -> bool:
        if not inspect.isawaitable(result):
            return True
        try:
            if stream_observation is None:
                await result
            else:
                remaining = max(0, observer_deadline - clock.monotonic_ms()) if observer_deadline is not None else 0
                await _await_stream_step(
                    result, module_id=module_id, context=context, clock=clock,
                    deadline_ms=observer_deadline, timeout_ms=remaining,
                )
        except asyncio.CancelledError:
            task = asyncio.current_task()
            if task is not None and task.cancelling():
                raise
            return False
        return True

    if final_error is not None:
        final_error = propagate_error(final_error, module_id, context)
        if module_outcome == "cancelled":
            return None, final_error
        for mw in reversed(middlewares):
            try:
                hook_res: Any = mw.on_error(module_id, deepcopy(snapshot.redacted_inputs), final_error, context)
                await settle_observer(hook_res)
            except Exception:
                pass
        return None, final_error

    observer_failed = False
    for mw in reversed(middlewares):
        try:
            hook_res = mw.after(
                module_id,
                deepcopy(snapshot.redacted_inputs),
                deepcopy(redacted_out) if redacted_out is not None else {},
                context,
            )
            observer_failed = not await settle_observer(hook_res) or observer_failed
        except Exception:
            observer_failed = True
    if stream_observation is not None:
        stream_observation.record_governed_observers(failed=observer_failed)
    if record_step is not None:
        record_step("audit_outcome")
    return validated_output, None


async def run_governed_call(
    *,
    registry: Registry,
    config: GovernedConfig,
    middleware_manager: MiddlewareManager,
    module_id: str,
    inputs: dict[str, Any] | None,
    context: Context[Any],
    version_hint: str | None = None,
    redaction_config: Any = None,
    max_call_depth: int = DEFAULT_MAX_CALL_DEPTH,
    max_module_repeat: int = DEFAULT_MAX_MODULE_REPEAT,
    default_timeout_ms: int = 0,
    global_timeout_ms: int = 0,
    trace: PipelineTrace | None = None,
) -> dict[str, Any]:
    """Execute a governed unary module call following the 11-step 0.35 Core Contracts PEP."""
    from apcore.cancel import CancelToken

    clock: Clock = context.clock or config.clock or SystemClock()
    start_ms = clock.monotonic_ms()
    middlewares = middleware_manager.snapshot()
    last_step_ms = start_ms

    def record_step(name: str) -> None:
        nonlocal last_step_ms
        assert trace is not None
        now_ms = clock.monotonic_ms()
        trace.steps.append(StepTrace(name, max(0, now_ms - last_step_ms), StepResult(action="continue")))
        last_step_ms = now_ms

    recorder = record_step if trace is not None else None
    attempt_id = f"att-{uuid.uuid4().hex[:16]}"
    derived_token = context.cancel_token.child() if context.cancel_token is not None else CancelToken()
    exec_ctx = context.child(module_id, idempotency_key=context.idempotency_key)
    context._claim_audit_capture(exec_ctx)
    if exec_ctx.caller_id is None and context.caller_id is not None:
        exec_ctx.caller_id = context.caller_id
    exec_ctx.cancel_token = derived_token
    _set_global_timeout(exec_ctx, clock, global_timeout_ms)

    budget_res = None
    if exec_ctx._call_budget is not None:
        try:
            budget_res = exec_ctx._call_budget._reserve(module_id)
        except ModuleError as budget_exc:
            await _emit_audit(
                config.audit_sink,
                _make_audit_record(
                    attempt_id=attempt_id,
                    phase="outcome",
                    context=exec_ctx,
                    module_id=module_id,
                    handle=None,
                    module_version=None,
                    canonical_digest=None,
                    redacted_inputs=None,
                    redacted_output=None,
                    auth_verdict="not_evaluated",
                    auth_rule_id=None,
                    auth_phase=None,
                    approval_status="not_required",
                    approval_correlation_id=None,
                    execution_state="not_executed",
                    outcome="error",
                    error_code=budget_exc.code,
                    start_ms=start_ms,
                    clock=clock,
                ),
                context=exec_ctx,
                clock=clock,
                strict_deadline=False,
            )
            raise
    try:
        module, merged_ann, handle, snapshot, p1_decision, p2_decision, credential = await _admit_steps_1_to_6(
            registry=registry,
            config=config,
            module_id=module_id,
            inputs=inputs,
            context=exec_ctx,
            version_hint=version_hint,
            attempt_id=attempt_id,
            start_ms=start_ms,
            clock=clock,
            redaction_config=redaction_config,
            max_call_depth=max_call_depth,
            max_module_repeat=max_module_repeat,
            record_step=recorder,
        )
        declared_timeout = _read_module_timeout_ms(module, module_id)
        timeout_ms = default_timeout_ms if declared_timeout is None else declared_timeout
        approval_status, approval_correlation_id, lease = await _admit_steps_7_and_8(
            registry=registry,
            config=config,
            module_id=module_id,
            merged_ann=merged_ann,
            handle=handle,
            snapshot=snapshot,
            p1_decision=p1_decision,
            p2_decision=p2_decision,
            credential=credential,
            context=exec_ctx,
            attempt_id=attempt_id,
            start_ms=start_ms,
            clock=clock,
            record_step=recorder,
        )
    except BaseException:
        if budget_res is not None:
            budget_res.release()
        raise

    execution_state: ExecutionState = "not_executed"
    module_outcome: ModuleOutcome = "unknown"
    module_output: Any = None
    module_error: Exception | None = None

    with lease:
        # Check already-expired deadline BEFORE dispatch so expired calls never execute.
        deadline_ms, effective_timeout_ms = _execution_deadline(exec_ctx, clock, timeout_ms)
        if deadline_ms is not None:
            if clock.monotonic_ms() >= deadline_ms:
                if budget_res is not None:
                    budget_res.release()
                if exec_ctx.cancel_token is not None:
                    exec_ctx.cancel_token.cancel("timeout")
                try:
                    _raise_for_deadline_race(module_id, exec_ctx, effective_timeout_ms)
                except Exception as dl_exc:
                    _, final_err = await _settle_outcome(
                        config=config,
                        middlewares=middlewares,
                        module_id=module_id,
                        handle=handle,
                        snapshot=snapshot,
                        p1_decision=p1_decision,
                        p2_decision=p2_decision,
                        approval_status=approval_status,
                        approval_correlation_id=approval_correlation_id,
                        execution_state="not_executed",
                        module_outcome="cancelled" if isinstance(dl_exc, ExecutionCancelledError) else "error",
                        module_output=None,
                        module_error=dl_exc,
                        output_schema=None,
                        context=exec_ctx,
                        attempt_id=attempt_id,
                        start_ms=start_ms,
                        clock=clock,
                    )
                    assert final_err is not None
                    raise final_err from dl_exc

        if budget_res is not None:
            try:
                budget_res.start()
                exec_ctx._budget_reservation = budget_res
            except BaseException:
                budget_res.release()
                raise

        exec_start_ms = clock.monotonic_ms()
        execution_state = "unknown"
        work = asyncio.create_task(_execute_module(module, snapshot._inputs_for_dispatch(), exec_ctx))

        def finish_budget() -> None:
            if budget_res is not None:
                budget_res.finish()
                exec_ctx._budget_reservation = None

        try:
            module_output = await _await_stream_step(
                asyncio.shield(work), module_id=module_id, context=exec_ctx, clock=clock,
                deadline_ms=deadline_ms, timeout_ms=effective_timeout_ms,
            )
            execution_state = "executed"
            module_outcome = "ok"
        except ExecutionCancelledError as exc:
            module_error = exc
            execution_state = "unknown"
            module_outcome = "cancelled"
        except asyncio.CancelledError:
            module_error = ExecutionCancelledError(
                reason=exec_ctx.cancel_token.reason if exec_ctx.cancel_token else None
            )
            execution_state = "unknown"
            module_outcome = "cancelled"
        except ModuleTimeoutError as exc:
            if not merged_ann.idempotent:
                exc.retryable = False
            module_error = exc
            execution_state = "unknown"
            module_outcome = "error"
        except Exception as exc:
            module_error = exc
            execution_state = "executed"
            module_outcome = "error"
        finally:
            defer_cleanup = not work.done()
            if defer_cleanup and not isinstance(module_error, ModuleTimeoutError) and inspect.iscoroutinefunction(module.execute):
                work.cancel()
            if not defer_cleanup:
                finish_budget()
                _consume_task_result(work)
            exec_ctx._governed_duration_ms = max(0, clock.monotonic_ms() - exec_start_ms)

        async def finish_work() -> None:
            try:
                await asyncio.gather(work, return_exceptions=True)
            finally:
                finish_budget()

        if recorder is not None:
            recorder("execute")
        try:
            validated_out, final_err = await _settle_outcome(
                config=config,
                middlewares=middlewares,
                module_id=module_id,
                handle=handle,
                snapshot=snapshot,
                p1_decision=p1_decision,
                p2_decision=p2_decision,
                approval_status=approval_status,
                approval_correlation_id=approval_correlation_id,
                execution_state=execution_state,
                module_outcome=module_outcome,
                module_output=module_output,
                module_error=module_error,
                output_schema=getattr(module, "output_schema", None),
                context=exec_ctx,
                attempt_id=attempt_id,
                start_ms=start_ms,
                clock=clock,
                redaction_config=redaction_config,
                record_step=recorder,
            )
        finally:
            if defer_cleanup:
                _track_execution_cleanup(config, lease.release_after(finish_work))
        if final_err is not None:
            if isinstance(final_err, ModuleExecuteError) and final_err.cause is not None:
                raise final_err from final_err.cause
            raise final_err
        assert validated_out is not None
        if trace is not None:
            trace.total_duration_ms = max(0, clock.monotonic_ms() - start_ms)
            trace.success = True
        return validated_out


async def run_governed_preflight(
    *,
    registry: Registry,
    config: GovernedConfig,
    module_id: str,
    inputs: dict[str, Any] | None,
    context: Context[Any],
    version_hint: str | None = None,
    redaction_config: Any = None,
    max_call_depth: int = DEFAULT_MAX_CALL_DEPTH,
    max_module_repeat: int = DEFAULT_MAX_MODULE_REPEAT,
    global_timeout_ms: int = 0,
) -> PreflightResult:
    """Execute governed Steps 1–6 before invoking module.preview() (never bypasses Authorizer)."""
    from apcore.cancel import CancelToken

    clock: Clock = context.clock or config.clock or SystemClock()
    start_ms = clock.monotonic_ms()
    attempt_id = f"att-{uuid.uuid4().hex[:16]}"
    derived_token = context.cancel_token.child() if context.cancel_token is not None else CancelToken()
    exec_ctx = context.child(module_id, idempotency_key=context.idempotency_key)
    if exec_ctx.caller_id is None and context.caller_id is not None:
        exec_ctx.caller_id = context.caller_id
    exec_ctx.cancel_token = derived_token
    _set_global_timeout(exec_ctx, clock, global_timeout_ms)
    checks: list[PreflightCheckResult] = [PreflightCheckResult(check="module_id", passed=True)]
    completed_steps: list[str] = []
    try:
        module, merged_ann, _handle, snapshot, p1_dec, p2_dec, _cred = await _admit_steps_1_to_6(
            registry=registry,
            config=config,
            module_id=module_id,
            inputs=inputs,
            context=exec_ctx,
            version_hint=version_hint,
            attempt_id=attempt_id,
            start_ms=start_ms,
            clock=clock,
            redaction_config=redaction_config,
            max_call_depth=max_call_depth,
            max_module_repeat=max_module_repeat,
            record_step=completed_steps.append,
        )
        checks.extend(
            PreflightCheckResult(check=name, passed=True)
            for name in ("context", "call_chain", "module_lookup", "acl", "schema")
        )
        effective_policy = config.policy if config.policy is not None else ExecutionPolicy()
        policy_req = bool(
            effective_policy.resolve(
                module_id, merged_ann, arguments=deepcopy(snapshot.inputs), context=exec_ctx
            ).needs_approval
        )
        needs_approval = bool(
            merged_ann.requires_approval
            or policy_req
            or p1_dec.verdict == "require_approval"
            or p1_dec.approval_required
            or p2_dec.verdict == "require_approval"
            or p2_dec.approval_required
        )

        def hook_context() -> Context[Any]:
            detached = exec_ctx._with_local_binding()
            detached.identity = deepcopy(exec_ctx.identity)
            return detached

        preflight_fn = getattr(module, "preflight", None)
        if callable(preflight_fn):
            try:
                result = preflight_fn(snapshot._inputs_for_dispatch(), hook_context())
                warnings = await result if inspect.isawaitable(result) else result
            except Exception as exc:
                warnings = [f"preflight() raised {type(exc).__name__}"]
            checks.append(
                PreflightCheckResult(
                    check="module_preflight",
                    passed=True,
                    warnings=warnings if isinstance(warnings, list) else [],
                )
            )
        preview_out: PreviewResult | None = None
        preview_fn = getattr(module, "preview", None)
        if callable(preview_fn):
            try:
                res = preview_fn(snapshot._inputs_for_dispatch(), hook_context())
                raw_preview = await res if inspect.isawaitable(res) else res
                if isinstance(raw_preview, PreviewResult):
                    preview_out = raw_preview
                    checks.append(PreflightCheckResult(check="module_preview", passed=True))
            except Exception as exc:
                checks.append(
                    PreflightCheckResult(
                        check="module_preview",
                        passed=True,
                        warnings=[f"preview() raised {type(exc).__name__}"],
                    )
                )
        return PreflightResult(
            valid=True,
            checks=checks,
            requires_approval=needs_approval,
            predicted_changes=list(preview_out.changes) if preview_out is not None else [],
        )
    except ModuleError as exc:
        if exc.code in ("ACL_DENIED", "POLICY_EVALUATION_ERROR"):
            check_name = "acl"
        elif exc.code in ("MODULE_NOT_FOUND", "MODULE_DISABLED"):
            check_name = "module_lookup"
        else:
            check_name = "schema"
            if "pre_execute_authorization" in completed_steps:
                checks.extend(
                    PreflightCheckResult(check=name, passed=True)
                    for name in ("context", "call_chain", "module_lookup", "acl")
                )
        checks.append(PreflightCheckResult(check=check_name, passed=False, error=exc.to_dict()))
        return PreflightResult(valid=False, checks=checks)


async def _await_stream_step(
    awaitable: Awaitable[Any],
    *,
    module_id: str,
    context: Context[Any],
    clock: Clock,
    deadline_ms: int | None,
    timeout_ms: int,
    deferred_cleanup: list[asyncio.Future[Any]] | None = None,
) -> Any:
    """Wait for one streaming operation and keep cleanup within its invocation."""
    task = asyncio.ensure_future(awaitable)
    waiting: set[asyncio.Future[Any]] = {task}
    timer = asyncio.create_task(clock.sleep_until_ms(deadline_ms)) if deadline_ms is not None else None
    if timer is not None:
        waiting.add(timer)
    token = context.cancel_token
    unsubscribe = None
    if token is not None:
        loop = asyncio.get_running_loop()
        cancelled = loop.create_future()

        def signal_cancelled() -> None:
            def wake() -> None:
                if not cancelled.done():
                    cancelled.set_result(None)

            loop.call_soon_threadsafe(wake)

        unsubscribe = token._listen(signal_cancelled)
        if token.is_cancelled:
            signal_cancelled()
        waiting.add(cancelled)
    try:
        done, _ = await asyncio.wait(waiting, return_when=asyncio.FIRST_COMPLETED)
        expired = deadline_ms is not None and clock.monotonic_ms() >= deadline_ms
        if expired and token is not None:
            token.cancel("timeout")
        if expired or task not in done or (token is not None and token.is_cancelled):
            if task.done() and not task.cancelled():
                task.exception()
            _raise_for_deadline_race(module_id, context, timeout_ms)
        return task.result()
    finally:
        if unsubscribe is not None:
            unsubscribe()
        pending = [item for item in waiting if not item.done()]
        for item in pending:
            item.cancel()
        if deferred_cleanup is not None and task in pending:
            deferred_cleanup.append(task)
            pending.remove(task)
        if pending:
            await asyncio.gather(*pending, return_exceptions=True)


async def run_governed_stream(
    *,
    registry: Registry,
    config: GovernedConfig,
    middleware_manager: MiddlewareManager,
    module_id: str,
    inputs: dict[str, Any] | None,
    context: Context[Any],
    version_hint: str | None = None,
    audit_observer: Callable[[dict[str, Any]], None] | None = None,
    stream_observation: _StreamObservation | None = None,
    redaction_config: Any = None,
    max_call_depth: int = DEFAULT_MAX_CALL_DEPTH,
    max_module_repeat: int = DEFAULT_MAX_MODULE_REPEAT,
    default_timeout_ms: int = 0,
    global_timeout_ms: int = 0,
    max_merge_depth: int = 32,
) -> AsyncGenerator[dict[str, Any], None]:
    """Execute governed Steps 1–8 admission, hold slot lease across streaming, and settle outcome audit."""
    from apcore.cancel import CancelToken

    clock: Clock = context.clock or config.clock or SystemClock()
    start_ms = clock.monotonic_ms()
    middlewares = middleware_manager.snapshot()
    attempt_id = f"att-{uuid.uuid4().hex[:16]}"
    derived_token = context.cancel_token.child() if context.cancel_token is not None else CancelToken()
    exec_ctx = context.child(module_id, idempotency_key=context.idempotency_key)
    context._claim_audit_capture(exec_ctx)
    if exec_ctx.caller_id is None and context.caller_id is not None:
        exec_ctx.caller_id = context.caller_id
    exec_ctx.cancel_token = derived_token
    if stream_observation is not None:
        stream_observation.cancel_token = derived_token
    _set_global_timeout(exec_ctx, clock, global_timeout_ms)

    budget_res = None
    if exec_ctx._call_budget is not None:
        try:
            budget_res = exec_ctx._call_budget._reserve(module_id)
        except ModuleError as budget_exc:
            await _emit_audit(
                config.audit_sink,
                _make_audit_record(
                    attempt_id=attempt_id,
                    phase="outcome",
                    context=exec_ctx,
                    module_id=module_id,
                    handle=None,
                    module_version=None,
                    canonical_digest=None,
                    redacted_inputs=None,
                    redacted_output=None,
                    auth_verdict="not_evaluated",
                    auth_rule_id=None,
                    auth_phase=None,
                    approval_status="not_required",
                    approval_correlation_id=None,
                    execution_state="not_executed",
                    outcome="error",
                    error_code=budget_exc.code,
                    start_ms=start_ms,
                    clock=clock,
                ),
                context=exec_ctx,
                clock=clock,
                strict_deadline=False,
            )
            raise
    try:
        module, merged_ann, handle, snapshot, p1_decision, p2_decision, credential = await _admit_steps_1_to_6(
            registry=registry,
            config=config,
            module_id=module_id,
            inputs=inputs,
            context=exec_ctx,
            version_hint=version_hint,
            attempt_id=attempt_id,
            start_ms=start_ms,
            clock=clock,
            redaction_config=redaction_config,
            max_call_depth=max_call_depth,
            max_module_repeat=max_module_repeat,
        )
        declared_timeout = _read_module_timeout_ms(module, module_id)
        timeout_ms = default_timeout_ms if declared_timeout is None else declared_timeout
        approval_status, approval_correlation_id, lease = await _admit_steps_7_and_8(
            registry=registry,
            config=config,
            module_id=module_id,
            merged_ann=merged_ann,
            handle=handle,
            snapshot=snapshot,
            p1_decision=p1_decision,
            p2_decision=p2_decision,
            credential=credential,
            context=exec_ctx,
            attempt_id=attempt_id,
            start_ms=start_ms,
            clock=clock,
        )
    except BaseException:
        if budget_res is not None:
            budget_res.release()
        if stream_observation is not None and exec_ctx._audit_diagnostic is not None:
            stream_observation.record_audit_metadata(exec_ctx._audit_diagnostic.to_dict())
        raise

    stream_fn = getattr(module, "stream", None)
    execution_state: ExecutionState = "unknown"
    module_outcome: ModuleOutcome = "unknown"
    module_error: Exception | None = None
    accumulated: dict[str, Any] = {}
    final_err: Exception | None = None

    with lease:
        deadline_ms, effective_timeout_ms = _execution_deadline(exec_ctx, clock, timeout_ms)
        if deadline_ms is not None and clock.monotonic_ms() >= deadline_ms:
            if budget_res is not None:
                budget_res.release()
            if exec_ctx.cancel_token is not None:
                exec_ctx.cancel_token.cancel("timeout")
            try:
                _raise_for_deadline_race(module_id, exec_ctx, effective_timeout_ms)
            except Exception as dl_exc:
                _, final_err = await _settle_outcome(
                    config=config,
                    middlewares=middlewares,
                    module_id=module_id,
                    handle=handle,
                    snapshot=snapshot,
                    p1_decision=p1_decision,
                    p2_decision=p2_decision,
                    approval_status=approval_status,
                    approval_correlation_id=approval_correlation_id,
                    execution_state="not_executed",
                    module_outcome="cancelled" if isinstance(dl_exc, ExecutionCancelledError) else "error",
                    module_output=None,
                    module_error=dl_exc,
                    output_schema=None,
                    context=exec_ctx,
                    attempt_id=attempt_id,
                    start_ms=start_ms,
                    clock=clock,
                    audit_observer=audit_observer,
                    stream_observation=stream_observation,
                )
                assert final_err is not None
                raise final_err from dl_exc

        if budget_res is not None:
            try:
                budget_res.start()
                exec_ctx._budget_reservation = budget_res
            except BaseException:
                budget_res.release()
                raise

        exec_start_ms = clock.monotonic_ms()
        agen: Any = None
        pending_producer_steps: list[asyncio.Future[Any]] = []

        async def close_producer() -> None:
            producer = agen
            if pending_producer_steps:
                results = await asyncio.gather(*pending_producer_steps, return_exceptions=True)
                if producer is None and callable(stream_fn):
                    producer = results[0]
            close = getattr(producer, "aclose", None)
            if callable(close) and not isinstance(producer, BaseException):
                closing_result = close()
                if inspect.isawaitable(closing_result):
                    await closing_result

        def finish_budget() -> None:
            if budget_res is not None:
                budget_res.finish()
                exec_ctx._budget_reservation = None

        async def deferred_producer_cleanup() -> None:
            try:
                await close_producer()
            finally:
                finish_budget()

        try:
            wait_for_step = partial(
                _await_stream_step, module_id=module_id, context=exec_ctx, clock=clock,
                deadline_ms=deadline_ms, timeout_ms=effective_timeout_ms,
                deferred_cleanup=pending_producer_steps,
            )
            if callable(stream_fn):
                source = stream_fn(snapshot._inputs_for_dispatch(), exec_ctx)
                agen = await wait_for_step(source) if inspect.isawaitable(source) else source
                aiter = agen.__aiter__()
                chunk_idx = 0
                while True:
                    try:
                        chunk = await wait_for_step(aiter.__anext__())
                    except StopAsyncIteration:
                        break
                    normalized_chunk = normalize_module_output(chunk)
                    if not isinstance(normalized_chunk, dict):
                        raise _invalid_stream_chunk(chunk_idx, chunk)
                    chunk = normalized_chunk
                    _deep_merge_chunk(accumulated, chunk, max_depth=max_merge_depth)
                    chunk_idx += 1
                    yield deepcopy(chunk)
            else:
                work = asyncio.create_task(_execute_module(module, snapshot._inputs_for_dispatch(), exec_ctx))
                try:
                    out = await wait_for_step(asyncio.shield(work))
                finally:
                    if not work.done():
                        if inspect.iscoroutinefunction(module.execute):
                            work.cancel()
                        pending_producer_steps.append(work)
                    else:
                        _consume_task_result(work)
                out = _normalize_execution_output(module_id, out)
                _deep_merge_chunk(accumulated, out, max_depth=max_merge_depth)
            execution_state = "executed"
            module_outcome = "ok"
        except ExecutionCancelledError as exc:
            module_error = exc
            execution_state = "unknown"
            module_outcome = "cancelled"
        except asyncio.CancelledError:
            module_error = ExecutionCancelledError(
                reason=exec_ctx.cancel_token.reason if exec_ctx.cancel_token else None
            )
            execution_state = "unknown"
            module_outcome = "cancelled"
        except GeneratorExit:
            module_error = ExecutionCancelledError(reason="caller_cancelled")
            execution_state = "unknown"
            module_outcome = "cancelled"
            raise
        except ModuleTimeoutError as exc:
            if not merged_ann.idempotent:
                exc.retryable = False
            module_error = exc
            execution_state = "unknown"
            module_outcome = "error"
        except Exception as exc:
            module_error = exc
            execution_state = "executed"
            module_outcome = "error"
        finally:
            deferred = bool(pending_producer_steps) or (
                agen is not None and isinstance(module_error, (ExecutionCancelledError, ModuleTimeoutError))
            )
            if not deferred:
                try:
                    await close_producer()
                except asyncio.CancelledError:
                    if module_error is None:
                        module_error = ExecutionCancelledError(
                            reason=exec_ctx.cancel_token.reason if exec_ctx.cancel_token else None
                        )
                        execution_state = "unknown"
                        module_outcome = "cancelled"
                except Exception as close_exc:
                    if module_error is None:
                        module_error = close_exc
                        execution_state = "executed"
                        module_outcome = "error"
                finally:
                    finish_budget()
            exec_ctx._governed_duration_ms = max(0, clock.monotonic_ms() - exec_start_ms)
            try:
                validated_output, final_err = await _settle_outcome(
                    config=config,
                    middlewares=middlewares,
                    module_id=module_id,
                    handle=handle,
                    snapshot=snapshot,
                    p1_decision=p1_decision,
                    p2_decision=p2_decision,
                    approval_status=approval_status,
                    approval_correlation_id=approval_correlation_id,
                    execution_state=execution_state,
                    module_outcome=module_outcome,
                    module_output=accumulated if module_error is None else None,
                    module_error=module_error,
                    output_schema=getattr(module, "output_schema", None),
                    context=exec_ctx,
                    attempt_id=attempt_id,
                    start_ms=start_ms,
                    clock=clock,
                    audit_observer=audit_observer,
                    stream_observation=stream_observation,
                    redaction_config=redaction_config,
                )
            finally:
                if deferred:
                    cleanup = lease.release_after(deferred_producer_cleanup)
                    _track_execution_cleanup(config, cleanup)
                    if stream_observation is not None:
                        stream_observation.deferred_cleanup = cleanup
        if final_err is not None:
            if stream_observation is not None and not callable(stream_fn):
                stream_observation.output = None
            raise final_err
        if not callable(stream_fn) and validated_output is not None:
            yield deepcopy(validated_output)
