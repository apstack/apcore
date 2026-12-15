//! APCore 0.35 W4 conformance tests: Step 7 deadlines & audit gate, Step 8 AdmissionGuard,
//! Step 9 ResourceFactory / UnitOfWork / typed InjectKey, and Step 11 OutcomeObserver.

use std::any::Any;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::Notify;

use apcore::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
    ApprovalVerification,
};
use apcore::approval_scope::{
    ApprovalAuditCoordinator, ApprovalAuditGateState, AuditGateConfirmResult,
};
use apcore::audit::{AuditAck, AuditFailurePolicy, AuditRecord, AuditSink, InMemoryAuditSink};
use apcore::authorizer::{
    AccessDecision, AuthorizationRequest, Authorizer, VisibilityDecision, VisibilityHint,
};
use apcore::clock::FakeClock;
use apcore::context::{Context, Identity};
use apcore::errors::{ErrorCode, ModuleError};
use apcore::executor::{Executor, ExecutorSettings};
use apcore::governed::GovernedConfig;
use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::{ModuleDescriptor, Registry};
use apcore::resources::{
    AdmissionGuard, AdmissionPermit, AdmissionView, CloseReason, CommitResult, CommitResultState,
    InjectKey, OutcomeObserver, PermitOutcomeFacts, ReadonlyResourceMap, ResourceFactory,
    ResourceLease, ResourceScope, RollbackResult, RollbackResultState, UnitOfWork,
    UnitOfWorkFactory,
};

#[derive(Debug)]
struct AllowAuthorizer;

#[async_trait]
impl Authorizer for AllowAuthorizer {
    async fn authorize(&self, _req: &AuthorizationRequest) -> Result<AccessDecision, ModuleError> {
        Ok(AccessDecision::allow())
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

fn make_ctx(clock: Option<Arc<FakeClock>>) -> Context<Value> {
    let mut attrs = HashMap::new();
    attrs.insert("partition_id".to_string(), json!("p1"));
    let id = Identity::new("u1".into(), "user".into(), vec!["admin".into()], attrs);
    let mut ctx = Context::new(id);
    ctx.caller_id = Some("caller-1".into());
    if let Some(c) = clock {
        ctx = ctx.with_clock(c);
    }
    ctx
}

fn make_desc(id: &str, ann: ModuleAnnotations) -> ModuleDescriptor {
    let mut d: ModuleDescriptor = serde_json::from_value(json!({
        "module_id": id,
        "description": "test module",
        "input_schema": {
            "type": "object",
            "properties": { "x": { "type": "integer" } },
            "required": ["x"]
        },
        "output_schema": {
            "type": "object",
            "properties": { "y": { "type": "integer" } },
            "required": ["y"]
        }
    }))
    .unwrap();
    d.annotations = Some(ann);
    d
}

type AsyncExecFn = Arc<
    dyn Fn(
            Value,
            Context<Value>,
        ) -> futures_util::future::BoxFuture<'static, Result<Value, ModuleError>>
        + Send
        + Sync,
>;

struct FnModule {
    ann: ModuleAnnotations,
    func: AsyncExecFn,
}

impl FnModule {
    fn new<F, Fut>(ann: ModuleAnnotations, f: F) -> Self
    where
        F: Fn(Value, Context<Value>) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<Value, ModuleError>> + Send + 'static,
    {
        Self {
            ann,
            func: Arc::new(move |inputs, ctx| Box::pin(f(inputs, ctx))),
        }
    }
}

#[async_trait]
impl Module for FnModule {
    fn description(&self) -> &str {
        "test module"
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "x": { "type": "integer" } },
            "required": ["x"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "y": { "type": "integer" } },
            "required": ["y"]
        })
    }

    fn annotations(&self) -> ModuleAnnotations {
        self.ann.clone()
    }

    async fn execute(&self, inputs: Value, context: &Context<Value>) -> Result<Value, ModuleError> {
        (self.func)(inputs, context.clone()).await
    }
}

#[derive(Debug)]
struct HangingApprovalHandler {
    entered: Arc<Notify>,
}

#[async_trait]
impl ApprovalHandler for HangingApprovalHandler {
    async fn request_approval(
        &self,
        _req: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        self.entered.notify_one();
        std::future::pending::<()>().await;
        unreachable!()
    }

