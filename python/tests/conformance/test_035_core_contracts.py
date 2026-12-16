"""Conformance drivers for the six 0.35 Core Contracts Phase 1 fixtures."""

from __future__ import annotations

import asyncio
import hashlib
import json
from typing import Any
from unittest.mock import patch

import pytest

from apcore import (
    AllowAllAuthorizer,
    ApprovalBinding,
    ApprovalConsumeResult,
    ApprovalRequest,
    ApprovalResult,
    ApprovalVerification,
    AuditAck,
    AuditRecord,
    CallbackAuthorizer,
    CancelToken,
    Context,
    ExecutionPolicy,
    Executor,
    ExecutorSettings,
    FakeClock,
    Identity,
    InMemoryAuditSink,
    InMemoryApprovalHandler,
    ModuleAnnotations,
    ModuleDescriptor,
    ModuleError,
    Registry,
    deadline_race_error_code,
    safe_check_visibility,
)
from apcore import governed
from apcore.approval_scope import ApprovalScope, ScopedApprovalStore, canonicalize_authority_scope
from apcore.authorizer import AccessDecision, VisibilityDecision
from apcore._post_validation_policy import _argument_digest
from apcore.perception import (
    AlertEvent,
    ErrorHistory,
    ErrorHistoryObserver,
    ThresholdAlertObserver,
    UsageCollector,
    UsageObserver,
)
from conformance.canonical_fixtures import case_ids, load_fixture

TWO_PHASE_FIXTURE = "two_phase_authorization.json"
APPROVAL_FIXTURE = "final_snapshot_approval_binding.json"
APPROVAL_GATE_FIXTURE = "approval_gate.json"
AUDIT_FIXTURE = "audit_side_effect_semantics.json"
REGISTRY_FIXTURE = "registry_generation_replace.json"
CANCEL_CLOCK_FIXTURE = "cancel_reason_and_clock.json"
PERCEPTION_FIXTURE = "perception_pure_memory.json"


def _approval_scope(required: bool, strict_pol: bool = True, revocation_epoch: int = 0) -> ApprovalScope:
    req_payload = json.dumps(
        {
            "needs_approval": required,
            "ann_requires_approval": required,
            "ann_destructive": False,
            "policy_requires": bool(strict_pol and required),
            "p1_requires": False,
            "p2_requires": False,
            "p1_metadata": None,
            "p2_metadata": None,
        },
        sort_keys=True,
        separators=(",", ":"),
        default=str,
    )
    return ApprovalScope(
        entry_id="default",
        partition_id="default",
        authority_scope=canonicalize_authority_scope(),
        approval_requirement_digest=hashlib.sha256(req_payload.encode("utf-8")).hexdigest(),
        revocation_epoch=revocation_epoch,
    )


@pytest.mark.asyncio
@pytest.mark.parametrize("idempotent", [False, True])
async def test_dispatched_timeout_obeys_module_idempotence(idempotent: bool) -> None:
    started = asyncio.Event()

    class PendingModule:
        description = "Wait for the execution timeout"
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}
        annotations = ModuleAnnotations(idempotent=idempotent)

        async def execute(self, _inputs: dict[str, Any], _context: Context) -> dict[str, Any]:
            started.set()
            await asyncio.Future()
            return {}

    registry = Registry()
    registry.register("test.timeout", PendingModule())
    clock = FakeClock(0)
    executor = Executor(
        registry, clock=clock, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink(),
        settings=ExecutorSettings(global_timeout_ms=100),
    )
    task = asyncio.create_task(executor.call_async("test.timeout", {}))
    await asyncio.wait_for(started.wait(), timeout=1)
    clock.advance(100)
    with pytest.raises(ModuleError) as failure:
        await asyncio.wait_for(task, timeout=1)
    assert failure.value.code == "MODULE_TIMEOUT"
    # 0.35 W1/W2 contract: dispatched timeout (execution_state=unknown) is NEVER auto-retryable,
    # even when annotations.idempotent=True.
    assert failure.value.retryable is False


