"""0.35 Governed Assembly Mode PEP engine (P0-1 & P0-2 normative pipeline)."""

from __future__ import annotations

import asyncio
import inspect
import json
import uuid
from collections import OrderedDict
from collections.abc import AsyncGenerator, Callable
from copy import deepcopy
from dataclasses import dataclass, field
from typing import Any

from apcore._post_validation_policy import _argument_digest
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
from apcore.cancel import ExecutionCancelledError, deadline_race_error_code
from apcore.clock import Clock, SystemClock
from apcore.context import Context, _APPROVAL_TOKEN_KEY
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
from apcore.middleware.manager import MiddlewareManager
from apcore.module import ModuleAnnotations, PreflightCheckResult, PreflightResult, PreviewResult
from apcore.policy import ExecutionPolicy, strip_approval_token
from apcore.registry.registry import GenerationHandle, Registry
from apcore.schema.annotations import governance_union
from apcore.schema.hardening import validate_schema_dict
from apcore.utils.call_chain import guard_call_chain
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

    def record_diagnostic(self, context: Context[Any], payload: AuditRecoveryPayload) -> None:
        self.last_diagnostic = payload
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


def _validate_against_schema(schema: Any, data: dict[str, Any], *, label: str) -> dict[str, Any]:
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
        try:
            validated = schema.model_validate(data)
            if isinstance(validated, dict):
                return deepcopy(validated)
            if hasattr(validated, "model_dump"):
                dumped = validated.model_dump()
                return deepcopy(dumped) if isinstance(dumped, dict) else deepcopy(data)
            return deepcopy(data)
        except Exception as exc:
            raise SchemaValidationError(message=str(exc)) from exc
    return deepcopy(data)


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
    if context is not None and clock is not None and context.global_deadline is not None:
        raw_dl = _monotonic_deadline_ms(context.global_deadline, clock)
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
    return isinstance(ack, AuditAck) and ack.acknowledged is True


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
) -> AccessDecision:
    if authorizer is None:
        return AccessDecision(verdict="deny", reason="No Authorizer configured (fail-closed)")
    try:
        decision = await authorizer.authorize(request)
    except Exception as exc:
        raise PolicyEvaluationError(f"Authorizer failed: {exc}") from exc
    valid = _VALID_PHASE1_VERDICTS if request.phase == "pre_execute" else _VALID_PHASE2_VERDICTS
    if not isinstance(decision, AccessDecision) or decision.verdict not in valid:
        raise PolicyEvaluationError(f"Authorizer returned invalid {request.phase} verdict")
    return decision


def _raise_for_deadline_race(module_id: str, context: Context[Any], timeout_ms: int) -> None:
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
) -> tuple[Any, ModuleAnnotations, GenerationHandle, InvocationSnapshot, AccessDecision, AccessDecision, str | None]:
    # Invocation guard: call-chain depth / cycle check when called nested.
    if context.call_chain:
        guard_call_chain(module_id, list(context.call_chain))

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

    # Step 2: Atomic coherent (module, descriptor, handle) resolution.
    try:
        module, definition, handle = registry.resolve_slot_snapshot(module_id, version_slot=version_hint)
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
        p1_decision = await _authorize_phase(config.authorizer, p1_req)
    except PolicyEvaluationError:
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
                error_code="POLICY_EVALUATION_ERROR",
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

    # Step 4: Declared pure input normalization (never sees credential).
    normalized = deepcopy(business_inputs)
    for normalizer in config.normalizers:
        normalized = deepcopy(normalizer(module_id, normalized, context))

    # Revalidate principal frame after normalizers before Phase 2.
    if context.caller_id != initial_caller_id or _identity_projection(context) != initial_identity_proj:
        raise PolicyEvaluationError("Admission principal mutated during input normalization")

    # Step 5: Input schema validation & detached immutable InvocationSnapshot.
    validated = _validate_against_schema(getattr(module, "input_schema", None), normalized, label="Input")
    digest = _argument_digest(validated)
    input_schema = getattr(module, "input_schema", None)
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
    )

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
        p2_decision = await _authorize_phase(config.authorizer, p2_req)
    except PolicyEvaluationError:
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
                error_code="POLICY_EVALUATION_ERROR",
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

    return module, merged_ann, handle, snapshot, p1_decision, p2_decision, credential


