#!/usr/bin/env python3
"""Check conformance fixture profiles and report gaps in SDK driver coverage.

A conformance fixture exists to prove three implementations agree. One that only
two SDKs load is not doing that job — it is proving two implementations agree,
which is a different and much weaker claim, and it reads as covered in every
inventory and dashboard.

A fixture counts as DRIVEN by an SDK only when a test file in that SDK actually
loads it by name. Merely mentioning the fixture in a comment, or having a
hand-transcribed test that duplicates its cases, does not count: a hand copy
cannot notice when the canonical fixture gains a case.

    python3 conformance/check_driver_coverage.py [--sdk-root DIR] [--kit-root DIR] [--strict]

Missing or unknown fixture profiles always fail. Without --strict, driver gaps
are reported without failing, so the existing backlog does not
block unrelated work. With --strict it exits 1 on any gap — the setting to
switch on once the backlog is closed, so new fixtures cannot land undriven.
`--baseline` accepts the current gap set and fails only on NEW gaps, which is the
useful middle setting while the backlog is being worked down.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path

if __package__:
    from .sdk_layout import sdk_dir
else:
    from sdk_layout import sdk_dir

REPO = Path(__file__).resolve().parent.parent
FIXTURES = REPO / "conformance" / "fixtures"
BASELINE = REPO / "conformance" / "driver_coverage_baseline.json"
PROFILES = {"core", "config", "discovery", "system-modules", "events", "observability"}

SDKS = {
    "python": ("apcore-python", ("tests",), (".py",)),
    "typescript": ("apcore-typescript", ("tests",), (".ts",)),
    "rust": ("apcore-rust", ("tests",), (".rs",)),
}

# `tests/it.rs` is apcore-rust's aggregator — it only declares `mod` lines, so a
# name appearing there says nothing about whether the fixture is loaded.
IGNORED_FILES = {"it.rs"}


@dataclass(frozen=True)
class KitDriver:
    fixture: str
    test: str
    successor_cases: dict[str, str] = field(default_factory=dict)
    retired_cases: dict[str, str] = field(default_factory=dict)
    extra_tests: tuple[str, ...] = ()
    retained_core_cases: frozenset[str] = frozenset()


def migrated_drivers(
    layer: str, stem: str, *, python: str = "", typescript: str = "", rust: str = "",
    retired_cases: dict[str, str] | None = None, rust_extra_tests: tuple[str, ...] = (),
) -> dict[tuple[str, str], KitDriver]:
    fixture = f"conformance/{layer}/{stem}.json"
    return {
        (stem, sdk): KitDriver(
            fixture,
            f"{sdk}/tests/{test}",
            retired_cases=retired_cases or {},
            extra_tests=rust_extra_tests if sdk == "rust" else (),
        )
        for sdk, test in (("python", python), ("typescript", typescript), ("rust", rust))
        if test
    }


# Phase 3 keeps Core's archive while ownership moves per SDK. Kit successors
# must name the actual paired fixture, driver, and any changed case IDs.
SCHEMA_REDACTION_CASES = frozenset({
    "x_sensitive_inside_an_any_of_branch_is_redacted",
    "x_sensitive_in_any_branch_redacts_the_value_whichever_branch_it_matches",
    "x_sensitive_in_an_all_of_branch_is_redacted",
    "properties_declared_inside_a_branch_are_walked",
    "a_combinator_without_a_marker_stays_visible",
    "array_items_marked_inside_a_branch_are_redacted",
})
PERCEPTION_CASES = frozenset({
    "error_history_evicts_oldest_first", "error_fingerprint_dedup_same_error",
    "error_fingerprint_normalization", "fingerprint_different_errors_no_collision",
})
REDACTION_PATTERN_CASES = frozenset({"redaction_field_pattern_match", "redaction_value_pattern_match"})
CORE_CASE_SUCCESSORS = {
    "observability_hardening": {
        "perception_pure_memory": PERCEPTION_CASES,
        "schema_redaction": REDACTION_PATTERN_CASES,
    },
    "redaction_config": {"schema_redaction": SCHEMA_REDACTION_CASES},
}
# Ledger §7.4 rewrites these cases for Governed Assembly. A None destination
# identifies the legacy recovery behavior that retires with the RC bridge.
CORE_FIXTURE_REPLACEMENTS = {
    "middleware_on_error_recovery": ("audit_side_effect_semantics", {
        "after_middleware_runs_on_error": "audit_finalizes_before_on_error_hook",
        "no_recovery_when_middleware_returns_null": "audit_finalizes_before_on_error_hook",
        "no_recovery_on_success": "audit_finalizes_before_after_observer_and_preserves_output",
        "first_dict_wins_recovery": None,
    }),
}


KIT_DRIVERS = {
    **{
        ("middleware_hardening", sdk): KitDriver(
            fixture="conformance/runtime/middleware_hardening.json",
            test=driver,
            retired_cases={
                "async_detection_coroutine_function": "0.35 retires the editable MiddlewareManager and its middleware_lifecycle.json fixture.",
                "remove_clears_the_duplicate_identity_entry": "0.35 retires the editable MiddlewareManager and its middleware_lifecycle.json fixture.",
                "use_twice_still_warns_about_the_duplicate": "0.35 retires the editable MiddlewareManager and its middleware_lifecycle.json fixture.",
                "context_namespace_apcore_prefix": "Phase 3 ledger §7.4 retires context namespace hardening cases.",
                "context_namespace_ext_prefix": "Phase 3 ledger §7.4 retires context namespace hardening cases.",
                "context_namespace_violation": "Phase 3 ledger §7.4 retires context namespace hardening cases.",
                "tracing_noop_without_otel": "Phase 3 ledger §7.4 retires the bundled OpenTelemetry fallback.",
            },
        )
        for sdk, driver in (
            ("python", "python/tests/runtime/test_circuit_breaker_conformance.py"),
            ("rust", "rust/tests/runtime/middleware_hardening_conformance.rs"),
            ("typescript", "typescript/tests/runtime/middleware-hardening-conformance.test.ts"),
        )
    },
    ("pipeline_section_wiring", "python"): KitDriver(
        fixture="conformance/config/pipeline_section_wiring.json",
        test="python/tests/config/test_pipeline_section_wiring.py",
        successor_cases={
            "remove_takes_an_ordinary_step_out": "rejects_removal_of_output_validation",
            "remove_takes_a_security_step_out_and_warns": "rejects_removal_of_authorization",
            "configure_applies_a_field_without_reordering": "rejects_ignoring_input_validation_errors",
        },
    ),
    ("pipeline_section_wiring", "rust"): KitDriver(
        fixture="conformance/config/pipeline_section_wiring.json",
        test="rust/tests/config/pipeline_section_wiring.rs",
        successor_cases={
            "remove_takes_an_ordinary_step_out": "rejects_removal_of_output_validation",
            "remove_takes_a_security_step_out_and_warns": "rejects_removal_of_authorization",
            "configure_applies_a_field_without_reordering": "rejects_ignoring_input_validation_errors",
        },
    ),
    ("pipeline_section_wiring", "typescript"): KitDriver(
        fixture="conformance/config/pipeline_section_wiring.json",
        test="typescript/tests/config/pipeline-section-wiring-conformance.test.ts",
        successor_cases={
            "remove_takes_an_ordinary_step_out": "rejects_removal_of_output_validation",
            "remove_takes_a_security_step_out_and_warns": "rejects_removal_of_authorization",
            "configure_applies_a_field_without_reordering": "rejects_ignoring_input_validation_errors",
        },
    ),
    **migrated_drivers("config", "gate_step_configure",
        python="config/test_retired_pipeline_conformance.py",
        rust="config/pipeline_failfast_config.rs",
        typescript="config/gate-step-configure-conformance.test.ts"),
    **migrated_drivers("config", "pipeline_failfast_config",
        python="config/test_retired_pipeline_conformance.py",
        rust="config/pipeline_failfast_config.rs",
        typescript="config/pipeline-failfast-config-conformance.test.ts"),
    **migrated_drivers("config", "acl_agent_scoping",
        python="config/test_acl_evaluation_scoping.py", typescript="config/acl-decision-conformance.test.ts",
        rust="config/acl_evaluation.rs"),
    **migrated_drivers("config", "acl_argument_scoped_approval",
        python="config/test_acl_argument_scoped_approval.py",
        typescript="config/acl-argument-scoped-approval-conformance.test.ts",
        rust="config/acl_argument_scoped_approval.rs"),
    **migrated_drivers("config", "acl_audit_delivery",
        python="config/test_acl_audit_delivery.py", typescript="config/acl-audit-delivery-conformance.test.ts",
        rust="config/acl_audit_delivery.rs"),
    **migrated_drivers("config", "acl_effect_value_closure",
        python="config/test_acl_effect_value_closure.py", typescript="config/acl-closure-conformance.test.ts",
        rust="config/acl_effect_value_closure.rs"),
    **migrated_drivers("config", "acl_evaluation",
        python="config/test_acl_evaluation_scoping.py", typescript="config/acl-decision-conformance.test.ts",
        rust="config/acl_evaluation.rs"),
    **migrated_drivers("config", "acl_handler_error",
        python="config/test_acl_handler_error.py", typescript="config/acl-handler-error-conformance.test.ts",
        rust="config/acl_handler_error.rs"),
    **migrated_drivers("config", "acl_pattern_arity",
        python="config/test_acl_pattern_arity.py", typescript="config/acl-pattern-arity-conformance.test.ts",
        rust="config/acl_pattern_arity.rs"),
    **migrated_drivers("config", "acl_root_discovery",
        python="config/test_acl_root_discovery.py", typescript="config/acl-root-discovery-conformance.test.ts",
        rust="config/acl_root_discovery.rs"),
    **migrated_drivers("config", "acl_rule_key_closure",
        python="config/test_acl_rule_key_closure.py", typescript="config/acl-closure-conformance.test.ts",
        rust="config/acl_rule_key_closure.rs"),
    **{
        ("redaction_config", sdk): KitDriver(
            fixture="conformance/config/redaction_config.json",
            test=f"{sdk}/tests/config/{driver}",
            retained_core_cases=SCHEMA_REDACTION_CASES,
        )
        for sdk, driver in (
            ("python", "test_redaction_config.py"),
            ("typescript", "redaction-config-conformance.test.ts"),
            ("rust", "redaction_config.rs"),
        )
    },
    **migrated_drivers("config", "config_defaults",
        python="config/test_config_env_defaults.py",
        rust="config/config_defaults.rs",
        typescript="config/config-defaults-conformance.test.ts"),
    **migrated_drivers("config", "config_env",
        python="config/test_config_env_defaults.py",
        rust="config/config_env.rs",
        typescript="config/config-env-conformance.test.ts"),
    **migrated_drivers("config", "env_prefix_dispatch",
        python="config/test_config_env_defaults.py",
        rust="config/env_prefix_dispatch.rs",
        typescript="config/env-prefix-dispatch-conformance.test.ts"),
    **migrated_drivers("config", "config_key_governance",
        python="config/test_config_key_governance.py",
        rust="config/config_key_governance.rs",
        typescript="config/config-key-governance-conformance.test.ts"),
    **migrated_drivers("config", "allow_unknown_namespaces",
        python="config/test_allow_unknown_namespaces.py",
        rust="config/allow_unknown_namespaces.rs",
        typescript="config/conformance-allow-unknown-namespaces.test.ts"),
    **migrated_drivers("config", "config_path_typed_keys",
        python="config/test_config_path_typed_keys.py",
        typescript="config/conformance-config-path-typed-keys.test.ts",
        rust="host_layers.rs"),
    **migrated_drivers("config", "config_project_root",
        python="config/test_config_project_root.py", typescript="config/config-project-root-conformance.test.ts",
        rust="config/config_project_root.rs"),
    **migrated_drivers("config", "document_version_negotiation",
        python="config/test_document_version_negotiation.py", rust="config/document_version_negotiation.rs",
        typescript="config/document-version-negotiation-conformance.test.ts"),
    **migrated_drivers("toolkit/fixtures", "binding_errors",
        python="toolkit/test_migrated_binding_errors.py",
        typescript="toolkit/binding-errors-conformance.test.ts",
        rust="toolkit/binding_errors_conformance.rs"),
    **migrated_drivers("toolkit/fixtures", "binding_schema_ref_scope",
        typescript="toolkit/binding-schema-ref-scope-conformance.test.ts",
        python="toolkit/test_migrated_binding_schema_ref_scope.py",
        rust="toolkit/binding_schema_ref_scope_conformance.rs"),
    **migrated_drivers("toolkit/fixtures", "binding_file_validation",
        typescript="toolkit/binding-file-validation-conformance.test.ts",
        python="toolkit/test_migrated_binding_errors.py",
        rust="toolkit/binding_file_validation_conformance.rs"),
    **migrated_drivers("toolkit/fixtures", "bindings_dir_resolution",
        typescript="toolkit/bindings-dir-resolution-conformance.test.ts",
        python="toolkit/test_migrated_bindings_dir_resolution.py",
        rust="toolkit/bindings_dir_resolution_conformance.rs"),
    **migrated_drivers("toolkit/fixtures", "id_map_from_config",
        python="toolkit/test_migrated_id_map_from_config.py", rust="toolkit/id_map_from_config_conformance.rs",
        typescript="toolkit/id-map-from-config-conformance.test.ts"),
    **migrated_drivers("toolkit/fixtures", "multi_root_discovery",
        python="toolkit/test_migrated_multi_root_discovery.py", rust="toolkit/multi_root_discovery_conformance.rs",
        typescript="toolkit/multi-root-discovery-conformance.test.ts"),
    **migrated_drivers("toolkit/fixtures", "openai_strict_compat",
        typescript="toolkit/openai-strict-compat-conformance.test.ts",
        python="toolkit/test_migrated_openai_strict_compat.py",
        rust="toolkit/openai_strict_compat_conformance.rs"),
    **migrated_drivers("ops", "contextual_audit",
        python="ops/test_ops_layer.py", typescript="ops/ops-layer.test.ts", rust="host_layers.rs"),
    **migrated_drivers("runtime", "async_task_cancellation",
        python="runtime/test_async_task_cancellation_conformance.py",
        typescript="runtime/async-task-cancellation-conformance.test.ts",
        rust="runtime/async_task_cancellation_conformance.rs"),
    **migrated_drivers("runtime", "async_task_evolution",
        python="runtime/test_async_task_evolution_conformance.py",
        typescript="runtime/async-task-evolution-conformance.test.ts",
        rust="runtime/async_task_evolution_conformance.rs"),
    **migrated_drivers("runtime", "event_naming", python="runtime/test_migrated_event_naming.py",
        typescript="runtime/event-naming.test.ts", rust="runtime/event_naming_conformance.rs", rust_extra_tests=("rust/tests/host_layers.rs",)),
    **migrated_drivers("runtime", "event_delivery_semantics",
        python="runtime/test_event_delivery_conformance.py",
        typescript="runtime/event-delivery-semantics-conformance.test.ts", rust="runtime/event_delivery_conformance.rs",
        retired_cases={
            "declared_retry_policy_is_read_for_every_subscriber_type":
                "Ledger §7.4 retires factory-based external subscriber assertions",
            "nested_retry_block_wins_over_legacy_retry_count":
                "Ledger §7.4 retires factory-based external subscriber assertions",
        }),
    **{("observability_hardening", sdk): KitDriver(
        fixture="conformance/ops/prometheus_metrics.json",
        test=driver,
        retained_core_cases=PERCEPTION_CASES | REDACTION_PATTERN_CASES,
        retired_cases={
            "pluggable_store_default_inmemory": "Ledger §7.4 retires the storage abstraction.",
            "batch_processor_buffers_spans": "Ledger §7.4 retires the batch span processor.",
            "batch_processor_drops_on_full_queue": "Ledger §7.4 retires the batch span processor.",
        },
    ) for sdk, driver in (
        ("python", "python/tests/ops/test_ops_layer.py"),
        ("typescript", "typescript/tests/ops/prometheus-renderer.test.ts"),
        ("rust", "rust/tests/host_layers.rs"),
    )},
    **migrated_drivers("ops", "usage_exporter", python="ops/test_migrated_usage_exporter.py",
        typescript="ops/usage-exporter-conformance.test.ts", rust="usage_exporter_conformance.rs"),
    **migrated_drivers("ops", "reload_path_filter",
        python="ops/test_ops_layer.py", typescript="ops/ops-layer.test.ts", rust="host_layers.rs"),
    **migrated_drivers("ops", "system_modules_hardening",
        python="ops/test_system_modules_hardening.py", typescript="ops/system-modules-hardening-conformance.test.ts",
        rust="system_modules_hardening_conformance.rs", rust_extra_tests=("rust/tests/host_layers.rs",),
        retired_cases={
            "overrides_loaded_on_startup": "Ledger §7.4 retires disk-backed overrides",
            "overrides_persisted_on_update": "Ledger §7.4 retires disk-backed overrides",
            "reload_order_is_topological_not_alphabetical": "Ledger §7.4 retires dependency-graph ordering",
        }),
    **migrated_drivers("ops", "toggle_state_isolation",
        python="ops/test_ops_layer.py", typescript="ops/ops-layer.test.ts", rust="host_layers.rs"),
    **migrated_drivers("ops", "usage_contract",
        python="ops/test_migrated_usage_contract.py", typescript="ops/usage-contract-conformance.test.ts",
        rust="usage_contract_conformance.rs"),
}
RETIRED_DRIVERS = {
    **{("storage_backend", sdk): "Ledger §7.3 retires the storage backend abstraction."
       for sdk in SDKS},
    **{("multi_module_discovery", sdk):
       "0.35 migration ledger §7.3 retires automatic multi-class directory reflection."
       for sdk in ("python", "typescript")},
    **{("extension_point_lookup", sdk):
       "0.35 migration ledger §7.3 retires ExtensionManager." for sdk in SDKS},
    **{("tracing_from_config", sdk):
       "0.35 migration ledger §7.3 and §7.4 retire Core-built tracing configuration; the host supplies OpenTelemetry or AuditSink."
       for sdk in SDKS},
    **{("event_management_hardening", sdk):
       "0.35 migration ledger §7.3 retires SubscriberFactory and external event subscribers." for sdk in SDKS},
    **{("overrides_store", sdk):
       "0.35 migration ledger §7.3 retires disk-writing system-module overrides." for sdk in SDKS},
}

# Counting a driver by "does a test file name this fixture" has a hole both SDK
# agents independently walked into and refused: a file whose every test is
# xfail/ignore still names it, so an all-quarantined driver would flip the
# inventory to "covered" while proving nothing. These patterns let the report
# say so out loud. It stays a warning rather than a verdict because the counting
# is a heuristic — a wrong verdict would be worse than a loud caveat.
TEST_DECL = {
    ".py": re.compile(r"^\s*(?:async )?def test_", re.M),
    ".ts": re.compile(r"^\s*(?:it|test)(?:\.each\([^)]*\))?\s*\(", re.M),
    ".rs": re.compile(r"^\s*#\[(?:tokio::)?test(?:\([^)]*\))?\]", re.M),
}
# Anchored to line start: these markers are discussed in prose far more often
# than they are used, and a comment explaining why a case is quarantined must not
# itself count as a quarantine.
QUARANTINE = {
    ".py": re.compile(r"^\s*@pytest\.mark\.(?:xfail|skip)", re.M),
    ".ts": re.compile(r"^\s*(?:it|test|describe)\.(?:fails|skip|todo)\s*\(", re.M),
    ".rs": re.compile(r"^\s*#\[ignore", re.M),
}


def quarantine_ratio(path: Path) -> tuple[int, int]:
    """(quarantined, declared) for one driver file."""
    try:
        text = path.read_text()
    except (UnicodeDecodeError, OSError):
        return (0, 0)
    decl = TEST_DECL.get(path.suffix)
    quar = QUARANTINE.get(path.suffix)
    if not decl or not quar:
        return (0, 0)
    return (len(quar.findall(text)), len(decl.findall(text)))


# Naming a fixture is not loading it. A file that mentions the name in a string
# but never reads JSON is a hand-transcribed copy at best — and a hand copy cannot
# notice when the canonical fixture gains a case, which is the entire reason this
# check exists. So a hit must also sit in a file that reads a fixture, either
# directly or through a tests-local helper that does.
#
# This is still a STATIC approximation: it cannot prove the loaded fixture is the
# one named, only that the file is in the business of loading fixtures. The strong
# proof lives in the drivers themselves, as the `drives_every_fixture_case` guards
# that fail when the fixture gains a case the driver does not handle.
LOAD_PRIMITIVE = {
    ".py": re.compile(r"load_fixture|json\.load|open\("),
    ".ts": re.compile(r"loadFixture|readFileSync|JSON\.parse"),
    ".rs": re.compile(r"load_fixture|read_to_string|include_str!|serde_json::from_str"),
}
# A driver may delegate the read to a shared helper — apcore-python's
# tests/conformance/canonical_fixtures.py is the case that forced this. An import
# of a tests-local module is accepted as the delegation.
LOCAL_IMPORT = {
    ".py": re.compile(r"^\s*from\s+conformance[\w.]*\s+import|^\s*import\s+conformance", re.M),
    ".ts": re.compile(r"""^\s*import\s.*from\s+['"]\.{1,2}/""", re.M),
    ".rs": re.compile(r"^\s*(?:use\s+(?:crate|super)::|mod\s+)", re.M),
}


