//! Drive `approval_request_fields.json` — D-03 caller_id/action contract.

use std::sync::{Arc, Mutex};

use apcore::{
    AllowAllAuthorizer, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
    ApprovalVerification, Context, Executor, GovernedConfig, InMemoryAuditSink, Module,
    ModuleAnnotations, ModuleError, Registry,
};
use async_trait::async_trait;
use serde_json::{json, Value};

fn load_fixture(name: &str) -> Value {
    let path = crate::conformance_env::find_fixtures_root().join(name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read fixture {}: {e}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("failed to parse fixture {}: {e}", path.display()))
}

#[derive(Debug)]
struct RecordingHandler {
    requests: Mutex<Vec<ApprovalRequest>>,
}

impl RecordingHandler {
    fn new() -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<ApprovalRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl ApprovalHandler for RecordingHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        self.requests.lock().unwrap().push(request.clone());
        Ok(ApprovalResult::approved("test"))
    }

    async fn verify_approval(
        &self,
        _credential: &str,
        _binding: &apcore::ApprovalBinding,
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
        _binding: &apcore::ApprovalBinding,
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

#[derive(Debug)]
struct GatedModule;

#[async_trait]
impl Module for GatedModule {
    fn description(&self) -> &str {
        "gated target for the D-03 caller_id/action contract"
    }

    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn tags(&self) -> Vec<String> {
        vec!["reports".to_string()]
    }

    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            requires_approval: true,
            ..ModuleAnnotations::default()
        }
    }

    async fn execute(
        &self,
        _inputs: Value,
        _context: &Context<Value>,
    ) -> Result<Value, ModuleError> {
        Ok(json!({"status": "executed"}))
    }
}

#[derive(Debug)]
struct CallerModule {
    target_id: String,
}

#[async_trait]
impl Module for CallerModule {
    fn description(&self) -> &str {
        "caller for the D-03 nested-call case"
    }

    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }

    async fn execute(&self, inputs: Value, context: &Context<Value>) -> Result<Value, ModuleError> {
        let executor = context.executor().ok_or_else(|| {
            ModuleError::new(
                apcore::ErrorCode::GeneralInternalError,
                "caller context has no executor bound",
            )
        })?;
        executor
            .call(&self.target_id, inputs, Some(context), None)
            .await
    }
}

#[tokio::test]
async fn approval_request_fields_conformance() {
    let fixture = load_fixture("approval_request_fields.json");
    let cases = fixture["test_cases"]
        .as_array()
        .expect("fixture test_cases array");
    let known = ["expected_request_caller_id", "expected_request_action"];

    for case in cases {
        let id = case["id"].as_str().expect("case id");
        for key in case.as_object().expect("case object").keys() {
            if ![
                "id",
                "description",
                "caller_id",
                "target_id",
                "note",
                "expected_request_caller_id",
                "expected_request_action",
            ]
            .contains(&key.as_str())
            {
                panic!("unknown fixture key {key} in case {id}");
            }
        }
        for expectation in known {
            assert!(
                case.get(expectation).is_some(),
                "missing {expectation} in {id}"
            );
        }

        let target_id = case["target_id"].as_str().expect("target_id");
        let caller_id = case["caller_id"].as_str().map(ToOwned::to_owned);
        let expected_caller = case["expected_request_caller_id"]
            .as_str()
            .map(ToOwned::to_owned);
        let expected_action = case["expected_request_action"]
            .as_str()
            .expect("expected_request_action");

        let handler = Arc::new(RecordingHandler::new());
        let registry = Arc::new(Registry::new());
        registry
            .register_module(target_id, Box::new(GatedModule))
            .unwrap();

        let mut gov = GovernedConfig::default();
        gov.authorizer = Some(Arc::new(AllowAllAuthorizer));
        gov.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
        gov.approval_handler = Some(handler.clone());
        let executor = Arc::new(Executor::in_memory_governed(Arc::clone(&registry), gov));
        executor.enable_nested_calls();

        if let Some(caller_id) = caller_id {
            registry
                .register_module(
                    &caller_id,
                    Box::new(CallerModule {
                        target_id: target_id.to_string(),
                    }),
                )
                .unwrap();
            executor
                .call(&caller_id, json!({}), None, None)
                .await
                .expect("nested call should succeed");
        } else {
            executor
                .call(target_id, json!({}), None, None)
                .await
                .expect("top-level call should succeed");
        }

        let captured = handler.requests();
        assert_eq!(
            captured.len(),
            1,
            "[{id}] the gate must reach the handler exactly once"
        );
        let request = &captured[0];
        assert_eq!(
            request.description.as_deref(),
            Some("gated target for the D-03 caller_id/action contract")
        );
        assert_eq!(request.tags, vec!["reports".to_string()]);
        assert!(request.annotations.requires_approval);
        assert_eq!(
            request.caller_id, expected_caller,
            "[{id}] caller_id mismatch"
        );
        assert_eq!(request.action, expected_action, "[{id}] action mismatch");
    }
}
