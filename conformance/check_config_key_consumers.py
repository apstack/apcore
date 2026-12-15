#!/usr/bin/env python3
"""Does every declared configuration key reach a consumer?

`config_key_governance.json` pins that every declared key is **accepted** — the
three SDKs agree on the key set and on the default table. Nothing pinned that
any declared key is **read**, and 29 of 61 were not (apcore#118): registered in
three key surfaces, schema-declared, environment-overridable, documented with a
default, and inert.

This guard closes the gap the governance fixture structurally cannot see. That
fixture is *generated from* `schemas/`, so a key that is wrong in the schema and
in all three SDKs identically is invisible to it — the same blind spot the
pattern corpus had in apcore#116/#117, where every fixture value sat in the
region where the implementations coincide.

What it enforces
----------------
1. **Coverage.** Every key in `config_key_governance.json` has an entry in
   `config_key_consumers.json`, and every entry names a key that still exists.
   A key added to the surface without declaring what reads it fails here, which
   is the whole point: "declared but inert" must be a written decision rather
   than an accident.
2. **Probes pass.** An entry marked `live` names a probe below, and the probe is
   executed against the Python SDK or Kit host: set the key away from its default, observe
   something **outside `Config`** change.
3. **A ratchet.** `inert` and `unaudited` counts may fall and may not rise.

Why the probes are behavioural and not `grep`
---------------------------------------------
Static detection fails in both directions here, measured rather than assumed:

- **False negatives.** `apcore-python`'s `config.py` holds both the key registry
  and `Config.validate()`, so excluding the registry file hides real readers.
- **False positives, and worse.** Four `observability.*` keys are *plumbed*
  through `Config` in apcore-rust — `set()` writes a typed struct field and
  `get()` reads it back — and consumed by nothing. They **round-trip
  perfectly**, so the obvious set-then-get test passes while
  `sampling_rate: 0.1` yields 100% sampling. A guard that asserts "the key is
  readable" would pass on all four.

Hence: a probe must observe an effect *outside* `Config`.

Usage
-----
    python3 conformance/check_config_key_consumers.py --sdk-root ..
"""

from __future__ import annotations

import argparse
import contextlib
import json
import re
import sys
import warnings
from collections.abc import Iterator
from pathlib import Path

if __package__:
    from .sdk_layout import sdk_dir
else:
    from sdk_layout import sdk_dir
from typing import Callable

HERE = Path(__file__).resolve().parent
MANIFEST = HERE / "config_key_consumers.json"

VALID_STATUSES = {"live", "partial", "inert", "unaudited"}


# ---------------------------------------------------------------------------
# Probes — each returns None on success or a failure string.
#
# A probe MUST observe an effect outside `Config`. Reading the value back from
# `Config` proves plumbing, not consumption, and plumbing is exactly what the
# four observability keys have.
# ---------------------------------------------------------------------------

PROBES: dict[str, Callable[[], str | None]] = {}


def _register_deprecation_probe() -> None:
    """Registered by name so a manifest entry can point at it."""
    PROBES["deprecated_inert_keys"] = deprecation_probe


def probe(key: str) -> Callable[[Callable[[], str | None]], Callable[[], str | None]]:
    def register(fn: Callable[[], str | None]) -> Callable[[], str | None]:
        PROBES[key] = fn
        return fn

    return register


@probe("sys_modules.enabled")
def _sys_modules_enabled() -> str | None:
    """The master switch registers, or does not register, the system.* modules."""
    on, off = _system_ids(True), _system_ids(False)
    if not on:
        return "sys_modules.enabled=True registered no system.* module"
    if off:
        return f"sys_modules.enabled=False still registered {sorted(off)}"
    return None


def _system_ids(enabled: bool = True, **flags: bool) -> set[str]:
    """Register the sys-module section under `flags` and report the system.* IDs."""
    from apcore_kit.app import create_app
    from apcore_kit.config import Config

    cfg = Config.from_defaults()
    cfg.set("sys_modules.enabled", enabled)
    for group, value in flags.items():
        cfg.set(f"sys_modules.{group}.enabled", value)
    app = create_app(config=cfg, enable_toolkit=False)
    try:
        return set(app.sys_module_ids)
    finally:
        app.close()


def _group_probe(group: str, expected: set[str]) -> str | None:
    """A per-group flag must remove exactly its own modules and nothing else."""
    on = _system_ids()
    off = _system_ids(**{group: False})
    if not expected <= on:
        return f"with every flag on, {sorted(expected - on)} did not register"
    removed = on - off
    if removed != expected:
        return (
            f"sys_modules.{group}.enabled=False removed {sorted(removed)}, expected "
            f"{sorted(expected)} — the flag selects the wrong module set, or is ignored"
        )
    return None


@probe("sys_modules.health.enabled")
def _health_enabled() -> str | None:
    return _group_probe("health", {"system.health.summary", "system.health.module"})


@probe("sys_modules.manifest.enabled")
def _manifest_enabled() -> str | None:
    return _group_probe("manifest", {"system.manifest.module", "system.manifest.full", "system.manifest.search"})


@probe("sys_modules.usage.enabled")
def _usage_enabled() -> str | None:
    return _group_probe("usage", {"system.usage.summary", "system.usage.module"})


@probe("sys_modules.usage.retention_hours")
def _usage_retention() -> str | None:
    from datetime import datetime, timedelta, timezone

    from apcore.audit import NoopAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore_kit.app import create_app
    from apcore_kit.config import Config

    def call_count(retention_hours: int) -> int:
        config = Config.from_defaults()
        config.set("sys_modules.enabled", True)
        config.set("sys_modules.usage.retention_hours", retention_hours)
        app = create_app(
            config=config, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(),
            enable_usage=True, enable_toolkit=False,
        )
        try:
            collector = app.usage_collector
            assert collector is not None
            now = datetime.now(timezone.utc)
            for age in (5, 0):
                collector.record("usage.sample", "probe", 1.0, True, (now - timedelta(hours=age)).isoformat())
            return app.call("system.usage.summary", {"period": "24h"})["total_calls"]
        finally:
            app.close()

    short, long = call_count(2), call_count(12)
    if (short, long) != (1, 2):
        return f"usage retention of 2h and 12h produced {(short, long)!r} calls, expected (1, 2)"
    return None


@probe("sys_modules.usage.bucketing_strategy")
def _usage_bucketing() -> str | None:
    from apcore.audit import NoopAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore_kit.app import create_app
    from apcore_kit.config import Config, ConfigError

    config = Config.from_defaults()
    config.set("sys_modules.usage.bucketing_strategy", "hourly")
    app = create_app(config=config, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), enable_toolkit=False)
    try:
        app.call("system.usage.summary", {})
    finally:
        app.close()

    config.set("sys_modules.usage.bucketing_strategy", "invalid")
    try:
        app = create_app(config=config, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), enable_toolkit=False)
    except ConfigError as exc:
        if "bucketing_strategy" in str(exc):
            return None
        return f"invalid usage bucketing strategy raised an unrelated configuration error: {exc}"
    app.close()
    return "the system-module startup path accepted an invalid usage bucketing strategy"


@probe("sys_modules.control.enabled")
def _control_enabled() -> str | None:
    """The Level 2 write plane (6.7). The one an operator turns off deliberately."""
    return _group_probe(
        "control",
        {
            "system.control.update_config",
            "system.control.reload_module",
            "system.control.toggle_feature",
        },
    )


#: PROTOCOL_SPEC 9.2.4 — the ten keys whose removal window is open.
#: §9.2.4's table. Ten when the window opened in spec v1.39.0; seven after
#: v1.44.0 gave the three `observability.tracing.*` keys consumers (§10.1.1) and
#: cancelled their withdrawal; eight since v1.47.0 added `acl.default_effect` as
#: §9.1.3's first application. `WIRED_KEYS` below pins the other half — a table
#: that never shrank passes every case here and fails those.
DEPRECATED_INERT_KEYS = (
    "acl.default_effect",
    "observability.metrics.enabled",
    "observability.metrics.exporter",
    "logging.level",
    "logging.format",
    "acl.audit.enabled",
    "acl.audit.include_denied",
    "acl.audit.log_level",
)


#: The keys spec v1.44.0 took out of §9.2.4, with a valid value for each.
WIRED_KEYS = {
    "observability.tracing.enabled": True,
    "observability.tracing.sampling_rate": 0.25,
    "observability.tracing.exporter": "stdout",
    "observability.tracing.strategy": "off",
}


