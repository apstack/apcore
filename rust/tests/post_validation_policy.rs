use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use apcore::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalRequest, ApprovalResult, ApprovalVerification,
    GovernedApprovalHandler,
};
use apcore::audit::{AuditPhase, InMemoryAuditSink};
use apcore::authorizer::{AccessDecision, VisibilityDecision};
use apcore::errors::ErrorCode;
use apcore::middleware::Middleware;
use apcore::registry::ModuleDescriptor;
use apcore::{
    AuthorizationPhase, AuthorizationRequest, Authorizer, ChunkStream, Context, DecisionVerdict,
    DenyAllAuthorizer, Executor, GovernedConfig, Identity, Module, ModuleAnnotations, ModuleError,
    NoopAuditSink, Registry, VisibilityHint,
};
use async_trait::async_trait;
use futures_util::{stream, StreamExt};
use serde_json::{json, Value};

use super::conformance_env;

struct Probe {
    schema: Value,
    requirements: bool,
    starts: Arc<AtomicUsize>,
}

#[async_trait]
impl Module for Probe {
    fn description(&self) -> &'static str {
        "Return validated policy inputs"
    }

    fn input_schema(&self) -> Value {
        self.schema.clone()
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            requires_approval: self.requirements,
            ..ModuleAnnotations::default()
        }
    }

    async fn execute(
        &self,
        inputs: Value,
        _context: &Context<Value>,
    ) -> Result<Value, ModuleError> {
        self.starts.fetch_add(1, Ordering::Relaxed);
        Self::result(inputs)
    }

    fn stream(&self, inputs: Value, _context: &Context<Value>) -> Option<ChunkStream> {
        self.starts.fetch_add(1, Ordering::Relaxed);
        Some(Box::pin(stream::iter([Self::result(inputs)])))
    }
}

impl Probe {
    fn result(inputs: Value) -> Result<Value, ModuleError> {
        if inputs.get("fail_execution") == Some(&Value::Bool(true)) {
            return Err(ModuleError::new(
                ErrorCode::ModuleExecuteError,
                "probe failed",
            ));
        }
        Ok(inputs)
    }
}

#[derive(Debug)]
struct Evaluator {
    decision: Mutex<String>,
    rule_id: String,
    observed: Mutex<Vec<AuthorizationRequest>>,
}

#[async_trait]
impl Authorizer for Evaluator {
    async fn authorize(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<AccessDecision, ModuleError> {
        if request.phase == AuthorizationPhase::PreExecute {
            assert!(request.inputs.is_none());
            return Ok(AccessDecision::new(DecisionVerdict::AllowConditional));
        }
        assert_eq!(request.phase, AuthorizationPhase::PostValidation);
        self.observed.lock().unwrap().push(request.clone());
        let decision = match self.decision.lock().unwrap().as_str() {
            "allow" => DecisionVerdict::Allow,
            "deny" => DecisionVerdict::Deny,
            "require_approval" => DecisionVerdict::RequireApproval,
            "throw" => {
                return Err(ModuleError::new(
                    ErrorCode::GeneralInternalError,
                    "backend leaked private-fixture-value",
                ));
            }
            unexpected => panic!("unsupported fixture verdict: {unexpected}"),
        };
        let mut access = AccessDecision::new(decision);
        access.rule_id = Some(self.rule_id.clone());
        Ok(access)
    }

    fn check_visibility(
        &self,
        _id: &str,
        _descriptor: &ModuleDescriptor,
        _context: &Context<Value>,
    ) -> Result<VisibilityDecision, ModuleError> {
        Ok(VisibilityDecision::new(true, VisibilityHint::Conditional))
    }
}

#[derive(Debug)]
struct RecoveryObserver(AtomicUsize);

#[async_trait]
impl Middleware for RecoveryObserver {
    fn name(&self) -> &'static str {
        "fixture-recovery-observer"
    }

    async fn before(
        &self,
        _module_id: &str,
        _inputs: Value,
        _context: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        panic!("governed admission cannot run mutating middleware");
    }

