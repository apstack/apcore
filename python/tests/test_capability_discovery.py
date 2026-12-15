"""Discovery isolation and lifecycle cases that need the owning Python host."""

from typing import Any

import pytest
from acl_provider_fixture import MemoryAclProvider, ProviderRule

from apcore import (
    AllowAllAuthorizer,
    Context,
    Executor,
    Identity,
    ModuleAnnotations,
    InMemoryAuditSink,
    Registry,
    capabilities,
)
from apcore.errors import ACLDeniedError, InvalidInputError, ModuleDisabledError


class Module:
    input_schema = {"type": "object", "properties": {"key": {"type": "string"}}}
    output_schema = {"type": "object"}
    description = "Test module"

    def __init__(self, *, discoverable: bool = True, version: str = "1.0.0") -> None:
        self.version = version
        self.annotations = ModuleAnnotations(discoverable=discoverable)

    async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        pytest.fail("Discovery must not enter a module")


def test_cursor_is_scoped_rechecked_and_input_validation_is_generic() -> None:
    registry = Registry()
    for module_id in ("demo.a", "demo.b", "demo.c"):
        registry.register(module_id, Module())
    acl = MemoryAclProvider([ProviderRule(["@external"], ["demo.*"], "allow")])
    with Executor(registry, audit_sink=InMemoryAuditSink(), authorizer=acl) as executor:
        identity = Identity("reader", roles=("staff",), attrs={"tenant": {"region": "north"}})
        context = Context.create(identity=identity)
        first = executor.list_callable(context, limit=1)
        assert [item.module_id for item in first.items] == ["demo.a"]
        assert first.next_cursor
        for foreign in (
            Context.create(identity=Identity("other", roles=identity.roles, attrs=identity.attrs)),
            Context.create(identity=Identity("reader", roles=("other",), attrs=identity.attrs)),
            Context.create(identity=Identity("reader", roles=identity.roles, attrs={"tenant": {"region": "south"}})),
            context.child("other.module"),
        ):
            with pytest.raises(InvalidInputError, match="Invalid discovery cursor"):
                executor.list_callable(foreign, limit=1, cursor=first.next_cursor)
        with pytest.raises(InvalidInputError, match="Invalid discovery cursor"):
            executor.list_callable(context, limit=1, prefix="demo.", cursor=first.next_cursor)
        with pytest.raises(InvalidInputError, match="Invalid discovery cursor"):
            executor.list_callable(context, limit=1, cursor=f"{first.next_cursor}unexpected")
        acl.rules.insert(0, ProviderRule(["@external"], ["demo.b"], "deny"))
        second = executor.list_callable(context, limit=1, cursor=first.next_cursor)
        assert [item.module_id for item in second.items] == ["demo.c"]
        assert second.next_cursor is None


@pytest.mark.parametrize(("original", "other"), [(True, 1), (1, 1.0), (-0.0, 0.0)])
def test_cursor_distinguishes_identity_attribute_types(original: Any, other: Any) -> None:
    registry = Registry()
    for module_id in ("demo.a", "demo.b"):
        registry.register(module_id, Module())
    with Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()) as executor:
        context = Context.create(identity=Identity("reader", attrs={"tenant": [original]}))
        first = executor.list_callable(context, limit=1)
        assert first.next_cursor
        altered = Context.create(identity=Identity("reader", attrs={"tenant": [other]}))
        with pytest.raises(InvalidInputError, match="Invalid discovery cursor"):
            executor.list_callable(altered, limit=1, cursor=first.next_cursor)


def test_cursor_expires_at_its_monotonic_deadline(monkeypatch: pytest.MonkeyPatch) -> None:
    registry = Registry()
    for module_id in ("demo.a", "demo.b"):
        registry.register(module_id, Module())
    now = 1_000.0
    monkeypatch.setattr(capabilities, "monotonic", lambda: now)
    with Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()) as executor:
        cursor = executor.list_callable(limit=1).next_cursor
        assert cursor
        now = 1_299.999
        assert [item.module_id for item in executor.list_callable(limit=1, cursor=cursor).items] == ["demo.b"]
        now = 1_300.0
        with pytest.raises(InvalidInputError, match="Invalid discovery cursor"):
            executor.list_callable(limit=1, cursor=cursor)


@pytest.mark.asyncio
async def test_disabled_target_is_hidden_in_discovery_and_rejected_at_admission() -> None:
    registry = Registry()
    registry.register("demo.disabled", Module())
    registry.register("demo.matching", Module())
    registry.disable("demo.disabled")
    acl = MemoryAclProvider([ProviderRule(["worker.reader"], ["demo.*"], "allow")])
    context = Context.create().child("worker.reader")
    with Executor(registry, authorizer=acl, audit_sink=InMemoryAuditSink()) as executor:
        with pytest.raises(ModuleDisabledError):
            await executor.call_async("demo.disabled", {}, context)
        assert executor.get_callable_descriptor("demo.disabled", context) is None
        assert [item.module_id for item in executor.list_callable(context).items] == ["demo.matching"]