def deprecation_probe() -> str | None:
    """9.2.4: a declared inert key warns, and a clean configuration does not.

    Both halves are the requirement. A probe that only checked "it warns" would
    pass an implementation that warns for EVERY configuration — the blanket
    warning 9.2.2 rejects, and the failure mode requirement 2 exists to prevent,
    since every one of these keys has a default and a merged-view check fires
    unconditionally. apcore-rust reached exactly that state on the first attempt.
    """
    import tempfile
    import warnings
    from pathlib import Path

    import yaml

    from apcore_kit.config import Config

    base = {"version": "1.0.0", "project": {"name": "probe", "version": "0.1.0"}}

    def load(doc: dict) -> list[str]:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "apcore.yaml"
            path.write_text(yaml.safe_dump(doc))
            with warnings.catch_warnings(record=True) as caught:
                warnings.simplefilter("always")
                Config.load(str(path))
            return [str(w.message) for w in caught if "9.2.4" in str(w.message)]

    if load(base):
        return "a configuration declaring none of the deprecated keys still warned"

    # 9.2.4 requirement 1 says "a loaded configuration document", which does not
    # exclude one layout. 9.6's NAMESPACE mode puts the framework sections under
    # an `apcore:` root, so a declared view read flat finds nothing there — and
    # apcore-python was silent for every namespace-mode document until that was
    # fixed, while apcore-typescript and apcore-rust were already correct. One
    # SDK diverging on a requirement written for all three is exactly what this
    # guard is for, so both layouts are pinned.
    ns_clean = {"apcore": dict(base)}
    if load(ns_clean):
        return "a clean NAMESPACE-mode document warned"
    ns_declared = {"apcore": {**base, "logging": {"level": "debug"}}}
    hits = load(ns_declared)
    if not hits:
        return "a namespace-mode document declaring logging.level produced no warning"
    if "logging.level" not in hits[0]:
        return f"the namespace-mode notice does not name the key: {hits[0][:120]}"

    # §9.2.4 requirement 1 — the table is the whole list, and a key that has
    # left it MUST NOT warn. Without this half a table that never shrank would
    # satisfy every assertion above.
    for key in WIRED_KEYS:
        doc = dict(base)
        node = doc
        parts = key.split(".")
        for part in parts[:-1]:
            node = node.setdefault(part, {})
        node[parts[-1]] = WIRED_KEYS[key]
        if load(doc):
            return f"{key} gained a consumer in spec v1.44.0 and still warns as deprecated"

    for key in DEPRECATED_INERT_KEYS:
        doc = dict(base)
        node = doc
        parts = key.split(".")
        for part in parts[:-1]:
            node = node.setdefault(part, {})
        node[parts[-1]] = (
            "allow"
            if key == "acl.default_effect"
            else "probe"
            if key.endswith(("level", "format", "exporter"))
            else 1
        )
        hits = load(doc)
        if not hits:
            return f"{key} was declared and produced no deprecation warning"
        if key not in hits[0]:
            return f"{key} warned but the message does not name it: {hits[0][:120]}"
    return None


@probe("stream.max_merge_depth")
def _max_merge_depth() -> str | None:
    """Check how typed Kit settings bound the real governed stream merge."""
    import asyncio

    from apcore.audit import NoopAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore.module import ModuleAnnotations
    from apcore_kit.app import create_app
    from apcore_kit.config import Config

    def nest(depth: int, leaf: dict) -> dict:
        for _ in range(depth):
            leaf = {"k": leaf}
        return leaf

    class Stream:
        description = "Config-key probe stream."
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}
        annotations = ModuleAnnotations(streaming=True)

        def execute(self, inputs, context):
            raise AssertionError("the probe must use the native stream")

        async def stream(self, inputs, context):
            yield {"deep": nest(32, {"left": 1}), "shallow": nest(31, {"left": 1})}
            yield {"deep": nest(32, {"right": 2}), "shallow": nest(31, {"right": 2})}

    async def run(value: object) -> dict | None:
        config = Config.from_defaults()
        config.set("stream.max_merge_depth", value)
        app = create_app(
            config=config, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(),
            enable_runtime=False, enable_ops=False, enable_toolkit=False,
        )
        try:
            app.registry.register("probe.stream", Stream())
            execution = app.executor.stream_with_completion("probe.stream", {})
            async for _ in execution.chunks:
                pass
            return (await execution.completion()).output
        finally:
            app.close()

    # Equal deep objects distinguish replacement from recursive merging. A
    # shallow object inside the same two chunks checks that the cap is active.
    shallow_cap = {"deep": nest(32, {"right": 2}), "shallow": nest(31, {"right": 2})}
    default_cap = {"deep": nest(32, {"right": 2}), "shallow": nest(31, {"left": 1, "right": 2})}
    raised_cap = {"deep": nest(32, {"left": 1, "right": 2}), "shallow": default_cap["shallow"]}
    if asyncio.run(run(4)) != shallow_cap:
        return "stream.max_merge_depth=4 did not bound the merge of two nested chunks"
    if asyncio.run(run(40)) != raised_cap:
        return "stream.max_merge_depth=40 did not admit a deeper recursive merge"
    for bad in (0, -1, "x", None):
        if asyncio.run(run(bad)) != default_cap:
            return f"stream.max_merge_depth={bad!r} did not retain the canonical cap"
    return None


def _binding_probe(key: str, value: object, entry_patch: dict) -> str | None:
    """A validation.binding.* limit must be off by default and enforced when set.

    Both halves matter and the first is the decision: apcore does not impose
    limits on the content its users author (PROTOCOL_SPEC 9.1.2), so a probe
    that only checked "the limit rejects" would pass an implementation that
    rejects by default too — which is the regression this guards.
    """
    import tempfile
    from pathlib import Path

    import yaml

    from apcore_kit.toolkit import BindingFileInvalidError, BindingLoader
    from apcore_kit.config import Config
    from apcore.registry import Registry

    entry = {
        "module_id": "probe.module",
        "target": "json:dumps",
        "input_schema": {"type": "object", "properties": {}},
        "output_schema": {"type": "object", "properties": {}},
        **entry_patch,
    }
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "probe.binding.yaml"
        path.write_text(yaml.safe_dump({"spec_version": "1.0", "bindings": [entry]}))

        def load(configured: bool) -> str | None:
            cfg = Config.from_defaults()
            if configured:
                cfg.set(key, value)
            try:
                registry = Registry()
                BindingLoader(trusted_package_prefixes={"json"}).load_and_register(path, registry, config=cfg)
                if not registry.has("probe.module"):
                    return "the probe binding did not register its target"
            except BindingFileInvalidError as exc:
                return str(exc)
            return None

        if load(configured=False) is not None:
            return f"{key} rejected with NO limit configured — the default must be unconstrained"
        rejected = load(configured=True)
        if rejected is None:
            return f"{key}={value!r} did not reject an entry that violates it"
        if key.rsplit(".", 1)[-1] not in rejected:
            return f"{key} rejected but the message does not name the key: {rejected}"
    return None


@probe("validation.binding.description_max_length")
def _description_max_length() -> str | None:
    return _binding_probe(
        "validation.binding.description_max_length", 200, {"description": "D" * 300}
    )


@probe("validation.binding.documentation_max_length")
def _documentation_max_length() -> str | None:
    return _binding_probe(
        "validation.binding.documentation_max_length", 5000, {"documentation": "M" * 6000}
    )


@probe("validation.binding.tags_pattern")
def _tags_pattern() -> str | None:
    return _binding_probe(
        "validation.binding.tags_pattern", "^[a-z][a-z0-9_]*$", {"tags": ["Email"]}
    )


@probe("validation.binding.version_require_semver")
def _version_require_semver() -> str | None:
    return _binding_probe(
        "validation.binding.version_require_semver", True, {"version": "1.0"}
    )


def _pipeline_probe(key: str, value: object, step_patch: dict) -> str | None:
    """Check one optional bound at Kit compilation and actual App startup."""
    from apcore.pipeline import BaseStep, PipelineContext, StepResult
    from apcore_kit.app import create_app
    from apcore_kit.config import (
        Config, PipelineConfigurationError, build_strategy_from_config, register_step_type, unregister_step_type,
    )

    section = {
        "steps": [{"name": "probe_step", "type": "probe_noop", "after": "execute", **step_patch}]
    }
    class ProbeStep(BaseStep):
        async def execute(self, context: PipelineContext) -> StepResult:
            return StepResult(action="continue")

    config = Config({"pipeline": section})
    register_step_type("probe_noop", lambda _: ProbeStep("probe_noop"))
    try:
        strategy = build_strategy_from_config(section, config=config)
        if not any(isinstance(step, ProbeStep) for step in strategy.steps):
            return f"{key} default path did not compile the step being measured"
        config.set(key, value)
        try:
            app = create_app(config=config, enable_runtime=False, enable_ops=False, enable_toolkit=False)
        except PipelineConfigurationError as exc:
            if key in str(exc):
                return None
            return f"{key} was not the reason App startup failed: {exc}"
        app.close()
        return f"{key}={value!r} did not reject a step that violates it during startup"
    finally:
        unregister_step_type("probe_noop")


@probe("validation.pipeline.step_name_max_length")
def _step_name_max_length() -> str | None:
    return _pipeline_probe(
        "validation.pipeline.step_name_max_length", 8, {"name": "x" * 40}
    )


@probe("validation.pipeline.timeout_ms_max")
def _timeout_ms_max() -> str | None:
    return _pipeline_probe("validation.pipeline.timeout_ms_max", 1000, {"timeout_ms": 600000})


# ---------------------------------------------------------------------------
# The executor limits (#118 audit, 2026-09-10)
# ---------------------------------------------------------------------------


def _probe_module():
    """A trivial registered module, and the client that owns it."""
    from pydantic import BaseModel

    class _In(BaseModel):
        pass

    class _Out(BaseModel):
        ok: bool

    class _M:
        input_schema = _In
        output_schema = _Out
        description = "Config-key probe module."

        def execute(self, inputs: dict, context: object) -> dict:
            return {"ok": True}

    return _M()