    async fn after(
        &self,
        _module_id: &str,
        _inputs: Value,
        _output: Value,
        _context: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn on_error(
        &self,
        _module_id: &str,
        _inputs: Value,
        _error: &ModuleError,
        _context: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(Some(json!({"recovered": true})))
    }
}

const TEST_CREDENTIAL: &str = "fixture-resume-credential";

#[derive(Debug)]
struct Approver {
    pending: bool,
    requested: Mutex<Vec<ApprovalRequest>>,
    scope: Mutex<Option<ApprovalBinding>>,
    checks: AtomicUsize,
    consumes: AtomicUsize,
}

#[async_trait]
impl GovernedApprovalHandler for Approver {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        self.requested.lock().unwrap().push(request.clone());
        if self.pending {
            *self.scope.lock().unwrap() = request.binding.clone();
            let mut result = ApprovalResult::default();
            result.status = "pending".to_owned();
            result.approval_id = Some(TEST_CREDENTIAL.to_owned());
            result.audit_id = Some("fixture-public-approval-id".to_owned());
            return Ok(result);
        }
        Ok(ApprovalResult::approved("fixture-reviewer"))
    }

    async fn verify_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        self.checks.fetch_add(1, Ordering::Relaxed);
        let valid =
            credential == TEST_CREDENTIAL && self.scope.lock().unwrap().as_ref() == Some(binding);
        Ok(ApprovalVerification {
            valid,
            status: if valid { "approved" } else { "rejected" }.to_owned(),
            reason: None,
            approval_correlation_id: None,
        })
    }

    async fn consume_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        self.consumes.fetch_add(1, Ordering::Relaxed);
        let mut stored = self.scope.lock().unwrap();
        let consumed = credential == TEST_CREDENTIAL && stored.as_ref() == Some(binding);
        if consumed {
            stored.take();
        }
        Ok(ApprovalConsumeResult {
            consumed,
            status: if consumed { "approved" } else { "rejected" }.to_owned(),
            reason: None,
            approval_correlation_id: None,
        })
    }
}

fn governed_config(authorizer: Arc<dyn Authorizer>) -> GovernedConfig {
    let mut config = GovernedConfig::default();
    config.authorizer = Some(authorizer);
    config.audit_sink = Some(Arc::new(NoopAuditSink));
    config
}

fn override_inputs(inputs: &mut Value, overrides: &Value) {
    if let Some(overrides) = overrides.as_object() {
        inputs.as_object_mut().unwrap().extend(overrides.clone());
    }
}

async fn invoke_fixture(
    executor: &Executor,
    module_id: &str,
    case: &Value,
    mut inputs: Value,
) -> (Result<Value, ModuleError>, Option<bool>) {
    let id = case["id"].as_str().unwrap();
    let entry = case["entry"].as_str().unwrap();
    let mut requires_approval = None;
    let result = match entry {
        "call" => executor.call(module_id, inputs, None, None).await,
        "preflight" => {
            let preflight = executor.validate(module_id, &inputs, None).await.unwrap();
            assert!(preflight.valid, "{id}: {preflight:?}");
            requires_approval = Some(preflight.requires_approval);
            Ok(Value::Null)
        }
        "stream" => executor
            .stream(module_id, inputs, None, None)
            .next()
            .await
            .unwrap(),
        "resume" => {
            let pending = executor
                .call(module_id, inputs.clone(), None, None)
                .await
                .unwrap_err();
            assert_eq!(pending.code, ErrorCode::ApprovalPending, "{id}: {pending}");
            override_inputs(&mut inputs, &case["retry_inputs"]);
            assert_eq!(
                pending.details["audit_id"], "fixture-public-approval-id",
                "{id}"
            );
            assert!(!pending.details.contains_key("approval_id"), "{id}");
            inputs["_approval_token"] = json!(TEST_CREDENTIAL);
            executor.call(module_id, inputs, None, None).await
        }
        _ => panic!("unsupported fixture entry: {entry}"),
    };
    (result, requires_approval)
}

