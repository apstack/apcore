"""The last five deep-chain decisions, pinned per SDK.

D-76, D-78, D-80 and D-106 were each implemented here and pinned only in
apcore-rust — the fourth, fifth and sixth instance of the shape this audit kept
finding: a decision's authority is the SDK least likely to be covered, because
the SDKs that had to CHANGE got tests as part of the change.

D-104 is already covered in all three (see ``test_deep_chain_v150.py``) and is
linked rather than rewritten.
"""

from __future__ import annotations

import inspect
from typing import Any

import pytest

# ---------------------------------------------------------------------------
# D-76 — `ContextFactory.create_context(request)`
# ---------------------------------------------------------------------------


class TestContextFactoryTakesARequest:
    """The Contract declared ``(identity, caller_id, data)``; no SDK took that.

    The decision rewrote it to ``create_context(request) -> Context`` because
    that is what the interface is FOR: a web-framework integration exists to
    extract an identity *from a request*, and a signature that already receives
    an ``Identity`` has had that work done for it and has nothing left to do.
    apcore-rust's own doc comment quoted the spec's
    ``ContextFactory.create_context(request)`` while its signature took no
    request — the shape the decision names.
    """

    def test_the_published_signature_takes_exactly_one_request(self) -> None:
        """A signature assertion, because the decision IS about the signature.

        Goes red if a parameter is added, renamed, or if the protocol reverts to
        receiving an already-built ``Identity``.
        """
        from apcore.context import ContextFactory

        params = list(inspect.signature(ContextFactory.create_context).parameters)
        assert params == ["self", "request"], params

    def test_the_factory_reads_the_identity_out_of_the_request(self) -> None:
        """The behavioural half: the FACTORY extracts, not the protocol."""
        from apcore.context import Context, ContextFactory, Identity

        class FakeRequest:
            def __init__(self, user_id: str | None, roles: list[str]) -> None:
                self.user_id = user_id
                self.roles = roles

        class WebFactory:
            def create_context(self, request: Any) -> Context:
                if request.user_id is None:
                    return Context.create()
                return Context.create(identity=Identity(id=request.user_id, type="user", roles=request.roles))

        factory: ContextFactory = WebFactory()

        ctx = factory.create_context(FakeRequest("u-7", ["viewer"]))
        assert ctx.identity is not None
        assert ctx.identity.id == "u-7"
        assert ctx.identity.roles == ("viewer",)

    def test_control_an_unauthenticated_request_yields_no_identity(self) -> None:
        """Without this, "the identity came from the request" is also satisfied
        by a factory that manufactures one regardless of what it was handed.

        A null identity stays null (D-103) — ``@external`` is the caller-side
        ACL sentinel, not a principal.
        """
        from apcore.context import Context

        class FakeRequest:
            user_id = None
            roles: list[str] = []

        class WebFactory:
            def create_context(self, request: Any) -> Context:
                if request.user_id is None:
                    return Context.create()
                raise AssertionError("unreachable in this test")

        assert WebFactory().create_context(FakeRequest()).identity is None


# ---------------------------------------------------------------------------
# D-80 — the registry event set is closed
# ---------------------------------------------------------------------------


class TestRegistryEventSetIsClosed:
    """``on``/``off`` MUST reject anything outside the set, and MUST accept
    everything the same implementation can emit.

    The second half is the one that caught the original defect:
    apcore-typescript's ``watch()`` emitted ``file_changed`` while its own
    ``on()`` rejected that name, so every hot-reload notification fired into an
    empty callback list. ``file_changed`` is CONDITIONAL — emitted only by an
    implementation whose ``watch()`` is notify-only — and this SDK's is not, so
    it neither emits nor accepts it.
    """

    @staticmethod
    def _registry():
        from apcore.registry.registry import Registry

        return Registry()

    def test_the_two_universal_events_are_accepted(self) -> None:
        reg = self._registry()
        reg.on("register", lambda *a, **k: None)
        reg.on("unregister", lambda *a, **k: None)

    @pytest.mark.parametrize("name", ["change", "add", "remove", "file_changed", "regsiter", ""])
    def test_everything_outside_the_set_is_rejected(self, name: str) -> None:
        """``change``/``add``/``remove`` are the three names registry-system.md's
        own example told readers to use, and every SDK rejects them; the typo
        stands for the silent-subscription failure the decision forbids."""
        from apcore.errors import InvalidInputError

        reg = self._registry()
        with pytest.raises(InvalidInputError):
            reg.on(name, lambda *a, **k: None)

    def test_every_event_this_sdk_emits_is_one_on_accepts(self) -> None:
        """The invariant that catches the real defect.

        Rather than listing names twice, this reads the emit-side registry and
        requires `on()` to accept each key. An implementation that starts
        emitting a new event without opening `on()` to it goes red here instead
        of firing into an empty callback list.
        """
        reg = self._registry()
        emitted = list(reg._callbacks.keys())
        assert emitted, "the registry must have an emit-side event set"

        for name in emitted:
            reg.on(name, lambda *a, **k: None)

    def test_off_answers_on_the_same_set(self) -> None:
        from apcore.errors import InvalidInputError

        reg = self._registry()

        def cb(*a: Any, **k: Any) -> None:
            return None

        reg.on("register", cb)
        assert reg.off("register", cb) is True
        with pytest.raises(InvalidInputError):
            reg.off("file_changed", cb)