    async fn verify_approval(
        &self,
        _credential: &str,
        _binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        Ok(ApprovalVerification {
            valid: true,
            status: "approved".into(),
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
            status: "consumed".into(),
            reason: None,
            approval_correlation_id: None,
        })
    }
}

#[tokio::test]
async fn w4_iv07_request_approval_obeys_global_deadline() {
    let clock = Arc::new(FakeClock::new(1000, None));
    let entered = Arc::new(Notify::new());
    let dispatched = Arc::new(AtomicUsize::new(0));
    let d_clone = Arc::clone(&dispatched);

    let reg = Arc::new(Registry::new());
    let mut ann = ModuleAnnotations::default();
    ann.requires_approval = true;
    reg.register(
        "mod.a",
        Box::new(FnModule::new(ann.clone(), move |inputs, _ctx| {
            let d = Arc::clone(&d_clone);
            async move {
                d.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "y": inputs["x"] }))
            }
        })),
        make_desc("mod.a", ann),
    )
    .unwrap();

    let sink = Arc::new(InMemoryAuditSink::new(true, None));
    let mut settings = ExecutorSettings::default();
    settings.global_timeout = 50;
    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(Arc::new(AllowAuthorizer));
    gov.audit_sink = Some(sink.clone());
    gov.approval_handler = Some(Arc::new(HangingApprovalHandler {
        entered: Arc::clone(&entered),
    }));
    gov.clock = Some(clock.clone());
    let ex = Arc::new(Executor::in_memory_governed_with_settings(
        reg, gov, settings,
    ));

    let ex_task = Arc::clone(&ex);
    let ctx = make_ctx(Some(Arc::clone(&clock)));
    let handle = tokio::spawn(async move {
        ex_task
            .call("mod.a", json!({ "x": 1 }), Some(&ctx), None)
            .await
    });

    entered.notified().await;
    tokio::task::yield_now().await;
    clock.advance(60);

    let err = handle.await.unwrap().expect_err("expected MODULE_TIMEOUT");
    assert_eq!(err.code, ErrorCode::ModuleTimeout);
    assert_eq!(dispatched.load(Ordering::SeqCst), 0);
    assert!(sink.records().iter().any(|r| {
        r.phase == apcore::audit::AuditPhase::Outcome
            && r.execution_state == apcore::audit::ExecutionState::NotExecuted
    }));
}

#[derive(Debug)]
struct PendingApprovalHandler;

#[async_trait]
impl ApprovalHandler for PendingApprovalHandler {
    async fn request_approval(
        &self,
        _req: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        let mut r = ApprovalResult::default();
        r.status = "pending".into();
        r.audit_id = Some("apr-corr-1".into());
        Ok(r)
    }

    async fn verify_approval(
        &self,
        _credential: &str,
        _binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        Ok(ApprovalVerification {
            valid: true,
            status: "approved".into(),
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
            status: "consumed".into(),
            reason: None,
            approval_correlation_id: None,
        })
    }
}

#[derive(Debug)]
struct FailingAuditSink;

#[async_trait]
impl AuditSink for FailingAuditSink {
    async fn record(&self, _entry: AuditRecord) -> Result<AuditAck, ModuleError> {
        Err(ModuleError::new(
            ErrorCode::GeneralInternalError,
            "audit offline",
        ))
    }
}

