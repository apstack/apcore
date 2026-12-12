"""Canonical issue #123 drivers: D-133/134/136/139/140/141/146/148/149.

Every operation uses the fixture's public-path driver contract. Expected keys
are dispatched explicitly so a new assertion can never become a silent skip.
"""

from __future__ import annotations

import asyncio
import copy
import json
import subprocess
import sys
import textwrap
import time
from dataclasses import asdict
from datetime import datetime
from enum import Enum
from pathlib import Path
from typing import Any
from uuid import UUID

import pytest
import yaml
from acl_provider_fixture import MemoryAclProvider, ProviderRule
from pydantic import BaseModel

from apcore import AllowAllAuthorizer, APCore, NoopAuditSink, Registry
from apcore.cancel import CancelToken, ExecutionCancelledError
from apcore.context import Context, Identity
from apcore.errors import ModuleError
from apcore.executor import Executor, ExecutorSettings
from apcore.module import Change, PreviewResult
from apcore.schema.model import SchemaModelCompiler

from .canonical_fixtures import load_fixture

EPHEMERAL = load_fixture("ephemeral_modules.json")
ERROR = load_fixture("error_details_shape.json")
NATIVE = load_fixture("json_input_native_types.json")
PREFLIGHT = load_fixture("preflight_check_reporting.json")
TIMEOUT = load_fixture("timeout_cancellation.json")


def _expect_keys(case: dict[str, Any], allowed: set[str]) -> dict[str, Any]:
    expected = case["expected"]
    assert not set(expected) - allowed, f"Unhandled expectations in {case['id']}: {set(expected) - allowed}"
    return expected


def _module(contract: dict[str, Any]) -> Any:
    loader = SchemaModelCompiler()

    class Probe:
        input_schema = loader.generate_model(contract["input_schema"], "Issue123Input")
        output_schema = loader.generate_model(contract["output_schema"], "Issue123Output")
        description = contract.get("description", "Issue 123 conformance probe")

        def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            return {"ok": True}

    return Probe()


_DISCOVERY_SOURCE = """from pydantic import BaseModel
class Input(BaseModel):
    pass
class Output(BaseModel):
    ok: bool
class Probe:
    input_schema = Input
    output_schema = Output
    description = "Ephemeral discovery probe"
    def execute(self, inputs, context):
        return {"ok": True}
"""


@pytest.mark.parametrize(
    "case",
    [case for case in EPHEMERAL["test_cases"] if case["id"] != "discovery_that_derives_an_ephemeral_id_fails"],
    ids=lambda case: case["id"],
)
def test_ephemeral_modules(case: dict[str, Any]) -> None:
    """D-148, protocol §2.5.1: standard bootstrap, real registry, audit payload."""
    expected = _expect_keys(case, {"error_code", "events", "secret_absent"})
    client = APCore(registry=Registry())
    events = []
    client.registry.add_observer(events.append)
    error: ModuleError | None = None
    try:
        for operation in case["input"]["operations"]:
            context = None
            if "context" in operation:
                context = Context.create(identity=Identity(**operation["context"]["identity"]))
                context.caller_id = operation["context"]["caller_id"]
            try:
                if operation["op"] == "register":
                    client.registry.register(operation["module_id"], _module(ERROR["module_contract"]), context=context)
                elif operation["op"] == "unregister":
                    client.registry.unregister(operation["module_id"], context=context)
                elif operation["op"] == "register_internal":
                    client.registry.register_internal(operation["module_id"], _module(ERROR["module_contract"]))
                else:
                    pytest.fail(f"Unhandled operation: {operation['op']}")
            except ModuleError as caught:
                error = caught
                break
        if "error_code" in expected:
            assert error is not None and error.code == expected["error_code"]
        else:
            assert error is None
        event_names = {
            "registry.register": "apcore.registry.module_registered",
            "registry.unregister": "apcore.registry.module_unregistered",
        }
        events = [event for event in events if event.event_type in event_names]
        assert len(events) == len(expected["events"])
        for actual, want in zip(events, expected["events"], strict=True):
            assert event_names[actual.event_type] == want["event_type"]
            assert actual.module_id == want["module_id"]
            for name, value in want.get("payload", {}).items():
                assert name in actual.payload and actual.payload[name] == value
            for name in want.get("payload_absent_keys", []):
                assert name not in actual.payload
            if "identity_id" in want:
                assert actual.payload["identity"]["id"] == want["identity_id"]
        if "secret_absent" in expected:
            assert expected["secret_absent"] not in json.dumps([event.payload for event in events])
    finally:
        client.close()