def _chain_limit_probe(key: str, low: int, chain_len: int, expected: str) -> str | None:
    """A chain limit must reject past the configured bound and admit under it.

    Both halves, because a limit that rejects everything passes the first.
    """
    from apcore.audit import NoopAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore.context import Context
    from apcore_kit.app import create_app
    from apcore_kit.config import Config

    def run(limit: int) -> str:
        config = Config({"executor": {key.rsplit(".", 1)[-1]: limit}})
        app = create_app(
            config=config, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(),
            enable_runtime=False, enable_ops=False, enable_toolkit=False,
        )
        ctx = Context.create()
        for i in range(chain_len):
            ctx = ctx.child(f"executor.probe.n{i}" if "depth" in key else "executor.probe.module")
        try:
            app.registry.register("executor.probe.module", _probe_module())
            app.call("executor.probe.module", {}, context=ctx)
        except Exception as exc:  # noqa: BLE001 — the error TYPE is the observation
            return type(exc).__name__
        finally:
            app.close()
        return "ok"

    low_result, high_result = run(low), run(10_000)
    if low_result != expected:
        return f"{key}={low} did not reject a chain of {chain_len}: got {low_result}"
    if high_result != "ok":
        return f"{key}=10000 rejected a chain of {chain_len}: got {high_result}"
    return None


@probe("executor.max_call_depth")
def _max_call_depth() -> str | None:
    return _chain_limit_probe("executor.max_call_depth", 3, 10, "CallDepthExceededError")


@probe("executor.max_module_repeat")
def _max_module_repeat() -> str | None:
    return _chain_limit_probe("executor.max_module_repeat", 2, 6, "CallFrequencyExceededError")


def _timeout_probe(key: str) -> str | None:
    """A timeout must fire below the module's own duration and not above it."""
    import asyncio

    from apcore.audit import NoopAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore_kit.app import create_app
    from apcore_kit.config import Config
    from pydantic import BaseModel

    class _In(BaseModel):
        pass

    class _Out(BaseModel):
        ok: bool

    class _Slow:
        input_schema = _In
        output_schema = _Out
        description = "Sleeps long enough for a 50ms budget to expire."

        async def execute(self, inputs: dict, context: object) -> dict:
            await asyncio.sleep(0.30)
            return {"ok": True}

    def run(ms: int) -> str:
        doc = {
            "version": "1.0",
            "project": {"name": "probe"},
            "executor": {key.rsplit(".", 1)[-1]: ms},
        }
        app = create_app(
            config=Config(doc), authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(),
            enable_runtime=False, enable_ops=False, enable_toolkit=False,
        )
        app.registry.register("executor.probe.slow", _Slow())
        try:
            app.call("executor.probe.slow", {})
        except Exception as exc:  # noqa: BLE001
            return type(exc).__name__
        finally:
            app.close()
        return "ok"

    if run(50) != "ModuleTimeoutError":
        return f"{key}=50 did not time out a 300ms module: got {run(50)}"
    if run(60_000) != "ok":
        return f"{key}=60000 timed out a 300ms module, so the value is not being read"
    return None


@probe("executor.default_timeout")
def _default_timeout() -> str | None:
    return _timeout_probe("executor.default_timeout")


@probe("executor.global_timeout")
def _global_timeout() -> str | None:
    return _timeout_probe("executor.global_timeout")


@probe("_config.strict")
def _config_strict() -> str | None:
    """§9.14: with strict on, an undeclared key inside a framework section is rejected.

    Goes through `Config.load` from a file rather than `Config(dict)`: the
    strict walk runs at load, and a dict-constructed `Config` skips it —
    measured, and worth knowing, because a probe written the obvious way
    reports this key inert.
    """
    import tempfile
    from pathlib import Path

    import yaml

    from apcore_kit.config import Config

    def load(strict: object) -> str:
        doc: dict = {"version": "1.0", "project": {"name": "probe"}, "executor": {"bogus": 1}}
        if strict is not None:
            doc["_config"] = {"strict": strict}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "apcore.yaml"
            path.write_text(yaml.safe_dump(doc), encoding="utf-8")
            try:
                # The temp dir is not the working directory, so #113's project-root
                # notice fires on every load. It is not what this probe measures.
                with warnings.catch_warnings():
                    warnings.simplefilter("ignore", DeprecationWarning)
                    Config.load(str(path))
            except Exception as exc:  # noqa: BLE001
                return type(exc).__name__
        return "ok"

    if load(True) == "ok":
        return "_config.strict=true accepted an undeclared key inside a framework section"
    if load(False) != "ok":
        return "_config.strict=false rejected an undeclared key; the flag inverts or is ignored"
    if load(None) != "ok":
        return "an absent _config.strict rejected an undeclared key; the default is not false"
    return None


# ---------------------------------------------------------------------------
# Extension discovery (#118 audit, 2026-09-10)
# ---------------------------------------------------------------------------

#: A file the default discoverer will accept: a class with pydantic
#: input/output schemas and an `execute`. Anything less is discovered and then
#: dropped at registration, which reads as "the key did nothing".
_DISCOVERABLE = '''from pydantic import BaseModel


class In(BaseModel):
    pass


class Out(BaseModel):
    ok: bool


class Mod:
    input_schema = In
    output_schema = Out
    description = "Config-key probe module."

    def execute(self, inputs, context):
        return {"ok": True}
'''


def _discovered(section: dict, build) -> list[str]:
    """Module IDs the registry discovers from a tree `build` lays out.

    Drives `Registry.discover()` — the library's own discovery path — and
    reports what it registered, rather than reading the key back.
    """
    import logging
    import os
    import tempfile
    import warnings
    from pathlib import Path

    import yaml

    from apcore_kit.config import Config
    from apcore_kit.toolkit import create_discovery_registry

    root = Path(tempfile.mkdtemp())
    build(root)
    doc = {"version": "1.0", "project": {"name": "probe"}, **section}
    (root / "apcore.yaml").write_text(yaml.safe_dump(doc), encoding="utf-8")

    cwd = os.getcwd()
    os.chdir(root)
    try:
        with warnings.catch_warnings():
            # #113's project-root notice fires because the temp dir is not the
            # working directory. Not what these probes measure.
            warnings.simplefilter("ignore", DeprecationWarning)
            config = Config.load(str(root / "apcore.yaml"))
        previous = logging.getLogger().manager.disable
        logging.disable(logging.CRITICAL)
        try:
            registry = create_discovery_registry(config=config)
            return sorted(registry.module_ids)
        finally:
            logging.disable(previous)
    finally:
        os.chdir(cwd)


def _write(path, text: str = _DISCOVERABLE) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


@probe("extensions.root")
def _extensions_root() -> str | None:
    """The configured root selects WHICH tree is scanned."""

    def build(root):
        _write(root / "myext" / "executor" / "here" / "mod.py")
        _write(root / "other" / "executor" / "elsewhere" / "mod.py")

    here = _discovered({"extensions": {"root": "./myext"}}, build)
    there = _discovered({"extensions": {"root": "./other"}}, build)
    if here != ["executor.here.mod"]:
        return f"extensions.root=./myext discovered {here}, expected only executor.here.mod"
    if there != ["executor.elsewhere.mod"]:
        return f"extensions.root=./other discovered {there}, so the key selects nothing"
    return None


@probe("extensions.max_depth")
def _extensions_max_depth() -> str | None:
    """The depth bound must exclude what lies past it and admit what does not."""

    def build(root):
        _write(root / "ext" / "executor" / "shallow" / "mod.py")
        _write(root / "ext" / "executor" / "a" / "b" / "c" / "deep" / "mod.py")

    shallow = _discovered({"extensions": {"root": "./ext", "max_depth": 3}}, build)
    both = _discovered({"extensions": {"root": "./ext", "max_depth": 8}}, build)
    if shallow != ["executor.shallow.mod"]:
        return f"max_depth=3 discovered {shallow}; the bound did not exclude the deep module"
    if len(both) != 2:
        return f"max_depth=8 discovered {both}; the bound excludes what it should admit"
    return None


@probe("extensions.follow_symlinks")
def _extensions_follow_symlinks() -> str | None:
    """A symlinked directory is traversed only when the key says so.

    The link target must live INSIDE the extension root: the scanner confines
    traversal even with the flag on, so a target outside it is refused either
    way and the probe cannot discriminate. Measured — a first version pointed
    the link outside and reported the key inert.

    The target must also be unreachable WITHOUT the link. Since D-127 a module
    is recorded once, under its real path, so a target the walk reaches
    directly shows up as the same ID with the flag on or off and the key looks
    inert. Placing the target past `max_depth` leaves the shallow link as its
    only route: off discovers only the plain module, on adds the target under
    its real-path ID.
    """

    def build(root):
        ext = root / "ext"
        _write(ext / "executor" / "plain" / "mod.py")
        _write(ext / "deep" / "a" / "b" / "c" / "target" / "mod.py")
        (ext / "executor" / "sym").symlink_to(ext / "deep" / "a" / "b" / "c" / "target", target_is_directory=True)

    section = {"root": "./ext", "max_depth": 3}
    off = _discovered({"extensions": {**section, "follow_symlinks": False}}, build)
    on = _discovered({"extensions": {**section, "follow_symlinks": True}}, build)
    if off != ["executor.plain.mod"]:
        return f"follow_symlinks=false discovered {off}, expected only executor.plain.mod"
    if on != ["deep.a.b.c.target.mod", "executor.plain.mod"]:
        return f"follow_symlinks=true did not reach the target through the link: {on}"
    return None


# ---------------------------------------------------------------------------
# ACL and binding discovery (#118 audit, 2026-09-10)
# ---------------------------------------------------------------------------


