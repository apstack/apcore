//! Regression: `Registry::register_module` (2-arg) and `register_versioned`
//! must derive the descriptor's annotations from the module's `annotations()`
//! trait method, NOT discard them with `ModuleAnnotations::default()`.
//!
//! Before the fix, a sensitive module declaring `requires_approval = true`
//! registered via the canonical 2-arg `register_module` ended up with a
//! descriptor carrying `requires_approval = false`. Since the approval gate
//! (`builtin_steps.rs`) decides whether to fire from
//! `registry.get_definition().annotations.requires_approval`, the gate was
//! SILENTLY BYPASSED — a security-relevant divergence from apcore-python /
//! apcore-typescript, whose `register` paths derive annotations from the module.

use crate::governed_client;
use governed_client::governed_config;

use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

use apcore::approval::InMemoryGovernedApprovalHandler;
use apcore::authorizer::{
    AccessDecision, AuthorizationPhase, AuthorizationRequest, Authorizer, VisibilityDecision,
};
use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::registry::{ModuleDescriptor, Registry};
use apcore::Executor;

/// A sensitive tool that declares it requires approval via the trait method.
#[derive(Debug)]
struct SensitiveModule;

#[async_trait]
impl Module for SensitiveModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn description(&self) -> &'static str {
        "Delete a record (sensitive)"
    }
    fn tags(&self) -> Vec<String> {
        vec!["sensitive".to_string()]
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            requires_approval: true,
            ..ModuleAnnotations::default()
        }
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({ "deleted": true }))
    }
}

#[test]
fn register_module_preserves_module_annotations() {
    let registry = Registry::new();
    registry
        .register_module("executor.crm.delete", Box::new(SensitiveModule))
        .expect("register_module");

    let def = registry
        .get_definition("executor.crm.delete")
        .expect("get_definition ok")
        .expect("module registered");
    let annotations = def.annotations.expect("annotations present");
    assert!(
        annotations.requires_approval,
        "register_module must derive requires_approval from module.annotations()"
    );
    assert!(def.tags.contains(&"sensitive".to_string()));
}

#[test]
fn client_register_preserves_module_annotations() {
    let client = apcore::APCore::new();
    let id = "executor.crm.delete";
    client.register(id, Box::new(SensitiveModule)).unwrap();
    let descriptor = client.registry().get_definition(id).unwrap().unwrap();
    assert!(descriptor.annotations.unwrap().requires_approval);
    assert_eq!(descriptor.tags, ["sensitive"]);
}

struct PlainModule;

#[async_trait]
impl Module for PlainModule {
    fn input_schema(&self) -> Value {
        json!({})
    }
    fn output_schema(&self) -> Value {
        json!({})
    }
    fn description(&self) -> &'static str {
        "Versioned module"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"ok": true}))
    }
}

#[derive(Debug, Default)]
struct PauseAcl {
    entered: Notify,
    resume: Notify,
}

#[async_trait]
impl Authorizer for PauseAcl {
    async fn authorize(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<AccessDecision, ModuleError> {
        if request.phase == AuthorizationPhase::PreExecute {
            self.entered.notify_one();
            self.resume.notified().await;
        }
        Ok(AccessDecision::allow())
    }

    fn check_visibility(
        &self,
        _: &str,
        _: &ModuleDescriptor,
        _: &Context<Value>,
    ) -> Result<VisibilityDecision, ModuleError> {
        Ok(VisibilityDecision::denied("fixture denies discovery"))
    }
}

#[tokio::test]
async fn invocation_keeps_its_descriptor_while_waiting_for_acl() {
    let condition = Arc::new(PauseAcl::default());
    let id = "test.versioned";
    let registry = Arc::new(Registry::new());
    let descriptor: ModuleDescriptor = serde_json::from_value(json!({
        "module_id": id,
        "input_schema": {},
        "output_schema": {},
        "annotations": ModuleAnnotations {
            requires_approval: true,
            ..ModuleAnnotations::default()
        },
    }))
    .unwrap();
    registry
        .register(id, Box::new(PlainModule), descriptor)
        .unwrap();
    let mut config = governed_config();
    config.authorizer = Some(condition.clone());
    config.approval_handler = Some(Arc::new(InMemoryGovernedApprovalHandler::new("rejected")));
    let executor = Executor::in_memory_governed(registry.clone(), config);
    let execution = executor.call(id, json!({}), None, None);
    let register_replacement = async {
        condition.entered.notified().await;
        registry
            .register_versioned(id, Box::new(PlainModule), Some("2.0.0"), None)
            .unwrap();
        condition.resume.notify_one();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(execution, register_replacement)
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap_err().code, ErrorCode::ApprovalDenied);
}

#[test]
fn register_versioned_preserves_module_annotations() {
    let registry = Registry::new();
    registry
        .register_versioned("executor.crm.delete", Box::new(SensitiveModule), None, None)
        .expect("register_versioned");

    let def = registry
        .get_definition("executor.crm.delete")
        .expect("get_definition ok")
        .expect("module registered");
    assert!(
        def.annotations
            .expect("annotations present")
            .requires_approval,
        "register_versioned must derive requires_approval from module.annotations()"
    );
}

/// End-to-end proof the approval gate fires for a module registered via the
/// 2-arg `register_module` — i.e. the gate is no longer silently bypassed.
#[tokio::test]
async fn approval_gate_fires_after_register_module() {
    let registry = Registry::new();
    registry
        .register_module("executor.crm.delete", Box::new(SensitiveModule))
        .expect("register_module");

    let mut config = governed_config();
    config.approval_handler = Some(Arc::new(InMemoryGovernedApprovalHandler::new("rejected")));
    let executor = Executor::in_memory_governed(registry, config);

    let result = executor
        .call("executor.crm.delete", json!({}), None, None)
        .await;

    let err = result.expect_err("approval gate must deny the sensitive call");
    assert_eq!(
        err.code,
        ErrorCode::ApprovalDenied,
        "gate must fire with ApprovalDenied, not silently execute"
    );
}