def loads_fixtures(text: str, suffix: str) -> bool:
    """Whether this file reads a fixture, directly or via a tests-local helper."""
    direct = LOAD_PRIMITIVE.get(suffix)
    delegated = LOCAL_IMPORT.get(suffix)
    if direct and direct.search(text):
        return True
    return bool(delegated and delegated.search(text))


def fixture_reference(stem: str) -> re.Pattern[str]:
    return re.compile(r"""["'](?:[^"'\n]*/)?{re}(?:\.json)?["']""".format(re=re.escape(stem)))


def validate_kit_driver(kit_root: Path, owner: KitDriver) -> Path:
    fixture = kit_root / owner.fixture
    for relative in (owner.test, *owner.extra_tests):
        test = kit_root / relative
        text = test.read_text(encoding="utf-8")
        if not fixture_reference(fixture.stem).search(text) or not loads_fixtures(text, test.suffix):
            raise ValueError(f"{test}: named Kit driver does not load {fixture.name}")
        quarantined, declared = quarantine_ratio(test)
        if not declared or quarantined >= declared:
            raise ValueError(f"{test}: named Kit driver has no active tests")
    return kit_root / owner.test


def fixture_case_ids(path: Path) -> set[str]:
    cases = json.loads(path.read_text(encoding="utf-8"))["test_cases"]
    ids = {case["id"] for case in cases}
    if len(cases) != len(ids):
        raise ValueError(f"{path}: duplicate case IDs")
    return ids


