"""Cross-language conformance tests driven by canonical JSON fixtures.

These tests validate behavior against shared fixtures from the apcore
protocol specification repo. All SDK implementations (Python, TypeScript,
Rust) consume the same fixtures to ensure cross-language consistency.

Fixture source: apcore/conformance/fixtures/*.json (single source of truth).

Fixture discovery order:
  1. $CONFORMANCE_SPEC_REPO env var (explicit override)
  2. Sibling ../apcore/ directory (standard workspace layout & CI)
"""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

import pytest

from conformance.canonical_fixtures import (
    dispatch_or_fail,
    expectation_keys,
    reject_unknown_expectations,
    spec_repo_env,
)

from apcore import AllowAllAuthorizer, NoopAuditSink
from apcore.context import Context, Identity
from apcore.errors import (
    CallDepthExceededError,
    CallFrequencyExceededError,
    CircularCallError,
    ErrorCodeCollisionError,
    ErrorCodeRegistry,
    InvalidInputError,
    ModuleError,
)
from apcore.schema.model import SchemaModelCompiler
from apcore.schema.validator import SchemaValidator
from apcore.utils.call_chain import guard_call_chain
from apcore.utils.normalize import normalize_to_canonical_id
from apcore.utils.pattern import match_glob, match_pattern
from apcore.version import VersionIncompatibleError, negotiate_version

# ---------------------------------------------------------------------------
# Fixture discovery — find the canonical apcore protocol spec repo
# ---------------------------------------------------------------------------

_APCORE_REPO_ENV = "CONFORMANCE_SPEC_REPO"


def _find_apcore_fixtures() -> Path:
    """Locate the canonical conformance fixtures directory.

    Search order:
    1. $CONFORMANCE_SPEC_REPO environment variable (with the legacy
       $APCORE_SPEC_REPO fallback owned by ``conformance.canonical_fixtures``)
    2. Sibling directory: ../apcore/ relative to the apcore-python repo root
    """
    # 1. Environment variable override
    env = spec_repo_env()
    if env:
        name, value = env
        fixtures = Path(value) / "conformance" / "fixtures"
        if fixtures.is_dir():
            return fixtures
        pytest.fail(
            f"${name}={value} does not contain conformance/fixtures/. "
            f"Ensure the apcore protocol spec repo is at that path."
        )

    # 2. Sibling directory (standard workspace layout & CI checkout)
    repo_root = Path(__file__).resolve().parent.parent  # apcore-python/
    monorepo = repo_root.parent / "conformance" / "fixtures"
    if monorepo.is_dir():
        return monorepo

    sibling = repo_root.parent / "apcore" / "conformance" / "fixtures"
    if sibling.is_dir():
        return sibling

    pytest.fail(
        "Cannot find apcore conformance fixtures.\n\n"
        "Fix one of:\n"
        f"  1. Set ${_APCORE_REPO_ENV} to the apcore spec repo path\n"
        f"  2. Clone apcore as a sibling: git clone <apcore-url> {repo_root.parent / 'apcore'}\n"
    )


FIXTURES_ROOT = _find_apcore_fixtures()
SCHEMAS_ROOT = FIXTURES_ROOT.parent.parent / "schemas"


def _load_schema(name: str) -> dict[str, Any]:
    """Load a JSON Schema file from the apcore spec repo's schemas/ directory."""
    path = SCHEMAS_ROOT / f"{name}.schema.json"
    if not path.exists():
        pytest.skip(f"Schema {name}.schema.json not found at {path}")
    with open(path) as f:
        return json.load(f)


def _load(name: str) -> dict[str, Any]:
    path = FIXTURES_ROOT / f"{name}.json"
    if not path.exists():
        pytest.skip(f"Fixture {name}.json not found at {path}")
    with open(path) as f:
        return json.load(f)


# ---------------------------------------------------------------------------
# Fixture-expectation helpers (apcore#92, apcore#93)
# ---------------------------------------------------------------------------
#
# ``expectation_keys`` / ``reject_unknown_expectations`` / ``dispatch_or_fail``
# were defined privately here for apcore#92 and moved to
# ``conformance.canonical_fixtures`` for apcore#93, so the per-fixture drivers
# under ``tests/conformance/``, ``tests/events/`` and ``tests/observability/``
# share ONE mechanism with this file rather than each growing a copy. The
# rationale — the five driver shapes that look like they check a fixture's
# declared value and do not — is documented there.
#
# The two names below stay local as thin aliases: they are used throughout this
# file and the underscore spelling marks them as test-internal.

_expectation_keys = expectation_keys
_reject_unknown_expectations = reject_unknown_expectations


def _exc_class_for(
    fixture: str,
    case_id: str,
    wire_code: str,
    mapping: dict[str, type[Exception]],
) -> type[Exception]:
    """Map a fixture's declared WIRE CODE to the SDK exception class carrying it.

    An unrecognised code is a hard failure, never a skipped branch: that is what
    turns a wrong fixture value into a passing test.
    """
    return dispatch_or_fail(fixture, case_id, wire_code, mapping, "error code")  # type: ignore[no-any-return]


def _assert_wire_code(exc: BaseException, wire_code: str, fixture: str, case_id: str) -> None:
    """Assert the raised error carries the fixture's wire code.

    Errors outside the ``ModuleError`` hierarchy carry no wire code — a fixture
    that declares ``PARSE_ERROR`` says so explicitly and maps to each SDK's
    idiomatic invalid-argument signal (Python ``ValueError``), so the class
    mapping is the whole contract there.
    """
    if not isinstance(exc, ModuleError):
        return
    assert exc.code == wire_code, (
        f"[{fixture} :: {case_id}] fixture declares error code {wire_code!r}, "
        f"but the raised {type(exc).__name__} carries {exc.code!r}"
    )


# ---------------------------------------------------------------------------
# Cleanup fixture — reset global registries between tests
# ---------------------------------------------------------------------------



# ---------------------------------------------------------------------------
# 1. Pattern Matching (A09)
# ---------------------------------------------------------------------------

_pattern_data = _load("pattern_matching")


@pytest.mark.parametrize(
    "case",
    _pattern_data["test_cases"],
    ids=[c["id"] for c in _pattern_data["test_cases"]],
)
def test_pattern_matching(case: dict[str, Any]) -> None:
    result = match_pattern(case["pattern"], case["value"])
    assert (
        result == case["expected"]
    ), f"match_pattern({case['pattern']!r}, {case['value']!r}) returned {result}, expected {case['expected']}"


# ---------------------------------------------------------------------------
# Glob matching — Algorithm A25, PROTOCOL_SPEC 9.2.3 (#116, #117)
#
# The matcher for every glob-dialect pattern-valued value EXCEPT module-ID
# matching: `bindings.pattern`, `obs.redaction.sensitive_keys` glob entries,
# event patterns, and `path_filter`. Kept distinct from `pattern_matching`
# (A08) above on purpose — 9.2.3 requirement 5 states why the two algorithms
# are separate, and a single shared fixture would hide it.
# ---------------------------------------------------------------------------

_glob_data = _load("glob_matching")


@pytest.mark.parametrize(
    "case",
    _glob_data["test_cases"],
    ids=[c["id"] for c in _glob_data["test_cases"]],
)
def test_glob_matching(case: dict[str, Any]) -> None:
    result = match_glob(case["pattern"], case["value"])
    assert result == case["expected"], (
        f"match_glob({case['pattern']!r}, {case['value']!r}) returned {result}, "
        f"expected {case['expected']} — {case.get('_why', '')}"
    )


def test_glob_matching_never_raises() -> None:
    """9.2.3 requirement 2: every string is a valid pattern, so there is no parse phase.

    Pinned separately from the cases above because the failure it guards is a
    RAISE, not a wrong boolean: `glob::Pattern` rejects `a[b` and `a**b`, and an
    implementation that adopted a validating matcher would fail here rather than
    silently at a user's control-plane request.
    """
    for pattern in ("a[b", "a**b", "[!", "{a,b}", "\\", "***", "[]", "?"):
        for value in ("", "a", "a[b", "executor.email.send"):
            match_glob(pattern, value)


