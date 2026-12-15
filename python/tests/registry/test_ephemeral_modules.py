"""Tests for the ``ephemeral.*`` namespace + ``discoverable`` annotation pilot.

Pilots protocol-spec §2.5.1. Covers:

* Filesystem discovery rejection of ``ephemeral.*`` IDs.
* ``Registry.register()`` happy path for ``ephemeral.*`` IDs.
* Soft warning when ``requires_approval`` is missing on registration.
* ``discoverable=False`` filtered out of ``list`` / ``module_ids`` / ``iter``.
* Audit-event emission on register / unregister with D-35 contextual payload.

The RFC is in ``Draft / RFC`` state; these tests ratchet the implementation
against the proposed semantics and will be promoted to canonical conformance
fixtures after the upstream RFC is accepted.
"""

from __future__ import annotations

import logging
from dataclasses import dataclass, field
from typing import Any

import pytest
from pydantic import BaseModel

from apcore.errors import InvalidInputError
from apcore.observer import ObservationEvent
from apcore.module import ModuleAnnotations
from apcore.registry.registry import EPHEMERAL_NAMESPACE_PREFIX, Registry


# ---------------------------------------------------------------------------
# Helper schemas + module classes
# ---------------------------------------------------------------------------


class _In(BaseModel):
    value: str = ""


class _Out(BaseModel):
    result: str = ""


class _EphemeralModuleApproved:
    """Minimal ephemeral module with the recommended ``requires_approval=True``."""

    input_schema = _In
    output_schema = _Out
    description = "Approved ephemeral module"
    annotations = ModuleAnnotations(requires_approval=True, discoverable=False)

    def execute(self, inputs: dict[str, Any], _ctx: Any = None) -> dict[str, Any]:
        return {"result": inputs.get("value", "")}


class _EphemeralModuleNoApproval:
    """Ephemeral module that omits ``requires_approval`` — should trigger warning."""

    input_schema = _In
    output_schema = _Out
    description = "Ephemeral without approval"
    annotations = ModuleAnnotations(discoverable=False)

    def execute(self, inputs: dict[str, Any], _ctx: Any = None) -> dict[str, Any]:
        return {"result": "ok"}


class _DiscoverableHidden:
    """Non-ephemeral module that opts out of enumeration."""

    input_schema = _In
    output_schema = _Out
    description = "Internal-only utility"
    annotations = ModuleAnnotations(discoverable=False)

    def execute(self, inputs: dict[str, Any], _ctx: Any = None) -> dict[str, Any]:
        return {"result": "hidden"}


class _DiscoverableVisible:
    """Standard module — discoverable=True by default."""

    input_schema = _In
    output_schema = _Out
    description = "Standard visible module"

    def execute(self, inputs: dict[str, Any], _ctx: Any = None) -> dict[str, Any]:
        return {"result": "visible"}


# ---------------------------------------------------------------------------
# Capturing subscriber for audit-event tests
# ---------------------------------------------------------------------------


@dataclass
class _CapturingSubscriber:
    events: list[ObservationEvent] = field(default_factory=list)

    def on_event(self, event: ObservationEvent) -> None:
        self.events.append(event)


# ---------------------------------------------------------------------------
# Identity stub for D-35 payload tests
# ---------------------------------------------------------------------------


class _IdentityStub:
    def __init__(self, **kwargs: Any) -> None:
        self.id = kwargs.get("id")
        self.type = kwargs.get("type")
        self.roles = kwargs.get("roles", [])
        self.attrs = kwargs.get("attrs", {})


class _ContextStub:
    def __init__(self, caller_id: str | None = None, identity: Any = None) -> None:
        self.caller_id = caller_id
        self.identity = identity


# ===========================================================================
# 1. Namespace reservation — filesystem discovery
# ===========================================================================