def _in_project(section: dict, build):
    """Load a config from a throwaway project root laid out by `build`.

    Yields `(config, root)` with the working directory moved there, because
    every key in this group is path-typed and resolves relative to it.
    """
    import contextlib
    import logging
    import os
    import tempfile
    import warnings
    from pathlib import Path

    import yaml

    from apcore_kit.config import Config

    @contextlib.contextmanager
    def ctx():
        root = Path(tempfile.mkdtemp())
        build(root)
        doc = {"version": "1.0", "project": {"name": "probe"}, **section}
        (root / "apcore.yaml").write_text(yaml.safe_dump(doc), encoding="utf-8")
        cwd = os.getcwd()
        os.chdir(root)
        previous = logging.getLogger().manager.disable
        logging.disable(logging.CRITICAL)
        try:
            with warnings.catch_warnings():
                # #113's project-root notice; not what these probes measure.
                warnings.simplefilter("ignore", DeprecationWarning)
                yield Config.load(str(root / "apcore.yaml")), root
        finally:
            logging.disable(previous)
            os.chdir(cwd)

    return ctx()


@probe("acl.root")
def _acl_root() -> str | None:
    """The configured directory decides whether an ACL is discovered at all."""
    import yaml

    from apcore_kit.app import create_app

    doc = {"version": "1.0", "default_effect": "allow", "rules": []}

    def build_at(where: str):
        def build(root):
            (root / where).mkdir(parents=True, exist_ok=True)
            (root / where / "global_acl.yaml").write_text(yaml.safe_dump(doc), encoding="utf-8")

        return build

    def load_acl(where: str):
        with _in_project({"acl": {"root": "./here"}}, build_at(where)) as (config, _):
            app = create_app(config=config, enable_runtime=False, enable_ops=False, enable_toolkit=False)
            try:
                return app.acl
            finally:
                app.close()

    found, missing = load_acl("here"), load_acl("elsewhere")

    if found is None:
        return "acl.root pointed at a directory holding global_acl.yaml and nothing was discovered"
    if missing is not None:
        # D-64's own invariant: a missing path attaches nothing rather than
        # synthesising an empty default-deny ACL.
        return "acl.root pointed at a directory with no ACL and something was discovered anyway"
    return None


#: A binding file the loader accepts. `target` resolves to a real callable so
#: the entry survives resolution; a binding that fails to resolve is dropped,
#: which from the outside reads as "the key did nothing".
_BINDING_ENTRY = {
    "spec_version": "1.0",
    "bindings": [
        {
            "module_id": "executor.probe.bound",
            "target": "json:dumps",
            "input_schema": {"type": "object", "properties": {}},
            "output_schema": {"type": "object", "properties": {}},
            "description": "Config-key probe binding.",
        }
    ],
}


def _loaded_bindings(section: dict, filename: str) -> object:
    import yaml

    from apcore_kit.toolkit import BindingFileInvalidError, BindingLoader
    from apcore.registry import Registry

    def build(root):
        (root / "bdir").mkdir(parents=True, exist_ok=True)
        (root / "bdir" / filename).write_text(yaml.safe_dump(_BINDING_ENTRY), encoding="utf-8")

    with _in_project(section, build) as (config, _):
        try:
            loaded = BindingLoader().load_binding_dir(registry=Registry(), config=config)
        except BindingFileInvalidError:
            return "missing-dir"
    return [m.module_id for m in loaded]


@probe("bindings.dir")
def _bindings_dir() -> str | None:
    """The configured directory is the one scanned."""
    here = _loaded_bindings({"bindings": {"dir": "./bdir"}}, "x.binding.yaml")
    if here != ["executor.probe.bound"]:
        return f"bindings.dir=./bdir loaded {here}, expected the binding it contains"
    elsewhere = _loaded_bindings({"bindings": {"dir": "./nope"}}, "x.binding.yaml")
    if elsewhere != "missing-dir":
        return f"bindings.dir=./nope loaded {elsewhere}, so the key selects nothing"
    return None


@probe("bindings.pattern")
def _bindings_pattern() -> str | None:
    """The configured glob decides which files in that directory are read."""
    default_hit = _loaded_bindings({"bindings": {"dir": "./bdir"}}, "x.binding.yaml")
    default_miss = _loaded_bindings({"bindings": {"dir": "./bdir"}}, "x.yml")
    configured = _loaded_bindings({"bindings": {"dir": "./bdir", "pattern": "*.yml"}}, "x.yml")
    if default_hit != ["executor.probe.bound"]:
        return f"the default pattern did not match x.binding.yaml: {default_hit}"
    if default_miss != []:
        return f"the default pattern matched x.yml, so it is not being applied: {default_miss}"
    if configured != ["executor.probe.bound"]:
        return f"pattern=*.yml did not match x.yml: {configured}"
    return None


# ---------------------------------------------------------------------------
# Schema loading (#118 audit, 2026-09-10)
# ---------------------------------------------------------------------------


def _schema_loader(section: dict, root):
    from apcore_kit.config import Config
    from apcore_kit.toolkit import SchemaLoader

    doc = {"version": "1.0", "project": {"name": "probe"}, "schema": {"root": str(root), **section}}
    return SchemaLoader(config=Config(doc))


def _schema_tree(marker: str):
    """A `<root>/executor/t/probe.schema.yaml` carrying `marker` as its description."""
    import tempfile
    from pathlib import Path

    import yaml

    root = Path(tempfile.mkdtemp())
    leaf = root / "executor" / "t"
    leaf.mkdir(parents=True)
    (leaf / "probe.schema.yaml").write_text(
        yaml.safe_dump(
            {
                "description": marker,
                "input_schema": {"type": "object", "properties": {"yaml_marker": {}}},
                "output_schema": {"type": "object", "properties": {}},
            }
        ),
        encoding="utf-8",
    )
    return root


@probe("schema.root")
def _schema_root() -> str | None:
    """The configured root decides WHICH definition is loaded, not merely whether one is."""
    import tempfile
    from pathlib import Path

    from apcore.errors import SchemaNotFoundError

    here, there = _schema_tree("FROM_HERE"), _schema_tree("FROM_THERE")
    if _schema_loader({}, here).load("executor.t.probe").description != "FROM_HERE":
        return "schema.root did not select the tree it names"
    if _schema_loader({}, there).load("executor.t.probe").description != "FROM_THERE":
        return "schema.root returned the same definition for two different roots"
    try:
        _schema_loader({}, Path(tempfile.mkdtemp())).load("executor.t.probe")
    except SchemaNotFoundError:
        return None
    return "a root with no definition still resolved one"


@probe("schema.max_ref_depth")
def _schema_max_ref_depth() -> str | None:
    """A `$ref` chain longer than the bound is refused; the same chain under it resolves."""
    import yaml

    from apcore.errors import SchemaMaxDepthExceededError

    # A05 step 4d resolves a relative file reference against the REFERENCING
    # file's directory, not the schema root (D-104 hands the resolver the
    # source file), so the chain lives beside probe.schema.yaml.
    root = _schema_tree("deep")
    here = root / "executor" / "t"
    (here / "leaf.json").write_text('{"type":"object","properties":{"x":{"type":"string"}}}')
    (here / "c.json").write_text('{"$ref":"leaf.json"}')
    (here / "b.json").write_text('{"$ref":"c.json"}')
    (here / "a.json").write_text('{"$ref":"b.json"}')
    (root / "executor" / "t" / "probe.schema.yaml").write_text(
        yaml.safe_dump(
            {
                "description": "deep",
                "input_schema": {"$ref": "a.json"},
                "output_schema": {"type": "object", "properties": {}},
            }
        ),
        encoding="utf-8",
    )

    def resolve(depth: int) -> str:
        loader = _schema_loader({"max_ref_depth": depth}, root)
        try:
            loader.resolve(loader.load("executor.t.probe"))
        except SchemaMaxDepthExceededError:
            return "refused"
        return "resolved"

    if resolve(1) != "refused":
        return "max_ref_depth=1 resolved a three-hop $ref chain"
    if resolve(32) != "resolved":
        return "max_ref_depth=32 refused a three-hop $ref chain, so the value is not being read"
    return None


@probe("schema.strategy")
def _schema_strategy() -> str | None:
    """The strategy decides whether the YAML file or the native model wins.

    Both halves: `native_first` must prefer the model AND the other two must
    prefer the file, or a probe passes on an implementation that ignores the
    key and always reads one of them.
    """
    from apcore.errors import SchemaNotFoundError
    from pydantic import BaseModel

    class _NativeIn(BaseModel):
        native_marker: str = "x"

    class _NativeOut(BaseModel):
        ok: bool = True

    root = _schema_tree("strategy")

    def props(strategy: str) -> list[str]:
        loader = _schema_loader({"strategy": strategy}, root)
        resolved, _ = loader.get_schema(
            "executor.t.probe", native_input_schema=_NativeIn, native_output_schema=_NativeOut
        )
        return sorted(resolved.json_schema.get("properties", {}))

    if props("native_first") != ["native_marker"]:
        return f"strategy=native_first did not prefer the native model: {props('native_first')}"
    for strategy in ("yaml_first", "yaml_only"):
        if props(strategy) != ["yaml_marker"]:
            return f"strategy={strategy} did not prefer the YAML file: {props(strategy)}"
    yaml_first = _schema_loader({"strategy": "yaml_first"}, root)
    resolved, _ = yaml_first.get_schema("executor.t.missing", _NativeIn, _NativeOut)
    if resolved.model is not _NativeIn:
        return "strategy=yaml_first did not keep the native model when YAML was absent"
    yaml_only = _schema_loader({"strategy": "yaml_only"}, root)
    try:
        yaml_only.get_schema("executor.t.missing", _NativeIn, _NativeOut)
    except SchemaNotFoundError:
        pass
    else:
        return "strategy=yaml_only accepted a native fallback for a missing YAML file"

    broken = root / "executor" / "t" / "broken.schema.yaml"
    broken.write_text(
        "description: missing reference\ninput_schema: {$ref: absent.json}\noutput_schema: {type: object}\n",
        encoding="utf-8",
    )
    try:
        yaml_first.get_schema("executor.t.broken", _NativeIn, _NativeOut)
    except SchemaNotFoundError:
        return None
    return "strategy=yaml_first fell back to native after a YAML reference failed to resolve"


