//! Regression coverage for the 0.35 Rust review findings and harness P0 items.
#![allow(clippy::all)]

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::future::BoxFuture;
use futures_util::StreamExt;
use serde_json::{json, Value};

use apcore::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
    ApprovalVerification,
};
use apcore::approval_scope::{
    ApprovalAuditCoordinator, ApprovalAuditGateState, ApprovalDecisionState, ApprovalScope,
    AuthorityScope, ScopedApprovalBinding, ScopedApprovalStore,
};
use apcore::audit::{
    AuditAck, AuditFailurePolicy, AuditRecord, AuditSink, AuditStatus, CommitState, ExecutionState,
    InMemoryAuditSink, ModuleOutcome,
};
use apcore::authorizer::{
    AccessDecision, AuthorizationPhase, AuthorizationRequest, Authorizer, VisibilityDecision,
    VisibilityHint,
};
use apcore::capability::{AccessHint, CapabilityQuery};
use apcore::clock::FakeClock;
use apcore::context::{Context, Identity};
use apcore::entry::{
    compile_bound_entry, compile_entry_scope, project_safe_outcome_for_model, AuditDeclaration,
    BoundEntry, EntryAccessMode, EntryScope, EntrySpec, PublicCatalogueState,
};
use apcore::errors::{
    ErrorCode, ErrorCodeRegistry, ModuleError, AUDIT_POST_COMMIT_FAILED_CODE,
    CORE_035_RESERVED_CODES,
};
use apcore::executor::Executor;
use apcore::governed::GovernedConfig;
use apcore::module::{ChunkStream, Module, ModuleAnnotations};
use apcore::outcome::{
    resolve_invocation_outcome, InvocationStatus, RecoveryAction, ResolveOutcomeInput,
};
use apcore::registry::{ModuleDescriptor, Registry};
use apcore::resources::{
    AdmissionGuard, AdmissionPermit, AdmissionView, CommitResult, CommitResultState,
    OutcomeObserver, PermitOutcomeFacts, ReadonlyResourceMap, ResourceFactory, ResourceLease,
    ResourceScope, RollbackResult, RollbackResultState, UnitOfWork, UnitOfWorkFactory,
};
use apcore::stream_completion::StreamEndReason;
use apcore::{canonical_args_digest, APCore, APCoreOptions};

// ---------------------------------------------------------------------------
// Shared test stubs
// ---------------------------------------------------------------------------

type AsyncFn = Arc<
    dyn Fn(Value, Context<Value>) -> BoxFuture<'static, Result<Value, ModuleError>> + Send + Sync,
>;

struct TestModule {
    ann: ModuleAnnotations,
    input_schema: Value,
    output_schema: Value,
    tags: Vec<String>,
    description: &'static str,
    handler: AsyncFn,
    stream_handler: Option<Arc<dyn Fn(Value, Context<Value>) -> ChunkStream + Send + Sync>>,
}

impl TestModule {
    fn new<F, Fut>(ann: ModuleAnnotations, f: F) -> Self
    where
        F: Fn(Value, Context<Value>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, ModuleError>> + Send + 'static,
    {
        Self {
            ann,
            input_schema: json!({"type": "object"}),
            output_schema: json!({"type": "object"}),
            tags: Vec::new(),
            description: "test module",
            handler: Arc::new(move |inputs, ctx| Box::pin(f(inputs, ctx))),
            stream_handler: None,
        }
    }

    fn with_schemas(mut self, input: Value, output: Value) -> Self {
        self.input_schema = input;
        self.output_schema = output;
        self
    }

    fn with_stream<F>(mut self, f: F) -> Self
    where
        F: Fn(Value, Context<Value>) -> ChunkStream + Send + Sync + 'static,
    {
        self.stream_handler = Some(Arc::new(f));
        self
    }
}

#[async_trait]
impl Module for TestModule {
    fn description(&self) -> &str {
        self.description
    }
    fn input_schema(&self) -> Value {
        self.input_schema.clone()
    }
    fn output_schema(&self) -> Value {
        self.output_schema.clone()
    }
    fn tags(&self) -> Vec<String> {
        self.tags.clone()
    }
    fn annotations(&self) -> ModuleAnnotations {
        self.ann.clone()
    }
    async fn execute(&self, inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
        (self.handler)(inputs, ctx.clone()).await
    }
    fn stream(&self, inputs: Value, ctx: &Context<Value>) -> Option<ChunkStream> {
        self.stream_handler.as_ref().map(|f| f(inputs, ctx.clone()))
    }
}

fn descriptor(id: &str, ann: ModuleAnnotations) -> ModuleDescriptor {
    let mut d: ModuleDescriptor = serde_json::from_value(json!({
        "module_id": id,
        "description": "test module",
        "input_schema": {"type": "object"},
        "output_schema": {"type": "object"}
    }))
    .unwrap();
    d.annotations = Some(ann);
    d
}

fn descriptor_with_schemas(
    id: &str,
    ann: ModuleAnnotations,
    input: Value,
    output: Value,
) -> ModuleDescriptor {
    let mut d: ModuleDescriptor = serde_json::from_value(json!({
        "module_id": id,
        "description": "test module",
        "input_schema": input,
        "output_schema": output
    }))
    .unwrap();
    d.annotations = Some(ann);
    d
}

fn plain_gov() -> GovernedConfig {
    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    gov
}

#[derive(Debug)]
struct RecordingObserver {
    observed: Arc<Mutex<Vec<Value>>>,
}

impl OutcomeObserver for RecordingObserver {
    fn observe(&self, redacted_outcome: &Value) {
        self.observed.lock().unwrap().push(redacted_outcome.clone());
    }
}

#[derive(Debug)]
struct DiscardingSink;

#[async_trait]
impl AuditSink for DiscardingSink {
    fn discards_records(&self) -> bool {
        true
    }
    async fn record(&self, _entry: AuditRecord) -> Result<AuditAck, ModuleError> {
        Ok(AuditAck::ok(""))
    }
}

#[derive(Debug)]
struct RecordingApprovalHandler {
    requests: Mutex<Vec<ApprovalRequest>>,
    status: String,
    pending_correlation_id: Option<String>,
}

impl RecordingApprovalHandler {
    fn new(status: &str) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            status: status.to_string(),
            pending_correlation_id: Some("corr-pending".to_string()),
        }
    }
    fn requests(&self) -> Vec<ApprovalRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl ApprovalHandler for RecordingApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        self.requests.lock().unwrap().push(request.clone());
        let mut result = ApprovalResult::default();
        result.status.clone_from(&self.status);
        if self.status == "pending" {
            result.audit_id.clone_from(&self.pending_correlation_id);
        }
        Ok(result)
    }
    async fn verify_approval(
        &self,
        _credential: &str,
        _binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        Ok(ApprovalVerification {
            valid: true,
            status: "approved".to_string(),
            reason: None,
            approval_correlation_id: None,
        })
    }
    async fn consume_approval(
        &self,
        _credential: &str,
        _binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        Ok(ApprovalConsumeResult {
            consumed: true,
            status: "consumed".to_string(),
            reason: None,
            approval_correlation_id: None,
        })
    }
}

// ---------------------------------------------------------------------------
// Core 0.35 and durable-input error codes are framework-reserved.
// ---------------------------------------------------------------------------

#[test]
fn error_codes_035_reserved_roundtrip_and_collision_guard() {
    let expected = [
        "AUDIT_PRE_DISPATCH_FAILED",
        "RESOURCE_ACQUISITION_FAILED",
        "TRANSACTION_BEGIN_FAILED",
        "TRANSACTION_COMMIT_FAILED",
        "TRANSACTION_COMMIT_UNKNOWN",
        "TRANSACTION_ROLLBACK_FAILED",
        "INPUT_REQUIRED",
        "INPUT_RESUME_UNAVAILABLE",
    ];
    assert_eq!(CORE_035_RESERVED_CODES, expected);
    for code in expected {
        let typed = ErrorCode::Official(code);
        let json_val = serde_json::to_value(typed).unwrap();
        let round: ErrorCode = serde_json::from_value(json_val).unwrap();
        assert_eq!(round, typed, "ErrorCode roundtrip failed for {code}");

        let err = ModuleError::new(typed, "boom");
        assert_eq!(err.retryable, Some(false), "{code} must be non-retryable");
        let back: ModuleError =
            serde_json::from_value(serde_json::to_value(&err).unwrap()).unwrap();
        assert_eq!(back.code, typed, "ModuleError roundtrip downgraded {code}");
        assert_eq!(back.wire_code().as_ref(), code);

        let collision = ModuleError::new_custom(code, "spoof").unwrap_err();
        assert_eq!(collision.code, ErrorCode::ErrorCodeCollision);

        let mut registry = ErrorCodeRegistry::new();
        let mut codes = HashSet::new();
        codes.insert(code.to_string());
        let err = registry.register("user.module", &codes).unwrap_err();
        assert_eq!(err.code, ErrorCode::ErrorCodeCollision);
    }
}

// ---------------------------------------------------------------------------
// Finding #1: APCoreOptions governance fields are reachable
// ---------------------------------------------------------------------------

#[tokio::test]
async fn apcore_from_options_wires_all_fields_and_defaults_local_zero() {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let client = APCore::from_options(APCoreOptions {
        outcome_observers: vec![Arc::new(RecordingObserver {
            observed: Arc::clone(&observed),
        })],
        ..APCoreOptions::default()
    });
    {
        let gov = client.executor().governed_config().unwrap();
        assert!(gov.authorizer.is_none());
        assert!(gov.local_zero_config);
        assert!(gov.audit_disabled);
    }
    client
        .register(
            "demo.echo",
            Box::new(TestModule::new(
                ModuleAnnotations::default(),
                |inputs, _| async move { Ok(inputs) },
            )),
        )
        .unwrap();
    let output = client
        .call("demo.echo", json!({"ok": true}), None, None)
        .await
        .unwrap();
    assert_eq!(output, json!({"ok": true}));
    assert_eq!(observed.lock().unwrap().len(), 1);

    let sink = Arc::new(InMemoryAuditSink::default());
    let client = APCore::from_options(APCoreOptions {
        authorizer: Some(Arc::new(apcore::AllowAllAuthorizer)),
        audit_sink: Some(Arc::clone(&sink) as Arc<dyn AuditSink>),
        audit_failure_policy: Some(AuditFailurePolicy::FailClosed),
        ..APCoreOptions::default()
    });
    let gov = client.executor().governed_config().unwrap();
    assert!(gov.authorizer.is_some());
    assert!(gov.audit_sink.is_some());
    assert!(!gov.local_zero_config);
    assert!(!gov.audit_disabled);

    let err = APCore::try_from_options(APCoreOptions {
        audit_sink: Some(Arc::new(DiscardingSink)),
        ..APCoreOptions::default()
    })
    .err()
    .expect("discarding sink must be rejected");
    assert_eq!(err.code, ErrorCode::Official("CONFIG_INVALID"));

    let exec = Executor::in_memory_governed(Registry::new(), plain_gov());
    let err = APCore::try_from_options(APCoreOptions {
        executor: Some(exec),
        policy: Some(apcore::ExecutionPolicy::default()),
        ..APCoreOptions::default()
    })
    .err()
    .expect("executor + assembly options must conflict");
    assert_eq!(err.code, ErrorCode::Official("CONFIG_INVALID"));
}

// ---------------------------------------------------------------------------
// Finding #2: interaction cancellation classification uses CancelReason
// ---------------------------------------------------------------------------

