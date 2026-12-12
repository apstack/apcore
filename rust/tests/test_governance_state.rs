//! Governed executor posture, provider reporting, and registration liveness.

use std::collections::HashMap;
use std::sync::Arc;

use apcore::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalRequest, ApprovalResult, ApprovalVerification,
    GovernedApprovalHandler,
};
use apcore::context::Context;
use apcore::module::{Module, ModuleAnnotations};
use apcore::pipeline::{ExecutionStrategy, PipelineContext, Step, StepResult};
use apcore::registry::registry::{ModuleDescriptor, Registry};
use apcore::{DenyAllAuthorizer, ExecutionPolicy, Executor, GovernedConfig};
use serde_json::json;

fn registry_with(control: &[(&str, bool)], read: bool) -> Arc<Registry> {
    let registry = Arc::new(Registry::new());
    for (id, requires_approval) in control {
        register(&registry, id, *requires_approval);
    }
    if read {
        register(&registry, "system.health.summary", false);
    }
    registry
}

fn register(registry: &Arc<Registry>, id: &str, requires_approval: bool) {
    struct Dummy;
    #[async_trait::async_trait]
    impl Module for Dummy {
        fn description(&self) -> &'static str {
            "dummy"
        }
        fn input_schema(&self) -> serde_json::Value {
            json!({})
        }
        fn output_schema(&self) -> serde_json::Value {
            json!({})
        }
        async fn execute(
            &self,
            _inputs: serde_json::Value,
            _ctx: &Context<serde_json::Value>,
        ) -> Result<serde_json::Value, apcore::errors::ModuleError> {
            Ok(json!({}))
        }
    }

    let mut annotations = ModuleAnnotations::default();
    annotations.requires_approval = requires_approval;
    let descriptor = ModuleDescriptor {
        module_id: id.to_string(),
        name: None,
        description: String::new(),
        documentation: None,
        input_schema: json!({}),
        output_schema: json!({}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(annotations),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    registry
        .register_internal(id, Box::new(Dummy), descriptor)
        .expect("register_internal should succeed");
}

fn executor(registry: Arc<Registry>) -> Executor {
    Executor::new_default(registry)
}

#[test]
fn no_system_modules_is_not_an_unprotected_surface() {
    let state = executor(Arc::new(Registry::new())).governance_state();
    assert!(!state.control_modules_registered);
    assert!(!state.read_modules_registered);
    assert!(!state.unprotected_control_surface);
}

#[test]
fn read_modules_only_is_not_a_control_surface() {
    // Six read-only modules and no ACL is an information-disclosure question,
    // not a control-plane one. The flag must not fire where there is no write
    // surface at all.
    let state = executor(registry_with(&[], true)).governance_state();
    assert!(state.read_modules_registered);
    assert!(!state.control_modules_registered);
    assert!(!state.unprotected_control_surface);
}

#[test]
fn configured_non_strict_policy_still_wires_both_gates() {
    let registry = registry_with(&[("system.control.reload_module", true)], true);
    let mut config = GovernedConfig::default();
    config.policy = Some(Arc::new(ExecutionPolicy::default().with_strict(false)));
    let state = Executor::in_memory_governed(registry, config).governance_state();
    assert!(state.control_modules_registered);
    assert!(state.builtin_acl_gate_wired);
    assert!(state.builtin_approval_gate_wired);
    assert!(state.policy_strict);
    assert!(!state.unprotected_control_surface);
}

#[test]
fn authorizer_configured_and_wired() {
    let registry = registry_with(&[("system.control.reload_module", true)], true);
    let mut config = GovernedConfig::default();
    config.authorizer = Some(Arc::new(DenyAllAuthorizer::default()));
    let state = Executor::in_memory_governed(registry, config).governance_state();
    assert!(state.acl_configured);
    assert!(state.builtin_acl_gate_wired);
    assert!(!state.unprotected_control_surface);
}

#[tokio::test]
async fn a_custom_step_named_acl_check_cannot_replace_the_governed_gate() {
    // PROTOCOL_SPEC 6.6.5.2. A name test would set the flag here, and a false
    // `builtin_acl_gate_wired` is the one direction that must never happen: it
    // reports a gate that is not there. `Step::builtin_gate` defaults to
    // `None`, so this step cannot claim to be the gate.
    struct LookalikeAclCheck;
    #[async_trait::async_trait]
    impl Step for LookalikeAclCheck {
        fn name(&self) -> &str {
            "acl_check"
        }
        fn description(&self) -> &str {
            "looks like the ACL gate, consults no ACL"
        }
        fn removable(&self) -> bool {
            true
        }
        fn replaceable(&self) -> bool {
            true
        }
        async fn execute(
            &self,
            _ctx: &mut PipelineContext,
        ) -> Result<StepResult, apcore::errors::ModuleError> {
            Ok(StepResult::continue_step())
        }
    }

    let registry = registry_with(&[("system.control.reload_module", true)], true);
    let strategy = ExecutionStrategy::new("lookalike", vec![Box::new(LookalikeAclCheck)])
        .expect("strategy should build");
    let ex = executor(registry);
    let denial = ex
        .call_with_trace(
            "system.control.reload_module",
            json!({}),
            None,
            None,
            Some(&strategy),
        )
        .await
        .unwrap_err();
    assert_eq!(denial.code, apcore::ErrorCode::PipelineConfigurationError);
    let state = ex.governance_state();
    assert!(state.builtin_acl_gate_wired);
    assert!(!state.acl_configured);
}

#[test]
fn a_handler_does_not_gate_an_unannotated_control_module() {
    // PROTOCOL_SPEC 6.6.5.1.1 — approval_gate is per-module conditional. It
    // returns before consulting the handler when the module does not declare
    // requires_approval, so a wired gate plus a handler gates nothing. The
    // v1.15.0 formula answered `false` here.
    let registry = registry_with(&[("system.control.custom_thing", false)], true);
    let mut config = GovernedConfig::default();
    config.approval_handler = Some(Arc::new(NeverCalledHandler));
    let ex = Executor::in_memory_governed(registry, config);

    let state = ex.governance_state();
    assert!(state.approval_handler_configured);
    assert!(state.builtin_approval_gate_wired);
    assert!(!state.all_control_modules_require_approval);
    assert!(state.unprotected_control_surface);
}

#[test]
fn strict_policy_does_not_gate_an_unannotated_control_module() {
    let registry = registry_with(&[("system.control.custom_thing", false)], true);
    let ex = executor(registry);

    let state = ex.governance_state();
    assert!(state.policy_strict);
    assert!(!state.all_control_modules_require_approval);
    assert!(state.unprotected_control_surface);
}

#[test]
fn all_annotated_with_a_handler_is_gated() {
    let registry = registry_with(&[("system.control.reload_module", true)], true);
    let mut config = GovernedConfig::default();
    config.approval_handler = Some(Arc::new(NeverCalledHandler));
    let ex = Executor::in_memory_governed(registry, config);

    let state = ex.governance_state();
    assert!(state.all_control_modules_require_approval);
    assert!(!state.unprotected_control_surface);
}

#[test]
fn one_unannotated_control_module_is_a_hole_in_the_surface() {
    let registry = registry_with(
        &[
            ("system.control.reload_module", true),
            ("system.control.custom_thing", false),
        ],
        true,
    );
    let mut config = GovernedConfig::default();
    config.approval_handler = Some(Arc::new(NeverCalledHandler));
    let ex = Executor::in_memory_governed(registry, config);

    let state = ex.governance_state();
    assert!(!state.all_control_modules_require_approval);
    assert!(state.unprotected_control_surface);
}

#[test]
fn the_accessor_is_a_pure_read() {
    // PROTOCOL_SPEC 6.6.5.3: never enforces, warns, panics or mutates.
    let ex = executor(registry_with(
        &[("system.control.reload_module", true)],
        true,
    ));
    assert_eq!(ex.governance_state(), ex.governance_state());
}

#[test]
fn the_accessor_is_live_not_cached() {
    let registry = registry_with(&[("system.control.reload_module", true)], true);
    let ex = executor(registry.clone());
    let before = ex.governance_state();
    register(&registry, "system.control.example", false);
    let after = ex.governance_state();

    assert!(before.all_control_modules_require_approval);
    assert!(!after.all_control_modules_require_approval);
}

/// Panics if invoked. `governance_state()` is a pure read (6.6.5.3): it reports
/// that a handler is attached, and must never consult it.
#[derive(Debug)]
struct NeverCalledHandler;

#[async_trait::async_trait]
impl GovernedApprovalHandler for NeverCalledHandler {
    async fn request_approval(
        &self,
        _request: &ApprovalRequest,
    ) -> Result<ApprovalResult, apcore::ModuleError> {
        panic!("governance_state must not invoke the handler");
    }

    async fn verify_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalVerification, apcore::ModuleError> {
        panic!("governance_state must not invoke the handler")
    }
    async fn consume_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalConsumeResult, apcore::ModuleError> {
        panic!("governance_state must not invoke the handler")
    }
}
