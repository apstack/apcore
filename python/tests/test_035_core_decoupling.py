"""Tests for 0.35 Core decoupling, ErrorCodeRegistry official-layer seam, Observer,
Registry.replace, APCore.in_memory, validation conflict fold, and InMemoryRefResolver.
"""

from __future__ import annotations

from typing import Any

import pytest

from apcore import (
    AllowAllAuthorizer,
    APCore,
    APCoreOptions,
    Context,
    ErrorCodeCollisionError,
    ErrorCodeRegistry,
    Executor,
    InMemoryAuditSink,
    InMemoryRefResolver,
    InvalidInputError,
    ModuleAnnotations,
    ModuleDisabledError,
    ObservationEvent,
    OfficialLayerAuthority,
    OfficialLayerToken,
    OFFICIAL_LAYER_IDS,
    OFFICIAL_LAYER_RESERVED_CODES,
    Registry,
    SchemaCircularRefError,
    SchemaMaxDepthExceededError,
    SchemaNotFoundError,
)
from apcore.registry.validation import ConflictSeverity, ConflictType, detect_id_conflicts


def test_client_defaults_to_pure_governed_assembly() -> None:
    assert APCore().executor.is_governed
    assert not hasattr(APCore, "discover")
    assert not hasattr(APCore, "discover_async")
    with pytest.raises(TypeError, match="config"):
        APCore(config={"acl": {"root": "./acl"}})


@pytest.mark.asyncio
async def test_constructor_accepts_typed_governance_options() -> None:
    registry = Registry()
    audit = InMemoryAuditSink()
    client = APCore(options=APCoreOptions(registry=registry, authorizer=AllowAllAuthorizer(), audit_sink=audit))
    client.register("test.echo", _EchoMod())
    assert client.registry is registry
    assert await client.call_async("test.echo", {"x": "hello"}) == {"y": "hello"}


class _EchoMod:
    def __init__(self, suffix: str = "") -> None:
        self.suffix = suffix
        self.description = f"Echo{suffix}"
        self.input_schema = {"type": "object", "properties": {"x": {"type": "string"}}, "required": ["x"]}
        self.output_schema = {"type": "object", "properties": {"y": {"type": "string"}}}
        self.annotations = ModuleAnnotations()

    def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
        del context
        return {"y": f"{inputs['x']}{self.suffix}"}


