"""Observable Core contracts for scoped and delegated callers."""

import pytest

from apcore import AllowAllAuthorizer, AuthorizationDecision, CallbackAuthorizer, InMemoryAuditSink
from apcore._audit_identity import _audit_payload_extras
from apcore.approval import ApprovalRequest, ApprovalResult, InMemoryGovernedApprovalHandler
from apcore.context import Context, Identity
from apcore.errors import ACLDeniedError, ApprovalDeniedError, ApprovalPendingError, InvalidInputError
from apcore.executor import Executor
from apcore.registry import Registry


class _Module:
    description = "Delegation test"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}

    async def execute(self, inputs, context):
        return {"actor": context.identity.id}


def test_identity_delegation_round_trips_and_preserves_legacy_wire() -> None:
    legacy = Identity("root", "user", ("owner",), {"note": "ordinary"})
    assert "scopes" not in Context.create(legacy).serialize()["identity"]
    assert legacy.authority_key() is None
    assert legacy.owner_key() is None
    scopes = ["write", "read", "read"]
    root = Identity("root", "user", ("owner",), {}, scopes=scopes, issuer="https://issuer.example")
    scopes.clear()
    actor = Identity("agent", "ai", ("worker",))
    delegated = root.delegate(actor, [])
    assert root.scopes == ("read", "write")
    assert delegated.scopes == ()
    assert delegated.root_subject == root
    assert delegated.delegation_depth == 1
    assert Context.deserialize(Context.create(delegated).serialize()).identity == delegated
    assert delegated.owner_key() == root.delegate(actor, ["read"]).owner_key()
    assert delegated.authority_key() != root.delegate(actor, ["read"]).authority_key()


def test_identity_delegation_rejects_malformed_authority() -> None:
    root = Identity("same", scopes=["read"])
    delegated = root
    for _ in range(8):
        delegated = delegated.delegate(Identity("same"), ["read"])
    assert delegated.delegation_depth == 8
    for bad in (
        lambda: delegated.delegate(Identity("same"), []),
        lambda: root.delegate(Identity("same"), ["write"]),
        lambda: root.delegate(Identity("same", scopes=[]), ["read"]),
        lambda: Identity("same").delegate(Identity("same"), []),
        lambda: Identity("same", on_behalf_of=root),
        lambda: Identity("", scopes=["read"]),
        lambda: Identity("same", "", scopes=["read"]),
        lambda: Identity("same", roles=("",), scopes=["read"]),
    ):
        with pytest.raises(InvalidInputError):
            bad()
    encoded = Context.create(root).serialize()
    encoded["identity"]["on_behalf_of"] = encoded["identity"]
    with pytest.raises(InvalidInputError):
        Context.deserialize(encoded)


def test_audit_recursively_redacts_identity_attributes() -> None:
    root = Identity("root", attrs={"profile": {"Authorization": "signed", "name": "root"}}, scopes=["read"])
    caller = root.delegate(Identity("agent", attrs={"outer": [{"session_token": "signed"}]}), ["read"])
    audit = _audit_payload_extras(Context.create(caller))
    assert (audit["actor_id"], audit["subject_id"], audit["delegation_depth"]) == ("agent", "root", 1)
    nested = audit["identity"]
    assert nested["outer"] == [{"session_token": "<redacted>"}]
    assert nested["on_behalf_of"]["profile"] == {"Authorization": "<redacted>", "name": "root"}


@pytest.mark.asyncio
async def test_scoped_identity_requires_governed_execution() -> None:
    registry = Registry()
    registry.register("test.run", _Module())
    identity = Identity("test.actor", scopes=["read"])
    with Executor(registry) as legacy:
        with pytest.raises(ACLDeniedError):
            await legacy.call_async("test.run", {}, Context.create(identity))
        assert not (await legacy.validate_async("test.run", {}, Context.create(identity))).valid
        assert legacy.get_callable_descriptor("test.run", Context.create(identity)) is None
        with pytest.raises(ACLDeniedError):
            async for _ in legacy.stream("test.run", {}, Context.create(identity)):
                pytest.fail("A legacy executor must reject scoped callers")

    with Executor(registry, governed=True, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()) as governed:
        assert await governed.call_async("test.run", {}, Context.create(identity)) == {"actor": "test.actor"}
        assert governed.get_callable_descriptor("test.run", Context.create(identity)) is not None


@pytest.mark.asyncio
async def test_governed_approval_is_bound_to_the_delegated_authority() -> None:
    class Approval(InMemoryGovernedApprovalHandler):
        async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
            assert request.binding is not None and request.context.identity is not None
            assert request.context.identity.attrs["key"] == "private"
            self.issue_grant("authority-grant", request.binding, status="approved")
            return ApprovalResult("pending")

    registry = Registry()
    registry.register("test.run", _Module())
    root = Identity("root", scopes=["read", "write"])
    actor = Identity("actor", attrs={"key": "private"})
    original = root.delegate(actor, ["read", "write"])
    handler = Approval()
    authorizer = CallbackAuthorizer(lambda request: AuthorizationDecision(verdict="require_approval"))
    with Executor(
        registry, governed=True, authorizer=authorizer, audit_sink=InMemoryAuditSink(),
        governed_approval_handler=handler,
    ) as executor:
        with pytest.raises(ApprovalPendingError):
            await executor.call_async("test.run", {}, Context.create(original))
        for other in (root.delegate(actor, ["read"]), Identity("other", scopes=["read", "write"]).delegate(actor, ["read", "write"])):
            with pytest.raises(ApprovalDeniedError):
                await executor.call_async("test.run", {"_approval_token": "authority-grant"}, Context.create(other))
            assert not handler.is_consumed("authority-grant")
        assert await executor.call_async("test.run", {"_approval_token": "authority-grant"}, Context.create(original)) == {"actor": "actor"}
        assert handler.is_consumed("authority-grant")
