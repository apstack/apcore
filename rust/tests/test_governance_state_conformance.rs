//! Assert the shared governed state and startup report through the public executor.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use apcore::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalVerification,
};
use apcore::context::Context;
use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::registry::{ModuleDescriptor, Registry};
use apcore::{
    AllowAllAuthorizer, DenyAllAuthorizer, ExecutionPolicy, Executor, GovernanceState,
    GovernedConfig, InMemoryAuditSink,
};
use serde_json::{json, Value};

use crate::conformance_env::find_fixtures_root;

fn load_fixture(name: &str) -> Value {
    let path = find_fixtures_root().join(format!("{name}.json"));
    let content = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("Failed to read fixture: {}", path.display()));
    serde_json::from_str(&content).unwrap_or_else(|e| panic!("Invalid JSON in {name}: {e}"))
}

/// 6.6.5.3 — the accessor reports a handler is attached; it must never consult it.
#[derive(Debug)]
struct NeverCalledHandler;

#[async_trait::async_trait]
impl ApprovalHandler for NeverCalledHandler {
    async fn request_approval(
        &self,
        _request: &apcore::approval::ApprovalRequest,
    ) -> Result<apcore::approval::ApprovalResult, apcore::errors::ModuleError> {
        panic!("governance_state() must not invoke the approval handler");
    }
    async fn verify_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalVerification, apcore::ModuleError> {
        panic!("governance_state() must not verify an approval");
    }
    async fn consume_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalConsumeResult, apcore::ModuleError> {
        panic!("governance_state() must not consume an approval");
    }
}

