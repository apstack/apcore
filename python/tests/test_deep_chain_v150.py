"""Regression tests for the spec v1.50.0 deep-chain decisions (D-92 – D-107).

Each test here pins a behaviour that diverged between apcore-python,
apcore-typescript and apcore-rust and was settled by a maintainer decision in
``docs/spec/2026-09-deep-chain-decisions.md`` or the v1.50.0 feature-doc notes.
"""

from __future__ import annotations

import asyncio
import time

import pytest

from apcore import APCore, NoopAuditSink
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.executor import Executor, ExecutorSettings
from apcore.registry import Registry


class _OkModule:
    """Minimal conforming module used by the client tests below."""

    input_schema = {"type": "object"}
    output_schema = {"type": "object"}
    description = "Test module"

    def execute(self, inputs, context):
        return {"ok": True}


def _make_module(module_id: str = "a.b"):
    return _OkModule()


# ---------------------------------------------------------------------------
# CLI-1 — a supplied Executor's registry is the client's registry
# ---------------------------------------------------------------------------


class TestClientAdoptsExecutorRegistry:
    """The client MUST NOT build a second Registry beside a supplied Executor."""

    def _executor(self, registry: Registry) -> Executor:
        return Executor(registry, governed=True, authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink())

    def test_register_then_call_uses_the_executor_registry(self):
        my_registry = Registry()
        client = APCore(executor=self._executor(my_registry))

        client.register("a.b", _make_module())

        # The module must land where the executor will look for it.
        assert my_registry.get("a.b") is not None
        assert client.call("a.b", {}) == {"ok": True}

    def test_list_modules_reads_the_executor_registry(self):
        my_registry = Registry()
        my_registry.register("a.b", _make_module())
        client = APCore(executor=self._executor(my_registry))

        # The client's read path must see what the executor can call.
        assert client.list_modules() == ["a.b"]

    def test_registry_attribute_is_the_executor_registry(self):
        my_registry = Registry()
        client = APCore(executor=self._executor(my_registry))

        assert client.registry is my_registry

    def test_rejects_registry_different_from_supplied_executor_registry(self):
        from apcore.errors import InvalidInputError

        executor = self._executor(Registry())
        with pytest.raises(InvalidInputError, match="registry"):
            APCore(registry=Registry(), executor=executor)


# ---------------------------------------------------------------------------
# CLI-3 — the explicitly configured legacy Registry reads its extension config
# ---------------------------------------------------------------------------


class TestExplicitRegistryConfiguration:
    """The compatibility registry uses its explicitly supplied discovery settings."""


# ---------------------------------------------------------------------------
# D-99 / D-100 / D-101 / D-102 — `global_deadline` clock, storage, lifetime
# and recomputation
# ---------------------------------------------------------------------------


class _SlowModule:
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}
    description = "Sleeps briefly"

    async def execute(self, inputs, context):
        await asyncio.sleep(0.5)
        return {"ok": True}