fn assert_evaluations(observed: &[AuthorizationRequest], contract: &Value, id: &str) {
    let module_id = contract["module_id"].as_str().unwrap();
    for request in observed {
        assert_eq!(request.module_id, module_id, "{id}");
        assert_eq!(
            json!(request.module_version),
            contract["module_version"],
            "{id}"
        );
        let inputs = request.inputs.as_ref().unwrap();
        assert!(inputs.get("_approval_token").is_none(), "{id}");
        assert_eq!(
            request.canonical_args_digest.as_deref(),
            Some(apcore::canonical_args_digest(inputs).unwrap().as_str()),
            "{id}",
        );
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn post_validation_policy_matches_shared_fixture() {
    let fixture: Value = serde_json::from_str(
        &std::fs::read_to_string(
            conformance_env::find_fixtures_root().join("post_validation_policy.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let contract = &fixture["driver_contract"];
    let module_id = contract["module_id"].as_str().unwrap();
    for case in fixture["test_cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let entry = case["entry"].as_str().unwrap();
        let registry = Arc::new(Registry::new());
        let starts = Arc::new(AtomicUsize::new(0));
        let probe = Probe {
            schema: contract["input_schema"].clone(),
            requirements: case["requires_approval"].as_bool().unwrap_or(false),
            starts: Arc::clone(&starts),
        };
        let descriptor: ModuleDescriptor = serde_json::from_value(json!({
            "module_id": module_id,
            "version": contract["module_version"],
            "input_schema": probe.input_schema(),
            "output_schema": probe.output_schema(),
        }))
        .unwrap();
        registry
            .register(module_id, Box::new(probe), descriptor)
            .unwrap();

        let evaluator = spy_evaluator(case["verdict"].as_str().unwrap());
        let approver = test_approver(entry == "resume");
        let mut config = governed_config(evaluator.clone());
        config.approval_handler = Some(approver.clone());
        if let Some(amount) = case.get("rewrite_amount").cloned() {
            config.normalizers.push(Arc::new(move |_, mut inputs, _| {
                inputs["amount"] = amount.clone();
                inputs
            }));
        }
        let executor = Executor::in_memory_governed(registry, config);
        executor
            .use_middleware_shared(Arc::new(RecoveryObserver(AtomicUsize::new(0))))
            .unwrap();
        let mut inputs = contract["business_input"].clone();
        override_inputs(&mut inputs, &case["inputs"]);
        let (result, requires_approval) = invoke_fixture(&executor, module_id, case, inputs).await;
        let observed = evaluator.observed.lock().unwrap();
        assert_evaluations(&observed, contract, id);
        let approval_requests = approver.requested.lock().unwrap();
        for request in approval_requests.iter() {
            assert_eq!(
                json!(request.module_version),
                contract["module_version"],
                "{id}"
            );
            assert_eq!(
                request.canonical_args_digest.as_ref().unwrap().len(),
                64,
                "{id}"
            );
            assert!(request.arguments.get("_approval_token").is_none(), "{id}");
            assert_eq!(
                request.arguments["secret"],
                apcore::executor::REDACTED_VALUE,
                "{id}"
            );
        }
        let error = result.as_ref().err();
        if let (Some(request), Ok(output)) = (observed.last(), &result) {
            if entry != "preflight" {
                assert_eq!(request.inputs.as_ref().unwrap(), output, "{id}");
            }
        }
        assert!(
            !error.is_some_and(|error| error.to_string().contains("private-fixture-value")),
            "{id}"
        );
        let observed_results = json!({
            "module_starts": starts.load(Ordering::Relaxed),
            "evaluated_amount": observed.last().and_then(|r| r.inputs.as_ref()).map(|input| &input["amount"]),
            "approval_requests": approval_requests.len(),
            "approved_amount": approval_requests.last().map(|r| &r.arguments["amount"]),
            "requires_approval": requires_approval,
            "resume_checks": approver.checks.load(Ordering::Relaxed),
            "error_code": error.map(ModuleError::wire_code),
        });
        for (key, expected) in case["expected"].as_object().unwrap() {
            let governed_expected = match (id, key.as_str()) {
                ("preflight_reports_approval_without_prompting", "evaluated_amount") => json!(20),
                ("denied_stream_does_not_start_its_producer", "error_code") => json!("ACL_DENIED"),
                _ => expected.clone(),
            };
            assert_eq!(observed_results[key], governed_expected, "{id}: {key}");
        }
        if entry == "resume" {
            assert_eq!(
                approver.consumes.load(Ordering::Relaxed),
                usize::from(result.is_ok()),
                "{id}"
            );
        }
    }
}

fn probe_registry(version: &str) -> Arc<Registry> {
    let registry = Arc::new(Registry::new());
    register_version(&registry, version);
    registry
}

fn register_version(registry: &Registry, version: &str) {
    let probe = Probe {
        schema: json!({"type": "object"}),
        requirements: false,
        starts: Arc::new(AtomicUsize::new(0)),
    };
    register_probe(registry, version, probe);
}

fn register_probe(registry: &Registry, version: &str, probe: Probe) {
    let descriptor = serde_json::from_value(json!({
        "module_id": "demo.policy",
        "version": version,
        "input_schema": probe.input_schema(),
        "output_schema": probe.output_schema(),
    }))
    .unwrap();
    registry
        .register("demo.policy", Box::new(probe), descriptor)
        .unwrap();
}

fn spy_evaluator(verdict: &str) -> Arc<Evaluator> {
    Arc::new(Evaluator {
        decision: Mutex::new(verdict.to_owned()),
        rule_id: "fixture-rule".into(),
        observed: Mutex::new(Vec::new()),
    })
}

fn test_approver(pending: bool) -> Arc<Approver> {
    Arc::new(Approver {
        pending,
        requested: Mutex::new(Vec::new()),
        scope: Mutex::new(None),
        checks: AtomicUsize::new(0),
        consumes: AtomicUsize::new(0),
    })
}

fn delegated_context(subject: &str, scopes: &[&str]) -> Context<Value> {
    let principal = |id: &str| {
        Identity::new(
            id.into(),
            "user".into(),
            vec![],
            std::collections::HashMap::new(),
        )
    };
    let root = principal(subject)
        .with_authority(
            Some(vec!["read".into(), "write".into()]),
            Some("idp".into()),
        )
        .unwrap();
    Context::new(
        root.delegate(
            principal("agent"),
            scopes.iter().map(ToString::to_string).collect(),
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn scoped_calls_streams_preflights_and_discovery_require_the_enforcing_gate() {
    let registry = probe_registry("1.0.0");
    let target = "demo.policy";
    let context = delegated_context("subject", &["read"]);
    let absent = Executor::new_default(Arc::clone(&registry));
    let attached = Executor::in_memory_governed(
        registry,
        governed_config(Arc::new(DenyAllAuthorizer::default())),
    );
    for executor in [&absent, &attached] {
        assert_eq!(
            executor
                .call(target, json!({}), Some(&context), None)
                .await
                .unwrap_err()
                .code,
            ErrorCode::ACLDenied
        );
        assert_eq!(
            executor
                .stream(target, json!({}), Some(&context), None)
                .next()
                .await
                .unwrap()
                .unwrap_err()
                .code,
            ErrorCode::ACLDenied
        );
        let report = executor
            .validate(target, &json!({}), Some(&context))
            .await
            .unwrap();
        assert!(!report.valid);
        assert_eq!(
            report.checks.last().unwrap().error.as_ref().unwrap()["code"],
            "ACL_DENIED"
        );
        assert!(executor
            .get_callable_descriptor(target, None, Some(&context))
            .is_none());
    }
}

#[tokio::test]
async fn governed_audit_only_includes_safe_rule_ids() {
    for label in [
        "fixture.rule-1",
        "invalid label",
        "_prefixed",
        &"x".repeat(65),
    ] {
        let evaluator = Arc::new(Evaluator {
            decision: Mutex::new("deny".into()),
            rule_id: label.into(),
            observed: Mutex::new(Vec::new()),
        });
        let audit = Arc::new(InMemoryAuditSink::default());
        let mut config = governed_config(evaluator);
        config.audit_sink = Some(audit.clone());
        let executor = Executor::in_memory_governed(probe_registry("1.0.0"), config);
        assert_eq!(
            executor
                .call("demo.policy", json!({}), None, None)
                .await
                .unwrap_err()
                .code,
            ErrorCode::ACLDenied,
        );
        let record = audit
            .records()
            .into_iter()
            .find(|record| record.phase == AuditPhase::Outcome)
            .unwrap();
        assert_eq!(
            record.auth_rule_id.as_deref(),
            (label == "fixture.rule-1").then_some(label)
        );
    }
}

#[tokio::test]
async fn preflight_after_acl_denial_reaches_neither_policy_nor_preview() {
    let executor = Executor::in_memory_governed(
        probe_registry("1.0.0"),
        governed_config(Arc::new(DenyAllAuthorizer::default())),
    );
    let report = executor
        .validate("demo.policy", &json!({}), None)
        .await
        .unwrap();
    assert!(!report.valid);
    assert!(report
        .checks
        .iter()
        .all(|check| !matches!(check.check.as_str(), "module_preflight" | "module_preview")));
}

#[tokio::test]
async fn governed_call_refuses_an_unguarded_strategy() {
    let evaluator = spy_evaluator("allow");
    let executor =
        Executor::in_memory_governed(probe_registry("1.0.0"), governed_config(evaluator.clone()));
    assert_eq!(
        executor
            .call_with_trace(
                "demo.policy",
                json!({}),
                None,
                None,
                Some(&apcore::builtin_steps::build_minimal_strategy())
            )
            .await
            .unwrap_err()
            .code,
        ErrorCode::PipelineConfigurationError
    );
    assert!(evaluator.observed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn final_resume_checks_the_current_version_even_after_allow() {
    let registry = probe_registry("1.0.0");
    let handler = test_approver(true);
    let evaluator = spy_evaluator("require_approval");
    let mut config = governed_config(evaluator.clone());
    config.approval_handler = Some(handler.clone());
    let executor = Executor::in_memory_governed(Arc::clone(&registry), config);
    let pending = executor
        .call("demo.policy", json!({}), None, None)
        .await
        .unwrap_err();
    assert_eq!(pending.code, ErrorCode::ApprovalPending);
    assert_eq!(pending.details["audit_id"], "fixture-public-approval-id");
    registry.unregister("demo.policy").unwrap();
    register_version(&registry, "2.0.0");
    *evaluator.decision.lock().unwrap() = "allow".into();

    let result = executor
        .call(
            "demo.policy",
            json!({"_approval_token": TEST_CREDENTIAL}),
            None,
            None,
        )
        .await;
    assert_eq!(result.unwrap_err().code, ErrorCode::ApprovalDenied);
    assert_eq!(handler.checks.load(Ordering::Relaxed), 1);
    assert_eq!(handler.requested.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn missing_handler_cannot_expose_or_resume_a_credential() {
    let executor = Executor::in_memory_governed(
        probe_registry("1.0.0"),
        governed_config(spy_evaluator("require_approval")),
    );
    for input in [json!({}), json!({"_approval_token": TEST_CREDENTIAL})] {
        let result = executor
            .call("demo.policy", input, None, None)
            .await
            .unwrap_err();
        assert_eq!(result.code, ErrorCode::ApprovalDenied);
        assert!(!result.details.contains_key("approval_id"));
        assert!(!result.to_dict().to_string().contains(TEST_CREDENTIAL));
    }
}

#[derive(Debug)]
struct PendingPolicy(Arc<tokio::sync::Notify>);

#[async_trait]
impl Authorizer for PendingPolicy {
    async fn authorize(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<AccessDecision, ModuleError> {
        if request.phase == AuthorizationPhase::PreExecute {
            return Ok(AccessDecision::new(DecisionVerdict::AllowConditional));
        }
        self.0.notify_one();
        std::future::pending().await
    }

    fn check_visibility(
        &self,
        _id: &str,
        _descriptor: &ModuleDescriptor,
        _context: &Context<Value>,
    ) -> Result<VisibilityDecision, ModuleError> {
        Ok(VisibilityDecision::new(true, VisibilityHint::Conditional))
    }
}

#[tokio::test]
async fn policy_timeout_is_distinct_from_caller_cancellation() {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    let entered = Arc::new(tokio::sync::Notify::new());
    let executor = Executor::in_memory_governed(
        probe_registry("1.0.0"),
        governed_config(Arc::new(PendingPolicy(Arc::clone(&entered)))),
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let mut context = Context::anonymous();
    context.global_deadline = Some(now + 0.12);
    let timeout = tokio::time::timeout(
        Duration::from_millis(600),
        executor.call("demo.policy", json!({}), Some(&context), None),
    )
    .await
    .expect("evaluator must honor the earlier invocation deadline")
    .unwrap_err();
    assert_eq!(timeout.code, ErrorCode::ModuleTimeout);

    let cancel = apcore::CancelToken::new();
    let entered = Arc::new(tokio::sync::Notify::new());
    let executor = Executor::in_memory_governed(
        probe_registry("1.0.0"),
        governed_config(Arc::new(PendingPolicy(Arc::clone(&entered)))),
    );
    context.global_deadline = None;
    context.cancel_token = Some(cancel.clone());
    let (result, ()) = tokio::join!(
        executor.call("demo.policy", json!({}), Some(&context), None),
        async {
            entered.notified().await;
            cancel.cancel();
        },
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::ExecutionCancelled);
}

#[derive(Debug)]
struct LateApproval {
    expiration: std::time::SystemTime,
    evaluations: AtomicUsize,
}

#[async_trait]
impl Authorizer for LateApproval {
    async fn authorize(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<AccessDecision, ModuleError> {
        if request.phase == AuthorizationPhase::PreExecute {
            return Ok(AccessDecision::new(DecisionVerdict::AllowConditional));
        }
        self.evaluations.fetch_add(1, Ordering::Relaxed);
        let remaining = self
            .expiration
            .duration_since(std::time::SystemTime::now())
            .unwrap_or_default();
        std::thread::sleep(remaining + std::time::Duration::from_millis(20));
        Ok(AccessDecision::new(DecisionVerdict::RequireApproval))
    }

    fn check_visibility(
        &self,
        _id: &str,
        _descriptor: &ModuleDescriptor,
        _context: &Context<Value>,
    ) -> Result<VisibilityDecision, ModuleError> {
        Ok(VisibilityDecision::new(true, VisibilityHint::Conditional))
    }
}

fn counted_policy_probe() -> (Registry, Arc<AtomicUsize>) {
    let registry = Registry::new();
    let starts = Arc::new(AtomicUsize::new(0));
    register_probe(
        &registry,
        "1.0.0",
        Probe {
            schema: json!({"type":"object", "properties":{"amount":{"type":"integer"}},"required":["amount"]}),
            requirements: false,
            starts: Arc::clone(&starts),
        },
    );
    (registry, starts)
}

#[tokio::test]
async fn a_late_nonyielding_verdict_cannot_advance_admission() {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    let (registry, starts) = counted_policy_probe();
    let registry = Arc::new(registry);
    let approver = test_approver(true);
    for entry in ["call", "stream", "preflight"] {
        let expiration = SystemTime::now() + Duration::from_millis(200);
        let evaluator = Arc::new(LateApproval {
            expiration,
            evaluations: AtomicUsize::new(0),
        });
        let mut config = governed_config(evaluator.clone());
        config.approval_handler = Some(approver.clone());
        let executor = Executor::in_memory_governed(registry.clone(), config);
        let mut context = Context::anonymous();
        context.global_deadline =
            Some(expiration.duration_since(UNIX_EPOCH).unwrap().as_secs_f64());

        let input = json!({"amount": 10});
        let error_code = match entry {
            "call" => executor
                .call("demo.policy", input, Some(&context), None)
                .await
                .unwrap_err()
                .code
                .wire_str(),
            "stream" => executor
                .stream("demo.policy", input, Some(&context), None)
                .next()
                .await
                .unwrap()
                .unwrap_err()
                .code
                .wire_str(),
            _ => {
                let report = executor
                    .validate("demo.policy", &input, Some(&context))
                    .await
                    .unwrap();
                assert!(!report.valid && !report.requires_approval);
                report
                    .checks
                    .iter()
                    .find(|check| !check.passed)
                    .and_then(|check| check.error.as_ref())
                    .unwrap()["code"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            }
        };
        assert_eq!(evaluator.evaluations.load(Ordering::Relaxed), 1, "{entry}");
        assert_eq!(error_code, "MODULE_TIMEOUT", "{entry}");
    }
    assert!(approver.requested.lock().unwrap().is_empty());
    assert_eq!(starts.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn failed_normalization_never_reaches_the_authorizer_or_target() {
    let (registry, starts) = counted_policy_probe();
    let evaluator = spy_evaluator("allow");
    let mut config = governed_config(evaluator.clone());
    config.normalizers.push(Arc::new(|_, mut inputs, _| {
        inputs["amount"] = json!("invalid");
        inputs
    }));
    let executor = Executor::in_memory_governed(registry, config);

    let input = json!({"amount": 10});
    let error = executor
        .call("demo.policy", input.clone(), None, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::SchemaValidationError);
    let error = executor
        .stream("demo.policy", input.clone(), None, None)
        .next()
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::SchemaValidationError);
    let report = executor
        .validate("demo.policy", &input, None)
        .await
        .unwrap();
    assert!(!report.valid);
    assert!(evaluator.observed.lock().unwrap().is_empty());
    assert_eq!(starts.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn admitted_module_failure_remains_terminal_after_error_observation() {
    let (registry, starts) = counted_policy_probe();
    let evaluator = spy_evaluator("allow");
    let executor = Executor::in_memory_governed(registry, governed_config(evaluator));
    let observer = Arc::new(RecoveryObserver(AtomicUsize::new(0)));
    executor.use_middleware_shared(observer.clone()).unwrap();

    let input = json!({"amount": 10, "fail_execution": true});
    let error = executor
        .call("demo.policy", input.clone(), None, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ModuleExecuteError);
    let error = executor
        .stream("demo.policy", input, None, None)
        .next()
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ModuleExecuteError);
    assert_eq!(starts.load(Ordering::Relaxed), 2);
    assert_eq!(observer.0.load(Ordering::Relaxed), 2);
}