#[tokio::test]
async fn interaction_cancellation_classifies_by_reason() {
    let pending_handler: apcore::ElicitationHandler =
        Arc::new(|_| Box::pin(std::future::pending()));
    for (reason, expected) in [
        (apcore::CancelReason::Timeout, ErrorCode::ModuleTimeout),
        (
            apcore::CancelReason::BudgetExceeded,
            ErrorCode::CallBudgetExceeded,
        ),
        (
            apcore::CancelReason::CallerCancelled,
            ErrorCode::ExecutionCancelled,
        ),
    ] {
        let token = apcore::CancelToken::new();
        token.cancel_with_reason(reason);
        let ctx = Context::<Value>::create(None, None, Some(token), None, Value::Null, None)
            .with_elicitation_handler(Some(Arc::clone(&pending_handler)));
        let err = ctx
            .elicit("continue?", json!({"type": "object"}))
            .await
            .unwrap_err();
        assert_eq!(err.code, expected, "reason {reason:?}");
        if expected == ErrorCode::ExecutionCancelled {
            assert_eq!(
                err.details.get("reason").and_then(Value::as_str),
                Some(reason.as_str())
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Finding #3 / #11: capability access hint includes policy + merged flags
// ---------------------------------------------------------------------------

#[tokio::test]
async fn callable_access_hint_includes_policy_and_merged_approval() {
    let ann = ModuleAnnotations {
        readonly: true,
        destructive: true,
        requires_approval: false,
        open_world: false,
        ..ModuleAnnotations::default()
    };
    let reg = Arc::new(Registry::new());
    reg.register(
        "demo.destructive",
        Box::new(TestModule::new(
            ann.clone(),
            |_, _| async move { Ok(json!({})) },
        )),
        descriptor("demo.destructive", ann),
    )
    .unwrap();

    let mut local = GovernedConfig::default();
    local.local_zero_config = true;
    local.audit_disabled = true;
    let ex = Executor::in_memory_governed(Arc::clone(&reg), local);
    assert_eq!(
        ex.callable_access_hint("demo.destructive", None),
        Some(AccessHint::RequiresApproval)
    );
    let page = ex.list_callable(None, CapabilityQuery::default()).unwrap();
    assert_eq!(page.items[0].access_hint, AccessHint::RequiresApproval);

    let ex_auth = Executor::in_memory_governed(Arc::clone(&reg), plain_gov());
    assert_eq!(
        ex_auth.callable_access_hint("demo.destructive", None),
        Some(AccessHint::RequiresApproval)
    );
}

// ---------------------------------------------------------------------------
// Finding #5 / #9 / R01: Public BoundEntry and fallback denial audit
// ---------------------------------------------------------------------------

fn public_spec(allowed: Vec<&str>, open_world: bool) -> EntrySpec {
    EntrySpec {
        mode: EntryAccessMode::Public,
        remote: true,
        audit: AuditDeclaration::Required,
        sink_present: true,
        public_catalogue_state: PublicCatalogueState::ExactPublicReadonly,
        public_open_world: Some(open_world),
        public_allow_open_world: open_world,
        public_resource_scope: open_world.then(|| "public-scope".to_string()),
        allowed_targets: Some(allowed.into_iter().map(str::to_string).collect()),
        ..EntrySpec::default()
    }
}

#[tokio::test]
async fn public_entry_target_contract() {
    let path = crate::conformance_env::find_fixtures_root().join("public_entry_targets.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in fixture["test_cases"].as_array().unwrap() {
        let registry = Arc::new(Registry::new());
        let module_id = "pub.read";
        let live = ModuleAnnotations {
            readonly: true,
            open_world: case["live_open_world"].as_bool().unwrap_or(false),
            ..Default::default()
        };
        let mut descriptor = descriptor(module_id, live.clone());
        descriptor.annotations =
            case.get("descriptor_annotations")
                .map(|flags| ModuleAnnotations {
                    readonly: flags["readonly"].as_bool().unwrap(),
                    open_world: flags["open_world"].as_bool().unwrap(),
                    ..Default::default()
                });
        registry
            .register(
                module_id,
                Box::new(TestModule::new(live, |inputs, _| async move { Ok(inputs) })),
                descriptor,
            )
            .unwrap();
        let allowed = case["allowed_targets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap())
            .collect();
        let mut spec = public_spec(allowed, false);
        if let Some(version) = case["grant_version"].as_str() {
            spec.open_world_grants
                .push(apcore::entry::PublicOpenWorldGrant {
                    module_id: module_id.into(),
                    module_version: version.into(),
                    resource_scope: "read-api".into(),
                });
        }
        let entry = compile_bound_entry(
            registry,
            &spec,
            None,
            Some(Arc::new(InMemoryAuditSink::default())),
            HashMap::new(),
        )
        .unwrap();
        let expected = &case["expected"];
        let observed = !entry
            .discover(None, CapabilityQuery::default())
            .unwrap()
            .items
            .is_empty();
        assert_eq!(
            json!(observed),
            expected["allowed"],
            "visibility for {}",
            case["id"]
        );
        let outcome = entry
            .invoke(module_id, json!({}), None, None)
            .await
            .unwrap();
        assert_eq!(
            json!(outcome.status == InvocationStatus::Succeeded),
            expected["allowed"],
            "invocation for {}",
            case["id"]
        );
    }
}

#[test]
fn remote_readiness_checks_the_entire_scope_and_registry() {
    let registry = Arc::new(Registry::new());
    registry
        .register_module(
            "demo.read",
            Box::new(TestModule::new(
                ModuleAnnotations {
                    readonly: true,
                    open_world: false,
                    ..Default::default()
                },
                |inputs, _| async move { Ok(inputs) },
            )),
        )
        .unwrap();
    let entry = compile_bound_entry(
        Arc::clone(&registry),
        &public_spec(vec!["demo.read"], false),
        None,
        Some(Arc::new(InMemoryAuditSink::default())),
        HashMap::new(),
    )
    .unwrap();
    assert!(entry.remote_governance_ready());

    let mut different_scope = entry.scope().clone();
    different_scope.policy_revision = "different-policy".to_string();
    let mismatched = BoundEntry::new(
        registry,
        Arc::clone(entry.executor()),
        different_scope,
        HashMap::new(),
    );
    assert!(!mismatched.remote_governance_ready());
    let other_registry = BoundEntry::new(
        Arc::new(Registry::new()),
        Arc::clone(entry.executor()),
        entry.scope().clone(),
        HashMap::new(),
    );
    assert!(!other_registry.remote_governance_ready());
    entry.close();
    assert!(!entry.remote_governance_ready());
}

#[tokio::test]
async fn public_entry_rejects_live_gated_module_and_ungranted_version() {
    // Trigger A: live annotations destructive/requires_approval while descriptor says readonly.
    let executed = Arc::new(AtomicBool::new(false));
    let exec_flag = Arc::clone(&executed);
    let live = ModuleAnnotations {
        readonly: true,
        destructive: true,
        requires_approval: true,
        open_world: false,
        ..ModuleAnnotations::default()
    };
    let desc_ann = ModuleAnnotations {
        readonly: true,
        destructive: false,
        requires_approval: false,
        open_world: false,
        ..ModuleAnnotations::default()
    };
    let reg = Arc::new(Registry::new());
    reg.register(
        "calc",
        Box::new(TestModule::new(live, move |_, _| {
            let flag = Arc::clone(&exec_flag);
            async move {
                flag.store(true, Ordering::SeqCst);
                Ok(json!({}))
            }
        })),
        descriptor("calc", desc_ann),
    )
    .unwrap();
    let sink = Arc::new(InMemoryAuditSink::default());
    let entry = compile_bound_entry(
        Arc::clone(&reg),
        &public_spec(vec!["calc"], false),
        None,
        Some(Arc::clone(&sink) as Arc<dyn AuditSink>),
        HashMap::new(),
    )
    .unwrap();
    let outcome = entry.invoke("calc", json!({}), None, None).await.unwrap();
    assert_eq!(outcome.status, InvocationStatus::Denied);
    assert_eq!(outcome.error.unwrap().code, "ACL_DENIED");
    assert!(!executed.load(Ordering::SeqCst));
    let handle = reg.current_generation_handle("calc", None).unwrap();
    assert_eq!(reg.active_leases(&handle), 0);
    let err = entry.call("calc", json!({}), None, None).await.unwrap_err();
    assert_eq!(err.wire_code(), "ACL_DENIED");
    assert!(sink
        .records()
        .iter()
        .any(|r| r.phase == apcore::AuditPhase::Outcome
            && r.error_code.as_deref() == Some("ACL_DENIED")));
    assert!(sink.records().iter().all(|r| r.redacted_inputs.is_none()
        && r.redacted_output.is_none()
        && r.canonical_args_digest.is_none()));

    // Trigger B: older version is open_world with no grant; newer version is granted.
    let v1_hit = Arc::new(AtomicBool::new(false));
    let v2_hit = Arc::new(AtomicBool::new(false));
    let open_ann = ModuleAnnotations {
        readonly: true,
        destructive: false,
        requires_approval: false,
        open_world: true,
        ..ModuleAnnotations::default()
    };
    let reg2 = Arc::new(Registry::new());
    let v1_flag = Arc::clone(&v1_hit);
    reg2.register_versioned(
        "search.web",
        Box::new(TestModule::new(open_ann.clone(), move |_, _| {
            let flag = Arc::clone(&v1_flag);
            async move {
                flag.store(true, Ordering::SeqCst);
                Ok(json!({"version": "1.0.0"}))
            }
        })),
        Some("1.0.0"),
        None,
    )
    .unwrap();
    let v2_flag = Arc::clone(&v2_hit);
    reg2.register_versioned(
        "search.web",
        Box::new(TestModule::new(open_ann, move |_, _| {
            let flag = Arc::clone(&v2_flag);
            async move {
                flag.store(true, Ordering::SeqCst);
                Ok(json!({"version": "2.0.0"}))
            }
        })),
        Some("2.0.0"),
        None,
    )
    .unwrap();
    let mut grants = HashMap::new();
    grants.insert(
        ("search.web".to_string(), "2.0.0".to_string()),
        "public-scope".to_string(),
    );
    let sink2 = Arc::new(InMemoryAuditSink::default());
    let entry2 = compile_bound_entry(
        Arc::clone(&reg2),
        &public_spec(vec!["search.web"], true),
        None,
        Some(Arc::clone(&sink2) as Arc<dyn AuditSink>),
        grants,
    )
    .unwrap();
    let denied = entry2
        .invoke("search.web", json!({}), None, Some("1.0.0"))
        .await
        .unwrap();
    assert_eq!(denied.status, InvocationStatus::Denied);
    assert!(!v1_hit.load(Ordering::SeqCst));
    let allowed = entry2
        .invoke("search.web", json!({}), None, Some("2.0.0"))
        .await
        .unwrap();
    assert_eq!(allowed.status, InvocationStatus::Succeeded);
    assert!(v2_hit.load(Ordering::SeqCst));
}

#[tokio::test]
async fn public_entry_discovers_only_allowlisted_targets() {
    let ann = ModuleAnnotations {
        readonly: true,
        destructive: false,
        requires_approval: false,
        open_world: false,
        ..ModuleAnnotations::default()
    };
    let reg = Arc::new(Registry::new());
    for id in ["pub.allowed", "pub.other"] {
        reg.register(
            id,
            Box::new(TestModule::new(
                ann.clone(),
                |_, _| async move { Ok(json!({})) },
            )),
            descriptor(id, ann.clone()),
        )
        .unwrap();
    }
    let sink = Arc::new(InMemoryAuditSink::default());
    let entry = compile_bound_entry(
        Arc::clone(&reg),
        &public_spec(vec!["pub.allowed"], false),
        None,
        Some(sink as Arc<dyn AuditSink>),
        HashMap::new(),
    )
    .unwrap();
    let page = entry.discover(None, CapabilityQuery::default()).unwrap();
    let ids: Vec<&str> = page.items.iter().map(|i| i.module_id.as_str()).collect();
    assert_eq!(ids, vec!["pub.allowed"]);
}

#[tokio::test]
async fn bound_entry_fallback_denial_audits_identity_clock_and_best_effort() {
    let clock = Arc::new(FakeClock::new(5000, Some(1_700_000_000_000)));
    let registry = Arc::new(Registry::new());
    registry
        .register_module(
            "demo.echo",
            Box::new(TestModule::new(
                ModuleAnnotations::default(),
                |inputs, _| async move { Ok(inputs) },
            )),
        )
        .unwrap();
    let sink = Arc::new(InMemoryAuditSink::new(false, None));
    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov.audit_sink = Some(Arc::clone(&sink) as Arc<dyn AuditSink>);
    gov.clock = Some(clock.clone());
    gov.audit_failure_policy = AuditFailurePolicy::FailOpen;
    let executor = Arc::new(Executor::in_memory_governed(Arc::clone(&registry), gov));
    let scope = inspect_scope_for_local_best_effort();
    let entry = BoundEntry::new(registry, executor, scope, HashMap::new());

    let mut attrs = HashMap::new();
    attrs.insert("partition_id".to_string(), json!("p1"));
    let identity = Identity::new("alice".into(), "user".into(), vec!["admin".into()], attrs);
    let mut ctx = Context::new(identity);
    ctx.caller_id = Some("caller-1".into());

    let outcome = entry
        .invoke("demo.echo", json!({}), Some(&ctx), None)
        .await
        .unwrap();
    assert_eq!(outcome.status, InvocationStatus::Denied);
    assert_eq!(outcome.audit_status, AuditStatus::DroppedFailOpen);

    let _ = entry
        .call("demo.echo", json!({}), Some(&ctx), None)
        .await
        .unwrap_err();
    let records = sink.records();
    assert_eq!(records.len(), 2);
    for record in &records {
        assert_eq!(record.monotonic_ms, 5000);
        assert_eq!(record.wall_utc_ms, Some(1_700_000_000_000));
        let identity = record.identity.as_ref().expect("identity projected");
        assert_eq!(identity["id"], json!("alice"));
        assert_eq!(identity["type"], json!("user"));
        assert_eq!(identity["roles"], json!(["admin"]));
    }
}

fn inspect_scope_for_local_best_effort() -> EntryScope {
    let spec = EntrySpec {
        mode: EntryAccessMode::Local,
        audit: AuditDeclaration::BestEffort,
        sink_present: true,
        allowed_targets: Some(vec!["other.module".to_string()]),
        ..EntrySpec::default()
    };
    compile_entry_scope(&spec).unwrap()
}

#[tokio::test]
async fn bound_entry_stream_denies_out_of_scope_target_with_audit() {
    let registry = Arc::new(Registry::new());
    registry
        .register_module(
            "demo.echo",
            Box::new(TestModule::new(
                ModuleAnnotations::default(),
                |inputs, _| async move { Ok(inputs) },
            )),
        )
        .unwrap();
    let sink = Arc::new(InMemoryAuditSink::default());
    let mut gov = plain_gov();
    gov.audit_sink = Some(Arc::clone(&sink) as Arc<dyn AuditSink>);
    let executor = Arc::new(Executor::in_memory_governed(Arc::clone(&registry), gov));
    let scope = inspect_scope_for_local_best_effort();
    let entry = BoundEntry::new(registry, executor, scope, HashMap::new());
    let mut stream = entry.stream("demo.echo", json!({}), None, None);
    let item = stream.next().await.expect("stream item");
    assert_eq!(item.unwrap_err().wire_code(), "ACL_DENIED");
    assert!(stream.next().await.is_none());
    let (mut chunks, comp) = entry.stream_with_completion("demo.echo", json!({}), None, None);
    let err = chunks.next().await.unwrap().unwrap_err();
    assert_eq!(err.wire_code(), "ACL_DENIED");
    drop(chunks);
    let comp = comp.await;
    assert_eq!(comp.error_code.as_deref(), Some("ACL_DENIED"));
    assert!(
        sink.records()
            .iter()
            .filter(|r| r.phase == apcore::AuditPhase::Outcome)
            .count()
            >= 2
    );
}

// ---------------------------------------------------------------------------
// Finding #7 / #6: outcome promotion error messages and safe model projection
// ---------------------------------------------------------------------------

fn base_outcome_input() -> ResolveOutcomeInput {
    ResolveOutcomeInput {
        invocation_id: "inv-1".into(),
        attempt_id: "att-1".into(),
        trace_id: "trace".into(),
        idempotency_key: None,
        audit_id: Some("aud-1".into()),
        execution_state: ExecutionState::Executed,
        module_outcome: ModuleOutcome::Ok,
        commit_state: CommitState::NotApplicable,
        audit_status: AuditStatus::Recorded,
        output: Some(json!({})),
        module_error_code: None,
        error_code: None,
        error_message: None,
        approval: None,
        transient_retryable: false,
        pending_audit_activation_failed: false,
        diagnostics: vec![],
    }
}

#[test]
fn outcome_promotion_overwrites_stale_underlying_error_message() {
    let mut input = base_outcome_input();
    input.audit_status = AuditStatus::PostCommitFailed;
    input.error_code = Some("MODULE_EXECUTE_ERROR".into());
    input.error_message = Some("underlying module failure".into());
    let out = resolve_invocation_outcome(input);
    let err = out.error.unwrap();
    assert_eq!(err.code, AUDIT_POST_COMMIT_FAILED_CODE);
    assert_ne!(err.message, "underlying module failure");
    assert!(err.message.contains("Post-dispatch"));

    let mut input = base_outcome_input();
    input.audit_status = AuditStatus::ReservationFailed;
    input.error_code = Some("ACL_DENIED".into());
    input.error_message = Some("stale denial text".into());
    let err = resolve_invocation_outcome(input).error.unwrap();
    assert_eq!(err.code, "AUDIT_RESERVATION_FAILED");
    assert_ne!(err.message, "stale denial text");

    let mut input = base_outcome_input();
    input.execution_state = ExecutionState::NotExecuted;
    input.audit_status = AuditStatus::PreDispatchOutcomeFailed;
    input.error_code = Some("APPROVAL_PENDING".into());
    input.error_message = Some("Approval pending".into());
    let err = resolve_invocation_outcome(input).error.unwrap();
    assert_eq!(err.code, "AUDIT_PRE_DISPATCH_FAILED");
    assert_ne!(err.message, "Approval pending");
}

#[test]
fn safe_model_projection_maps_invalid_input_codes() {
    for code in ["GENERAL_INVALID_INPUT", "INVALID_MODULE_ID"] {
        let mut input = base_outcome_input();
        input.execution_state = ExecutionState::NotExecuted;
        input.module_outcome = ModuleOutcome::Unknown;
        input.output = None;
        input.error_code = Some(code.into());
        input.error_message = Some("bad".into());
        let outcome = resolve_invocation_outcome(input);
        let projected = project_safe_outcome_for_model(&outcome);
        assert_eq!(
            projected["error"]["message"],
            json!("Invalid input"),
            "{code}"
        );
    }
}

// ---------------------------------------------------------------------------
// Finding #8 / #10: registry slot lookup and safe_unregister leak
// ---------------------------------------------------------------------------

#[test]
fn registry_get_slot_module_rejects_unknown_explicit_slot() {
    let registry = Registry::new();
    registry
        .register_module(
            "demo.slot",
            Box::new(TestModule::new(
                ModuleAnnotations::default(),
                |_, _| async move { Ok(json!({})) },
            )),
        )
        .unwrap();
    assert!(registry
        .get_slot_module("demo.slot", Some("1.0.0"))
        .is_some());
    assert!(registry
        .get_slot_module("demo.slot", Some("9.9.9"))
        .is_none());
    assert!(registry.get_slot_module("demo.slot", None).is_some());
}

#[tokio::test]
async fn registry_safe_unregister_defers_without_leaking_core() {
    struct DropModule(Arc<AtomicBool>);
    impl Drop for DropModule {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    #[async_trait]
    impl Module for DropModule {
        fn description(&self) -> &str {
            "drop tracker"
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        async fn execute(&self, _: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
            Ok(json!({}))
        }
    }

    let dropped = Arc::new(AtomicBool::new(false));
    let registry = Registry::new();
    registry
        .register_module("demo.leak", Box::new(DropModule(Arc::clone(&dropped))))
        .unwrap();
    let handle = registry
        .current_generation_handle("demo.leak", None)
        .unwrap();
    let lease = registry.acquire_generation_lease(&handle, None).unwrap();
    assert_eq!(registry.active_leases(&handle), 1);
    let clean = registry.safe_unregister("demo.leak", 5).await.unwrap();
    assert!(!clean);
    drop(lease);
    tokio::time::sleep(Duration::from_millis(30)).await;
    drop(registry);
    assert!(
        dropped.load(Ordering::SeqCst),
        "RegistryCore must be deallocated after deferred removal (no mem::forget leak)"
    );
}

// ---------------------------------------------------------------------------
// Finding #26: rejected grant is terminal
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rejected_approval_grant_cannot_become_approved_or_consumed() {
    let store = ScopedApprovalStore::new();
    let core = ApprovalBinding {
        registry_namespace: "ns".into(),
        resolved_module_id: "mod.x".into(),
        module_version: "1.0.0".into(),
        version_slot: "1.0.0".into(),
        registration_generation: 1,
        caller_id: None,
        identity_projection: None,
        canonical_args_digest: "d".into(),
        digest_encoding_version: "apcore-canon-v1".into(),
        scope: None,
    };
    let scope = ApprovalScope::try_new("entry", "p", AuthorityScope::default(), "req", 0).unwrap();
    let binding = ScopedApprovalBinding::new(core, scope);
    let (credential, correlation) =
        store.create_pending_grant(Some(binding.clone()), "att", false, None, None);
    assert!(store.record_human_decision(&correlation, ApprovalDecisionState::Rejected));
    assert!(
        !store.record_human_decision(&correlation, ApprovalDecisionState::Approved),
        "rejected is terminal"
    );
    assert!(
        !store
            .consume_scoped(&credential, Some(&binding), 10, None)
            .await
            .consumed
    );
}

// ---------------------------------------------------------------------------
// Finding #14 / #21: attempt_id propagation and Identity scopes
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct StoreBackedHandler {
    store: Arc<ScopedApprovalStore>,
}

#[async_trait]
impl ApprovalHandler for StoreBackedHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        let attempt_id = request
            .attempt_id
            .clone()
            .expect("ApprovalRequest must carry Core's attempt_id");
        let binding = request.binding.as_ref().expect("binding");
        let scope = binding.scope.clone().expect("scope");
        let core = ApprovalBinding {
            scope: None,
            ..binding.clone()
        };
        let (_, correlation) = self.store.create_pending_grant(
            Some(ScopedApprovalBinding::new(core, scope)),
            attempt_id,
            true,
            None,
            None,
        );
        let mut result = ApprovalResult::default();
        result.status = "pending".to_string();
        result.audit_id = Some(correlation);
        Ok(result)
    }
    async fn verify_approval(
        &self,
        _credential: &str,
        _binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        Ok(ApprovalVerification {
            valid: false,
            status: "rejected".into(),
            reason: Some("unused".into()),
            approval_correlation_id: None,
        })
    }
    async fn consume_approval(
        &self,
        _credential: &str,
        _binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        Ok(ApprovalConsumeResult {
            consumed: false,
            status: "rejected".into(),
            reason: Some("unused".into()),
            approval_correlation_id: None,
        })
    }
}

#[tokio::test]
async fn pending_approval_attempt_id_matches_store_grant_and_confirms() {
    let store = Arc::new(ScopedApprovalStore::new());
    let reg = Arc::new(Registry::new());
    let ann = ModuleAnnotations {
        requires_approval: true,
        ..ModuleAnnotations::default()
    };
    reg.register(
        "billing.refund",
        Box::new(TestModule::new(
            ann.clone(),
            |_, _| async move { Ok(json!({})) },
        )),
        descriptor("billing.refund", ann),
    )
    .unwrap();
    let sink = Arc::new(InMemoryAuditSink::default());
    let mut gov = plain_gov();
    gov.audit_sink = Some(Arc::clone(&sink) as Arc<dyn AuditSink>);
    gov.approval_handler = Some(Arc::new(StoreBackedHandler {
        store: Arc::clone(&store),
    }));
    gov.approval_audit_coordinator = Some(Arc::clone(&store) as Arc<dyn ApprovalAuditCoordinator>);
    let executor = Executor::in_memory_governed(Arc::clone(&reg), gov);
    let outcome = executor
        .invoke("billing.refund", json!({}), None, None)
        .await;
    assert_eq!(outcome.status, InvocationStatus::PendingApproval);
    let correlation = outcome
        .approval
        .as_ref()
        .and_then(|a| a.approval_correlation_id.clone())
        .expect("pending correlation id");
    let (decision, gate, consumption) = store.get_state(&correlation).expect("grant exists");
    assert_eq!(decision, ApprovalDecisionState::Pending);
    assert_eq!(gate, ApprovalAuditGateState::Confirmed);
    assert_eq!(
        consumption,
        apcore::approval_scope::ApprovalConsumptionState::Unused
    );
    let pending_record = sink
        .records()
        .into_iter()
        .find(|r| r.phase == apcore::AuditPhase::Outcome)
        .expect("pending outcome record");
    assert_eq!(
        pending_record.approval_status,
        apcore::audit::AuditApprovalStatus::Pending
    );
    assert_eq!(
        pending_record.approval_correlation_id.as_deref(),
        Some(correlation.as_str())
    );
    assert!(pending_record.canonical_args_digest.is_some());
}

#[tokio::test]
async fn identity_scopes_flow_into_approval_scope() {
    let handler = Arc::new(RecordingApprovalHandler::new("approved"));
    let reg = Arc::new(Registry::new());
    let ann = ModuleAnnotations {
        requires_approval: true,
        ..ModuleAnnotations::default()
    };
    reg.register(
        "billing.refund",
        Box::new(TestModule::new(ann.clone(), |_, _| async move {
            Ok(json!({"ok": true}))
        })),
        descriptor("billing.refund", ann),
    )
    .unwrap();
    let mut gov = plain_gov();
    gov.approval_handler = Some(handle_clone(&handler));
    let executor = Executor::in_memory_governed(Arc::clone(&reg), gov);
    let identity = Identity::new("alice".into(), "user".into(), vec![], HashMap::new())
        .with_authority(Some(vec!["billing:read".into()]), Some("issuer-1".into()))
        .unwrap();
    let mut ctx = Context::new(identity);
    ctx.caller_id = Some("caller".into());
    executor
        .call("billing.refund", json!({}), Some(&ctx), None)
        .await
        .unwrap();
    let requests = handler.requests();
    assert_eq!(requests.len(), 1);
    let scope = requests[0]
        .binding
        .as_ref()
        .and_then(|b| b.scope.as_ref())
        .expect("binding scope");
    assert!(
        scope.authority_scope.scopes.contains("billing:read"),
        "verified identity scopes must flow into ApprovalScope"
    );
}

fn handle_clone(handler: &Arc<RecordingApprovalHandler>) -> Arc<dyn ApprovalHandler> {
    Arc::clone(handler) as Arc<dyn ApprovalHandler>
}

// ---------------------------------------------------------------------------
// Finding #15 / #16: fail-open audit facts and cancelled commit state
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fail_open_failing_sink_reports_dropped_fail_open_and_truthful_commit() {
    let reg = Arc::new(Registry::new());
    reg.register_module(
        "demo.echo",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            |_, _| async move { Ok(json!({})) },
        )),
    )
    .unwrap();

    // ACL_DENIED under FailOpen + failing sink -> dropped_fail_open, not pre_dispatch_outcome_failed.
    let sink = Arc::new(InMemoryAuditSink::new(false, None));
    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(Arc::new(apcore::DenyAllAuthorizer::default()));
    gov.audit_sink = Some(sink as Arc<dyn AuditSink>);
    gov.audit_failure_policy = AuditFailurePolicy::FailOpen;
    gov.unit_of_work_factory = Some(Arc::new(TestUowFactory {
        rollback: RollbackResultState::RolledBack,
        cancel_on_begin: false,
    }));
    let ex = Executor::in_memory_governed(Arc::clone(&reg), gov);
    let out = ex.invoke("demo.echo", json!({}), None, None).await;
    assert_eq!(out.status, InvocationStatus::Denied);
    assert_eq!(out.audit_status, AuditStatus::DroppedFailOpen);
    assert_eq!(out.commit_state, CommitState::NotStarted);

    // APPROVAL_PENDING under FailOpen + failing sink must not become AUDIT_PRE_DISPATCH_FAILED.
    let sink = Arc::new(InMemoryAuditSink::new(false, None));
    let handler = Arc::new(RecordingApprovalHandler::new("pending"));
    let ann = ModuleAnnotations {
        requires_approval: true,
        ..ModuleAnnotations::default()
    };
    reg.register(
        "demo.gated",
        Box::new(TestModule::new(
            ann.clone(),
            |_, _| async move { Ok(json!({})) },
        )),
        descriptor("demo.gated", ann),
    )
    .unwrap();
    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov.audit_sink = Some(sink as Arc<dyn AuditSink>);
    gov.audit_failure_policy = AuditFailurePolicy::FailOpen;
    gov.approval_handler = Some(handle_clone(&handler));
    let ex = Executor::in_memory_governed(Arc::clone(&reg), gov);
    let out = ex.invoke("demo.gated", json!({}), None, None).await;
    assert_eq!(out.status, InvocationStatus::PendingApproval);
    assert_eq!(out.audit_status, AuditStatus::DroppedFailOpen);
    assert_eq!(
        out.error.as_ref().map(|e| e.code.as_str()),
        Some("APPROVAL_PENDING")
    );
    assert!(out.approval.is_some());
}

#[tokio::test]
async fn cancelled_invocation_preserves_rolled_back_commit_state() {
    let reg = Arc::new(Registry::new());
    reg.register(
        "mod.cancel",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            |_, ctx| async move {
                if let Some(token) = &ctx.cancel_token {
                    token.cancel();
                }
                Ok(json!({}))
            },
        )),
        descriptor("mod.cancel", ModuleAnnotations::default()),
    )
    .unwrap();
    let mut gov = plain_gov();
    gov.unit_of_work_factory = Some(Arc::new(TestUowFactory {
        rollback: RollbackResultState::RolledBack,
        cancel_on_begin: false,
    }));
    let ex = Executor::in_memory_governed(Arc::clone(&reg), gov);
    let out = ex.invoke("mod.cancel", json!({}), None, None).await;
    assert_eq!(out.module_outcome, ModuleOutcome::Cancelled);
    assert_eq!(out.commit_state, CommitState::RolledBack);
}

// ---------------------------------------------------------------------------
// Finding #18: cancellation after UnitOfWork::begin keeps rollback state
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct TestUow {
    rollback: RollbackResultState,
}

#[async_trait]
impl UnitOfWork for TestUow {
    fn value(&self) -> Arc<dyn Any + Send + Sync> {
        Arc::new(())
    }
    async fn commit(self: Box<Self>) -> CommitResult {
        CommitResult {
            state: CommitResultState::Committed,
            diagnostic: None,
        }
    }
    async fn rollback(self: Box<Self>) -> RollbackResult {
        RollbackResult {
            state: self.rollback,
            diagnostic: None,
        }
    }
}

#[derive(Debug)]
struct TestUowFactory {
    rollback: RollbackResultState,
    cancel_on_begin: bool,
}

#[async_trait]
impl UnitOfWorkFactory for TestUowFactory {
    fn inject_key_name(&self) -> &str {
        "db"
    }
    async fn begin(
        &self,
        scope: &ResourceScope,
        _resources: &ReadonlyResourceMap,
    ) -> Result<Box<dyn UnitOfWork>, ModuleError> {
        if self.cancel_on_begin {
            scope.cancel_token.cancel();
        }
        Ok(Box::new(TestUow {
            rollback: self.rollback,
        }))
    }
}

#[tokio::test]
async fn cancel_after_uow_begin_honors_rollback_result() {
    for (rollback, expected_code, expected_status, expected_commit, expected_exec) in [
        (
            RollbackResultState::Unknown,
            "TRANSACTION_ROLLBACK_FAILED",
            InvocationStatus::Failed,
            CommitState::Unknown,
            ExecutionState::Unknown,
        ),
        (
            RollbackResultState::RolledBack,
            "EXECUTION_CANCELLED",
            InvocationStatus::Cancelled,
            CommitState::RolledBack,
            ExecutionState::Unknown,
        ),
    ] {
        let ran = Arc::new(AtomicBool::new(false));
        let ran_flag = Arc::clone(&ran);
        let reg = Arc::new(Registry::new());
        reg.register(
            "mod.tx",
            Box::new(TestModule::new(
                ModuleAnnotations::default(),
                move |_, _| {
                    let flag = Arc::clone(&ran_flag);
                    async move {
                        flag.store(true, Ordering::SeqCst);
                        Ok(json!({}))
                    }
                },
            )),
            descriptor("mod.tx", ModuleAnnotations::default()),
        )
        .unwrap();
        let mut gov = plain_gov();
        gov.unit_of_work_factory = Some(Arc::new(TestUowFactory {
            rollback,
            cancel_on_begin: true,
        }));
        let ex = Executor::in_memory_governed(Arc::clone(&reg), gov);
        let out = ex.invoke("mod.tx", json!({}), None, None).await;
        assert_eq!(
            out.error.as_ref().map(|e| e.code.as_str()),
            Some(expected_code),
            "rollback {rollback:?}"
        );
        assert_eq!(out.status, expected_status);
        assert_eq!(out.commit_state, expected_commit);
        assert_eq!(out.execution_state, expected_exec);
        assert_eq!(
            out.recovery.as_ref().map(|r| r.action),
            Some(RecoveryAction::Reconcile)
        );
        assert!(!out.retryable);
        assert!(!ran.load(Ordering::SeqCst));
    }
}

// ---------------------------------------------------------------------------
// Finding #19: preflight error path merges live annotations and policy
// ---------------------------------------------------------------------------

#[tokio::test]
async fn validate_reports_approval_requirement_on_schema_error_path() {
    let live = ModuleAnnotations {
        destructive: true,
        requires_approval: false,
        open_world: false,
        ..ModuleAnnotations::default()
    };
    let desc_ann = ModuleAnnotations {
        destructive: false,
        requires_approval: false,
        open_world: false,
        ..ModuleAnnotations::default()
    };
    let input_schema =
        json!({"type":"object","properties":{"x":{"type":"integer"}},"required":["x"]});
    let reg = Arc::new(Registry::new());
    reg.register(
        "mod.destructive",
        Box::new(
            TestModule::new(live, |_, _| async move { Ok(json!({"y": 1})) })
                .with_schemas(input_schema.clone(), json!({"type": "object"})),
        ),
        descriptor_with_schemas(
            "mod.destructive",
            desc_ann,
            input_schema,
            json!({"type":"object"}),
        ),
    )
    .unwrap();
    let ex = Executor::in_memory_governed(reg, plain_gov());
    let valid = ex
        .validate("mod.destructive", &json!({"x": 1}), None)
        .await
        .unwrap();
    assert!(valid.valid);
    assert!(valid.requires_approval);
    let invalid = ex
        .validate("mod.destructive", &json!({}), None)
        .await
        .unwrap();
    assert!(!invalid.valid);
    assert!(
        invalid.requires_approval,
        "schema-error preflight must still report merged live destructive approval requirement"
    );
}

// ---------------------------------------------------------------------------
// Finding #23: Step8PermitGuard reports accurate facts on abort
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct CapturePermit {
    facts: Arc<Mutex<Option<PermitOutcomeFacts>>>,
}
impl AdmissionPermit for CapturePermit {
    fn record_outcome(&self, facts: &PermitOutcomeFacts) {
        *self.facts.lock().unwrap() = Some(facts.clone());
    }
    fn release_capacity(&self) {}
}

#[derive(Debug)]
struct CaptureGuard {
    facts: Arc<Mutex<Option<PermitOutcomeFacts>>>,
}
impl AdmissionGuard for CaptureGuard {
    fn acquire(&self, _view: &AdmissionView) -> Result<Box<dyn AdmissionPermit>, ModuleError> {
        Ok(Box::new(CapturePermit {
            facts: Arc::clone(&self.facts),
        }))
    }
}

#[tokio::test]
async fn step8_permit_guard_reports_reservation_failed_audit_status() {
    let facts = Arc::new(Mutex::new(None));
    let reg = Arc::new(Registry::new());
    reg.register_module(
        "demo.echo",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            |_, _| async move { Ok(json!({})) },
        )),
    )
    .unwrap();
    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov.audit_sink = Some(Arc::new(InMemoryAuditSink::new(false, None)));
    gov.audit_failure_policy = AuditFailurePolicy::FailClosed;
    gov.admission_guards = vec![Arc::new(CaptureGuard {
        facts: Arc::clone(&facts),
    })];
    let ex = Executor::in_memory_governed(reg, gov);
    let err = ex
        .call("demo.echo", json!({}), None, None)
        .await
        .unwrap_err();
    assert_eq!(err.wire_code().as_ref(), "AUDIT_RESERVATION_FAILED");
    let facts = facts
        .lock()
        .unwrap()
        .clone()
        .expect("permit recorded outcome");
    assert!(!facts.dispatched);
    assert_eq!(facts.audit_status, AuditStatus::ReservationFailed);
    assert_eq!(
        facts.error_code.as_deref(),
        Some("AUDIT_RESERVATION_FAILED")
    );
    assert!(!facts.cancelled);
    assert!(!facts.timed_out);
}