class TestGlobalDeadline:
    def test_caller_supplied_epoch_deadline_fires(self):
        """D-99 — the clock is epoch seconds, so a `time.time()`-based value works."""
        from apcore.context import Context
        from apcore.errors import ModuleTimeoutError

        registry = Registry()
        registry.register("slow.op", _SlowModule())
        executor = Executor(authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), registry=registry)

        # A caller following the spec writes `time.time() + budget`.
        ctx = Context.create(global_deadline=time.time() + 0.05)

        with pytest.raises(ModuleTimeoutError):
            asyncio.run(executor.call_async("slow.op", {}, ctx))

    def test_deadline_is_not_written_onto_the_callers_context(self):
        """D-101 — the deadline belongs to the call tree, not to the Context."""
        from apcore.context import Context

        registry = Registry()
        registry.register("a.b", _make_module())
        executor = Executor(authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), registry=registry)

        ctx = Context.create()
        asyncio.run(executor.call_async("a.b", {}, ctx))

        assert ctx.global_deadline is None

    def test_reused_context_does_not_inherit_the_first_calls_deadline(self):
        """D-101 — a Context reused across top-level calls gets a fresh budget."""
        from apcore.context import Context

        registry = Registry()
        registry.register("a.b", _make_module())
        registry.register("slow.op", _SlowModule())
        # 300 ms global budget.
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            settings=ExecutorSettings(global_timeout_ms=300),
        )

        ctx = Context.create()
        asyncio.run(executor.call_async("a.b", {}, ctx))
        time.sleep(0.35)
        # The second call must get its own 300 ms, not the expired remainder.
        assert asyncio.run(executor.call_async("a.b", {}, ctx)) == {"ok": True}

    def test_deserialized_context_recomputes_the_deadline(self):
        """D-102 — recomputation is unconditional; a non-empty call_chain does not gate it."""
        from apcore.context import Context
        from apcore.errors import ModuleTimeoutError

        registry = Registry()
        registry.register("slow.op", _SlowModule())
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            settings=ExecutorSettings(global_timeout_ms=50),
        )

        # A Context arriving from another process carries a non-empty
        # call_chain by definition and no global_deadline (it does not
        # serialize).
        wire = Context.create().child("upstream.caller").serialize()
        ctx = Context.deserialize(wire)
        assert ctx.call_chain  # precondition: not a root call
        assert ctx.global_deadline is None

        with pytest.raises(ModuleTimeoutError):
            asyncio.run(executor.call_async("slow.op", {}, ctx))

    def test_caller_supplied_deadline_wins_over_the_config_default(self):
        """D-100 — the first-class ``global_deadline`` field IS the storage.

        Goes RED if the set site stops guarding on ``global_deadline is None``
        (so the config default overwrites the caller's value), or if the
        budget is read from anywhere other than the field the caller wrote.
        """
        from apcore.context import Context
        from apcore.errors import ModuleTimeoutError

        registry = Registry()
        registry.register("slow.op", _SlowModule())
        # A 10 s config budget would let the 0.5 s module finish easily.
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            settings=ExecutorSettings(global_timeout_ms=10000),
        )

        ctx = Context.create(global_deadline=time.time() + 0.05)

        with pytest.raises(ModuleTimeoutError):
            asyncio.run(executor.call_async("slow.op", {}, ctx))

    def test_control_the_same_module_completes_under_the_config_default(self):
        """Control for D-100 — without a caller deadline the 10 s budget applies.

        Without this, a blanket "everything times out" regression would pass
        the assertion above for the wrong reason.
        """
        registry = Registry()
        registry.register("slow.op", _SlowModule())
        executor = Executor(
            authorizer=AllowAllAuthorizer(),
            audit_sink=NoopAuditSink(),
            registry=registry,
            settings=ExecutorSettings(global_timeout_ms=10000),
        )

        assert asyncio.run(executor.call_async("slow.op", {})) == {"ok": True}


# ---------------------------------------------------------------------------
# APR-2 — `_approval_token` is stripped before policy resolution (§7.9.6 rule 5)
# ---------------------------------------------------------------------------


def _recording_policy():
    """An ExecutionPolicy subclass that records the `arguments` it receives.

    `ExecutionPolicy.resolve`'s own docstring names overriding `resolve` as the
    way "a host-supplied policy" consults the call site, so this is the surface
    §7.9.6 rule 5 protects.
    """
    from apcore.policy import ExecutionPolicy

    class Recorder(ExecutionPolicy):
        def __init__(self):
            super().__init__()
            self.seen: list[dict] = []

        def resolve(self, module_id, annotations, *, arguments=None, context=None):
            self.seen.append(dict(arguments or {}))
            return super().resolve(module_id, annotations, arguments=arguments, context=context)

    return Recorder()


class TestApprovalTokenStrippedBeforePolicy:
    def test_validate_does_not_leak_the_token_to_policy_resolution(self):
        registry = Registry()
        registry.register("a.b", _make_module())
        policy = _recording_policy()
        executor = Executor(
            authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), registry=registry, policy=policy
        )

        executor.validate("a.b", {"_approval_token": "tok-123", "amount": 5})

        assert policy.seen, "policy resolution was not reached"
        for seen in policy.seen:
            assert "_approval_token" not in seen
            assert seen == {"amount": 5}

    def test_the_callers_input_mapping_is_not_mutated(self):
        registry = Registry()
        registry.register("a.b", _make_module())
        executor = Executor(
            authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), registry=registry, policy=_recording_policy()
        )

        inputs = {"_approval_token": "tok-123", "amount": 5}
        executor.validate("a.b", inputs)

        assert inputs == {"_approval_token": "tok-123", "amount": 5}

    def test_execution_policy_resolve_strips_at_the_policy_door(self):
        """The guard also sits inside `ExecutionPolicy.resolve`, covering every door."""
        from apcore.policy import ExecutionPolicy, strip_approval_token

        args = {"_approval_token": "tok-123", "amount": 5}
        assert strip_approval_token(args) == {"amount": 5}
        assert args == {"_approval_token": "tok-123", "amount": 5}
        assert strip_approval_token(None) is None

        # Rule 6: adding/removing the call site MUST NOT change the verdict.
        policy = ExecutionPolicy()
        with_token = policy.resolve("a.b", None, arguments=args)
        without = policy.resolve("a.b", None, arguments={"amount": 5})
        assert with_token.needs_approval == without.needs_approval


# ---------------------------------------------------------------------------
# EXE-006 — a per-step timeout takes the ordinary step-error path
# ---------------------------------------------------------------------------