# ---------------------------------------------------------------------------
# The sys_modules payload keys (#118 audit, 2026-09-10)
# ---------------------------------------------------------------------------


@probe("sys_modules.events.enabled")
def _sys_events_enabled() -> str | None:
    """The flag controls Kit's local emitter without coupling it to system controls."""
    from apcore_kit.app import create_app
    from apcore_kit.config import Config

    for enabled in (True, False):
        config = Config.from_defaults()
        config.set("sys_modules.events.enabled", enabled)
        app = create_app(config=config, enable_toolkit=False)
        try:
            if (app.event_emitter is not None) != enabled:
                return f"sys_modules.events.enabled={enabled} did not configure the app emitter"
            if "system.control.toggle_feature" not in app.sys_module_ids:
                return "the independent control plane was not registered"
        finally:
            app.close()
    return None


# ---------------------------------------------------------------------------
# Project identity (#118 audit, 2026-09-10)
# ---------------------------------------------------------------------------


@probe("project.name")
def _project_name() -> str | None:
    """The configured name is what `system.manifest.full` reports."""
    from apcore.audit import NoopAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore_kit.app import create_app
    from apcore_kit.config import Config

    def manifest(name: str) -> object:
        config = Config({"version": "1.0", "project": {"name": name}})
        app = create_app(config=config, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), enable_toolkit=False)
        try:
            return app.call("system.manifest.full", {}).get("project_name")
        finally:
            app.close()

    for name in ("PROBE_ONE", "PROBE_TWO"):
        reported = manifest(name)
        if reported != name:
            return f"project.name={name!r} was reported as {reported!r}"
    return None


@probe("project.version")
def _project_version() -> str | None:
    from apcore.audit import NoopAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore_kit.app import create_app
    from apcore_kit.config import Config

    for version in ("1.2.3", "2.3.4"):
        config = Config.from_defaults()
        config.set("project.name", "fixture")
        config.set("project.version", version)
        app = create_app(config=config, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), enable_toolkit=False)
        try:
            project = app.call("system.health.summary", {})["project"]
        finally:
            app.close()
        if project != {"name": "fixture", "version": version}:
            return f"project.version={version!r} produced {project!r}"
    return None


@probe("version")
def _config_version() -> str | None:
    """§9.3 requiredness: a document without it is rejected, one with it loads.

    The narrowest possible consumer, and a real one — this is the key
    `Config.validate`'s required-field check is written about, so an
    implementation that stopped reading it would start accepting documents the
    schema declares invalid.
    """
    import tempfile
    import warnings
    from pathlib import Path

    import yaml

    from apcore_kit.config import Config

    def load(doc: dict) -> str:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "apcore.yaml"
            path.write_text(yaml.safe_dump(doc), encoding="utf-8")
            try:
                with warnings.catch_warnings():
                    warnings.simplefilter("ignore", DeprecationWarning)
                    Config.load(str(path))
            except Exception as exc:  # noqa: BLE001
                return type(exc).__name__
        return "loaded"

    if load({"version": "1.0", "project": {"name": "probe"}}) != "loaded":
        return "a document carrying `version` was rejected"
    if load({"project": {"name": "probe"}}) == "loaded":
        return "a document with no `version` was accepted, so requiredness does not read it"
    return None


def _capture_point(redaction: dict, module_input: dict) -> dict:
    """Run a real governed Kit App call and read the redacted audit input."""
    from apcore.audit import InMemoryAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore_kit.app import create_app
    from apcore_kit.config import Config
    from pydantic import BaseModel

    class _In(BaseModel):
        probe_field: str
        other_field: str

    class _Out(BaseModel):
        ok: bool

    class _M:
        input_schema = _In
        output_schema = _Out
        description = "Config-key probe module."

        def execute(self, inputs: dict, context: object) -> dict:
            return {"ok": True}

    audit = InMemoryAuditSink()
    app = create_app(
        config=Config({"version": "1.0", "project": {"name": "probe"}, "obs": {"redaction": redaction}}),
        authorizer=AllowAllAuthorizer(), audit_sink=audit,
        enable_runtime=False, enable_ops=False, enable_toolkit=False,
    )
    try:
        app.registry.register("executor.probe.module", _M())
        app.call("executor.probe.module", module_input)
        record = audit.records[-1]
        if record.phase != "outcome" or record.redacted_inputs is None:
            raise AssertionError("the governed outcome audit did not capture the module input")
        return record.redacted_inputs
    finally:
        app.close()


@probe("obs.redaction.sensitive_keys")
def _sensitive_keys() -> str | None:
    """A field named by the key is redacted at the capture point; one that is not, is not."""
    out = _capture_point(
        {"sensitive_keys": ["probe_field"]},
        {"probe_field": "secret", "other_field": "kept"},
    )
    if out.get("probe_field") == "secret":
        return "a field named by obs.redaction.sensitive_keys was not redacted"
    if out.get("other_field") != "kept":
        return "a field NOT named by obs.redaction.sensitive_keys was redacted"
    return None


@probe("obs.redaction.max_regex_scan_length")
def _max_regex_scan_length() -> str | None:
    """The executor redacts values above the configured UTF-8 byte limit."""
    out = _capture_point(
        {"sensitive_keys": [], "regex_patterns": ["^secret$"], "max_regex_scan_length": 4},
        {"probe_field": "ééé", "other_field": "éé"},
    )
    if out.get("probe_field") != "***REDACTED***" or out.get("other_field") != "éé":
        return "executor did not enforce the configured UTF-8 regex scan limit"
    return None


@probe("obs.redaction.regex_patterns")
def _regex_patterns() -> str | None:
    """A VALUE matching the key is redacted at the capture point; one that is not, is not."""
    out = _capture_point(
        {"sensitive_keys": [], "regex_patterns": ["^sk-[A-Za-z0-9]{6,}$"]},
        {"probe_field": "sk-abcdef123456", "other_field": "kept"},
    )
    if out.get("probe_field") != "***REDACTED***":
        return f"a value matching obs.redaction.regex_patterns was not redacted: {out!r}"
    if out.get("other_field") != "kept":
        return "a value NOT matching obs.redaction.regex_patterns was redacted"
    return None


@probe("obs.redaction.replacement")
def _replacement() -> str | None:
    """The substitution token at the capture point is the configured one."""
    out = _capture_point(
        {"sensitive_keys": ["probe_field"], "replacement": "<<PROBE>>"},
        {"probe_field": "secret", "other_field": "kept"},
    )
    if out.get("probe_field") != "<<PROBE>>":
        return f"obs.redaction.replacement ignored: got {out.get('probe_field')!r}"
    return None


# ---------------------------------------------------------------------------


_ISO_DATE = re.compile(r"^\d{4}-\d{2}-\d{2}$")

#: A rise needs enough prose to be reviewable. Long enough to state WHY the
#: number went up, short enough not to be ceremony.
_MIN_RISE_REASON = 60