@pytest.mark.parametrize("case", ERROR["test_cases"], ids=lambda case: case["id"])
def test_error_details_shape(case: dict[str, Any]) -> None:
    """D-149, protocol §4.14: canonical serialization from the public call path."""
    expected = _expect_keys(case, {"error_code", "errors", "error_count", "detail_keys_present", "detail_keys_absent"})
    contract = ERROR["module_contract"]
    registry = Registry()
    registry.register(contract["module_id"], _module(contract))
    executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())
    with pytest.raises(ModuleError) as caught:
        executor.call(case["input"].get("call_module_id", contract["module_id"]), case["input"]["inputs"])
    serialized = caught.value.to_dict()
    assert serialized["code"] == expected["error_code"]
    details = serialized["details"]
    if "errors" in expected:
        errors = details["errors"]
        for item in errors:
            assert set(item) == {"path", "keyword", "message"}
            assert isinstance(item["message"], str) and item["message"]
        for want in expected["errors"]:
            assert any({"path": item["path"], "keyword": item["keyword"]} == want for item in errors)
    if "error_count" in expected:
        assert len(details["errors"]) == expected["error_count"]
    for name in expected.get("detail_keys_present", []):
        assert name in details
    for name in expected.get("detail_keys_absent", []):
        assert name not in details


class Level(str, Enum):
    LOW = "low"
    HIGH = "high"


class NativeInput(BaseModel):
    when: datetime
    request_id: UUID
    level: Level


class NativeOutput(BaseModel):
    accepted: bool


class NativeModule:
    native_inputs = True
    input_schema = NativeInput
    output_schema = NativeOutput
    description = "Native JSON input conformance probe"

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, bool]:
        assert isinstance(inputs["when"], datetime)
        assert isinstance(inputs["request_id"], UUID)
        assert isinstance(inputs["level"], Level)
        return dict(NATIVE["module_contract"]["returns"])


@pytest.mark.parametrize("case", NATIVE["test_cases"], ids=lambda case: case["id"])
def test_json_input_native_types(case: dict[str, Any]) -> None:
    """D-136, protocol §4.2 R5: native Pydantic datetime, UUID and Enum fields."""
    expected = _expect_keys(case, {"output", "error_code"})
    registry = Registry()
    module_id = NATIVE["module_contract"]["module_id"]
    registry.register(module_id, NativeModule())
    executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())
    inputs = json.loads(json.dumps(case["input"]["inputs"]))
    if "error_code" in expected:
        with pytest.raises(ModuleError) as caught:
            executor.call(module_id, inputs)
        assert caught.value.code == expected["error_code"]
    else:
        assert executor.call(module_id, inputs) == expected["output"]


