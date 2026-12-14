//! Apply provider binding conformance inputs to the governed executor.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::registry::{ModuleDescriptor, Registry, DEFAULT_MODULE_VERSION};
use apcore::{
    AllowAllAuthorizer, DenyAllAuthorizer, Executor, GovernanceState, GovernedConfig,
    InMemoryApprovalHandler, InMemoryAuditSink,
};
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::conformance_env::find_fixtures_root;

const MODULE_ID: &str = "demo.target";

fn fixture() -> Value {
    let path = find_fixtures_root().join("gate_provider_binding.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    serde_json::from_str(&raw).expect("gate_provider_binding.json parses")
}

#[derive(Debug)]
struct Target {
    requires_approval: bool,
    dispatches: Arc<AtomicUsize>,
}

#[async_trait]
impl Module for Target {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "trivial conformance target"
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            requires_approval: self.requires_approval,
            ..ModuleAnnotations::default()
        }
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        self.dispatches.fetch_add(1, Ordering::Relaxed);
        Ok(json!({"ok": true}))
    }
}

fn registry(requires_approval: bool, dispatches: Arc<AtomicUsize>) -> Arc<Registry> {
    let reg = Arc::new(Registry::new());
    let descriptor = ModuleDescriptor {
        module_id: MODULE_ID.to_string(),
        name: None,
        description: "trivial conformance target".to_string(),
        documentation: None,
        input_schema: json!({"type": "object"}),
        output_schema: json!({"type": "object"}),
        version: DEFAULT_MODULE_VERSION.to_string(),
        tags: vec![],
        annotations: Some(ModuleAnnotations {
            requires_approval,
            ..ModuleAnnotations::default()
        }),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    reg.register(
        MODULE_ID,
        Box::new(Target {
            requires_approval,
            dispatches,
        }),
        descriptor,
    )
    .expect("register demo.target");
    reg
}

fn build(setup: &Value, dispatches: Arc<AtomicUsize>) -> Executor {
    let reg = registry(
        setup["requires_approval"]
            .as_bool()
            .expect("requires_approval"),
        dispatches,
    );
    let mut config = GovernedConfig::default();
    config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    config.authorizer = match setup["authorizer"].as_str() {
        Some("deny_all") => Some(Arc::new(DenyAllAuthorizer::default())),
        Some("allow_all") => Some(Arc::new(AllowAllAuthorizer)),
        None => None,
        Some(other) => panic!("unknown authorizer {other}"),
    };
    config.approval_handler = match setup["approval_decision"].as_str() {
        None => None,
        Some(decision @ ("approved" | "rejected")) => {
            Some(Arc::new(InMemoryApprovalHandler::new(decision)))
        }
        Some(other) => panic!("unknown handler {other}"),
    };
    Executor::in_memory_governed(reg, config)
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
        other => panic!("fixture asserts unknown governance field `{other}`"),
    }
}

async fn run_case(tc: &Value) {
    let id = tc["id"].as_str().expect("every case needs an id");
    let setup = &tc["setup"];
    let expected = &tc["expected"];
    let dispatches = Arc::new(AtomicUsize::new(0));
    let executor = build(setup, Arc::clone(&dispatches));

    // `@external`: no Context supplied, so no caller_id.
    let outcome = executor.call(MODULE_ID, json!({}), None, None).await;
    let want_call = expected["call"]
        .as_str()
        .expect("expected.call is a string");
    match (&outcome, want_call) {
        (Ok(out), "ok") => assert_eq!(out, &json!({"ok": true}), "[{id}] call output"),
        (Ok(out), code) => panic!("[{id}] call RAN (returned {out}) — fixture expects {code}"),
        (Err(e), "ok") => panic!(
            "[{id}] call failed with {}: {}",
            e.code.wire_str(),
            e.message
        ),
        (Err(e), code) => assert_eq!(
            e.code.wire_str(),
            code,
            "[{id}] call error_code (message: {})",
            e.message
        ),
    }

    assert_eq!(
        json!(dispatches.load(Ordering::Relaxed)),
        expected["dispatches"],
        "[{id}] dispatch count"
    );

    let state = executor.governance_state();
    for (name, want) in expected["governance"]
        .as_object()
        .expect("expected.governance is an object")
    {
        let want = want.as_bool().expect("governance values are booleans");
        assert_eq!(
            field(&state, name),
            want,
            "[{id}] governance_state().{name}"
        );
    }
}

#[tokio::test]
async fn conformance_gate_provider_binding() {
    let fx = fixture();
    let cases = fx["test_cases"].as_array().expect("test_cases is an array");
    assert!(!cases.is_empty(), "fixture must carry at least one case");

    for tc in cases {
        run_case(tc).await;
    }
}