def _check_ratchet_ledger(
    ratchet: dict[str, object],
    history: list[dict[str, object]],
    entries: dict[str, dict[str, object]],
) -> list[str]:
    """The ceiling must agree with an append-only ledger of its own changes.

    The rule "`inert` and `unaudited` may fall and may not rise" was written in
    a comment, and a comment is enforced only when someone reads it. The first
    raise under it — `inert` 18 -> 19 on 2026-09-10, correcting a key that had
    been mis-recorded as `live` — was made in the same commit that edited the
    number, with the justification in prose beside it. That justification was
    sound; the arrangement was not, because nothing distinguishes it from an
    unsound one.

    So the ceiling is no longer a number that can be edited on its own. It MUST
    equal the `to` of the last `ratchet_history` entry for its status, and the
    entries MUST chain. Raising a ceiling therefore means appending a record
    that says what moved and why, and the diff shows it.

    This does not make a raise impossible — a determined author can write a
    ledger entry too. It makes a raise impossible to perform *silently*, or by
    changing one digit, which is the failure mode a review actually misses.
    """
    problems: list[str] = []
    by_status: dict[str, list[dict[str, object]]] = {}
    for index, record in enumerate(history):
        status = record.get("status")
        if status not in ("inert", "unaudited"):
            problems.append(
                f"ratchet_history[{index}]: status {status!r} is not a ratcheted status"
            )
            continue
        by_status.setdefault(str(status), []).append(record)

        date = record.get("date")
        if not isinstance(date, str) or not _ISO_DATE.match(date):
            problems.append(f"ratchet_history[{index}]: `date` must be YYYY-MM-DD, got {date!r}")
        if not str(record.get("reason") or "").strip():
            problems.append(f"ratchet_history[{index}]: every entry needs a `reason`")

    for status in ("inert", "unaudited"):
        records = by_status.get(status, [])
        if not records:
            problems.append(
                f"ratchet_history: no entry for {status!r}. The ceiling is only meaningful "
                f"beside the record of how it got there."
            )
            continue

        previous: object = None
        for position, record in enumerate(records):
            came_from = record.get("from")
            goes_to = record.get("to")
            if not isinstance(goes_to, int):
                problems.append(f"ratchet_history[{status}][{position}]: `to` must be an integer")
                continue
            if position == 0:
                if came_from is not None and came_from != previous:
                    problems.append(
                        f"ratchet_history[{status}][0]: the first entry opens the ledger and "
                        f"must have `from: null`, got {came_from!r}"
                    )
            elif came_from != previous:
                problems.append(
                    f"ratchet_history[{status}][{position}]: `from` is {came_from!r} but the "
                    f"previous entry ended at {previous!r}. The ledger must chain — a gap is "
                    f"a ceiling change that was never recorded."
                )
            if isinstance(came_from, int) and goes_to > came_from:
                reason = str(record.get("reason") or "")
                if len(reason.strip()) < _MIN_RISE_REASON:
                    problems.append(
                        f"ratchet_history[{status}][{position}]: a RISE ({came_from} -> "
                        f"{goes_to}) needs a `reason` saying why the number went up, not a "
                        f"label. This is the one direction the ratchet exists to resist."
                    )
                keys = record.get("keys")
                if not isinstance(keys, list) or not keys:
                    problems.append(
                        f"ratchet_history[{status}][{position}]: a RISE needs `keys` naming "
                        f"which keys moved to {status!r}"
                    )
                else:
                    # A later entry naming the same key supersedes this one: the
                    # ledger records the past, and a key that rose to `inert` in
                    # September and was wired in October must not turn its own
                    # September entry red for ever. Without this the ledger
                    # penalises exactly the direction it exists to encourage.
                    superseded = {
                        str(k)
                        for later in records[position + 1 :]
                        for k in (later.get("keys") or [])
                    }
                    for key in keys:
                        if str(key) in superseded:
                            continue
                        actual = entries.get(str(key), {}).get("status")
                        if actual is None:
                            problems.append(
                                f"ratchet_history[{status}][{position}]: `keys` names "
                                f"{key!r}, which is not in this manifest"
                            )
                        elif actual != status:
                            problems.append(
                                f"ratchet_history[{status}][{position}]: `keys` names {key!r} "
                                f"as moving to {status!r}, but it is recorded {actual!r}"
                            )
            previous = goes_to

        ceiling = ratchet.get(status)
        last = records[-1].get("to")
        if isinstance(ceiling, int) and isinstance(last, int) and ceiling != last:
            problems.append(
                f"ratchet: the {status!r} ceiling is {ceiling} but the ledger ends at {last}. "
                f"The ceiling is not a number that may be edited on its own — append a "
                f"`ratchet_history` entry saying what moved and why, and the two will agree."
            )

    return problems


def _self_test_ratchet_ledger() -> list[str]:
    """Prove the ledger check rejects each way around it, FOR THE RIGHT REASON.

    The ledger exists because a rule kept in a comment is enforced only when
    someone reads it. A ledger whose enforcement is untested is that same
    arrangement one level down — so each bypass gets a case, and each case
    asserts the *message*, not merely that something was rejected.

    That distinction is not pedantry here; it is the bug this function had on
    its first draft. Every "rise" case was appended to a one-entry base ending
    at 18 while declaring `from: 19`, so all of them were rejected by the CHAIN
    rule and none of them ever exercised the rule they named. Disabling the
    reason-length check left the self-test green. Asserting on the message is
    what makes a case fail when its own rule is removed.

    The last case must stay GREEN: tightening a ceiling has to remain cheap, or
    the ratchet discourages the direction it exists to encourage.
    """
    keys = {"k.inert": {"status": "inert"}, "k.live": {"status": "live"}}
    opens = {"status": "inert", "from": None, "to": 18, "date": "2026-09-09", "reason": "opens"}
    rise = {
        "status": "inert",
        "from": 18,
        "to": 19,
        "date": "2026-09-10",
        "keys": ["k.inert"],
        "reason": "R" * _MIN_RISE_REASON,
    }
    #: A well-formed `unaudited` half, so `inert` is the only thing under test.
    UNAUDITED = {"status": "unaudited", "from": None, "to": 0, "date": "2026-09-09", "reason": "n/a"}

    def check(ceiling: int, hist: list[dict]) -> list[str]:
        return _check_ratchet_ledger({"inert": ceiling, "unaudited": 0}, hist + [UNAUDITED], keys)

    #: (name, ceiling, inert history, substring the rejection MUST contain).
    #: `None` means the case must be accepted.
    cases: list[tuple[str, int, list[dict], str | None]] = [
        ("a ceiling edited on its own", 25, [opens, rise], "may be edited on its own"),
        ("a rise whose reason is a label", 19, [opens, {**rise, "reason": "cleanup"}], "not a label"),
        ("a rise naming a key that is not inert", 19, [opens, {**rise, "keys": ["k.live"]}], "but it is recorded"),
        ("a rise naming no key at all", 19, [opens, {**rise, "keys": []}], "needs `keys` naming"),
        ("a rise naming a key that does not exist", 19, [opens, {**rise, "keys": ["k.nope"]}], "not in this manifest"),
        ("a deleted entry, leaving a broken chain", 19, [rise], "must have `from: null`"),
        ("a gap between two entries", 26, [opens, rise, {**rise, "from": 25, "to": 26}], "must chain"),
        ("a missing ledger", 19, [], "no entry for 'inert'"),
        ("a malformed date", 19, [opens, {**rise, "date": "10/09/2026"}], "must be YYYY-MM-DD"),
        # A FALL, deliberately: on a RISE the length rule fires too, and its
        # message CONTAINS "needs a `reason`" — the substring would then match
        # the wrong rule and the case would pass with this one disabled. Found
        # by disabling each rule in turn and checking this function goes red.
        (
            "an entry with no reason",
            18,
            [opens, rise, {"status": "inert", "from": 19, "to": 18, "date": "2026-09-10", "reason": ""}],
            "every entry needs a `reason`",
        ),
        ("the ledger as it stands", 19, [opens, rise], None),
        (
            "tightening the ceiling after wiring a key",
            18,
            [opens, rise, {"status": "inert", "from": 19, "to": 18, "date": "2026-09-10", "reason": "wired"}],
            None,
        ),
        # The ledger records the PAST. A key that rose to `inert` and was later
        # wired is named by two entries, and the earlier one must not go red for
        # describing what was true when it was written — otherwise fixing a key
        # breaks the ledger, which is the direction the ratchet encourages.
        (
            "a superseded rise, its key since wired",
            18,
            [
                opens,
                {**rise, "keys": ["k.live"]},
                {
                    "status": "inert",
                    "from": 19,
                    "to": 18,
                    "date": "2026-09-11",
                    "keys": ["k.live"],
                    "reason": "wired",
                },
            ],
            None,
        ),
    ]

    failures: list[str] = []
    for name, ceiling, hist, expected in cases:
        found = check(ceiling, hist)
        if expected is None:
            if found:
                failures.append(f"self-test: the ledger check rejected {name}: {found}")
        elif not found:
            failures.append(f"self-test: the ledger check ACCEPTED {name}")
        elif not any(expected in problem for problem in found):
            # Rejected, but by a different rule — the case proves nothing about
            # the one it is named for. This is what made the first draft green
            # while a rule was disabled.
            failures.append(
                f"self-test: {name} was rejected, but not for its own reason "
                f"({expected!r} absent): {found}"
            )
    return failures


@contextlib.contextmanager
def _recording_config_sets(config_type: type) -> "Iterator[set[str]]":
    """Record every dot path a probe puts into a ``Config``.

    Requirement 2 of this file says a probe must "set the key away from its
    default, observe something **outside** `Config` change". Only the second
    half was ever enforced, and the first is the load-bearing one: a probe that
    reaches the behaviour by some other door proves the behaviour exists, not
    that the CONFIG KEY reaches it.

    That is not hypothetical. `acl.default_effect`'s probe constructed
    `ACL(rules=[], default_effect="allow")` directly — never touching `Config` —
    and passed, while no SDK contains a single `config.get("acl.default_effect")`
    reader: the ACL's effect is read from the ACL FILE (`data.get(
    "default_effect", "deny")`). A key nothing reads was recorded as `live` by
    the very guard written to find keys nothing reads.

    Both ways of putting a key into a configuration count, because both are
    ways an operator does it: `Config.set(key, …)`, and declaring it in the
    document a `Config` is constructed from. Watching only `set` rejected a
    probe that built `Config({"obs": {"redaction": {...}}})` — the shape closest
    to a real `apcore.yaml` — which would have pushed probes toward the less
    representative spelling to satisfy the checker.
    """
    touched: set[str] = set()

    def walk(node: object, prefix: str = "") -> None:
        if not isinstance(node, dict):
            return
        for key, value in node.items():
            path = f"{prefix}.{key}" if prefix else str(key)
            touched.add(path)
            walk(value, path)

    original_set = config_type.set
    original_init = config_type.__init__

    def recording_set(self: object, key: str, value: object = None, **kwargs: object) -> object:
        if isinstance(key, str):
            touched.add(key)
        return original_set(self, key, value, **kwargs)  # type: ignore[arg-type]

    def recording_init(self: object, *args: object, **kwargs: object) -> None:
        for candidate in (*args, *kwargs.values()):
            walk(candidate)
        original_init(self, *args, **kwargs)  # type: ignore[arg-type]

    config_type.set = recording_set  # type: ignore[method-assign]
    config_type.__init__ = recording_init  # type: ignore[method-assign]
    try:
        yield touched
    finally:
        config_type.set = original_set  # type: ignore[method-assign]
        config_type.__init__ = original_init  # type: ignore[method-assign]


