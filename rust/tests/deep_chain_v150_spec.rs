//! Regression tests for spec v1.50.0 (D-103 – D-107) and the verified D11
//! deep-chain findings (DEC-002, STR-1, STR-2, MW-002, ERR-001, ERR-003,
//! ERR-004, OBS-002, SYS-*).
//!
//! Every test here pins a behaviour where apcore-rust answered differently from
//! apcore-python and apcore-typescript while all three test suites were green:
//! the divergence was in the code path taken, never in the signature.

#![allow(clippy::pedantic)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_stream::stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};

use apcore::errors::retryable_for_code;
use apcore::build_minimal_strategy;
use apcore::{
    ChunkStream, ExecutorSettings, Context,
    ErrorCode, Executor,
    Middleware, Module, ModuleError,
    Registry,
};

// ---------------------------------------------------------------------------
// Shared fixtures
// ---------------------------------------------------------------------------

/// Echoes its input; declares no schema so nothing filters the output.
fn registry_with(module_id: &str, module: Box<dyn Module>) -> Arc<Registry> {
    let registry = Registry::new();
    registry
        .register_module(module_id, module)
        .expect("register module");
    Arc::new(registry)
}

fn code_of(err: &ModuleError) -> String {
    err.to_dict()
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

// ===========================================================================
// 2. DEC-002 — the binding annotation parser covers all 13 keys
// ===========================================================================

// 3. D-103 — a null identity stays null
// ===========================================================================

/// Records whether the module saw an identity, and which caller_id.
struct IdentityProbe {
    saw_identity: Arc<AtomicBool>,
    caller_id: Arc<Mutex<Option<String>>>,
}

#[async_trait]
impl Module for IdentityProbe {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn description(&self) -> &'static str {
        "identity probe"
    }
    async fn execute(&self, _inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
        self.saw_identity
            .store(ctx.identity.is_some(), Ordering::SeqCst);
        *self.caller_id.lock().unwrap() = ctx.caller_id.clone();
        Ok(json!({}))
    }
}

// D-103: `@external` is the caller-side ACL sentinel for a null `caller_id`,
// not a principal. An implementation MUST NOT synthesize an `Identity` for a
// call that supplied none — a module written to the spec's own example
// (`if not context.identity: raise "Authentication required"`) must reject the
// call here exactly as it does on the peers.
#[tokio::test]
async fn unauthenticated_call_keeps_identity_null() {
    let saw_identity = Arc::new(AtomicBool::new(false));
    let caller_id = Arc::new(Mutex::new(None));
    let module = IdentityProbe {
        saw_identity: Arc::clone(&saw_identity),
        caller_id: Arc::clone(&caller_id),
    };

    let executor = Executor::with_settings(
        registry_with("executor.d103.probe", Box::new(module)),
        ExecutorSettings::default(),
    );

    executor
        .call("executor.d103.probe", json!({}), None, None)
        .await
        .expect("call succeeds");

    assert!(
        !saw_identity.load(Ordering::SeqCst),
        "a call supplying no identity MUST reach the module with identity == None (D-103)"
    );
    assert_eq!(
        caller_id.lock().unwrap().as_deref(),
        None,
        "a top-level Context carries caller_id = null (§Context.create); `@external` is the \
         ACL's substitution for it, not a value stamped onto the Context — apcore-typescript \
         says so in builtin-steps.ts and apcore-python never writes it either"
    );
}

// ===========================================================================
// 4. D-106 — p99 falls back to the largest finite bucket
// ===========================================================================

// D-106: when every observation overflows the largest finite bucket the
// estimate MUST be that bucket bound, not 0.0. Returning zero reported the
// fastest possible latency for the slowest modules, which disabled latency
// alerting for exactly the modules that should fire it.
// D-106 (second half): the snapshot SHOULD carry the `+Inf` bucket so a
// consumer can tell "no data" from "all overflow".
// ===========================================================================
// 6. D-107 — per-class markers are the only multi-class opt-in
// ===========================================================================

// D-107: `DiscoveryConfig.multi_class` was a FILE-LEVEL toggle citing a config
// key decision-log D-06 removed. Per-class markers are authoritative: a file
// whose classes carry the marker derives one ID per class no matter what the
// (retained, inert) DiscoveryConfig says.
// ===========================================================================
// 7 + 8. STR-1 / STR-2 / MW-002 — the streaming tail
// ===========================================================================

/// Non-streaming module whose output violates its own `output_schema`.
struct BadOutputPlainModule;

#[async_trait]
impl Module for BadOutputPlainModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["value"],
            "properties": { "value": { "type": "integer" } }
        })
    }
    fn description(&self) -> &'static str {
        "bad output, no stream()"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({ "value": "not-an-integer" }))
    }
}

/// Non-streaming module producing a schema-valid output.
struct PlainModule;

#[async_trait]
impl Module for PlainModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn description(&self) -> &'static str {
        "no stream()"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({ "value": 1 }))
    }
}