# ---------------------------------------------------------------------------
# Error-recovery metadata (user_fixable policy resolved by error code)
# ---------------------------------------------------------------------------

_error_recovery_data = _load("error_recovery_metadata")


@pytest.mark.parametrize(
    "case",
    _error_recovery_data["test_cases"],
    ids=[c["id"] for c in _error_recovery_data["test_cases"]],
)
def test_error_recovery_user_fixable(case: dict[str, Any]) -> None:
    from apcore.errors import ModuleError

    err = ModuleError(code=case["code"], message="conformance check")
    assert (
        err.user_fixable == case["expected"]["user_fixable"]
    ), f"{case['code']}: user_fixable={err.user_fixable}, expected {case['expected']['user_fixable']}"


def test_error_recovery_fixture_matches_source() -> None:
    """The fixture's code->user_fixable map must match the _USER_FIXABLE_BY_CODE source of truth."""
    from apcore.errors import _USER_FIXABLE_BY_CODE

    fixture_map = {
        c["code"]: c["expected"]["user_fixable"]
        for c in _error_recovery_data["test_cases"]
        if c["expected"]["user_fixable"] is not None
    }
    assert fixture_map == _USER_FIXABLE_BY_CODE


# ---------------------------------------------------------------------------
# 3. ID Normalization (A02)
# ---------------------------------------------------------------------------

_normalize_data = _load("normalize_id")


@pytest.mark.parametrize(
    "case",
    _normalize_data["test_cases"],
    ids=[c["id"] for c in _normalize_data["test_cases"]],
)
def test_normalize_id(case: dict[str, Any]) -> None:
    if case.get("expected_error"):
        with pytest.raises(ValueError) as exc_info:
            normalize_to_canonical_id(case["local_id"], case["language"])
        assert f"Normalized ID '{case['expected_normalized']}'" in str(exc_info.value)
        return

    result = normalize_to_canonical_id(case["local_id"], case["language"])
    assert result == case["expected"], (
        f"normalize_to_canonical_id({case['local_id']!r}, {case['language']!r}) "
        f"returned {result!r}, expected {case['expected']!r}"
    )


# ---------------------------------------------------------------------------
# 4. Version Negotiation (A14)
# ---------------------------------------------------------------------------

_version_data = _load("version_negotiation")

#: Fixture WIRE CODE -> the exception class this SDK raises for it.
#:
#: This replaces ``if code == "VERSION_INCOMPATIBLE": ... else: raises(Exception)``.
#: The old ``else`` accepted any error at all — the weakest possible assertion —
#: so all three negative cases stayed green with their declared code mutated.
_VERSION_ERROR_MAP: dict[str, type[Exception]] = {
    "VERSION_INCOMPATIBLE": VersionIncompatibleError,
    # A14 parse failure has no wire code of its own: the fixture states that
    # each SDK signals it idiomatically (Python ValueError / TS Error /
    # Rust ParseError). VersionIncompatibleError is NOT a ValueError, so this
    # entry cannot be satisfied by the incompatibility path.
    "PARSE_ERROR": ValueError,
}


@pytest.mark.parametrize(
    "case",
    _version_data["test_cases"],
    ids=[c["id"] for c in _version_data["test_cases"]],
)
def test_version_negotiation(case: dict[str, Any]) -> None:
    _reject_unknown_expectations("version_negotiation", case, {"expected", "expected_error"})
    case_id = case["id"]
    expected_error = case.get("expected_error")

    if expected_error is not None:
        exc_class = _exc_class_for("version_negotiation", case_id, expected_error, _VERSION_ERROR_MAP)
        with pytest.raises(exc_class) as exc_info:
            negotiate_version(case["declared"], case["sdk"])
        _assert_wire_code(exc_info.value, expected_error, "version_negotiation", case_id)
    else:
        result = negotiate_version(case["declared"], case["sdk"])
        assert result == case["expected"], (
            f"negotiate_version({case['declared']!r}, {case['sdk']!r}) "
            f"returned {result!r}, expected {case['expected']!r}"
        )


# ---------------------------------------------------------------------------
# 5. Call Chain Safety (A20)
# ---------------------------------------------------------------------------

_CALL_CHAIN_ERROR_MAP: dict[str, type[Exception]] = {
    "CALL_DEPTH_EXCEEDED": CallDepthExceededError,
    "CIRCULAR_CALL": CircularCallError,
    "CALL_FREQUENCY_EXCEEDED": CallFrequencyExceededError,
    # Non-positive limit floor. Was "each SDK rejects with its idiomatic
    # invalid-argument signal" — a builtin ValueError here, a bare Error in
    # TypeScript — which no cross-language caller could catch. D-84
    # (spec v1.49.0) closed that: all three raise the typed apcore error, and
    # the fixture now pins the wire code directly rather than a case label.
    "GENERAL_INVALID_INPUT": InvalidInputError,
}

_call_chain_data = _load("call_chain")


@pytest.mark.parametrize(
    "case",
    _call_chain_data["test_cases"],
    ids=[c["id"] for c in _call_chain_data["test_cases"]],
)
def test_call_chain(case: dict[str, Any]) -> None:
    _reject_unknown_expectations("call_chain", case, {"expected", "expected_error"})
    case_id = case["id"]
    module_id = case["module_id"]
    kwargs: dict[str, Any] = {}
    if "max_call_depth" in case:
        kwargs["max_call_depth"] = case["max_call_depth"]
    if "max_module_repeat" in case:
        kwargs["max_module_repeat"] = case["max_module_repeat"]

    expected_error = case.get("expected_error")
    if expected_error is not None:
        exc_class = _exc_class_for("call_chain", case_id, expected_error, _CALL_CHAIN_ERROR_MAP)
        with pytest.raises(exc_class) as exc_info:
            guard_call_chain(module_id, case["call_chain"], **kwargs)
        _assert_wire_code(exc_info.value, expected_error, "call_chain", case_id)
        return

    if case.get("expected") != "ok":
        pytest.fail(
            f"[call_chain :: {case_id}] states expectation {case.get('expected')!r}, "
            f"which this driver does not recognise. Teach the driver, do not skip it."
        )

    # Positive case. "It did not raise" is not a post-condition: an
    # implementation that does nothing at all also does not raise. Assert what
    # is observably true after a guard that accepted the chain.
    chain = list(case["call_chain"])
    result = guard_call_chain(module_id, chain, **kwargs)
    assert result is None, f"[call_chain :: {case_id}] guard_call_chain signals by raising and returns nothing"
    assert (
        chain == case["call_chain"]
    ), f"[call_chain :: {case_id}] guard_call_chain MUST NOT mutate the caller's chain; it became {chain!r}"

    # Boundary probe: the guard accepted this chain because it is WITHIN the
    # limits, not because it inspects nothing. Re-run it with the one limit the
    # chain sits under tightened by one and require the matching rejection.
    # Skipped where the fixture's chain cannot be pushed over a legal limit
    # (empty_chain, single_element — max_* < 1 is itself invalid input).
    depth = len(chain)
    if depth >= 2:
        with pytest.raises(CallDepthExceededError):
            guard_call_chain(module_id, chain, **{**kwargs, "max_call_depth": depth - 1})
    repeats = chain.count(module_id)
    if repeats >= 2:
        with pytest.raises(CallFrequencyExceededError):
            guard_call_chain(module_id, chain, **{**kwargs, "max_module_repeat": repeats - 1})


# ---------------------------------------------------------------------------
# 6. Error Code Collision (A17)
# ---------------------------------------------------------------------------

_error_code_data = _load("error_codes")

#: Fixture WIRE CODE -> the exception class this SDK raises for it.
#:
#: ``expected_error`` is the wire code ``ERROR_CODE_COLLISION``. The driver used
#: to branch on ``if "expected_error" in case`` (the key existing) and assert the
#: Python class ``ErrorCodeCollisionError``, never comparing the two, so the
#: declared code could be anything at all and the suite stayed green.
_ERROR_CODE_ERROR_MAP: dict[str, type[Exception]] = {
    "ERROR_CODE_COLLISION": ErrorCodeCollisionError,
}