@pytest.mark.asyncio
@pytest.mark.parametrize("case", load_fixture(TWO_PHASE_FIXTURE)["test_cases"], ids=case_ids(TWO_PHASE_FIXTURE))
async def test_two_phase_authorization(case: dict[str, Any]) -> None:
    expected = case["expected"]
    contract = load_fixture(TWO_PHASE_FIXTURE)["driver_contract"]
    module_id = contract["module_id"]

    if case["entry"] == "visibility":
        reg = Registry()

        class VisMod:
            description = "Visibility check"
            input_schema = contract["input_schema"]
            output_schema = {"type": "object"}
            annotations = ModuleAnnotations()

            def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
                return {"ok": True}

        reg.register(module_id, VisMod(), version="1.0.0")
        ctx = Context.create()

        def vis_fn(_mid: str, _d: ModuleDescriptor, _c: Context[Any]) -> VisibilityDecision:
            if case.get("visibility_fault"):
                raise RuntimeError("visibility boom")
            return VisibilityDecision(visible=True, access_hint=case["visibility_hint"])

        auth = CallbackAuthorizer(lambda _r: AccessDecision(verdict="allow"), visibility_fn=vis_fn)
        exe = Executor(reg, authorizer=auth, audit_sink=InMemoryAuditSink())
        page = exe.list_callable(context=ctx)
        if expected["visible"]:
            assert [item.module_id for item in page.items] == [module_id]
            expected_hint = expected["access_hint"]
            mapped = "conditional" if expected_hint == "unknown" else expected_hint
            assert page.items[0].access_hint == mapped
        else:
            assert list(page.items) == []
        desc = reg.get_definition(module_id)
        assert desc is not None
        dec = safe_check_visibility(auth, module_id, desc, ctx)
        assert dec.visible is expected["visible"]
        assert dec.access_hint == expected["access_hint"]
        return

    starts = 0
    preview_ran = False
    phase2_called = False
    approval = InMemoryApprovalHandler(default_decision="approved")

    class Mod:
        description = "Two-phase authz module"
        input_schema = contract["input_schema"]
        output_schema = {"type": "object"}
        annotations = ModuleAnnotations()

        def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            nonlocal starts
            del inputs, context
            starts += 1
            return {"ok": True}

        def preview(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            nonlocal preview_ran
            del inputs, context
            preview_ran = True
            return {}

    async def auth_fn(req: Any) -> AccessDecision:
        nonlocal phase2_called
        if req.phase == "pre_execute":
            v = case["phase1_verdict"]
            if v == "throw":
                raise RuntimeError("pdp fault")
            return AccessDecision(verdict=v)
        phase2_called = True
        return AccessDecision(verdict=case.get("phase2_verdict", "allow"))

    reg = Registry()
    reg.register(module_id, Mod(), metadata={"version": contract["module_version"]})
    if case.get("module_disabled"):
        reg.disable(module_id)

    exe = Executor(
        reg,
        authorizer=CallbackAuthorizer(auth_fn),
        audit_sink=InMemoryAuditSink(),
        approval_handler=approval,
    )

    err_code: str | None = None
    with (
        patch.object(approval, "request_approval", wraps=approval.request_approval) as prompt,
        patch.object(governed, "_validate_against_schema", wraps=governed._validate_against_schema) as validate,
    ):
        try:
            await exe.call_async(module_id, case.get("inputs", {}), Context.create())
        except ModuleError as exc:
            err_code = exc.code

    validation_ran = any(call.kwargs["label"] == "Input" for call in validate.call_args_list)
    approval_prompted = prompt.called
    assert err_code == expected["error_code"]
    assert starts == expected["module_starts"]
    if "validation_ran" in expected:
        assert validation_ran is expected["validation_ran"]
    if "preview_ran" in expected:
        assert preview_ran is expected["preview_ran"]
    if "approval_prompted" in expected:
        assert approval_prompted is expected["approval_prompted"]
    if "phase2_called" in expected:
        assert phase2_called is expected["phase2_called"]


@pytest.mark.asyncio
@pytest.mark.parametrize("case", load_fixture(APPROVAL_GATE_FIXTURE)["test_cases"], ids=case_ids(APPROVAL_GATE_FIXTURE))
async def test_approval_gate(case: dict[str, Any]) -> None:
    expected = case["expected"]
    base_requires = case.get("module_requires_approval", False)
    sources = case.get("governance_sources", {"module": base_requires, "descriptor": base_requires})
    module_id = "test.approval_gate"
    resume = case.get("resume")
    approved_binding: ApprovalBinding | None = None
    requests = verifies = consumes = 0

    class Mod:
        description = "Approval gate fixture"
        input_schema = output_schema = {"type": "object"}
        annotations = ModuleAnnotations(requires_approval=sources["module"])

        def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            return inputs

    class Handler:
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            nonlocal requests
            requests += 1
            return ApprovalResult(**case["approval_result"], audit_id="review-public-id")

        async def verify_approval(self, credential: str, binding: ApprovalBinding, now_ms: int) -> ApprovalVerification:
            nonlocal verifies, approved_binding
            verifies += 1
            assert resume is not None and credential == resume["credential"]
            if resume.get("scoped_handler"):
                assert binding.canonical_args_digest == _argument_digest(expected["resume_arguments"])
                approved_binding = binding
            return ApprovalVerification(approved_binding is not None, "approved" if approved_binding else "rejected")

        async def consume_approval(self, credential: str, binding: ApprovalBinding, now_ms: int) -> ApprovalConsumeResult:
            nonlocal consumes
            consumes += 1
            assert binding == approved_binding
            return ApprovalConsumeResult(True, "consumed")

    registry = Registry()
    registry.register(module_id, Mod(), metadata={"annotations": {"requires_approval": sources["descriptor"]}})
    required_audit = case.get("required_audit", False)
    sink = InMemoryAuditSink() if required_audit or case.get("optional_audit") else None
    executor = Executor(
        registry, authorizer=AllowAllAuthorizer(), audit_disabled=sink is None,
        audit_sink=sink,
        audit_failure_policy="fail_closed" if required_audit else "fail_open",
        approval_handler=Handler() if case["approval_handler_configured"] else None,
        policy=ExecutionPolicy(strict=case.get("execution_policy", {}).get("strict", True)),
    )
    inputs = {"v": 1} if resume is None else {**resume["arguments"], "_approval_token": resume["credential"]}
    outcome = await executor.invoke(module_id, inputs)
    if expected["outcome"] == "proceed":
        assert outcome.status == "succeeded"
        assert outcome.output == {"v": 1}
    else:
        assert outcome.error is not None and outcome.error.code == expected["error_code"]
        assert outcome.execution_state == "not_executed"
        if expected.get("approval_correlation_id"):
            assert outcome.approval is not None
            assert outcome.approval.approval_correlation_id == expected["approval_correlation_id"]
            credential = case["approval_result"]["approval_id"]
            assert credential not in str(outcome.to_conformance_projection())
        if expected.get("recovery_action"):
            assert outcome.recovery is not None and outcome.recovery.action == expected["recovery_action"]
            assert outcome.approval is None

    if "audit_record" in expected:
        assert sink is not None
        records = [record for record in sink.records if record.phase == "outcome"]
        assert len(records) == 1
        assert {key: getattr(records[0], key) for key in expected["audit_record"]} == expected["audit_record"]
        assert outcome.status == expected["invocation_status"]

    assert requests == int(resume is None and expected["gate_invoked"])
    assert verifies == int(resume is not None and case["approval_handler_configured"])
    assert consumes == int(resume is not None and bool(resume.get("scoped_handler")))


@pytest.mark.asyncio
@pytest.mark.parametrize("case", load_fixture(APPROVAL_FIXTURE)["test_cases"], ids=case_ids(APPROVAL_FIXTURE))
async def test_final_snapshot_approval_binding(case: dict[str, Any]) -> None:
    expected = case["expected"]
    if "human_decisions" in case:
        results = []
        for scenario in case["human_decisions"]:
            store = ScopedApprovalStore(authoritative_now_ms=lambda: scenario["now_ms"])
            _, correlation = store.create_pending_grant(
                binding=None, attempt_id="attempt", required_audit=False, expires_at_ms=scenario["expires_at_ms"],
            )
            results.append([store.record_human_decision(correlation, decision) for decision in scenario["decisions"]])
        assert results == expected["decision_results"]
        return
    if "audit_confirmations" in case:
        store = ScopedApprovalStore()
        correlations: dict[str, str] = {}
        confirmed = []
        for attempt in case["audit_confirmations"]:
            key = attempt["grant_attempt_id"]
            if key not in correlations:
                _, correlations[key] = store.create_pending_grant(
                    binding=None, attempt_id=key, required_audit=True
                )
            result = await store.confirm_approval_audit(
                correlations[key], attempt["attempt_id"], "audit-1", attempt["receipt"]
            )
            confirmed.append(result.confirmed)
        assert confirmed == expected["confirmations"]
        return
    contract = load_fixture(APPROVAL_FIXTURE)["driver_contract"]
    module_id = contract["module_id"]
    module_version = contract["module_version"]

    starts = 0
    credential_leaked = False
    verify_calls = 0
    consume_calls = 0
    approval_requests = 0

    class Mod:
        description = "Approval binding module"
        input_schema = contract["input_schema"]
        output_schema = {"type": "object"}
        annotations = ModuleAnnotations(requires_approval=bool(case.get("live_requires_approval", False)))

        def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            nonlocal starts, credential_leaked
            del context
            if "_approval_token" in inputs:
                credential_leaked = True
            starts += 1
            return {"ok": True}

    reg = Registry()
    meta: dict[str, Any] = {"version": module_version}
    if "registry_requires_approval" in case:
        meta["annotations"] = {"requires_approval": bool(case["registry_requires_approval"])}
    reg.register(module_id, Mod(), metadata=meta)

    clock = FakeClock(initial_monotonic_ms=1000)
    base_inputs = {"amount": 42, "secret": "s3cr3t"}
    handle = reg.current_generation_handle(module_id)
    from apcore.entry import EntrySpec, compile_entry_scope

    mode = case["handler_mode"]
    if mode == "reference_default":
        inner_handler = InMemoryApprovalHandler()
    elif mode == "timeout":
        inner_handler = InMemoryApprovalHandler(default_decision="timeout")
    else:
        inner_handler = InMemoryApprovalHandler(default_decision="approved")
    revocation_epoch = inner_handler.bump_revocation_epoch("default") if mode == "rebind_partition_epoch" else 0

    default_scope = _approval_scope(
        bool(case.get("live_requires_approval") or case.get("registry_requires_approval")),
        bool(case.get("execution_policy_strict", True)),
        revocation_epoch,
    )
    binding = ApprovalBinding(
        registry_namespace=reg.registry_namespace,
        resolved_module_id=module_id,
        module_version=module_version,
        version_slot=handle.version_slot,
        registration_generation=handle.generation,
        caller_id=None,
        identity_projection=None,
        canonical_args_digest=_argument_digest(base_inputs),
        scope=default_scope,
    )

    supply_cred = case.get("supply_credential")

    if supply_cred and mode in (
        "valid_single_use", "expire_before_consume", "consume_timeout",
        "revoke_after_verify", "revoke_other_partition", "rebind_partition_epoch",
    ):
        expires_at = 1050 if mode == "expire_before_consume" else 5000
        inner_handler.issue_grant(supply_cred, binding, status="approved", expires_at_ms=expires_at)

    concurrent_n = int(case.get("concurrent_resumes", 1))
    verify_barrier = asyncio.Event()
    verified_arrivals = 0

    class SpyHandler:
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            nonlocal approval_requests
            approval_requests += 1
            if "delegation_chain" in expected:
                assert request.binding.scope is not None
                authority = request.binding.scope.authority_scope
                assert request.binding.scope.partition_id == expected["partition_id"]
                assert list(authority.delegation_chain) == expected["delegation_chain"]
                assert list(authority.scopes) == expected["authority_scopes"]
            return await inner_handler.request_approval(request)

        async def verify_approval(
            self, credential: str, req_binding: ApprovalBinding, now_ms: int
        ) -> ApprovalVerification:
            nonlocal verify_calls, verified_arrivals
            verify_calls += 1
            if mode == "reject_credential":
                return ApprovalVerification(valid=False, status="rejected", reason="Stale or mismatched credential")
            res = await inner_handler.verify_approval(credential, req_binding, now_ms)
            if concurrent_n > 1:
                verified_arrivals += 1
                if verified_arrivals >= concurrent_n:
                    verify_barrier.set()
                await verify_barrier.wait()
            if mode == "expire_before_consume":
                clock.advance(100)
            if mode in {"revoke_after_verify", "revoke_other_partition"}:
                assert res.valid
                inner_handler.bump_revocation_epoch("default" if mode == "revoke_after_verify" else "other")
            return res

        async def consume_approval(
            self, credential: str, req_binding: ApprovalBinding, now_ms: int
        ) -> ApprovalConsumeResult:
            nonlocal consume_calls
            consume_calls += 1
            if mode == "consume_timeout":
                raise TimeoutError("approval store timed out")
            return await inner_handler.consume_approval(credential, req_binding, now_ms)

    store = ScopedApprovalStore() if mode == "scoped_store_round_trip" else None
    sink = InMemoryAuditSink(acknowledge=not bool(case.get("audit_intent_fail")))
    policy = ExecutionPolicy(strict=bool(case.get("execution_policy_strict", True)))
    authorizer = (
        CallbackAuthorizer(lambda _request: AccessDecision("allow", approval_metadata=case["approval_metadata"]))
        if "approval_metadata" in case else AllowAllAuthorizer()
    )
    exe = Executor(
        reg,
        authorizer=authorizer,
        audit_sink=sink,
        audit_failure_policy="fail_closed",
        approval_handler=store if store is not None else None if mode == "none" else SpyHandler(),
        policy=policy,
        clock=clock,
        entry_scope=compile_entry_scope(EntrySpec(
            mode="local", entry_id="default", sink_present=True, has_provider=True,
            partition_revocation_epochs={"default": revocation_epoch},
        )) if mode == "rebind_partition_epoch" else None,
    )

    if store is not None:
        first = await exe.invoke(module_id, base_inputs)
        assert first.status == expected["first_status"]
        assert first.approval is not None and first.approval.approval_correlation_id is not None
        credential = store.last_issued_credential
        assert credential and credential not in str(first.to_conformance_projection())
        assert store.record_human_decision(first.approval.approval_correlation_id, "approved")
        resume_inputs = {**base_inputs, "_approval_token": credential}
        assert (await exe.invoke(module_id, resume_inputs)).status == expected["resume_status"]
        replay = await exe.invoke(module_id, resume_inputs)
        assert replay.error is not None and replay.error.code == expected["replay_error"]
        assert starts == expected["module_starts"]
        return

    call_inputs = dict(base_inputs)
    if supply_cred:
        call_inputs["_approval_token"] = supply_cred

    if case.get("concurrent_resumes", 1) > 1:
        async def _attempt() -> str | None:
            try:
                await exe.call_async(module_id, dict(call_inputs), Context.create(clock=clock))
                return None
            except ModuleError as exc:
                return exc.code

        results = await asyncio.gather(*(_attempt() for _ in range(int(case["concurrent_resumes"]))))
        successful = sum(1 for r in results if r is None)
        denied = sum(1 for r in results if r == "APPROVAL_DENIED")
        assert starts == expected["module_starts"]
        assert successful == expected["successful_dispatches"]
        assert denied == expected["denied_resumes"]
        assert consume_calls == expected["consume_attempts"]
        return

    identity = None
    if chain := case.get("identity_chain"):
        identity = Identity(chain[0], scopes=("orders:read", "orders:write"))
        for actor in chain[1:]:
            identity = identity.delegate(
                Identity(actor, attrs=case["identity_attrs"]),
                ("orders:read",),
            )
    outcome = await exe.invoke(module_id, call_inputs, Context.create(identity, clock=clock))
    assert (outcome.error.code if outcome.error else None) == expected["error_code"]
    assert starts == expected["module_starts"]
    if "approval_requests" in expected:
        assert approval_requests == expected["approval_requests"]
    if "verify_calls" in expected:
        assert verify_calls == expected["verify_calls"]
    if "consume_calls" in expected:
        assert consume_calls == expected["consume_calls"]
    if "credential_leaked" in expected:
        assert credential_leaked is expected["credential_leaked"]
    if "grant_consumed" in expected and supply_cred:
        assert inner_handler.is_consumed(supply_cred) is expected["grant_consumed"]
    if "execution_state" in expected:
        assert outcome.execution_state == expected["execution_state"]
        records = [r for r in sink.records if r.phase == "outcome" and r.attempt_id == outcome.attempt_id]
        assert [r.execution_state for r in records] == [expected["execution_state"]]
    if "executed" in expected:
        assert outcome.executed is expected["executed"]
    if "active_leases_after" in expected:
        assert reg.active_leases(handle) == expected["active_leases_after"]


@pytest.mark.asyncio
@pytest.mark.parametrize("case", load_fixture(AUDIT_FIXTURE)["test_cases"], ids=case_ids(AUDIT_FIXTURE))
async def test_audit_side_effect_semantics(case: dict[str, Any]) -> None:
    expected = case["expected"]
    contract = load_fixture(AUDIT_FIXTURE)["driver_contract"]
    module_id = contract["module_id"]

    starts = 0
    order_log: list[str] = []
    recorded: list[AuditRecord] = []

    class Mod:
        description = "Audit effects module"
        input_schema = contract["input_schema"]
        output_schema = {"type": "object"}
        annotations = ModuleAnnotations()

        def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            nonlocal starts
            del inputs, context
            starts += 1
            if case["module_behavior"] == "retryable_error":
                raise ModuleError(code="MODULE_EXECUTE_ERROR", message="transient", retryable=True)
            return {"status": "done"}

    class SpySink:
        async def record(self, entry: AuditRecord) -> AuditAck:
            recorded.append(entry)
            if entry.phase == "outcome":
                order_log.append("audit_outcome")
                return AuditAck(acknowledged=bool(case.get("outcome_ack", True)), record_id=entry.audit_id)
            return AuditAck(acknowledged=bool(case.get("intent_ack", True)), record_id=entry.audit_id)

    class SpyObserver:
        def observe(self, redacted_outcome: dict[str, Any]) -> None:
            if redacted_outcome.get("error_code") is not None or redacted_outcome.get("module_outcome") != "ok":
                order_log.append("on_error")
            else:
                order_log.append("after")

    reg = Registry()
    reg.register(module_id, Mod(), metadata={"version": contract["module_version"]})

    handler = InMemoryApprovalHandler(default_decision="approved")
    call_inputs: dict[str, Any] = {"target": "prod", "api_key": "super-secret-value"}
    if case.get("with_approval_correlation"):
        handle = reg.current_generation_handle(module_id)
        binding = ApprovalBinding(
            registry_namespace=reg.registry_namespace,
            resolved_module_id=module_id,
            module_version=contract["module_version"],
            version_slot=handle.version_slot,
            registration_generation=handle.generation,
            caller_id=None,
            identity_projection=None,
            canonical_args_digest=_argument_digest(call_inputs),
            scope=_approval_scope(False),
        )
        handler.issue_grant("secret-resume-cred", binding, status="approved", correlation_id="corr-public-123")
        call_inputs["_approval_token"] = "secret-resume-cred"

    sink_present = case.get("sink_present", True)
    exe = Executor(
        reg,
        outcome_observers=[SpyObserver()],
        authorizer=AllowAllAuthorizer(),
        audit_sink=SpySink() if sink_present else None,
        audit_failure_policy=case["audit_policy"],
        approval_handler=handler,
    )

    result: dict[str, Any] | None = None
    caught: ModuleError | None = None
    try:
        result = await exe.call_async(module_id, call_inputs, Context.create(idempotency_key="idem-1"))
    except ModuleError as exc:
        caught = exc

    diag = exe._governed_config.last_diagnostic
    if "error_code" in expected:
        assert (caught.code if caught else None) == expected["error_code"]
    if "module_starts" in expected:
        assert starts == expected["module_starts"]
    if "execution_state" in expected:
        actual_state = caught.details.get("execution_state") if caught else (diag.execution_state if diag else None)
        assert actual_state == expected["execution_state"]
    if "executed" in expected:
        actual_exec = caught.details.get("executed") if caught else (diag.executed if diag else None)
        assert actual_exec is expected["executed"]
    if "audit_status" in expected:
        actual_status = caught.details.get("audit_status") if caught else (diag.audit_status if diag else None)
        assert actual_status == expected["audit_status"]
    if "module_outcome" in expected:
        actual_outcome = caught.details.get("module_outcome") if caught else (diag.module_outcome if diag else None)
        assert actual_outcome == expected["module_outcome"]
    if "retryable" in expected:
        assert caught is not None
        assert caught.retryable is expected["retryable"]
    if "audit_settled_before_on_error" in expected:
        assert order_log.index("audit_outcome") < order_log.index("on_error")
        assert expected["audit_settled_before_on_error"] is True
    if "observer_order" in expected:
        assert order_log == expected["observer_order"]
    if "result" in expected:
        assert caught is None
        assert result == expected["result"]
    if "secret_in_audit" in expected:
        serialized = str(recorded)
        assert ("secret-resume-cred" in serialized) is expected["secret_in_audit"]
    if "sensitive_redacted" in expected:
        outcome_rec = [r for r in recorded if r.phase == "outcome"][-1]
        assert outcome_rec.redacted_inputs is not None
        assert (outcome_rec.redacted_inputs.get("api_key") != "super-secret-value") is expected["sensitive_redacted"]
    if "has_correlation_id" in expected:
        outcome_rec = [r for r in recorded if r.phase == "outcome"][-1]
        assert (outcome_rec.approval_correlation_id == "corr-public-123") is expected["has_correlation_id"]


@pytest.mark.asyncio
@pytest.mark.parametrize("case", load_fixture(REGISTRY_FIXTURE)["test_cases"], ids=case_ids(REGISTRY_FIXTURE))
async def test_registry_generation_replace(case: dict[str, Any]) -> None:
    expected = case["expected"]
    module_id = load_fixture(REGISTRY_FIXTURE)["driver_contract"]["module_id"]

    class DummyMod:
        description = "Gen module"
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}
        annotations = ModuleAnnotations()

        def __init__(self, tag: str = "v1") -> None:
            self.tag = tag

        def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            del inputs, context
            return {"tag": self.tag}

    reg = Registry()
    action = case["action"]

    if action == "reregister_disabled":
        reg.register(module_id, DummyMod(), version=case["version"])
        reg.disable(module_id)
        assert reg.unregister(module_id)
        reg.register(module_id, DummyMod(), version=case["version"])
        handle = reg.current_generation_handle(module_id)
        assert reg.is_enabled(module_id) is expected["enabled"]
        try:
            with reg.acquire_generation_lease(handle):
                admitted = True
        except ModuleError:
            admitted = False
        assert admitted is expected["admitted"]

    elif action == "drain_with_additional_lease":
        reg.register(module_id, DummyMod(), version=case["version"])
        handle = reg.current_generation_handle(module_id)
        with reg.acquire_generation_lease(handle):
            drain = asyncio.create_task(reg.wait_for_drain(handle))
            await asyncio.sleep(0)
            with reg.acquire_generation_lease(handle):
                assert not drain.done()
        assert await asyncio.wait_for(drain, timeout=1) is expected["drained"]

    elif action == "same_version_replace":
        reg.register(module_id, DummyMod("a"), metadata={"version": case["version"]})
        res = reg.begin_reload(module_id)
        new_handle = reg.commit_replace(res, DummyMod("b"))
        assert new_handle.generation == expected["new_generation"]
        assert new_handle.version_slot == expected["active_version"]

    elif action == "concurrent_begin_reload":
        reg.register(module_id, DummyMod("a"), metadata={"version": case["version"]})
        reg.begin_reload(module_id)
        err_code: str | None = None
        try:
            reg.begin_reload(module_id)
        except ModuleError as exc:
            err_code = exc.code
        assert err_code == expected["error_code"]

    elif action == "multi_slot_replace":
        reg.register(module_id, DummyMod("a"), version=case["slot_a"])
        reg.register(module_id, DummyMod("b"), version=case["slot_b"])
        h_b = reg.current_generation_handle(module_id, version_slot=case["slot_b"])
        with reg.acquire_generation_lease(h_b):
            res_a = reg.begin_reload(module_id, version_slot=case["slot_a"])
            h_a2 = reg.commit_replace(res_a, DummyMod("a2"))
            assert h_a2.generation == expected["slot_a_generation"]
            assert reg.current_generation_handle(module_id, version_slot=case["slot_b"]).generation == expected["slot_b_generation"]
            assert reg.active_leases(h_b) == expected["slot_b_leases"]

    elif action == "disable_then_enable":
        reg.register(module_id, DummyMod("a"), metadata={"version": case["version"]})
        h1 = reg.current_generation_handle(module_id)
        handler = InMemoryApprovalHandler()
        binding = ApprovalBinding(
            registry_namespace=reg.registry_namespace,
            resolved_module_id=module_id,
            module_version=case["version"],
            version_slot=h1.version_slot,
            registration_generation=h1.generation,
            caller_id=None,
            identity_projection=None,
            canonical_args_digest=_argument_digest({}),
        )
        handler.issue_grant("gen1-token", binding, status="approved")
        h2 = reg.disable(module_id)
        h3 = reg.enable(module_id)
        assert h2.generation == expected["disabled_generation"]
        assert h3.generation == expected["reenabled_generation"]
        exe = Executor(
            reg,
                authorizer=AllowAllAuthorizer(),
            audit_sink=InMemoryAuditSink(),
            approval_handler=handler,
        )
        stale_err: str | None = None
        try:
            await exe.call_async(module_id, {"_approval_token": "gen1-token"}, Context.create())
        except ModuleError as exc:
            stale_err = exc.code
        assert stale_err == expected["stale_grant_error"]

    elif action == "replace_while_disabled":
        reg.register(module_id, DummyMod("a"), metadata={"version": case["version"]})
        reg.disable(module_id)
        res = reg.begin_reload(module_id)
        h_new = reg.commit_replace(res, DummyMod("b"))
        assert reg.is_enabled(module_id) is expected["enabled_after_replace"]
        assert h_new.generation == expected["new_generation"]

    elif action == "in_flight_replace":
        reg.register(module_id, DummyMod("a"), metadata={"version": case["version"]})
        h1 = reg.current_generation_handle(module_id)
        with reg.acquire_generation_lease(h1):
            res = reg.begin_reload(module_id)
            h2 = reg.commit_replace(res, DummyMod("b"))
            assert reg.active_leases(h1) == expected["old_gen_leases_during_call"]
            assert h2.generation == expected["new_call_generation"]
        assert reg.active_leases(h1) == expected["old_gen_leases_after_release"]

    elif action == "abort_reload":
        reg.register(module_id, DummyMod("a"), metadata={"version": case["version"]})
        res = reg.begin_reload(module_id)
        reg.close_admissions(res)
        assert reg.admissions_open(res.handle) is False
        reg.abort_reload(res)
        assert reg.admissions_open(res.handle) is expected["admissions_open_after_abort"]
        assert reg.current_generation_handle(module_id).generation == expected["generation_after_abort"]
        successor = reg.begin_reload(module_id)
        try:
            stale_error = None
            try:
                reg.close_admissions(res)
            except ModuleError as exc:
                stale_error = exc.code
            assert stale_error == expected["expired_reservation_error"]
            assert reg.admissions_open(successor.handle) is expected["admissions_open_after_expired_reservation"]
        finally:
            reg.abort_reload(successor)