/// Streaming module with an `x-sensitive` output field, used for MW-002.
struct SensitiveStreamModule;

#[async_trait]
impl Module for SensitiveStreamModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "token": { "type": "string", "x-sensitive": true },
                "value": { "type": "integer" }
            }
        })
    }
    fn description(&self) -> &'static str {
        "streams a sensitive field"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({ "token": "s3cret", "value": 1 }))
    }
    fn stream(&self, _inputs: Value, _ctx: &Context<Value>) -> Option<ChunkStream> {
        Some(Box::pin(stream! {
            yield Ok(json!({ "token": "s3cret" }));
            yield Ok(json!({ "value": 1 }));
        }))
    }
}

/// Rewrites the output in `after()`, and records what it saw.
#[derive(Debug)]
struct AfterMiddleware {
    after_calls: Arc<AtomicUsize>,
    redacted_output: Arc<Mutex<Option<Value>>>,
}

#[async_trait]
impl Middleware for AfterMiddleware {
    fn name(&self) -> &str {
        "after-probe"
    }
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
        output: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        self.after_calls.fetch_add(1, Ordering::SeqCst);
        *self.redacted_output.lock().unwrap() = ctx
            .redacted_output
            .as_ref()
            .map(|m| Value::Object(m.clone().into_iter().collect()));
        let mut out = output;
        out["decorated"] = json!(true);
        Ok(Some(out))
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

async fn drain(
    executor: &Executor,
    module_id: &str,
    inputs: Value,
) -> Vec<Result<Value, ModuleError>> {
    let mut items = Vec::new();
    let mut s = executor.stream(module_id, inputs, None, None);
    while let Some(item) = s.next().await {
        items.push(item);
    }
    items
}

// STR-1: for a module with NO `stream()`, the fallback runs `execute()` and
// must then run the SAME pipeline tail `call()` runs. apcore-python and
// apcore-typescript run the full strategy in Phase 1, so an output violating
// `output_schema` fails the call and yields nothing. The "chunks already
// delivered, cannot un-send" rationale does not apply here — nothing has been
// delivered yet.
#[tokio::test]
async fn stream_fallback_validates_output() {
    let executor = Executor::with_settings(
        registry_with("executor.str1.bad", Box::new(BadOutputPlainModule)),
        ExecutorSettings::default(),
    );

    let items = drain(&executor, "executor.str1.bad", json!({})).await;

    assert!(
        items.iter().all(std::result::Result::is_err),
        "an output violating output_schema MUST fail the call and yield no chunk (STR-1); got {:?}",
        items
            .iter()
            .map(|i| i.as_ref().map(std::string::ToString::to_string))
            .collect::<Vec<_>>()
    );
    let err = items
        .into_iter()
        .find_map(std::result::Result::err)
        .expect("an error item");
    assert_eq!(code_of(&err), "SCHEMA_VALIDATION_ERROR", "{}", err.message);
}

// STR-1 (second half): an after-middleware that transforms the output is
// reflected in what the fallback yields, because the tail actually runs.
#[tokio::test]
async fn stream_fallback_yields_the_after_middleware_output() {
    let after_calls = Arc::new(AtomicUsize::new(0));
    let executor = Executor::with_settings(
        registry_with("executor.str1.plain", Box::new(PlainModule)),
        ExecutorSettings::default(),
    );
    executor
        .use_middleware(Box::new(AfterMiddleware {
            after_calls: Arc::clone(&after_calls),
            redacted_output: Arc::new(Mutex::new(None)),
        }))
        .expect("add middleware");

    let items = drain(&executor, "executor.str1.plain", json!({})).await;
    assert_eq!(items.len(), 1, "one fallback chunk");
    let chunk = items[0].as_ref().expect("chunk").clone();
    assert_eq!(
        chunk["decorated"].as_bool(),
        Some(true),
        "the fallback MUST yield the after-middleware's output (STR-1): {chunk}"
    );
    assert_eq!(
        after_calls.load(Ordering::SeqCst),
        1,
        "after() runs exactly once on the fallback path"
    );
}

// STR-2: Phase 3 must run the ACTUAL strategy's post steps. On the `minimal`
// preset both `output_validation` and `middleware_after` are removed, so a
// streamed call must neither validate nor fire after() — `call()` on the same
// preset skips both, and the two paths may not disagree.
#[tokio::test]
async fn stream_phase3_honours_the_strategy() {
    let after_calls = Arc::new(AtomicUsize::new(0));
    let executor = Executor::with_settings_and_strategy(
        registry_with("executor.str2.stream", Box::new(SensitiveStreamModule)),
        ExecutorSettings::default(),
        build_minimal_strategy(),
    );
    executor
        .use_middleware(Box::new(AfterMiddleware {
            after_calls: Arc::clone(&after_calls),
            redacted_output: Arc::new(Mutex::new(None)),
        }))
        .expect("add middleware");

    let items = drain(&executor, "executor.str2.stream", json!({})).await;
    assert!(
        items.iter().all(std::result::Result::is_ok),
        "the stream itself still succeeds"
    );
    assert_eq!(
        after_calls.load(Ordering::SeqCst),
        0,
        "`minimal` removes middleware_after, so a streamed call MUST NOT fire after() (STR-2)"
    );
}

// MW-002: on the standard strategy, the streamed call's post steps populate
// `context.redacted_output`, so a streamed call's audit record carries the same
// output projection its non-streamed twin does.
#[tokio::test]
async fn streamed_call_populates_redacted_output() {
    let redacted = Arc::new(Mutex::new(None));
    let executor = Executor::with_settings(
        registry_with("executor.mw002.stream", Box::new(SensitiveStreamModule)),
        ExecutorSettings::default(),
    );
    executor
        .use_middleware(Box::new(AfterMiddleware {
            after_calls: Arc::new(AtomicUsize::new(0)),
            redacted_output: Arc::clone(&redacted),
        }))
        .expect("add middleware");

    let items = drain(&executor, "executor.mw002.stream", json!({})).await;
    assert!(items.iter().all(std::result::Result::is_ok), "{items:?}");

    let seen = redacted.lock().unwrap().clone();
    let seen = seen.expect("a streamed call MUST populate context.redacted_output (MW-002)");
    assert_eq!(
        seen["token"].as_str(),
        Some(apcore::REDACTED_VALUE),
        "the x-sensitive field is projected out: {seen}"
    );
}

// ===========================================================================
// 9. ERR-001 — the span attribute carries the canonical wire code
// ===========================================================================

/// Fails with a fixed, recognisable error code.
struct FailingModule;

#[async_trait]
impl Module for FailingModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn description(&self) -> &'static str {
        "always fails"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Err(ModuleError::new(ErrorCode::ModuleTimeout, "too slow"))
    }
}