class TestNamespaceReservation:
    def test_register_accepts_ephemeral_id(self) -> None:
        """``Registry.register()`` MUST accept ``ephemeral.*`` IDs (programmatic-only path)."""
        registry = Registry()
        mod = _EphemeralModuleApproved()
        registry.register("ephemeral.synth_tool_v1", mod)
        assert registry.get("ephemeral.synth_tool_v1") is mod

    def test_unregister_accepts_ephemeral_id(self) -> None:
        """Caller-managed lifecycle: ``unregister`` removes ephemeral modules."""
        registry = Registry()
        registry.register("ephemeral.tmp", _EphemeralModuleApproved())
        assert registry.unregister("ephemeral.tmp") is True
        assert registry.get("ephemeral.tmp") is None

    def test_namespace_prefix_constant_uses_trailing_dot(self) -> None:
        """Sanity: ``ephemerals.*`` must NOT be classified as the reserved namespace."""
        assert EPHEMERAL_NAMESPACE_PREFIX == "ephemeral."


# ===========================================================================
# 2. discoverable annotation
# ===========================================================================


class TestDiscoverableAnnotation:
    def test_default_annotation_is_discoverable_true(self) -> None:
        """Backward compat: ``ModuleAnnotations()`` must default to ``discoverable=True``."""
        ann = ModuleAnnotations()
        assert ann.discoverable is True

    def test_list_excludes_hidden_modules(self) -> None:
        registry = Registry()
        registry.register("v.visible", _DiscoverableVisible())
        registry.register("h.hidden", _DiscoverableHidden())
        ids = registry.list()
        assert "v.visible" in ids
        assert "h.hidden" not in ids

    def test_list_explicit_visibility_returns_all(self) -> None:
        registry = Registry()
        registry.register("v.visible", _DiscoverableVisible())
        registry.register("h.hidden", _DiscoverableHidden())
        ids = registry.list(visibility=["public", "hidden"])
        assert "v.visible" in ids
        assert "h.hidden" in ids

    def test_module_ids_excludes_hidden(self) -> None:
        registry = Registry()
        registry.register("v.visible", _DiscoverableVisible())
        registry.register("h.hidden", _DiscoverableHidden())
        assert "h.hidden" not in registry.module_ids
        assert "v.visible" in registry.module_ids

    def test_iter_excludes_hidden_by_default(self) -> None:
        registry = Registry()
        registry.register("v.visible", _DiscoverableVisible())
        registry.register("h.hidden", _DiscoverableHidden())
        ids = {mid for mid, _ in registry.iter()}
        assert "h.hidden" not in ids
        assert "v.visible" in ids

    def test_iter_include_hidden_returns_all(self) -> None:
        registry = Registry()
        registry.register("v.visible", _DiscoverableVisible())
        registry.register("h.hidden", _DiscoverableHidden())
        ids = {mid for mid, _ in registry.iter(include_hidden=True)}
        assert "h.hidden" in ids
        assert "v.visible" in ids

    def test_hidden_module_remains_callable_via_get(self) -> None:
        """Per the RFC, ``discoverable=False`` only hides from enumeration —
        ``Registry.get()`` MUST still resolve when the caller knows the ID."""
        registry = Registry()
        mod = _DiscoverableHidden()
        registry.register("h.hidden", mod)
        assert registry.get("h.hidden") is mod
        assert registry.has("h.hidden") is True

    def test_count_includes_hidden(self) -> None:
        """``count`` is total registrations, not the visible subset."""
        registry = Registry()
        registry.register("v.visible", _DiscoverableVisible())
        registry.register("h.hidden", _DiscoverableHidden())
        assert registry.count == 2

    def test_yaml_metadata_can_set_discoverable(self) -> None:
        """YAML override: ``annotations: {discoverable: false}`` hides a normally-visible module."""
        registry = Registry()
        registry.register(
            "v.optedout",
            _DiscoverableVisible(),
            metadata={"annotations": {"discoverable": False}},
        )
        assert "v.optedout" not in registry.list()
        assert "v.optedout" in registry.list(visibility=["public", "hidden"])


# ===========================================================================
# 3. requires_approval soft warning
# ===========================================================================