@pytest.mark.asyncio
@pytest.mark.parametrize("case", load_fixture(CANCEL_CLOCK_FIXTURE)["test_cases"], ids=case_ids(CANCEL_CLOCK_FIXTURE))
async def test_cancel_reason_and_clock(case: dict[str, Any]) -> None:
    expected = case["expected"]
    action = case["action"]

    if action == "escalate_sequence":
        tok = CancelToken()
        observed: list[str | None] = []
        for reason in case["reasons"]:
            tok.cancel(reason)
            observed.append(tok.reason)
        assert observed == expected["reasons_after_steps"]

    elif action == "parent_first_transition_over_cancelled_child":
        parent = CancelToken()
        child = parent.child()
        child.cancel(case["child_initial_reason"])
        parent.cancel(case["parent_reason"])
        assert parent.reason == expected["parent_reason"]
        assert child.reason == expected["child_reason"]

    elif action == "derive_child_after_parent_cancel":
        parent = CancelToken()
        parent.cancel(case["parent_reason"])
        child = parent.child()
        assert child.is_cancelled is expected["child_cancelled"]
        assert child.reason == expected["child_reason"]

    elif action == "ancestor_reset_preserves_descendant":
        parent = CancelToken()
        child = parent.child()
        grandchild = child.child()
        for reason in case["reasons"]:
            parent.cancel(reason)
        parent.reset()
        assert parent.is_cancelled is expected["parent_cancelled"]
        assert child.reason == expected["existing_child_reason"]
        assert grandchild.reason == expected["existing_grandchild_reason"]
        assert parent.child().is_cancelled is expected["new_child_cancelled"]

    elif action == "cancel_child_only":
        parent = CancelToken()
        child = parent.child()
        child.cancel(case["child_reason"])
        assert parent.is_cancelled is expected["parent_cancelled"]
        assert parent.reason == expected["parent_reason"]

    elif action == "deadline_race_errors":
        assert deadline_race_error_code("emergency_stop") == expected["emergency_stop_error"]
        assert deadline_race_error_code("host_shutdown") == expected["host_shutdown_error"]
        assert deadline_race_error_code("budget_exceeded") == expected["budget_exceeded_error"]
        assert deadline_race_error_code("timeout") == expected["timeout_error"]

    elif action == "fake_clock_sleep_until":
        clk = FakeClock(initial_monotonic_ms=case["start_ms"])
        woke_at: list[int] = []

        async def _waiter() -> None:
            await clk.sleep_until_ms(case["deadline_ms"])
            woke_at.append(clk.monotonic_ms())

        task = asyncio.create_task(_waiter())
        await asyncio.sleep(0)
        clk.advance(case["deadline_ms"] - case["start_ms"])
        await task
        assert woke_at[0] == expected["woke_at_ms"]
        assert clk.wall_utc_ms() == expected["wall_utc_ms"]