def paired_driver(core_fixture: Path, kit_root: Path, owner: KitDriver) -> Path:
    driver = validate_kit_driver(kit_root, owner)
    fixture = kit_root / owner.fixture
    original = fixture_case_ids(core_fixture)
    successor = fixture_case_ids(fixture)
    if unknown := owner.successor_cases.keys() - original:
        raise ValueError(f"{core_fixture.name}: unknown archived case IDs {sorted(unknown)}")
    if (owner.retired_cases.keys() - original or owner.retired_cases.keys() & owner.successor_cases.keys()
            or owner.retired_cases.keys() & successor or not all(owner.retired_cases.values())):
        raise ValueError(f"{core_fixture.name}: invalid or stale named case retirement")
    retained_core = owner.retained_core_cases
    if (retained_core - original or retained_core & successor
            or retained_core & owner.retired_cases.keys()
            or retained_core & owner.successor_cases.keys()):
        raise ValueError(f"{core_fixture.name}: invalid or stale retained Core cases")
    retained = original - owner.retired_cases.keys() - retained_core
    expected = {owner.successor_cases.get(case, case) for case in retained}
    if len(expected) != len(retained) or expected - successor:
        raise ValueError(f"{fixture}: case mapping must preserve all archived cases; missing {sorted(expected - successor)}")
    return driver


