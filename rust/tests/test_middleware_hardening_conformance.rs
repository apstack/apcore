//! Core middleware lifecycle cases from the Core fixture.

use async_trait::async_trait;
use serde_json::Value;

use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::middleware::Middleware;

use crate::conformance_env::find_fixtures_root;

fn load_fixture() -> Value {
    let path = find_fixtures_root().join("middleware_lifecycle.json");
    let content = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("Failed to read fixture: {}", path.display()));
    serde_json::from_str(&content).unwrap_or_else(|e| panic!("Invalid JSON: {e}"))
}

fn fixture_case<'a>(fixture: &'a Value, id: &str) -> &'a Value {
    fixture["test_cases"]
        .as_array()
        .expect("test_cases must be an array")
        .iter()
        .find(|c| c["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("fixture case '{id}' not present"))
}

#[test]
fn conformance_async_detection_coroutine_function() {
    let fixture = load_fixture();
    let case = fixture_case(&fixture, "async_detection_coroutine_function");
    // The case carries Python detection guidance; Rust satisfies this rule
    // structurally via `async_trait` and the `Future` trait. The fixture's
    // `is_async` field describes the expected truth value when the language
    // does perform detection — for Rust, the equivalent compile-time fact
    // is that any handler reaching the middleware pipeline is already typed
    // as async (see `Middleware::before/after/on_error` signatures).
    assert_eq!(case["expected"]["is_async"].as_bool(), Some(true));
    assert_eq!(
        case["expected"]["incorrect_method_result"]["result_on_uncalled_function"].as_bool(),
        Some(false),
    );

    // Compile-time witness: the trait methods are async. If this file
    // compiles, the rule is satisfied.
    assert_async_signatures::<IdentityProbeMiddleware>();
}

fn assert_async_signatures<M: Middleware>() {}

// ---------------------------------------------------------------------------
// D-114 — `remove` clears the duplicate-identity entry
// ---------------------------------------------------------------------------
//
// The registry records the FIRST registration so a later duplicate can be traced
// back to it. A stale entry corrupts that record in both directions: it names a
// registration that no longer exists, and `use` / `remove` / `use` — a
// legitimate swap — warns about a duplicate that is not one, which is how an
// operator learns to ignore the warning that will next fire for a real one.
//
// Observed through `identity_registered`, which is the public accessor for the
// duplicate-detection state. Counting log lines would pin the tracing setup
// rather than the decision, and the fixture states the count because the peers
// have no such accessor.

#[derive(Debug)]
struct IdentityProbeMiddleware;

#[async_trait]
impl apcore::middleware::Middleware for IdentityProbeMiddleware {
    fn name(&self) -> &str {
        "audit"
    }

    // The hooks are never invoked: this probe exists to occupy a slot in the
    // duplicate-identity registry, which is what the decision is about.
    async fn before(
        &self,
        _module_id: &str,
        _inputs: Value,
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn after(
        &self,
        _module_id: &str,
        _inputs: Value,
        _output: Value,
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn on_error(
        &self,
        _module_id: &str,
        _inputs: Value,
        _error: &ModuleError,
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }
}

fn identity_probe_manager() -> apcore::middleware::MiddlewareManager {
    apcore::middleware::MiddlewareManager::new()
}

/// A registration with an EXPLICIT identity key, so the two probe registrations
/// share an identity the way two instances of one middleware type would.
fn identity_probe_registration(
) -> apcore::middleware::MiddlewareRegistration<IdentityProbeMiddleware> {
    let mut reg = apcore::middleware::MiddlewareRegistration::new(IdentityProbeMiddleware);
    reg.identity_key = Some("audit".to_string());
    reg
}

/// Replay the fixture's `use` / `remove` sequence and count the duplicate-identity
/// warnings it would emit. `add_with_opts` warns exactly when the identity is
/// already recorded (and `allow_duplicate` is off, as it is here), so the count
/// is read off `identity_registered` immediately before each `use`.
fn replay_duplicate_warnings(manager: &apcore::middleware::MiddlewareManager, case: &Value) -> u64 {
    let name = case["input"]["middleware_name"].as_str().unwrap();
    let mut warnings = 0;
    for op in case["input"]["sequence"].as_array().expect("sequence") {
        match op.as_str().expect("sequence entry") {
            "use" => {
                if manager.identity_registered(name) {
                    warnings += 1;
                }
                manager
                    .add_with_opts(identity_probe_registration())
                    .expect("register");
            }
            "remove" => {
                manager.remove(name);
            }
            other => panic!("unknown sequence entry {other}"),
        }
    }
    warnings
}

#[test]
fn case_remove_clears_the_duplicate_identity_entry() {
    let fixture = load_fixture();
    let case = fixture_case(&fixture, "remove_clears_the_duplicate_identity_entry");
    let name = case["input"]["middleware_name"].as_str().unwrap();

    let manager = identity_probe_manager();
    manager
        .add_with_opts(identity_probe_registration())
        .expect("register");
    assert!(
        manager.identity_registered("audit"),
        "precondition: recorded"
    );

    manager.remove(name);

    assert!(
        !manager.identity_registered("audit"),
        "[{}] a removed registration must not remain in the duplicate-identity registry: \
         the next `use` of the same identity would be reported as colliding with a \
         registration that no longer exists",
        case["id"].as_str().unwrap()
    );

    let replayed = replay_duplicate_warnings(&identity_probe_manager(), case);
    assert_eq!(
        replayed,
        case["expected"]["duplicate_warnings"].as_u64().unwrap(),
        "[{}] duplicate-identity warnings emitted by the sequence",
        case["id"].as_str().unwrap()
    );
}

#[test]
fn case_use_twice_still_warns_about_the_duplicate() {
    // The control. Without it an SDK that simply stopped recording identities
    // passes, and the decision is about CLEARING on removal, not about dropping
    // duplicate detection.
    let fixture = load_fixture();
    let case = fixture_case(&fixture, "use_twice_still_warns_about_the_duplicate");

    let replayed = replay_duplicate_warnings(&identity_probe_manager(), case);
    assert_eq!(
        replayed,
        case["expected"]["duplicate_warnings"].as_u64().unwrap(),
        "[{}] duplicate-identity warnings emitted by the sequence",
        case["id"].as_str().unwrap()
    );

    let manager = identity_probe_manager();
    manager
        .add_with_opts(identity_probe_registration())
        .expect("register");
    manager
        .add_with_opts(identity_probe_registration())
        .expect("register duplicate");

    assert!(
        manager.identity_registered("audit"),
        "[{}] a genuine duplicate must still be detectable",
        case["id"].as_str().unwrap()
    );
    // And removing ONE of two registrations sharing an identity must NOT clear
    // it — duplicate registration warns but succeeds, so this state is reachable
    // and the survivor has to stay visible to duplicate detection.
    manager.remove("audit");
    assert!(
        manager.identity_registered("audit"),
        "[{}] removing one of two registrations sharing an identity must leave the \
         survivor detectable",
        case["id"].as_str().unwrap()
    );
}