class TestRequiresApprovalWarning:
    def test_warning_emitted_when_approval_missing(self, caplog: pytest.LogCaptureFixture) -> None:
        registry = Registry()
        with caplog.at_level(logging.WARNING, logger="apcore.registry.registry"):
            registry.register("ephemeral.no_approval", _EphemeralModuleNoApproval())
        assert any(
            "requires_approval" in rec.getMessage() for rec in caplog.records
        ), "expected a WARN about missing requires_approval=True"

    def test_no_warning_when_approval_present(self, caplog: pytest.LogCaptureFixture) -> None:
        registry = Registry()
        with caplog.at_level(logging.WARNING, logger="apcore.registry.registry"):
            registry.register("ephemeral.with_approval", _EphemeralModuleApproved())
        assert not any("requires_approval" in rec.getMessage() for rec in caplog.records)

    def test_no_warning_for_non_ephemeral(self, caplog: pytest.LogCaptureFixture) -> None:
        """Non-ephemeral modules without ``requires_approval`` are NOT warned (regular workflow)."""
        registry = Registry()
        with caplog.at_level(logging.WARNING, logger="apcore.registry.registry"):
            registry.register("normal.module", _DiscoverableVisible())
        assert not any("requires_approval" in rec.getMessage() for rec in caplog.records)

    def test_register_does_not_raise_when_approval_missing(self) -> None:
        """Soft warning, not error: registration MUST succeed."""
        registry = Registry()
        # Should not raise.
        registry.register("ephemeral.no_approval", _EphemeralModuleNoApproval())
        assert registry.get("ephemeral.no_approval") is not None

    def test_warning_handles_dict_annotations(self, caplog: pytest.LogCaptureFixture) -> None:
        """A module exposing ``annotations`` as a plain dict is also covered."""

        class _DictAnn:
            input_schema = _In
            output_schema = _Out
            description = "dict-style annotations, missing approval"
            annotations = {"requires_approval": False, "discoverable": False}

            def execute(self, inputs: dict[str, Any], _ctx: Any = None) -> dict[str, Any]:
                return {"result": ""}

        registry = Registry()
        with caplog.at_level(logging.WARNING, logger="apcore.registry.registry"):
            registry.register("ephemeral.dict_ann", _DictAnn())
        assert any("requires_approval" in rec.getMessage() for rec in caplog.records)


# ===========================================================================
# 4. Audit events
# ===========================================================================