fn register(registry: &Registry, id: &str, requires_approval: bool) {
    struct Dummy;
    #[async_trait::async_trait]
    impl Module for Dummy {
        fn description(&self) -> &'static str {
            "conformance control module"
        }
        fn input_schema(&self) -> Value {
            json!({})
        }
        fn output_schema(&self) -> Value {
            json!({})
        }
        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            panic!("governance_state() must not execute the module");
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

fn build(setup: &Value) -> Executor {
    let registry = Arc::new(Registry::new());
    for entry in setup["control_modules"]
        .as_array()
        .expect("control_modules")
    {
        register(
            &registry,
            entry["module_id"].as_str().expect("module_id"),
            entry["requires_approval"]
                .as_bool()
                .expect("requires_approval"),
        );
    }
    if setup["read_modules"].as_bool().unwrap_or(false) {
        register(&registry, "system.health.summary", false);
    }

    let mut config = GovernedConfig::default();
    if setup["authorizer_attached"].as_bool().unwrap_or(false) {
        config.authorizer = Some(Arc::new(DenyAllAuthorizer::default()));
    }
    if setup["approval_handler_attached"]
        .as_bool()
        .unwrap_or(false)
    {
        config.approval_handler = Some(Arc::new(NeverCalledHandler));
    }
    Executor::in_memory_governed(registry, config)
}

fn field(state: &GovernanceState, name: &str) -> bool {
    match name {
        "control_modules_registered" => state.control_modules_registered,
        "read_modules_registered" => state.read_modules_registered,
        "acl_configured" => state.acl_configured,
        "builtin_acl_gate_wired" => state.builtin_acl_gate_wired,
        "approval_handler_configured" => state.approval_handler_configured,
        "builtin_approval_gate_wired" => state.builtin_approval_gate_wired,
        "policy_strict" => state.policy_strict,
        "governed_assembly" => state.governed_assembly,
        "all_control_modules_require_approval" => state.all_control_modules_require_approval,
        "unprotected_control_surface" => state.unprotected_control_surface,
        other => panic!("fixture declares unknown field {other:?}"),
    }
}

#[test]
fn conformance_governance_state() {
    let fixture = load_fixture("governance_state");
    let cases = fixture["test_cases"].as_array().expect("test_cases");
    assert!(!cases.is_empty(), "fixture must declare cases");

    for case in cases {
        let id = case["id"].as_str().expect("id");
        let note = case["note"].as_str().unwrap_or("");
        let executor = build(&case["setup"]);
        let state = executor.governance_state();
        for (name, expected) in case["expected"].as_object().expect("expected") {
            assert_eq!(
                json!(field(&state, name)),
                *expected,
                "{id}: {name} — {note}"
            );
        }
        assert_eq!(
            executor.governance_state(),
            state,
            "{id}: reading state is pure"
        );
    }
}

#[tokio::test]
async fn conformance_approval_startup_report() {
    struct Target {
        id: String,
        requires_approval: bool,
        dispatched: Arc<Mutex<Vec<String>>>,
    }
    #[async_trait::async_trait]
    impl Module for Target {
        fn description(&self) -> &'static str {
            "Conformance approval module"
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations {
                requires_approval: self.requires_approval,
                ..ModuleAnnotations::default()
            }
        }
        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, apcore::ModuleError> {
            self.dispatched.lock().unwrap().push(self.id.clone());
            Ok(json!({}))
        }
    }

    let fixture = load_fixture("approval_startup_report");
    for case in fixture["test_cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let expected = &case["expected"];
        let registry = Arc::new(Registry::new());
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        for entry in fixture["modules"].as_array().unwrap() {
            let module_id = entry["module_id"].as_str().unwrap();
            let descriptor: ModuleDescriptor = serde_json::from_value(json!({
                "module_id": module_id,
                "description": "Conformance approval module",
                "input_schema": {"type": "object"},
                "output_schema": {"type": "object"},
                "annotations": {
                    "requires_approval": entry["declared_approval"],
                    "discoverable": entry["discoverable"]
                }
            }))
            .unwrap();
            registry
                .register_internal(
                    module_id,
                    Box::new(Target {
                        id: module_id.to_string(),
                        requires_approval: entry["live_approval"].as_bool().unwrap(),
                        dispatched: Arc::clone(&dispatched),
                    }),
                    descriptor,
                )
                .unwrap();
        }
        let mut config = GovernedConfig::default();
        config.authorizer = Some(Arc::new(AllowAllAuthorizer));
        config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
        config.policy = Some(Arc::new(
            ExecutionPolicy::from_value(case["policy"].clone()).unwrap(),
        ));
        let executor = Executor::in_memory_governed(registry, config);

        assert_eq!(
            json!(executor.ungated_approval_modules()),
            expected["ungated_modules"],
            "{id}"
        );
        for (module_id, required) in expected["approval_required"].as_object().unwrap() {
            let report = executor
                .validate(module_id, &json!({}), None)
                .await
                .unwrap();
            assert!(report.valid, "{id}: {module_id} preflight is valid");
            assert_eq!(
                json!(report.requires_approval),
                *required,
                "{id}: {module_id}"
            );
        }
        for (module_id, want) in expected["calls"].as_object().unwrap() {
            let outcome = executor.call(module_id, json!({}), None, None).await;
            if want == "ok" {
                assert_eq!(outcome.unwrap(), json!({}), "{id}: {module_id}");
            } else {
                let error = outcome.expect_err("the module requires approval");
                assert_eq!(json!(error.code.wire_str()), *want, "{id}: {module_id}");
            }
        }
        assert_eq!(
            json!(*dispatched.lock().unwrap()),
            expected["dispatched_modules"],
            "{id}"
        );
    }
}

#[test]
fn driver_contract_liveness() {
    // A cached value passes every static case.
    let setup = json!({
        "control_modules": [{"module_id": "system.control.reload_module", "requires_approval": true}],
        "read_modules": true,
        "authorizer_attached": false,
        "approval_handler_attached": false
    });
    let executor = build(&setup);
    let before = executor.governance_state();
    register(executor.registry(), "system.control.extra", false);
    let after = executor.governance_state();

    assert!(before.all_control_modules_require_approval);
    assert!(!after.all_control_modules_require_approval);
    assert!(after.unprotected_control_surface);
}
