//! Governed execution policy, approval requests, and structured audit outcomes.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};

use apcore::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalRequest, ApprovalResult, ApprovalVerification,
    GovernedApprovalHandler, InMemoryGovernedApprovalHandler,
};
use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::executor::Executor;
use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::registry::{ModuleDescriptor, Registry, DEFAULT_MODULE_VERSION};
use apcore::{
    AllowAllAuthorizer, AuditApprovalStatus, AuditOutcome, AuditPhase, AuditRecord,
    DenyAllAuthorizer, ExecutionPolicy, GovernedConfig, InMemoryAuditSink, NoopAuditSink,
    PolicyRule,
};

// ---------------------------------------------------------------------------
// Test module + harness
// ---------------------------------------------------------------------------

/// Governance is declared on the INSTANCE, mirroring the Python fixture this
/// registry copies: `getattr(module, "annotations")` is what apcore-python
/// resolves, and PROTOCOL_SPEC §7.4 Step 5 binds `annotations =
/// module.annotations`. `descriptor()` below carries the same values so
/// registry introspection still reports them.
#[derive(Debug)]
struct EchoModule {
    annotations: ModuleAnnotations,
}

impl EchoModule {
    fn new(requires_approval: bool, destructive: bool) -> Self {
        Self {
            annotations: ModuleAnnotations {
                requires_approval,
                destructive,
                ..ModuleAnnotations::default()
            },
        }
    }
}

#[async_trait]
impl Module for EchoModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "echo module"
    }
    fn annotations(&self) -> ModuleAnnotations {
        self.annotations.clone()
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"status": "executed"}))
    }
}

fn descriptor(module_id: &str, requires_approval: bool, destructive: bool) -> ModuleDescriptor {
    ModuleDescriptor {
        module_id: module_id.to_string(),
        name: None,
        description: "echo module".to_string(),
        documentation: None,
        input_schema: json!({"type": "object"}),
        output_schema: json!({"type": "object"}),
        version: DEFAULT_MODULE_VERSION.to_string(),
        tags: vec![],
        annotations: Some(ModuleAnnotations {
            requires_approval,
            destructive,
            ..ModuleAnnotations::default()
        }),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    }
}

/// Registry mirroring the Python fixture:
/// - `orders.list_orders` — plain module (no governance annotations)
/// - `orders.delete_order` — destructive=true, requires_approval=false (#76 footgun)
/// - `admin.reset` — requires_approval=true
fn make_registry() -> Arc<Registry> {
    let reg = Arc::new(Registry::new());
    reg.register(
        "orders.list_orders",
        Box::new(EchoModule::new(false, false)),
        descriptor("orders.list_orders", false, false),
    )
    .unwrap();
    reg.register(
        "orders.delete_order",
        Box::new(EchoModule::new(false, true)),
        descriptor("orders.delete_order", false, true),
    )
    .unwrap();
    reg.register(
        "admin.reset",
        Box::new(EchoModule::new(true, false)),
        descriptor("admin.reset", true, false),
    )
    .unwrap();
    reg
}

fn config() -> GovernedConfig {
    let mut config = GovernedConfig::default();
    config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    config.audit_sink = Some(Arc::new(NoopAuditSink));
    config
}

fn executor(registry: Arc<Registry>) -> Executor {
    Executor::in_memory_governed(registry, config())
}

/// Approval handler that records requests and returns a fixed status.
#[derive(Debug)]
struct RecordingHandler {
    requests: Arc<Mutex<Vec<ApprovalRequest>>>,
    status: String,
}

impl RecordingHandler {
    fn new(status: &str) -> (Self, Arc<Mutex<Vec<ApprovalRequest>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                requests: Arc::clone(&requests),
                status: status.to_string(),
            },
            requests,
        )
    }
}

#[async_trait]
impl GovernedApprovalHandler for RecordingHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        self.requests.lock().push(request.clone());
        let mut result = ApprovalResult::default();
        result.status.clone_from(&self.status);
        Ok(result)
    }
    async fn verify_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        panic!("a fresh approval request never verifies a credential")
    }
    async fn consume_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        panic!("a fresh approval request never consumes a credential")
    }
}

fn audited_executor(mut config: GovernedConfig) -> (Executor, Arc<InMemoryAuditSink>) {
    let sink = Arc::new(InMemoryAuditSink::default());
    config.audit_sink = Some(sink.clone());
    (Executor::in_memory_governed(make_registry(), config), sink)
}