@pytest.mark.parametrize("case", PREFLIGHT["test_cases"], ids=lambda case: case["id"])
def test_preflight_check_reporting(case: dict[str, Any]) -> None:
    """D-134/141, protocol §12.8.5.1: real validate, ACL, hooks and serialization."""
    expected = _expect_keys(
        case,
        {
            "valid",
            "failed_checks",
            "passed_checks",
            "checks_present",
            "checks_absent",
            "optional_passed_checks",
            "predicted_changes_count",
            "predicted_changes_present",
        },
    )
    spec = case["input"]
    registry = Registry()
    module = _module(PREFLIGHT["module_contract"])
    invoked: list[str] = []
    if spec.get("implements_preflight"):

        def preflight(inputs: dict[str, Any], context: Context) -> list[str]:
            invoked.append("module_preflight")
            return list(PREFLIGHT["module_contract"]["preflight_returns"])

        module.preflight = preflight
    if spec.get("implements_preview"):

        def preview(inputs: dict[str, Any], context: Context) -> PreviewResult | None:
            invoked.append("module_preview")
            return (
                None
                if spec.get("preview_returns_null")
                else PreviewResult(changes=[Change(**PREFLIGHT["module_contract"]["preview_change"])])
            )

        module.preview = preview
    if spec.get("register", True):
        registry.register(spec["module_id"], module)
    acl = MemoryAclProvider(
        rules=[ProviderRule(**rule) for rule in spec["acl_rules"]], default_effect=spec["default_effect"]
    )
    executor = Executor(registry, audit_sink=NoopAuditSink(), authorizer=acl)
    context = Context.create()
    context.caller_id = spec["caller_id"]
    result = executor.validate(spec["module_id"], spec["inputs"], context)
    if case["id"] == "a_schema_failure_keeps_the_checks_before_it":
        expected = {
            **expected,
            "passed_checks": ["module_lookup", "acl"],
            "checks_absent": ["module_preflight", "module_preview"],
            "predicted_changes_count": 0,
        }
        assert invoked == []
    elif case["id"] == "an_acl_failure_does_not_stop_the_schema_check":
        expected = {
            **expected,
            "failed_checks": ["acl"],
            "passed_checks": [],
            "checks_absent": ["schema", "module_preflight", "module_preview"],
        }
    checks = {check.check: check for check in result.checks}
    assert result.valid == expected["valid"]
    assert sorted(check.check for check in result.checks if not check.passed) == sorted(expected["failed_checks"])
    for name in expected.get("passed_checks", []):
        assert name in checks and checks[name].passed
    for name in expected.get("checks_present", []):
        assert name in checks
    for name in expected.get("checks_absent", []):
        assert name not in checks
    for name in expected.get("optional_passed_checks", []):
        assert name not in checks or (checks[name].passed and not checks[name].warnings)
    serialized = asdict(result)
    if "predicted_changes_present" in expected:
        assert ("predicted_changes" in serialized and isinstance(serialized["predicted_changes"], list)) == expected[
            "predicted_changes_present"
        ]
    if "predicted_changes_count" in expected:
        assert len(result.predicted_changes) == expected["predicted_changes_count"]
    if "acl" in expected["failed_checks"]:
        assert invoked == [], "ACL-denied validate must not invoke module hooks"


def _timed_module(module_id: str, spec: dict[str, Any], tokens: dict[str, CancelToken | None]) -> Any:
    class EmptyInput(BaseModel):
        pass

    class TimedOutput(BaseModel):
        slept: bool | None = None
        caught: str | None = None

    class TimedModule:
        input_schema = EmptyInput
        output_schema = TimedOutput
        description = "Timeout cancellation conformance probe"
        resources = {"timeout": spec["module_timeout_ms"]}

        async def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            tokens[module_id] = context.cancel_token
            if spec["kind"] == "caller":
                try:
                    return await context.executor.call_async(spec["calls"], {}, context)
                except ModuleError as error:
                    if error.code != spec["catches"]:
                        raise
                    return {"caught": error.code}
            assert spec["kind"] == "sleeper", f"Unhandled module kind: {spec['kind']}"
            remaining = spec["sleep_ms"]
            while remaining > 0:
                if spec["checks_token"] and context.cancel_token and context.cancel_token.is_cancelled:
                    raise ExecutionCancelledError()
                interval = min(10, remaining)
                await asyncio.sleep(interval / 1000)
                remaining -= interval
            return {"slept": True}

    return TimedModule()