def _run_error_code_registrations(
    registry: ErrorCodeRegistry,
    case: dict[str, Any],
    *,
    observe: bool,
) -> None:
    """Replay a case's registration steps against *registry*.

    One shared body so the positive and negative branches drive exactly the same
    sequence — the negative branch only wraps it in ``pytest.raises``.

    With ``observe=True`` (the ``expected: "ok"`` path) each step also asserts
    its OBSERVABLE post-condition against ``registry.all_codes``: a registered
    code is queryable, an unregistered module's codes are gone. "register() did
    not raise" is satisfied by an implementation that does nothing at all, which
    is why those nine cases could not go red.
    """
    case_id = case["id"]
    action = case["action"]
    # Fixture-declared ownership, so the unregister post-condition never has to
    # reach into the registry's private state to learn what should have gone.
    owned: dict[str, set[str]] = {}

    def _register(module_id: str, code: str) -> None:
        registry.register(module_id, {code})
        owned.setdefault(module_id, set()).add(code)
        if observe:
            assert (
                code in registry.all_codes
            ), f"[error_codes :: {case_id}] {code!r} registered OK but is not queryable through registry.all_codes"

    def _unregister(module_id: str) -> None:
        released = owned.pop(module_id, set())
        registry.unregister(module_id)
        if observe:
            for code in sorted(released):
                assert code not in registry.all_codes, (
                    f"[error_codes :: {case_id}] unregister({module_id!r}) left {code!r} in "
                    f"registry.all_codes, so any later reuse proves nothing"
                )

    if action == "register":
        _register(case["module_id"], case["error_code"])
    elif action == "register_sequence":
        for step in case["steps"]:
            _register(step["module_id"], step["error_code"])
    elif action == "register_unregister_register":
        for step in case["steps"]:
            if step["action"] == "register":
                _register(step["module_id"], step["error_code"])
            elif step["action"] == "unregister":
                _unregister(step["module_id"])
            else:
                pytest.fail(
                    f"[error_codes :: {case_id}] unknown step action {step['action']!r}. "
                    f"Teach the driver, do not skip it."
                )
    else:
        pytest.fail(f"[error_codes :: {case_id}] unknown action {action!r}. Teach the driver, do not skip it.")


@pytest.mark.parametrize(
    "case",
    _error_code_data["test_cases"],
    ids=[c["id"] for c in _error_code_data["test_cases"]],
)
def test_error_codes(case: dict[str, Any]) -> None:
    _reject_unknown_expectations("error_codes", case, {"expected", "expected_error"})
    case_id = case["id"]
    registry = ErrorCodeRegistry()
    expected_error = case.get("expected_error")
    expected_ok = case.get("expected")

    if expected_error is not None and expected_ok is not None:
        pytest.fail(f"[error_codes :: {case_id}] states both expected_error and expected; pick one")

    if expected_error is not None:
        exc_class = _exc_class_for("error_codes", case_id, expected_error, _ERROR_CODE_ERROR_MAP)
        with pytest.raises(exc_class) as exc_info:
            _run_error_code_registrations(registry, case, observe=False)
        _assert_wire_code(exc_info.value, expected_error, "error_codes", case_id)
        return

    if expected_ok != "ok":
        pytest.fail(
            f"[error_codes :: {case_id}] states expectation {expected_ok!r}, which this "
            f"driver does not recognise. Teach the driver, do not skip it."
        )

    _run_error_code_registrations(registry, case, observe=True)


# ---------------------------------------------------------------------------
# 9. Context Serialization (§5.7)
# ---------------------------------------------------------------------------

_ctx_ser_data = _load("context_serialization")


def _build_context_from_fixture(input_data: dict[str, Any]) -> Context:
    """Build a Context from fixture input data."""
    identity = None
    if input_data.get("identity") is not None:
        id_data = input_data["identity"]
        identity = Identity(
            id=id_data["id"],
            type=id_data.get("type", "user"),
            roles=tuple(id_data.get("roles", ())),
            attrs=id_data.get("attrs", {}),
        )

    ctx = Context(
        trace_id=input_data.get("trace_id", ""),
        caller_id=input_data.get("caller_id"),
        call_chain=list(input_data.get("call_chain", [])),
        executor=None,
        identity=identity,
        redacted_inputs=input_data.get("redacted_inputs"),
        data=dict(input_data.get("data", {})),
        services=None,
        cancel_token=None,
    )
    return ctx


# Filter out sub_cases-style tests (handled separately)
_ctx_ser_standard = [c for c in _ctx_ser_data["test_cases"] if "sub_cases" not in c]
_ctx_ser_subcases = [c for c in _ctx_ser_data["test_cases"] if "sub_cases" in c]


@pytest.mark.parametrize(
    "case",
    _ctx_ser_standard,
    ids=[c["id"] for c in _ctx_ser_standard],
)
def test_context_serialization(case: dict[str, Any]) -> None:
    case_id = case["id"]
    input_data = case["input"]
    expected = case["expected"]

    if case_id == "deserialization_round_trip":
        # Deserialize from a serialized dict, verify specific fields
        ctx = Context.deserialize(input_data)
        assert ctx.trace_id == expected["trace_id"]
        assert ctx.caller_id == expected["caller_id"]
        assert ctx.call_chain == expected["call_chain"]
        if expected.get("identity_id") is not None:
            assert ctx.identity is not None
            assert ctx.identity.id == expected["identity_id"]
            assert ctx.identity.type == expected["identity_type"]
        assert expected["data_contains"] in ctx.data
        return

    if case_id == "unknown_context_version_warns_but_proceeds":
        # Should warn but succeed
        ctx = Context.deserialize(input_data)
        assert expected["should_succeed"] is True
        assert ctx.trace_id == expected["trace_id"]
        return

    if case_id == "redacted_inputs_serialized":
        # Build context with redacted_inputs, verify they appear in serialization
        ctx = _build_context_from_fixture(input_data)
        result = ctx.serialize()
        assert result["trace_id"] == expected["trace_id"]
        assert result.get("redacted_inputs") == expected["redacted_inputs"]
        return

    # Standard serialize test: build context → serialize → compare with expected
    ctx = _build_context_from_fixture(input_data)
    result = ctx.serialize()

    assert result["_context_version"] == expected["_context_version"]
    assert result["trace_id"] == expected["trace_id"]
    assert result["caller_id"] == expected["caller_id"]
    assert result["call_chain"] == expected["call_chain"]
    assert result["identity"] == expected["identity"]
    assert result["data"] == expected["data"]


@pytest.mark.parametrize(
    "sub",
    _ctx_ser_subcases[0]["sub_cases"] if _ctx_ser_subcases else [],
    ids=[s["expected_type"] for s in (_ctx_ser_subcases[0]["sub_cases"] if _ctx_ser_subcases else [])],
)
def test_context_identity_types_serialize(sub: dict[str, Any]) -> None:
    """Each identity type round-trips through serialize → deserialize."""
    id_data = sub["input_identity"]
    identity = Identity(
        id=id_data["id"],
        type=id_data["type"],
        roles=tuple(id_data.get("roles", ())),
        attrs=id_data.get("attrs", {}),
    )
    ctx = Context.create(identity=identity)
    serialized = ctx.serialize()
    assert serialized["identity"]["type"] == sub["expected_type"]

    restored = Context.deserialize(serialized)
    assert restored.identity is not None
    assert restored.identity.type == sub["expected_type"]


# ---------------------------------------------------------------------------
# 10. Schema Validation (S4.15)
# ---------------------------------------------------------------------------

_schema_val_data = _load("schema_validation")

# Cases that require features the Python SDK doesn't yet implement
_SCHEMA_XFAIL_IDS: set[str] = set()