@pytest.mark.parametrize(
    "case",
    [case for case in load_fixture(PERCEPTION_FIXTURE)["test_cases"] if case["action"] != "error_history_replay"],
    ids=lambda case: case["id"],
)
def test_perception_pure_memory(case: dict[str, Any]) -> None:
    expected = case["expected"]
    action = case["action"]

    if action == "error_history_evict":
        hist = ErrorHistory(max_entries=case["max_entries"])
        for idx, code in enumerate(case["events"]):
            hist.record(code, "demo.mod", f"msg-{code}", now_ms=100 + idx)
        retained_codes = [e.error_code for e in hist.entries()]
        assert len(hist) == expected["count"]
        assert ("E1" not in retained_codes) is expected["evicted_oldest"]

    elif action == "error_history_dedup":
        hist = ErrorHistory(max_entries=10)
        for msg in case["messages"]:
            hist.record(case["error_code"], case["module_id"], msg)
        assert len(hist) == expected["unique_entries"]
        assert hist.top(1)[0].count == expected["top_count"]
        assert hist.top(1)[0].fingerprint == expected["fingerprint"]

    elif action == "observe_outcomes":
        collector = UsageCollector()
        history = ErrorHistory()
        usage_observer = UsageObserver(collector)
        history_observer = ErrorHistoryObserver(history)
        for outcome in case["outcomes"]:
            record = {"module_id": "demo.mod", "module_outcome": outcome}
            usage_observer.observe(record)
            history_observer.observe(record)
        assert collector.summary("demo.mod").error_count == expected["non_ok_count"]
        assert [entry.error_code for entry in history.entries()] == [expected["history_error_code"]]

    elif action == "usage_fake_clock":
        clock = FakeClock(initial_monotonic_ms=100)
        collector = UsageCollector(window_ms=case["window_ms"], clock=clock)
        collector.record_call("demo.mod")
        assert collector.summary("demo.mod").total_calls == expected["calls_before_advance"]
        clock.advance(case["advance_ms"])
        assert collector.summary("demo.mod").total_calls == expected["calls_after_advance"]

    elif action == "alert_callback_isolation":
        emitted: list[str] = []

        def observe(event: AlertEvent) -> None:
            emitted.append(event.metric)
            if event.metric == "error_rate":
                raise RuntimeError("probe callback failed")

        observer = ThresholdAlertObserver(
            on_alert=observe,
            error_rate_threshold=case["error_rate_threshold"],
            latency_threshold_ms=case["latency_threshold_ms"],
            min_calls=1,
        )
        observer.record_outcome("demo.mod", is_error=True, duration_ms=case["duration_ms"])
        assert ("error_rate" in emitted) is expected["error_rate_delivered"]
        assert ("avg_latency_ms" in emitted) is expected["latency_delivered"]

    elif action == "usage_stats":
        collector = UsageCollector()
        for out in case["outcomes"]:
            collector.record_call("demo.mod", is_error=(out == "error"), duration_ms=10.0)
        summary = collector.summary("demo.mod")
        assert summary.total_calls == expected["total_calls"]
        assert summary.error_count == expected["error_count"]
        assert (summary.error_rate >= 0.3) is expected["error_rate_ge_0_3"]

    elif action == "alert_breach":
        alerts: list[AlertEvent] = []
        mw = ThresholdAlertObserver(
            on_alert=alerts.append,
            error_rate_threshold=case["error_rate_threshold"],
            min_calls=case["min_calls"],
        )
        for out in case["outcomes"]:
            mw.record_outcome("demo.mod", is_error=(out == "error"))
        assert len(alerts) == expected["alerts_fired"]
        assert alerts[0].metric == expected["alert_metric"]

    elif action == "alert_hysteresis":
        alerts = []
        mw = ThresholdAlertObserver(
            on_alert=alerts.append,
            error_rate_threshold=case["error_rate_threshold"],
            clear_threshold=case["clear_threshold"],
            min_calls=case["min_calls"],
        )
        for out in case["outcomes"]:
            mw.record_outcome("demo.mod", is_error=(out == "error"))
        assert len(alerts) == expected["alerts_fired"]

    elif action == "alert_recover_and_refire":
        alerts = []
        collector = UsageCollector(max_samples=4)
        mw = ThresholdAlertObserver(
            on_alert=alerts.append,
            collector=collector,
            error_rate_threshold=case["error_rate_threshold"],
            clear_threshold=case["clear_threshold"],
            min_calls=case["min_calls"],
        )
        # Breach 1
        collector.record_call("demo.mod", is_error=True)
        mw.evaluate("demo.mod")
        collector.record_call("demo.mod", is_error=True)
        mw.evaluate("demo.mod")
        # Recover below clear_threshold (4 successes flush bounded window of 4 -> error_rate 0.0)
        for _ in range(4):
            collector.record_call("demo.mod", is_error=False)
            mw.evaluate("demo.mod")
        # Breach 2
        for _ in range(3):
            collector.record_call("demo.mod", is_error=True)
            mw.evaluate("demo.mod")
        assert len(alerts) == expected["alerts_fired"]