def governance_keys(kit_root: Path) -> set[str]:
    fixture = kit_root / "conformance" / "config" / "config_key_governance.json"
    doc = json.loads(fixture.read_text(encoding="utf-8"))

    def walk(node: object) -> list[str]:
        found: list[str] = []
        if isinstance(node, dict):
            for k, v in node.items():
                if k in ("allowed_keys", "keys", "allowed") and isinstance(v, list):
                    found.extend(x for x in v if isinstance(x, str))
                else:
                    found.extend(walk(v))
        elif isinstance(node, list):
            for item in node:
                found.extend(walk(item))
        return found

    return set(walk(doc))


# ---------------------------------------------------------------------------
# Unknown namespaces (D-69, spec §9.6.3)
# ---------------------------------------------------------------------------


@probe("_config.allow_unknown")
def _config_allow_unknown() -> str | None:
    """Both halves of §9.6.3's `strict: false` row, which were BOTH inert.

    `false` must drop the namespace (it was stored), and `true` must warn (it
    said nothing). A probe checking only one leaves the row half true.
    """
    import logging
    import tempfile
    import warnings
    from pathlib import Path

    import yaml

    from apcore_kit.config import Config

    class _Collect(logging.Handler):
        def __init__(self) -> None:
            super().__init__(logging.DEBUG)
            self.lines: list[str] = []

        def emit(self, record: logging.LogRecord) -> None:
            self.lines.append(record.getMessage())

    def load(allow: bool) -> tuple[object, list[str]]:
        path = Path(tempfile.mkdtemp()) / "apcore.yaml"
        path.write_text(
            yaml.safe_dump({
                "apcore": {"version": "1.0", "project": {"name": "probe"}},
                "_config": {"strict": False, "allow_unknown": allow},
                "billing": {"x": 1},
            }),
            encoding="utf-8",
        )
        handler = _Collect()
        root = logging.getLogger()
        root.addHandler(handler)
        previous = root.level
        root.setLevel(logging.DEBUG)
        try:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", DeprecationWarning)
                config = Config.load(str(path))
        finally:
            root.removeHandler(handler)
            root.setLevel(previous)
        return config.get("billing.x"), handler.lines

    stored, warned = load(True)
    if stored != 1:
        return "allow_unknown=true did not store the unregistered namespace"
    if not any("billing" in line and "registered" in line for line in warned):
        return "allow_unknown=true stored the namespace and logged no warning (§9.6.3)"

    dropped, _ = load(False)
    if dropped is not None:
        return f"allow_unknown=false left the namespace readable; get() answered {dropped!r}"
    return None


# ---------------------------------------------------------------------------
# Multi-root discovery (D-70, spec §9.1.1)
# ---------------------------------------------------------------------------


@probe("extensions.roots")
def _extensions_roots() -> str | None:
    """Both element shapes, and the NAMESPACE half the key exists for.

    Two roots deriving the same unprefixed ID: without the prefix they collide,
    so this cannot pass on an implementation that reads the paths and drops the
    namespaces — which is what apcore-rust did.
    """
    import logging
    import os
    import tempfile
    import warnings
    from pathlib import Path

    import yaml

    from apcore_kit.config import Config
    from apcore_kit.toolkit import create_discovery_registry

    module_src = (
        "from pydantic import BaseModel\n\n\n"
        "class In(BaseModel):\n    pass\n\n\n"
        "class Out(BaseModel):\n    ok: bool\n\n\n"
        "class Mod:\n"
        "    input_schema = In\n"
        "    output_schema = Out\n"
        '    description = "Discoverable probe module."\n\n'
        "    def execute(self, inputs, context):\n        return {'ok': True}\n"
    )

    def discover(extensions: dict) -> set[str]:
        root = Path(tempfile.mkdtemp())
        for name in ("alpha", "beta"):
            leaf = root / name / "executor" / "svc"
            leaf.mkdir(parents=True)
            (leaf / "mod.py").write_text(module_src, encoding="utf-8")
        (root / "apcore.yaml").write_text(
            yaml.safe_dump({"version": "1.0", "project": {"name": "probe"},
                            "extensions": extensions}),
            encoding="utf-8",
        )
        cwd = os.getcwd()
        os.chdir(root)
        previous = logging.getLogger().manager.disable
        logging.disable(logging.CRITICAL)
        try:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", DeprecationWarning)
                config = Config.load(str(root / "apcore.yaml"))
            registry = create_discovery_registry(config=config)
            return set(registry.module_ids)
        finally:
            logging.disable(previous)
            os.chdir(cwd)

    single = discover({"root": "./alpha"})
    if single != {"executor.svc.mod"}:
        return f"the probe tree did not discover its module; got {sorted(single)}"

    strings = discover({"roots": ["./alpha", "./beta"]})
    if strings != {"alpha.executor.svc.mod", "beta.executor.svc.mod"}:
        return f"string entries did not derive namespaces; got {sorted(strings)}"

    objects = discover(
        {"roots": [{"root": "./alpha", "namespace": "aa"},
                   {"root": "./beta", "namespace": "bb"}]}
    )
    if objects != {"aa.executor.svc.mod", "bb.executor.svc.mod"}:
        return f"object entries did not apply their namespaces; got {sorted(objects)}"
    return None


# ---------------------------------------------------------------------------
# The ID map (D-71, spec §9.1.1)
# ---------------------------------------------------------------------------


@probe("id_map.overrides")
def _id_map_overrides() -> str | None:
    """The key must rename a DISCOVERED module, not merely load a file.

    Driven through `Registry.discover()`, because the mechanism was implemented
    in all three SDKs and the config key reached none of them: a probe that
    called `load_id_map` would have passed throughout.
    """
    import logging
    import os
    import tempfile
    import warnings
    from pathlib import Path

    import yaml

    from apcore_kit.config import Config
    from apcore_kit.toolkit import create_discovery_registry

    module_src = (
        "from pydantic import BaseModel\n\n\n"
        "class In(BaseModel):\n    pass\n\n\n"
        "class Out(BaseModel):\n    ok: bool\n\n\n"
        "class Mod:\n"
        "    input_schema = In\n"
        "    output_schema = Out\n"
        '    description = "Discoverable probe module."\n\n'
        "    def execute(self, inputs, context):\n        return {'ok': True}\n"
    )

    def discover(declare: bool) -> set[str]:
        root = Path(tempfile.mkdtemp())
        leaf = root / "ext" / "executor" / "orig"
        leaf.mkdir(parents=True)
        (leaf / "mod.py").write_text(module_src, encoding="utf-8")
        (root / "map.yaml").write_text(
            yaml.safe_dump(
                {"mappings": [{"file": "executor/orig/mod.py", "id": "executor.renamed.mod"}]}
            ),
            encoding="utf-8",
        )
        doc: dict = {
            "version": "1.0",
            "project": {"name": "probe"},
            "extensions": {"root": "./ext"},
        }
        if declare:
            doc["id_map"] = {"overrides": "./map.yaml"}
        (root / "apcore.yaml").write_text(yaml.safe_dump(doc), encoding="utf-8")
        cwd = os.getcwd()
        os.chdir(root)
        previous = logging.getLogger().manager.disable
        logging.disable(logging.CRITICAL)
        try:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", DeprecationWarning)
                config = Config.load(str(root / "apcore.yaml"))
            registry = create_discovery_registry(config=config)
            return set(registry.module_ids)
        finally:
            logging.disable(previous)
            os.chdir(cwd)

    undeclared = discover(False)
    if undeclared != {"executor.orig.mod"}:
        return f"the probe tree did not discover its module; got {sorted(undeclared)}"
    declared = discover(True)
    if declared != {"executor.renamed.mod"}:
        return f"id_map.overrides did not rename the discovered module; got {sorted(declared)}"
    return None


# ---------------------------------------------------------------------------
# The declarative pipeline (D-72, spec §5.16 requirements 6 and 7)
# ---------------------------------------------------------------------------


def _pipeline_startup_error(section: dict) -> str | None:
    """Observe how the fixed governed Kit App handles a declared pipeline edit."""
    from apcore_kit.app import create_app
    from apcore_kit.config import Config, PipelineConfigurationError

    doc = {"version": "1.0", "project": {"name": "probe"}, "pipeline": section}
    try:
        app = create_app(config=Config(doc), enable_runtime=False, enable_ops=False, enable_toolkit=False)
    except PipelineConfigurationError as exc:
        return str(exc)
    app.close()
    return None


@probe("pipeline.remove")
def _pipeline_remove() -> str | None:
    message = _pipeline_startup_error({"remove": ["output_validation"]})
    if "Cannot remove protected PEP step 'output_validation'" not in (message or ""):
        return f"pipeline.remove did not reject removing output validation: {message!r}"
    if _pipeline_startup_error({"remove": []}):
        return "pipeline.remove rejected an empty, no-op removal"
    return None