class TestErrorCodeRegistryOfficialLayer:
    def test_public_register_blocks_official_layer_codes_before_layer_init(self) -> None:
        reg = ErrorCodeRegistry()
        for code in ("PACK_SIGNATURE_INVALID", "PACK_ROLLBACK_DETECTED", "CIRCUIT_OPEN", "TASK_STORE_UNAVAILABLE", "SYS_MODULES_DISABLED"):
            with pytest.raises(ErrorCodeCollisionError):
                reg.register("app.mod", {code})

    def test_token_cannot_be_forged_and_is_bound_to_registry_authority(self) -> None:
        reg, auth = ErrorCodeRegistry.with_authority()
        other_reg, other_auth = ErrorCodeRegistry.with_authority()
        with pytest.raises(PermissionError):
            OfficialLayerToken("packs")
        with pytest.raises(PermissionError):
            OfficialLayerAuthority()
        with pytest.raises(ValueError):
            auth.issue("not_an_official_layer")
        # Reservation table is immutable (MappingProxyType)
        with pytest.raises(TypeError):
            OFFICIAL_LAYER_RESERVED_CODES["packs"] = frozenset()  # type: ignore[index]

        # Wrong layer token fails
        wrong_tok = auth.issue("ops")
        with pytest.raises(ErrorCodeCollisionError):
            reg.register_official_layer(wrong_tok, "packs", {"PACK_SIGNATURE_INVALID"})

        # Subclassed token overriding methods cannot spoof authority boundary
        class _SpoofToken(OfficialLayerToken):
            def __init__(self) -> None:
                pass

            def _is_valid_for(self, *_args: Any, **_kwargs: Any) -> bool:
                return True

        with pytest.raises(ErrorCodeCollisionError):
            reg.register_official_layer(_SpoofToken(), "packs", {"PACK_SIGNATURE_INVALID"})

        # Cross-registry token from another host authority fails
        foreign_tok = other_auth.issue("packs")
        with pytest.raises(ErrorCodeCollisionError):
            reg.register_official_layer(foreign_tok, "packs", {"PACK_SIGNATURE_INVALID"})
        assert "PACK_SIGNATURE_INVALID" not in other_reg.all_codes

    def test_official_layer_registration_idempotent_and_rejects_unreserved_or_conflicting_metadata(self) -> None:
        assert OFFICIAL_LAYER_IDS == frozenset({"config", "runtime", "ops", "toolkit", "packs", "mcp", "a2a", "cli"})
        reg, auth = ErrorCodeRegistry.with_authority()
        tok = auth.issue("packs")

        # Unreserved code rejected even with valid token
        with pytest.raises(ErrorCodeCollisionError):
            reg.register_official_layer(tok, "packs", {"PACK_UNLISTED_FUTURE_CODE"})

        # Valid official codes succeed and are idempotent with structurally identical nested metadata
        meta = {"PACK_SIGNATURE_INVALID": {"retryable": False, "user_fixable": False, "nested": {"k": [1, 2]}}}
        reg.register_official_layer(tok, "packs", {"PACK_SIGNATURE_INVALID"}, recovery_metadata=meta)
        # Mutating caller dict does not affect stored metadata
        meta["PACK_SIGNATURE_INVALID"]["nested"]["k"].append(99)  # type: ignore[index]
        reg.register_official_layer(
            tok,
            "packs",
            {"PACK_SIGNATURE_INVALID"},
            recovery_metadata={"PACK_SIGNATURE_INVALID": {"retryable": False, "user_fixable": False, "nested": {"k": [1, 2]}}},
        )
        assert "PACK_SIGNATURE_INVALID" in reg.all_codes
        snap = reg.recovery_metadata("PACK_SIGNATURE_INVALID")
        assert snap == {"retryable": False, "user_fixable": False, "nested": {"k": [1, 2]}}
        snap["nested"]["k"].append(100)  # type: ignore[index]
        assert reg.recovery_metadata("PACK_SIGNATURE_INVALID") == {
            "retryable": False,
            "user_fixable": False,
            "nested": {"k": [1, 2]},
        }

        # Conflicting metadata fails closed
        with pytest.raises(ErrorCodeCollisionError):
            reg.register_official_layer(
                tok,
                "packs",
                {"PACK_SIGNATURE_INVALID"},
                recovery_metadata={"PACK_SIGNATURE_INVALID": {"retryable": True}},
            )

        # Public registration still blocked after official layer loads
        with pytest.raises(ErrorCodeCollisionError):
            reg.register("app.mod", {"PACK_SIGNATURE_INVALID"})
        assert "PACK_SIGNATURE_INVALID" in OFFICIAL_LAYER_RESERVED_CODES["packs"]