@pytest.fixture(scope="module")
def _schema_tools() -> tuple[SchemaModelCompiler, SchemaValidator]:
    """Shared model compiler and validator for schema validation tests."""
    # `coerce_types=True` explicitly: this fixture's `expected_valid_coerce` half
    # documents the opt-in library-level coercing mode, which is NOT what the
    # module-invocation boundary does (TYPE_MAPPING §17.3 — that path never
    # coerces and is covered by schema_keyword_parity.json). Naming the mode here
    # keeps the assertion independent of the constructor default.
    return SchemaModelCompiler(), SchemaValidator(coerce_types=True)


@pytest.mark.parametrize(
    "case",
    _schema_val_data["test_cases"],
    ids=[c["id"] for c in _schema_val_data["test_cases"]],
)
def test_schema_validation(
    case: dict[str, Any],
    _schema_tools: tuple[SchemaModelCompiler, SchemaValidator],
) -> None:
    if case["id"] in _SCHEMA_XFAIL_IDS:
        pytest.xfail(f"Known gap: {case['id']}")

    loader, validator = _schema_tools
    schema = case["schema"]
    input_data = case["input"]

    # Empty schema with no properties — validator accepts any value (Draft 2020-12)
    if not schema.get("properties"):
        model = loader.generate_model(schema, f"Model_{case['id']}")
        result = validator.validate(input_data, model)
        assert result.valid == case.get("expected_valid", True)
        return

    model = loader.generate_model(schema, f"Model_{case['id']}")

    # Determine expected validity
    if "expected_valid" in case:
        expected_valid = case["expected_valid"]
    elif "expected_valid_strict" in case:
        # This validator was built with coerce_types=True, so it asserts the
        # `_coerce` half. The `_strict` half used to be selected on and then
        # never read (the branch tested one key and asserted a different one),
        # so the fixture's strict expectation was decoration — the same
        # named-but-unasserted shape as apcore#92. Both halves now reach an
        # assertion, each against a validator built in the matching mode.
        expected_valid = case["expected_valid_coerce"]
        strict_result = SchemaValidator(coerce_types=False).validate(input_data, model)
        assert strict_result.valid == case["expected_valid_strict"], (
            f"schema_validate({case['id']}, coerce_types=False) valid={strict_result.valid}, "
            f"expected={case['expected_valid_strict']}, errors={strict_result.errors}"
        )
    else:
        expected_valid = True

    result = validator.validate(input_data, model)
    assert (
        result.valid == expected_valid
    ), f"schema_validate({case['id']}) valid={result.valid}, expected={expected_valid}, errors={result.errors}"

    # `expected_coerced_value` pins what the value BECOMES, not merely that the
    # input was accepted. Validity alone cannot tell `"false"` -> False from
    # `"false"` -> True, and an implementation that coerces every non-empty
    # string to `True` passes both boolean cases on validity (apcore#95).
    if "expected_coerced_value" in case:
        coerced = validator.validate_input(input_data, model)
        prop_name = next(iter(case["schema"]["properties"]))
        actual = coerced[prop_name]
        expected_coerced = case["expected_coerced_value"]
        assert actual == expected_coerced and type(actual) is type(expected_coerced), (
            f"schema_validate({case['id']}, coerce_types=True) coerced {prop_name}="
            f"{actual!r} ({type(actual).__name__}), expected {expected_coerced!r} "
            f"({type(expected_coerced).__name__})"
        )

    # Verify error path when expected
    if not expected_valid and "expected_error_path" in case:
        error_paths = [e.path for e in result.errors]
        expected_path = case["expected_error_path"]
        assert expected_path in error_paths, f"Expected error at {expected_path!r}, got {error_paths}"


# ---------------------------------------------------------------------------
# 12. Stream Aggregation (deep merge)
# ---------------------------------------------------------------------------

_stream_agg_data = _load("stream_aggregation")


@pytest.mark.parametrize(
    "case",
    _stream_agg_data["test_cases"],
    ids=[c["id"] for c in _stream_agg_data["test_cases"]],
)
def test_stream_aggregation(case: dict[str, Any]) -> None:
    from apcore.executor import _deep_merge

    chunks = case["chunks"]
    if not chunks:
        # no chunks -> null/empty
        assert case["expected"] is None
        return
    accumulated: dict[str, Any] = {}
    for chunk in chunks:
        _deep_merge(accumulated, chunk)
    assert accumulated == case["expected"]


# ---------------------------------------------------------------------------
# Context.create trace_parent handling (PROTOCOL_SPEC §10.5)
# ---------------------------------------------------------------------------

from apcore.trace_context import TraceParent  # noqa: E402

_trace_parent_data = _load("context_trace_parent")


@pytest.mark.parametrize(
    "case",
    _trace_parent_data["test_cases"],
    ids=[c["id"] for c in _trace_parent_data["test_cases"]],
)
def test_context_create_trace_parent(case: dict[str, Any], caplog: pytest.LogCaptureFixture) -> None:
    import logging

    incoming = case["input"]["trace_parent_trace_id"]
    expected = case["expected"]

    if incoming is None:
        tp = None
    else:
        # Bypass TraceParent's own post-init guards so we can exercise
        # Context.create's defensive validation with every fixture input,
        # including those that a well-behaved TraceParent parser would
        # never emit (uppercase, wrong length, non-hex, empty).
        tp = TraceParent.__new__(TraceParent)
        object.__setattr__(tp, "version", "00")
        object.__setattr__(tp, "trace_id", incoming)
        object.__setattr__(tp, "parent_id", "0" * 15 + "1")
        object.__setattr__(tp, "trace_flags", "01")

    with caplog.at_level(logging.WARNING, logger="apcore.context"):
        ctx = Context.create(trace_parent=tp)

    # trace_id must always be a valid 32-char lowercase hex
    assert len(ctx.trace_id) == 32
    assert all(c in "0123456789abcdef" for c in ctx.trace_id)
    assert ctx.trace_id not in ("0" * 32, "f" * 32)

    if expected["regenerated"]:
        assert ctx.trace_id != incoming, f"Expected regeneration but kept {incoming!r}"
    else:
        assert ctx.trace_id == expected["trace_id"]

    warn_seen = any("Invalid trace_id format" in record.getMessage() for record in caplog.records)
    assert (
        warn_seen == expected["warn_logged"]
    ), f"warn_logged mismatch: expected {expected['warn_logged']}, got {warn_seen}"


# ---------------------------------------------------------------------------
# 15. Identity System (AC-014, AC-015)
# ---------------------------------------------------------------------------

_identity_data = _load("identity_system")


@pytest.mark.parametrize(
    "case",
    _identity_data["test_cases"],
    ids=[c["id"] for c in _identity_data["test_cases"]],
)
def test_identity_system(case: dict[str, Any]) -> None:
    _reject_unknown_expectations(
        "identity_system",
        case,
        {"expected", "expected_type", "expected_roles", "expected_attrs"},
    )
    identity = Identity(
        id=case["input_id"],
        type=case.get("input_type", "user"),
        roles=tuple(case["input_roles"]),
        attrs=case.get("input_attrs", {}),
    )

    if "expected_type" in case:
        assert (
            identity.type == case["expected_type"]
        ), f"Identity type: got {identity.type!r}, expected {case['expected_type']!r}"

    if "expected_roles" in case:
        assert (
            list(identity.roles) == case["expected_roles"]
        ), f"Identity roles: got {list(identity.roles)!r}, expected {case['expected_roles']!r}"

    if "expected_attrs" in case:
        assert (
            identity.attrs == case["expected_attrs"]
        ), f"Identity attrs: got {identity.attrs!r}, expected {case['expected_attrs']!r}"

    if "expected" in case:
        # Child-context propagation. `expected` used to be the prose string
        # "child.identity === parent.identity" — a sentence in a value slot, so
        # the driver hardcoded the comparison and the fixture value was
        # decoration. It is now four declared fields and every one is asserted.
        expected = case["expected"]
        known_fields = {
            "child_identity_id",
            "child_identity_type",
            "child_identity_roles",
            "child_identity_equals_parent",
        }
        unknown_fields = sorted(set(expected) - known_fields)
        assert not unknown_fields, (
            f"[identity_system :: {case['id']}] expected states field(s) {unknown_fields} "
            f"this driver does not read. Teach the driver, do not skip it."
        )

        ctx = Context.create(identity=identity)
        child_ctx = ctx.child(case["child_module_id"])
        assert child_ctx.identity is not None, "child context lost the parent identity entirely"
        assert (
            child_ctx.identity.id == expected["child_identity_id"]
        ), f"child identity id: {child_ctx.identity.id!r} != {expected['child_identity_id']!r}"
        assert (
            child_ctx.identity.type == expected["child_identity_type"]
        ), f"child identity type: {child_ctx.identity.type!r} != {expected['child_identity_type']!r}"
        assert (
            list(child_ctx.identity.roles) == expected["child_identity_roles"]
        ), f"child identity roles: {list(child_ctx.identity.roles)!r} != {expected['child_identity_roles']!r}"
        equals_parent = child_ctx.identity == ctx.identity
        assert equals_parent is expected["child_identity_equals_parent"], (
            f"child identity {child_ctx.identity!r} vs parent {ctx.identity!r}: "
            f"equality is {equals_parent}, fixture declares {expected['child_identity_equals_parent']}"
        )
        # Python-specific and stronger than the cross-language contract above:
        # Identity is immutable, so child() propagates the same object rather
        # than a copy. Kept from the pre-#92 driver, which asserted only this.
        assert child_ctx.identity is identity, "child context identity must be the parent identity object"