// ---------------------------------------------------------------------------
// Finding #20 / R08: stream resource acquisition failure parity
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct FailingFactory;
#[async_trait]
impl ResourceFactory for FailingFactory {
    fn inject_key_name(&self) -> &str {
        "r.fail"
    }
    async fn open(
        &self,
        _scope: &ResourceScope,
        _resources: &ReadonlyResourceMap,
    ) -> Result<Box<dyn ResourceLease>, ModuleError> {
        Err(ModuleError::new(
            ErrorCode::GeneralInternalError,
            "backend down",
        ))
    }
}

#[tokio::test]
async fn stream_resource_acquisition_failure_matches_unary_unknown_semantics() {
    let reg = Arc::new(Registry::new());
    reg.register_module(
        "demo.stream",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            |_, _| async move { Ok(json!({})) },
        )),
    )
    .unwrap();
    let mut gov = plain_gov();
    gov.resource_factories = vec![Arc::new(FailingFactory)];
    let ex = Executor::in_memory_governed(Arc::clone(&reg), gov);
    let unary = ex.invoke("demo.stream", json!({}), None, None).await;
    assert_eq!(
        unary.error.as_ref().map(|e| e.code.as_str()),
        Some("RESOURCE_ACQUISITION_FAILED")
    );
    assert_eq!(unary.execution_state, ExecutionState::Unknown);
    assert_eq!(unary.executed, None);
    assert!(!unary.retryable);

    let (mut chunks, completion) = ex.stream_with_completion("demo.stream", json!({}), None, None);
    while let Some(item) = chunks.next().await {
        assert_eq!(
            item.unwrap_err().wire_code().as_ref(),
            "RESOURCE_ACQUISITION_FAILED"
        );
    }
    let comp = completion.await;
    assert_eq!(
        comp.error_code.as_deref(),
        Some("RESOURCE_ACQUISITION_FAILED")
    );
    assert_eq!(comp.execution_state, Some(ExecutionState::Unknown));
    assert_eq!(comp.executed, None);
    assert_eq!(comp.retryable, Some(false));
}