class TestObserverAndReplaceAndInMemoryClient:
    def test_apcore_facade_has_no_host_system_module_surface(self) -> None:
        import apcore

        client = APCore.in_memory()
        for name in ("events", "on", "off", "enable", "disable", "sys_modules_errors", "toggle_state", "metrics_collector"):
            assert not hasattr(client, name), name
        for name in ("on", "off", "enable", "disable", "register_sys_modules", "ToggleState", "SysModuleRegistrationError", "SysModulesDisabledError", "ACLRuleError"):
            assert not hasattr(apcore, name), name

    def test_registry_observer_and_atomic_replace(self) -> None:
        reg = Registry()
        events: list[ObservationEvent] = []
        reg.add_observer(events.append)

        reg.register("demo.echo", _EchoMod("-v1"), metadata={"version": "1.0.0"})
        h1 = reg.current_generation_handle("demo.echo")
        h2 = reg.replace("demo.echo", _EchoMod("-v2"))
        assert h2.generation == h1.generation + 1

        # Invalid replacement leaves v2 intact and does not bump generation
        class BadMod:
            input_schema = {"type": "not_a_type"}
            output_schema = {"type": "object"}

            def execute(self, inputs: dict[str, Any], context: Context[Any]) -> dict[str, Any]:
                return {}

        with pytest.raises(Exception):
            reg.replace("demo.echo", BadMod())
        assert reg.current_generation_handle("demo.echo").generation == h2.generation

        reg.disable("demo.echo")
        reg.enable("demo.echo")
        types = [e.event_type for e in events]
        assert "registry.register" in types
        assert "registry.replaced" in types
        assert "registry.disabled" in types
        assert "registry.enabled" in types

    @pytest.mark.asyncio
    async def test_executor_observer_and_in_memory_apcore_client(self) -> None:
        sink = InMemoryAuditSink()
        client = APCore.in_memory(
            APCoreOptions(
                authorizer=AllowAllAuthorizer(),
                audit_sink=sink,
            )
        )
        assert not hasattr(client, "config")

        exec_events: list[ObservationEvent] = []
        client.executor.add_observer(exec_events.append)
        client.register("demo.echo", _EchoMod("!"))

        out = await client.call_async("demo.echo", {"x": "hi"})
        assert out == {"y": "hi!"}
        assert any(e.event_type == "executor.call_completed" and e.module_id == "demo.echo" for e in exec_events)

        previous = client.registry.current_generation_handle("demo.echo")
        disabled = client.registry.disable("demo.echo")
        assert previous is not None and disabled.generation > previous.generation
        with pytest.raises(ModuleDisabledError):
            await client.call_async("demo.echo", {"x": "hi"})
        assert any(e.event_type == "executor.call_failed" and e.module_id == "demo.echo" for e in exec_events)

        enabled = client.registry.enable("demo.echo")
        assert enabled.generation > disabled.generation
        assert await client.call_async("demo.echo", {"x": "ok"}) == {"y": "ok!"}

        # Governed Assembly is always on; the retired `governed` kwarg is rejected.
        with pytest.raises(TypeError):
            APCore.in_memory(APCoreOptions(governed=False))  # type: ignore[call-arg]
        with pytest.raises(TypeError):
            Executor(registry=Registry(), governed=False)  # type: ignore[call-arg]
        with pytest.raises(InvalidInputError, match="audit_failure_policy"):
            Executor(registry=Registry(), audit_failure_policy="invalid")
        default_executor = Executor(registry=Registry())
        assert default_executor.is_governed
        assert not default_executor.remote_governance_ready
        assert APCore.in_memory(APCoreOptions(executor=default_executor)).executor is default_executor
        gov_exec = Executor(registry=Registry(), audit_failure_policy="fail_open")
        with pytest.raises(InvalidInputError):
            APCore.in_memory(APCoreOptions(executor=gov_exec, audit_failure_policy="fail_closed"))

        # Re-entrant __eq__ on callable observer must not deadlock
        class _ReentrantObserver:
            def __init__(self, target_reg: Registry) -> None:
                self._reg = target_reg

            def __call__(self, event: ObservationEvent) -> None:
                pass

            def __eq__(self, other: object) -> bool:
                self._reg.remove_observer(self)
                return False

        r = Registry()
        obs1 = _ReentrantObserver(r)
        obs2 = _ReentrantObserver(r)
        r.add_observer(obs1)
        r.add_observer(obs2)
        assert r.remove_observer(obs1) is True
        assert r.remove_observer(obs2) is True