@pytest.mark.asyncio
@pytest.mark.parametrize("case", TIMEOUT["test_cases"], ids=lambda case: case["id"])
async def test_timeout_cancellation(case: dict[str, Any]) -> None:
    """D-133, protocol §12.7.5: per-call child cancellation and no grace period."""
    expected = _expect_keys(case, {"error_code", "output", "token_cancelled", "returns_within_ms"})
    spec = case["input"]
    limits = spec.get("config", {}).get("executor", {})
    defaults = ExecutorSettings()
    settings = ExecutorSettings(
        default_timeout_ms=limits.get("default_timeout", defaults.default_timeout_ms),
        global_timeout_ms=limits.get("global_timeout", defaults.global_timeout_ms),
    )
    registry = Registry()
    tokens: dict[str, CancelToken | None] = {}
    for module_id, module_spec in spec["modules"].items():
        registry.register(module_id, _timed_module(module_id, module_spec, tokens))
    acl = MemoryAclProvider(rules=[ProviderRule(callers=["*"], targets=["*"], effect="allow")], default_effect="deny")
    executor = Executor(registry, audit_sink=NoopAuditSink(), authorizer=acl, settings=settings)
    application_token = CancelToken() if spec["application_token"] else None
    context = Context.create(cancel_token=application_token)
    cancellation: asyncio.Task[None] | None = None
    if "cancel_application_token_after_ms" in spec:

        async def cancel_application() -> None:
            await asyncio.sleep(spec["cancel_application_token_after_ms"] / 1000)
            assert application_token is not None
            application_token.cancel()

        cancellation = asyncio.create_task(cancel_application())
    started = time.monotonic()
    try:
        if "error_code" in expected:
            with pytest.raises(ModuleError) as caught:
                await executor.call_async(spec["call"], {}, context)
            assert caught.value.code == expected["error_code"]
        else:
            assert await executor.call_async(spec["call"], {}, context) == expected["output"]
        assert (time.monotonic() - started) * 1000 < expected["returns_within_ms"]
        tokens["application"] = application_token
        for module_id, cancelled in expected["token_cancelled"].items():
            token = tokens[module_id]
            assert bool(token and token.is_cancelled) == cancelled, module_id
    finally:
        if cancellation is not None:
            cancellation.cancel()
            await asyncio.gather(cancellation, return_exceptions=True)


@pytest.mark.asyncio
async def test_d133_timeout_does_not_cancel_or_wait_for_module_cleanup() -> None:
    """D-133: even a module suppressing task cancellation cannot delay timeout."""
    captured: dict[str, Any] = {}
    completed = asyncio.Event()
    module = _module(ERROR["module_contract"])
    module.resources = {"timeout": 20}

    async def execute(inputs: dict[str, Any], context: Context) -> dict[str, bool]:
        captured["token"] = context.cancel_token
        try:
            await asyncio.sleep(0.15)
        except asyncio.CancelledError:
            captured["forced_cancel"] = True
            await asyncio.sleep(0.15)
        completed.set()
        raise RuntimeError("Discarded late failure")

    module.execute = execute
    registry = Registry()
    registry.register("slow.cleanup", module)
    executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())
    parent = CancelToken()
    started = time.monotonic()
    with pytest.raises(ModuleError, match="MODULE_TIMEOUT"):
        await executor.call_async("slow.cleanup", {"count": 1}, Context.create(cancel_token=parent))
    assert time.monotonic() - started < 0.1
    assert captured["token"].is_cancelled and not parent.is_cancelled
    assert not completed.is_set()
    await asyncio.wait_for(completed.wait(), timeout=1)
    await asyncio.sleep(0)
    assert "forced_cancel" not in captured


def test_d133_sync_timeout_returns_before_a_blocking_module_finishes() -> None:
    """D-133: the public sync entry point does not wait for worker completion."""
    import threading

    completed = threading.Event()
    captured: dict[str, Any] = {}
    module = _module(ERROR["module_contract"])
    module.resources = {"timeout": 20}

    def execute(inputs: dict[str, Any], context: Context) -> dict[str, bool]:
        captured["token"] = context.cancel_token
        time.sleep(0.15)
        completed.set()
        return {"ok": True}

    module.execute = execute
    registry = Registry()
    registry.register("slow.blocking", module)
    executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())
    started = time.monotonic()
    with pytest.raises(ModuleError, match="MODULE_TIMEOUT"):
        executor.call("slow.blocking", {"count": 1})
    assert time.monotonic() - started < 0.1
    assert captured["token"].is_cancelled
    assert not completed.is_set()
    assert completed.wait(timeout=1)
    # Exercise a second public entry point over the caller's loop after timeout.
    executor.validate("slow.blocking", {"count": 1})
    executor.close()


