//! Approval decisions carry audit metadata through the Core observer.

use crate::governed_client;
use governed_client::governed_config;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};

use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::module::{Module, ModuleAnnotations};
use apcore::pipeline::{PipelineContext, Step};
use apcore::registry::registry::{ModuleDescriptor, Registry, DEFAULT_MODULE_VERSION};
use apcore::{AutoApproveHandler, BuiltinApprovalGate};

#[derive(Debug)]
struct NoopModule;

#[async_trait]
impl Module for NoopModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "noop module that requires approval"
    }
    /// Declared on the INSTANCE: PROTOCOL_SPEC §7.4 Step 5 gates on
    /// `module.annotations`, so this is what makes the gate fire. The
    /// descriptor below carries the same value for introspection.
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            requires_approval: true,
            ..ModuleAnnotations::default()
        }
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

fn descriptor_requiring_approval(module_id: &str, module: &NoopModule) -> ModuleDescriptor {
    let annotations = ModuleAnnotations {
        requires_approval: true,
        ..ModuleAnnotations::default()
    };
    ModuleDescriptor {
        module_id: module_id.to_string(),
        name: None,
        description: module.description().to_string(),
        documentation: None,
        input_schema: module.input_schema(),
        output_schema: module.output_schema(),
        version: DEFAULT_MODULE_VERSION.to_string(),
        tags: vec![],
        annotations: Some(annotations),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    }
}

#[tokio::test]
async fn test_approval_gate_emits_approval_decision_observation() {
    let module_id = "needs.approval";

    let registry = Arc::new(Registry::new());
    let descriptor = descriptor_requiring_approval(module_id, &NoopModule);
    registry
        .register(module_id, Box::new(NoopModule), descriptor)
        .expect("register module requiring approval");

    let context = Context::<Value>::anonymous();

    let observed = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&observed);
    let mut ctx = PipelineContext::new(module_id, json!({}), context, "standard");
    ctx.observers.add(Arc::new(move |event| {
        captured.lock().unwrap().push(event.clone())
    }));
    ctx.registry = Some(registry);
    ctx.approval_handler = Some(Arc::new(AutoApproveHandler));

    let result = BuiltinApprovalGate.execute(&mut ctx).await;
    assert!(
        result.is_ok(),
        "auto-approved gate should continue: {result:?}"
    );

    let events = observed.lock().unwrap();
    let [decision] = events.as_slice() else {
        panic!("expected one approval decision");
    };
    assert_eq!(decision.event_type, "approval.decision");
    assert_eq!(decision.severity.as_deref(), Some("info"));
    assert_eq!(decision.payload["module_id"], json!(module_id));
    assert_eq!(decision.payload["status"], json!("approved"));
    assert_eq!(decision.payload["approved_by"], json!("auto"));
    assert_eq!(decision.payload["reason"], Value::Null);
    assert_eq!(decision.payload["approval_id"], Value::Null);
}

#[tokio::test]
async fn pending_approval_publishes_only_the_audit_identifier() {
    use apcore::audit::{AuditApprovalStatus, AuditPhase, InMemoryAuditSink};
    use apcore::{ErrorCode, Executor, InMemoryGovernedApprovalHandler};

    let registry = Arc::new(Registry::new());
    let module_id = "needs.approval";
    registry
        .register(
            module_id,
            Box::new(NoopModule),
            descriptor_requiring_approval(module_id, &NoopModule),
        )
        .unwrap();
    let ctx = Context::<Value>::anonymous();
    let audit = Arc::new(InMemoryAuditSink::default());
    let approval = Arc::new(InMemoryGovernedApprovalHandler::new("pending"));
    let mut config = governed_config();
    config.approval_handler = Some(approval.clone());
    config.audit_sink = Some(audit.clone());
    let executor = Executor::in_memory_governed(registry, config);

    let error = executor
        .call(module_id, json!({}), Some(&ctx), None)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalPending);
    let token = approval.last_issued_credential().unwrap();
    let records = audit.records();
    let [record] = records.as_slice() else {
        panic!("expected one pending outcome record: {records:?}");
    };
    assert_eq!(record.phase, AuditPhase::Outcome);
    assert_eq!(record.approval_status, AuditApprovalStatus::Pending);
    let public_id = record.approval_correlation_id.as_ref().unwrap();
    assert_eq!(error.details["audit_id"], json!(public_id));
    assert!(!error.to_dict().to_string().contains(&token));
    assert!(!serde_json::to_string(record).unwrap().contains(&token));
}