# ---------------------------------------------------------------------------
# 16. ModuleAnnotations Extra Round-Trip (spec §4.4)
# ---------------------------------------------------------------------------

_annotations_data = _load("annotations_extra_round_trip")

from dataclasses import asdict as _dataclasses_asdict  # noqa: E402
from apcore.module import ModuleAnnotations  # noqa: E402


@pytest.mark.parametrize(
    "case",
    _annotations_data["test_cases"],
    ids=[c["id"] for c in _annotations_data["test_cases"]],
)
def test_annotations_extra_round_trip(case: dict[str, Any]) -> None:
    case_id = case["id"]

    if "input_serialized" in case:
        # Deserialization-only cases (legacy flattened form)
        ann = ModuleAnnotations.from_dict(case["input_serialized"])

        if "expected_deserialized_extra" in case:
            assert ann.extra == case["expected_deserialized_extra"], (
                f"[{case_id}] extra after from_dict: got {ann.extra!r}, "
                f"expected {case['expected_deserialized_extra']!r}"
            )

        # D-115: the malformed-value cases assert that the REST survives, which
        # `expected_deserialized_extra` alone cannot say — an SDK that rejected
        # the whole descriptor never reaches the assertion, and one that dropped
        # everything would satisfy it.
        for field, want in case.get("expected_survivors", {}).items():
            assert (
                getattr(ann, field) == want
            ), f"[annotations_extra_round_trip :: {case_id}] {field}: got {getattr(ann, field)!r}, expected {want!r}"

        if "expected_reserialized" in case:
            serialized = _dataclasses_asdict(ann)
            # Normalize cache_key_fields from tuple to list for comparison
            if serialized.get("cache_key_fields") is None:
                serialized["cache_key_fields"] = None
            elif isinstance(serialized.get("cache_key_fields"), (tuple, list)):
                serialized["cache_key_fields"] = list(serialized["cache_key_fields"]) or None
            # Pilot field: see note in standard-case branch below.
            if "discoverable" not in case["expected_reserialized"]:
                serialized.pop("discoverable", None)
            assert serialized == case["expected_reserialized"], (
                f"[{case_id}] re-serialized annotations mismatch: "
                f"got {serialized!r}, expected {case['expected_reserialized']!r}"
            )
        return

    # Standard round-trip cases with "input"
    input_data = case["input"]
    ann = ModuleAnnotations.from_dict(input_data)

    if "expected_deserialized_extra" in case:
        assert (
            ann.extra == case["expected_deserialized_extra"]
        ), f"[{case_id}] extra after from_dict: got {ann.extra!r}, expected {case['expected_deserialized_extra']!r}"

    if "expected_serialized" in case:
        serialized = _dataclasses_asdict(ann)
        # Normalize cache_key_fields: tuple → list (or None when empty/None)
        ckf = serialized.get("cache_key_fields")
        if ckf is not None:
            serialized["cache_key_fields"] = list(ckf) if ckf else None
        expected = dict(case["expected_serialized"])
        # Pilot field: ``discoverable`` was added ahead of upstream RFC
        # acceptance (see CHANGELOG). Strip it from the serialized form when
        # the fixture predates the field so the cross-language conformance
        # check stays meaningful for every other key.
        if "discoverable" not in expected:
            serialized.pop("discoverable", None)
        assert (
            serialized == expected
        ), f"[{case_id}] serialized annotations mismatch: got {serialized!r}, expected {expected!r}"

    if "forbidden_root_keys" in case:
        serialized = _dataclasses_asdict(ann)
        for key in case["forbidden_root_keys"]:
            assert (
                key not in serialized
            ), f"[{case_id}] Producer MUST NOT emit top-level key {key!r}; got keys: {list(serialized.keys())}"


# ---------------------------------------------------------------------------
# 17. Approval Gate (Executor Step 5, A05)
# ---------------------------------------------------------------------------

import asyncio  # noqa: E402

from apcore.approval import ApprovalResult, InMemoryGovernedApprovalHandler  # noqa: E402
from apcore.builtin_steps import BuiltinApprovalGate  # noqa: E402
from apcore.errors import ApprovalDeniedError, ApprovalPendingError, ApprovalTimeoutError  # noqa: E402
from apcore.pipeline import PipelineContext  # noqa: E402
from apcore.policy import ExecutionPolicy  # noqa: E402

_approval_data = _load("approval_gate")

#: Fixture WIRE CODE -> the exception class this SDK raises for it.
#:
#: ``expected.http_status`` is deliberately NOT asserted: apcore-python exposes
#: no HTTP-status surface for error codes, and an assertion with nothing to
#: observe would be decoration. Recorded in apcore#92 as a cross-SDK gap.
_APPROVAL_GATE_ERROR_MAP: dict[str, type[Exception]] = {
    "APPROVAL_DENIED": ApprovalDeniedError,
    "APPROVAL_PENDING": ApprovalPendingError,
    "APPROVAL_TIMEOUT": ApprovalTimeoutError,
}


class _FixtureApprovalHandler:
    """Approval handler that returns a fixed result from the fixture."""

    def __init__(self, result_data: dict[str, Any]) -> None:
        self._result = ApprovalResult(
            status=result_data["status"],
            approved_by=result_data.get("approved_by"),
            reason=result_data.get("reason"),
            approval_id=result_data.get("approval_id"),
            metadata=result_data.get("metadata"),
        )
        self.called = False

    async def request_approval(self, request: Any) -> ApprovalResult:
        self.called = True
        return self._result

    async def check_approval(self, approval_id: str) -> ApprovalResult:
        self.called = True
        return self._result


class _FakeModule:
    """Minimal module stub for approval gate tests."""

    def __init__(self, requires_approval: bool) -> None:
        from apcore.module import ModuleAnnotations

        self.description = "fake"
        self.annotations = ModuleAnnotations(requires_approval=requires_approval)
        self.input_schema = None
        self.output_schema = None

    def execute(self, inputs: dict[str, Any], context: Any) -> dict[str, Any]:
        return {}


def _declared_requires_approval(case: dict[str, Any]) -> bool:
    """Resolve the case's declared approval requirement.

    Two shapes. The original cases carry a single ``module_requires_approval``
    boolean, which each SDK was free to satisfy from whichever governance source
    it preferred -- and that is precisely how an approval bypass survived this
    fixture: apcore-rust decided gate firing from the registry DESCRIPTOR while
    its test module left ``annotations()`` at the default, so all three SDKs
    passed the same case off two different sources of truth (D-96).

    The newer cases state ``governance_sources`` with the module and descriptor
    declarations SEPARATELY. apcore-python derives the descriptor from the
    module, so the two are not independently settable here; per D-96 the gate
    fires on the UNION of the sources an implementation has, and the union of
    what this SDK can express is ``module or descriptor``. That reaches the same
    expected outcome, which is exactly why the union costs this SDK nothing.
    """
    sources = case.get("governance_sources")
    if sources is None:
        return bool(case["module_requires_approval"])
    return bool(sources.get("module", False)) or bool(sources.get("descriptor", False))