fn outcomes(sink: &InMemoryAuditSink) -> Vec<AuditRecord> {
    sink.records()
        .into_iter()
        .filter(|record| record.phase == AuditPhase::Outcome)
        .collect()
}

// ---------------------------------------------------------------------------
// Approval gate integration
// ---------------------------------------------------------------------------

#[tokio::test]
async fn policy_forces_approval_handler_consulted() {
    let (handler, requests) = RecordingHandler::new("approved");
    let mut config = config();
    config.approval_handler = Some(Arc::new(handler));
    config.policy = Some(Arc::new(ExecutionPolicy::new(vec![PolicyRule::new(
        "orders.delete_*",
    )
    .unwrap()
    .with_requires_approval(true)
    .with_reason("sign-off")])));
    let exec = Executor::in_memory_governed(make_registry(), config);

    let out = exec
        .call("orders.delete_order", json!({}), None, None)
        .await
        .unwrap();
    assert_eq!(out["status"], "executed");
    assert_eq!(requests.lock().len(), 1);
    assert_eq!(requests.lock()[0].module_id, "orders.delete_order");
}

#[tokio::test]
async fn policy_forces_approval_deny_blocks() {
    let mut config = config();
    config.approval_handler = Some(Arc::new(InMemoryGovernedApprovalHandler::new("rejected")));
    config.policy = Some(Arc::new(ExecutionPolicy::new(vec![PolicyRule::new(
        "orders.delete_*",
    )
    .unwrap()
    .with_requires_approval(true)])));
    let exec = Executor::in_memory_governed(make_registry(), config);

    let err = exec
        .call("orders.delete_order", json!({}), None, None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ApprovalDenied);
}

#[tokio::test]
async fn policy_exemption_cannot_remove_module_approval() {
    let (handler, requests) = RecordingHandler::new("rejected");
    let mut config = config();
    config.approval_handler = Some(Arc::new(handler));
    config.policy = Some(Arc::new(ExecutionPolicy::new(vec![PolicyRule::new(
        "admin.reset",
    )
    .unwrap()
    .with_requires_approval(false)])));
    let exec = Executor::in_memory_governed(make_registry(), config);

    let error = exec
        .call("admin.reset", json!({}), None, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalDenied);
    assert_eq!(requests.lock().len(), 1);
}

#[tokio::test]
async fn strict_policy_fails_closed_without_handler() {
    let mut config = config();
    config.policy = Some(Arc::new(ExecutionPolicy::new(vec![]).with_strict(true)));
    let exec = Executor::in_memory_governed(make_registry(), config);

    let err = exec
        .call("admin.reset", json!({}), None, None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ApprovalDenied);
    assert!(err.message.contains("no ApprovalHandler"));
}

#[tokio::test]
async fn strict_policy_without_gated_modules_executes() {
    let mut config = config();
    config.policy = Some(Arc::new(ExecutionPolicy::new(vec![]).with_strict(true)));
    let exec = Executor::in_memory_governed(make_registry(), config);

    let out = exec
        .call("orders.list_orders", json!({}), None, None)
        .await
        .unwrap();
    assert_eq!(out["status"], "executed");
}

#[tokio::test]
async fn nonstrict_policy_without_handler_still_fails_closed() {
    let mut config = config();
    config.policy = Some(Arc::new(ExecutionPolicy::default().with_strict(false)));
    let exec = Executor::in_memory_governed(make_registry(), config);
    for _ in 0..2 {
        let error = exec
            .call("admin.reset", json!({}), None, None)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::ApprovalDenied);
    }
}

#[tokio::test]
async fn destructive_opt_out_still_executes() {
    let mut config = config();
    config.policy = Some(Arc::new(
        ExecutionPolicy::default().with_gate_destructive(false),
    ));
    let exec = Executor::in_memory_governed(make_registry(), config);
    let out = exec
        .call("orders.delete_order", json!({}), None, None)
        .await
        .unwrap();
    assert_eq!(out["status"], "executed");
}

#[tokio::test]
async fn gate_destructive_covers_destructive_module() {
    let (handler, requests) = RecordingHandler::new("approved");
    let mut config = config();
    config.approval_handler = Some(Arc::new(handler));
    config.policy = Some(Arc::new(
        ExecutionPolicy::new(vec![]).with_gate_destructive(true),
    ));
    let exec = Executor::in_memory_governed(make_registry(), config);

    let out = exec
        .call("orders.delete_order", json!({}), None, None)
        .await
        .unwrap();
    assert_eq!(out["status"], "executed");
    assert_eq!(requests.lock().len(), 1);
}