@probe("pipeline.configure")
def _pipeline_configure() -> str | None:
    message = _pipeline_startup_error({"configure": {"input_validation": {"ignore_errors": True}}})
    if "Cannot weaken protected PEP step 'input_validation'" not in (message or ""):
        return f"pipeline.configure did not reject weakening input validation: {message!r}"
    if _pipeline_startup_error({"configure": {}}):
        return "pipeline.configure rejected an empty, no-op configuration"
    return None


@probe("pipeline.steps")
def _pipeline_steps() -> str | None:
    """The governed host must reject unsupported edits rather than silently drop them."""
    from apcore_kit.config.pipeline import register_step_type, unregister_step_type

    class ProbeStep:
        name = "probe_inserted"
        description = "Probe step for the pipeline.steps consumer check."

        def __init__(self, _config: object = None) -> None:
            pass

        async def execute(self, state: object) -> object:
            return state

    register_step_type("probe_inserted", ProbeStep)
    try:
        message = _pipeline_startup_error({
            "steps": [{"name": "probe_inserted", "type": "probe_inserted", "after": "execute"}],
        })
    finally:
        unregister_step_type("probe_inserted")
    if "App uses the fixed governed pipeline" not in (message or ""):
        return f"pipeline.steps did not report unsupported custom App steps: {message!r}"
    if _pipeline_startup_error({"steps": []}):
        return "pipeline.steps rejected an empty, no-op step list"
    return None


@probe("extensions.ignore_patterns")
def _extensions_ignore_patterns() -> str | None:
    """A skip rule that fails open loads code the operator asked not to load."""
    import logging
    import os
    import tempfile
    import warnings
    from pathlib import Path

    import yaml

    from apcore_kit.config import Config
    from apcore_kit.toolkit import create_discovery_registry

    module_src = (
        "from pydantic import BaseModel\n\n\n"
        "class In(BaseModel):\n    pass\n\n\n"
        "class Out(BaseModel):\n    ok: bool\n\n\n"
        "class Mod:\n"
        "    input_schema = In\n"
        "    output_schema = Out\n"
        '    description = "Discoverable probe module."\n\n'
        "    def execute(self, inputs, context):\n        return {'ok': True}\n"
    )

    def discover(patterns: list[str] | None) -> set[str]:
        root = Path(tempfile.mkdtemp())
        for sub in ("kept", "skipped"):
            leaf = root / "ext" / "executor" / sub
            leaf.mkdir(parents=True)
            (leaf / "mod.py").write_text(module_src, encoding="utf-8")
        extensions: dict = {"root": "./ext"}
        if patterns is not None:
            extensions["ignore_patterns"] = patterns
        (root / "apcore.yaml").write_text(
            yaml.safe_dump(
                {"version": "1.0", "project": {"name": "probe"}, "extensions": extensions}
            ),
            encoding="utf-8",
        )
        cwd = os.getcwd()
        os.chdir(root)
        previous = logging.getLogger().manager.disable
        logging.disable(logging.CRITICAL)
        try:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", DeprecationWarning)
                config = Config.load(str(root / "apcore.yaml"))
            registry = create_discovery_registry(config=config)
            return set(registry.module_ids)
        finally:
            logging.disable(previous)
            os.chdir(cwd)

    unfiltered = discover(None)
    if not {m for m in unfiltered if "skipped" in m}:
        return "the probe tree registered no module under 'skipped'; the probe cannot measure"
    filtered = discover(["skipped"])
    still_there = {m for m in filtered if "skipped" in m}
    if still_there:
        return f"extensions.ignore_patterns: ['skipped'] still registered {sorted(still_there)}"
    if not {m for m in filtered if "kept" in m}:
        return "extensions.ignore_patterns: ['skipped'] also skipped the sibling it must keep"
    return None


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--sdk-root", default=str(HERE.parent), help="directory holding the sibling SDK checkouts")
    ap.add_argument("--kit-root", default=str(HERE.parent.parent / "apcore-kit"), help="apcore-kit checkout directory")
    ap.add_argument(
        "--self-test",
        action="store_true",
        help="check that the ratchet-ledger enforcement rejects each way around it",
    )
    args = ap.parse_args()

    if args.self_test:
        failures = _self_test_ratchet_ledger()
        for failure in failures:
            print(f"  {failure}", file=sys.stderr)
        print(f"ratchet-ledger self-test: {'FAILED' if failures else 'every bypass is rejected'}")
        return 1 if failures else 0

    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    entries: dict[str, dict] = manifest["keys"]
    ratchet: dict[str, int] = manifest["ratchet"]
    history: list[dict] = manifest.get("ratchet_history", [])
    kit_root = Path(args.kit_root).resolve()
    declared = governance_keys(kit_root)
    problems: list[str] = []

    # 1. Coverage, both directions.
    for key in sorted(declared - set(entries)):
        problems.append(
            f"{key}: declared in config_key_governance.json and absent from "
            f"config_key_consumers.json. A new configuration key must say what reads it, "
            f"or be recorded as inert with a reason — see apcore#118."
        )
    for key in sorted(set(entries) - declared):
        problems.append(f"{key}: listed here but no longer a declared configuration key")

    # 2. Shape, and probes.
    python_src = sdk_dir(Path(args.sdk_root).resolve(), "apcore-python") / "src"
    kit_src = kit_root / "python" / "src"
    have_python = python_src.is_dir() and kit_src.is_dir()
    if not python_src.is_dir():
        problems.append(f"Core probe checkout is missing at {python_src}; set --sdk-root")
    if not kit_src.is_dir():
        problems.append(f"Kit probe checkout is missing at {kit_src}; set --kit-root")
    if have_python:
        sys.path[:0] = [str(python_src), str(kit_src)]
        try:
            from apcore_kit.config import Config
        except ImportError as exc:
            problems.append(
                f"The Python SDK or Kit host checkout does not import: {exc}. "
                "Install the probe dependencies (pydantic, PyYAML, jsonschema)."
            )
            have_python = False

    for key, entry in sorted(entries.items()):
        status = entry.get("status")
        if status not in VALID_STATUSES:
            problems.append(f"{key}: status {status!r} is not one of {sorted(VALID_STATUSES)}")
            continue
        if status in ("inert", "partial") and not entry.get("reason"):
            problems.append(f"{key}: status {status!r} requires a `reason`")
        dep = entry.get("deprecation")
        if dep:
            if not dep.get("since") or not dep.get("removed_no_earlier_than"):
                problems.append(f"{key}: `deprecation` needs `since` and `removed_no_earlier_than`")
            name = dep.get("probe")
            if name and have_python:
                if name not in PROBES:
                    problems.append(f"{key}: deprecation probe {name!r} is not defined in this file")
                else:
                    try:
                        failure = PROBES[name]()
                    except Exception as exc:  # noqa: BLE001
                        failure = f"probe raised {type(exc).__name__}: {exc}"
                    if failure:
                        problems.append(f"{key}: deprecation probe {name!r} failed — {failure}")

        if status == "live":
            name = entry.get("probe")
            if not name:
                problems.append(f"{key}: status 'live' requires a `probe`")
                continue
            if name not in PROBES:
                problems.append(f"{key}: probe {name!r} is not defined in this file")
                continue
            if not have_python:
                continue
            try:
                with _recording_config_sets(Config) as touched:
                    failure = PROBES[name]()
            except Exception as exc:  # noqa: BLE001 — a probe that cannot run IS the finding
                failure = f"probe raised {type(exc).__name__}: {exc}"
            if failure:
                problems.append(f"{key}: probe {name!r} failed — {failure}")
            elif key not in touched:
                problems.append(
                    f"{key}: probe {name!r} passed WITHOUT ever putting {key!r} into a "
                    f"`Config` — neither through `Config.set` nor in a document it was "
                    f"constructed from — so it cannot show that the key reaches anything. It "
                    f"observed something outside `Config` change, which was the stated "
                    f"criterion and is not sufficient: `acl.default_effect`'s probe built "
                    f"`ACL(default_effect=...)` directly and passed for a config key NO SDK "
                    f"reads. Set the key and drive a path the library itself runs, or record "
                    f"the key as `partial`/`inert` with a reason."
                )

    # 3. The ratchet.
    counts = {s: sum(1 for e in entries.values() if e.get("status") == s) for s in VALID_STATUSES}
    for status in ("inert", "unaudited"):
        ceiling = ratchet.get(status)
        if ceiling is None:
            problems.append(f"ratchet: no ceiling recorded for {status!r}")
        elif counts[status] > ceiling:
            problems.append(
                f"ratchet: {counts[status]} keys are {status!r}, above the recorded ceiling of "
                f"{ceiling}. This number may fall and may not rise — lower the ceiling in "
                f"config_key_consumers.json when you fix one."
            )
    problems.extend(_check_ratchet_ledger(ratchet, history, entries))

    for p in problems:
        print(f"  {p}", file=sys.stderr)
    summary = ", ".join(f"{counts[s]} {s}" for s in ("live", "partial", "inert", "unaudited"))
    print(f"{len(declared)} declared configuration keys — {summary}")
    if not have_python:
        print("  (apcore-python not found under --sdk-root; probes were not executed)")
    if problems:
        print(f"{len(problems)} problem(s)", file=sys.stderr)
        return 1
    return 0


_register_deprecation_probe()


if __name__ == "__main__":
    raise SystemExit(main())