class TestEphemeralAuditEvents:
    def test_register_emits_canonical_event(self) -> None:
        sub = _CapturingSubscriber()
        registry = Registry()
        registry.add_observer(sub.on_event)
        registry.register("ephemeral.audit_v1", _EphemeralModuleApproved())

        register_events = [e for e in sub.events if e.event_type == "registry.register"]
        assert len(register_events) == 1
        ev = register_events[0]
        assert ev.module_id == "ephemeral.audit_v1"
        assert ev.severity == "info"
        # Default audit payload — no context = "@external" sentinel
        assert ev.payload.get("caller_id") == "@external"
        assert ev.payload["identity"] is None
        assert ev.payload["namespace_class"] == "ephemeral"

    def test_unregister_emits_canonical_event(self) -> None:
        sub = _CapturingSubscriber()
        registry = Registry()
        registry.add_observer(sub.on_event)
        registry.register("ephemeral.bye", _EphemeralModuleApproved())
        registry.unregister("ephemeral.bye")

        unreg = [e for e in sub.events if e.event_type == "registry.unregister"]
        assert len(unreg) == 1
        assert unreg[0].module_id == "ephemeral.bye"

    def test_audit_payload_includes_caller_id_and_identity(self) -> None:
        sub = _CapturingSubscriber()
        registry = Registry()
        registry.add_observer(sub.on_event)
        identity = _IdentityStub(
            id="user-42",
            type="human",
            roles=["operator"],
            attrs={"display_name": "Tess Tester", "bearer_token": "secret-xyz"},
        )
        ctx = _ContextStub(caller_id="orchestrator.api", identity=identity)
        registry.register("ephemeral.with_ctx", _EphemeralModuleApproved(), context=ctx)

        ev = next(e for e in sub.events if e.event_type == "registry.register")
        assert ev.payload["caller_id"] == "orchestrator.api"
        assert ev.payload["identity"]["id"] == "user-42"
        assert ev.payload["identity"]["type"] == "human"
        assert ev.payload["identity"]["roles"] == ["operator"]
        assert ev.payload["identity"]["display_name"] == "Tess Tester"
        # Sensitive attribute MUST be redacted (matches D-35 behaviour).
        assert ev.payload["identity"]["bearer_token"] == "<redacted>"

    def test_no_event_for_non_ephemeral_module(self) -> None:
        """Ordinary registration does not carry contextual audit fields."""
        sub = _CapturingSubscriber()
        registry = Registry()
        registry.add_observer(sub.on_event)
        registry.register("normal.module", _DiscoverableVisible())
        registrations = [event for event in sub.events if event.event_type == "registry.register"]
        assert len(registrations) == 1
        assert registrations[0].payload == {}

    def test_unregister_audit_uses_context_payload(self) -> None:
        sub = _CapturingSubscriber()
        registry = Registry()
        registry.add_observer(sub.on_event)
        registry.register("ephemeral.unreg_ctx", _EphemeralModuleApproved())
        ctx = _ContextStub(caller_id="cleanup.daemon")
        assert registry.unregister("ephemeral.unreg_ctx", context=ctx) is True
        unreg = next(e for e in sub.events if e.event_type == "registry.unregister")
        assert unreg.payload["caller_id"] == "cleanup.daemon"

    def test_no_emitter_falls_back_to_log(self, caplog: pytest.LogCaptureFixture) -> None:
        """When no emitter is wired the audit info MUST still surface (INFO log)."""
        registry = Registry()  # no set_event_emitter
        with caplog.at_level(logging.INFO, logger="apcore.registry.registry"):
            registry.register("ephemeral.logged", _EphemeralModuleApproved())
        assert any(
            "ephemeral audit event" in rec.getMessage() and "ephemeral.logged" in rec.getMessage()
            for rec in caplog.records
        ), "expected an INFO log fallback when no EventEmitter is wired"

    def test_ephemeral_registration_emits_one_contextual_observation(self) -> None:
        registry = Registry()
        observed = []
        registry.add_observer(observed.append)

        registry.register("ephemeral.single_emit", _EphemeralModuleApproved())

        events = [
            event for event in observed
            if event.event_type == "registry.register" and event.module_id == "ephemeral.single_emit"
        ]
        assert len(events) == 1
        assert events[0].payload["caller_id"] == "@external"
        assert events[0].payload["namespace_class"] == "ephemeral"

    def test_register_internal_rejects_ephemeral_id(self) -> None:
        registry = Registry()
        mod = _EphemeralModuleApproved()
        with pytest.raises(InvalidInputError, match="ephemeral"):
            registry.register_internal("ephemeral.test_v1", mod)
        # And the rejection MUST short-circuit before any state mutation.
        assert registry.get("ephemeral.test_v1") is None

    def test_register_internal_error_mentions_register(self) -> None:
        """The error message MUST point the caller to ``Registry.register()``.

        The error is a typed, coded ``InvalidInputError`` — the same class every
        other rejection in ``register_internal`` raises, and what
        apcore-typescript throws / apcore-rust returns. It used to be a bare
        builtin ``ValueError`` with no code, which no conformance fixture could
        cover and no caller could branch on.
        """
        registry = Registry()
        with pytest.raises(InvalidInputError) as exc_info:
            registry.register_internal("ephemeral.bad", _EphemeralModuleApproved())
        msg = str(exc_info.value)
        assert "Registry.register()" in msg
        assert "ephemeral" in msg
        assert exc_info.value.code == "INVALID_MODULE_ID"