// ---------------------------------------------------------------------------
// Finding #24: strip_required_deep traverses $defs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn streaming_chunks_validate_against_ref_defs_with_required_stripped() {
    let output_schema = json!({
        "$defs": {
            "Obj": {
                "type": "object",
                "properties": {"a": {"type": "string"}, "b": {"type": "string"}},
                "required": ["a", "b"]
            }
        },
        "type": "object",
        "properties": {"x": {"$ref": "#/$defs/Obj"}}
    });
    let reg = Arc::new(Registry::new());
    let module = TestModule::new(
        ModuleAnnotations::default(),
        |_, _| async move { Ok(json!({})) },
    )
    .with_schemas(json!({"type": "object"}), output_schema)
    .with_stream(|_, _| {
        Box::pin(async_stream::stream! {
            yield Ok(json!({"x": {"a": "1"}}));
            yield Ok(json!({"x": {"b": "2"}}));
        })
    });
    reg.register(
        "stream.refs",
        Box::new(module),
        descriptor("stream.refs", ModuleAnnotations::default()),
    )
    .unwrap();
    let ex = Executor::in_memory_governed(reg, plain_gov());
    let (mut chunks, completion) = ex.stream_with_completion("stream.refs", json!({}), None, None);
    let mut n = 0;
    while let Some(item) = chunks.next().await {
        item.expect("chunk must be accepted mid-stream");
        n += 1;
    }
    assert_eq!(n, 2);
    let comp = completion.await;
    assert_eq!(comp.reason, StreamEndReason::Completed);
    assert_eq!(comp.output, Some(json!({"x": {"a": "1", "b": "2"}})));
}

// ---------------------------------------------------------------------------
// Finding #17 / AC-5.3: nested idempotency_key inheritance
// ---------------------------------------------------------------------------

#[tokio::test]
async fn nested_child_calls_do_not_inherit_idempotency_key() {
    let path = crate::conformance_env::find_fixtures_root().join("idempotency_key_ownership.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in fixture["test_cases"].as_array().unwrap() {
        check_nested_idempotency_key(case).await;
    }
}

async fn check_nested_idempotency_key(case: &Value) {
    let key = case["parent_key"].as_str().unwrap();
    let child_key = case["child_key"].as_str().unwrap().to_owned();
    let expected = &case["expected"];
    let seen_outcomes = Arc::new(Mutex::new(Vec::new()));
    let parent_child = Context::<Value>::anonymous().with_idempotency_key(key);
    assert!(parent_child.clone().child("x").idempotency_key().is_none());

    let seen_target = Arc::new(Mutex::new(Vec::new()));
    let seen_caller = Arc::new(Mutex::new(None));
    let reg = Arc::new(Registry::new());
    let target_seen = Arc::clone(&seen_target);
    reg.register_module(
        "demo.target",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            move |inputs, ctx| {
                let seen = Arc::clone(&target_seen);
                async move {
                    let slot = inputs["slot"].as_i64().unwrap();
                    seen.lock()
                        .unwrap()
                        .push((slot, ctx.idempotency_key().map(str::to_owned)));
                    Ok(json!({"ok": true}))
                }
            },
        )),
    )
    .unwrap();
    let caller_seen = Arc::clone(&seen_caller);
    let outcome_seen = Arc::clone(&seen_outcomes);
    reg.register_module(
        "demo.caller",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            move |_, ctx| {
                let seen = Arc::clone(&caller_seen);
                let outcomes = Arc::clone(&outcome_seen);
                let child_key = child_key.clone();
                async move {
                    *seen.lock().unwrap() = ctx.idempotency_key().map(str::to_owned);
                    let executor = ctx.executor().unwrap();
                    let implicit = executor
                        .invoke("demo.target", json!({"slot": 1}), Some(&ctx), None)
                        .await;
                    assert!(implicit.error.is_none());
                    let nested_ctx = ctx.clone().with_idempotency_key(child_key);
                    let explicit = executor
                        .invoke("demo.target", json!({"slot": 2}), Some(&nested_ctx), None)
                        .await;
                    assert!(explicit.error.is_none());
                    outcomes
                        .lock()
                        .unwrap()
                        .extend([implicit.idempotency_key, explicit.idempotency_key]);
                    Ok(json!({"ok": true}))
                }
            },
        )),
    )
    .unwrap();
    let executor = Arc::new(Executor::in_memory_governed(Arc::clone(&reg), plain_gov()));
    executor.enable_nested_calls();
    let ctx = Context::<Value>::anonymous().with_idempotency_key(key);
    executor
        .call("demo.caller", json!({}), Some(&ctx), None)
        .await
        .unwrap();
    assert_eq!(json!(*seen_caller.lock().unwrap()), expected["outer"]);
    let seen = seen_target.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!(json!(seen[0]), json!([1, expected["implicit"]]));
    assert_eq!(json!(seen[1]), json!([2, expected["explicit"]]));
    let outcomes = seen_outcomes.lock().unwrap();
    assert_eq!(outcomes.len(), 2);
    assert_eq!(json!(outcomes[0]), expected["implicit"]);
    assert_eq!(json!(outcomes[1]), expected["explicit"]);
}

// ---------------------------------------------------------------------------
// Finding #27 / R07: dropped streams cancel tokens and settle audits
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dropped_plain_stream_cancels_producer_and_settles_lease() {
    let observed = Arc::new(AtomicBool::new(false));
    let observed_flag = Arc::clone(&observed);
    let reg = Arc::new(Registry::new());
    let module = TestModule::new(
        ModuleAnnotations::default(),
        |_, _| async move { Ok(json!({})) },
    )
    .with_stream(move |_, ctx| {
        let flag = Arc::clone(&observed_flag);
        Box::pin(async_stream::stream! {
            if let Some(token) = ctx.cancel_token.clone() {
                token.cancelled().await;
                flag.store(true, Ordering::SeqCst);
            }
            yield Ok(json!({}));
        })
    });
    reg.register(
        "stream.hang",
        Box::new(module),
        descriptor("stream.hang", ModuleAnnotations::default()),
    )
    .unwrap();
    let sink = Arc::new(InMemoryAuditSink::default());
    let mut gov = plain_gov();
    gov.audit_sink = Some(Arc::clone(&sink) as Arc<dyn AuditSink>);
    let ex = Executor::in_memory_governed(Arc::clone(&reg), gov);
    let handle = reg.current_generation_handle("stream.hang", None).unwrap();
    let mut stream = ex.stream("stream.hang", json!({}), None, None);
    let _ = tokio::time::timeout(Duration::from_millis(50), stream.next()).await;
    drop(stream);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if observed.load(Ordering::SeqCst) && reg.active_leases(&handle) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        observed.load(Ordering::SeqCst),
        "producer must observe cancellation"
    );
    assert_eq!(reg.active_leases(&handle), 0, "lease must be released");
    assert!(sink
        .records()
        .iter()
        .any(|r| r.phase == apcore::AuditPhase::Outcome));
}

#[derive(Debug)]
struct HangingFactory {
    entered: Arc<tokio::sync::Notify>,
}
#[async_trait]
impl ResourceFactory for HangingFactory {
    fn inject_key_name(&self) -> &str {
        "r.hang"
    }
    async fn open(
        &self,
        _scope: &ResourceScope,
        _resources: &ReadonlyResourceMap,
    ) -> Result<Box<dyn ResourceLease>, ModuleError> {
        self.entered.notify_one();
        std::future::pending::<()>().await;
        unreachable!()
    }
}

