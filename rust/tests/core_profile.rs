//! Public in-memory assembly exercised independently of optional extensions.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use apcore::{
    APCore, AllowAllAuthorizer, AuthorizationDecision, CallbackAuthorizer, ChunkStream, Context,
    DecisionVerdict, ExecutionPolicy, Executor, GovernedClientOptions, GovernedConfig,
    InMemoryAuditSink, Module, ModuleAnnotations, ModuleError, Registry, StreamEndReason,
    StreamingModule,
};
use async_trait::async_trait;
use futures_util::{stream, StreamExt};
use serde_json::{json, Value};

mod call_budget;
mod capability_discovery;
mod conformance_035_core_contracts;
#[path = "conformance_env.rs"]
mod conformance_env;
mod core_decoupling_035;
mod durable_input_spec;
mod governed_client;
mod post_validation_policy;
mod realtime_context;
mod static_allowlist_authorizer;

#[derive(Default)]
struct Report {
    annotations: ModuleAnnotations,
    executions: Arc<AtomicUsize>,
}

#[async_trait]
impl Module for Report {
    fn description(&self) -> &'static str {
        "Return a synthetic report"
    }

    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object", "required": ["report"]})
    }

    fn annotations(&self) -> ModuleAnnotations {
        self.annotations.clone()
    }

    async fn execute(
        &self,
        inputs: Value,
        _context: &Context<Value>,
    ) -> Result<Value, ModuleError> {
        self.executions.fetch_add(1, Ordering::Relaxed);
        Ok(json!({"report": inputs}))
    }

    fn as_streaming(&self) -> Option<&dyn StreamingModule> {
        Some(self)
    }
}

impl StreamingModule for Report {
    fn stream_typed(&self, _inputs: Value, _context: &Context<Value>) -> ChunkStream {
        Box::pin(stream::iter([
            Ok(json!({"report": 1})),
            Ok(json!({"report": 2})),
        ]))
    }
}

#[tokio::test]
async fn in_memory_assembly_invokes_streams_and_shuts_down() {
    let client = governance_client(&json!({}));
    assert_eq!(client.list_modules(None, None), Vec::<String>::new());
    assert!(client.executor().governed_config().is_some());
    client
        .register("demo.report", Box::new(Report::default()))
        .unwrap();

    let value = client
        .call("demo.report", json!({"value": 1}), None, None)
        .await
        .unwrap();
    assert_eq!(value, json!({"report": {"value": 1}}));

    let (mut chunks, completion) = client.stream_with_completion("demo.report", None, None, None);
    assert_eq!(chunks.next().await.unwrap().unwrap(), json!({"report": 1}));
    assert_eq!(chunks.next().await.unwrap().unwrap(), json!({"report": 2}));
    assert!(chunks.next().await.is_none());
    let completed = completion.await;
    assert_eq!(completed.reason, StreamEndReason::Completed);
    assert_eq!(completed.output.unwrap(), json!({"report": 2}));

    client.shutdown().await.unwrap();
    assert_eq!(client.list_modules(None, None), Vec::<String>::new());
}

#[tokio::test]
async fn core_profile_governance_matches_shared_fixture() {
    let path = conformance_env::find_fixtures_root().join("core_profile_governance.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in fixture["test_cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let input = &case["input"];
        let expected = case.get("governed_expected").unwrap_or(&case["expected"]);
        let client = governance_client(input);
        let executions = Arc::new(AtomicUsize::new(0));
        client
            .register(
                "demo.report",
                Box::new(Report {
                    annotations: ModuleAnnotations {
                        requires_approval: input["approval_source"] == "annotation",
                        destructive: input["approval_source"] == "destructive",
                        ..ModuleAnnotations::default()
                    },
                    executions: Arc::clone(&executions),
                }),
            )
            .unwrap();

        let preflight = client.validate("demo.report", None, None).await.unwrap();
        let result = client.call("demo.report", json!({}), None, None).await;
        let code = result.err().map_or(Value::Null, |error| json!(error.code));
        assert_eq!(
            json!(preflight.requires_approval),
            expected["requires_approval"],
            "{id}"
        );
        assert_eq!(code, expected["error_code"], "{id}");
        assert_eq!(
            json!(executions.load(Ordering::Relaxed)),
            expected["executions"],
            "{id}"
        );
    }
}

fn governance_client(input: &Value) -> APCore {
    let policy = if input["approval_source"] == "policy_rule" {
        Some(json!({"rules": [{"pattern": "demo.report", "requires_approval": true}]}))
    } else {
        input.get("execution_policy").cloned()
    }
    .map(|policy| ExecutionPolicy::from_value(policy).unwrap());
    let mut governed_config = GovernedConfig::default();
    governed_config.authorizer = if input["approval_source"] == "acl" {
        Some(Arc::new(CallbackAuthorizer::new(|_| async {
            Ok(AuthorizationDecision::new(DecisionVerdict::RequireApproval))
        })))
    } else {
        Some(Arc::new(AllowAllAuthorizer))
    };
    governed_config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    governed_config.policy = policy.map(Arc::new);
    if input["client"] == "injected_executor" {
        return APCore::with_executor(Executor::in_memory_governed(
            Registry::new(),
            governed_config,
        ));
    }
    APCore::in_memory_governed(GovernedClientOptions {
        governed_config,
        ..GovernedClientOptions::default()
    })
}

#[test]
fn a_bare_executor_keeps_the_governed_gates_wired() {
    let executor = Executor::new_default(Registry::new());
    let state = executor.governance_state();
    assert!(state.policy_strict);
    assert!(state.builtin_approval_gate_wired);
    assert!(!state.approval_handler_configured);
}
