// Cross-language conformance tests driven by canonical JSON fixtures.
//
// Fixture source: apcore/conformance/fixtures/*.json (single source of truth).
//
// Fixture discovery order:
//   1. CONFORMANCE_SPEC_REPO env var
//   2. Sibling ../apcore/ directory (standard workspace layout & CI)

#[path = "governed_client.rs"]
mod governed_client;

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use apcore::context::{Context, Identity};
use apcore::errors::{ErrorCode, ErrorCodeRegistry};
use apcore::executor::ExecutorSettings;
use apcore::schema::SchemaValidator;
use apcore::utils::{
    guard_call_chain_with_repeat, match_glob, match_pattern, normalize_to_canonical_id,
};
use apcore::version::negotiate_version;

#[path = "conformance_env.rs"]
mod conformance_env;

use crate::conformance_env::{find_fixtures_root, find_schemas_root};

fn load_fixture(name: &str) -> Value {
    let path = find_fixtures_root().join(format!("{name}.json"));
    let content = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("Failed to read fixture: {}", path.display()));
    serde_json::from_str(&content).unwrap_or_else(|e| panic!("Invalid JSON in {name}: {e}"))
}

/// Resolve a WIRE error code declared by a fixture (`ERROR_CODE_COLLISION`) to
/// the [`ErrorCode`] variant, through serde — the same spelling the SDK puts on
/// the wire.
///
/// Two failures this exists to prevent, both measured in apcore#92:
///
/// * asserting a Rust type name instead of the declared code, which stays green
///   however the fixture's code is changed — the contract then lives in the
///   driver's literal and the fixture is decoration; and
/// * skipping the assertion when the declared code is not recognised, which
///   turns a wrong fixture value into a passing test.
///
/// A code that does not resolve is a hard failure here, never a skipped branch.
fn wire_error_code(id: &str, fixture: &str, wire: &str) -> ErrorCode {
    serde_json::from_value(Value::String(wire.to_string())).unwrap_or_else(|e| {
        panic!(
            "FAIL [{id}]: {fixture} declares error code `{wire}`, which is not an apcore \
             ErrorCode ({e}) — teach the driver, do not skip it"
        )
    })
}

// ---------------------------------------------------------------------------
// 1. Pattern Matching (A09)
// ---------------------------------------------------------------------------

#[test]
fn conformance_pattern_matching() {
    let fixture = load_fixture("pattern_matching");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let pattern = tc["pattern"].as_str().unwrap();
        let value = tc["value"].as_str().unwrap();
        let expected = tc["expected"].as_bool().unwrap();

        assert_eq!(
            match_pattern(pattern, value),
            expected,
            "FAIL [{id}]: match_pattern({pattern:?}, {value:?}) expected {expected}"
        );
    }
}

// ---------------------------------------------------------------------------
// 1b. Glob Matching (A25) — PROTOCOL_SPEC 9.2.3 (#116, #117)
//
// The matcher for every glob-dialect pattern-valued value EXCEPT module-ID
// matching: `bindings.pattern`, `obs.redaction.sensitive_keys` glob entries,
// event patterns, and `path_filter`. Kept in its own fixture rather than folded
// into `pattern_matching` on purpose — 9.2.3 requirement 5 states why the two
// algorithms are separate, and one shared fixture would hide it.
// ---------------------------------------------------------------------------

#[test]
fn conformance_glob_matching() {
    let fixture = load_fixture("glob_matching");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let pattern = tc["pattern"].as_str().unwrap();
        let value = tc["value"].as_str().unwrap();
        let expected = tc["expected"].as_bool().unwrap();
        let why = tc["_why"].as_str().unwrap_or("");

        assert_eq!(
            match_glob(pattern, value),
            expected,
            "FAIL [{id}]: match_glob({pattern:?}, {value:?}) expected {expected} — {why}"
        );
    }
}

/// 9.2.3 requirement 2: every string is a valid pattern, so there is no parse
/// phase.
///
/// Pinned separately because the failure it guards is a PANIC or an `Err`, not
/// a wrong boolean. This is the requirement `glob::Pattern` violated — it
/// rejects `a[b` ("invalid range pattern") and `a**b` ("recursive wildcards
/// must form a single path component") — which is how the same control-plane
/// request came to be refused by this SDK and served by the other two.
#[test]
fn conformance_glob_matching_never_rejects_a_pattern() {
    for pattern in ["a[b", "a**b", "[!", "{a,b}", "\\", "***", "[]", "?", ""] {
        for value in ["", "a", "a[b", "executor.email.send"] {
            let _ = match_glob(pattern, value);
        }
    }
}

// ---------------------------------------------------------------------------
// 3. ID Normalization (A02)
// ---------------------------------------------------------------------------