#[tokio::test]
async fn failure_observation_uses_the_wire_error_code() {
    let executor = Executor::with_settings(
        registry_with("executor.err001.fail", Box::new(FailingModule)),
        ExecutorSettings::default(),
    );
    let observed = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&observed);
    executor.add_observer(Arc::new(move |event| {
        if event.event_type == "executor.call_failed" {
            captured.lock().unwrap().push(event.payload.clone());
        }
    }));
    let _ = executor.call("executor.err001.fail", json!({}), None, None).await;
    let events = observed.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["error_code"], "MODULE_TIMEOUT");
}

// ===========================================================================
// 11. ERR-003 / ERR-004 — recovery metadata
// ===========================================================================

// ERR-003: `TASK_LIMIT_EXCEEDED` resolves to `retryable: true` in apcore-python
// (`_default_retryable = True`) and apcore-typescript (`DEFAULT_RETRYABLE`).
// It was in neither arm here, so it fell to `None` and `RetryMiddleware` — which
// gates on `retryable == Some(true)` in all three — never retried a full task
// pool that the peers do retry.
#[test]
fn task_limit_exceeded_is_retryable() {
    assert_eq!(
        retryable_for_code(ErrorCode::official("TASK_LIMIT_EXCEEDED")),
        Some(true),
        "TASK_LIMIT_EXCEEDED MUST resolve to retryable: true (ERR-003)"
    );
}

// ERR-004: apcore-python and apcore-typescript attach a default `ai_guidance`
// to these five codes; Rust built all five with a bare `ModuleError::new`,
// while already supplying guidance for eight other codes.
#[test]
fn the_five_recovery_codes_carry_ai_guidance() {
    let cases = vec![
        ModuleError::module_not_found("executor.missing"),
        ModuleError::module_disabled("executor.off"),
        ModuleError::module_timeout("executor.slow", 1_000),
        ModuleError::dependency_not_found("executor.a", "executor.b"),
        ModuleError::dependency_version_mismatch("executor.a", "executor.b", ">=2.0.0", "1.0.0"),
    ];
    for err in cases {
        let guidance = err
            .ai_guidance
            .as_deref()
            .unwrap_or_else(|| panic!("{:?} MUST carry ai_guidance (ERR-004)", err.code));
        assert!(
            !guidance.is_empty(),
            "{:?} guidance must not be empty",
            err.code
        );
    }
}

// ERR-004 (routed): the raise sites go through the builders, so a real lookup
// failure carries the guidance rather than only the hand-built error doing so.
#[test]
fn registry_lookup_failure_carries_ai_guidance() {
    let registry = Registry::new();
    let err = registry
        .describe("executor.nope")
        .expect_err("unknown module");
    assert_eq!(code_of(&err), "MODULE_NOT_FOUND");
    assert!(
        err.ai_guidance
            .as_deref()
            .is_some_and(|g| g.contains("registry")),
        "Registry::describe's MODULE_NOT_FOUND MUST carry guidance: {:?}",
        err.ai_guidance
    );
}