class TestValidationConflictFoldAndInMemoryRefResolver:
    def test_detect_id_conflicts_lives_in_validation(self) -> None:
        dup = detect_id_conflicts("a.b", {"a.b"}, frozenset({"system"}))
        assert dup is not None and dup.type == ConflictType.DUPLICATE_ID and dup.severity == ConflictSeverity.ERROR
        res = detect_id_conflicts("system.foo", set(), frozenset({"system"}))
        assert res is not None and res.type == ConflictType.RESERVED_WORD and res.severity == ConflictSeverity.ERROR

    def test_in_memory_ref_resolver_local_cross_doc_cycle_and_depth(self) -> None:
        resolver = InMemoryRefResolver(
            documents={
                "common.json": {
                    "$defs": {
                        "Email": {"type": "string", "format": "email"},
                        "LoopA": {"$ref": "common.json#/$defs/LoopB"},
                        "LoopB": {"$ref": "common.json#/$defs/LoopA"},
                    }
                }
            },
            max_depth=4,
        )
        schema = {
            "type": "object",
            "properties": {
                "email": {"$ref": "common.json#/$defs/Email"},
                "local": {"$ref": "#/$defs/Tag"},
            },
            "$defs": {"Tag": {"type": "string"}},
        }
        resolved = resolver.resolve(schema)
        assert resolved["properties"]["email"] == {"type": "string", "format": "email"}
        assert resolved["properties"]["local"] == {"type": "string"}

        with pytest.raises(SchemaCircularRefError):
            resolver.resolve({"$ref": "common.json#/$defs/LoopA"})

        with pytest.raises(SchemaNotFoundError):
            resolver.resolve({"$ref": "missing.json#/$defs/X"})

        deep_resolver = InMemoryRefResolver(
            documents={
                "d": {
                    "$defs": {
                        "a": {"$ref": "d#/$defs/b"},
                        "b": {"$ref": "d#/$defs/c"},
                        "c": {"$ref": "d#/$defs/d"},
                        "d": {"type": "string"},
                    }
                }
            },
            max_depth=2,
        )
        with pytest.raises(SchemaMaxDepthExceededError):
            deep_resolver.resolve({"$ref": "d#/$defs/a"})

        # Cross-document same local pointer MUST NOT trigger false cycle detection
        cross_doc = InMemoryRefResolver(
            documents={
                "doc1.json": {
                    "$defs": {
                        "Item": {"type": "object", "properties": {"next": {"$ref": "doc2.json#/$defs/Item"}}},
                    }
                },
                "doc2.json": {
                    "$defs": {
                        "Item": {"$ref": "#/$defs/Leaf"},
                        "Leaf": {"type": "string"},
                    }
                },
            }
        )
        cross_res = cross_doc.resolve({"$ref": "doc1.json#/$defs/Item"})
        assert cross_res == {"type": "object", "properties": {"next": {"type": "string"}}}

        # Root $ref resolving to boolean schema false/true MUST return boolean directly,
        # and boolean `true` with sibling assertions preserves siblings per Draft 2020-12.
        bool_res = cross_doc.resolve({"$defs": {"Never": False}, "$ref": "#/$defs/Never"})
        assert bool_res is False
        sib_true = cross_doc.resolve({"$defs": {"Any": True}, "$ref": "#/$defs/Any", "type": "string"})
        assert sib_true == {"$defs": {"Any": True}, "type": "string"}
        sib_false = cross_doc.resolve({"$defs": {"Never": False}, "$ref": "#/$defs/Never", "type": "string"})
        assert sib_false is False

        # Colliding sibling assertions MUST NOT overwrite referenced assertions (Draft 2020-12 §8.2.3.1)
        sib_collision = cross_doc.resolve(
            {"$defs": {"Min10": {"minimum": 10}}, "$ref": "#/$defs/Min10", "minimum": 0}
        )
        assert isinstance(sib_collision, dict) and sib_collision["allOf"] == [{"minimum": 10}, {"minimum": 0}]

        # Draft 2020-12 §11: unevaluatedProperties / unevaluatedItems stay adjacent to allOf
        from jsonschema import Draft202012Validator

        uneval_props = cross_doc.resolve(
            {
                "$defs": {"HasA": {"type": "object", "properties": {"a": {"type": "integer"}}}},
                "$ref": "#/$defs/HasA",
                "title": "Example",
                "unevaluatedProperties": False,
            }
        )
        assert isinstance(uneval_props, dict) and uneval_props.get("unevaluatedProperties") is False
        assert uneval_props.get("title") == "Example" and len(uneval_props["allOf"]) == 1
        assert Draft202012Validator(uneval_props).is_valid({"a": 1})
        assert not Draft202012Validator(uneval_props).is_valid({"a": 1, "b": 2})

        uneval_items = cross_doc.resolve(
            {
                "$defs": {"Tuple1": {"type": "array", "prefixItems": [{"type": "integer"}]}},
                "$ref": "#/$defs/Tuple1",
                "unevaluatedItems": False,
            }
        )
        assert isinstance(uneval_items, dict) and uneval_items.get("unevaluatedItems") is False
        assert Draft202012Validator(uneval_items).is_valid([1])
        assert not Draft202012Validator(uneval_items).is_valid([1, 2])

        # External recursive schema cannot silently rebind `#` to caller's root
        ext_rec = InMemoryRefResolver(
            documents={
                "tree.json": {
                    "$defs": {
                        "Node": {
                            "type": "object",
                            "properties": {"child": {"$ref": "#/$defs/Node"}},
                        }
                    }
                }
            }
        )
        with pytest.raises(SchemaCircularRefError):
            ext_rec.resolve({"$ref": "tree.json#/$defs/Node"})