def retained_core_targets(stem: str, cases: frozenset[str]) -> dict[str, frozenset[str]]:
    targets = CORE_CASE_SUCCESSORS.get(stem, {stem: cases})
    if frozenset().union(*targets.values()) != cases:
        raise ValueError(f"{stem}.json: missing retained Core case destinations")
    return targets


def core_fixture_inventory() -> list[Path]:
    """Return active fixtures with Core drivers, including shared fixtures."""
    return sorted(
        path for path in FIXTURES.glob("*.json")
        if not all(
            (owner := KIT_DRIVERS.get((path.stem, sdk))) is not None and not owner.retained_core_cases
            for sdk in SDKS
        )
    )


def fixture_inventory(archive_root: Path | None) -> list[Path]:
    """Include archived inputs for moved or rewritten fixtures."""
    current = {path.stem: path for path in FIXTURES.glob("*.json")}
    for stem in sorted({name for name, _ in KIT_DRIVERS} - current.keys()):
        owners = [KIT_DRIVERS[(stem, sdk)] for sdk in SDKS if (stem, sdk) in KIT_DRIVERS]
        if any(owner.retained_core_cases and stem not in CORE_CASE_SUCCESSORS for owner in owners) or any(
            (stem, sdk) not in KIT_DRIVERS and (stem, sdk) not in RETIRED_DRIVERS for sdk in SDKS
        ):
            raise ValueError(f"{stem}.json: Core still owns cases or SDK drivers")
        if archive_root is None:
            raise ValueError(f"{stem}.json: pass --archive-root to verify the migrated fixture")
        path = archive_root / f"{stem}.json"
        if not path.is_file():
            raise ValueError(f"{path}: archived fixture is missing")
        current[stem] = path

    for stem, (target, cases) in CORE_FIXTURE_REPLACEMENTS.items():
        if stem not in current:
            if archive_root is None:
                raise ValueError(f"{stem}.json: pass --archive-root to verify the rewritten fixture")
            path = archive_root / f"{stem}.json"
            if not path.is_file():
                raise ValueError(f"{path}: archived fixture is missing")
            current[stem] = path
        original = fixture_case_ids(current[stem])
        if original != cases.keys():
            raise ValueError(f"{stem}.json: incomplete or stale case mapping {sorted(original ^ cases.keys())}")
        successors = {case for case in cases.values() if case is not None}
        if missing := successors - fixture_case_ids(FIXTURES / f"{target}.json"):
            raise ValueError(f"{target}.json: missing rewritten Core cases {sorted(missing)}")
    return [current[stem] for stem in sorted(current)]