class _EnteredLease:
    """Wrapper around an already-entered generation lease context manager with idempotent release."""

    def __init__(self, cm: Any) -> None:
        self._cm = cm
        self._released = False
        self.handle = cm.__enter__()

    def release(self) -> None:
        if not self._released:
            self._released = True
            self._cm.__exit__(None, None, None)

    def __enter__(self) -> Any:
        return self.handle

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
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

    if credential is not None:
        if config.approval_handler is None:
            raise ApprovalDeniedError(
                ApprovalResult(
                    status="rejected",
                    reason="Resume credential supplied but no GovernedApprovalHandler is configured",
                ),
                module_id=module_id,
            )
        ver = await config.approval_handler.verify_approval(credential, binding, clock.monotonic_ms())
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
            raise ApprovalDeniedError(
                ApprovalResult(
                    status="rejected",
                    reason="Approval required in Governed Assembly Mode but no ApprovalHandler is configured",
                ),
                module_id=module_id,
            )
        req = ApprovalRequest(
            module_id=module_id,
            arguments=deepcopy(snapshot.redacted_inputs),
            context=context,
            annotations=merged_ann,
            caller_id=context.caller_id,
            action=module_id,
            module_version=snapshot.module_version,
            canonical_args_digest=snapshot.canonical_args_digest,
            authority_key=snapshot.identity_projection,
            binding=binding,
        )
        res = await config.approval_handler.request_approval(req)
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
            # Sanitize wire error: never serialize a redeemable bearer credential in approval_id.
            safe_res = ApprovalResult(
                status="pending",
                approved_by=res.approved_by,
                reason=res.reason,
                approval_id=None,
                audit_id=approval_correlation_id,
                metadata=res.metadata,
            )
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
    if context.global_deadline is not None:
        dl_pre = _monotonic_deadline_ms(context.global_deadline, clock)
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
            raise AuditReservationError(
                details={
                    "audit_id": intent_record.audit_id,
                    "attempt_id": attempt_id,
                    "trace_id": context.trace_id,
                    "idempotency_key": context.idempotency_key,
                    "execution_state": "not_executed",
                    "executed": False,
                    "audit_status": "reservation_failed",
                }
            )
    elif config.audit_sink is not None:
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
        if context.global_deadline is not None:
            dl_check = _monotonic_deadline_ms(context.global_deadline, clock)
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
                    if context.global_deadline is not None:
                        dl_ms = _monotonic_deadline_ms(context.global_deadline, clock)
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

    return approval_status, approval_correlation_id, lease