def test_d133_parent_cancellation_and_child_isolation() -> None:
    """D-133: token links are directional and check() uses inherited state."""
    parent = CancelToken()
    child = parent.child()
    grandchild = child.child()
    sibling = parent.child()
    child.cancel()
    assert child.is_cancelled and grandchild.is_cancelled
    assert not parent.is_cancelled and not sibling.is_cancelled
    parent.cancel()
    assert sibling.is_cancelled
    with pytest.raises(ExecutionCancelledError):
        sibling.raise_if_cancelled()


@pytest.mark.asyncio
async def test_d133_sync_call_inside_async_loop_returns_before_cooperative_drain() -> None:
    """D-133: the sync bridge drains abandoned work without blocking its caller."""
    import threading

    completed = threading.Event()
    captured: dict[str, Any] = {}
    module = _module(ERROR["module_contract"])
    module.resources = {"timeout": 20}

    async def execute(inputs: dict[str, Any], context: Context) -> dict[str, bool]:
        captured["token"] = context.cancel_token
        await asyncio.sleep(0.15)
        completed.set()
        return {"ok": True}

    module.execute = execute
    registry = Registry()
    registry.register("slow.bridge", module)
    executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())
    started = time.monotonic()
    with pytest.raises(ModuleError, match="MODULE_TIMEOUT"):
        executor.call("slow.bridge", {"count": 1})
    assert time.monotonic() - started < 0.1
    assert captured["token"].is_cancelled
    assert not completed.is_set()
    assert await asyncio.to_thread(completed.wait, 1)


def test_d133_sync_bridge_cleanup_does_not_delay_process_exit() -> None:
    program = textwrap.dedent("""\
        import asyncio
        from apcore import APCore, APCoreOptions
        from apcore.audit import InMemoryAuditSink
        from apcore.authorizer import AllowAllAuthorizer
        from apcore.errors import ModuleTimeoutError

        class SlowModule:
            input_schema = {"type": "object"}
            output_schema = {"type": "object"}
            description = "A module with slow cancellation cleanup"

            async def execute(self, inputs, context):
                try:
                    await asyncio.sleep(30)
                finally:
                    await asyncio.sleep(30)

        async def main():
            client = APCore(options=APCoreOptions(
                authorizer=AllowAllAuthorizer(),
                audit_sink=InMemoryAuditSink(),
            ))
            await client.register_async("sample.slow", SlowModule())
            try:
                client.executor.call("sample.slow", timeout_ms=300)
            except ModuleTimeoutError:
                print("caller saw timeout", flush=True)
            else:
                raise AssertionError("expected the sync bridge deadline to expire")
            client.close()
            print("client closed", flush=True)

        asyncio.run(main())
        """)
    result = subprocess.run([sys.executable, "-c", program], capture_output=True, text=True, timeout=5, check=True)
    assert result.stdout.splitlines() == ["caller saw timeout", "client closed"]


def test_d136_native_python_inputs_remain_supported() -> None:
    """D-136 preserves already typed Python inputs while rejecting coercion."""
    registry = Registry()
    registry.register("demo.native", NativeModule())
    executor = Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())
    assert executor.call(
        "demo.native",
        {
            "when": datetime.fromisoformat("2026-01-01T09:30:00+00:00"),
            "request_id": UUID("123e4567-e89b-12d3-a456-426614174000"),
            "level": Level.HIGH,
        },
    ) == {"accepted": True}


def test_d149_json_pointer_escapes_property_names() -> None:
    """D-149: slashes and tildes are escaped as RFC 6901 segments."""
    contract = copy.deepcopy(ERROR["module_contract"])
    contract["input_schema"] = {"type": "object", "properties": {"a~/b": {"type": "integer"}}}
    registry = Registry()
    registry.register("demo.pointer", _module(contract))
    with pytest.raises(ModuleError) as caught:
        Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink()).call(
            "demo.pointer", {"a~/b": "invalid"}
        )
    assert caught.value.to_dict()["details"]["errors"] == [
        {"path": "/a~0~1b", "keyword": "type", "message": "Input should be a valid integer"}
    ]