#[derive(Debug)]
struct RecordingCoordinator {
    ok: bool,
    calls: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl ApprovalAuditCoordinator for RecordingCoordinator {
    async fn confirm_approval_audit(
        &self,
        correlation_id: &str,
        _attempt_id: &str,
        _audit_id: &str,
        _receipt: Option<&str>,
    ) -> Result<AuditGateConfirmResult, ModuleError> {
        self.calls.lock().unwrap().push(correlation_id.to_string());
        Ok(AuditGateConfirmResult {
            confirmed: self.ok,
            gate_state: if self.ok {
                ApprovalAuditGateState::Confirmed
            } else {
                ApprovalAuditGateState::Failed
            },
            reason: None,
        })
    }
}

#[tokio::test]
async fn w4_iv23_pending_approval_fails_closed_when_audit_or_coordinator_fails() {
    let reg = Arc::new(Registry::new());
    let mut ann = ModuleAnnotations::default();
    ann.requires_approval = true;
    reg.register(
        "mod.p",
        Box::new(FnModule::new(ann.clone(), |inputs, _ctx| async move {
            Ok(json!({ "y": inputs["x"] }))
        })),
        make_desc("mod.p", ann),
    )
    .unwrap();

    let calls = Arc::new(Mutex::new(Vec::new()));

    // Case A: audit fails -> AUDIT_PRE_DISPATCH_FAILED, coordinator not called
    let mut gov_a = GovernedConfig::default();
    gov_a.authorizer = Some(Arc::new(AllowAuthorizer));
    gov_a.audit_sink = Some(Arc::new(FailingAuditSink));
    gov_a.audit_failure_policy = AuditFailurePolicy::FailClosed;
    gov_a.approval_handler = Some(Arc::new(PendingApprovalHandler));
    gov_a.approval_audit_coordinator = Some(Arc::new(RecordingCoordinator {
        ok: true,
        calls: Arc::clone(&calls),
    }));
    let ex_a = Executor::in_memory_governed(Arc::clone(&reg), gov_a);
    let err_a = ex_a
        .call("mod.p", json!({ "x": 1 }), Some(&make_ctx(None)), None)
        .await
        .expect_err("expected AUDIT_PRE_DISPATCH_FAILED");
    assert_eq!(err_a.wire_code(), "AUDIT_PRE_DISPATCH_FAILED");
    assert!(calls.lock().unwrap().is_empty());

    // Case B: audit succeeds, coordinator rejects -> AUDIT_PRE_DISPATCH_FAILED + activation_pending_reconcile
    let mut gov_b = GovernedConfig::default();
    gov_b.authorizer = Some(Arc::new(AllowAuthorizer));
    gov_b.audit_sink = Some(Arc::new(InMemoryAuditSink::new(true, None)));
    gov_b.audit_failure_policy = AuditFailurePolicy::FailClosed;
    gov_b.approval_handler = Some(Arc::new(PendingApprovalHandler));
    gov_b.approval_audit_coordinator = Some(Arc::new(RecordingCoordinator {
        ok: false,
        calls: Arc::clone(&calls),
    }));
    let ex_b = Executor::in_memory_governed(Arc::clone(&reg), gov_b);
    let err_b = ex_b
        .call("mod.p", json!({ "x": 1 }), Some(&make_ctx(None)), None)
        .await
        .expect_err("expected AUDIT_PRE_DISPATCH_FAILED");
    assert_eq!(err_b.wire_code(), "AUDIT_PRE_DISPATCH_FAILED");
    assert_eq!(
        err_b.details.get("activation_pending_reconcile"),
        Some(&json!(true))
    );
    assert_eq!(calls.lock().unwrap().len(), 1);

    // Case C: audit + coordinator succeed -> APPROVAL_PENDING
    let mut gov_c = GovernedConfig::default();
    gov_c.authorizer = Some(Arc::new(AllowAuthorizer));
    gov_c.audit_sink = Some(Arc::new(InMemoryAuditSink::new(true, None)));
    gov_c.audit_failure_policy = AuditFailurePolicy::FailClosed;
    gov_c.approval_handler = Some(Arc::new(PendingApprovalHandler));
    gov_c.approval_audit_coordinator = Some(Arc::new(RecordingCoordinator {
        ok: true,
        calls: Arc::clone(&calls),
    }));
    let ex_c = Executor::in_memory_governed(Arc::clone(&reg), gov_c);
    let err_c = ex_c
        .call("mod.p", json!({ "x": 1 }), Some(&make_ctx(None)), None)
        .await
        .expect_err("expected APPROVAL_PENDING");
    assert_eq!(err_c.code, ErrorCode::ApprovalPending);
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[derive(Debug)]
struct TrackingPermit {
    name: String,
    events: Arc<Mutex<Vec<String>>>,
}

impl AdmissionPermit for TrackingPermit {
    fn record_outcome(&self, facts: &PermitOutcomeFacts) {
        self.events.lock().unwrap().push(format!(
            "record:{}:dispatched={}:{}",
            self.name,
            facts.dispatched,
            facts.error_code.as_deref().unwrap_or("none")
        ));
    }

    fn release_capacity(&self) {
        self.events
            .lock()
            .unwrap()
            .push(format!("release:{}", self.name));
    }
}

#[derive(Debug)]
struct PassGuard {
    name: String,
    events: Arc<Mutex<Vec<String>>>,
}

impl AdmissionGuard for PassGuard {
    fn acquire(&self, view: &AdmissionView) -> Result<Box<dyn AdmissionPermit>, ModuleError> {
        self.events.lock().unwrap().push(format!(
            "acquire:{}:{}:{}",
            self.name, view.partition_id, view.module_id
        ));
        Ok(Box::new(TrackingPermit {
            name: self.name.clone(),
            events: Arc::clone(&self.events),
        }))
    }
}

#[derive(Debug)]
struct RejectGuard {
    events: Arc<Mutex<Vec<String>>>,
}

impl AdmissionGuard for RejectGuard {
    fn acquire(&self, _view: &AdmissionView) -> Result<Box<dyn AdmissionPermit>, ModuleError> {
        self.events.lock().unwrap().push("acquire:reject".into());
        let mut err = ModuleError::new(ErrorCode::Official("CIRCUIT_OPEN"), "breaker open");
        err.retryable = Some(true);
        Err(err)
    }
}

#[tokio::test]
async fn w4_ex03_ex10_admission_guard_abort_and_reverse_release() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let dispatched = Arc::new(AtomicUsize::new(0));
    let d_clone = Arc::clone(&dispatched);

    let reg = Arc::new(Registry::new());
    reg.register(
        "mod.g",
        Box::new(FnModule::new(
            ModuleAnnotations::default(),
            move |inputs, _ctx| {
                let d = Arc::clone(&d_clone);
                async move {
                    d.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({ "y": inputs["x"] }))
                }
            },
        )),
        make_desc("mod.g", ModuleAnnotations::default()),
    )
    .unwrap();

