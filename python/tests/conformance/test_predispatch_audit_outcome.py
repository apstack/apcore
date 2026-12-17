"""Pre-dispatch outcomes projected through the public Executor."""

import pytest

from apcore import CancelToken, Context, Executor, ExecutorSettings, FakeClock, Registry
from apcore.audit import AuditAck, AuditRecord
from apcore.authorizer import AccessDecision, CallbackAuthorizer

from .canonical_fixtures import load_fixture


class Probe:
    description = "Pre-dispatch audit probe"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}

    async def execute(self, inputs, context):
        pytest.fail("Pre-dispatch case reached module dispatch")


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "case", load_fixture("predispatch_audit_outcome.json")["test_cases"], ids=lambda case: case["id"]
)
async def test_predispatch_audit_outcome(case):
    records: list[AuditRecord] = []
    token = CancelToken()
    clock = FakeClock()
    registry = Registry()
    registry.register("demo.predispatch", Probe())

    def authorize(request):
        if case.get("expire_in_authorizer") and request.phase == "pre_execute":
            clock.advance(10)
        if "deny_rule_id" in case:
            return AccessDecision(verdict="deny", rule_id=case["deny_rule_id"])
        return AccessDecision(verdict="allow")

    class Sink:
        async def record(self, entry: AuditRecord) -> AuditAck:
            records.append(entry)
            if entry.phase == "intent" and case.get("disable_on_intent"):
                registry.disable("demo.predispatch")
            if entry.phase == "outcome" and case.get("disable_on_intent"):
                assert entry.approval_status == "not_required"
            if entry.phase == "intent" and "intent_ack" in case:
                token.cancel()
                return AuditAck(acknowledged=case["intent_ack"], record_id=entry.audit_id)
            return AuditAck(acknowledged=True, record_id=entry.audit_id)

    if case.get("cancel_before"):
        token.cancel()
    executor = Executor(
        registry,
        authorizer=CallbackAuthorizer(authorize),
        audit_sink=Sink(),
        audit_disabled=case.get("audit_disabled", False),
        clock=clock,
        settings=ExecutorSettings(global_timeout_ms=10),
    )
    module_id = "" if case.get("invalid_module") else "demo.predispatch"
    result = await executor.invoke(module_id, {}, Context.create(cancel_token=token))
    expected = case["expected"]
    assert result.error is not None and result.error.code == expected["error_code"]
    assert [record.phase for record in records] == expected["phases"]
    if "auth_verdict" in expected:
        assert records[-1].auth_verdict == expected["auth_verdict"]
    if "auth_rule_id" in expected:
        assert records[-1].auth_rule_id == expected["auth_rule_id"]
    assert result.execution_state == expected["execution_state"]
    assert (isinstance(result.audit_id, str) and result.audit_id.startswith("aud-")) == expected["audit_id_present"]