@pytest.mark.parametrize(
    "case",
    _approval_data["test_cases"],
    ids=[c["id"] for c in _approval_data["test_cases"]],
)
def test_approval_gate(case: dict[str, Any]) -> None:
    handler: _FixtureApprovalHandler | None = None
    resume = case.get("resume", {})
    if case["approval_handler_configured"] and case["approval_result"] is not None:
        handler = _FixtureApprovalHandler(case["approval_result"])

    policy_data = case.get("execution_policy")
    policy = ExecutionPolicy.from_dict(policy_data) if policy_data is not None else None
    gate = BuiltinApprovalGate(handler=handler if case["approval_handler_configured"] else None, policy=policy)

    module = _FakeModule(requires_approval=_declared_requires_approval(case))
    ctx_obj = Context.create()

    pipe_ctx = PipelineContext(
        module_id="test.module",
        module=module,
        inputs={**resume["arguments"], "_approval_token": resume["credential"]} if resume else {},
        context=ctx_obj,
    )

    expected = case["expected"]

    if expected.get("error_code") == "APPROVAL_PENDING" or resume.get("scoped_handler"):
        from apcore.executor import Executor
        from apcore.registry import Registry

        class Issuer(InMemoryGovernedApprovalHandler):
            async def request_approval(self, request):
                assert handler is not None
                supplied = await handler.request_approval(request)
                if resume:
                    assert request.arguments == expected["resume_arguments"]
                    assert request.binding is not None
                    correlation = self.issue_grant(resume["credential"], request.binding)
                    return ApprovalResult("pending", audit_id=correlation)
                return supplied

        issuer = Issuer()
        registry = Registry()
        registry.register("test.module", module)
        with Executor(
            registry, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink(), governed_approval_handler=issuer
        ) as executor:
            with pytest.raises(ApprovalPendingError) as pending:
                executor.call("test.module", resume.get("arguments", {}))
            if resume:
                assert executor.call("test.module", pipe_ctx.inputs) == {}
                assert issuer.is_consumed(resume["credential"])
            else:
                assert pending.value.code == expected["error_code"]
                assert pending.value.approval_id is None
                assert expected["approval_id"] not in repr(pending.value.to_dict())
                assert pending.value.result.status == expected["result"]["status"]
                assert pending.value.result.metadata is None
        assert handler is not None and handler.called is expected["gate_invoked"]
        return

    async def _run() -> None:
        case_id = case["id"]
        outcome = expected["outcome"]
        if outcome == "proceed":
            result = await gate.execute(pipe_ctx)
            assert result.action == "continue", f"Expected gate to continue, got action={result.action!r}"
        elif outcome == "error":
            # Same audit as apcore#92: this used to dispatch on the expected
            # error code and fall through to `raises(Exception)`, which any
            # error at all satisfies. The code is now mapped, and an
            # unrecognised one is a hard failure.
            error_code = expected["error_code"]
            exc_class = _exc_class_for("approval_gate", case_id, error_code, _APPROVAL_GATE_ERROR_MAP)
            with pytest.raises(exc_class) as exc_info:
                await gate.execute(pipe_ctx)
            _assert_wire_code(exc_info.value, error_code, "approval_gate", case_id)
            if "approval_id" in expected:
                assert exc_info.value.approval_id == expected["approval_id"], (
                    f"[approval_gate :: {case_id}] approval_id: "
                    f"{exc_info.value.approval_id!r} != {expected['approval_id']!r}"
                )
            if "result" in expected:
                result = exc_info.value.result
                assert {key: getattr(result, key) for key in expected["result"]} == expected["result"]
        else:
            pytest.fail(f"[approval_gate :: {case_id}] unknown outcome {outcome!r}. Teach the driver, do not skip it.")

        gate_invoked = handler is not None and handler.called
        assert (
            gate_invoked == expected["gate_invoked"]
        ), f"gate_invoked: expected {expected['gate_invoked']}, got {gate_invoked}"

    asyncio.run(_run())


# ---------------------------------------------------------------------------
# 22. Core Schema Structure
# ---------------------------------------------------------------------------


def test_core_schema_structure() -> None:
    """Verify the in-memory Core module document schema stays canonical."""
    # module-schema.schema.json stays in Core; host configuration, ACL,
    # binding, and system-module schemas live in apcore-kit.
    s = _load_schema("module-schema")
    for key in ["module_id", "description", "input_schema", "output_schema"]:
        assert key in s["required"], f"module-schema: missing required key {key!r}"


# ---------------------------------------------------------------------------
# 23. Sensitive Keys Default (D-54 — canonical RedactionConfig.default list)
# ---------------------------------------------------------------------------

from apcore.utils.redaction import DEFAULT_SENSITIVE_KEYS, redact_sensitive  # noqa: E402

_sensitive_keys_data = _load("sensitive_keys_default")


@pytest.mark.parametrize(
    "case",
    _sensitive_keys_data["test_cases"],
    ids=[c["id"] for c in _sensitive_keys_data["test_cases"]],
)
def test_sensitive_keys_default(case: dict[str, Any]) -> None:
    """D-54 — RedactionConfig.default() and override semantics.

    Cases come in two flavours:

    * ``construction == "default"``:
      - When ``input``/``expected`` key maps are present, run
        :func:`redact_sensitive` with the canonical default list and
        verify the result matches.
      - When only ``expected.sensitive_keys`` is present, verify
        ``RedactionConfig.default().sensitive_keys`` equals the canonical
        16-entry list in the documented order.
    * ``construction == "override"``: build a config with the supplied
      ``override_sensitive_keys`` and verify the redaction matches.
    """
    construction = case["construction"]
    expected = case["expected"]

    if construction == "default":
        # Sub-case 1: assert canonical default list.
        if "sensitive_keys" in expected:
            keys = list(DEFAULT_SENSITIVE_KEYS)
            assert keys == expected["sensitive_keys"], (
                f"[{case['id']}] RedactionConfig.default().sensitive_keys mismatch\n"
                f"  got:      {keys!r}\n"
                f"  expected: {expected['sensitive_keys']!r}"
            )
            if "length" in expected:
                assert (
                    len(keys) == expected["length"]
                ), f"[{case['id']}] sensitive_keys length: got {len(keys)}, expected {expected['length']}"
            return

        # Sub-case 2: redact with default list and compare.
        result = redact_sensitive(case["input"], {})
        assert (
            result == expected
        ), f"[{case['id']}] redact_sensitive(default) mismatch\n  got:      {result!r}\n  expected: {expected!r}"
        return

    if construction == "override":
        override = case["override_sensitive_keys"]
        result = redact_sensitive(case["input"], {}, sensitive_keys=override)
        assert result == expected, (
            f"[{case['id']}] redact_sensitive(override={override!r}) mismatch\n"
            f"  got:      {result!r}\n"
            f"  expected: {expected!r}"
        )
        return

    pytest.fail(f"[{case['id']}] unknown construction kind {construction!r}")


# ---------------------------------------------------------------------------
# 24. Error Fingerprinting (Issue #43 §4 — dedup with normalization)
# ---------------------------------------------------------------------------

from apcore.perception import ErrorHistory  # noqa: E402

_error_fp_data = _load("error_fingerprinting")


def _push_error(
    history: ErrorHistory,
    error_code: str,
    caller_id: str,
    message: str,
    top_frame: str | None = None,
) -> None:
    """Record a synthetic error in ``history``.

    The canonical fingerprint is ``code:module_id:normalized_message`` and
    does NOT include any call-site / top-frame component. A fixture's
    ``top_frame`` hint therefore only affects the digest if it materially
    differs the message; we stamp it onto the message so fixture cases that
    intend distinct call sites remain distinct entries.
    """
    if top_frame is not None:
        message = f"{message} [@{top_frame}]"
    history.record(error_code, caller_id, message)