class _HangingStep:
    """A step that always outruns its own `timeout_ms`."""

    def __init__(self, *, ignore_errors: bool = False):
        self.name = "hanging_probe"
        self.description = "Sleeps past its per-step timeout"
        self.removable = True
        self.replaceable = True
        self.match_modules = None
        self.ignore_errors = ignore_errors
        self.pure = False
        self.timeout_ms = 20
        self.requires = ()
        self.provides = ()

    async def execute(self, ctx):
        await asyncio.sleep(1.0)
        from apcore.pipeline import StepResult

        return StepResult(action="continue")


class _ErrorRecordingStepMiddleware:
    def __init__(self, recovery=None):
        self.errors: list = []
        self._recovery = recovery

    async def on_step_error(self, step_name, state, error):
        self.errors.append((step_name, error))
        return self._recovery


async def _run_pipeline_with_hanging_step(*, ignore_errors=False, step_mw=None):
    from apcore.builtin_steps import build_standard_strategy
    from apcore.context import Context
    from apcore.pipeline import PipelineContext, PipelineEngine

    registry = Registry()
    registry.register("a.b", _make_module())
    strategy = build_standard_strategy(registry=registry)
    strategy.insert_after("module_lookup", _HangingStep(ignore_errors=ignore_errors))
    if step_mw is not None:
        strategy.add_step_middleware(step_mw)
    ctx = PipelineContext(module_id="a.b", inputs={}, context=Context.create())
    return await PipelineEngine().run(strategy, ctx)


class TestStepTimeoutTakesTheStepErrorPath:
    def test_on_step_error_is_invoked(self):
        from apcore.pipeline import PipelineStepError

        middleware = _ErrorRecordingStepMiddleware()
        with pytest.raises(PipelineStepError):
            asyncio.run(_run_pipeline_with_hanging_step(step_mw=middleware))

        assert [name for name, _ in middleware.errors] == ["hanging_probe"]
        assert isinstance(middleware.errors[0][1], asyncio.TimeoutError)

    def test_ignore_errors_applies_to_a_timeout(self):
        result, trace = asyncio.run(_run_pipeline_with_hanging_step(ignore_errors=True))
        assert result == {"ok": True}
        assert trace.success

    def test_a_recovery_value_resumes_the_pipeline(self):
        from apcore.pipeline import StepResult

        middleware = _ErrorRecordingStepMiddleware(recovery=StepResult(action="continue"))
        result, trace = asyncio.run(_run_pipeline_with_hanging_step(step_mw=middleware))
        assert result == {"ok": True}
        assert trace.success

    @pytest.mark.asyncio
    async def test_module_error_observer_sees_the_timeout(self):
        from apcore.errors import ModuleTimeoutError
        from apcore.middleware import Middleware

        observed = []
        module = _make_module()
        module.resources = {"timeout": 20}

        async def execute(inputs, context):
            while not context.cancel_token.is_cancelled:
                await asyncio.sleep(0.005)
            return {}

        class Observer(Middleware):
            def on_error(self, module_id, inputs, error, context):
                observed.append(error)
                return {"recovered": True}

        module.execute = execute
        registry = Registry()
        registry.register("a.b", module)
        executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink()).use(Observer())
        with pytest.raises(ModuleTimeoutError) as excinfo:
            await executor.call_async("a.b", {})
        assert excinfo.value.code == "MODULE_TIMEOUT"
        assert observed == [excinfo.value]


# ---------------------------------------------------------------------------
# EXE-007 — `replace()` / `configure_step()` reject a duplicate step name
# ---------------------------------------------------------------------------


def _named_step(name: str):
    class _Step:
        def __init__(self):
            self.name = name
            self.description = ""
            self.removable = True
            self.replaceable = True
            self.match_modules = None
            self.ignore_errors = False
            self.pure = True
            self.timeout_ms = 0
            self.requires = ()
            self.provides = ()

        async def execute(self, ctx):
            from apcore.pipeline import StepResult

            return StepResult(action="continue")

    return _Step()


def _strategy():
    from apcore.pipeline import ExecutionStrategy

    return ExecutionStrategy("test", [_named_step("first"), _named_step("second"), _named_step("third")])