#[tokio::test]
async fn independent_assemblies_apply_their_own_policy() {
    let mut first = config();
    first.policy = Some(Arc::new(
        ExecutionPolicy::default().with_gate_destructive(false),
    ));
    first.approval_handler = Some(Arc::new(InMemoryGovernedApprovalHandler::new("rejected")));
    let registry = make_registry();
    let permissive = Executor::in_memory_governed(registry.clone(), first);
    let default = executor(registry);
    assert_eq!(
        permissive
            .call("orders.delete_order", json!({}), None, None)
            .await
            .unwrap()["status"],
        "executed"
    );
    assert_eq!(
        default
            .call("orders.delete_order", json!({}), None, None)
            .await
            .unwrap_err()
            .code,
        ErrorCode::ApprovalDenied
    );
}

#[tokio::test]
async fn policy_gated_request_upholds_annotations_contract() {
    // ApprovalRequest.annotations must keep "requires_approval is guaranteed
    // true" (PROTOCOL_SPEC §7) even when the gate was policy-forced on a module
    // that declares requires_approval=false.
    let (handler, requests) = RecordingHandler::new("approved");
    let mut config = config();
    config.approval_handler = Some(Arc::new(handler));
    config.policy = Some(Arc::new(ExecutionPolicy::new(vec![PolicyRule::new(
        "orders.delete_*",
    )
    .unwrap()
    .with_requires_approval(true)])));
    let exec = Executor::in_memory_governed(make_registry(), config);

    exec.call("orders.delete_order", json!({}), None, None)
        .await
        .unwrap();
    let reqs = requests.lock();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].annotations.requires_approval); // effective, not the raw false
    assert!(reqs[0].annotations.destructive); // module's own value untouched
}

#[tokio::test]
async fn gate_destructive_request_upholds_annotations_contract() {
    let (handler, requests) = RecordingHandler::new("approved");
    let mut config = config();
    config.approval_handler = Some(Arc::new(handler));
    config.policy = Some(Arc::new(
        ExecutionPolicy::new(vec![]).with_gate_destructive(true),
    ));
    let exec = Executor::in_memory_governed(make_registry(), config);

    exec.call("orders.delete_order", json!({}), None, None)
        .await
        .unwrap();
    let reqs = requests.lock();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].annotations.requires_approval);
    assert!(reqs[0].annotations.destructive);
}

#[tokio::test]
async fn policy_destructive_override_visible_to_handler() {
    // A policy that marks a module destructive shows that to the handler.
    let (handler, requests) = RecordingHandler::new("approved");
    let mut config = config();
    config.approval_handler = Some(Arc::new(handler));
    config.policy = Some(Arc::new(ExecutionPolicy::new(vec![PolicyRule::new(
        "admin.reset",
    )
    .unwrap()
    .with_destructive(true)])));
    let exec = Executor::in_memory_governed(make_registry(), config);

    exec.call("admin.reset", json!({}), None, None)
        .await
        .unwrap();
    let reqs = requests.lock();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].annotations.requires_approval);
    assert!(reqs[0].annotations.destructive); // policy-effective, module declared false
}

// ---------------------------------------------------------------------------
// Governance audit outcomes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn granted_and_rejected_approvals_emit_correlated_outcomes() {
    for (decision, expected) in [
        ("approved", AuditApprovalStatus::Approved),
        ("rejected", AuditApprovalStatus::Rejected),
    ] {
        let mut config = config();
        config.approval_handler = Some(Arc::new(InMemoryGovernedApprovalHandler::new(decision)));
        let (exec, sink) = audited_executor(config);
        let result = exec.call("admin.reset", json!({}), None, None).await;
        assert_eq!(result.is_ok(), decision == "approved");
        let records = outcomes(&sink);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].approval_status, expected);
        assert!(records[0].approval_correlation_id.is_some());
        assert!(!records[0].trace_id.is_empty());
    }
}

#[tokio::test]
async fn absent_handler_audits_rejection_under_either_policy_strictness() {
    for strict in [true, false] {
        let mut config = config();
        config.policy = Some(Arc::new(ExecutionPolicy::default().with_strict(strict)));
        let (exec, sink) = audited_executor(config);
        let error = exec
            .call("admin.reset", json!({}), None, None)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::ApprovalDenied);
        let records = outcomes(&sink);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].approval_status, AuditApprovalStatus::Rejected);
        assert!(records[0].approval_correlation_id.is_none());
    }
}