@pytest.mark.parametrize(
    "case",
    _error_fp_data["test_cases"],
    ids=[c["id"] for c in _error_fp_data["test_cases"]],
)
def test_error_fingerprinting(case: dict[str, Any]) -> None:
    """Verify ErrorHistory dedup and fingerprint behavior.

    The fingerprint normalizes UUIDs, ISO timestamps, hex IDs, and
    integers ≥ 4 digits — so two errors that differ only in those
    values MUST collapse into a single entry.  Different ``error_code``
    or different call-sites MUST yield distinct entries.
    """
    history = ErrorHistory()
    expected = case["expected"]

    for err_data in case["errors"]:
        _push_error(
            history,
            error_code=err_data["error_code"],
            caller_id=err_data["caller_id"],
            message=err_data["message"],
            top_frame=err_data.get("top_frame"),
        )

    all_entries = history.entries()
    fingerprints = {e.fingerprint for e in all_entries}

    assert len(all_entries) == expected["entry_count"], (
        f"[{case['id']}] entry_count: got {len(all_entries)}, "
        f"expected {expected['entry_count']}; entries={[(e.error_code, e.message, e.count) for e in all_entries]!r}"
    )
    assert (
        len(fingerprints) == expected["fingerprints_distinct"]
    ), f"[{case['id']}] fingerprints_distinct: got {len(fingerprints)}, expected {expected['fingerprints_distinct']}"

    if "first_entry_count" in expected:
        # Entries are returned newest-first by last_occurred; the
        # collapsed entry is the one with count > 1.  Pick the entry
        # with the highest count to match "first/dedup'd entry".
        top = max(all_entries, key=lambda e: e.count)
        assert (
            top.count == expected["first_entry_count"]
        ), f"[{case['id']}] first_entry_count: got {top.count}, expected {expected['first_entry_count']}"


# ---------------------------------------------------------------------------
# Context.create unified-signature contract (PROTOCOL_SPEC §"Contract: Context.create",
# §"Contract: Executor binding to Context", §"Contract: Distributed cancellation",
# §"Contract: global_deadline distributed semantics"; apcore Issue #66)
# ---------------------------------------------------------------------------

import inspect as _inspect  # noqa: E402

from apcore.cancel import CancelToken as _CancelToken  # noqa: E402
from apcore.errors import ContextBindingError as _ContextBindingError  # noqa: E402
from apcore.executor import Executor as _CtxCreateExecutor  # noqa: E402
from apcore.module import Module as _CtxCreateModule  # noqa: E402
from apcore.registry import Registry as _CtxCreateRegistry  # noqa: E402

_context_create_data = _load("context_create")


class _EchoModule(_CtxCreateModule):
    """Minimal module used by Context.create conformance scenarios."""

    description = "Echo module for Context.create conformance tests."
    input_schema = None
    output_schema = None

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return dict(inputs)


def _build_executor_with_echo(module_id: str = "test.echo") -> _CtxCreateExecutor:
    reg = _CtxCreateRegistry()
    reg.register(module_id, _EchoModule())
    return _CtxCreateExecutor(registry=reg, authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink())


def _assert_trace_id(trace_id: str, pattern: str) -> None:
    """Check a generated trace_id against the fixture's own ``trace_id_pattern``.

    This used to re-implement the pattern in Python ("len 32 and all lowercase
    hex"), which is the same shape as asserting a fixture against a copy of
    itself: the fixture could change its pattern and this would never notice.
    """
    assert re.match(pattern, trace_id), f"trace_id {trace_id!r} does not match {pattern!r}"