@pytest.mark.asyncio
async def test_governed_public_paths_preflight_discovery_stream_and_hardening() -> None:
    """Exercise public preflight/preview, discovery, stream, Step 6 allow_conditional rejection,
    Step 10 output validation, fail-open ValueError wrapping, unregister generation bump, and FakeClock drain."""
    preview_called = False
    stream_started = False

    class StreamMod:
        description = "Governed public path module"
        input_schema = {"type": "object", "properties": {"n": {"type": "integer"}}, "required": ["n"]}
        output_schema = {"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"]}
        annotations = ModuleAnnotations(streaming=True)

        def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
            del context
            if inputs["n"] == -1:
                raise ValueError("plain exception")
            if inputs["n"] == -2:
                return {"wrong": 123}
            return {"ok": True}

        def preview(self, inputs: dict[str, Any], context: Context[Any]) -> Any:
            nonlocal preview_called
            del inputs, context
            preview_called = True
            return None

        async def stream(self, inputs: dict[str, Any], context: Context[Any]) -> Any:
            nonlocal stream_started
            del context
            stream_started = True
            yield {"chunk": inputs["n"], "ok": True}

    reg = Registry()
    reg.register("demo.public", StreamMod(), version="1.0.0")

    # 1. Preflight + preview blocked on Phase 1 deny
    deny_sink = InMemoryAuditSink()
    exe_deny = Executor(
        reg,
        authorizer=CallbackAuthorizer(
            lambda _r: AccessDecision(verdict="deny"),
            visibility_fn=lambda _m, _d, _c: VisibilityDecision(visible=False, access_hint="denied"),
        ),
        audit_sink=deny_sink,
    )
    pf = await exe_deny.validate_async("demo.public", {"n": 1}, Context.create())
    assert pf.valid is False
    assert preview_called is False
    assert exe_deny.list_callable(Context.create()).items == ()
    assert exe_deny.get_callable_descriptor("demo.public", Context.create()) is None
    assert deny_sink.records == []

    # 2. Stream blocked by governed Authorizer
    with pytest.raises(ModuleError) as s_err:
        async for _ in exe_deny.stream("demo.public", {"n": 1}, Context.create()):
            pass
    assert s_err.value.code == "ACL_DENIED"
    assert stream_started is False
    # Actual invocations still audit pre-admission denial without unvalidated inputs.
    assert any(r.phase == "outcome" and r.auth_phase == "pre_execute" and r.redacted_inputs is None for r in deny_sink.records)

    # 3. Phase 2 allow_conditional rejected with POLICY_EVALUATION_ERROR
    exe_bad_p2 = Executor(
        reg,
        authorizer=CallbackAuthorizer(lambda _r: AccessDecision(verdict="allow_conditional")),
        audit_sink=InMemoryAuditSink(),
    )
    with pytest.raises(ModuleError) as p2_err:
        await exe_bad_p2.call_async("demo.public", {"n": 1}, Context.create())
    assert p2_err.value.code == "POLICY_EVALUATION_ERROR"

    # 4. Step 10 output schema validation preserves executed state
    out_sink = InMemoryAuditSink()
    exe_ok = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=out_sink,
    )
    with pytest.raises(ModuleError) as out_err:
        await exe_ok.call_async("demo.public", {"n": -2}, Context.create())
    assert out_err.value.code == "SCHEMA_VALIDATION_ERROR"
    assert out_sink.records[-1].execution_state == "executed"

    # 5. Fail-open wrapping plain ValueError does not raise TypeError
    exe_fo = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(acknowledge=False),
        audit_failure_policy="fail_open",
    )
    with pytest.raises(ModuleError) as fo_err:
        await exe_fo.call_async("demo.public", {"n": -1}, Context.create())
    assert fo_err.value.code == "MODULE_EXECUTE_ERROR"
    assert fo_err.value.retryable is False
    assert fo_err.value.details["audit_status"] == "dropped_fail_open"

    # 6. Governed stream succeeds and populates StreamCompletion execution & audit fields
    stream_sink = InMemoryAuditSink()
    exe_stream = Executor(
        reg,
        authorizer=AllowAllAuthorizer(),
        audit_sink=stream_sink,
    )
    tracked = exe_stream.stream_with_completion("demo.public", {"n": 7}, Context.create())
    chunks = [c async for c in tracked.chunks]
    comp = await tracked.completion()
    assert chunks == [{"chunk": 7, "ok": True}]
    assert comp.execution_state == "executed"
    assert comp.executed is True
    assert comp.audit_status == "recorded"
    assert comp.attempt_id is not None
    assert any(r.phase == "outcome" and r.outcome == "ok" for r in stream_sink.records)

    # Diagnostic captures on the same trace and shared data belong to separate invocations.
    base_context = Context.create(idempotency_key="shared")
    failed_call = base_context.with_audit_diagnostic_capture()
    successful_call = base_context.with_audit_diagnostic_capture()
    results = await asyncio.gather(
        exe_fo.call_async("demo.public", {"n": -1}, failed_call),
        exe_fo.call_async("demo.public", {"n": 1}, successful_call),
        return_exceptions=True,
    )
    assert isinstance(results[0], ModuleError)
    assert results[1] == {"ok": True}
    failed_diagnostic, successful_diagnostic = failed_call.audit_diagnostic, successful_call.audit_diagnostic
    assert failed_diagnostic is not None and successful_diagnostic is not None
    assert failed_diagnostic.attempt_id != successful_diagnostic.attempt_id
    assert failed_diagnostic.trace_id == successful_diagnostic.trace_id == base_context.trace_id
    assert failed_diagnostic.module_outcome == "error"
    assert successful_diagnostic.module_outcome == "ok"
    assert await exe_fo.call_async("demo.public", {"n": 1}, failed_call) == {"ok": True}
    assert failed_call.audit_diagnostic == failed_diagnostic
    assert base_context.audit_diagnostic is None

    # 7. Public list_callable(), governance_state().assembly_mode, CallBudget, and expired deadline
    page = exe_stream.list_callable(Context.create())
    assert [item.module_id for item in page.items] == ["demo.public"]
    assert exe_stream.governance_state().governed_assembly is True

    from apcore.call_budget import CallBudget

    budget = CallBudget(max_calls=1)
    ctx_budget = Context.create().with_budget(budget)
    assert await exe_stream.call_async("demo.public", {"n": 1}, ctx_budget) == {"ok": True}
    with pytest.raises(ModuleError) as b_err:
        await exe_stream.call_async("demo.public", {"n": 2}, ctx_budget)
    assert b_err.value.code == "CALL_BUDGET_EXCEEDED"

    # Already-expired deadline blocks before dispatch
    clk_exp = FakeClock(initial_monotonic_ms=5000, wall_utc_ms=5000)
    ctx_exp = Context.create(global_deadline=1.0, clock=clk_exp)
    with pytest.raises(ModuleError) as exp_err:
        await exe_stream.call_async("demo.public", {"n": 1}, ctx_exp)
    assert exp_err.value.code == "MODULE_TIMEOUT"

    # 7. Unregister + re-register advances generation monotonically
    h_before = reg.current_generation_handle("demo.public")
    reg.unregister("demo.public")
    reg.register("demo.public", StreamMod(), version="1.0.0")
    h_after = reg.current_generation_handle("demo.public")
    assert h_after.generation > h_before.generation

    # 8. Child context clears idempotency_key by default
    parent_ctx = Context.create(idempotency_key="parent-key")
    child_ctx = parent_ctx.child("demo.public")
    assert child_ctx.idempotency_key is None

    # 9. FakeClock drain respects injected clock (no wall-timer poll needed)
    clk = FakeClock(initial_monotonic_ms=100)
    with reg.acquire_generation_lease(h_after):
        drain_task = asyncio.create_task(reg.wait_for_drain(h_after, timeout_ms=50, clock=clk))
        await asyncio.sleep(0)
        clk.advance(50)
        assert await drain_task is False