    // Subcase 1: Second guard rejects -> first permit aborted & released, D=0
    let mut gov1 = GovernedConfig::default();
    gov1.authorizer = Some(Arc::new(AllowAuthorizer));
    gov1.audit_sink = Some(Arc::new(InMemoryAuditSink::new(true, None)));
    gov1.admission_guards = vec![
        Arc::new(PassGuard {
            name: "g1".into(),
            events: Arc::clone(&events),
        }),
        Arc::new(RejectGuard {
            events: Arc::clone(&events),
        }),
    ];
    let ex = Executor::in_memory_governed(Arc::clone(&reg), gov1);
    let err = ex
        .call("mod.g", json!({ "x": 1 }), Some(&make_ctx(None)), None)
        .await
        .expect_err("expected CIRCUIT_OPEN");
    assert_eq!(err.wire_code(), "CIRCUIT_OPEN");
    assert_eq!(dispatched.load(Ordering::SeqCst), 0);
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            "acquire:g1:p1:mod.g",
            "acquire:reject",
            "record:g1:dispatched=false:CIRCUIT_OPEN",
            "release:g1",
        ]
    );

    // Subcase 2: Guards pass, then Step 8 intent audit fails -> permits released in reverse
    events.lock().unwrap().clear();
    let mut gov2 = GovernedConfig::default();
    gov2.authorizer = Some(Arc::new(AllowAuthorizer));
    gov2.audit_sink = Some(Arc::new(FailingAuditSink));
    gov2.audit_failure_policy = AuditFailurePolicy::FailClosed;
    gov2.admission_guards = vec![
        Arc::new(PassGuard {
            name: "g1".into(),
            events: Arc::clone(&events),
        }),
        Arc::new(PassGuard {
            name: "g2".into(),
            events: Arc::clone(&events),
        }),
    ];
    let ex2 = Executor::in_memory_governed(Arc::clone(&reg), gov2);
    let err2 = ex2
        .call("mod.g", json!({ "x": 1 }), Some(&make_ctx(None)), None)
        .await
        .expect_err("expected AUDIT_RESERVATION_FAILED");
    assert_eq!(err2.wire_code(), "AUDIT_RESERVATION_FAILED");
    assert_eq!(dispatched.load(Ordering::SeqCst), 0);
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            "acquire:g1:p1:mod.g",
            "acquire:g2:p1:mod.g",
            "record:g1:dispatched=false:AUDIT_RESERVATION_FAILED",
            "record:g2:dispatched=false:AUDIT_RESERVATION_FAILED",
            "release:g2",
            "release:g1",
        ]
    );
}