@pytest.mark.parametrize(
    "case",
    _context_create_data["test_cases"],
    ids=[c["id"] for c in _context_create_data["test_cases"]],
)
def test_context_create_unified_signature(case: dict[str, Any]) -> None:
    """Conformance harness for context_create.json — exercises every scenario
    defined in the cross-language fixture (Issue #66).

    Every branch reads its verdict out of ``case["expected"]`` and compares it
    against something observed on the SDK. A key in ``expected`` that this
    driver does not read asserts nothing at all (that is what let
    ``wrapped_in`` sit in a fixture while two SDKs dropped the behaviour it
    named), so the comparisons below are deliberately written as
    ``observed is expected[...]`` rather than as bare literals.
    """
    case_id = case["id"]
    expected = case.get("expected", {})

    if case_id == "create_minimal_all_defaults":
        ctx = Context.create()
        _assert_trace_id(ctx.trace_id, expected["trace_id_pattern"])
        assert ctx.identity == expected["identity"]
        assert ctx.executor == expected["executor"]
        assert ctx.cancel_token == expected["cancel_token"]
        assert ctx.services == expected["services"]
        assert ctx.global_deadline == expected["global_deadline"]
        assert ctx.caller_id == expected["caller_id"]
        assert ctx.call_chain == expected["call_chain"]
        assert (ctx.data == {}) is expected["data_empty"], f"data expected empty, got {ctx.data!r}"

    elif case_id == "create_with_identity_only":
        ident = Identity(
            id=case["input"]["identity"]["id"],
            type=case["input"]["identity"]["type"],
            roles=tuple(case["input"]["identity"]["roles"]),
        )
        ctx = Context.create(identity=ident)
        _assert_trace_id(ctx.trace_id, expected["trace_id_pattern"])
        assert ctx.identity is not None and ctx.identity.id == expected["identity_id"]
        assert ctx.executor == expected["executor"]
        assert ctx.cancel_token == expected["cancel_token"]

    elif case_id == "create_with_cancel_token":
        token = _CancelToken()
        ctx = Context.create(cancel_token=token)
        assert (ctx.cancel_token is not None) is expected[
            "cancel_token_bound"
        ], "cancel_token MUST be carried on the returned Context without post-hoc assignment"
        assert (ctx.cancel_token is token) is expected[
            "cancel_token_matches_input"
        ], "cancel_token must be the same instance passed in"
        assert ctx.executor == expected["executor_at_create_time"], "executor MUST NOT be bound at create() time"

    elif case_id == "create_with_global_deadline":
        ctx = Context.create(global_deadline=case["input"]["global_deadline"])
        assert ctx.global_deadline == expected["global_deadline"]
        assert ctx.executor == expected["executor"]

    elif case_id == "create_rejects_executor_input":
        # Conforming SDK: executor is not a parameter of Context.create.
        params = _inspect.signature(Context.create).parameters
        assert ("executor" not in params) is expected["executor_is_not_a_parameter"], (
            "Context.create MUST NOT accept an 'executor' parameter per PROTOCOL_SPEC "
            "§Contract: Context.create (Issue #66)."
        )

    elif case_id == "create_rejects_caller_id_input":
        params = _inspect.signature(Context.create).parameters
        assert ("caller_id" not in params) is expected["caller_id_is_not_a_parameter"], (
            "Context.create MUST NOT accept a 'caller_id' parameter per PROTOCOL_SPEC "
            "§Contract: Context.create (Issue #66)."
        )
        # And the field stays null on freshly created top-level contexts.
        ctx = Context.create()
        assert ctx.caller_id == expected["caller_id_after_create"]

    elif case_id == "executor_binds_on_first_call_local":
        module_id = case["input"]["call_module"]
        executor = _build_executor_with_echo(module_id)
        ctx = Context.create()
        assert ctx.executor == expected["executor_at_create_time"], "executor must be null immediately after create()"

        raised_binding_error = False
        call_succeeded = False
        failure: Exception | None = None
        try:
            executor.call(module_id, {"hello": "world"}, context=ctx)
            call_succeeded = True
        except _ContextBindingError as exc:
            raised_binding_error = True
            failure = exc
        except Exception as exc:  # reported through the assertions below
            failure = exc

        assert raised_binding_error is expected["raised_binding_error"], f"binding raised {failure!r}"
        assert call_succeeded is expected["call_succeeded"], f"first call did not complete: {failure!r}"
        # Stronger than the fixture requires: the fixture's `notes` make
        # post-call visibility of the binding on the caller's own reference
        # SDK-specific. Python does mutate the caller's Context, so hold it.
        assert ctx.executor is executor, "Executor MUST bind itself to ctx.executor before step 1"

    elif case_id == "executor_binds_idempotent_same_instance":
        executor = _build_executor_with_echo("test.echo")
        ctx = Context.create()
        bound_per_call: list[Any] = []
        raised_error = False
        try:
            for module_id in case["input"]["calls"]:
                executor.call(module_id, {}, context=ctx)
                bound_per_call.append(ctx.executor)
        except _ContextBindingError:
            raised_error = True

        rebind_noop = not raised_error and all(bound is bound_per_call[0] for bound in bound_per_call[1:])
        assert rebind_noop is expected["rebind_noop"], f"rebind must not raise or swap: {bound_per_call!r}"
        executor_identity_stable = bool(bound_per_call) and all(bound is executor for bound in bound_per_call)
        assert executor_identity_stable is expected["executor_identity_stable"], f"unstable: {bound_per_call!r}"
        assert raised_error is expected["raised_error"]

    elif case_id == "executor_rejects_cross_executor_rebind":
        # The fixture used to say `expected_one_of: [raise, silent_accept]`; a
        # driver cannot assert an alternation, so this branch hardcoded "raise"
        # and read the fixture only in a comment. The spec now makes the raise a
        # MUST and declares the WIRE CODE, so both declared fields are observed:
        # that it raised at all, and which code came out. `ContextBindingError`
        # is a class name two SDKs share and apcore-rust does not have.
        executor_a = _build_executor_with_echo("test.echo")
        executor_b = _build_executor_with_echo("test.echo")
        ctx = Context.create()
        executor_a.call("test.echo", {}, context=ctx)
        assert ctx.executor is executor_a
        raised_code: str | None = None
        try:
            executor_b.call("test.echo", {}, context=ctx)
        except ModuleError as exc:
            raised_code = exc.code
        assert (raised_code is not None) is expected[
            "raises"
        ], f"cross-executor rebind: raised={raised_code!r}, fixture declares raises={expected['raises']}"
        assert (
            raised_code == expected["error_code"]
        ), f"cross-executor rebind raised {raised_code!r}, fixture declares {expected['error_code']!r}"
        # The wire code is the contract; this pins the Python class that carries
        # it so a future refactor cannot quietly move the code onto another type.
        assert issubclass(_ContextBindingError, ModuleError)
        assert _ContextBindingError().code == expected["error_code"]

    elif case_id == "child_propagates_executor":
        executor = _build_executor_with_echo("test.echo")
        ctx = Context.create()
        if case["input"]["bind_executor"]:
            ctx.bind_executor(executor)
        target_module_id = case["input"]["create_child_module_id"]
        child = ctx.child(target_module_id)
        assert (child.executor is ctx.executor) is expected[
            "child_executor_matches_parent"
        ], f"child.executor {child.executor!r} does not match parent's {ctx.executor!r}"
        parent_chain_tip = ctx.call_chain[-1] if ctx.call_chain else None
        assert (child.caller_id == parent_chain_tip) is expected[
            "child_caller_id_from_parent_chain_tip"
        ], f"child.caller_id {child.caller_id!r} is not the parent chain tip {parent_chain_tip!r}"
        appends_target = child.call_chain == [*ctx.call_chain, target_module_id]
        assert appends_target is expected["child_call_chain_appends_target"], f"chain {child.call_chain!r}"

    elif case_id == "child_propagates_cancel_token":
        token = _CancelToken()
        ctx = Context.create(cancel_token=token)
        child = ctx.child(case["input"]["create_child_module_id"])
        assert (child.cancel_token is not None) is expected[
            "child_cancel_token_bound"
        ], "child MUST carry a cancel_token so deep modules observe cancellation"
        same_token = child.cancel_token is ctx.cancel_token and child.cancel_token is token
        assert same_token is expected["child_cancel_token_matches_parent"], f"token {child.cancel_token!r}"

    elif case_id == "deserialize_then_call_binds_local_executor":
        serialized = case["input"]["serialized_context"]
        restored = Context.deserialize(serialized)
        assert restored.executor == expected["executor_after_deserialize"]
        assert restored.cancel_token == expected["cancel_token_after_deserialize"]
        assert restored.services == expected["services_after_deserialize"]
        assert restored.global_deadline == expected["global_deadline_after_deserialize"]
        assert restored.caller_id == expected["caller_id_preserved"]
        # Now a local Executor receives the deserialized Context and binds itself.
        module_id = case["input"]["call_module"]
        executor = _build_executor_with_echo(module_id)
        executor.call(module_id, {}, context=restored)
        assert (restored.executor is executor) is expected[
            "executor_bound_on_first_call"
        ], "the receiving node's Executor MUST bind itself to a deserialized Context"

    elif case_id == "tracestate_carried_inside_traceparent":
        from apcore.trace_context import TraceParent as _TP

        tp_in = case["input"]["trace_parent"]
        tp = _TP(
            version="00",
            trace_id=tp_in["trace_id"],
            parent_id=tp_in["parent_id"],
            trace_flags=tp_in["trace_flags"],
            tracestate=tuple((v[0], v[1]) for v in tp_in["tracestate"]),
        )
        ctx = Context.create(trace_parent=tp)
        assert ctx.trace_id == expected["trace_id"]
        # tracestate rides inside TraceParent (no separate parameter) and is
        # carried through to the Context by the SDK's TraceParent plumbing.
        carried = ctx.data.get("_apcore.trace.state")
        tracestate_preserved = carried is not None and [list(pair) for pair in carried] == tp_in["tracestate"]
        assert (
            tracestate_preserved is expected["tracestate_preserved"]
        ), f"tracestate {carried!r} did not round-trip {tp_in['tracestate']!r}"
        params = _inspect.signature(Context.create).parameters
        assert ("tracestate" not in params) is expected[
            "no_separate_tracestate_parameter"
        ], "tracestate MUST live inside TraceParent — no separate Context.create parameter"

    elif case_id == "distributed_cancel_token_post_deserialize_null":
        # Negative invariant: cancel_token MUST NOT serialize. Drive it from a
        # LOCAL context that really holds a token, so the assertion observes
        # serialize() dropping it rather than a hand-written payload that never
        # had the field (which would pass on an SDK that serialized tokens).
        local = Context.create(cancel_token=_CancelToken())
        assert local.cancel_token is not None
        wire = local.serialize()
        restored = Context.deserialize(wire)
        assert (
            restored.cancel_token == expected["cancel_token_after_deserialize"]
        ), "cancel_token MUST be null after deserialization"
        on_wire = "cancel_token" in wire
        no_token_rode_across = (
            on_wire is case["input"]["serialized_context_includes_cancel_token_field"] and restored.cancel_token is None
        )
        assert (
            no_token_rode_across is expected["no_in_context_token_rides_across_processes"]
        ), f"serialize() must not put cancel_token on the wire; got keys {sorted(wire)!r}"

    elif case_id == "distributed_global_deadline_post_deserialize_null":
        # Same shape: start from a context that carries a global_deadline so the
        # serializer is the thing under test, not the fixture payload.
        local = Context.create(global_deadline=1234567890.5)
        assert local.global_deadline is not None
        wire = local.serialize()
        restored = Context.deserialize(wire)
        assert (
            restored.global_deadline == expected["global_deadline_after_deserialize"]
        ), "global_deadline MUST be null after deserialization"
        on_wire = "global_deadline" in wire
        no_remote_deadline = (
            on_wire is case["input"]["serialized_context_includes_global_deadline_field"]
            and restored.global_deadline is None
        )
        assert (
            no_remote_deadline is expected["no_remote_deadline_rides_via_global_deadline_field"]
        ), f"serialize() must not put global_deadline on the wire; got keys {sorted(wire)!r}"

    else:
        pytest.fail(f"Unknown context_create fixture case id: {case_id!r}")