@pytest.mark.asyncio
@pytest.mark.parametrize(
    ("settings", "chain", "code"),
    [
        (ExecutorSettings(max_call_depth=1), ["probe.parent"], "CALL_DEPTH_EXCEEDED"),
        (ExecutorSettings(max_module_repeat=1), ["probe.target"], "CALL_FREQUENCY_EXCEEDED"),
    ],
)
async def test_governed_call_chain_limits_apply_to_call_stream_and_preflight(
    settings: ExecutorSettings, chain: list[str], code: str,
) -> None:
    registry = Registry()

    class Probe:
        description = "A call-chain rejection must never dispatch this module"
        input_schema = output_schema = {"type": "object"}

        def execute(self, inputs, context):
            pytest.fail("rejected call dispatched the module")

    registry.register("probe.target", Probe())
    with Executor(
        registry, settings=settings,
        authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink(),
    ) as executor:
        context = Context.create()
        context.call_chain = chain
        result = await executor.validate_async("probe.target", {}, context)
        assert not result.valid
        assert any(error["code"] == code for error in result.errors)
        with pytest.raises(ModuleError) as call_error:
            await executor.call_async("probe.target", {}, context)
        assert call_error.value.code == code
        with pytest.raises(ModuleError) as stream_error:
            async for _ in executor.stream("probe.target", {}, context):
                pytest.fail("rejected call emitted a chunk")
        assert stream_error.value.code == code