#[tokio::test]
async fn policy_forced_approval_audits_the_effective_decision() {
    let mut config = config();
    config.approval_handler = Some(Arc::new(InMemoryGovernedApprovalHandler::new("approved")));
    config.policy = Some(Arc::new(ExecutionPolicy::new(vec![PolicyRule::new(
        "orders.list_*",
    )
    .unwrap()
    .with_requires_approval(true)
    .with_reason("sign-off")])));
    let (exec, sink) = audited_executor(config);
    exec.call("orders.list_orders", json!({}), None, None)
        .await
        .unwrap();
    let records = outcomes(&sink);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].approval_status, AuditApprovalStatus::Approved);
    assert_eq!(records[0].module_id, "orders.list_orders");
}

#[tokio::test]
async fn calls_without_approval_do_not_audit_an_approval_decision() {
    let (exec, sink) = audited_executor(config());
    exec.call("orders.list_orders", json!({}), None, None)
        .await
        .unwrap();
    let records = outcomes(&sink);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].approval_status, AuditApprovalStatus::NotRequired);
    assert!(records[0].approval_correlation_id.is_none());
}

#[tokio::test]
async fn authorization_denial_preserves_error_metadata_and_audits_the_attempt() {
    let mut config = config();
    config.authorizer = Some(Arc::new(DenyAllAuthorizer::default()));
    let (exec, sink) = audited_executor(config);
    let err = exec
        .call("orders.list_orders", json!({}), None, None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ACLDenied);
    assert!(err.message.contains("orders.list_orders"));
    assert_eq!(err.retryable, Some(false));
    assert_eq!(err.user_fixable, Some(false));
    assert_eq!(err.details["target_id"], json!("orders.list_orders"));
    let records = outcomes(&sink);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].outcome, AuditOutcome::Denied);
    assert!(!records[0].trace_id.is_empty());
}

#[tokio::test]
async fn preflight_denial_audits_without_an_intent_or_approval() {
    let mut config = config();
    config.authorizer = Some(Arc::new(DenyAllAuthorizer::default()));
    let (exec, sink) = audited_executor(config);
    let result = exec
        .validate("orders.list_orders", &json!({}), None)
        .await
        .unwrap();
    assert!(!result.valid);
    let records = sink.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].phase, AuditPhase::Outcome);
    assert_eq!(records[0].outcome, AuditOutcome::Denied);
    assert_eq!(records[0].approval_status, AuditApprovalStatus::NotRequired);
    assert!(records[0].approval_correlation_id.is_none());
    assert!(records[0].redacted_inputs.is_none());
}

// ---------------------------------------------------------------------------
// validate() preflight reflects policy
// ---------------------------------------------------------------------------

#[tokio::test]
async fn validate_reports_policy_forced_approval() {
    let mut config = config();
    config.policy = Some(Arc::new(ExecutionPolicy::new(vec![PolicyRule::new(
        "orders.delete_*",
    )
    .unwrap()
    .with_requires_approval(true)])));
    let exec = Executor::in_memory_governed(make_registry(), config);
    let preflight = exec
        .validate("orders.delete_order", &json!({}), None)
        .await
        .unwrap();
    assert!(preflight.requires_approval);
}

#[tokio::test]
async fn validate_reports_gate_destructive() {
    let mut config = config();
    config.policy = Some(Arc::new(
        ExecutionPolicy::new(vec![]).with_gate_destructive(true),
    ));
    let exec = Executor::in_memory_governed(make_registry(), config);
    let preflight = exec
        .validate("orders.delete_order", &json!({}), None)
        .await
        .unwrap();
    assert!(preflight.requires_approval);
}

#[tokio::test]
async fn validate_reports_policy_exemption() {
    let mut config = config();
    config.policy = Some(Arc::new(ExecutionPolicy::new(vec![PolicyRule::new(
        "admin.reset",
    )
    .unwrap()
    .with_requires_approval(false)])));
    let exec = Executor::in_memory_governed(make_registry(), config);
    let preflight = exec
        .validate("admin.reset", &json!({}), None)
        .await
        .unwrap();
    assert!(preflight.requires_approval);
}

#[tokio::test]
async fn validate_without_policy_unchanged() {
    let exec = executor(make_registry());
    assert!(
        exec.validate("admin.reset", &json!({}), None)
            .await
            .unwrap()
            .requires_approval
    );
    assert!(
        !exec
            .validate("orders.list_orders", &json!({}), None)
            .await
            .unwrap()
            .requires_approval
    );
}