#[tokio::test]
async fn dropping_stream_during_resource_acquisition_still_emits_outcome_audit() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let reg = Arc::new(Registry::new());
    reg.register(
        "stream.acquire",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            |_, _| async move { Ok(json!({})) },
        )),
        descriptor("stream.acquire", ModuleAnnotations::default()),
    )
    .unwrap();
    let sink = Arc::new(InMemoryAuditSink::default());
    let mut gov = plain_gov();
    let observed = Arc::new(Mutex::new(Vec::new()));
    gov.outcome_observers.push(Arc::new(RecordingObserver {
        observed: observed.clone(),
    }));
    gov.audit_sink = Some(Arc::clone(&sink) as Arc<dyn AuditSink>);
    gov.resource_factories = vec![Arc::new(HangingFactory {
        entered: Arc::clone(&entered),
    })];
    let ex = Executor::in_memory_governed(Arc::clone(&reg), gov);
    let mut stream = ex.stream("stream.acquire", json!({}), None, None);
    let wait_entered = entered.notified();
    tokio::select! {
        _ = stream.next() => panic!("stream should suspend in resource open"),
        () = wait_entered => {}
    }
    drop(stream);
    tokio::time::timeout(Duration::from_secs(2), async {
        while observed.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        observed.lock().unwrap()[0].get("duration_ms"),
        Some(&Value::Null)
    );
    let records = sink.records();
    assert!(records
        .iter()
        .any(|r| r.phase == apcore::AuditPhase::Intent));
    assert!(
        records
            .iter()
            .any(|r| r.phase == apcore::AuditPhase::Outcome),
        "dropping during resource acquisition must still emit terminal outcome audit"
    );
}

// ---------------------------------------------------------------------------
// AC-2.4-2: lossless canonical digest byte-level vector and member order
// ---------------------------------------------------------------------------

#[test]
fn canonical_args_digest_matches_apcore_canon_v1_vector() {
    let input = json!({"2": 7, "10": -0.0, "\u{10400}": 0.25, "\u{e000}": true});
    assert_eq!(
        canonical_args_digest(&input).unwrap(),
        "345579d5fa0f2a4811a8b28dcb734f46392c4e322b7d18569f7b80b537d2f4e4"
    );
    let ordered_a = json!({"b": 2, "a": [true, null, "x"]});
    let ordered_b = json!({"a": [true, null, "x"], "b": 2});
    let digest_a = canonical_args_digest(&ordered_a).unwrap();
    assert_eq!(digest_a, canonical_args_digest(&ordered_b).unwrap());
    assert_eq!(
        digest_a,
        "7c395ce0d2d5112b025b6376ce253c31d2759c4e6341e5e589e137bf2301db84"
    );
    assert_eq!(
        canonical_args_digest(&json!(9_007_199_254_740_992_u64))
            .unwrap_err()
            .code,
        ErrorCode::PolicyEvaluationError
    );
    assert_ne!(
        canonical_args_digest(&json!(-0.0)).unwrap(),
        canonical_args_digest(&json!(0.0)).unwrap()
    );
}

// ---------------------------------------------------------------------------
// AC-2.7: Public / HostManaged / Authorized entry compilation rules
// ---------------------------------------------------------------------------

#[test]
fn entry_scope_compilation_enforces_mode_surface_rules() {
    let config_invalid = |result: Result<EntryScope, ModuleError>| {
        let err = result.err().expect("must reject");
        assert_eq!(err.code, ErrorCode::Official("CONFIG_INVALID"));
    };
    // Local cannot bind a remote surface.
    config_invalid(compile_entry_scope(&EntrySpec {
        mode: EntryAccessMode::Local,
        remote: true,
        ..EntrySpec::default()
    }));
    // HostManaged requires identity source + verifier and required audit.
    config_invalid(compile_entry_scope(&EntrySpec {
        mode: EntryAccessMode::HostManaged,
        sink_present: true,
        ..EntrySpec::default()
    }));
    config_invalid(compile_entry_scope(&EntrySpec {
        mode: EntryAccessMode::HostManaged,
        sink_present: true,
        audit: AuditDeclaration::BestEffort,
        has_identity_source: true,
        has_host_verifier: true,
        ..EntrySpec::default()
    }));
    let host_scope = compile_entry_scope(&EntrySpec {
        mode: EntryAccessMode::HostManaged,
        audit: AuditDeclaration::Required,
        sink_present: true,
        has_identity_source: true,
        has_host_verifier: true,
        multi_tenant: true,
        has_partition_source: true,
        ..EntrySpec::default()
    })
    .unwrap();
    assert_eq!(
        host_scope.audit_mode,
        apcore::entry::EffectiveAuditMode::Required
    );
    // Multi-tenant HostManaged without trusted partition source is rejected.
    config_invalid(compile_entry_scope(&EntrySpec {
        mode: EntryAccessMode::HostManaged,
        audit: AuditDeclaration::Required,
        sink_present: true,
        has_identity_source: true,
        has_host_verifier: true,
        multi_tenant: true,
        ..EntrySpec::default()
    }));
    // Authorized rejects default-allow providers and needs identity source.
    config_invalid(compile_entry_scope(&EntrySpec {
        mode: EntryAccessMode::Authorized,
        audit: AuditDeclaration::Required,
        sink_present: true,
        has_identity_source: true,
        has_provider: true,
        provider_default_allow: true,
        ..EntrySpec::default()
    }));
    let auth_scope = compile_entry_scope(&EntrySpec {
        mode: EntryAccessMode::Authorized,
        audit: AuditDeclaration::Required,
        sink_present: true,
        has_identity_source: true,
        has_provider: true,
        ..EntrySpec::default()
    })
    .unwrap();
    assert_eq!(auth_scope.access_source.as_str(), "provider");
    // Public accepts best_effort; rejects provider sources.
    let public_scope = compile_entry_scope(&EntrySpec {
        mode: EntryAccessMode::Public,
        remote: true,
        audit: AuditDeclaration::BestEffort,
        sink_present: true,
        public_catalogue_state: PublicCatalogueState::ExactPublicReadonly,
        public_open_world: Some(false),
        allowed_targets: Some(vec!["pub.a".into()]),
        ..EntrySpec::default()
    })
    .unwrap();
    assert_eq!(
        public_scope.audit_mode,
        apcore::entry::EffectiveAuditMode::BestEffort
    );
    config_invalid(compile_entry_scope(&EntrySpec {
        mode: EntryAccessMode::Public,
        audit: AuditDeclaration::Required,
        sink_present: true,
        has_provider: true,
        public_catalogue_state: PublicCatalogueState::ExactPublicReadonly,
        public_open_world: Some(false),
        ..EntrySpec::default()
    }));

    let registry = Arc::new(Registry::new());
    // compile_bound_entry rejects discarding sinks with CONFIG_INVALID.
    let err = compile_bound_entry(
        Arc::clone(&registry),
        &EntrySpec {
            mode: EntryAccessMode::Local,
            ..EntrySpec::default()
        },
        None,
        Some(Arc::new(DiscardingSink)),
        HashMap::new(),
    )
    .err()
    .unwrap();
    assert_eq!(err.code, ErrorCode::Official("CONFIG_INVALID"));
    // HostManaged without authorizer is rejected; with DenyAll it compiles.
    let err = compile_bound_entry(
        Arc::clone(&registry),
        &EntrySpec {
            mode: EntryAccessMode::HostManaged,
            audit: AuditDeclaration::Required,
            sink_present: true,
            has_identity_source: true,
            has_host_verifier: true,
            ..EntrySpec::default()
        },
        None,
        Some(Arc::new(InMemoryAuditSink::default())),
        HashMap::new(),
    )
    .err()
    .unwrap();
    assert_eq!(err.code, ErrorCode::Official("CONFIG_INVALID"));
    let entry = compile_bound_entry(
        Arc::clone(&registry),
        &EntrySpec {
            mode: EntryAccessMode::HostManaged,
            audit: AuditDeclaration::Required,
            sink_present: true,
            has_identity_source: true,
            has_host_verifier: true,
            ..EntrySpec::default()
        },
        Some(Arc::new(apcore::DenyAllAuthorizer::default())),
        Some(Arc::new(InMemoryAuditSink::default())),
        HashMap::new(),
    )
    .unwrap();
    assert_eq!(entry.scope().mode, EntryAccessMode::HostManaged);
}

// ---------------------------------------------------------------------------
// AC-2.2-4 / AC-2.2-8: phase inputs and deny not downgraded
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct RecordingAuthorizer {
    requests: Mutex<Vec<AuthorizationRequest>>,
    deny: bool,
}

#[async_trait]
impl Authorizer for RecordingAuthorizer {
    async fn authorize(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<AccessDecision, ModuleError> {
        self.requests.lock().unwrap().push(request.clone());
        if self.deny {
            let mut decision = AccessDecision::deny("no");
            decision.approval_required = true;
            Ok(decision)
        } else {
            Ok(AccessDecision::allow())
        }
    }
    fn check_visibility(
        &self,
        _module_id: &str,
        _descriptor: &ModuleDescriptor,
        _context: &Context<Value>,
    ) -> Result<VisibilityDecision, ModuleError> {
        Ok(VisibilityDecision {
            visible: true,
            access_hint: VisibilityHint::Allowed,
            reason: None,
        })
    }
}

#[tokio::test]
async fn authorizer_phase_inputs_and_deny_not_downgraded() {
    let reg = Arc::new(Registry::new());
    reg.register_module(
        "demo.echo",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            |inputs, _| async move { Ok(inputs) },
        )),
    )
    .unwrap();
    let auth = Arc::new(RecordingAuthorizer {
        requests: Mutex::new(Vec::new()),
        deny: false,
    });
    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(Arc::clone(&auth) as Arc<dyn Authorizer>);
    gov.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let ex = Executor::in_memory_governed(Arc::clone(&reg), gov);
    let result = ex
        .validate("demo.echo", &json!({"a": 1}), None)
        .await
        .unwrap();
    assert!(result.valid);
    let requests = auth.requests.lock().unwrap().clone();
    let p1 = requests
        .iter()
        .find(|r| r.phase == AuthorizationPhase::PreExecute)
        .expect("phase 1 request");
    assert!(p1.inputs.is_none());
    assert!(p1.canonical_args_digest.is_none());
    let p2 = requests
        .iter()
        .find(|r| r.phase == AuthorizationPhase::PostValidation)
        .expect("phase 2 request");
    assert_eq!(p2.inputs, Some(json!({"a": 1})));
    assert!(p2.canonical_args_digest.is_some());

    let handler = Arc::new(RecordingApprovalHandler::new("approved"));
    let denier = Arc::new(RecordingAuthorizer {
        requests: Mutex::new(Vec::new()),
        deny: true,
    });
    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(denier as Arc<dyn Authorizer>);
    gov.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    gov.approval_handler = Some(handle_clone(&handler));
    let ex = Executor::in_memory_governed(reg, gov);
    let err = ex
        .call("demo.echo", json!({}), None, None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ACLDenied);
    assert!(
        handler.requests().is_empty(),
        "deny must not prompt approval"
    );
}

// ---------------------------------------------------------------------------
// R06: normal invocation holds the generation lease through terminal audit
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct LeaseObservingSink {
    registry: Arc<Registry>,
    handle: Mutex<Option<apcore::registry::GenerationHandle>>,
    observed: Arc<Mutex<Vec<usize>>>,
}

#[async_trait]
impl AuditSink for LeaseObservingSink {
    async fn record(&self, record: AuditRecord) -> Result<AuditAck, ModuleError> {
        if record.phase == apcore::audit::AuditPhase::Outcome {
            let lease_count = self
                .handle
                .lock()
                .unwrap()
                .as_ref()
                .map_or(usize::MAX, |h| self.registry.active_leases(h));
            self.observed.lock().unwrap().push(lease_count);
        }
        Ok(AuditAck::ok(&record.audit_id))
    }
}

#[tokio::test]
async fn terminal_outcome_audit_runs_while_generation_lease_is_held() {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let reg = Arc::new(Registry::new());
    reg.register_module(
        "demo.lease",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            |_, _| async move { Ok(json!({})) },
        )),
    )
    .unwrap();
    let handle = reg.current_generation_handle("demo.lease", None).unwrap();
    let sink = Arc::new(LeaseObservingSink {
        registry: Arc::clone(&reg),
        handle: Mutex::new(Some(handle.clone())),
        observed: Arc::clone(&observed),
    });
    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov.audit_sink = Some(sink as Arc<dyn AuditSink>);
    let ex = Executor::in_memory_governed(Arc::clone(&reg), gov);
    ex.call("demo.lease", json!({}), None, None).await.unwrap();
    assert_eq!(
        *observed.lock().unwrap(),
        vec![1],
        "outcome audit must run while the execution generation lease is held"
    );
    assert_eq!(reg.active_leases(&handle), 0);
}

// ---------------------------------------------------------------------------
// Finding #31: stream dropped outside a Tokio runtime still settles audit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stream_dropped_outside_runtime_still_emits_outcome_audit() {
    let reg = Arc::new(Registry::new());
    reg.register(
        "stream.outside",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            |_, _| async move { Ok(json!({})) },
        )),
        descriptor("stream.outside", ModuleAnnotations::default()),
    )
    .unwrap();
    let sink = Arc::new(InMemoryAuditSink::default());
    let mut gov = plain_gov();
    gov.audit_sink = Some(Arc::clone(&sink) as Arc<dyn AuditSink>);
    let ex: &'static Executor = Box::leak(Box::new(Executor::in_memory_governed(
        Arc::clone(&reg),
        gov,
    )));
    let entered = Arc::new(tokio::sync::Notify::new());
    // Recreate with a hanging resource factory so the stream suspends in Step 9.0.
    let mut gov2 = plain_gov();
    gov2.audit_sink = Some(Arc::clone(&sink) as Arc<dyn AuditSink>);
    gov2.resource_factories = vec![Arc::new(HangingFactory {
        entered: Arc::clone(&entered),
    })];
    let ex2: &'static Executor = Box::leak(Box::new(Executor::in_memory_governed(
        Arc::clone(&reg),
        gov2,
    )));
    let _ = ex;
    let mut stream = ex2.stream("stream.outside", json!({}), None, None);
    let wait_entered = entered.notified();
    tokio::select! {
        _ = stream.next() => panic!("stream should suspend in resource open"),
        () = wait_entered => {}
    }
    // Drop on a raw OS thread with no active Tokio runtime context.
    let dropped = Arc::new(AtomicBool::new(false));
    let dropped_flag = Arc::clone(&dropped);
    let joiner = std::thread::spawn(move || {
        assert!(
            tokio::runtime::Handle::try_current().is_err(),
            "raw std::thread must not have a current runtime context"
        );
        drop(stream);
        dropped_flag.store(true, Ordering::SeqCst);
    });
    joiner.join().unwrap();
    assert!(dropped.load(Ordering::SeqCst));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if sink
            .records()
            .iter()
            .any(|r| r.phase == apcore::AuditPhase::Outcome)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(sink
        .records()
        .iter()
        .any(|r| r.phase == apcore::AuditPhase::Outcome));
}

// ---------------------------------------------------------------------------
// AC-5.1: default cancel reason and deadline race error code selection
// ---------------------------------------------------------------------------