class TestStepNameUniquenessOnReplacement:
    """docs/features/execution-pipeline.md: step names are unique within a strategy."""

    def test_replace_rejects_an_existing_name(self):
        from apcore.pipeline import StepNameDuplicateError

        strategy = _strategy()
        with pytest.raises(StepNameDuplicateError):
            strategy.replace("first", _named_step("third"))
        assert strategy.step_names() == ["first", "second", "third"]

    def test_configure_step_rejects_an_existing_name(self):
        from apcore.pipeline import StepNameDuplicateError

        strategy = _strategy()
        with pytest.raises(StepNameDuplicateError):
            strategy.configure_step("first", _named_step("second"))
        assert strategy.step_names() == ["first", "second", "third"]

    def test_the_error_carries_the_registry_code(self):
        from apcore.pipeline import StepNameDuplicateError

        strategy = _strategy()
        with pytest.raises(StepNameDuplicateError) as excinfo:
            strategy.replace("first", _named_step("third"))
        assert excinfo.value.code == "STEP_NAME_DUPLICATE"

    def test_replacing_a_step_with_its_own_name_is_allowed(self):
        strategy = _strategy()
        strategy.replace("second", _named_step("second"))
        assert strategy.step_names() == ["first", "second", "third"]

    def test_renaming_to_a_free_name_is_allowed(self):
        strategy = _strategy()
        strategy.configure_step("second", _named_step("renamed"))
        assert strategy.step_names() == ["first", "renamed", "third"]

    def test_the_name_index_never_shadows_a_real_step(self):
        """The defect's consequence: a stale index anchors later edits on an impostor."""
        from apcore.pipeline import StepNameDuplicateError

        strategy = _strategy()
        with pytest.raises(StepNameDuplicateError):
            strategy.replace("third", _named_step("first"))
        # "first" still resolves to index 0, so `insert_after` anchors correctly.
        strategy.insert_after("first", _named_step("inserted"))
        assert strategy.step_names() == ["first", "inserted", "second", "third"]


# ---------------------------------------------------------------------------
# IDN-2 — `Identity.roles` is an immutable sequence
# ---------------------------------------------------------------------------


class TestIdentityRolesAreImmutable:
    def test_roles_are_copied_and_frozen(self):
        from apcore.context import Identity

        roles = ["admin"]
        ident = Identity(id="u", roles=roles)  # type: ignore[arg-type]
        roles.append("root")

        assert ident.roles == ("admin",)
        assert isinstance(ident.roles, tuple)

    def test_an_acl_role_check_cannot_be_widened_after_construction(self):
        from apcore.context import Identity

        roles = ["viewer"]
        ident = Identity(id="u", roles=roles)  # type: ignore[arg-type]
        roles.append("root")

        assert "root" not in ident.roles

    def test_a_tuple_stays_a_tuple(self):
        from apcore.context import Identity

        ident = Identity(id="u", roles=("a", "b"))
        assert ident.roles == ("a", "b")

    def test_none_roles_become_an_empty_tuple(self):
        from apcore.context import Identity

        ident = Identity(id="u", roles=None)  # type: ignore[arg-type]
        assert ident.roles == ()


# ---------------------------------------------------------------------------
# CTX-1 — `Context.deserialize` raises a typed error on a malformed identity
# ---------------------------------------------------------------------------


class TestDeserializeMalformedIdentity:
    def test_a_missing_id_raises_a_typed_error(self):
        from apcore.context import Context
        from apcore.errors import ModuleError

        with pytest.raises(ModuleError) as excinfo:
            Context.deserialize({"identity": {"type": "user"}})
        assert excinfo.value.code == "GENERAL_INVALID_INPUT"

    def test_a_non_object_identity_raises_a_typed_error(self):
        from apcore.context import Context
        from apcore.errors import ModuleError

        with pytest.raises(ModuleError) as excinfo:
            Context.deserialize({"identity": "root"})
        assert excinfo.value.code == "GENERAL_INVALID_INPUT"

    def test_no_bare_builtin_escapes(self):
        from apcore.context import Context
        from apcore.errors import ModuleError

        for payload in ({"type": "user"}, "root", 7, ["root"]):
            with pytest.raises(ModuleError):
                Context.deserialize({"identity": payload})

    def test_a_well_formed_identity_still_round_trips(self):
        from apcore.context import Context, Identity

        wire = Context.create(identity=Identity(id="u", roles=("admin",))).serialize()
        revived = Context.deserialize(wire)
        assert revived.identity is not None
        assert revived.identity.id == "u"
        assert revived.identity.roles == ("admin",)


# ---------------------------------------------------------------------------
# CTX-2 — the governance projection is scoped to one ACL evaluation
# ---------------------------------------------------------------------------


class TestGovernanceProjectionIsCallScoped:
    def test_the_projection_is_not_left_on_the_context_after_a_call(self):
        from apcore.context import Context

        registry = Registry()
        registry.register("a.b", _make_module())
        executor = Executor(authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), registry=registry)

        captured: list[Context] = []

        class _CapturingModule(_OkModule):
            def execute(self, inputs, context):
                captured.append(context)
                return {"ok": True}

        registry.register("a.c", _CapturingModule())
        asyncio.run(executor.call_async("a.c", {"amount": 1}))

        assert captured
        assert captured[0].governance_projection is None