#[derive(Debug)]
struct CacheVal {
    env: String,
}

#[derive(Debug)]
struct ScopedDbView {
    rows: Mutex<Vec<String>>,
}

impl ScopedDbView {
    fn insert(&self, item: String) {
        self.rows.lock().unwrap().push(item);
    }
}

#[derive(Debug)]
struct CacheLease {
    val: Arc<CacheVal>,
    lifecycle: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl ResourceLease for CacheLease {
    fn value(&self) -> Arc<dyn Any + Send + Sync> {
        self.val.clone()
    }

    async fn close(self: Box<Self>, _reason: CloseReason) -> Result<(), ModuleError> {
        self.lifecycle.lock().unwrap().push("close:cache".into());
        Ok(())
    }
}

#[derive(Debug)]
struct CacheFactory {
    lifecycle: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl ResourceFactory for CacheFactory {
    fn inject_key_name(&self) -> &str {
        "cache"
    }

    async fn open(
        &self,
        _scope: &ResourceScope,
        _resources: &ReadonlyResourceMap,
    ) -> Result<Box<dyn ResourceLease>, ModuleError> {
        self.lifecycle.lock().unwrap().push("open:cache".into());
        Ok(Box::new(CacheLease {
            val: Arc::new(CacheVal { env: "test".into() }),
            lifecycle: Arc::clone(&self.lifecycle),
        }))
    }
}

#[derive(Debug)]
struct FakeUoW {
    view: Arc<ScopedDbView>,
    commit_mode: CommitResultState,
    lifecycle: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl UnitOfWork for FakeUoW {
    fn value(&self) -> Arc<dyn Any + Send + Sync> {
        self.view.clone()
    }

    async fn commit(self: Box<Self>) -> CommitResult {
        self.lifecycle.lock().unwrap().push("uow:commit".into());
        CommitResult {
            state: self.commit_mode,
            diagnostic: None,
        }
    }

    async fn rollback(self: Box<Self>) -> RollbackResult {
        self.lifecycle.lock().unwrap().push("uow:rollback".into());
        RollbackResult {
            state: RollbackResultState::RolledBack,
            diagnostic: None,
        }
    }
}

#[derive(Debug)]
struct FakeUoWFactory {
    deps: Vec<String>,
    commit_mode: CommitResultState,
    fail_begin: bool,
    lifecycle: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl UnitOfWorkFactory for FakeUoWFactory {
    fn inject_key_name(&self) -> &str {
        "db"
    }

    fn depends_on(&self) -> &[String] {
        &self.deps
    }

    async fn begin(
        &self,
        _scope: &ResourceScope,
        resources: &ReadonlyResourceMap,
    ) -> Result<Box<dyn UnitOfWork>, ModuleError> {
        assert!(resources.contains_key("cache"));
        self.lifecycle.lock().unwrap().push("uow:begin".into());
        if self.fail_begin {
            return Err(ModuleError::new(
                ErrorCode::GeneralInternalError,
                "pool exhausted",
            ));
        }
        Ok(Box::new(FakeUoW {
            view: Arc::new(ScopedDbView {
                rows: Mutex::new(Vec::new()),
            }),
            commit_mode: self.commit_mode,
            lifecycle: Arc::clone(&self.lifecycle),
        }))
    }
}

#[derive(Debug)]
struct PanickingObserver {
    observed: Arc<Mutex<Vec<Value>>>,
}

impl OutcomeObserver for PanickingObserver {
    fn observe(&self, redacted_outcome: &Value) {
        self.observed.lock().unwrap().push(redacted_outcome.clone());
        panic!("observer panic must be isolated");
    }
}

#[tokio::test]
async fn w4_wr_resources_uow_validate_before_commit_observer_isolation_and_stream_reject() {
    let lifecycle = Arc::new(Mutex::new(Vec::<String>::new()));
    let observed = Arc::new(Mutex::new(Vec::<Value>::new()));
    let cache_key: InjectKey<CacheVal> = InjectKey::new("cache");
    let db_key: InjectKey<ScopedDbView> = InjectKey::new("db");

    let reg = Arc::new(Registry::new());
    let lc1 = Arc::clone(&lifecycle);
    let ck = cache_key.clone();
    let dk = db_key.clone();
    reg.register(
        "mod.tx",
        Box::new(FnModule::new(
            ModuleAnnotations::default(),
            move |inputs, ctx| {
                let lc = Arc::clone(&lc1);
                let ck = ck.clone();
                let dk = dk.clone();
                async move {
                    let cache = ctx.inject(&ck).expect("cache injected");
                    let db = ctx.inject(&dk).expect("db view injected");
                    db.insert(cache.env.clone());
                    lc.lock().unwrap().push("execute".into());
                    Ok(json!({ "y": inputs["x"].as_i64().unwrap() + 1 }))
                }
            },
        )),
        make_desc("mod.tx", ModuleAnnotations::default()),
    )
    .unwrap();

    let lc2 = Arc::clone(&lifecycle);
    reg.register(
        "mod.badout",
        Box::new(FnModule::new(
            ModuleAnnotations::default(),
            move |_inputs, _ctx| {
                let lc = Arc::clone(&lc2);
                async move {
                    lc.lock().unwrap().push("execute".into());
                    Ok(json!({ "wrong": "shape" }))
                }
            },
        )),
        make_desc("mod.badout", ModuleAnnotations::default()),
    )
    .unwrap();

    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(Arc::new(AllowAuthorizer));
    gov.audit_sink = Some(Arc::new(InMemoryAuditSink::new(true, None)));
    gov.resource_factories = vec![Arc::new(CacheFactory {
        lifecycle: Arc::clone(&lifecycle),
    })];
    gov.unit_of_work_factory = Some(Arc::new(FakeUoWFactory {
        deps: vec!["cache".into()],
        commit_mode: CommitResultState::Committed,
        fail_begin: false,
        lifecycle: Arc::clone(&lifecycle),
    }));
    gov.outcome_observers = vec![Arc::new(PanickingObserver {
        observed: Arc::clone(&observed),
    })];
    let ex = Executor::in_memory_governed(Arc::clone(&reg), gov);

    // 1. Happy path
    let out = ex
        .call("mod.tx", json!({ "x": 4 }), Some(&make_ctx(None)), None)
        .await
        .expect("expected ok");
    assert_eq!(out, json!({ "y": 5 }));
    assert_eq!(
        *lifecycle.lock().unwrap(),
        vec![
            "open:cache",
            "uow:begin",
            "execute",
            "uow:commit",
            "close:cache"
        ]
    );
    assert_eq!(
        observed.lock().unwrap().last().unwrap()["commit_state"],
        json!("committed")
    );

    // 2. Output validation fails -> rollback BEFORE commit
    lifecycle.lock().unwrap().clear();
    let bad_err = ex
        .call("mod.badout", json!({ "x": 1 }), Some(&make_ctx(None)), None)
        .await
        .expect_err("expected SchemaValidationError");
    assert_eq!(bad_err.code, ErrorCode::SchemaValidationError);
    assert_eq!(
        *lifecycle.lock().unwrap(),
        vec![
            "open:cache",
            "uow:begin",
            "execute",
            "uow:rollback",
            "close:cache"
        ]
    );
    assert_eq!(
        observed.lock().unwrap().last().unwrap()["commit_state"],
        json!("rolled_back")
    );

    // 3. Commit ack lost -> TRANSACTION_COMMIT_UNKNOWN, retryable=false
    lifecycle.lock().unwrap().clear();
    let mut gov_u = GovernedConfig::default();
    gov_u.authorizer = Some(Arc::new(AllowAuthorizer));
    gov_u.audit_sink = Some(Arc::new(InMemoryAuditSink::new(true, None)));
    gov_u.resource_factories = vec![Arc::new(CacheFactory {
        lifecycle: Arc::clone(&lifecycle),
    })];
    gov_u.unit_of_work_factory = Some(Arc::new(FakeUoWFactory {
        deps: vec!["cache".into()],
        commit_mode: CommitResultState::Unknown,
        fail_begin: false,
        lifecycle: Arc::clone(&lifecycle),
    }));
    gov_u.outcome_observers = vec![Arc::new(PanickingObserver {
        observed: Arc::clone(&observed),
    })];
    let ex_unk = Executor::in_memory_governed(Arc::clone(&reg), gov_u);
    let err_u = ex_unk
        .call("mod.tx", json!({ "x": 1 }), Some(&make_ctx(None)), None)
        .await
        .expect_err("expected TRANSACTION_COMMIT_UNKNOWN");
    assert_eq!(err_u.wire_code(), "TRANSACTION_COMMIT_UNKNOWN");
    assert_eq!(err_u.retryable, Some(false));
    assert_eq!(
        observed.lock().unwrap().last().unwrap()["commit_state"],
        json!("unknown")
    );

    // 4. Begin fails -> TRANSACTION_BEGIN_FAILED, cache closed
    lifecycle.lock().unwrap().clear();
    let mut gov_b = GovernedConfig::default();
    gov_b.authorizer = Some(Arc::new(AllowAuthorizer));
    gov_b.audit_sink = Some(Arc::new(InMemoryAuditSink::new(true, None)));
    gov_b.resource_factories = vec![Arc::new(CacheFactory {
        lifecycle: Arc::clone(&lifecycle),
    })];
    gov_b.unit_of_work_factory = Some(Arc::new(FakeUoWFactory {
        deps: vec!["cache".into()],
        commit_mode: CommitResultState::Committed,
        fail_begin: true,
        lifecycle: Arc::clone(&lifecycle),
    }));
    let ex_beg = Executor::in_memory_governed(Arc::clone(&reg), gov_b);
    let err_b = ex_beg
        .call("mod.tx", json!({ "x": 1 }), Some(&make_ctx(None)), None)
        .await
        .expect_err("expected TRANSACTION_BEGIN_FAILED");
    assert_eq!(err_b.wire_code(), "TRANSACTION_BEGIN_FAILED");
    assert_eq!(
        *lifecycle.lock().unwrap(),
        vec!["open:cache", "uow:begin", "close:cache"]
    );

    // 5. WR-08: stream rejects UnitOfWorkFactory with CONFIG_INVALID
    let sctx = make_ctx(None);
    let mut stream = ex.stream("mod.tx", json!({ "x": 1 }), Some(&sctx), None);
    let first = stream.next().await.expect("expected error item");
    assert_eq!(first.unwrap_err().wire_code(), "CONFIG_INVALID");
}

#[tokio::test]
async fn w5_iv19_real_step_timed_trace_records_all_11_stages() {
    let clock = Arc::new(FakeClock::new(5000, None));
    let clk = Arc::clone(&clock);
    let reg = Arc::new(Registry::new());
    reg.register(
        "mod.trace",
        Box::new(FnModule::new(
            ModuleAnnotations::default(),
            move |inputs, _ctx| {
                let clk = Arc::clone(&clk);
                async move {
                    clk.advance(25);
                    Ok(json!({ "y": inputs["x"].as_i64().unwrap() * 2 }))
                }
            },
        )),
        make_desc("mod.trace", ModuleAnnotations::default()),
    )
    .unwrap();

    let mut gov = GovernedConfig::default();
    gov.authorizer = Some(Arc::new(AllowAuthorizer));
    gov.audit_sink = Some(Arc::new(InMemoryAuditSink::new(true, None)));
    gov.clock = Some(clock.clone());
    let ex = Executor::in_memory_governed(reg, gov);

    let ctx = make_ctx(Some(Arc::clone(&clock)));
    let (out, trace) = ex
        .call_with_trace("mod.trace", json!({ "x": 3 }), Some(&ctx), None)
        .await
        .expect("expected ok");
    assert_eq!(out, json!({ "y": 6 }));
    assert!(trace.success);
    let names: Vec<&str> = trace.steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "context_creation",
            "module_lookup",
            "pre_execute_authorization",
            "input_normalization",
            "input_validation",
            "post_validation_authorization",
            "approval_verification",
            "dispatch_admission",
            "execute",
            "output_validation",
            "audit_outcome",
        ]
    );
    let exec_step = trace.steps.iter().find(|s| s.name == "execute").unwrap();
    assert!((exec_step.duration_ms - 25.0).abs() < f64::EPSILON);
    assert!((trace.total_duration_ms - 25.0).abs() < f64::EPSILON);
}