@pytest.mark.asyncio
async def test_discovery_and_admission_use_the_same_prospective_caller() -> None:
    registry = Registry()
    registry.register("demo.visible", Module())
    acl = MemoryAclProvider([ProviderRule(["worker.reader"], ["demo.*"], "allow")])
    with Executor(registry, authorizer=acl, audit_sink=InMemoryAuditSink()) as executor:
        rejected = Context.create().child("worker.other")
        with pytest.raises(ACLDeniedError):
            await executor.call_async("demo.visible", {}, rejected)
        assert executor.get_callable_descriptor("demo.visible", rejected) is None
        assert not executor.list_callable(rejected).items
        allowed = Context.create().child("worker.reader")
        assert executor.get_callable_descriptor("demo.visible", allowed) is not None


def test_discovery_honors_dictionary_annotations() -> None:
    registry = Registry()
    for module_id, annotations in [
        ("demo.hidden", {"discoverable": False}),
        ("demo.approval", {"requires_approval": True}),
    ]:
        module = Module()
        module.annotations = annotations
        registry.register(module_id, module)
    with Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()) as executor:
        assert executor.get_callable_descriptor("demo.hidden") is None
        assert [(item.module_id, item.access_hint) for item in executor.list_callable().items] == [
            ("demo.approval", "requires_approval")
        ]


def test_full_definition_uses_live_version_and_detaches_schemas() -> None:
    registry = Registry()
    registry.register("demo.versioned", Module(discoverable=False), version="1.0.0")
    registry.register("demo.versioned", Module(version="2.0.0"), version="2.0.0")
    with Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()) as executor:
        assert executor.get_callable_definition("demo.versioned", version_hint="1.0.0") is None
        definition = executor.get_callable_definition("demo.versioned", version_hint="2.0.0")
        assert definition is not None and definition.version == "2.0.0"
        definition.input_schema["properties"].clear()
        assert executor.get_callable_definitions(["demo.versioned"])[0].input_schema == Module.input_schema
        registry.disable("demo.versioned", version_slot="2.0.0")
        try:
            assert executor.get_callable_definition("demo.versioned") is None
            assert not executor.list_callable().items
        finally:
            registry.enable("demo.versioned", version_slot="2.0.0")


def test_summary_readonly_uses_descriptor_while_approval_uses_both_annotations() -> None:
    registry = Registry()
    module = Module()
    module.annotations = ModuleAnnotations(requires_approval=True)
    registry.register(
        "demo.annotated", module, metadata={"annotations": {"readonly": True, "requires_approval": False}}
    )
    with Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()) as executor:
        (summary,) = executor.list_callable(readonly=True).items
        assert summary.readonly and summary.access_hint == "requires_approval"


def test_search_provider_output_cannot_disclose_hidden_or_denied_ids() -> None:
    registry = Registry()
    for module_id in ("demo.allowed", "demo.denied"):
        registry.register(module_id, Module())
    registry.register("demo.hidden", Module(discoverable=False))

    class SearchProvider:
        def search(self, query: str | None, candidates: tuple[str, ...]) -> list[str]:
            assert query == "semantic match"
            assert candidates == ("demo.allowed",)
            return ["demo.hidden", "demo.denied", "demo.unknown", "demo.allowed", "demo.allowed"]

    acl = MemoryAclProvider([ProviderRule(["@external"], ["demo.allowed"], "allow")])
    with Executor(
        registry, audit_sink=InMemoryAuditSink(), authorizer=acl, capability_search_provider=SearchProvider()
    ) as executor:
        assert [item.module_id for item in executor.list_callable(query="semantic match").items] == ["demo.allowed"]


def test_summary_page_drops_a_replaced_registration_before_emission(monkeypatch: pytest.MonkeyPatch) -> None:
    registry = Registry()
    for module_id in ("demo.a", "demo.b"):
        registry.register(module_id, Module())
    snapshot = registry._discovery_registration

    def replace_prior_registration(module_id: str, version_hint: str | None) -> Any:
        if module_id == "demo.b" and registry.has("demo.a"):
            assert registry.unregister("demo.a")
        return snapshot(module_id, version_hint)

    monkeypatch.setattr(registry, "_discovery_registration", replace_prior_registration)
    with Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()) as executor:
        assert [item.module_id for item in executor.list_callable().items] == ["demo.b"]


def test_definition_discards_schema_when_the_same_version_is_replaced(monkeypatch: pytest.MonkeyPatch) -> None:
    registry = Registry()
    registry.register("demo.versioned", Module(), version="1.0.0")
    describe = registry._describe_registration
    replaced = False

    def replace_registration(*args: Any, **kwargs: Any) -> Any:
        nonlocal replaced
        metadata = describe(*args, **kwargs)
        if not replaced:
            replaced = True
            assert registry.unregister("demo.versioned")
            registry.register("demo.versioned", Module(discoverable=False), version="1.0.0")
        return metadata

    monkeypatch.setattr(registry, "_describe_registration", replace_registration)
    with Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()) as executor:
        assert executor.get_callable_descriptor("demo.versioned", version_hint="1.0.0") is None
        assert replaced