async def _settle_outcome(
    *,
    config: GovernedConfig,
    middleware_manager: MiddlewareManager,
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
    redaction_config: Any = None,
) -> tuple[dict[str, Any] | None, Exception | None]:
    # Step 10: Output schema validation (preserving execution_state="executed" on failure) + redaction.
    validated_output = module_output
    if module_error is None and output_schema is not None:
        if not isinstance(module_output, dict):
            module_error = SchemaValidationError(
                message=f"Output validation failed: expected object, got {type(module_output).__name__}"
            )
            module_outcome = "error"
            validated_output = None
        else:
            try:
                validated_output = _validate_against_schema(output_schema, module_output, label="Output")
            except SchemaValidationError as exc:
                module_error = exc
                module_outcome = "error"
                validated_output = None

    redacted_out = (
        _redact(validated_output, output_schema, redaction_config) if isinstance(validated_output, dict) else None
    )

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
    if not outcome_acked:
        if config.audit_failure_policy == "fail_closed":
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
        else:
            audit_status_str = "dropped_fail_open"
            recovery = AuditRecoveryPayload(
                audit_id=outcome_record.audit_id,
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
                    wrapped = ModuleExecuteError(
                        module_id=module_id,
                        message=str(final_error),
                        retryable=False,
                    )
                    wrapped.details.update(recovery.to_dict())
                    final_error = wrapped
    elif final_error is not None and not isinstance(final_error, ModuleError):
        final_error = ModuleExecuteError(module_id=module_id, message=str(final_error))

    if audit_observer is not None:
        eff_retryable: bool | None = (
            False
            if (not outcome_acked and execution_state != "not_executed")
            else (getattr(final_error, "retryable", None) if isinstance(final_error, ModuleError) else None)
        )
        audit_observer(
            {
                "execution_state": execution_state,
                "executed": executed_bool,
                "audit_status": audit_status_str,
                "audit_id": outcome_record.audit_id,
                "attempt_id": attempt_id,
                "trace_id": context.trace_id,
                "idempotency_key": context.idempotency_key,
                "module_outcome": module_outcome,
                "module_error_code": err_code,
                "retryable": eff_retryable,
            }
        )

    # Step 11.2: Observer-only middleware after / on_error (strictly AFTER audit settles, redacted inputs/output only).
    active_mws = middleware_manager.snapshot()
    if final_error is not None:
        for mw in reversed(active_mws):
            try:
                hook_res: Any = mw.on_error(module_id, deepcopy(snapshot.redacted_inputs), final_error, context)
                if inspect.isawaitable(hook_res):
                    await hook_res
            except Exception:
                pass
        return None, final_error

    for mw in reversed(active_mws):
        try:
            hook_res = mw.after(
                module_id,
                deepcopy(snapshot.redacted_inputs),
                deepcopy(redacted_out) if redacted_out is not None else {},
                context,
            )
            if inspect.isawaitable(hook_res):
                await hook_res
        except Exception:
            pass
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
) -> dict[str, Any]:
    """Execute a governed unary module call following the 11-step 0.35 Core Contracts PEP."""
    from apcore.cancel import CancelToken

    clock: Clock = context.clock or config.clock or SystemClock()
    start_ms = clock.monotonic_ms()
    attempt_id = f"att-{uuid.uuid4().hex[:16]}"
    derived_token = context.cancel_token.derive() if context.cancel_token is not None else CancelToken()
    exec_ctx = context.child(module_id, idempotency_key=context.idempotency_key)
    if exec_ctx.caller_id is None and context.caller_id is not None:
        exec_ctx.caller_id = context.caller_id
    exec_ctx.cancel_token = derived_token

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
        )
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
        raise

    execution_state: ExecutionState = "not_executed"
    module_outcome: ModuleOutcome = "unknown"
    module_output: Any = None
    module_error: Exception | None = None

    with lease:
        # Check already-expired deadline BEFORE dispatch so expired calls never execute.
        deadline_ms: int | None = None
        if exec_ctx.global_deadline is not None:
            deadline_ms = _monotonic_deadline_ms(exec_ctx.global_deadline, clock)
            if clock.monotonic_ms() >= deadline_ms:
                if budget_res is not None:
                    budget_res.release()
                if exec_ctx.cancel_token is not None:
                    exec_ctx.cancel_token.cancel("timeout")
                try:
                    _raise_for_deadline_race(module_id, exec_ctx, max(0, deadline_ms - start_ms))
                except Exception as dl_exc:
                    _, final_err = await _settle_outcome(
                        config=config,
                        middleware_manager=middleware_manager,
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
        try:
            dispatch_inputs = deepcopy(snapshot.inputs)
            res_or_coro = module.execute(dispatch_inputs, exec_ctx)
            if inspect.isawaitable(res_or_coro):
                if deadline_ms is not None:
                    exec_task: asyncio.Task[Any] = asyncio.ensure_future(res_or_coro)
                    timer_task: asyncio.Task[None] = asyncio.create_task(clock.sleep_until_ms(deadline_ms))
                    done, pending = await asyncio.wait(
                        {exec_task, timer_task},
                        return_when=asyncio.FIRST_COMPLETED,
                    )
                    for p in pending:
                        p.cancel()
                    if exec_task in done:
                        module_output = exec_task.result()
                    else:
                        if exec_ctx.cancel_token is not None:
                            exec_ctx.cancel_token.cancel("timeout")
                        _raise_for_deadline_race(module_id, exec_ctx, max(0, deadline_ms - start_ms))
                else:
                    module_output = await res_or_coro
            else:
                module_output = res_or_coro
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
            module_error = exc
            execution_state = "unknown"
            module_outcome = "error"
        except Exception as exc:
            module_error = exc
            execution_state = "executed"
            module_outcome = "error"
        finally:
            if budget_res is not None:
                budget_res.finish()
                exec_ctx._budget_reservation = None
            exec_ctx.data["_apcore.governed.duration_ms"] = max(0, clock.monotonic_ms() - exec_start_ms)

        validated_out, final_err = await _settle_outcome(
            config=config,
            middleware_manager=middleware_manager,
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
        )
        if final_err is not None:
            raise final_err
        assert validated_out is not None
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
) -> PreflightResult:
    """Execute governed Steps 1–6 before invoking module.preview() (never bypasses Authorizer)."""
    from apcore.cancel import CancelToken

    clock: Clock = context.clock or config.clock or SystemClock()
    start_ms = clock.monotonic_ms()
    attempt_id = f"att-{uuid.uuid4().hex[:16]}"
    derived_token = context.cancel_token.derive() if context.cancel_token is not None else CancelToken()
    exec_ctx = context.child(module_id, idempotency_key=context.idempotency_key)
    if exec_ctx.caller_id is None and context.caller_id is not None:
        exec_ctx.caller_id = context.caller_id
    exec_ctx.cancel_token = derived_token
    checks: list[PreflightCheckResult] = [PreflightCheckResult(check="module_id", passed=True)]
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
        )
        checks.append(PreflightCheckResult(check="acl", passed=True))
        checks.append(PreflightCheckResult(check="schema", passed=True))
        preview_out: PreviewResult | None = None
        preview_fn = getattr(module, "preview", None)
        if callable(preview_fn):
            res = preview_fn(deepcopy(snapshot.inputs), exec_ctx)
            raw_preview = await res if inspect.isawaitable(res) else res
            if isinstance(raw_preview, PreviewResult):
                preview_out = raw_preview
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
        return PreflightResult(
            valid=True,
            checks=checks,
            requires_approval=needs_approval,
            predicted_changes=list(preview_out.changes) if preview_out is not None else [],
        )
    except ModuleError as exc:
        check_name = "acl" if exc.code in ("ACL_DENIED", "POLICY_EVALUATION_ERROR") else "schema"
        checks.append(PreflightCheckResult(check=check_name, passed=False, error=exc.to_dict()))
        return PreflightResult(valid=False, checks=checks)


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
    redaction_config: Any = None,
) -> AsyncGenerator[dict[str, Any], None]:
    """Execute governed Steps 1–8 admission, hold slot lease across streaming, and settle outcome audit."""
    from apcore.cancel import CancelToken

    clock: Clock = context.clock or config.clock or SystemClock()
    start_ms = clock.monotonic_ms()
    attempt_id = f"att-{uuid.uuid4().hex[:16]}"
    derived_token = context.cancel_token.derive() if context.cancel_token is not None else CancelToken()
    exec_ctx = context.child(module_id, idempotency_key=context.idempotency_key)
    if exec_ctx.caller_id is None and context.caller_id is not None:
        exec_ctx.caller_id = context.caller_id
    exec_ctx.cancel_token = derived_token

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
        )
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
        raise

    stream_fn = getattr(module, "stream", None)
    execution_state: ExecutionState = "unknown"
    module_outcome: ModuleOutcome = "unknown"
    module_error: Exception | None = None
    accumulated: dict[str, Any] = {}
    has_output = False
    final_err: Exception | None = None

    with lease:
        deadline_ms: int | None = (
            _monotonic_deadline_ms(exec_ctx.global_deadline, clock)
            if exec_ctx.global_deadline is not None
            else None
        )
        if deadline_ms is not None and clock.monotonic_ms() >= deadline_ms:
            if budget_res is not None:
                budget_res.release()
            if exec_ctx.cancel_token is not None:
                exec_ctx.cancel_token.cancel("timeout")
            try:
                _raise_for_deadline_race(module_id, exec_ctx, max(0, deadline_ms - start_ms))
            except Exception as dl_exc:
                _, final_err = await _settle_outcome(
                    config=config,
                    middleware_manager=middleware_manager,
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
        try:
            if callable(stream_fn):
                agen = stream_fn(deepcopy(snapshot.inputs), exec_ctx)
                aiter = agen.__aiter__()
                chunk_idx = 0
                while True:
                    next_coro = aiter.__anext__()
                    try:
                        if deadline_ms is not None or exec_ctx.cancel_token is not None:
                            n_task: asyncio.Task[Any] = asyncio.ensure_future(next_coro)
                            wait_tasks: set[asyncio.Future[Any]] = {n_task}
                            t_task: asyncio.Task[None] | None = None
                            cancel_fut: asyncio.Future[None] | None = None
                            unsub_cancel: Callable[[], None] | None = None
                            if deadline_ms is not None:
                                t_task = asyncio.create_task(clock.sleep_until_ms(deadline_ms))
                                wait_tasks.add(t_task)
                            if exec_ctx.cancel_token is not None:
                                loop = asyncio.get_running_loop()
                                cancel_fut = loop.create_future()

                                def _on_stream_cancel() -> None:
                                    if cancel_fut is not None and not cancel_fut.done():
                                        loop.call_soon_threadsafe(cancel_fut.set_result, None)

                                unsub_cancel = exec_ctx.cancel_token._listen(_on_stream_cancel)
                                if exec_ctx.cancel_token.is_cancelled and not cancel_fut.done():
                                    cancel_fut.set_result(None)
                                wait_tasks.add(cancel_fut)
                            try:
                                done, pending = await asyncio.wait(wait_tasks, return_when=asyncio.FIRST_COMPLETED)
                                if n_task not in done:
                                    if (
                                        t_task is not None
                                        and t_task in done
                                        and exec_ctx.cancel_token is not None
                                        and not exec_ctx.cancel_token.is_cancelled
                                    ):
                                        exec_ctx.cancel_token.cancel("timeout")
                                    _raise_for_deadline_race(
                                        module_id,
                                        exec_ctx,
                                        max(0, (deadline_ms - start_ms) if deadline_ms is not None else 0),
                                    )
                                chunk = n_task.result()
                            finally:
                                if unsub_cancel is not None:
                                    unsub_cancel()
                                tasks_to_join: list[asyncio.Future[Any]] = []
                                for pending_t in wait_tasks:
                                    if not pending_t.done():
                                        pending_t.cancel()
                                        tasks_to_join.append(pending_t)
                                if tasks_to_join:
                                    await asyncio.gather(*tasks_to_join, return_exceptions=True)
                        else:
                            chunk = await next_coro
                    except StopAsyncIteration:
                        break
                    if exec_ctx.cancel_token is not None:
                        exec_ctx.cancel_token.check()
                    if not isinstance(chunk, dict):
                        raise InvalidInputError(
                            message=f"Streaming chunk at index {chunk_idx} is not a JSON object",
                            details={"code": "STREAM_CHUNK_NOT_OBJECT", "chunk_index": chunk_idx},
                        )
                    _deep_merge_chunk(accumulated, chunk)
                    has_output = True
                    chunk_idx += 1
                    yield chunk
            else:
                res_or_coro = module.execute(deepcopy(snapshot.inputs), exec_ctx)
                if inspect.isawaitable(res_or_coro):
                    if deadline_ms is not None or exec_ctx.cancel_token is not None:
                        fb_task: asyncio.Task[Any] = asyncio.ensure_future(res_or_coro)
                        fb_wait: set[asyncio.Future[Any]] = {fb_task}
                        fb_timer: asyncio.Task[None] | None = None
                        fb_cancel_fut: asyncio.Future[None] | None = None
                        fb_unsub: Callable[[], None] | None = None
                        if deadline_ms is not None:
                            fb_timer = asyncio.create_task(clock.sleep_until_ms(deadline_ms))
                            fb_wait.add(fb_timer)
                        if exec_ctx.cancel_token is not None:
                            loop = asyncio.get_running_loop()
                            fb_cancel_fut = loop.create_future()

                            def _on_fb_cancel() -> None:
                                if fb_cancel_fut is not None and not fb_cancel_fut.done():
                                    loop.call_soon_threadsafe(fb_cancel_fut.set_result, None)

                            fb_unsub = exec_ctx.cancel_token._listen(_on_fb_cancel)
                            if exec_ctx.cancel_token.is_cancelled and not fb_cancel_fut.done():
                                fb_cancel_fut.set_result(None)
                            fb_wait.add(fb_cancel_fut)
                        try:
                            done, _pending = await asyncio.wait(fb_wait, return_when=asyncio.FIRST_COMPLETED)
                            if fb_task not in done:
                                if (
                                    fb_timer is not None
                                    and fb_timer in done
                                    and exec_ctx.cancel_token is not None
                                    and not exec_ctx.cancel_token.is_cancelled
                                ):
                                    exec_ctx.cancel_token.cancel("timeout")
                                _raise_for_deadline_race(
                                    module_id,
                                    exec_ctx,
                                    max(0, (deadline_ms - start_ms) if deadline_ms is not None else 0),
                                )
                            out = fb_task.result()
                        finally:
                            if fb_unsub is not None:
                                fb_unsub()
                            fb_to_join: list[asyncio.Future[Any]] = []
                            for pending_t in fb_wait:
                                if not pending_t.done():
                                    pending_t.cancel()
                                    fb_to_join.append(pending_t)
                            if fb_to_join:
                                await asyncio.gather(*fb_to_join, return_exceptions=True)
                    else:
                        out = await res_or_coro
                else:
                    out = res_or_coro
                if not isinstance(out, dict):
                    raise InvalidInputError(
                        message="Streaming fallback output is not a JSON object",
                        details={"code": "STREAM_CHUNK_NOT_OBJECT", "chunk_index": 0},
                    )
                _deep_merge_chunk(accumulated, out)
                has_output = True
                yield out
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
            module_error = exc
            execution_state = "unknown"
            module_outcome = "error"
        except Exception as exc:
            module_error = exc
            execution_state = "executed"
            module_outcome = "error"
        finally:
            if agen is not None and hasattr(agen, "aclose"):
                try:
                    await agen.aclose()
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
            if budget_res is not None:
                budget_res.finish()
                exec_ctx._budget_reservation = None
            exec_ctx.data["_apcore.governed.duration_ms"] = max(0, clock.monotonic_ms() - exec_start_ms)
            _, final_err = await _settle_outcome(
                config=config,
                middleware_manager=middleware_manager,
                module_id=module_id,
                handle=handle,
                snapshot=snapshot,
                p1_decision=p1_decision,
                p2_decision=p2_decision,
                approval_status=approval_status,
                approval_correlation_id=approval_correlation_id,
                execution_state=execution_state,
                module_outcome=module_outcome,
                module_output=accumulated if (has_output and module_error is None) else None,
                module_error=module_error,
                output_schema=getattr(module, "output_schema", None),
                context=exec_ctx,
                attempt_id=attempt_id,
                start_ms=start_ms,
                clock=clock,
                audit_observer=audit_observer,
                redaction_config=redaction_config,
            )
        if final_err is not None:
            raise final_err