#[test]
fn cancel_defaults_to_caller_cancelled_and_race_codes_prefer_higher_severity() {
    let token = apcore::CancelToken::new();
    token.cancel();
    assert_eq!(token.reason(), Some(apcore::CancelReason::CallerCancelled));
    assert_eq!(
        apcore::deadline_race_error_code(Some(apcore::CancelReason::BudgetExceeded)),
        "CALL_BUDGET_EXCEEDED"
    );
    assert_eq!(
        apcore::deadline_race_error_code(Some(apcore::CancelReason::Timeout)),
        "MODULE_TIMEOUT"
    );
    assert_eq!(
        apcore::deadline_race_error_code(Some(apcore::CancelReason::EmergencyStop)),
        "EXECUTION_CANCELLED"
    );
    let err = apcore::ExecutionCancelledError::new("mod.x", "cancelled")
        .with_reason(Some(apcore::CancelReason::EmergencyStop));
    assert_eq!(err.reason, Some(apcore::CancelReason::EmergencyStop));
    let wire: ModuleError = err.into();
    assert_eq!(wire.code, ErrorCode::ExecutionCancelled);
    assert_eq!(
        wire.details.get("reason").and_then(Value::as_str),
        Some("emergency_stop")
    );
}

#[derive(Debug, Clone)]
struct DeadlineResource {
    clock: Arc<FakeClock>,
    advance_ms: i64,
    closed: Arc<tokio::sync::Notify>,
    finish_close: Option<Arc<tokio::sync::Notify>>,
}

#[async_trait]
impl ResourceFactory for DeadlineResource {
    fn inject_key_name(&self) -> &str {
        "deadline.resource"
    }

    async fn open(
        &self,
        _: &ResourceScope,
        _: &ReadonlyResourceMap,
    ) -> Result<Box<dyn ResourceLease>, ModuleError> {
        self.clock.advance(self.advance_ms);
        Ok(Box::new(self.clone()))
    }
}

#[async_trait]
impl ResourceLease for DeadlineResource {
    fn value(&self) -> Arc<dyn Any + Send + Sync> {
        Arc::new(())
    }

    async fn close(self: Box<Self>, _: apcore::CloseReason) -> Result<(), ModuleError> {
        self.closed.notify_one();
        if let Some(finish) = self.finish_close {
            finish.notified().await;
        }
        Ok(())
    }
}

#[tokio::test]
async fn stream_duration_excludes_resource_open_on_completion_and_close() {
    let registry = Arc::new(Registry::new());
    let clock = Arc::new(FakeClock::new(0, None));
    let unary_clock = clock.clone();
    let stream_clock = clock.clone();
    let module = TestModule::new(ModuleAnnotations::default(), move |_, _| {
        unary_clock.advance(7);
        async { Ok(json!({})) }
    })
    .with_stream(move |_, _| {
        stream_clock.advance(7);
        Box::pin(futures_util::stream::once(async { Ok(json!({})) }))
    });
    registry
        .register_module("demo.timed", Box::new(module))
        .unwrap();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let mut gov = plain_gov();
    gov.clock = Some(clock.clone());
    gov.outcome_observers.push(Arc::new(RecordingObserver {
        observed: observed.clone(),
    }));
    gov.resource_factories.push(Arc::new(DeadlineResource {
        clock,
        advance_ms: 100,
        closed: Arc::new(tokio::sync::Notify::new()),
        finish_close: None,
    }));
    let executor = Executor::in_memory_governed(registry, gov);
    let unary = executor.invoke("demo.timed", json!({}), None, None).await;
    assert!(unary.error.is_none());
    for close in [false, true] {
        let (mut stream, completion) =
            executor.stream_with_completion("demo.timed", json!({}), None, None);
        stream.next().await.unwrap().unwrap();
        if close {
            drop(stream);
            assert_eq!(completion.await.reason, StreamEndReason::ConsumerClosed);
        } else {
            assert!(stream.next().await.is_none());
            assert_eq!(completion.await.reason, StreamEndReason::Completed);
        }
    }
    let durations: Vec<_> = observed
        .lock()
        .unwrap()
        .iter()
        .map(|outcome| outcome["duration_ms"].as_f64())
        .collect();
    assert_eq!(durations, [Some(7.0); 3]);
}

#[tokio::test]
async fn test_resource_open_at_deadline_skips_native_stream_setup() {
    let registry = Arc::new(Registry::new());
    let stream_entered = Arc::new(AtomicBool::new(false));
    let entered = Arc::clone(&stream_entered);
    let module = TestModule::new(ModuleAnnotations::default(), |_, _| async { Ok(json!({})) })
        .with_stream(move |_, _| {
            entered.store(true, Ordering::SeqCst);
            Box::pin(futures_util::stream::empty())
        });
    registry
        .register_module("test.deadline", Box::new(module))
        .unwrap();
    let clock = Arc::new(FakeClock::new(0, None));
    let closed = Arc::new(tokio::sync::Notify::new());
    let mut governance = plain_gov();
    governance.clock = Some(clock.clone());
    governance
        .resource_factories
        .push(Arc::new(DeadlineResource {
            clock,
            advance_ms: 10,
            closed: closed.clone(),
            finish_close: None,
        }));
    let settings = apcore::executor::ExecutorSettings {
        global_timeout: 10,
        ..Default::default()
    };
    let executor = Executor::in_memory_governed_with_settings(registry, governance, settings);
    let mut output = executor.stream("test.deadline", json!({}), None, None);
    assert_eq!(
        output.next().await.unwrap().unwrap_err().wire_code(),
        "MODULE_TIMEOUT"
    );
    assert!(!stream_entered.load(Ordering::SeqCst));
    tokio::time::timeout(Duration::from_secs(2), closed.notified())
        .await
        .unwrap();
}

#[derive(Debug, Clone, Default)]
struct LateAcquisition {
    entered: Arc<tokio::sync::Notify>,
    finish: Arc<tokio::sync::Notify>,
    cleaned: Arc<AtomicBool>,
}

impl LateAcquisition {
    async fn wait(&self, scope: &ResourceScope) {
        self.entered.notify_one();
        scope.cancel_token.cancelled().await;
        self.finish.notified().await;
    }
}

#[async_trait]
impl ResourceFactory for LateAcquisition {
    fn inject_key_name(&self) -> &str {
        "late.resource"
    }

    async fn open(
        &self,
        scope: &ResourceScope,
        _: &ReadonlyResourceMap,
    ) -> Result<Box<dyn ResourceLease>, ModuleError> {
        self.wait(scope).await;
        Ok(Box::new(self.clone()))
    }
}

#[async_trait]
impl ResourceLease for LateAcquisition {
    fn value(&self) -> Arc<dyn Any + Send + Sync> {
        Arc::new(())
    }