def rewritten_fixture_target(path: Path) -> str | None:
    replacement = CORE_FIXTURE_REPLACEMENTS.get(path.stem)
    return replacement[0] if replacement is not None and path.parent != FIXTURES else None


def validate_retained_core_drivers(path: Path, sdk_root: Path, sdk: str, owner: KitDriver) -> None:
    original = {case["id"]: case for case in json.loads(path.read_text(encoding="utf-8"))["test_cases"]}
    repo, *_ = SDKS[sdk]
    for stem, cases in retained_core_targets(path.stem, owner.retained_core_cases).items():
        target = FIXTURES / f"{stem}.json"
        successors = {case["id"]: case for case in json.loads(target.read_text(encoding="utf-8"))["test_cases"]}
        for case_id in cases:
            if case_id not in successors or any(
                key not in successors[case_id] or successors[case_id][key] != value
                for key, value in original[case_id].items()
            ):
                raise ValueError(f"{target.name}: missing or changed retained Core case {case_id}")
        active = []
        for relative in drivers_for(sdk_root, sdk, stem):
            test = sdk_dir(sdk_root, repo) / relative
            quarantined, declared = quarantine_ratio(test)
            if declared > quarantined:
                active.append(test.read_text(encoding="utf-8"))
        combined = "\n".join(active)
        if any(not fixture_reference(case_id).search(combined) for case_id in cases):
            raise ValueError(f"{target.name}: missing retained Core cases in {sdk} drivers")


