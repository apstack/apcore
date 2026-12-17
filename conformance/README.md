# APCore Conformance Test Fixtures

Shared JSON fixtures for cross-language conformance testing. All SDK implementations **should** consume these fixtures to guarantee behavioral parity.

The shared bare-name canonicalization contract is covered by `canonicalize_name.json` (32 cases, protocol §2.2.1).

The [upstream Draft 2020-12 suite](upstream/README.md) also runs through the public module boundary in all three SDKs.

The closed `InvocationOutcome` conformance projection validated by SDK outcome tests is defined by [`schemas/invocation-outcome.schema.json`](../schemas/invocation-outcome.schema.json).

## Format

All Core fixture files use **JSON** format (`.json`). The YAML binding document `binding_yaml_canonical.yaml` moved to `apcore-kit` with the file-based binding loader.

SDK conformance runners load `.json` files with a JSON parser. Binding-loader tests in `apcore-kit` consume the YAML document directly; it is not a conformance test-case container.

Each JSON fixture declares its primary runtime `profile`. Use `core` for
in-memory SDK behavior and `config`, `discovery`, `system-modules`, `events`,
or `observability` for extension behavior. Some fixtures exercise cooperating
profiles during setup. Adapter wire projections are verified in [APCore Kit](https://github.com/apstack/apcore-kit).

> **Note for tooling authors:** Some ecosystem skill docs describe conformance fixtures as YAML; this is incorrect. The canonical format for all conformance test cases is JSON. The README is the authoritative format reference.

## Fixtures

| File | Algorithm | Description |
|------|-----------|-------------|
| `pattern_matching.json` | A08 | ACL / `match_modules` module-ID pattern matching (`*` only) |
| `glob_matching.json` | A25 | Portable glob matching for every other pattern-valued value (`*` and `?`) |
| `normalize_id.json` | A02 | Cross-language module ID normalization: preserves existing underscores and rejects leading underscores, non-ASCII input, and non-identifier characters without repair |
| `canonicalize_name.json` | §2.2.1 | Public bare-name canonicalization: ASCII separator repair, original-name retention, structured diagnostics, and the 192-character segment limit; distinct from A02 module-ID normalization |
| `id_conflict_reserved_words.json` | A02 | Reserved-word ID conflicts are detected on the FIRST SEGMENT only; later segments are unrestricted (spec §2.6 step 2, v1.26.0, #99) |
| `call_chain.json` | A20 | Call chain safety (depth, frequency, circularity) |
| `predispatch_audit_outcome.json` | 0.35 Core Contracts §3.4 | Pre-dispatch audit and terminal outcomes across cancellation, deadlines, and intent acknowledgement |
| `idempotency_key_ownership.json` | 0.35 Core Contracts §5.3 | Invocation-owned idempotency keys and explicit nested keys |
| `error_codes.json` | A17 | Error code registry collision detection; canonical 14 reserved prefixes + exact-framework-code rejection for one-off codes (sync A-D-006/A-D-007) |
| `version_negotiation.json` | A14 | SDK/module version compatibility |
| `error_serialization.json` | — | ModuleError serialization uses snake_case wire keys (sync A-D-008) |
| `invocation_error_projection.json` | 0.35 Core Contracts §3 | Nonempty, sanitized structured error messages with stable wire codes |
| `error_recovery_metadata.json` | — | Default AI error-recovery metadata (retryable, user_fixable) resolved per error code; user_fixable=true when caller can fix by changing input/config |
| `executor_trace_cancellation.json` | — | call_with_trace cancellation bypasses on_error chain (sync A-D-001, D-19/D-20) |
| `module_output_normalization.json` | §5.6 / §5.15.1 | Class and wrapped module results, streaming fallback, and native chunks expose plain JSON object data. Typed results preserve their serialized field names and values. |
| `context_serialization.json` | — | Cross-language Context serialize/deserialize round-trip |
| `durable_input.json` | [Opt-in durable input contract](../planning/atlas-durable-input/contract.md) | Cross-process request shape and owner, caller, deadline, and answer validation. |
| `artifact_reference.json` | [Opt-in artifact reference contract](../planning/atlas-artifact-reference/contract.md) | Closed wire shape, media and byte assertions, local references and schema dialect checks. |
| `schema_validation.json` | §4.15 | Schema validation edge cases, plus the **opt-in library-level** coercing mode. Cases carrying `expected_valid_strict` / `expected_valid_coerce` document BOTH modes and SHOULD be asserted against both, naming the mode explicitly rather than relying on a constructor default. The coercing mode is a knob on the standalone validator API only — it never reaches the module-invocation boundary, which is covered by `schema_keyword_parity.json` (TYPE_MAPPING §17.3). |
| `schema_hardening_union.json` | §4.15 Hardening | anyOf/oneOf union evaluation: all-branches, exactly-one, ambiguous-error |
| `schema_hardening_recursive.json` | §4.15 Hardening | Recursive schema support: TreeNode pattern, depth 1-5 |
| `schema_hardening_constraints.json` | §4.15 Hardening | Rust validator parity: min/max/minLength/maxLength/pattern/not constraints |
| `schema_hardening_formats.json` | type-mapping §11.1 / §4.15 | Semantic format mapping: date-time/date/email/uri/uuid/ipv4/ipv6. The `valid: true` half — `format` is an annotation and never fails validation (type-mapping §11.1) — holds on all three SDKs at the module-invocation boundary. The `warn_logged` half does **not** pin equivalent behaviour: see the fixture's `driver_contract` |
| `schema_keyword_parity.json` | §4.15 / type-mapping §17 / JSON Schema §6, §10.2, §10.3, §11 | Keyword handling parity **at the validation boundary**: `type` arrays as unions with per-branch option keywords, `type` and combinator siblings as independent assertions, non-scalar `enum`/`const`, array/object validation keywords, bool-vs-number instance types, `additionalProperties` sub-schema forms, `format` as an annotation, the applicator set (`prefixItems` + `items`, `patternProperties`, `propertyNames`, `dependentRequired`, `dependentSchemas`, `if`/`then`/`else`, `unevaluatedItems`/`unevaluatedProperties`) including their inertness on instances of other types, recursive `$ref` (`#`, root `$id`, `#/$defs/…`), `oneOf` exclusivity at nested and root locations, `uniqueItems` over object/array members, and the **no-type-coercion rule at the boundary** (`"42"` is not an `integer`, `1` is not a `boolean`, `42` is not a `string` — while `4.0` still IS an `integer` per §6.1.1, since the rule is about instance types, not renderings). Drivers MUST exercise the SDK's schema conversion + validator (the path a module call takes), not the raw-JSON-Schema validator, and MUST run it with coercion off — that path never coerces, under any host configuration (TYPE_MAPPING §17.3). See `driver_contract` in the fixture. |
| `schema_export_envelope.json` | §4.16 / A23 | `Registry.export_schema(module_id, strict)` envelope parity — exactly the four keys `schemas/module-schema-export.schema.json` declares. Descriptor metadata (`name`/`version`/`tags`/`annotations`/`examples`) belongs to `system.manifest.module`, and there is no sibling `definitions` key: `$defs` stay inside `input_schema`. Drivers MUST assert the key set EXACTLY — an extra key is the defect this pins. |
| `call_budget.json` | Call-budget SDK contract | Governed calls reconcile estimated and actual cost, retain overruns, and stop admitting work after the configured count or cost limit. |
| `schema_strict_conversion.json` | A23 / §4.16 | `to_strict_schema()` output parity: the exact strict-mode schema all three SDKs must emit. Pins the object-detection rule (`properties` alone identifies an object schema — `type` may be absent, `"object"`, or `["object", "null"]`; `properties` beside a non-object `type` is inert), the single nullable spelling (`{anyOf: [<original>, {type: "null"}]}` for a property with no `type` keyword or with `enum`, `const`, references or applicators — an author-written `oneOf`/`anyOf` is wrapped, never appended to), recursion into `prefixItems`/`items`/combinators/`$defs`, `x-*` + `default` stripping, and the sorted-and-complete `required` list. Drivers MUST call A23 directly — see `driver_contract`. |
| `schema_hardening_cache.json` | §4.15 Hardening | Content-addressable schema cache: deduplication by content hash |
| `schema_content_hash.json` | A-D-037 | Cross-language content-hash canonicalization parity: float rendering (1.0), non-ASCII Unicode keys/values, large integers, unsorted nested keys, baseline; SDKs compute and hashes are compared cross-repo (no `expected` recorded) |
| `annotations_extra_round_trip.json` | §4.4 | ModuleAnnotations.extra wire-format (nested form, legacy flattened tolerance, precedence) |
| `stream_aggregation.json` | — | Stream chunk deep-merge aggregation algorithm |
| `stream_post_processing.json` | D-20 | Native streams propagate cancellation from after-middleware and report ordinary post-processing failures as events |
| `stream_completion.json` | SDK streaming completion | One invocation reports its canonical output, individual post-processing outcomes, and termination through the opt-in stream handle |
| `approval_gate.json` | A05 | Approval gate Step 5: explicit compatibility policy, result-status outcomes, and scoped resumption |
| `execution_policy_flags.json` | §7.9 | Boolean execution policy switches, defaults and invalid values |
| `core_public_surface.json` | API Surface and Naming Conventions | Compatible public symbols in Core contract, runtime, experimental and root surfaces |
| `core_profile_governance.json` | §7.4, §7.9 | Core Profile defaults and explicit overrides through public preflight and execution, including an injected Executor |
| `post_validation_policy.json` | §7.4.1 | Opt-in policy evaluation, validated input approval binding, preflight, scoped resumption and zero stream starts on rejection |
| `static_allowlist_authorizer.json` | 0.35 Core Contracts §2.2 | Exact caller and module pair checks for authorization and visibility |
| `capability_discovery.json` | §6.10 | Silent ACL decisions, hidden and conditional capabilities, approval hints, and caller-scoped schema projection |
| `approval_request_fields.json` | D-03 | `ApprovalRequest` carries `caller_id` (null for a top-level call) and `action` (= `module_id`) — fields the Contract text already required and no SDK's `ApprovalRequest` carried |
| `preflight_disclosure.json` | §12.8.5.1 | `Executor.validate()` withholds module-level introspection from a caller the ACL denied: no `module_preflight` / `module_preview` check, empty `predicted_changes`, and the hooks themselves not invoked. Module lookup is Step 3 and the ACL check is Step 4, so all three SDKs gated these hooks on "lookup succeeded" alone and ran module-authored code for a denied caller. Scoped to AUTHORIZATION: a failed `schema` check does **not** suppress introspection. Drivers MUST run the real `validate()` against a real Registry and ACL, and MUST observe hook invocation from inside the hook bodies — see `driver_contract` |
| `identity_system.json` | — | Identity construction, field access, and context propagation (AC-014, AC-015) |
| `identity_delegation.json` | — | Trusted context restoration, scope attenuation, active delegation depth, and ordered ACL authorization (D-155) |
| `context_trace_parent.json` | §10.5 | Context.create trace_parent strict validation: 32-hex only, W3C-invalid rejection, no auto-normalization |
| `function_module_defaults.json` | Module metadata | A function module uses the canonical version when the version is omitted |
| `context_key_ownership.json` | Context data | Typed keys see only stored data entries and remove them on deletion |
| `context_create.json` | Issue #66 | Context.create unified-signature contract: 6-param input list, executor/caller_id NOT inputs, Executor binding (local + deserialize + hot-reload), idempotent same-executor rebind, cross-executor conflict, child() propagation of executor + cancel_token, distributed cancel_token/global_deadline semantics, TraceParent embeds tracestate |
| `trace_context.json` | Issue #35 | TraceContext W3C alignment: ordered tracestate roundtrip, 32-entry cap, malformed-entry tolerance, case-insensitive header lookup, propagation of `trace_flags`, a validated `parent_id` override, and linkage of exported invocation spans to the remote parent |
| `error_fingerprinting.json` | Issue #43 §4 | Error fingerprint = SHA-256(`error_code:module_id:normalize_message(message)`); the call site is not an input. UUID/timestamp/numeric-ID dedup, distinct error codes never collapse, distinct modules never collapse |
| `module_lifecycle.json` | §6.7, §7, §9.16.2, §12.7.4, §12.7.8–9 | Generation-scoped removal and shared shutdown survive independent waiter deadlines. Forced cancellation stays scoped to the retiring invocation. Host reload and shutdown event delivery are covered by Kit. |
| `sensitive_keys_default.json` | Issue #43 §5, D-54 | Canonical default `obs.redaction.sensitive_keys` 16-entry list shipped by all 3 SDKs (`_secret_*` legacy glob + 15 credential terms), case-insensitive substring matching, override replaces (does not merge), and the never-redact correlation fields (`trace_id`/`caller_id`/`target_id`/`module_id`/`span_id`) |
| `gate_provider_binding.json` | D-129 | The governed executor enforces its explicit authorization and approval providers. Each case checks a real call, the module dispatch count, and the configured providers reported by `governance_state()`. |
| `gate_step_configure.json` | D-130 / 0.35 §2.5 | Legacy cases are archived in Core. Kit 0.3 rejects every declared `pipeline` section at app assembly with `CONFIG_INVALID`, including previously valid step settings. |
| `governance_state.json` | Issue #97 | `Executor.governance_state()` reports registered management surfaces, configured providers, and the fixed gates. Cases assert the derived protection flag directly, including partial approval declarations. |
| `approval_startup_report.json` | Issue #231 | Mandatory approval leaves the startup diagnostic empty. Cases verify preflight, call outcomes, and actual dispatch for live and hidden metadata declarations with no approval provider, including policies that previously waived approval. |
| `timeout_cancellation.json` | §12.7.5, A22, D-133 | A timeout cancels the timed-out call's own cancel token and raises `MODULE_TIMEOUT` at once, with no grace period; every call gets a child token of its caller's, so a nested timeout is catchable by its caller and never cancels the caller's or the application's token, while cancelling a caller cancels its children |
| `preflight_check_reporting.json` | §12.8, D-134, D-141 | `validate()` reports every check: a failure does not stop later checks and passed checks are never dropped; no module-dependent check when the module is unknown; `preview()` returning null adds no check; `predicted_changes` always present |
| `json_input_native_types.json` | type-mapping §17.3, D-136 | A module declared from native date-time / UUID / enum types accepts the JSON strings its schema accepts and still rejects what it rejects (a number for a date-time, a string outside the enum) |
| `ephemeral_modules.json` | §2.5.1, D-148 | Exactly one registry audit event per ephemeral register / unregister under the standard bootstrap with `caller_id`, `identity` (or null) and `namespace_class`; the bare ID `ephemeral`; `INVALID_MODULE_ID` rejections from `register_internal` and discovery |
| `error_details_shape.json` | §8.1, D-149 | `SCHEMA_VALIDATION_ERROR` `details.errors` items are exactly `{path, keyword, message}`, `path` an RFC 6901 pointer (`""` for the root); serialized `details` keys are snake_case |
| `two_phase_authorization.json` | 0.35 Core Contracts §2 | Two-phase `Authorizer` contract: pre-admission denial before validation/preview/approval, `MODULE_DISABLED` masking under `deny` and `allow_conditional`, fail-closed PDP errors, and `check_visibility()` hints |
| `final_snapshot_approval_binding.json` | 0.35 Core Contracts §2.4–§2.5 | Live-OR-registry annotation merge, zero `strict=False` waiver in Governed Mode, mandatory credential verification, Step 1 credential stripping, Step 7 read-only `verify_approval` vs Step 8 atomic `consume_approval`, concurrent single-use resume, partition-scoped revocation, expiry, and async consume failure |
| `audit_side_effect_semantics.json` | 0.35 Core Contracts §3 | Mandatory `fail_closed` pre-dispatch `intent` reservation, post-dispatch `AUDIT_POST_COMMIT_FAILED` and `fail_open` retry suppression, audit settlement before `on_error` and `after`, preservation of the module result, and credential redaction with non-redeemable `approval_correlation_id` |
| `public_entry_targets.json` | 0.35 Core Contracts §2.7 | Exact Public target allowlist and restrictive live and descriptor annotations |
| `registry_replacement_overrides.json` | 0.35 Core Contracts §4 | Preserve slot registration overlays while publishing the replacement schema |
| `registry_generation_replace.json` | 0.35 Core Contracts §4 | Slot-qualified `GenerationHandle`, atomic conditional `commit_replace`, reload reservation exclusivity (`MODULE_RELOAD_CONFLICT`), `disable`/`enable` generation increments, and in-flight lease pinning |
| `cancel_reason_and_clock.json` | 0.35 Core Contracts §5 | `CancelReason` deterministic severity precedence, parent-to-child escalation on first transition and re-escalation, deadline race error-code selection, and injectable `Clock` with nullable `wall_utc_ms` |
| `perception_pure_memory.json` | 0.35 Core Contracts §6 | Bounded `ErrorHistory` eviction and fingerprint normalization/deduplication, zero-I/O `UsageCollector`, and `ThresholdAlertMiddleware` hysteresis |
| `schema_redaction.json` | D-152, 0.35 migration ledger §7.4 | Schema-directed `x-sensitive` redaction through combinators and in-memory field and value pattern matching with correlation fields preserved |

## Coverage Gaps

The following PROTOCOL_SPEC algorithms do **not** yet have conformance fixtures:

| Algorithm | Spec Section | Description |
|-----------|-------------|-------------|
| A01 | §2, §3.3 | Directory to canonical ID conversion |
| A07 | §5.3 | Dependency topological sorting |
| A12 | §9.3–§9.7 | Config validation (non-namespace mode) |
| A21 | §12.8 | Safe module unregister |

A07 (dependency topological ordering) retired with the directory dependency graph and now lives in `apcore-kit` discovery coverage.

The five `schema_hardening_*.json` fixtures added in Issue #44 close the §4.15 composition keyword gap: union type exhaustive evaluation, recursive `$ref` resolution, numerical/string constraint parity, format annotation semantics, and content-hash deduplication are now all covered. A23 is covered by `schema_strict_conversion.json`.

## Non-Standard Test Patterns

Most test cases use `expected` for the expected result. Seven fixtures use alternative or extended patterns.

A root-level **`driver_contract`** object appears on several fixtures (including all three below). It states which SDK entry point the driver must call and how to compare results. It is a runner contract, **not** a test case — iterate `test_cases` and skip it. The same applies to any other root-level key, such as `keyword_set_source` in `openai_strict_compat.json`.


- **`context_serialization.json`** — `all_identity_types_serialize` uses a `sub_cases` array instead of a single `expected`. Test runners should iterate each sub-case and validate `input_identity` → `expected_type`.
- **`annotations_extra_round_trip.json`** — `producer_must_not_emit_both_forms` uses `forbidden_root_keys` instead of `expected`. Test runners should verify that none of the listed keys appear in the serialized output.
- **`schema_hardening_recursive.json`** — has a root-level `schema` object (the shared `TreeNode` recursive schema) used by all test cases. Test runners should read the top-level `schema` as the schema-under-test for every case in this file; individual test cases do not carry their own `schema` field.
- **`schema_keyword_parity.json`** — every case uses `expected_valid` (a boolean) instead of `expected`. Drive the SDK's schema-conversion + validator pair with coercion off and assert the boolean.
- **`openai_strict_compat.json`** — every case uses `expected_features` (a sorted, de-duplicated list of feature paths) instead of `expected`. Compare with order-sensitive list equality.
- **`schema_strict_conversion.json`** — uses `expected` normally, but array order **is** significant (the `required` list is emitted sorted and a nullable wrapper always puts the original sub-schema first), and the driver must additionally assert the input schema was not mutated. Where `validation_cases` are present, validate each `data` value against the converted schema and compare the result to `valid`; this checks that null placeholders pass while invalid values and missing required keys fail.
- **`schema_hardening_formats.json`** — has a root-level `format_mappings` object listing the canonical language-native type for each JSON Schema `format` keyword across Python, TypeScript, and Rust. This is **aspirational reference metadata**, not a record of current behaviour: no SDK performs that mapping today — apcore-python's `generate_model()` annotates a `format: date-time` field as `str`, not `datetime`. Test runners MUST ignore it and process `test_cases` normally. See the fixture's `driver_contract` for which halves of this fixture are normative.

## Usage

SDK test suites should load these fixtures and run each test case:

```python
# Python example
import json
with open("conformance/fixtures/pattern_matching.json") as f:
    cases = json.load(f)["test_cases"]
for case in cases:
    result = match_pattern(case["pattern"], case["value"])
    assert result == case["expected"]
```

```typescript
// TypeScript example
import cases from '../../../apcore/conformance/fixtures/pattern_matching.json';
for (const tc of cases.test_cases) {
  expect(matchPattern(tc.pattern, tc.value)).toBe(tc.expected);
}
```

### Guards

Six scripts protect the seam between the fixtures, the docs and the SDKs. Each fails on a NEW violation while accepting a recorded backlog, so they can be switched on before the backlog is closed:

| Script | What it catches |
|---|---|
| `check_driver_coverage.py` | A fixture not driven by all three SDKs. A fixture only two SDKs load proves two implementations agree, not three. **Caveat:** it matches a quoted fixture-name literal — a name-mention proxy, not load-proof. |
| `check_expected_keys_read.py` | A top-level `expected` key that **no driver reads**. Such a key reads as covered in the fixture, in review and in every inventory, while nothing is asserted on any SDK. This is the guard that would have caught `wrapped_in` — declared by the now-retired `pipeline_step_middleware.json`, read by nobody, which let the `MiddlewareChainError` wrapping be removed from two SDKs with every test still green. |
| `check_doc_examples.py` | A documentation example importing a symbol that does not exist in the SDK. |
| `generate_config_key_governance.py` | An SDK default or constraint outside the key surface the canonical schemas declare. |
| `check_skip_asymmetry.py` | A spec clause **one SDK has disabled while another exercises it**. A disabled test with a written reason is honest; the failure is what happens next — the reason is a claim about the SDK, written once, and nothing re-reads it. Twice in one audit: `async_tasks.save.error.TASK_STORE_UNAVAILABLE` stayed skipped in two SDKs reading *"missing symbol TaskStoreError/TASK_STORE_UNAVAILABLE"* after **D-92 required exactly that symbol**, and `cancellation.raise_if_cancelled.*` stayed skipped in apcore-typescript after the same audit's implementation added `raiseIfCancelled()`. A skip is green, so neither turned anything red. Resolving "does symbol X exist" across three languages is guesswork; the **peer suites are the oracle**, because the three share clause ids. A baseline entry records that someone looked, **not** that the skip is correct — so an entry describing a gap that has since closed is itself reported. |
| `check_module_namespace.py` | `sys.` written as a module-ID namespace. The control plane is `system.*` and `sys` is not reserved, so `sys.control.*` names nothing — in prose that misnames a module, in an ACL rule it is a pattern that matches nothing and is skipped in silence. Excludes host-language `sys.path` / `sys.exit` and the `sys.modules.*` Config Bus key path by construction; anything else needs an allowlist entry with a reason. |

Both fixture guards keep a baseline plus an allowlist. Allowlist entries require a reason and are reported **STALE** once the exemption is no longer needed, so a landed fix surfaces its own cleanup rather than leaving a permanent exemption behind.

Core CI runs the fixture guards with `--core-only` against fixtures with Core drivers. Kit's host conformance workflow passes `--kit-root` to validate migrated fixtures and decision references. It extracts `conformance/fixtures/` from `v0.34.1` and passes that directory as `--archive-root`. The checks use the archived cases to verify both Kit successors and named Core successors. Fixtures with SDK drivers that still load the original file require a Core copy. The configuration-key checker reads the current key inventory from Kit's `conformance/config/config_key_governance.json`.

**A case can be declared and run by nobody.** `check_driver_coverage.py` answers *does each SDK load this fixture*, `check_expected_keys_read.py` answers *does any driver read this `expected` key*. Neither answers *does any driver RUN this case* — both stay green when the fixture is loaded and the key names are read by some **other** case in the same file. `check_case_pinning.py` answers it directly: it mutates the case's expectation so no correct implementation can satisfy it, runs the drivers, and reports the case if nothing goes red. A case that cannot go red is not coverage. On pull requests to `main`, GitHub Actions runs all four scopes after the applicable PR workflows pass when the diff changes a Core fixture, SDK test code or test configuration, or Case pinning inputs. Docs, examples, SDK implementation-only changes, and unrelated workflow changes leave the sweep skipped. File paths determine scope, so formatting changes within a driver still trigger it. A PR update cancels its previous scan. Run **Case pinning** manually for release checks or to select a single fixture or SDK. `conformance/case_pinning_baseline.json` records the known backlog.

**Asserting a class name is not asserting the contract.** Three separate instances were found in the 0.26 sweep: the former Core `pipeline_failfast_config.json` asserted `error_type: "ConfigurationError"`, a name all three SDKs share, and was green while they emitted three different wire codes; the now-retired `pipeline_step_middleware.json` asserted `wrapped_in` against a string literal in one driver and was ignored by the other two; `test_trace_context.py` compared the fixture's own `code` value to a literal. Assert the **wire code**.

## Decision coverage

`decision_coverage.json` records which executed case pins each decision from the
2026-09 deep-chain audit (D-74 onward), and `check_decision_coverage.py` enforces
it.

A decision recorded only in prose is a decision nothing verifies. This repository
has shipped two false statements of exactly that kind — D-96 recorded that its
union was "unobservable" in apcore-python and apcore-typescript (it was a
fail-open approval bypass in both, corrected as D-125), and the v1.10.0 row
recorded that all three SDKs accept a `version` hint (apcore-rust has no such
parameter, corrected as D-126). Neither could be caught by a test, because the
sentence itself said the test was unnecessary.

**Unlinked means uncovered, deliberately.** A case that pins a decision without
saying so can be weakened by someone who does not know what it is for — which is
how `approval_gate.json` came to set both governance sources from a single
boolean and passed in all three SDKs while one of them had a bypass.

Two strengths of coverage are recorded, and the map says which it has:

| | |
|---|---|
| `cases` | A conformance case. One document, three drivers — they cannot drift apart. |
| `sdk_tests` | Per-SDK regression tests covering every SDK the decision binds. Stops a regression today; three files can drift where one cannot. |

`ratchet` is the number of behavioural decisions with neither. It may only go
down. CI runs the checker without `--strict`, so the backlog does not block
unrelated work — but a new decision landing without a case, a case reference that
stops resolving, a named test file that no longer exists, and a decision present
in the spec but absent from the map are all failures. Those are not backlog; they
are the map claiming coverage it does not have.

Switch CI to `--strict` when the ratchet reaches zero.

### The map is subject to the disease it treats

`discriminates` and `case_sketch` are prose, and prose asserted without being
checked is what this audit kept finding to be wrong. Two things keep the map from
becoming another artifact mistaken for a mechanism:

- **Every linked case is cross-checked against `case_pinning_baseline.json`.**
  `check_case_pinning.py` mutates a fixture value and checks some driver goes red,
  which is the only MECHANICAL test of whether a case discriminates. A case this
  map claims that guard reports as unpinned or not-measurable is a failure.
- **`sketch_host` is a fixture name, not a sentence.** It is checked to exist, so
  a plan that names a fixture nobody wrote reads as a plan and is not one.

Seven failure modes are enforced, each verified to fail before the checker was
wired into CI: a decision missing from the map, a case reference that stops
resolving, a linked case the mutation guard cannot measure, a named SDK test file
that no longer exists, a linked case with no `discriminates`, a deferred decision
with no `case_sketch` or an unresolvable `sketch_host`, and a new decision landing
without a case.

### Why the sketches are written before implementation

The 14 deferred decisions (D-108 – D-121) each carry a `case_sketch`: what the
discriminating case looks like, what makes it red, and which fixture hosts it —
13 of the 14 name a fixture that already exists.

D-92 is why. It required all three SDKs to define `TASK_STORE_UNAVAILABLE`, landed
in apcore-python alone, and nothing noticed — because the only thing that could
notice was a case nobody had written. The case has to be written either way.
Writing it first costs nothing and forces the question *what would make this red?*
at the moment it is cheapest to answer.