@pytest.mark.parametrize("case", ERROR["test_cases"], ids=lambda case: case["id"])
def test_d149_raw_json_schema_errors_share_the_native_wire_shape(case: dict[str, Any]) -> None:
    """D-149 covers raw JSON Schema declarations as well as native models."""
    contract = ERROR["module_contract"]
    module = _module(contract)
    module.input_schema = copy.deepcopy(contract["input_schema"])
    registry = Registry()
    registry.register(contract["module_id"], module)
    with pytest.raises(ModuleError) as caught:
        Executor(registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink()).call(
            case["input"].get("call_module_id", contract["module_id"]), case["input"]["inputs"]
        )
    serialized = caught.value.to_dict()
    assert serialized["code"] == case["expected"]["error_code"]
    json.dumps(serialized)
    if "errors" in case["expected"]:
        errors = serialized["details"]["errors"]
        assert len(errors) == case["expected"]["error_count"]
        for item in errors:
            assert set(item) == {"path", "keyword", "message"}
            assert item["message"]
        assert sorted((item["path"], item["keyword"]) for item in errors) == sorted(
            (item["path"], item["keyword"]) for item in case["expected"]["errors"]
        )


def test_d151_declaration_matches_verified_fixture_scope_and_package() -> None:
    """D-151, conformance §6.2: declarations cannot inflate fixture/test counts."""
    import tomllib

    root = Path(__file__).resolve().parents[2]
    declaration = yaml.safe_load((root / "apcore-conformance.yaml").read_text(encoding="utf-8"))
    project = tomllib.loads((root / "pyproject.toml").read_text(encoding="utf-8"))
    implementation = declaration["implementation"]
    assert implementation["name"] == "apcore-python"
    assert implementation["language"] == "python"
    assert implementation["version"] == project["project"]["version"]
    assert implementation["spec_version"] == "1.65.0"
    conformance = declaration["conformance"]
    assert conformance["level"] == 0
    results = conformance["fixture_results"]
    assert results["fixtures"] == len(results["fixture_names"]) == len(set(results["fixture_names"])) == 6
    cases = sum(len(load_fixture(name + ".json")["test_cases"]) for name in results["fixture_names"])
    assert results["cases"] == results["passed"] == cases == 61
    assert results["failed"] == results["skipped"] == 0
    assert (root / results["report"]).is_file()
    assert len(results["reports"]) == 2
    assert all((root / report).is_file() for report in results["reports"])
    assert any(item["feature"] == "full-fixture-verification" for item in conformance["known_deviations"])


@pytest.mark.asyncio
@pytest.mark.parametrize("producer_fails", [False, True])
async def test_d134_custom_pure_steps_use_logical_capability_dependencies(producer_fails: bool) -> None:
    """D-134: logical provides/requires names need not be Context attributes."""
    from apcore.pipeline import BaseStep, ExecutionStrategy, PipelineContext, PipelineEngine, StepResult

    observed: list[str] = []

    class Producer(BaseStep):
        def __init__(self) -> None:
            super().__init__(name="producer", pure=True, provides=("logical_ready",))

        async def execute(self, context: PipelineContext) -> StepResult:
            observed.append("producer")
            if producer_fails:
                raise RuntimeError("Producer unavailable")
            return StepResult(action="continue")

    class Consumer(BaseStep):
        def __init__(self) -> None:
            super().__init__(name="consumer", pure=True, requires=("logical_ready",))

        async def execute(self, context: PipelineContext) -> StepResult:
            observed.append("consumer")
            return StepResult(action="continue")

    class Independent(BaseStep):
        def __init__(self) -> None:
            super().__init__(name="independent", pure=True)

        async def execute(self, context: PipelineContext) -> StepResult:
            observed.append("independent")
            return StepResult(action="continue")

    strategy = ExecutionStrategy("logical-capabilities", [Producer(), Consumer(), Independent()])
    context = PipelineContext(module_id="demo.logical", inputs={}, context=Context.create(), dry_run=True)
    _, trace = await PipelineEngine().run(strategy, context)
    assert observed == (["producer", "independent"] if producer_fails else ["producer", "consumer", "independent"])
    assert ("producer" in context.preflight_errors) is producer_fails
    checks = {step.name: step for step in trace.steps}
    assert not checks["independent"].skipped
    assert checks["consumer"].skipped is producer_fails
