"""Exercise the public discovery APIs against the shared cases."""

from dataclasses import asdict
from typing import Any

import pytest

from apcore import Context, Executor, Identity, ModuleAnnotations, Registry
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AuthorizationRequest, VisibilityDecision
from approval_provider_fixture import RequestOnlyApproval
from acl_provider_fixture import MemoryAclProvider, ProviderRule
from conformance.canonical_fixtures import case_ids, load_fixture

FIXTURE = "capability_discovery.json"
INPUT_SCHEMA = {"type": "object", "properties": {"message": {"type": "string"}}}
OUTPUT_SCHEMA = {"type": "object", "properties": {"ok": {"type": "boolean"}}}


class Operation:
    input_schema = INPUT_SCHEMA
    output_schema = OUTPUT_SCHEMA
    version = "1.0.0"

    def __init__(self, row: dict[str, Any]) -> None:
        self.description = row["description"]
        self.tags = row.get("tags", [])
        self.annotations = ModuleAnnotations(
            discoverable=row.get("discoverable", True),
            readonly=row.get("readonly", False),
            requires_approval=row.get("requires_approval", False),
        )

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        pytest.fail("Discovery must not execute the module")


@pytest.mark.parametrize("case", load_fixture(FIXTURE)["test_cases"], ids=case_ids(FIXTURE))
def test_capability_discovery(case: dict[str, Any]) -> None:
    case_input, expected = case["input"], case["expected"]

    class DiscoveryProvider(MemoryAclProvider):
        async def authorize(self, request: AuthorizationRequest):
            pytest.fail("Discovery must not evaluate invocation access")

        def check_visibility(self, module_id, descriptor, context):
            decision = super().check_visibility(module_id, descriptor, context)
            if case_input.get("policy_evaluator") and decision.access_hint == "allowed":
                return VisibilityDecision(True, "conditional")
            return decision

    async def request_approval(request):
        pytest.fail("Discovery must not request approval")

    acl = DiscoveryProvider(rules=[ProviderRule(**rule) for rule in case_input["rules"]])
    registry = Registry()
    for row in load_fixture(FIXTURE)["driver_contract"]["modules"]:
        registry.register(row["module_id"], Operation(row))
    audit = InMemoryAuditSink()
    with Executor(
        registry,
        authorizer=acl,
        audit_sink=audit,
        governed_approval_handler=RequestOnlyApproval(request_approval),
    ) as executor:
        context = Context.create(identity=Identity("fixture-user", roles=tuple(case_input.get("roles", []))))
        if caller_id := case_input.get("caller_id"):
            context = context.child(caller_id)
        page = executor.list_callable(context, **case_input.get("options", {}))
        definitions = executor.get_callable_definitions(
            ["demo.hidden", "demo.echo", "demo.review", "demo.unknown", "demo.echo"], context
        )
    assert [{"module_id": item.module_id, "access_hint": item.access_hint} for item in page.items] == expected["items"]
    for item in page.items:
        assert "input_schema" not in asdict(item)
        assert item.version == "1.0.0"
    assert len(audit.records) == expected["audit_entries"]
    assert [entry.module_id for entry in definitions] == expected.get(
        "definitions", [item["module_id"] for item in expected["items"]]
    )
    for entry in definitions:
        assert entry.input_schema == INPUT_SCHEMA
        assert entry.output_schema == OUTPUT_SCHEMA