#[test]
fn conformance_normalize_id() {
    let fixture = load_fixture("normalize_id");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let local_id = tc["local_id"].as_str().unwrap();
        let language = tc["language"].as_str().unwrap();

        if tc["expected_error"].as_bool().unwrap_or(false) {
            let expected_normalized = tc["expected_normalized"].as_str().unwrap();
            let error = normalize_to_canonical_id(local_id, language)
                .expect_err("invalid local IDs must be rejected");
            assert!(
                error
                    .message
                    .contains(&format!("Normalized ID '{expected_normalized}'")),
                "FAIL [{id}]: expected error to contain normalized form {expected_normalized:?}, got {:?}",
                error.message
            );
            continue;
        }

        let expected = tc["expected"].as_str().unwrap();

        let result = normalize_to_canonical_id(local_id, language)
            .unwrap_or_else(|e| panic!("FAIL [{id}]: normalize errored: {}", e.message));
        assert_eq!(
            result, expected,
            "FAIL [{id}]: normalize({local_id:?}, {language:?}) = {result:?}, expected {expected:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// 4. Version Negotiation (A14)
//
// CORRECTED (apcore#92): this driver branched on whether the `expected_error`
// KEY existed and then asserted only `is_err()`. The declared value never
// reached an assertion, so changing `VERSION_INCOMPATIBLE` in the fixture to
// anything at all left the suite green — measured, 3 of 10 cases could not be
// made to fail. The fixture's `driver_contract` block states the rule: the
// expectation is a wire code, and an expectation the driver does not recognise
// MUST be a hard failure rather than a skipped branch.
// ---------------------------------------------------------------------------

#[test]
fn conformance_version_negotiation() {
    let fixture = load_fixture("version_negotiation");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let declared = tc["declared"].as_str().unwrap();
        let sdk = tc["sdk"].as_str().unwrap();
        let result = negotiate_version(declared, sdk);

        if let Some(expected_error) = tc.get("expected_error") {
            let wire = expected_error.as_str().unwrap_or_else(|| {
                panic!("FAIL [{id}]: expected_error must be a string, got {expected_error}")
            });
            let err = match result {
                Err(e) => e,
                Ok(v) => panic!("FAIL [{id}]: expected {wire} but negotiation returned {v:?}"),
            };
            match wire {
                // The fixture states PARSE_ERROR is language-specific: it is a
                // sentinel for "this semver string does not parse", not an
                // apcore wire code, and the Rust SDK has no ParseError variant.
                // `negotiate_version` reports the malformed input as
                // VERSION_INCOMPATIBLE with a message naming the offending
                // string, so both are asserted. Asserting only `is_err()` — the
                // apcore-python shape for this case — accepts an error raised
                // for any reason at all, including a panic in the parser.
                "PARSE_ERROR" => {
                    assert_eq!(
                        err.code,
                        ErrorCode::VersionIncompatible,
                        "FAIL [{id}]: an unparseable version is reported as \
                         VERSION_INCOMPATIBLE by this SDK; got {} ({})",
                        err.code.wire_str(),
                        err.message
                    );
                    assert!(
                        err.message.contains(declared),
                        "FAIL [{id}]: the parse failure must name the offending version \
                         {declared:?}; message was {:?}",
                        err.message
                    );
                }
                other => {
                    let want = wire_error_code(id, "version_negotiation.json", other);
                    assert_eq!(
                        err.code,
                        want,
                        "FAIL [{id}]: expected wire code {other}, got {} ({})",
                        err.code.wire_str(),
                        err.message
                    );
                }
            }
        } else {
            let expected = tc["expected"].as_str().unwrap();
            let negotiated = result.unwrap_or_else(|e| {
                panic!("FAIL [{id}]: expected Ok({expected}) but got {}", e.message)
            });
            assert_eq!(
                negotiated, expected,
                "FAIL [{id}]: negotiate({declared:?}, {sdk:?}) expected {expected:?}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Call Chain Safety (A20)
//
// CORRECTED (apcore#93): the six positive cases — `valid_chain`, `empty_chain`,
// `single_element`, `frequency_within_limit`, `self_call_not_circular`,
// `default_depth_32_ok` — asserted only `result.is_ok()`. A guard that inspects
// nothing and returns `Ok(())` unconditionally satisfies that, so mutating
// their declared `"ok"` left apcore-rust green. The fixture's own
// `driver_contract.positive_cases_need_a_post_condition` says so in as many
// words. apcore-python pinned these during apcore#92 and the default sweep went
// green as soon as one SDK did, which is why the fix never reached here.
//
// Two things now make the declared expectation load-bearing:
//   * the `"ok"` sentinel is asserted rather than inferred from the ABSENCE of
//     `expected_error`, so an unrecognised expectation is a hard failure; and
//   * a BOUNDARY PROBE — re-running the same chain with the one limit it sits
//     under tightened by one, and requiring the matching rejection. That is the
//     observable post-condition: the guard accepted this chain because it is
//     within the limits, not because it looks at nothing.
// ---------------------------------------------------------------------------

#[test]
#[allow(clippy::too_many_lines)] // one case-by-case ladder over the fixture; splitting it would separate each expectation from the branch that states it
fn conformance_call_chain() {
    let fixture = load_fixture("call_chain");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let module_id = tc["module_id"].as_str().unwrap();
        let call_chain: Vec<String> = tc["call_chain"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        #[allow(clippy::cast_possible_truncation)]
        // max_call_depth from fixtures is a small integer
        let max_depth = tc
            .get("max_call_depth")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(32) as usize;
        #[allow(clippy::cast_possible_truncation)]
        // max_module_repeat from fixtures is a small integer
        let max_repeat = tc
            .get("max_module_repeat")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(3) as usize;

        let identity = Identity::new(
            "test".to_string(),
            "user".to_string(),
            vec![],
            HashMap::new(),
        );
        let mut ctx: Context<Value> =
            Context::create(Some(identity), None, None, None, Value::Null, None);
        ctx.call_chain.clone_from(&call_chain);

        let result = guard_call_chain_with_repeat(&ctx, module_id, max_depth, max_repeat);

        if let Some(expected_error) = tc.get("expected_error").and_then(|v| v.as_str()) {
            assert!(
                tc.get("expected").is_none(),
                "FAIL [{id}]: states BOTH `expected` and `expected_error`; the case has no \
                 single declared outcome"
            );
            let Err(err) = result else {
                panic!("FAIL [{id}]: expected error {expected_error} but got Ok")
            };
            match expected_error {
                // The codes the fixture names are real wire codes, so resolve
                // them THROUGH serde and compare the variant. A message
                // substring ("depth", "circular") stays green when the fixture's
                // declared code changes, which is the shape apcore#92 caught.
                "CALL_DEPTH_EXCEEDED" | "CIRCULAR_CALL" | "CALL_FREQUENCY_EXCEEDED" => {
                    assert_eq!(
                        err.code,
                        wire_error_code(id, "call_chain", expected_error),
                        "FAIL [{id}]: wire code; message was {}",
                        err.message
                    );
                }
                // Non-positive limit floor. Since D-84 (spec v1.49.0) the
                // fixture pins the WIRE CODE `GENERAL_INVALID_INPUT` for all
                // three SDKs; it used to carry the placeholder `INVALID_LIMIT`
                // because Python raised `ValueError` and TypeScript a bare
                // `Error`, neither of which a cross-language caller can catch.
                // The placeholder is NOT accepted here: the fixture in this
                // repo's pinned spec version no longer emits it, and the
                // apcore-python and apcore-typescript drivers dropped their
                // aliases too. Accepting a spelling no fixture produces would
                // let the three drivers drift apart again, silently.
                "GENERAL_INVALID_INPUT" => {
                    assert_eq!(
                        err.code,
                        ErrorCode::GeneralInvalidInput,
                        "FAIL [{id}]: the invalid-limit floor MUST carry the typed \
                         GENERAL_INVALID_INPUT (D-84); message was {}",
                        err.message
                    );
                    assert!(
                        err.message.contains(">= 1"),
                        "FAIL [{id}]: expected the floor to be named in the message, got: {}",
                        err.message
                    );
                    assert!(
                        err.ai_guidance.is_some(),
                        "FAIL [{id}]: D-84's typed error carries ai_guidance like its peers"
                    );
                }
                other => panic!(
                    "FAIL [{id}]: call_chain declares expected_error {other:?}, which this \
                     driver does not know — teach the driver, do not skip it"
                ),
            }
        } else {
            // Positive case. The sentinel VALUE is asserted, not inferred from
            // the absence of `expected_error`: a fixture that states an
            // expectation this driver does not recognise must go red, never
            // slide into the positive branch.
            let expected = tc.get("expected").unwrap_or_else(|| {
                panic!("FAIL [{id}]: states neither `expected` nor `expected_error`")
            });
            assert_eq!(
                expected, "ok",
                "FAIL [{id}]: states expectation {expected}, which this driver does not \
                 recognise. Teach the driver, do not skip it."
            );
            result.unwrap_or_else(|e| panic!("FAIL [{id}]: expected Ok but got Err({e})"));

            // OBSERVABLE POST-CONDITION (fixture `driver_contract`). A guard
            // that inspects nothing also returns Ok, so re-run the same chain
            // with the one limit it sits under tightened by one and require the
            // matching rejection. Skipped where the chain cannot be pushed over
            // a LEGAL limit — `empty_chain` and `single_element`, since
            // max_* < 1 is itself invalid input.
            //
            // (There is no Rust analogue of apcore-python's "must not mutate
            // the caller's chain" post-condition: the guard takes `&Context`,
            // so the borrow checker already forbids it.)
            let depth = call_chain.len();
            if depth >= 2 {
                let err = guard_call_chain_with_repeat(&ctx, module_id, depth - 1, max_repeat)
                    .expect_err(&format!(
                        "FAIL [{id}]: a chain of {depth} accepted under max_call_depth \
                         {} must be rejected under {}",
                        depth,
                        depth - 1
                    ));
                assert_eq!(
                    err.code,
                    ErrorCode::CallDepthExceeded,
                    "FAIL [{id}]: boundary probe; message was {}",
                    err.message
                );
            }
            let repeats = call_chain.iter().filter(|m| *m == module_id).count();
            if repeats >= 2 {
                let err = guard_call_chain_with_repeat(&ctx, module_id, max_depth, repeats - 1)
                    .expect_err(&format!(
                        "FAIL [{id}]: {module_id} appears {repeats} times and was accepted \
                         under max_module_repeat {max_repeat}; it must be rejected under {}",
                        repeats - 1
                    ));
                assert_eq!(
                    err.code,
                    ErrorCode::CallFrequencyExceeded,
                    "FAIL [{id}]: boundary probe; message was {}",
                    err.message
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 6. Error Code Collision (A17)
//
// CORRECTED (apcore#92): this driver branched on whether the `expected_error`
// KEY existed and then asserted only `is_err()` / `is_ok()`. The fixture's
// declared WIRE code never reached an assertion, and the nine `expected: "ok"`
// cases asserted nothing beyond "did not return Err" — an `ErrorCodeRegistry`
// that stored nothing at all passed every one of them. Measured, 12 of 18 cases
// could not be made to fail by mutating their expectation.
//
// The fixture's `driver_contract` block states the three rules now followed:
// assert the wire code and never a class name; the VALUE must reach an
// assertion, not the key's presence; and a positive case needs an OBSERVABLE
// POST-CONDITION — here, that the registration is queryable afterwards.
// ---------------------------------------------------------------------------

/// The outcome a case declares: `Some(code)` from `expected_error`, or `None`
/// from the `"ok"` sentinel.
///
/// A case that states neither, both, or an `expected` value this driver does not
/// recognise is a hard failure. Skipping it is exactly how a wrong fixture value
/// becomes a passing test.
fn error_code_case_expectation(id: &str, tc: &Value) -> Option<ErrorCode> {
    match (tc.get("expected_error"), tc.get("expected")) {
        (Some(declared), None) => {
            let wire = declared.as_str().unwrap_or_else(|| {
                panic!("FAIL [{id}]: expected_error must be a wire code string, got {declared}")
            });
            Some(wire_error_code(id, "error_codes.json", wire))
        }
        (None, Some(declared)) => {
            let sentinel = declared.as_str().unwrap_or_else(|| {
                panic!("FAIL [{id}]: expected must be a string sentinel, got {declared}")
            });
            assert!(
                sentinel == "ok",
                "FAIL [{id}]: error_codes.json states expected `{sentinel}` this driver does \
                 not recognise — teach the driver, do not skip it"
            );
            None
        }
        _ => panic!(
            "FAIL [{id}]: a case states exactly one of `expected_error` or `expected`; this \
             one states {:?} — teach the driver, do not skip it",
            (tc.get("expected_error"), tc.get("expected"))
        ),
    }
}

/// The observable post-condition owed by a case whose expectation is the `"ok"`
/// sentinel: the code just registered is queryable, both under its owning module
/// and in the registry-wide set.
///
/// Without this the positive cases prove nothing — `register` could drop its
/// argument and still satisfy them.
fn assert_code_registered(id: &str, registry: &ErrorCodeRegistry, module_id: &str, code: &str) {
    let owned = registry.codes_for_module(module_id).unwrap_or_else(|| {
        panic!("FAIL [{id}]: {module_id} owns no codes at all after a successful register")
    });
    assert!(
        owned.contains(code),
        "FAIL [{id}]: {module_id} owns {owned:?} after registering {code:?}"
    );
    assert!(
        registry.all_codes().contains(code),
        "FAIL [{id}]: {code:?} is not in all_codes() after a successful register"
    );
}

/// The mirror post-condition for a rejected registration: nothing was stored.
/// A registry that recorded the code and *then* reported the collision would
/// hand the next caller a corrupt ownership map.
fn assert_code_not_registered(id: &str, registry: &ErrorCodeRegistry, module_id: &str, code: &str) {
    assert!(
        registry
            .codes_for_module(module_id)
            .is_none_or(|owned| !owned.contains(code)),
        "FAIL [{id}]: {code:?} was stored under {module_id} even though registration failed"
    );
}

#[test]
#[allow(clippy::too_many_lines)] // one arm per fixture action, each with its own post-condition
fn conformance_error_codes() {
    let fixture = load_fixture("error_codes");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let action = tc["action"].as_str().unwrap();
        let expectation = error_code_case_expectation(id, tc);
        let mut registry = ErrorCodeRegistry::new();

        match action {
            "register" => {
                let module_id = tc["module_id"].as_str().unwrap();
                let code = tc["error_code"].as_str().unwrap();
                let codes: HashSet<String> = [code.to_string()].into_iter().collect();
                let result = registry.register(module_id, &codes);

                if let Some(want) = expectation {
                    let err = result.err().unwrap_or_else(|| {
                        panic!(
                            "FAIL [{id}]: expected {} registering {code:?}, but it was accepted",
                            want.wire_str()
                        )
                    });
                    assert_eq!(
                        err.code,
                        want,
                        "FAIL [{id}]: expected wire code {}, got {} ({})",
                        want.wire_str(),
                        err.code.wire_str(),
                        err.message
                    );
                    assert_code_not_registered(id, &registry, module_id, code);
                } else {
                    result.unwrap_or_else(|e| {
                        panic!(
                            "FAIL [{id}]: expected ok, got {} ({})",
                            e.code.wire_str(),
                            e.message
                        )
                    });
                    assert_code_registered(id, &registry, module_id, code);
                }
            }
            "register_sequence" => {
                let steps = tc["steps"].as_array().unwrap();
                for (idx, step) in steps.iter().enumerate() {
                    let mid = step["module_id"].as_str().unwrap();
                    let code = step["error_code"].as_str().unwrap();
                    let codes: HashSet<String> = [code.to_string()].into_iter().collect();
                    let result = registry.register(mid, &codes);
                    let is_last = idx == steps.len() - 1;

                    // Only the final step may fail, and it must fail with the
                    // code the fixture declares; every earlier step must be
                    // accepted AND observable.
                    if let (true, Some(want)) = (is_last, expectation) {
                        let err = result.err().unwrap_or_else(|| {
                            panic!(
                                "FAIL [{id}] step {idx}: expected {} but the registration \
                                 was accepted",
                                want.wire_str()
                            )
                        });
                        assert_eq!(
                            err.code,
                            want,
                            "FAIL [{id}] step {idx}: expected wire code {}, got {} ({})",
                            want.wire_str(),
                            err.code.wire_str(),
                            err.message
                        );
                        assert_code_not_registered(id, &registry, mid, code);
                    } else {
                        result.unwrap_or_else(|e| {
                            panic!(
                                "FAIL [{id}] step {idx}: expected ok, got {} ({})",
                                e.code.wire_str(),
                                e.message
                            )
                        });
                        assert_code_registered(id, &registry, mid, code);
                    }
                }
            }
            "register_unregister_register" => {
                assert!(
                    expectation.is_none(),
                    "FAIL [{id}]: this action drives an all-succeeding sequence; a failing \
                     expectation on it needs a driver branch — teach the driver, do not skip it"
                );
                for step in tc["steps"].as_array().unwrap() {
                    let step_action = step["action"].as_str().unwrap();
                    let mid = step["module_id"].as_str().unwrap();
                    match step_action {
                        "register" => {
                            let code = step["error_code"].as_str().unwrap();
                            let codes: HashSet<String> = [code.to_string()].into_iter().collect();
                            registry.register(mid, &codes).unwrap_or_else(|e| {
                                panic!("FAIL [{id}]: {} ({})", e.code.wire_str(), e.message)
                            });
                            assert_code_registered(id, &registry, mid, code);
                        }
                        "unregister" => {
                            registry.unregister(mid);
                            // Post-condition: the release is observable, which
                            // is the whole point of `unregister_allows_reuse` —
                            // the later re-registration under another module
                            // could otherwise succeed for the wrong reason.
                            assert!(
                                registry.codes_for_module(mid).is_none(),
                                "FAIL [{id}]: {mid} still owns {:?} after unregister",
                                registry.codes_for_module(mid)
                            );
                        }
                        other => panic!(
                            "FAIL [{id}]: error_codes.json uses step action `{other}` this \
                             driver does not run — teach the driver, do not skip it"
                        ),
                    }
                }
            }
            other => panic!(
                "FAIL [{id}]: error_codes.json uses action `{other}` this driver does not \
                 run — teach the driver, do not skip it"
            ),
        }
    }
}

// ---------------------------------------------------------------------------
// 8. Context Serialization
// ---------------------------------------------------------------------------

fn build_context_from_input(input: &Value) -> Context<Value> {
    let identity: Option<Identity> = input.get("identity").and_then(|v| {
        if v.is_null() {
            None
        } else {
            Some(Identity::new(
                v["id"].as_str().unwrap().to_string(),
                v.get("type")
                    .and_then(|t| t.as_str())
                    .unwrap_or("user")
                    .to_string(),
                v.get("roles")
                    .and_then(|r| r.as_array())
                    .map(|a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect())
                    .unwrap_or_default(),
                v.get("attrs")
                    .and_then(|a| serde_json::from_value(a.clone()).ok())
                    .unwrap_or_default(),
            ))
        }
    });

    // Per Issue #66, `caller_id` is no longer a `Context::create` input;
    // top-level Contexts always carry `caller_id = None` and the fixture's
    // `caller_id` is assigned post-construction below alongside `trace_id`
    // and `call_chain`, all of which the fixture treats as Executor-managed
    // state replayed in tests.
    let mut ctx: Context<Value> = Context::create(identity, None, None, None, Value::Null, None);

    ctx.trace_id = input["trace_id"].as_str().unwrap().to_string();
    ctx.caller_id = input["caller_id"].as_str().map(String::from);
    ctx.call_chain = input["call_chain"]
        .as_array()
        .map(|a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect())
        .unwrap_or_default();

    if let Some(ri) = input.get("redacted_inputs") {
        if !ri.is_null() {
            ctx.redacted_inputs = serde_json::from_value(ri.clone()).ok();
        }
    }

    if let Some(data_obj) = input.get("data").and_then(|d| d.as_object()) {
        let mut data = ctx.data.write();
        for (k, v) in data_obj {
            data.insert(k.clone(), v.clone());
        }
    }

    ctx
}

#[test]
fn conformance_context_serialization() {
    let fixture = load_fixture("context_serialization");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        if tc.get("sub_cases").is_some() {
            continue;
        }

        let input = &tc["input"];
        let expected = &tc["expected"];

        if id == "deserialization_round_trip" {
            let ctx: Context<Value> = Context::deserialize(input.clone()).unwrap();
            let key = expected["data_contains"].as_str().unwrap();
            assert!(
                ctx.data.read().contains_key(key),
                "FAIL [{id}] missing {key}"
            );
            assert_eq!(
                ctx.trace_id,
                expected["trace_id"].as_str().unwrap(),
                "FAIL [{id}]"
            );
            assert_eq!(
                ctx.caller_id.as_deref(),
                expected["caller_id"].as_str(),
                "FAIL [{id}]"
            );
            if let Some(expected_id) = expected.get("identity_id").and_then(|v| v.as_str()) {
                let identity = ctx.identity.as_ref().unwrap();
                assert_eq!(identity.id(), expected_id, "FAIL [{id}]");
                assert_eq!(
                    identity.identity_type(),
                    expected["identity_type"].as_str().unwrap(),
                    "FAIL [{id}]"
                );
            }
            continue;
        }

        if id == "unknown_context_version_warns_but_proceeds" {
            let result = Context::<Value>::deserialize(input.clone());
            assert_eq!(
                result.is_ok(),
                expected["should_succeed"].as_bool().unwrap(),
                "FAIL [{id}]"
            );
            let ctx = result.unwrap();
            assert_eq!(
                ctx.trace_id,
                expected["trace_id"].as_str().unwrap(),
                "FAIL [{id}]"
            );
            continue;
        }

        // Standard: build context, serialize, compare
        let ctx = build_context_from_input(input);
        let serialized = ctx.serialize();

        if id == "redacted_inputs_serialized" {
            assert_eq!(
                serialized["trace_id"].as_str().unwrap(),
                expected["trace_id"].as_str().unwrap(),
                "FAIL [{id}]"
            );
            assert_eq!(
                serialized["redacted_inputs"], expected["redacted_inputs"],
                "FAIL [{id}]"
            );
            continue;
        }

        assert_eq!(
            serialized["_context_version"], expected["_context_version"],
            "FAIL [{id}] _context_version"
        );
        assert_eq!(
            serialized["trace_id"], expected["trace_id"],
            "FAIL [{id}] trace_id"
        );
        assert_eq!(
            serialized["caller_id"], expected["caller_id"],
            "FAIL [{id}] caller_id"
        );
        assert_eq!(
            serialized["call_chain"], expected["call_chain"],
            "FAIL [{id}] call_chain"
        );
        assert_eq!(
            serialized["identity"], expected["identity"],
            "FAIL [{id}] identity"
        );
        assert_eq!(serialized["data"], expected["data"], "FAIL [{id}] data");
    }
}

#[test]
fn conformance_context_identity_types() {
    let fixture = load_fixture("context_serialization");
    for tc in fixture["test_cases"].as_array().unwrap() {
        if let Some(sub_cases) = tc.get("sub_cases").and_then(|v| v.as_array()) {
            for sub in sub_cases {
                let id_data = &sub["input_identity"];
                let expected_type = sub["expected_type"].as_str().unwrap();

                let identity = Identity::new(
                    id_data["id"].as_str().unwrap().to_string(),
                    id_data["type"].as_str().unwrap().to_string(),
                    id_data["roles"]
                        .as_array()
                        .map(|a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect())
                        .unwrap_or_default(),
                    HashMap::new(),
                );

                let ctx: Context<Value> =
                    Context::create(Some(identity), None, None, None, Value::Null, None);
                let serialized = ctx.serialize();

                assert_eq!(
                    serialized["identity"]["type"].as_str().unwrap(),
                    expected_type,
                    "FAIL identity type {expected_type}"
                );

                let restored: Context<Value> = Context::deserialize(serialized).unwrap();
                assert_eq!(
                    restored.identity.as_ref().unwrap().identity_type(),
                    expected_type,
                    "FAIL roundtrip identity type {expected_type}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 9. Schema Validation (S4.15)
// ---------------------------------------------------------------------------

#[test]
fn conformance_schema_validation() {
    let fixture = load_fixture("schema_validation");
    // `SchemaValidator::new()` no longer coerces (TYPE_MAPPING §17.3 — the
    // module-invocation boundary never does, and the two paths must agree), so
    // this driver names the mode it wants instead of leaning on a default. A
    // case carrying `expected_valid_strict` / `expected_valid_coerce` documents
    // BOTH modes and is asserted against both.
    let validator = SchemaValidator::with_coerce_types(false);
    let coercing_validator = SchemaValidator::with_coerce_types(true);

    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let schema = &tc["schema"];
        let input = &tc["input"];

        // Determine expected validity for the no-coercion validator.
        //
        // CORRECTED (apcore#93): the trailing `else { true }` was a catch-all
        // that turned "the case states no validity expectation this driver
        // reads" into a silent assertion that it is valid. A case is now
        // required to state one.
        let expected_valid = if let Some(v) = tc.get("expected_valid") {
            v.as_bool().unwrap()
        } else if let Some(v) = tc.get("expected_valid_strict") {
            v.as_bool().unwrap()
        } else {
            panic!(
                "FAIL [{id}]: states neither `expected_valid` nor `expected_valid_strict` — \
                 teach the driver, do not default it to valid"
            )
        };

        // CORRECTED (apcore#93): `empty_schema_accepts_string` used to `continue`
        // here as a "known gap: empty schema + string input". It is not a gap —
        // `SchemaValidator` delegates to the `jsonschema` crate, for which `{}`
        // is the Draft 2020-12 always-true schema and accepts any instance,
        // scalar roots included. The skip made the one case in this fixture that
        // pins non-object root handling unpinnable in apcore-rust.
        let result = validator.validate(input, schema);
        assert_eq!(
            result.valid, expected_valid,
            "FAIL [{}]: valid={}, expected={}, errors={:?}",
            id, result.valid, expected_valid, result.errors
        );

        // The MODULE-INVOCATION boundary must reach the same verdict as the
        // library validator's default. TYPE_MAPPING §17.3 names apcore-rust for
        // having once shipped a validator whose default coerced while the
        // executor path did not, so the two answered differently for the same
        // schema and input. Asserted here on every case rather than trusted.
        let boundary = apcore::executor::validate_against_schema(input, schema, "Input");
        assert_eq!(
            boundary.is_ok(),
            expected_valid,
            "FAIL [{id}]: the executor's module-invocation boundary disagrees with \
             SchemaValidator::with_coerce_types(false) — boundary said {:?}, the fixture \
             declares valid={expected_valid}",
            boundary.err().map(|e| e.message)
        );

        // The opt-in coercing mode is a separate library-level contract, whose
        // BEHAVIOUR (not existence) TYPE_MAPPING §11 makes normative as of spec
        // v1.12.0: from a string only, `"42"`/`"-7"` → integer, `"1.5"` →
        // number, and exactly `"true"`/`"false"` case-sensitive → boolean.
        //
        // The fixture's `driver_contract.both_halves_or_neither` requires BOTH
        // halves of a coercion case to be asserted — the failure it exists for
        // is the strict path and the knob answering the same way, so a case
        // stating `expected_valid_strict` without `expected_valid_coerce` is a
        // half-assertion and is refused rather than silently skipped.
        match tc.get("expected_valid_coerce").and_then(Value::as_bool) {
            Some(expected_coerce) => {
                let coerced_result = coercing_validator.validate(input, schema);
                assert_eq!(
                    coerced_result.valid, expected_coerce,
                    "FAIL [{}] (coerce_types=true): valid={}, expected={}, errors={:?}",
                    id, coerced_result.valid, expected_coerce, coerced_result.errors
                );
            }
            None => assert!(
                tc.get("expected_valid_strict").is_none(),
                "FAIL [{id}]: states `expected_valid_strict` without \
                 `expected_valid_coerce` — the fixture's `both_halves_or_neither` \
                 contract requires both, and asserting only the strict half hides \
                 the knob disagreeing with it"
            ),
        }

        // When the fixture pins a coerced value, validate_input must return it.
        if let Some(expected_coerced) = tc.get("expected_coerced_value") {
            let coerced = coercing_validator
                .validate_input(input, schema)
                .unwrap_or_else(|e| panic!("FAIL [{id}]: coercion errored: {e:?}"));
            if let Some(obj) = coerced.as_object() {
                let found = obj.values().any(|v| v == expected_coerced);
                assert!(
                    found,
                    "FAIL [{id}]: expected coerced value {expected_coerced:?} in {coerced:?}"
                );
            }
        }

        // Verify error path when expected
        if !expected_valid {
            if let Some(expected_path) = tc.get("expected_error_path").and_then(|v| v.as_str()) {
                let has_matching = result.errors.iter().any(|e| e.path == expected_path);
                assert!(
                    has_matching,
                    "FAIL [{}]: expected error at {:?}, got {:?}",
                    id, expected_path, result.errors
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Context.create trace_parent handling (PROTOCOL_SPEC §10.5)
// ---------------------------------------------------------------------------

// MakeWriter that buffers tracing output into a shared Vec<u8> so tests can
// assert on emitted log lines. Mirrors the Python conformance test's use of
// pytest's caplog fixture.
#[derive(Clone, Default)]
struct CapturedLogs(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl CapturedLogs {
    fn as_string(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl std::io::Write for CapturedLogs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLogs {
    type Writer = CapturedLogs;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[test]
fn conformance_context_trace_parent() {
    use apcore::trace_context::TraceParent;

    let fixture = load_fixture("context_trace_parent");
    let hex_re = regex::Regex::new(r"^[0-9a-f]{32}$").unwrap();

    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let incoming = tc["input"]["trace_parent_trace_id"].as_str();
        let expected = &tc["expected"];
        let expected_regen = expected["regenerated"].as_bool().unwrap();
        let expected_warn = expected["warn_logged"].as_bool().unwrap();

        // Construct a TraceParent directly from the raw trace_id string,
        // bypassing TraceParent::parse so we can exercise the builder's
        // defensive validation with every fixture input — including those
        // that a well-behaved parser would never emit.
        let trace_parent = incoming.map(|trace_id| TraceParent {
            version: 0,
            trace_id: trace_id.to_string(),
            parent_id: "0000000000000001".to_string(),
            trace_flags: 1,
            tracestate: vec![],
        });

        let captured = CapturedLogs::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(captured.clone())
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .with_target(false)
            .finish();

        let ctx: Context<serde_json::Value> = tracing::subscriber::with_default(subscriber, || {
            Context::builder().trace_parent(trace_parent).build()
        });

        assert!(
            hex_re.is_match(&ctx.trace_id),
            "FAIL [{id}]: trace_id {:?} is not 32-char lowercase hex",
            ctx.trace_id
        );
        assert_ne!(
            ctx.trace_id,
            "0".repeat(32),
            "FAIL [{id}]: trace_id is W3C-invalid all-zero"
        );
        assert_ne!(
            ctx.trace_id,
            "f".repeat(32),
            "FAIL [{id}]: trace_id is W3C-invalid all-f"
        );

        if expected_regen {
            if let Some(src) = incoming {
                assert_ne!(
                    ctx.trace_id, src,
                    "FAIL [{id}]: expected regeneration but inherited {src:?}"
                );
            }
        } else {
            let want = expected["trace_id"].as_str().unwrap();
            assert_eq!(
                ctx.trace_id, want,
                "FAIL [{id}]: expected inheritance of {want:?}, got {:?}",
                ctx.trace_id
            );
        }

        let log_output = captured.as_string();
        let warn_seen = log_output.contains("Invalid trace_id format");
        assert_eq!(
            warn_seen, expected_warn,
            "FAIL [{id}]: expected warn_logged={expected_warn}, got warn_seen={warn_seen} output={log_output:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Helper: load_schema — resolves from the canonical schemas/ directory.
// ---------------------------------------------------------------------------

fn load_schema(name: &str) -> Value {
    // §8.2.1 rule 4: resolve `schemas/` on its own rather than climbing out of
    // the fixtures root — under CONFORMANCE_FIXTURES there is no repo above it.
    let path = find_schemas_root().join(format!("{name}.schema.json"));
    let content = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("Failed to read schema: {}", path.display()));
    serde_json::from_str(&content).unwrap_or_else(|e| panic!("Invalid JSON in schema {name}: {e}"))
}

// ---------------------------------------------------------------------------
// 12. Stream Aggregation — deep merge (A11-STREAM)
// ---------------------------------------------------------------------------

/// Recursive deep-merge of two JSON objects (matches executor internal logic).
fn deep_merge_objects(
    base: &mut serde_json::Map<String, Value>,
    overlay: &serde_json::Map<String, Value>,
) {
    for (k, v) in overlay {
        let entry = base.entry(k.clone()).or_insert(Value::Null);
        match (entry, v) {
            (Value::Object(base_map), Value::Object(overlay_map)) => {
                deep_merge_objects(base_map, overlay_map);
            }
            (base_entry, overlay_val) => {
                *base_entry = overlay_val.clone();
            }
        }
    }
}

#[test]
fn conformance_stream_aggregation() {
    let fixture = load_fixture("stream_aggregation");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let chunks = tc["chunks"].as_array().unwrap();

        if chunks.is_empty() {
            assert!(
                tc["expected"].is_null(),
                "FAIL [{id}]: expected null for empty chunks"
            );
            continue;
        }

        let mut acc = serde_json::Map::new();
        for chunk in chunks {
            match chunk {
                Value::Object(obj) => {
                    deep_merge_objects(&mut acc, obj);
                }
                other => {
                    // Non-object chunk replaces entire accumulator (last-value-wins).
                    // This path is not exercised by current fixtures (all chunks are objects).
                    let _ = acc;
                    acc = serde_json::Map::new();
                    if let Some(obj) = other.as_object() {
                        acc = obj.clone();
                    }
                }
            }
        }

        assert_eq!(Value::Object(acc), tc["expected"], "FAIL [{id}]");
    }
}

// ---------------------------------------------------------------------------
// 13. Identity System (AC-014, AC-015)
//
// CORRECTED (apcore#92): `identity_propagates_to_child_context` used to state
// its expectation as the prose string "child.identity === parent.identity" — a
// sentence in a value slot, which no driver can assert — so every driver
// hardcoded the comparison behind `if id == "..."` and the fixture value was
// decoration. The expectation is now four named fields, and each one is read
// from the fixture and asserted below.
//
// Expectations are matched BY NAME and every `expected*` key a case states must
// reach an assertion: an unread key is a hard failure, not a silent skip.
// ---------------------------------------------------------------------------

#[test]
#[allow(clippy::too_many_lines)] // one arm per expectation key, each asserted
fn conformance_identity_system() {
    let fixture = load_fixture("identity_system");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let input_id = tc["input_id"].as_str().unwrap().to_string();
        let input_type = tc
            .get("input_type")
            .and_then(|v| v.as_str())
            .unwrap_or("user")
            .to_string();
        let input_roles: Vec<String> = tc["input_roles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let input_attrs: HashMap<String, Value> = tc
            .get("input_attrs")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        let identity = Identity::new(
            input_id.clone(),
            input_type,
            input_roles.clone(),
            input_attrs,
        );

        let expectation_keys: Vec<&String> = tc
            .as_object()
            .unwrap()
            .keys()
            .filter(|k| k.starts_with("expected"))
            .collect();
        assert!(
            !expectation_keys.is_empty(),
            "FAIL [{id}]: the case states no expectation, so it asserts nothing"
        );

        for key in expectation_keys {
            match key.as_str() {
                "expected_type" => {
                    let expected_type = tc[key].as_str().unwrap();
                    assert_eq!(identity.identity_type(), expected_type, "FAIL [{id}] type");
                }
                "expected_roles" => {
                    let exp: Vec<String> = tc[key]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_str().unwrap().to_string())
                        .collect();
                    assert_eq!(identity.roles(), &exp, "FAIL [{id}] roles");
                }
                "expected_attrs" => {
                    let expected_attrs = tc[key].as_object().unwrap();
                    for (k, exp_v) in expected_attrs {
                        let actual_v = identity
                            .attrs()
                            .get(k)
                            .unwrap_or_else(|| panic!("FAIL [{id}] attrs: missing key {k:?}"));
                        assert_eq!(actual_v, exp_v, "FAIL [{id}] attrs[{k}]");
                    }
                }
                // Child-context propagation, field for field.
                "expected" => {
                    let child_module_id = tc
                        .get("child_module_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_else(|| {
                            panic!("FAIL [{id}]: an `expected` block needs `child_module_id`")
                        });
                    let parent: Context<Value> = Context::create(
                        Some(identity.clone()),
                        None,
                        None,
                        None,
                        Value::Null,
                        None,
                    );
                    let child = parent.child(child_module_id);
                    let child_identity = child.identity.as_ref().unwrap_or_else(|| {
                        panic!("FAIL [{id}]: the child context carries no identity at all")
                    });

                    for (field, expected) in tc[key].as_object().unwrap() {
                        match field.as_str() {
                            "child_identity_id" => assert_eq!(
                                child_identity.id(),
                                expected.as_str().unwrap(),
                                "FAIL [{id}] child_identity_id"
                            ),
                            "child_identity_type" => assert_eq!(
                                child_identity.identity_type(),
                                expected.as_str().unwrap(),
                                "FAIL [{id}] child_identity_type"
                            ),
                            "child_identity_roles" => assert_eq!(
                                serde_json::to_value(child_identity.roles()).unwrap(),
                                *expected,
                                "FAIL [{id}] child_identity_roles"
                            ),
                            // Whole-value equality, which is stronger than the
                            // three field checks above and is what the retired
                            // prose expectation meant.
                            "child_identity_equals_parent" => assert_eq!(
                                child.identity == parent.identity,
                                expected.as_bool().unwrap(),
                                "FAIL [{id}] child_identity_equals_parent: child {:?} vs \
                                 parent {:?}",
                                child.identity,
                                parent.identity
                            ),
                            other => panic!(
                                "FAIL [{id}]: identity_system.json states expected.{other} \
                                 which this driver does not read — teach the driver, do not \
                                 skip it"
                            ),
                        }
                    }
                }
                other => panic!(
                    "FAIL [{id}]: identity_system.json states `{other}` which this driver \
                     does not read — teach the driver, do not skip it"
                ),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 14. ModuleAnnotations Extra Round-Trip (spec §4.4)
// ---------------------------------------------------------------------------

/// D-115: a malformed annotation value is dropped, the rest survives.
///
/// Returns `true` when the case declared `expected_survivors` and was handled
/// here. Extracted from the round-trip driver so that driver stays under the
/// line limit — and because the two assertions answer different questions: the
/// round-trip cases ask whether a WELL-FORMED value survives the wire, this asks
/// whether a MALFORMED one is survivable at all.
///
/// `expected_deserialized_extra` alone cannot express it: an SDK that rejects
/// the whole value never reaches the assertion, and one that drops everything
/// satisfies it.
fn assert_malformed_value_is_tolerated(id: &str, tc: &Value) -> bool {
    let Some(survivors) = tc.get("expected_survivors").and_then(Value::as_object) else {
        return false;
    };
    let raw = tc
        .get("input_serialized")
        .expect("expected_survivors needs input_serialized");
    let ann: apcore::module::ModuleAnnotations = serde_json::from_value(raw.clone())
        .unwrap_or_else(|e| {
            panic!(
                "FAIL [{id}]: a malformed annotation value must be dropped, not reject \
             the whole value: {e}"
            )
        });
    let got = serde_json::to_value(&ann).expect("reserialize");
    for (field, want) in survivors {
        assert_eq!(
            got.get(field.as_str()),
            Some(want),
            "FAIL [{id}]: {field} must survive a malformed sibling"
        );
    }
    if let Some(expected_extra) = tc
        .get("expected_deserialized_extra")
        .and_then(Value::as_object)
    {
        assert_eq!(
            ann.extra.len(),
            expected_extra.len(),
            "FAIL [{id}]: extra should be {expected_extra:?}, got {:?}",
            ann.extra
        );
    }
    true
}

#[test]
fn conformance_annotations_extra_round_trip() {
    use apcore::module::ModuleAnnotations;

    let fixture = load_fixture("annotations_extra_round_trip");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();

        // Cases that use "input" (canonical nested form or producer test).
        if assert_malformed_value_is_tolerated(id, tc) {
            continue;
        }

        if let Some(input) = tc.get("input") {
            let annotations: ModuleAnnotations = serde_json::from_value(input.clone())
                .unwrap_or_else(|e| panic!("FAIL [{id}] deserialize: {e}"));

            // Verify deserialized extra keys.
            if let Some(expected_extra) = tc
                .get("expected_deserialized_extra")
                .and_then(|v| v.as_object())
            {
                for (k, exp_v) in expected_extra {
                    let actual_v = annotations.extra.get(k).unwrap_or_else(|| {
                        panic!(
                            "FAIL [{id}] extra: missing key {k:?}; got {:?}",
                            annotations.extra
                        )
                    });
                    assert_eq!(actual_v, exp_v, "FAIL [{id}] extra[{k}]");
                }
                assert_eq!(
                    annotations.extra.len(),
                    expected_extra.len(),
                    "FAIL [{id}] extra length mismatch"
                );
            }

            // Re-serialize and compare with expected_serialized.
            //
            // Pilot-tolerant comparator for the v0.21.0 `discoverable` rollout:
            // per the ephemeral-namespace rollout (protocol-spec §2.5.1), the
            // canonical
            // `annotations_extra_round_trip.json` fixture MUST NOT be updated
            // to require `discoverable` until ALL three SDKs have shipped
            // support. SDKs that have shipped the field strip it from actual
            // serialized output before comparison so the suite stays green.
            // Mirrors apcore-typescript's `stripDiscoverableForPilot`.
            if let Some(expected_ser) = tc.get("expected_serialized") {
                let mut serialized = serde_json::to_value(&annotations)
                    .unwrap_or_else(|e| panic!("FAIL [{id}] serialize: {e}"));
                if let (Some(actual_obj), Some(expected_obj)) =
                    (serialized.as_object_mut(), expected_ser.as_object())
                {
                    if actual_obj.contains_key("discoverable")
                        && !expected_obj.contains_key("discoverable")
                    {
                        actual_obj.remove("discoverable");
                    }
                }
                assert_eq!(&serialized, expected_ser, "FAIL [{id}] serialized mismatch");
            }

            // Producer MUST NOT emit forbidden root keys.
            if let Some(forbidden) = tc.get("forbidden_root_keys").and_then(|v| v.as_array()) {
                let serialized = serde_json::to_value(&annotations)
                    .unwrap_or_else(|e| panic!("FAIL [{id}] serialize: {e}"));
                let obj = serialized.as_object().unwrap();
                for fk in forbidden {
                    let fk_str = fk.as_str().unwrap();
                    assert!(
                        !obj.contains_key(fk_str),
                        "FAIL [{id}]: serialized output contains forbidden root key {fk_str:?}"
                    );
                }
            }
        }

        // Cases that use "input_serialized" (legacy flattened form or precedence test).
        if let Some(input_ser) = tc.get("input_serialized") {
            let annotations: ModuleAnnotations = serde_json::from_value(input_ser.clone())
                .unwrap_or_else(|e| panic!("FAIL [{id}] deserialize legacy: {e}"));

            if let Some(expected_extra) = tc
                .get("expected_deserialized_extra")
                .and_then(|v| v.as_object())
            {
                for (k, exp_v) in expected_extra {
                    let actual_v = annotations.extra.get(k).unwrap_or_else(|| {
                        panic!(
                            "FAIL [{id}] extra: missing key {k:?}; got {:?}",
                            annotations.extra
                        )
                    });
                    assert_eq!(actual_v, exp_v, "FAIL [{id}] extra[{k}]");
                }
                assert_eq!(
                    annotations.extra.len(),
                    expected_extra.len(),
                    "FAIL [{id}] extra length mismatch"
                );
            }

            // Re-serialize legacy-deserialized form must emit canonical nested form.
            // Same pilot-tolerant comparator as above for `discoverable`.
            if let Some(expected_reser) = tc.get("expected_reserialized") {
                let mut serialized = serde_json::to_value(&annotations)
                    .unwrap_or_else(|e| panic!("FAIL [{id}] reserialize: {e}"));
                if let (Some(actual_obj), Some(expected_obj)) =
                    (serialized.as_object_mut(), expected_reser.as_object())
                {
                    if actual_obj.contains_key("discoverable")
                        && !expected_obj.contains_key("discoverable")
                    {
                        actual_obj.remove("discoverable");
                    }
                }
                assert_eq!(
                    &serialized, expected_reser,
                    "FAIL [{id}] reserialized mismatch"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 15. Approval Gate (A05)
//
// CORRECTED: this driver used to compute the gate decision itself
// (`gate_would_fire = handler_configured && module_requires_approval`) and then
// assert things like `expected["error_code"] == "APPROVAL_DENIED"` — fixture
// text against a literal in the test, with the Executor never invoked. Both the
// gate rule and the status→error mapping were untested. It now runs the real
// Step 5 through `Executor::call`.
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)] // one arm per fixture case; splitting hides the mapping
async fn conformance_approval_gate() {
    use apcore::approval::{
        ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
        ApprovalVerification,
    };
    use apcore::module::{Module, ModuleAnnotations};
    use apcore::registry::{ModuleDescriptor, Registry};
    use apcore::{AllowAllAuthorizer, Executor, GovernedConfig, InMemoryAuditSink};
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Debug)]
    struct ScriptedHandler {
        result: ApprovalResult,
        requests: Arc<AtomicUsize>,
        verifies: Arc<AtomicUsize>,
        consumes: Arc<AtomicUsize>,
        resume: Option<(String, String)>,
        observed_binding: Mutex<Option<ApprovalBinding>>,
    }

    #[async_trait]
    impl ApprovalHandler for ScriptedHandler {
        async fn request_approval(
            &self,
            _request: &ApprovalRequest,
        ) -> Result<ApprovalResult, apcore::ModuleError> {
            self.requests.fetch_add(1, Ordering::SeqCst);
            Ok(self.result.clone())
        }

        async fn verify_approval(
            &self,
            credential: &str,
            binding: &ApprovalBinding,
            _now_ms: i64,
        ) -> Result<ApprovalVerification, apcore::ModuleError> {
            self.verifies.fetch_add(1, Ordering::SeqCst);
            let valid = self.resume.as_ref().is_some_and(|(token, digest)| {
                token == credential && digest == &binding.canonical_args_digest
            });
            assert_eq!(binding.resolved_module_id, "executor.test.sensitive");
            *self.observed_binding.lock().unwrap() = Some(binding.clone());
            Ok(ApprovalVerification {
                valid,
                status: if valid { "approved" } else { "rejected" }.to_owned(),
                reason: None,
                approval_correlation_id: None,
            })
        }

        async fn consume_approval(
            &self,
            _credential: &str,
            binding: &ApprovalBinding,
            _now_ms: i64,
        ) -> Result<ApprovalConsumeResult, apcore::ModuleError> {
            self.consumes.fetch_add(1, Ordering::SeqCst);
            assert_eq!(
                self.observed_binding.lock().unwrap().take().as_ref(),
                Some(binding)
            );
            Ok(ApprovalConsumeResult {
                consumed: true,
                status: "approved".to_owned(),
                reason: None,
                approval_correlation_id: None,
            })
        }
    }

    /// The fixture's `module_requires_approval` is declared on the LIVE module
    /// instance, because that is the binding PROTOCOL_SPEC §7.4 Step 5 gates on
    /// (`annotations = module.annotations`). The descriptor below carries the
    /// same value, so this driver deliberately does NOT discriminate between
    /// the two sources. The final-snapshot approval-binding fixture drives
    /// disagreeing live and registered approval flags.
    struct SensitiveModule {
        requires_approval: bool,
    }
    #[async_trait]
    impl Module for SensitiveModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &'static str {
            "Module gated by the approval step"
        }
        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations {
                requires_approval: self.requires_approval,
                ..Default::default()
            }
        }
        async fn execute(
            &self,
            inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            Ok(inputs)
        }
    }

    /// Resolve a case's governance declarations for the two sources SEPARATELY.
    ///
    /// Returns `(module_declares, descriptor_declares)`.
    ///
    /// The original cases carry a single `module_requires_approval` boolean,
    /// which each SDK was free to satisfy from whichever source it preferred --
    /// and that is exactly how an approval bypass survived this fixture. This
    /// driver set BOTH from that one boolean, so a case could never tell the
    /// two apart, while the gate read only the descriptor (D-96). The newer
    /// `governance_sources` cases state them independently, and this SDK is the
    /// one that can actually set them independently: its `ModuleDescriptor` is
    /// caller-supplied, not derived from the module.
    fn governance_of(tc: &Value) -> (bool, bool) {
        tc.get("governance_sources").map_or_else(
            || {
                let both = tc["module_requires_approval"].as_bool().unwrap();
                (both, both)
            },
            |src| {
                (
                    src["module"].as_bool().unwrap_or(false),
                    src["descriptor"].as_bool().unwrap_or(false),
                )
            },
        )
    }

    let fixture = load_fixture("approval_gate");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let expected = &tc["expected"];
        let module_id = "executor.test.sensitive";
        let (module_declares, descriptor_declares) = governance_of(tc);

        let registry = Arc::new(Registry::new());
        let descriptor = ModuleDescriptor {
            module_id: module_id.to_string(),
            name: None,
            description: "Module gated by the approval step".to_string(),
            documentation: None,
            input_schema: json!({"type": "object"}),
            output_schema: json!({"type": "object"}),
            version: "1.0.0".to_string(),
            tags: vec![],
            annotations: Some(ModuleAnnotations {
                requires_approval: descriptor_declares,
                ..Default::default()
            }),
            examples: vec![],
            metadata: HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };
        registry
            .register(
                module_id,
                Box::new(SensitiveModule {
                    requires_approval: module_declares,
                }),
                descriptor,
            )
            .unwrap();

        let requests = Arc::new(AtomicUsize::new(0));
        let verifies = Arc::new(AtomicUsize::new(0));
        let consumes = Arc::new(AtomicUsize::new(0));
        let resume = tc.get("resume");
        let mut config = GovernedConfig::default();
        config.authorizer = Some(Arc::new(AllowAllAuthorizer));
        let required_audit = tc["required_audit"] == true;
        let sink = Arc::new(InMemoryAuditSink::default());
        config.audit_disabled = !(required_audit || tc["optional_audit"] == true);
        if !config.audit_disabled {
            config.audit_sink = Some(sink.clone());
            config.audit_failure_policy = if required_audit {
                apcore::AuditFailurePolicy::FailClosed
            } else {
                apcore::AuditFailurePolicy::FailOpen
            };
        }
        if let Some(policy) = tc.get("execution_policy") {
            config.policy = Some(Arc::new(
                apcore::ExecutionPolicy::from_value(policy.clone()).unwrap(),
            ));
        }
        if tc["approval_handler_configured"].as_bool().unwrap() {
            let raw = &tc["approval_result"];
            let mut result = ApprovalResult::default();
            if !raw.is_null() {
                result.status = raw["status"].as_str().unwrap().to_string();
                result.approved_by = raw["approved_by"].as_str().map(String::from);
                result.reason = raw["reason"].as_str().map(String::from);
                result.approval_id = raw["approval_id"].as_str().map(String::from);
                result.metadata = serde_json::from_value(raw["metadata"].clone()).unwrap();
                result.audit_id = Some("review-public-id".into());
            }
            config.approval_handler = Some(Arc::new(ScriptedHandler {
                result,
                requests: Arc::clone(&requests),
                verifies: Arc::clone(&verifies),
                consumes: Arc::clone(&consumes),
                resume: resume
                    .filter(|value| value["scoped_handler"] == true)
                    .map(|value| {
                        (
                            value["credential"].as_str().unwrap().to_string(),
                            apcore::canonical_args_digest(&expected["resume_arguments"]).unwrap(),
                        )
                    }),
                observed_binding: Mutex::new(None),
            }));
        }
        let executor = Executor::in_memory_governed(registry, config);

        let mut inputs = json!({"v": 1});
        if let Some(resume) = resume {
            inputs = resume["arguments"].clone();
            inputs["_approval_token"] = resume["credential"].clone();
        }
        let outcome = executor
            .invoke(module_id, inputs, None, None)
            .await
            .to_conformance_projection();

        if let Some(expected_record) = expected.get("audit_record") {
            let records: Vec<_> = sink
                .records()
                .into_iter()
                .filter(|record| record.phase == apcore::AuditPhase::Outcome)
                .collect();
            assert_eq!(records.len(), 1, "{id}");
            let record = &records[0];
            assert_eq!(
                json!({
                    "outcome": record.outcome,
                    "error_code": record.error_code,
                    "approval_status": record.approval_status,
                    "execution_state": record.execution_state,
                }),
                *expected_record,
                "{id}"
            );
            assert_eq!(outcome["status"], expected["invocation_status"], "{id}");
        }
        let resumed = resume.is_some();
        let scoped = resume.is_some_and(|value| value["scoped_handler"] == true);
        assert_eq!(
            requests.load(Ordering::SeqCst),
            usize::from(!resumed && expected["gate_invoked"] == true),
            "{id}"
        );
        assert_eq!(
            verifies.load(Ordering::SeqCst),
            usize::from(resumed && tc["approval_handler_configured"] == true),
            "{id}"
        );
        assert_eq!(consumes.load(Ordering::SeqCst), usize::from(scoped), "{id}");

        if expected["outcome"] == "proceed" {
            assert_eq!(outcome["status"], "succeeded", "{id}");
            assert_eq!(outcome["output"], json!({"v": 1}), "{id}");
        } else {
            assert_eq!(outcome["error"]["code"], expected["error_code"], "{id}");
            assert_eq!(outcome["execution_state"], "not_executed", "{id}");
            if let Some(correlation_id) = expected["approval_correlation_id"].as_str() {
                assert_eq!(
                    outcome["approval"]["approval_correlation_id"], correlation_id,
                    "{id}"
                );
                let credential = tc["approval_result"]["approval_id"].as_str().unwrap();
                assert!(!outcome.to_string().contains(credential), "{id}");
            }
            if let Some(action) = expected["recovery_action"].as_str() {
                assert_eq!(outcome["recovery"]["action"], action, "{id}");
                assert!(outcome.get("approval").is_none(), "{id}");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 20. Core Schema Structure (no SDK code — pure JSON Schema checks)
// ---------------------------------------------------------------------------

#[test]
fn conformance_core_schema_structure() {
    // module-schema stays in Core. Host configuration, ACL, binding, metadata,
    // and system-module schemas moved to apcore-kit and are verified there.
    let s = load_schema("module-schema");
    let required: Vec<&str> = s["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for key in &["module_id", "description", "input_schema", "output_schema"] {
        assert!(
            required.contains(key),
            "module-schema: missing {key:?} in required; got {required:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Context.create unified signature (apcore Issue #66)
//
// Drives every case in `context_create.json` against the Rust SDK. The
// fixture validates the v0.22.0 normative input list (identity, trace_parent,
// cancel_token, data, services, global_deadline), the removal of `executor`
// and `caller_id` as inputs, the Executor binding rules, and child()
// propagation.
//
// Each case is dispatched by its `id` because the assertions are
// case-specific (some construct only a Context, others spin up an Executor
// and exercise the binding pipeline).
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)] // case-per-id dispatch is intentionally long
async fn conformance_context_create() {
    use apcore::cancel::CancelToken;
    use apcore::module::Module;
    use apcore::registry::{ModuleDescriptor, Registry};
    use apcore::trace_context::TraceParent;
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::Arc;

    // Trivial echo module used by binding cases — returns the inputs as-is.
    struct EchoModule;
    #[async_trait]
    impl Module for EchoModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &'static str {
            "Echo module for conformance tests"
        }
        async fn execute(
            &self,
            inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            Ok(inputs)
        }
    }

    fn register_echo(registry: &Registry, module_id: &str) {
        let descriptor = ModuleDescriptor {
            module_id: module_id.to_string(),
            name: None,
            description: "Echo module for conformance tests".to_string(),
            documentation: None,
            input_schema: json!({"type": "object"}),
            output_schema: json!({"type": "object"}),
            version: "1.0.0".to_string(),
            tags: vec![],
            annotations: None,
            examples: vec![],
            metadata: HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };
        registry
            .register(module_id, Box::new(EchoModule), descriptor)
            .unwrap();
    }

    // Compile-time pin of the `Context::create` signature.
    //
    // This coercion type-checks only while `create` takes exactly these six
    // parameters. None of them is an executor, a caller_id, or a standalone
    // tracestate — so adding any of the three breaks the BUILD. That is the
    // strongest form the fixture's three `*_is_not_a_parameter` expectations
    // can take in a statically typed SDK: they are about the shape of the API,
    // and here the compiler is the thing that checks it.
    type ContextCreateFn = fn(
        Option<Identity>,
        Option<TraceParent>,
        Option<CancelToken>,
        Option<HashMap<String, Value>>,
        Value,
        Option<f64>,
    ) -> Context<Value>;
    let context_create_signature: ContextCreateFn = Context::<Value>::create;
    // Use the pinned pointer so it is not merely a declaration: the very first
    // Context the loop needs is built through it.
    let pinned_default_ctx = context_create_signature(None, None, None, None, Value::Null, None);
    assert!(
        pinned_default_ctx.executor.is_none() && pinned_default_ctx.caller_id.is_none(),
        "a Context built through the pinned six-parameter signature is unbound and top-level"
    );

    let fixture = load_fixture("context_create");

    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let expected = &tc["expected"];
        match id {
            "create_minimal_all_defaults" => {
                let ctx: Context<Value> =
                    Context::create(None, None, None, None, Value::Null, None);

                // `trace_id_pattern` — the fixture's own regex, applied to the
                // trace_id the SDK generated.
                let pattern = expected["trace_id_pattern"].as_str().unwrap();
                assert!(
                    regex::Regex::new(pattern).unwrap().is_match(&ctx.trace_id),
                    "FAIL [{id}]: trace_id {:?} does not match {pattern}",
                    ctx.trace_id
                );

                assert_eq!(
                    json!(ctx.identity.as_ref().map(Identity::id)),
                    expected["identity"],
                    "FAIL [{id}]: identity"
                );
                assert_eq!(
                    ctx.executor.is_none(),
                    expected["executor"].is_null(),
                    "FAIL [{id}]: executor"
                );
                assert_eq!(
                    ctx.cancel_token.is_none(),
                    expected["cancel_token"].is_null(),
                    "FAIL [{id}]: cancel_token"
                );
                assert_eq!(ctx.services, expected["services"], "FAIL [{id}]: services");
                assert_eq!(
                    json!(ctx.global_deadline),
                    expected["global_deadline"],
                    "FAIL [{id}]: global_deadline"
                );
                assert_eq!(
                    json!(ctx.caller_id),
                    expected["caller_id"],
                    "FAIL [{id}]: caller_id"
                );
                assert_eq!(
                    json!(ctx.call_chain),
                    expected["call_chain"],
                    "FAIL [{id}]: call_chain"
                );

                // `data_empty`
                assert_eq!(
                    ctx.data.read().is_empty(),
                    expected["data_empty"].as_bool().unwrap(),
                    "FAIL [{id}]: data_empty"
                );
            }
            "create_with_identity_only" => {
                let input_identity = &tc["input"]["identity"];
                let identity = Identity::new(
                    input_identity["id"].as_str().unwrap().to_string(),
                    input_identity["type"].as_str().unwrap().to_string(),
                    input_identity["roles"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_str().unwrap().to_string())
                        .collect(),
                    HashMap::new(),
                );
                let ctx: Context<Value> =
                    Context::create(Some(identity), None, None, None, Value::Null, None);

                let pattern = expected["trace_id_pattern"].as_str().unwrap();
                assert!(
                    regex::Regex::new(pattern).unwrap().is_match(&ctx.trace_id),
                    "FAIL [{id}]: trace_id {:?} does not match {pattern}",
                    ctx.trace_id
                );
                assert_eq!(
                    json!(ctx.identity.as_ref().map(Identity::id)),
                    expected["identity_id"],
                    "FAIL [{id}]: identity_id"
                );
                assert_eq!(
                    ctx.executor.is_none(),
                    expected["executor"].is_null(),
                    "FAIL [{id}]: executor"
                );
                assert_eq!(
                    ctx.cancel_token.is_none(),
                    expected["cancel_token"].is_null(),
                    "FAIL [{id}]: cancel_token"
                );
            }
            "create_with_cancel_token" => {
                let token = CancelToken::new();
                let ctx: Context<Value> =
                    Context::create(None, None, Some(token.clone()), None, Value::Null, None);

                // `cancel_token_bound`
                assert_eq!(
                    ctx.cancel_token.is_some(),
                    expected["cancel_token_bound"].as_bool().unwrap(),
                    "FAIL [{id}]: cancel_token_bound"
                );

                // `cancel_token_matches_input` — the SAME handle, observed by
                // cancelling the caller's side and reading the context's.
                token.cancel();
                let matches_input = ctx.cancel_token.as_ref().unwrap().is_cancelled();
                assert_eq!(
                    matches_input,
                    expected["cancel_token_matches_input"].as_bool().unwrap(),
                    "FAIL [{id}]: cancel_token_matches_input — the bound token \
                     does not observe the caller-supplied handle's cancellation"
                );

                // `executor_at_create_time`
                assert_eq!(
                    ctx.executor.is_none(),
                    expected["executor_at_create_time"].is_null(),
                    "FAIL [{id}]: executor_at_create_time"
                );
            }
            "create_with_global_deadline" => {
                let deadline = tc["input"]["global_deadline"].as_f64().unwrap();
                let ctx: Context<Value> =
                    Context::create(None, None, None, None, Value::Null, Some(deadline));
                assert_eq!(
                    json!(ctx.global_deadline),
                    expected["global_deadline"],
                    "FAIL [{id}]: global_deadline must be preserved"
                );
                assert_eq!(
                    ctx.executor.is_none(),
                    expected["executor"].is_null(),
                    "FAIL [{id}]: executor"
                );
            }
            "create_rejects_executor_input" => {
                // `executor_is_not_a_parameter` — enforced at compile time by
                // `_CONTEXT_CREATE_SIGNATURE` above: an `executor` parameter
                // cannot be added without breaking that coercion. The runtime
                // half confirms the consequence a caller can see, which is that
                // no caller-constructed Context arrives pre-bound.
                assert!(
                    expected["executor_is_not_a_parameter"].as_bool().unwrap(),
                    "FAIL [{id}]: this driver only knows how to verify the \
                     'no such parameter' branch of the contract"
                );
                let ctx: Context<Value> =
                    Context::create(None, None, None, None, Value::Null, None);
                assert!(
                    ctx.executor.is_none(),
                    "FAIL [{id}]: caller cannot supply executor"
                );
            }
            "create_rejects_caller_id_input" => {
                // `caller_id_is_not_a_parameter` — same compile-time pin.
                assert!(
                    expected["caller_id_is_not_a_parameter"].as_bool().unwrap(),
                    "FAIL [{id}]: this driver only knows how to verify the \
                     'no such parameter' branch of the contract"
                );
                let ctx: Context<Value> =
                    Context::create(None, None, None, None, Value::Null, None);

                // `caller_id_after_create`
                assert_eq!(
                    json!(ctx.caller_id),
                    expected["caller_id_after_create"],
                    "FAIL [{id}]: caller_id_after_create"
                );
            }
            "executor_binds_on_first_call_local" => {
                let client = governed_client::governed_client();
                let call_module = tc["input"]["call_module"].as_str().unwrap();
                register_echo(client.registry(), call_module);
                let ctx: Context<Value> =
                    Context::create(None, None, None, None, Value::Null, None);

                // `executor_at_create_time`
                assert_eq!(
                    ctx.executor.is_none(),
                    expected["executor_at_create_time"].is_null(),
                    "FAIL [{id}]: executor_at_create_time"
                );

                // `raised_binding_error` — `Executor::call` clones the Context
                // before binding, so the caller's handle never observes the
                // mutation (documented in the fixture). Bind explicitly to get
                // at the binding result itself.
                let exec = client.executor();
                let handle: Arc<dyn std::any::Any + Send + Sync> = exec.instance_handle();
                let mut ctx_for_bind = ctx.clone();
                let bind_result = ctx_for_bind.bind_executor(handle);
                assert_eq!(
                    bind_result.is_err(),
                    expected["raised_binding_error"].as_bool().unwrap(),
                    "FAIL [{id}]: raised_binding_error — bind returned {bind_result:?}"
                );
                assert!(
                    ctx_for_bind.executor.is_some(),
                    "FAIL [{id}]: executor must be bound after first call"
                );

                // `call_succeeded`
                let result = exec.call(call_module, json!({"v": 1}), None, None).await;
                assert_eq!(
                    result.is_ok(),
                    expected["call_succeeded"].as_bool().unwrap(),
                    "FAIL [{id}]: call_succeeded — call returned {result:?}"
                );
            }
            "executor_binds_idempotent_same_instance" => {
                let client = governed_client::governed_client();
                let calls: Vec<&str> = tc["input"]["calls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap())
                    .collect();
                register_echo(client.registry(), calls[0]);
                let exec = client.executor();
                let mut ctx: Context<Value> =
                    Context::create(None, None, None, None, Value::Null, None);
                ctx.bind_executor(exec.instance_handle()).unwrap();
                let first_handle = ctx.executor.clone().expect("bound on first call");

                // `rebind_noop` — re-binding the SAME Executor instance must
                // neither raise nor replace the stored handle.
                let rebinds: Vec<Result<(), _>> = vec![
                    ctx.bind_executor(exec.instance_handle()),
                    ctx.bind_executor(exec.instance_handle()),
                ];
                let rebind_noop = rebinds.iter().all(Result::is_ok)
                    && Arc::ptr_eq(&first_handle, ctx.executor.as_ref().unwrap());
                assert_eq!(
                    rebind_noop,
                    expected["rebind_noop"].as_bool().unwrap(),
                    "FAIL [{id}]: rebind_noop — rebinds {rebinds:?}"
                );

                // `raised_error` / `executor_identity_stable` across repeated
                // top-level calls sharing one Context.
                let mut results = Vec::new();
                for (i, module_id) in calls.iter().enumerate() {
                    results.push(
                        exec.call(module_id, json!({"i": i}), Some(&ctx), None)
                            .await,
                    );
                }
                assert_eq!(
                    results.iter().any(Result::is_err),
                    expected["raised_error"].as_bool().unwrap(),
                    "FAIL [{id}]: raised_error — {results:?}"
                );
                assert_eq!(
                    Arc::ptr_eq(&first_handle, ctx.executor.as_ref().unwrap()),
                    expected["executor_identity_stable"].as_bool().unwrap(),
                    "FAIL [{id}]: executor_identity_stable"
                );
            }
            "executor_rejects_cross_executor_rebind" => {
                // CORRECTED (apcore#92): this branch hardcoded the raise and
                // named the fixture's `expected_one_of: [raise, silent_accept]`
                // only in a comment, so mutating the whole expectation block
                // left the case green — nothing here read the fixture. The
                // alternation is gone as of spec v1.11.0: all three SDKs raise,
                // so the SHOULD became a MUST and the expectation is now
                // `{raises: true, error_code: "CONTEXT_BINDING_ERROR"}`, read
                // below. The wire code is what is asserted — `ContextBindingError`
                // as a *type* name is a class two SDKs share and this one does
                // not have.
                let registry_a = Arc::new(Registry::new());
                let registry_b = Arc::new(Registry::new());
                let cfg = ExecutorSettings::default();
                let exec_a =
                    governed_client::governed_executor_with_settings(registry_a, cfg.clone());
                let exec_b = governed_client::governed_executor_with_settings(registry_b, cfg);
                let mut ctx: Context<Value> =
                    Context::create(None, None, None, None, Value::Null, None);
                ctx.bind_executor(exec_a.instance_handle()).unwrap();
                let rebind = ctx.bind_executor(exec_b.instance_handle());

                let raises = expected["raises"].as_bool().unwrap_or_else(|| {
                    panic!(
                        "FAIL [{id}]: `raises` must be a bool, got {}",
                        expected["raises"]
                    )
                });
                assert!(
                    raises,
                    "FAIL [{id}]: context_create.json says a cross-Executor rebind need not \
                     raise, but apcore v1.11.0 made raising a MUST — teach the driver against \
                     the spec, do not weaken the SDK"
                );
                let err = rebind.err().unwrap_or_else(|| {
                    panic!(
                        "FAIL [{id}]: rebinding a Context to a second Executor was accepted; \
                         the executor handle is now {:?}",
                        ctx.executor.is_some()
                    )
                });
                let wire = expected["error_code"].as_str().unwrap_or_else(|| {
                    panic!(
                        "FAIL [{id}]: `error_code` must be a wire code string, got {}",
                        expected["error_code"]
                    )
                });
                assert_eq!(
                    err.code,
                    wire_error_code(id, "context_create.json", wire),
                    "FAIL [{id}]: expected wire code {wire}, got {} ({})",
                    err.code.wire_str(),
                    err.message
                );
            }
            "child_propagates_executor" => {
                let client = governed_client::governed_client();
                let exec = client.executor();
                let target = tc["input"]["create_child_module_id"].as_str().unwrap();
                // The parent is itself a child so its call_chain is non-empty —
                // otherwise `child_caller_id_from_parent_chain_tip` would be
                // satisfied vacuously by two Nones.
                let mut root: Context<Value> =
                    Context::create(None, None, None, None, Value::Null, None);
                root.bind_executor(exec.instance_handle()).unwrap();
                let parent = root.child("orchestrator.main");
                let child = parent.child(target);

                // `child_executor_matches_parent`
                let executor_matches = match (parent.executor.as_ref(), child.executor.as_ref()) {
                    (Some(p), Some(c)) => Arc::ptr_eq(p, c),
                    _ => false,
                };
                assert_eq!(
                    executor_matches,
                    expected["child_executor_matches_parent"].as_bool().unwrap(),
                    "FAIL [{id}]: child_executor_matches_parent"
                );

                // `child_caller_id_from_parent_chain_tip`
                let caller_id_from_tip =
                    child.caller_id.as_deref() == parent.call_chain.last().map(String::as_str);
                assert_eq!(
                    caller_id_from_tip,
                    expected["child_caller_id_from_parent_chain_tip"]
                        .as_bool()
                        .unwrap(),
                    "FAIL [{id}]: child_caller_id_from_parent_chain_tip — child.caller_id={:?}, \
                     parent.call_chain={:?}",
                    child.caller_id,
                    parent.call_chain
                );

                // `child_call_chain_appends_target`
                let mut want_chain = parent.call_chain.clone();
                want_chain.push(target.to_string());
                assert_eq!(
                    child.call_chain == want_chain,
                    expected["child_call_chain_appends_target"]
                        .as_bool()
                        .unwrap(),
                    "FAIL [{id}]: child_call_chain_appends_target — got {:?}, want {want_chain:?}",
                    child.call_chain
                );
            }
            "child_propagates_cancel_token" => {
                let token = CancelToken::new();
                let parent: Context<Value> =
                    Context::create(None, None, Some(token.clone()), None, Value::Null, None);
                let child = parent.child(tc["input"]["create_child_module_id"].as_str().unwrap());

                // `child_cancel_token_bound`
                assert_eq!(
                    child.cancel_token.is_some(),
                    expected["child_cancel_token_bound"].as_bool().unwrap(),
                    "FAIL [{id}]: child_cancel_token_bound"
                );

                // `child_cancel_token_matches_parent` — cancelling through the
                // parent's handle must be observable from the child's.
                token.cancel();
                let matches_parent = child.cancel_token.as_ref().unwrap().is_cancelled();
                assert_eq!(
                    matches_parent,
                    expected["child_cancel_token_matches_parent"]
                        .as_bool()
                        .unwrap(),
                    "FAIL [{id}]: child_cancel_token_matches_parent — a module deep \
                     in the call chain would not observe cancellation"
                );
            }
            "deserialize_then_call_binds_local_executor" => {
                let serialized = tc["input"]["serialized_context"].clone();
                let ctx_des: Context<Value> = Context::deserialize(serialized).unwrap();

                // Fields stripped by §5.7 must arrive absent.
                assert_eq!(
                    ctx_des.executor.is_none(),
                    expected["executor_after_deserialize"].is_null(),
                    "FAIL [{id}]: executor_after_deserialize"
                );
                assert_eq!(
                    ctx_des.cancel_token.is_none(),
                    expected["cancel_token_after_deserialize"].is_null(),
                    "FAIL [{id}]: cancel_token_after_deserialize"
                );
                assert_eq!(
                    ctx_des.services, expected["services_after_deserialize"],
                    "FAIL [{id}]: services_after_deserialize"
                );
                assert_eq!(
                    json!(ctx_des.global_deadline),
                    expected["global_deadline_after_deserialize"],
                    "FAIL [{id}]: global_deadline_after_deserialize"
                );
                assert_eq!(
                    json!(ctx_des.caller_id),
                    expected["caller_id_preserved"],
                    "FAIL [{id}]: caller_id_preserved"
                );

                // `executor_bound_on_first_call` — the receiving node binds its
                // OWN executor to the arriving Context.
                let client = governed_client::governed_client();
                let exec = client.executor();
                let mut ctx_bound = ctx_des.clone();
                ctx_bound.bind_executor(exec.instance_handle()).unwrap();
                assert_eq!(
                    ctx_bound.executor.is_some(),
                    expected["executor_bound_on_first_call"].as_bool().unwrap(),
                    "FAIL [{id}]: executor_bound_on_first_call"
                );
            }
            "distributed_cancel_token_post_deserialize_null" => {
                // Negative invariant (PROTOCOL_SPEC §5.7): cancel_token MUST NOT
                // serialize across process boundaries.
                use apcore::cancel::CancelToken;
                let token = CancelToken::new();
                let ctx_with_token: Context<Value> =
                    Context::create(None, None, Some(token), None, Value::Null, None);
                assert!(
                    ctx_with_token.cancel_token.is_some(),
                    "FAIL [{id}]: pre-condition — cancel_token must be set before serialize"
                );
                let serialized = ctx_with_token.serialize();
                let field_on_the_wire =
                    serialized.as_object().unwrap().contains_key("cancel_token");
                let ctx_des: Context<Value> = Context::deserialize(serialized).unwrap();

                // `cancel_token_after_deserialize`
                assert_eq!(
                    ctx_des.cancel_token.is_none(),
                    expected["cancel_token_after_deserialize"].is_null(),
                    "FAIL [{id}]: cancel_token_after_deserialize"
                );

                // `no_in_context_token_rides_across_processes` — neither the
                // wire form nor the rebuilt Context may carry the token.
                let no_token_rides = !field_on_the_wire && ctx_des.cancel_token.is_none();
                assert_eq!(
                    no_token_rides,
                    expected["no_in_context_token_rides_across_processes"]
                        .as_bool()
                        .unwrap(),
                    "FAIL [{id}]: no_in_context_token_rides_across_processes — \
                     cancel_token present on the wire: {field_on_the_wire}"
                );
            }
            "distributed_global_deadline_post_deserialize_null" => {
                // Negative invariant (PROTOCOL_SPEC §5.7): global_deadline MUST
                // NOT serialize across process boundaries.
                let ctx_with_deadline: Context<Value> =
                    Context::create(None, None, None, None, Value::Null, Some(9_999_999.0));
                assert!(
                    ctx_with_deadline.global_deadline.is_some(),
                    "FAIL [{id}]: pre-condition — global_deadline must be set before serialize"
                );
                let serialized = ctx_with_deadline.serialize();
                let field_on_the_wire = serialized
                    .as_object()
                    .unwrap()
                    .contains_key("global_deadline");
                let ctx_des: Context<Value> = Context::deserialize(serialized).unwrap();

                // `global_deadline_after_deserialize`
                assert_eq!(
                    json!(ctx_des.global_deadline),
                    expected["global_deadline_after_deserialize"],
                    "FAIL [{id}]: global_deadline_after_deserialize"
                );

                // `no_remote_deadline_rides_via_global_deadline_field`
                let no_deadline_rides = !field_on_the_wire && ctx_des.global_deadline.is_none();
                assert_eq!(
                    no_deadline_rides,
                    expected["no_remote_deadline_rides_via_global_deadline_field"]
                        .as_bool()
                        .unwrap(),
                    "FAIL [{id}]: no_remote_deadline_rides_via_global_deadline_field — \
                     global_deadline present on the wire: {field_on_the_wire}"
                );
            }
            "tracestate_carried_inside_traceparent" => {
                let tp_input = &tc["input"]["trace_parent"];
                let tracestate: Vec<(String, String)> = tp_input["tracestate"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|pair| {
                        let arr = pair.as_array().unwrap();
                        (
                            arr[0].as_str().unwrap().to_string(),
                            arr[1].as_str().unwrap().to_string(),
                        )
                    })
                    .collect();
                let trace_parent = TraceParent {
                    version: 0,
                    trace_id: tp_input["trace_id"].as_str().unwrap().to_string(),
                    parent_id: tp_input["parent_id"].as_str().unwrap().to_string(),
                    trace_flags: u8::from_str_radix(tp_input["trace_flags"].as_str().unwrap(), 16)
                        .unwrap(),
                    tracestate: tracestate.clone(),
                };
                let ctx: Context<Value> =
                    Context::create(None, Some(trace_parent), None, None, Value::Null, None);
                assert_eq!(
                    json!(ctx.trace_id),
                    expected["trace_id"],
                    "FAIL [{id}]: trace_id must be inherited from trace_parent"
                );

                // `tracestate_preserved` — every inbound vendor/value pair must
                // survive into the outbound header.
                let headers = apcore::trace_context::TraceContext::inject(&ctx);
                let outbound = headers.get("tracestate").cloned().unwrap_or_default();
                let preserved = tracestate
                    .iter()
                    .all(|(k, v)| outbound.contains(&format!("{k}={v}")));
                assert_eq!(
                    preserved,
                    expected["tracestate_preserved"].as_bool().unwrap(),
                    "FAIL [{id}]: tracestate_preserved — outbound header was {outbound:?}"
                );

                // `no_separate_tracestate_parameter` — TraceParent is the ONLY
                // carrier: the compile-time signature pin above admits no
                // tracestate argument, and a Context built without a
                // TraceParent emits no tracestate at all.
                let bare: Context<Value> =
                    Context::create(None, None, None, None, Value::Null, None);
                let bare_headers = apcore::trace_context::TraceContext::inject(&bare);
                let only_via_trace_parent =
                    !outbound.is_empty() && !bare_headers.contains_key("tracestate");
                assert_eq!(
                    only_via_trace_parent,
                    expected["no_separate_tracestate_parameter"]
                        .as_bool()
                        .unwrap(),
                    "FAIL [{id}]: no_separate_tracestate_parameter — a Context created \
                     without a TraceParent emitted {:?}",
                    bare_headers.get("tracestate")
                );
            }
            _ => panic!("Unhandled context_create fixture case: {id} — add a branch above."),
        }
    }
}

// ---------------------------------------------------------------------------
// Error-recovery metadata: defaults resolved from error code.
//
// For each fixture case, a default error constructed with the given code must
// carry the expected `retryable` and `user_fixable` values.
// ---------------------------------------------------------------------------

#[test]
fn conformance_error_recovery_metadata_defaults() {
    use apcore::errors::{ErrorCode, ModuleError};

    let fixture = load_fixture("error_recovery_metadata");
    for tc in fixture["test_cases"].as_array().unwrap() {
        let id = tc["id"].as_str().unwrap();
        let code_str = tc["code"].as_str().unwrap();
        let expected_retryable = &tc["expected"]["retryable"];
        let expected_user_fixable = &tc["expected"]["user_fixable"];

        // Resolve the wire code string to the typed ErrorCode via serde.
        let code: ErrorCode = serde_json::from_value(Value::String(code_str.to_string()))
            .unwrap_or_else(|e| panic!("FAIL [{id}]: unknown error code '{code_str}': {e}"));

        let err = ModuleError::new(code, "conformance");

        let expected_retryable = if expected_retryable.is_null() {
            None
        } else {
            Some(
                expected_retryable
                    .as_bool()
                    .unwrap_or_else(|| panic!("FAIL [{id}]: retryable must be bool or null")),
            )
        };
        let expected_user_fixable = if expected_user_fixable.is_null() {
            None
        } else {
            Some(
                expected_user_fixable
                    .as_bool()
                    .unwrap_or_else(|| panic!("FAIL [{id}]: user_fixable must be bool or null")),
            )
        };

        assert_eq!(
            err.retryable, expected_retryable,
            "FAIL [{id}]: code '{code_str}' retryable mismatch"
        );
        assert_eq!(
            err.user_fixable, expected_user_fixable,
            "FAIL [{id}]: code '{code_str}' user_fixable mismatch"
        );
    }
}