def drivers_for(sdk_root: Path, sdk: str, fixture_stem: str) -> list[str]:
    """Test files in `sdk` that load `<fixture_stem>.json` by name."""
    repo, test_dirs, suffixes = SDKS[sdk]
    base = sdk_dir(sdk_root, repo)
    if not base.is_dir():
        return []
    # Loaders name a fixture either with its extension (Python's
    # load_fixture("x.json"), Rust's join("x.json")) or as a bare stem the helper
    # completes (TypeScript's loadFixture('x')). Both are loads; a bare mention in
    # prose is not, hence the quote requirement.
    # Only ' and " delimit a string literal in these three languages. A backtick
    # is Markdown emphasis inside a docstring or doc-comment — counting it made
    # `overrides_store=` in an apcore-python docstring read as a load, which
    # inflated the coverage number this script exists to report honestly.
    pattern = fixture_reference(fixture_stem)
    hits: list[str] = []
    for test_dir in test_dirs:
        root = base / test_dir
        if not root.is_dir():
            continue
        for path in root.rglob("*"):
            if path.name in IGNORED_FILES or path.suffix not in suffixes:
                continue
            try:
                text = path.read_text()
            except (UnicodeDecodeError, OSError):
                continue
            if pattern.search(text) and loads_fixtures(text, path.suffix):
                hits.append(str(path.relative_to(base)))
    return sorted(hits)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--sdk-root", type=Path, default=REPO)
    ap.add_argument("--kit-root", type=Path, help="paired Kit checkout for migrated fixture drivers")
    ap.add_argument("--archive-root", type=Path, help="baseline fixture directory for files moved out of Core")
    ap.add_argument("--strict", action="store_true", help="exit 1 on any gap")
    ap.add_argument("--baseline", action="store_true",
                    help="exit 1 only on gaps not in driver_coverage_baseline.json")
    ap.add_argument("--write-baseline", action="store_true")
    ap.add_argument("--core-only", action="store_true", help="verify Core-owned coverage without Kit")
    args = ap.parse_args()
    if args.core_only and (args.kit_root is not None or args.archive_root is not None):
        ap.error("--core-only cannot be combined with --kit-root or --archive-root")

    try:
        fixtures = core_fixture_inventory() if args.core_only else fixture_inventory(args.archive_root)
    except (OSError, UnicodeError, ValueError, KeyError, TypeError) as exc:
        print(exc, file=sys.stderr)
        return 1
    invalid_profiles = []
    for path in fixtures:
        profile = json.loads(path.read_text(encoding="utf-8")).get("profile")
        if not isinstance(profile, str) or profile not in PROFILES:
            invalid_profiles.append(path.name)
    if invalid_profiles:
        for name in invalid_profiles:
            print(f"{name}: invalid or missing runtime profile", file=sys.stderr)
        return 1

    present = [s for s, (repo, *_) in SDKS.items() if sdk_dir(args.sdk_root, repo).is_dir()]
    if len(present) < 3:
        print(f"Need all three SDK checkouts under {args.sdk_root} "
              f"(found: {', '.join(present) or 'none'}) — skipping.")
        return 1 if args.core_only else 0

    gaps: dict[str, list[str]] = {}
    dispositions: list[str] = []
    vacuous: list[str] = []
    full = 0
    for path in fixtures:
        stem = path.stem
        missing = []
        for sdk, (repo, *_rest) in SDKS.items():
            identity = (stem, sdk)
            if target := rewritten_fixture_target(path):
                active = []
                for rel in drivers_for(args.sdk_root, sdk, target):
                    driver = sdk_dir(args.sdk_root, repo) / rel
                    quarantined, declared = quarantine_ratio(driver)
                    if declared > quarantined:
                        active.append(rel)
                if not active:
                    missing.append(sdk)
                dispositions.append(f"{stem} / {sdk}: rewritten in {target}.json ({', '.join(active) or 'no active driver'})")
                continue
            if reason := RETIRED_DRIVERS.get(identity):
                dispositions.append(f"{stem} / {sdk}: retired — {reason}")
                continue
            if not args.core_only and (owner := KIT_DRIVERS.get(identity)):
                if args.kit_root is None:
                    missing.append(sdk)
                    dispositions.append(f"{stem} / {sdk}: pass --kit-root to verify {owner.test}")
                    continue
                try:
                    driver = paired_driver(path, args.kit_root, owner)
                    if owner.retained_core_cases:
                        validate_retained_core_drivers(path, args.sdk_root, sdk, owner)
                except (OSError, UnicodeError, ValueError, KeyError, TypeError) as exc:
                    print(f"{stem} / {sdk}: {exc}", file=sys.stderr)
                    return 1
                if owner.retained_core_cases:
                    dispositions.append(
                        f"{stem} / {sdk}: driven by {driver} and "
                        f"{len(owner.retained_core_cases)} retained Core cases"
                    )
                else:
                    dispositions.append(f"{stem} / {sdk}: driven by {driver}")
                continue
            drivers = drivers_for(args.sdk_root, sdk, stem)
            if not drivers:
                missing.append(sdk)
            for rel in drivers:
                q, d = quarantine_ratio(sdk_dir(args.sdk_root, repo) / rel)
                if d and q >= d:
                    vacuous.append(f"{stem} / {sdk}: {rel} — {q} quarantine marker(s) "
                                   f"for {d} test(s); this may be counted as driven while "
                                   f"asserting nothing")
        if missing:
            gaps[stem] = missing
        else:
            full += 1

    total = len(fixtures)
    print(f"{total} fixtures — {full} cover their assigned SDKs, {len(gaps)} with gaps")

    for disposition in dispositions:
        print(f"  {disposition}")
    if vacuous:
        print("\n  possibly-vacuous drivers (every test quarantined):")
        for line in sorted(set(vacuous)):
            print(f"    {line}")

    if args.write_baseline:
        BASELINE.write_text(json.dumps(
            {"description":
                "Fixtures not yet driven by all three SDKs, accepted as a known backlog. "
                "check_driver_coverage.py --baseline fails on any gap NOT listed here, so the "
                "backlog can shrink without new gaps slipping in. Delete an entry when its "
                "driver lands; the list reaching empty is the signal to switch CI to --strict.",
             "gaps": {k: sorted(v) for k, v in sorted(gaps.items())}},
            indent=2) + "\n")
        print(f"wrote {BASELINE.relative_to(REPO)} with {len(gaps)} entries")
        return 0

    fixture_by_stem = {path.stem: path for path in fixtures}
    for stem, missing in sorted(gaps.items()):
        cases = len(json.loads(fixture_by_stem[stem].read_text()).get("test_cases", []))
        print(f"  {stem} ({cases} cases) — no driver in: {', '.join(missing)}")

    if args.strict and gaps:
        print(f"\n{len(gaps)} fixtures lack required SDK drivers.", file=sys.stderr)
        return 1

    if args.baseline:
        known = json.loads(BASELINE.read_text())["gaps"] if BASELINE.is_file() else {}
        new = {k: v for k, v in gaps.items() if sorted(v) != sorted(known.get(k, []))}
        closed = [k for k in known if k not in gaps]
        for stem in closed:
            print(f"  CLOSED   {stem} — now driven by all three; remove it from the baseline")
        if new:
            print(f"\n{len(new)} NEW coverage gap(s):", file=sys.stderr)
            for stem, missing in sorted(new.items()):
                was = known.get(stem)
                detail = f"was missing {', '.join(sorted(was))}" if was else "not in the baseline"
                print(f"  {stem}: missing {', '.join(sorted(missing))} ({detail})", file=sys.stderr)
            print("\nA fixture only two SDKs load proves two implementations agree, "
                  "not three.", file=sys.stderr)
            return 1
        if closed:
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