    async fn close(self: Box<Self>, reason: apcore::CloseReason) -> Result<(), ModuleError> {
        assert_eq!(reason, apcore::CloseReason::Timeout);
        self.cleaned.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[async_trait]
impl UnitOfWorkFactory for LateAcquisition {
    fn inject_key_name(&self) -> &str {
        "late.tx"
    }

    async fn begin(
        &self,
        scope: &ResourceScope,
        _: &ReadonlyResourceMap,
    ) -> Result<Box<dyn UnitOfWork>, ModuleError> {
        self.wait(scope).await;
        Ok(Box::new(self.clone()))
    }
}

#[async_trait]
impl UnitOfWork for LateAcquisition {
    fn value(&self) -> Arc<dyn Any + Send + Sync> {
        Arc::new(())
    }
    async fn commit(self: Box<Self>) -> CommitResult {
        panic!("unexpected commit")
    }
    async fn rollback(self: Box<Self>) -> RollbackResult {
        self.cleaned.store(true, Ordering::SeqCst);
        RollbackResult {
            state: RollbackResultState::RolledBack,
            diagnostic: None,
        }
    }
}

#[tokio::test]
async fn acquisition_timeout_pins_generation_until_late_close_or_rollback() {
    for transaction in [false, true] {
        let registry = Arc::new(Registry::new());
        let module = TestModule::new(ModuleAnnotations::default(), |_, _| async {
            panic!("unexpected dispatch")
        });
        registry
            .register_module("demo.late", Box::new(module))
            .unwrap();
        let generation = registry
            .current_generation_handle("demo.late", None)
            .unwrap();
        let clock = Arc::new(FakeClock::new(0, None));
        let late = Arc::new(LateAcquisition::default());
        let mut gov = plain_gov();
        gov.clock = Some(clock.clone());
        if transaction {
            gov.unit_of_work_factory = Some(late.clone());
        } else {
            gov.resource_factories.push(late.clone());
        }
        let settings = apcore::executor::ExecutorSettings {
            global_timeout: 10,
            ..Default::default()
        };
        let executor = Executor::in_memory_governed_with_settings(registry.clone(), gov, settings);
        tokio::time::timeout(Duration::from_secs(2), async {
            let (result, ()) =
                tokio::join!(executor.invoke("demo.late", json!({}), None, None), async {
                    late.entered.notified().await;
                    clock.advance(10);
                });
            assert_eq!(result.status, InvocationStatus::TimedOut);
            assert_eq!(result.execution_state, ExecutionState::Unknown);
            if transaction {
                assert_eq!(result.commit_state, CommitState::Unknown);
            }
            assert_eq!(registry.active_leases(&generation), 1);
            late.finish.notify_one();
            executor.wait_for_active_attempts().await;
            assert!(late.cleaned.load(Ordering::SeqCst));
            assert_eq!(registry.active_leases(&generation), 0);
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn test_generation_stays_pinned_until_deferred_resource_close() {
    let registry = Arc::new(Registry::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let finish_body = Arc::new(tokio::sync::Notify::new());
    let module = {
        let entered = entered.clone();
        let finish_body = finish_body.clone();
        TestModule::new(ModuleAnnotations::default(), move |_, ctx| {
            let entered = entered.clone();
            let finish_body = finish_body.clone();
            async move {
                entered.notify_one();
                ctx.cancel_token.as_ref().unwrap().cancelled().await;
                finish_body.notified().await;
                Ok(json!({}))
            }
        })
    };
    registry
        .register_module("test.deadline", Box::new(module))
        .unwrap();
    let generation = registry
        .current_generation_handle("test.deadline", None)
        .unwrap();
    let clock = Arc::new(FakeClock::new(0, None));
    let closed = Arc::new(tokio::sync::Notify::new());
    let finish_close = Arc::new(tokio::sync::Notify::new());
    let mut governance = plain_gov();
    governance.clock = Some(clock.clone());
    governance
        .resource_factories
        .push(Arc::new(DeadlineResource {
            clock: clock.clone(),
            advance_ms: 0,
            closed: closed.clone(),
            finish_close: Some(finish_close.clone()),
        }));
    let settings = apcore::executor::ExecutorSettings {
        global_timeout: 10,
        ..Default::default()
    };
    let executor = Arc::new(Executor::in_memory_governed_with_settings(
        registry.clone(),
        governance,
        settings,
    ));
    let running = tokio::spawn({
        let executor = executor.clone();
        async move {
            executor
                .invoke("test.deadline", json!({}), None, None)
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    clock.advance(10);
    let result = tokio::time::timeout(Duration::from_secs(2), running)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.status, InvocationStatus::TimedOut);
    finish_body.notify_one();
    tokio::time::timeout(Duration::from_secs(2), closed.notified())
        .await
        .unwrap();
    assert_eq!(registry.active_leases(&generation), 1);
    assert!(!registry.wait_for_drain(&generation, Some(0), None).await);
    finish_close.notify_one();
    tokio::time::timeout(Duration::from_secs(2), executor.wait_for_active_attempts())
        .await
        .unwrap();
    assert_eq!(registry.active_leases(&generation), 0);
}

#[derive(Debug, Clone)]
struct BorrowTrackedTransaction {
    guard: apcore::ScopedBorrowGuard,
    committed: Arc<AtomicBool>,
}

#[async_trait]
impl UnitOfWorkFactory for BorrowTrackedTransaction {
    fn inject_key_name(&self) -> &str {
        "test.transaction"
    }

    async fn begin(
        &self,
        _: &ResourceScope,
        _: &ReadonlyResourceMap,
    ) -> Result<Box<dyn UnitOfWork>, ModuleError> {
        Ok(Box::new(self.clone()))
    }
}

#[async_trait]
impl UnitOfWork for BorrowTrackedTransaction {
    fn value(&self) -> Arc<dyn Any + Send + Sync> {
        Arc::new(self.guard.clone())
    }

    fn borrow_guard(&self) -> Option<&apcore::ScopedBorrowGuard> {
        Some(&self.guard)
    }

    async fn commit(self: Box<Self>) -> CommitResult {
        assert_eq!(self.guard.active_borrows(), 0);
        assert!(self.guard.is_sealed());
        self.committed.store(true, Ordering::SeqCst);
        CommitResult {
            state: CommitResultState::Committed,
            diagnostic: None,
        }
    }

    async fn rollback(self: Box<Self>) -> RollbackResult {
        assert_eq!(self.guard.active_borrows(), 0);
        assert!(self.guard.is_sealed());
        RollbackResult {
            state: RollbackResultState::RolledBack,
            diagnostic: None,
        }
    }
}

#[tokio::test]
async fn test_dispatch_seals_transaction_before_completing() {
    check_transaction_borrow_settlement(false).await;
}

#[tokio::test]
async fn interrupted_transaction_borrow_records_cancelled_outcome() {
    check_transaction_borrow_settlement(true).await;
}

async fn check_transaction_borrow_settlement(cancel: bool) {
    let registry = Arc::new(Registry::new());
    let guard = apcore::ScopedBorrowGuard::new();
    let committed = Arc::new(AtomicBool::new(false));
    let borrowed = Arc::new(Mutex::new(None));
    let module = {
        let borrowed = borrowed.clone();
        TestModule::new(ModuleAnnotations::default(), move |_, ctx| {
            let borrowed = borrowed.clone();
            async move {
                let view = ctx
                    .inject(&apcore::InjectKey::<apcore::ScopedBorrowGuard>::new(
                        "test.transaction",
                    ))
                    .unwrap();
                *borrowed.lock().unwrap() = Some(view.try_borrow().unwrap());
                Ok(json!({}))
            }
        })
    };
    registry
        .register_module("test.borrow", Box::new(module))
        .unwrap();
    let mut governance = plain_gov();
    governance.unit_of_work_factory = Some(Arc::new(BorrowTrackedTransaction {
        guard: guard.clone(),
        committed: committed.clone(),
    }));
    let audit = Arc::new(InMemoryAuditSink::default());
    governance.audit_sink = Some(audit.clone());
    let executor = Executor::in_memory_governed(registry, governance);
    let token = apcore::CancelToken::new();
    let mut context = Context::anonymous();
    context.cancel_token = Some(token.clone());
    let running = tokio::spawn(async move {
        executor
            .invoke("test.borrow", json!({}), Some(&context), None)
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while !guard.is_sealed() {
            assert!(
                !running.is_finished(),
                "invocation completed with a live borrow"
            );
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!committed.load(Ordering::SeqCst));
    assert!(guard.try_borrow().is_err());
    if cancel {
        token.cancel();
        let result = tokio::time::timeout(Duration::from_secs(2), running)
            .await
            .unwrap()
            .unwrap();
        drop(borrowed.lock().unwrap().take());
        assert_eq!(result.commit_state, CommitState::Unknown);
        assert!(!committed.load(Ordering::SeqCst));
        let records = audit.records();
        let terminal = records.last().unwrap();
        assert_eq!(terminal.outcome, apcore::AuditOutcome::Cancelled);
        assert_eq!(terminal.error_code.as_deref(), Some("EXECUTION_CANCELLED"));
        return;
    }
    drop(
        borrowed
            .lock()
            .unwrap()
            .take()
            .expect("module started a scoped operation"),
    );
    let result = tokio::time::timeout(Duration::from_secs(2), running)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.commit_state, CommitState::Committed);
    assert!(committed.load(Ordering::SeqCst));
}

#[derive(Debug)]
struct FrozenApprovalCoordinator(Arc<tokio::sync::Notify>);

#[async_trait]
impl ApprovalAuditCoordinator for FrozenApprovalCoordinator {
    async fn confirm_approval_audit(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
    ) -> Result<apcore::approval_scope::AuditGateConfirmResult, ModuleError> {
        self.0.notify_one();
        std::future::pending().await
    }
}

#[tokio::test]
async fn test_pending_confirmation_uses_bounded_audit_settlement() {
    let registry = Arc::new(Registry::new());
    let annotations = ModuleAnnotations {
        requires_approval: true,
        ..Default::default()
    };
    registry
        .register_module(
            "test.pending",
            Box::new(TestModule::new(annotations, |_, _| async { Ok(json!({})) })),
        )
        .unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let clock = Arc::new(FakeClock::new(0, None));
    let mut governance = plain_gov();
    governance.clock = Some(clock.clone());
    governance.approval_handler = Some(Arc::new(RecordingApprovalHandler::new("pending")));
    governance.approval_audit_coordinator =
        Some(Arc::new(FrozenApprovalCoordinator(entered.clone())));
    let executor = Executor::in_memory_governed(registry, governance);
    let running =
        tokio::spawn(async move { executor.invoke("test.pending", json!({}), None, None).await });
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    clock.advance(2_000);
    let outcome = tokio::time::timeout(Duration::from_secs(2), running)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome.error.unwrap().code, "AUDIT_PRE_DISPATCH_FAILED");
    assert_eq!(outcome.recovery.unwrap().action, RecoveryAction::Reconcile);
    assert!(outcome.approval.is_none());
    assert!(!outcome.retryable);
}

#[tokio::test]
async fn test_optional_audit_does_not_invent_an_approval_reference() {
    let registry = Arc::new(Registry::new());
    let annotations = ModuleAnnotations {
        requires_approval: true,
        ..Default::default()
    };
    registry
        .register_module(
            "test.pending",
            Box::new(TestModule::new(annotations, |_, _| async { Ok(json!({})) })),
        )
        .unwrap();
    let handler = RecordingApprovalHandler {
        pending_correlation_id: None,
        ..RecordingApprovalHandler::new("pending")
    };
    let mut governance = plain_gov();
    governance.audit_failure_policy = AuditFailurePolicy::FailOpen;
    governance.approval_handler = Some(Arc::new(handler));
    let executor = Executor::in_memory_governed(registry, governance);
    let outcome = executor.invoke("test.pending", json!({}), None, None).await;
    assert_eq!(outcome.status, InvocationStatus::PendingApproval);
    assert!(outcome.audit_id.is_some());
    assert!(outcome.approval.unwrap().approval_correlation_id.is_none());
}

#[derive(Debug)]
struct FrozenOutcomeAudit(Arc<tokio::sync::Notify>);

#[async_trait]
impl AuditSink for FrozenOutcomeAudit {
    async fn record(&self, record: AuditRecord) -> Result<AuditAck, ModuleError> {
        if record.phase == apcore::AuditPhase::Intent {
            return Ok(AuditAck::ok(record.audit_id));
        }
        self.0.notify_one();
        std::future::pending().await
    }
}

#[tokio::test]
async fn test_outcome_audit_can_time_out_without_an_execution_deadline() {
    let registry = Arc::new(Registry::new());
    registry
        .register_module(
            "test.run",
            Box::new(TestModule::new(
                ModuleAnnotations::default(),
                |_, _| async { Ok(json!({})) },
            )),
        )
        .unwrap();
    let clock = Arc::new(FakeClock::new(0, None));
    let entered = Arc::new(tokio::sync::Notify::new());
    let mut governance = plain_gov();
    governance.clock = Some(clock.clone());
    governance.audit_sink = Some(Arc::new(FrozenOutcomeAudit(entered.clone())));
    let executor = Executor::in_memory_governed(registry, governance);
    let running =
        tokio::spawn(async move { executor.invoke("test.run", json!({}), None, None).await });
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    clock.advance(2_000);
    let outcome = tokio::time::timeout(Duration::from_secs(2), running)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome.error.unwrap().code, "AUDIT_POST_COMMIT_FAILED");
    assert_eq!(outcome.execution_state, ExecutionState::Executed);
}

#[derive(Debug, Clone)]
struct CheckTenant;

impl AdmissionGuard for CheckTenant {
    fn acquire(&self, view: &AdmissionView) -> Result<Box<dyn AdmissionPermit>, ModuleError> {
        assert_eq!(view.partition_id, "test-tenant");
        Ok(Box::new(CapturePermit {
            facts: Arc::new(Mutex::new(None)),
        }))
    }
}

#[async_trait]
impl ResourceFactory for CheckTenant {
    fn inject_key_name(&self) -> &str {
        "tenant.resource"
    }

    async fn open(
        &self,
        scope: &ResourceScope,
        _: &ReadonlyResourceMap,
    ) -> Result<Box<dyn ResourceLease>, ModuleError> {
        assert_eq!(scope.partition_id, "test-tenant");
        Ok(Box::new(self.clone()))
    }
}

#[async_trait]
impl ResourceLease for CheckTenant {
    fn value(&self) -> Arc<dyn Any + Send + Sync> {
        Arc::new(())
    }

    async fn close(self: Box<Self>, _: apcore::CloseReason) -> Result<(), ModuleError> {
        Ok(())
    }
}

#[tokio::test]
async fn test_tenant_partition_is_shared_by_approval_admission_and_resources() {
    let registry = Arc::new(Registry::new());
    let annotations = ModuleAnnotations {
        requires_approval: true,
        ..Default::default()
    };
    registry
        .register_module(
            "test.tenant",
            Box::new(TestModule::new(annotations, |_, _| async { Ok(json!({})) })),
        )
        .unwrap();
    let handler = Arc::new(RecordingApprovalHandler::new("approved"));
    let mut governance = plain_gov();
    governance.approval_handler = Some(handler.clone());
    let tenant = Arc::new(CheckTenant);
    governance.admission_guards.push(tenant.clone());
    governance.resource_factories.push(tenant);
    let executor = Executor::in_memory_governed(registry, governance);
    let context = Context::new(Identity::new(
        "example".into(),
        "user".into(),
        vec![],
        HashMap::from([("tenant_id".into(), json!("test-tenant"))]),
    ));
    let outcome = executor
        .invoke("test.tenant", json!({}), Some(&context), None)
        .await;
    assert_eq!(outcome.status, InvocationStatus::Succeeded);
    let request = &handler.requests()[0];
    assert_eq!(
        request
            .binding
            .as_ref()
            .unwrap()
            .scope
            .as_ref()
            .unwrap()
            .partition_id,
        "test-tenant"
    );
}

#[test]
fn replacement_reads_one_snapshot_before_taking_registry_locks() {
    struct Reentrant {
        registry: std::sync::Weak<Registry>,
        read: AtomicBool,
    }

    #[async_trait]
    impl Module for Reentrant {
        fn description(&self) -> &str {
            assert!(self.registry.upgrade().unwrap().has("review.reentrant"));
            "replacement"
        }
        fn input_schema(&self) -> Value {
            assert!(!self.read.swap(true, Ordering::SeqCst), "read twice");
            json!({"type":"object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type":"object"})
        }
        async fn execute(&self, args: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
            Ok(args)
        }
    }

    let reg = Arc::new(Registry::new());
    reg.register_module(
        "review.reentrant",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            |_, _| async { Ok(json!({})) },
        )),
    )
    .unwrap();
    let candidate = Reentrant {
        registry: Arc::downgrade(&reg),
        read: AtomicBool::new(false),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = reg.clone();
    std::thread::spawn(move || {
        tx.send(worker.replace("review.reentrant", candidate, None))
            .unwrap();
    });
    let handle = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("replacement deadlocked")
        .unwrap();
    assert_eq!(handle.generation, 2);
    assert_eq!(
        reg.get_definition("review.reentrant")
            .unwrap()
            .unwrap()
            .description,
        "replacement"
    );
}

#[test]
fn registration_and_replacement_enforce_the_same_candidate_checks() {
    struct Reject;
    impl apcore::registry::ModuleValidator for Reject {
        fn validate(
            &self,
            _: &dyn Module,
            _: Option<&ModuleDescriptor>,
        ) -> apcore::module::ValidationResult {
            apcore::module::ValidationResult::default()
        }
    }
    let candidate = |schema| {
        TestModule::new(ModuleAnnotations::default(), |_, _| async { Ok(json!({})) })
            .with_schemas(schema, json!({"type":"object"}))
    };
    let registry = Registry::new();
    let valid =
        json!({"type":"object","properties":{"name":{"type":"string","pattern":r"^\p{L}+$"}}});
    let invalid = json!({"type":"invalid"});
    registry
        .register_module("review.slot", Box::new(candidate(valid.clone())))
        .unwrap();
    let handle = registry
        .replace("review.slot", candidate(valid.clone()), None)
        .unwrap();
    for schema in [invalid, valid.clone()] {
        if schema == valid {
            registry.set_validator(Box::new(Reject));
        }
        assert_eq!(
            registry
                .register_module("review.second", Box::new(candidate(schema.clone())))
                .unwrap_err()
                .code,
            ErrorCode::GeneralInvalidInput
        );
        assert_eq!(
            registry
                .replace("review.slot", candidate(schema), None)
                .unwrap_err()
                .code,
            ErrorCode::GeneralInvalidInput
        );
        assert_eq!(
            registry
                .current_generation_handle("review.slot", None)
                .unwrap()
                .generation,
            handle.generation
        );
        assert!(!registry.has("review.second"));
    }
}

#[derive(Debug)]
struct AcquisitionError(ErrorCode);
#[async_trait]
impl ResourceFactory for AcquisitionError {
    fn inject_key_name(&self) -> &str {
        "resource"
    }
    async fn open(
        &self,
        _: &ResourceScope,
        _: &ReadonlyResourceMap,
    ) -> Result<Box<dyn ResourceLease>, ModuleError> {
        Err(ModuleError::new(self.0, "resource response lost"))
    }
}
#[async_trait]
impl UnitOfWorkFactory for AcquisitionError {
    fn inject_key_name(&self) -> &str {
        "transaction"
    }
    async fn begin(
        &self,
        _: &ResourceScope,
        _: &ReadonlyResourceMap,
    ) -> Result<Box<dyn UnitOfWork>, ModuleError> {
        Err(ModuleError::new(self.0, "transaction response lost"))
    }
}

#[tokio::test]
async fn acquisition_error_distinguishes_unconfirmed_begin_from_preceding_resource() {
    let registry = Arc::new(Registry::new());
    registry
        .register_module(
            "review.fail",
            Box::new(TestModule::new(
                ModuleAnnotations::default(),
                |_, _| async { panic!("unexpected dispatch") },
            )),
        )
        .unwrap();
    for (stage, code, expected) in [
        (
            "begin",
            ErrorCode::GeneralInternalError,
            "TRANSACTION_BEGIN_FAILED",
        ),
        (
            "begin",
            ErrorCode::ExecutionCancelled,
            "EXECUTION_CANCELLED",
        ),
        ("begin", ErrorCode::ModuleTimeout, "MODULE_TIMEOUT"),
        ("open", ErrorCode::ModuleTimeout, "MODULE_TIMEOUT"),
        ("open", ErrorCode::ExecutionCancelled, "EXECUTION_CANCELLED"),
    ] {
        let mut gov = plain_gov();
        gov.unit_of_work_factory = Some(Arc::new(AcquisitionError(code)));
        if stage == "open" {
            gov.resource_factories
                .push(Arc::new(AcquisitionError(code)));
        }
        let executor = Executor::in_memory_governed(registry.clone(), gov);
        let out = executor.invoke("review.fail", json!({}), None, None).await;
        assert_eq!(out.error.unwrap().code, expected);
        assert_eq!(out.execution_state, ExecutionState::Unknown);
        assert_eq!(
            out.commit_state,
            if stage == "begin" {
                CommitState::Unknown
            } else {
                CommitState::NotStarted
            }
        );
        assert!(!out.retryable);
        assert_eq!(out.recovery.unwrap().action, RecoveryAction::Reconcile);
    }
}

#[tokio::test]
async fn fallback_timeout_reports_the_step9_budget_including_resource_open() {
    let reg = Arc::new(Registry::new());
    let clock = Arc::new(FakeClock::new(0, None));
    let module_clock = clock.clone();
    let module = TestModule::new(ModuleAnnotations::default(), move |_, _| {
        module_clock.advance(18);
        std::future::pending()
    });
    reg.register_module("review.fallback", Box::new(module))
        .unwrap();
    let mut gov = plain_gov();
    gov.clock = Some(clock.clone());
    gov.resource_factories.push(Arc::new(DeadlineResource {
        clock,
        advance_ms: 7,
        closed: Arc::new(tokio::sync::Notify::new()),
        finish_close: None,
    }));
    let settings = apcore::executor::ExecutorSettings {
        default_timeout: 25,
        ..Default::default()
    };
    let ex = Executor::in_memory_governed_with_settings(reg, gov, settings);
    let (mut chunks, completion) =
        ex.stream_with_completion("review.fallback", json!({}), None, None);
    let error = tokio::time::timeout(Duration::from_secs(2), chunks.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ModuleTimeout);
    assert_eq!(error.details.get("timeout_ms"), Some(&json!(25)));
    assert_eq!(completion.await.reason, StreamEndReason::TimedOut);
}

#[tokio::test]
async fn denied_preflight_neither_discloses_approval_nor_audits() {
    let reg = Arc::new(Registry::new());
    reg.register_module(
        "mod.preflight",
        Box::new(TestModule::new(
            ModuleAnnotations {
                requires_approval: true,
                ..ModuleAnnotations::default()
            },
            |_, _| async { Ok(json!({})) },
        )),
    )
    .unwrap();
    let sink = Arc::new(InMemoryAuditSink::default());
    let mut config = plain_gov();
    config.audit_sink = Some(sink.clone());
    config.authorizer = Some(Arc::new(apcore::authorizer::DenyAllAuthorizer::default()));
    let executor = Executor::in_memory_governed(reg, config);
    let result = executor
        .validate("mod.preflight", &json!({}), None)
        .await
        .unwrap();
    assert!(!result.valid);
    assert!(!result.requires_approval);
    assert!(sink.records().is_empty());
}

#[test]
fn execution_policy_flags_conformance() {
    let path = crate::conformance_env::find_fixtures_root().join("execution_policy_flags.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in fixture["test_cases"].as_array().unwrap() {
        let expected = &case["expected"];
        let result = apcore::ExecutionPolicy::from_value(case["input"].clone());
        if expected["rejected"] == true {
            assert!(result.is_err(), "{}", case["id"]);
        } else {
            let policy = result.unwrap_or_else(|error| panic!("{}: {error}", case["id"]));
            assert_eq!(
                json!(policy.gate_destructive),
                expected["gate_destructive"],
                "{}",
                case["id"]
            );
            assert_eq!(json!(policy.strict), expected["strict"], "{}", case["id"]);
        }
    }
}

#[test]
fn registry_replacement_preserves_overrides() {
    let path =
        crate::conformance_env::find_fixtures_root().join("registry_replacement_overrides.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in fixture["test_cases"].as_array().unwrap() {
        let registry = Registry::new();
        let module_id = "demo.reload";
        let overrides = &case["registration_overrides"];
        let mut declared = descriptor(
            module_id,
            serde_json::from_value(overrides["annotations"].clone()).unwrap(),
        );
        declared.metadata = serde_json::from_value(overrides["metadata"].clone()).unwrap();
        let plain =
            || TestModule::new(ModuleAnnotations::default(), |_, _| async { Ok(json!({})) });
        registry
            .register(module_id, Box::new(plain()), declared)
            .unwrap();
        for _ in 0..2 {
            let mut replacement = plain();
            replacement.input_schema = case["replacement_schema"].clone();
            registry
                .commit_replace(
                    registry.begin_reload(module_id, None).unwrap(),
                    Arc::new(replacement),
                )
                .unwrap();
            let result = registry.get_definition(module_id).unwrap().unwrap();
            let expected = &case["expected"];
            assert_eq!(
                json!(result.annotations.unwrap().requires_approval),
                expected["requires_approval"]
            );
            assert_eq!(result.metadata["labels"], expected["labels"]);
            assert_eq!(
                json!(result.input_schema == case["replacement_schema"]),
                expected["uses_replacement_schema"]
            );
        }
    }
}

#[derive(Debug)]
struct PredispatchAuditSink {
    token: apcore::CancelToken,
    intent_ack: Option<bool>,
    disable_on_intent: Option<Arc<Registry>>,
    records: Mutex<Vec<AuditRecord>>,
}

#[async_trait]
impl AuditSink for PredispatchAuditSink {
    async fn record(&self, record: AuditRecord) -> Result<AuditAck, ModuleError> {
        self.records.lock().unwrap().push(record.clone());
        let mut acknowledged = true;
        if record.phase == apcore::audit::AuditPhase::Intent {
            if let Some(registry) = &self.disable_on_intent {
                registry.disable("demo.predispatch").unwrap();
            }
            if let Some(intent_ack) = self.intent_ack {
                self.token.cancel();
                acknowledged = intent_ack;
            }
        }
        if record.phase == apcore::audit::AuditPhase::Outcome && self.disable_on_intent.is_some() {
            assert_eq!(
                record.approval_status,
                apcore::audit::AuditApprovalStatus::NotRequired
            );
        }
        Ok(AuditAck {
            acknowledged,
            record_id: Some(record.audit_id),
            error: None,
        })
    }
}

#[tokio::test]
async fn conformance_predispatch_audit_outcome() {
    let path = crate::conformance_env::find_fixtures_root().join("predispatch_audit_outcome.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in fixture["test_cases"].as_array().unwrap() {
        let registry = Arc::new(Registry::new());
        registry
            .register_module(
                "demo.predispatch",
                Box::new(TestModule::new(
                    ModuleAnnotations::default(),
                    |_, _| async { panic!("unexpected dispatch") },
                )),
            )
            .unwrap();
        let token = apcore::CancelToken::new();
        if case["cancel_before"].as_bool() == Some(true) {
            token.cancel();
        }
        let clock = Arc::new(FakeClock::new(0, None));
        let expires = case["expire_in_authorizer"].as_bool() == Some(true);
        let auth_clock = clock.clone();
        let deny_rule_id = case["deny_rule_id"].as_str().map(str::to_owned);
        let mut cfg = plain_gov();
        cfg.clock = Some(clock);
        cfg.audit_disabled = case["audit_disabled"].as_bool().unwrap_or(false);
        cfg.authorizer = Some(Arc::new(apcore::authorizer::CallbackAuthorizer::new(
            move |request: &AuthorizationRequest| {
                if expires && request.phase == AuthorizationPhase::PreExecute {
                    auth_clock.advance(10);
                }
                let rule = deny_rule_id.clone();
                async move {
                    if let Some(rule_id) = rule {
                        let mut decision = AccessDecision::deny("fixture denied");
                        decision.rule_id = Some(rule_id);
                        Ok(decision)
                    } else {
                        Ok(AccessDecision::allow())
                    }
                }
            },
        )));
        let sink = Arc::new(PredispatchAuditSink {
            token: token.clone(),
            intent_ack: case["intent_ack"].as_bool(),
            disable_on_intent: (case["disable_on_intent"].as_bool() == Some(true))
                .then(|| registry.clone()),
            records: Mutex::new(Vec::new()),
        });
        cfg.audit_sink = Some(sink.clone());
        let executor = Executor::in_memory_governed_with_settings(
            registry,
            cfg,
            apcore::ExecutorSettings {
                global_timeout: 10,
                ..Default::default()
            },
        );
        let module_id = if case["invalid_module"].as_bool() == Some(true) {
            ""
        } else {
            "demo.predispatch"
        };
        let mut context = Context::anonymous();
        context.cancel_token = Some(token);
        let outcome = executor
            .invoke(module_id, json!({}), Some(&context), None)
            .await;
        let expected = &case["expected"];
        assert_eq!(
            json!(outcome.error.unwrap().code),
            expected["error_code"],
            "{}",
            case["id"]
        );
        assert_eq!(
            json!(sink
                .records
                .lock()
                .unwrap()
                .iter()
                .map(|record| record.phase)
                .collect::<Vec<_>>()),
            expected["phases"],
            "{}",
            case["id"]
        );
        assert_eq!(
            json!(outcome.execution_state),
            expected["execution_state"],
            "{}",
            case["id"]
        );
        assert_eq!(
            json!(outcome.audit_id.is_some_and(|id| id.starts_with("aud-"))),
            expected["audit_id_present"],
            "{}",
            case["id"]
        );
        if let Some(value) = expected.get("auth_verdict") {
            let mut record = sink.records.lock().unwrap().last().unwrap().clone();
            let wire = serde_json::to_value(&record).unwrap();
            assert_eq!(&wire["auth_verdict"], value, "{}", case["id"]);
            if let Some(rule) = expected.get("auth_rule_id") {
                assert_eq!(&wire["auth_rule_id"], rule, "{}", case["id"]);
            }
            record.prev_hash = Some("fixture-link".into());
            record.signature = Some("fixture-signature".into());
            let roundtrip: AuditRecord =
                serde_json::from_value(serde_json::to_value(&record).unwrap()).unwrap();
            assert_eq!(roundtrip.prev_hash, record.prev_hash);
            assert_eq!(roundtrip.signature, record.signature);
            assert_eq!(roundtrip.auth_verdict, record.auth_verdict);
        }
    }
}

struct ExpiringOutputSchema {
    test: TestModule,
    expire: Arc<AtomicBool>,
    clock: Arc<FakeClock>,
}

#[async_trait]
impl Module for ExpiringOutputSchema {
    fn description(&self) -> &str {
        self.test.description()
    }
    fn input_schema(&self) -> Value {
        self.test.input_schema()
    }
    fn output_schema(&self) -> Value {
        if self.expire.swap(false, Ordering::SeqCst) {
            self.clock.advance(10);
        }
        self.test.output_schema()
    }
    async fn execute(&self, inputs: Value, context: &Context<Value>) -> Result<Value, ModuleError> {
        self.test.execute(inputs, context).await
    }
}

#[tokio::test]
async fn expired_stream_does_not_spend_call_budget() {
    let clock = Arc::new(FakeClock::new(0, None));
    let expire = Arc::new(AtomicBool::new(false));
    let registry = Arc::new(Registry::new());
    registry
        .register_module(
            "demo.expiring",
            Box::new(ExpiringOutputSchema {
                test: TestModule::new(ModuleAnnotations::default(), |_, _| async {
                    panic!("unexpected dispatch")
                }),
                expire: expire.clone(),
                clock: clock.clone(),
            }),
        )
        .unwrap();
    let mut config = plain_gov();
    config.clock = Some(clock);
    let executor = Executor::in_memory_governed_with_settings(
        registry,
        config,
        apcore::ExecutorSettings {
            global_timeout: 10,
            ..Default::default()
        },
    );
    let budget = Arc::new(
        apcore::CallBudget::new(Some(1), Some(3), [("demo.expiring".into(), 3)].into()).unwrap(),
    );
    let context = Context::anonymous().with_budget(Some(budget.clone()));
    expire.store(true, Ordering::SeqCst);
    let (mut chunks, completion) =
        executor.stream_with_completion("demo.expiring", json!({}), Some(&context), None);
    let error = chunks.next().await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::ModuleTimeout);
    assert_eq!(
        completion.await.execution_state,
        Some(ExecutionState::NotExecuted)
    );
    let snapshot = budget.snapshot();
    assert_eq!(
        (
            snapshot.calls_used,
            snapshot.calls_reserved,
            snapshot.cost_used
        ),
        (0, 0, 0)
    );
}

#[tokio::test]
async fn direct_executor_rejects_discarding_audit_before_dispatch() {
    let reg = Arc::new(Registry::new());
    let reached = Arc::new(AtomicBool::new(false));
    let body_reached = reached.clone();
    reg.register_module(
        "demo.discard",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            move |_, _| {
                let reached = body_reached.clone();
                async move {
                    reached.store(true, Ordering::SeqCst);
                    Ok(json!({}))
                }
            },
        )),
    )
    .unwrap();
    let mut cfg = plain_gov();
    cfg.audit_sink = Some(Arc::new(DiscardingSink));
    let executor = Executor::in_memory_governed(reg, cfg);
    let result = executor.invoke("demo.discard", json!({}), None, None).await;
    assert_eq!(result.error.unwrap().code, "CONFIG_INVALID");
    assert!(!reached.load(Ordering::SeqCst));
}

#[tokio::test]
async fn explicit_top_level_caller_is_preserved_for_visibility() {
    let reg = Arc::new(Registry::new());
    reg.register_module(
        "demo.caller",
        Box::new(TestModule::new(
            ModuleAnnotations::default(),
            |_, _| async { Ok(json!({"ok": true})) },
        )),
    )
    .unwrap();
    let mut conf = plain_gov();
    conf.authorizer = Some(Arc::new(
        apcore::authorizer::StaticAllowlistAuthorizer::new([(
            Some("fixture.host".into()),
            "demo.caller".into(),
        )]),
    ));
    let executor = Executor::in_memory_governed(reg, conf);
    let mut context = Context::anonymous();
    context.caller_id = Some("fixture.host".into());
    let page = executor
        .list_callable(Some(&context), CapabilityQuery::default())
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(executor
        .call("demo.caller", json!({}), Some(&context), None)
        .await
        .is_ok());
}

#[test]
fn core_public_surface_conformance() {
    let path = crate::conformance_env::find_fixtures_root().join("core_public_surface.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in fixture["test_cases"].as_array().unwrap() {
        let available = match (
            case["surface"].as_str().unwrap(),
            case["rust"].as_str().unwrap(),
        ) {
            ("experimental", "read_artifact") => {
                let _ = apcore::experimental::read_artifact;
                true
            }
            ("experimental", "InputRequiredError") => {
                !std::any::type_name::<apcore::experimental::InputRequiredError>().is_empty()
            }
            ("contract", "CallBudget") => {
                !std::any::type_name::<apcore::contract::CallBudget>().is_empty()
            }
            ("contract", "executed_from_state") => {
                let _ = apcore::contract::executed_from_state;
                true
            }
            ("runtime", "compile_bound_entry") => {
                let _ = apcore::runtime::compile_bound_entry;
                true
            }
            ("runtime", "PublicEntryAuthorizer") => {
                !std::any::type_name::<apcore::runtime::PublicEntryAuthorizer>().is_empty()
            }
            ("runtime", "ScopedAuthorizer") => {
                !std::any::type_name::<apcore::runtime::ScopedAuthorizer>().is_empty()
            }
            ("root", "BoundEntry") => !std::any::type_name::<apcore::BoundEntry>().is_empty(),
            ("root", "project_safe_outcome_for_model") => {
                let _ = apcore::project_safe_outcome_for_model;
                true
            }
            _ => false,
        };
        assert_eq!(
            json!(available),
            case["expected"]["available"],
            "{}",
            case["id"]
        );
    }
}

#[tokio::test]
async fn conformance_invocation_error_projection() {
    let path =
        crate::conformance_env::find_fixtures_root().join("invocation_error_projection.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in fixture["test_cases"].as_array().unwrap() {
        let code = case["error_code"].as_str().unwrap().to_owned();
        let raw = case["raw_message"].as_str().unwrap().to_owned();
        let outcome = if case["mode"] == "resolve" {
            let mut input = base_outcome_input();
            input.audit_id = None;
            input.audit_status = AuditStatus::Disabled;
            input.execution_state = ExecutionState::NotExecuted;
            input.module_outcome = ModuleOutcome::Unknown;
            input.output = None;
            input.error_code = Some(code);
            input.error_message = Some(raw);
            resolve_invocation_outcome(input)
        } else {
            assert_eq!(case["mode"], "invoke");
            let registry = Arc::new(Registry::new());
            registry
                .register_module(
                    "demo.error",
                    Box::new(TestModule::new(
                        ModuleAnnotations::default(),
                        move |_, _| {
                            let error = if code == "MODULE_EXECUTE_ERROR" {
                                ModuleError::new(ErrorCode::ModuleExecuteError, &raw)
                            } else {
                                ModuleError::new_custom(&code, &raw).unwrap()
                            };
                            async { Err(error) }
                        },
                    )),
                )
                .unwrap();
            let mut cfg = plain_gov();
            cfg.audit_disabled = true;
            let executor = Executor::in_memory_governed(registry, cfg);
            executor.invoke("demo.error", json!({}), None, None).await
        };
        let err = outcome.error.unwrap();
        let expected = &case["expected"];
        assert_eq!(json!(err.code), expected["code"], "{}", case["id"]);
        assert_eq!(json!(err.message), expected["message"], "{}", case["id"]);
    }
}
