//! Conformance drivers for the six 0.35 Core Contracts Phase 1 fixtures.
#![allow(
    clippy::cast_possible_truncation,
    clippy::field_reassign_with_default,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::unnecessary_literal_bound
)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use apcore::authorizer::{
    safe_check_visibility, AccessDecision, AllowAllAuthorizer, AuthorizationPhase,
    AuthorizationRequest, CallbackAuthorizer, DecisionVerdict, VisibilityDecision, VisibilityHint,
};
use apcore::perception::{
    AlertEvent, AlertThreshold, ErrorHistory, ErrorHistoryObserver, ThresholdAlertObserver,
    UsageCollector, UsageObserver,
};
use apcore::registry::ModuleDescriptor;
use apcore::{
    canonical_args_digest, deadline_race_error_code, ApprovalBinding, ApprovalConsumeResult,
    ApprovalHandler, ApprovalRequest, ApprovalResult, ApprovalVerification, AuditAck,
    AuditFailurePolicy, AuditPhase, AuditRecord, AuditSink, CancelReason, CancelToken, Context,
    ErrorCode, ExecutionPolicy, Executor, ExecutorSettings, FakeClock, GovernedConfig,
    InMemoryApprovalHandler, InMemoryAuditSink, Module, ModuleAnnotations, ModuleError,
    OutcomeObserver, Registry,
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

// ---------------------------------------------------------------------------
// 1. two_phase_authorization.json
// ---------------------------------------------------------------------------

struct AuthzMod {
    validation_ran: Arc<AtomicBool>,
    input_schema: Value,
    starts: Arc<AtomicUsize>,
    preview_ran: Arc<AtomicBool>,
}

#[async_trait]
impl Module for AuthzMod {
    fn description(&self) -> &'static str {
        "Two-phase authz module"
    }
    fn input_schema(&self) -> Value {
        self.validation_ran.store(true, Ordering::SeqCst);
        self.input_schema.clone()
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"ok": true}))
    }
    fn preview(
        &self,
        _inputs: &Value,
        _ctx: Option<&Context<Value>>,
    ) -> Option<apcore::PreviewResult> {
        self.preview_ran.store(true, Ordering::SeqCst);
        Some(apcore::PreviewResult::default())
    }
}

fn deadline_probe(
    clock: Arc<FakeClock>,
    authorizer: CallbackAuthorizer,
) -> (Executor, Arc<InMemoryAuditSink>) {
    let registry = Registry::new();
    let module = AuthzMod {
        validation_ran: Arc::default(),
        input_schema: json!({"type": "object"}),
        starts: Arc::default(),
        preview_ran: Arc::default(),
    };
    registry
        .register_versioned("demo.deadline", Box::new(module), None, None)
        .unwrap();
    let mut config = GovernedConfig::default();
    config.clock = Some(clock);
    config.authorizer = Some(Arc::new(authorizer));
    let sink = Arc::new(InMemoryAuditSink::default());
    config.audit_sink = Some(sink.clone());
    let executor = Executor::in_memory_governed_with_settings(
        registry,
        config,
        ExecutorSettings {
            global_timeout: 100,
            ..Default::default()
        },
    );
    (executor, sink)
}

#[tokio::test]
async fn call_rejects_over_length_module_id_at_entry() {
    let mut config = GovernedConfig::default();
    config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let executor = Executor::in_memory_governed(Registry::new(), config);
    let prefix = "demo.";
    let at_bound = format!(
        "{prefix}{}",
        "a".repeat(apcore::registry::registry::MAX_MODULE_ID_LENGTH - prefix.len())
    );
    let too_long = format!("{at_bound}a");
    let invalid = executor
        .call(&too_long, json!({}), None, None)
        .await
        .unwrap_err();
    assert_eq!(invalid.code, ErrorCode::InvalidModuleId);
    let missing = executor
        .call(&at_bound, json!({}), None, None)
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::ModuleNotFound);
}

#[tokio::test]
async fn test_dispatched_timeout_obeys_module_idempotence() {
    struct PendingModule {
        started: Arc<tokio::sync::Notify>,
        idempotent: bool,
    }

    #[async_trait]
    impl Module for PendingModule {
        fn description(&self) -> &'static str {
            "Wait for the execution timeout"
        }

        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations {
                idempotent: self.idempotent,
                ..Default::default()
            }
        }

        async fn execute(
            &self,
            _inputs: Value,
            _context: &Context<Value>,
        ) -> Result<Value, ModuleError> {
            self.started.notify_one();
            std::future::pending().await
        }
    }

    for idempotent in [false, true] {
        let started = Arc::new(tokio::sync::Notify::new());
        let clock = Arc::new(FakeClock::new(0, None));
        let registry = Registry::new();
        registry
            .register_versioned(
                "test.timeout",
                Box::new(PendingModule {
                    started: started.clone(),
                    idempotent,
                }),
                None,
                None,
            )
            .unwrap();
        let mut config = GovernedConfig::default();
        config.authorizer = Some(Arc::new(AllowAllAuthorizer));
        config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
        config.clock = Some(clock.clone());
        let executor = Executor::in_memory_governed_with_settings(
            registry,
            config,
            ExecutorSettings {
                global_timeout: 100,
                ..Default::default()
            },
        );
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            tokio::join!(
                executor.call("test.timeout", json!({}), None, None),
                async {
                    started.notified().await;
                    clock.advance(100);
                }
            )
        })
        .await
        .unwrap();
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::ModuleTimeout);
        // 0.35 W1/W2 contract: dispatched timeout (execution_state=unknown) is NEVER auto-retryable,
        // even when annotations.idempotent == true.
        assert_eq!(error.retryable, Some(false));
    }
}

#[tokio::test]
async fn test_governed_timeout_is_independent_of_wall_clock() {
    let clock = Arc::new(FakeClock::new(500, Some(1_000_000)));
    let authorizer = CallbackAuthorizer::new({
        let clock = Arc::clone(&clock);
        move |request| {
            if request.phase == AuthorizationPhase::PreExecute {
                clock.set_wall_utc_ms(Some(2_000_000));
            }
            async { Ok(AccessDecision::allow()) }
        }
    });
    let (executor, _) = deadline_probe(clock, authorizer);

    assert_eq!(
        executor
            .call("demo.deadline", json!({}), None, None)
            .await
            .unwrap(),
        json!({"ok": true})
    );
}

#[tokio::test]
async fn test_governed_timeout_bounds_pending_authorization() {
    let clock = Arc::new(FakeClock::new(500, Some(1_000_000)));
    let entered = Arc::new(tokio::sync::Notify::new());
    let authorizer = CallbackAuthorizer::new({
        let entered = Arc::clone(&entered);
        move |_| {
            entered.notify_one();
            std::future::pending::<Result<AccessDecision, ModuleError>>()
        }
    });
    let (executor, _) = deadline_probe(Arc::clone(&clock), authorizer);
    let err = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        let (result, ()) = tokio::join!(
            executor.call("demo.deadline", json!({}), None, None),
            async {
                entered.notified().await;
                clock.advance(100);
            }
        );
        result.unwrap_err()
    })
    .await
    .unwrap();
    assert_eq!(err.code, ErrorCode::ModuleTimeout);
}

#[tokio::test]
async fn authorization_shutdown_at_deadline_preserves_wire_reason() {
    let clock = Arc::new(FakeClock::new(0, None));
    let token = CancelToken::new();
    let mut context = Context::anonymous();
    context.cancel_token = Some(token.clone());
    let (executor, _) = deadline_probe(
        clock.clone(),
        CallbackAuthorizer::new(move |_| {
            token.cancel_with_reason(CancelReason::HostShutdown);
            clock.advance(100);
            async { Ok(AccessDecision::allow()) }
        }),
    );
    let err = executor
        .call("demo.deadline", json!({}), Some(&context), None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ExecutionCancelled);
    let wire = err.to_dict();
    assert_eq!(wire["details"]["cancel_reason"], "host_shutdown");
    assert_eq!(wire["details"]["reason"], "host_shutdown");
}

#[tokio::test]
async fn audit_intent_excludes_authorization_elapsed_time() {
    let clock = Arc::new(FakeClock::new(0, None));
    let (executor, sink) = deadline_probe(
        clock.clone(),
        CallbackAuthorizer::new(move |_| {
            clock.advance(5);
            async { Ok(AccessDecision::allow()) }
        }),
    );
    executor
        .call("demo.deadline", json!({}), None, None)
        .await
        .unwrap();
    let records = sink.records();
    assert_eq!(records[0].phase, AuditPhase::Intent);
    assert_eq!(records[0].duration_ms, 0);
    assert_eq!(records[1].duration_ms, 10);
}

fn parse_verdict(s: &str) -> DecisionVerdict {
    match s {
        "allow" => DecisionVerdict::Allow,
        "allow_conditional" => DecisionVerdict::AllowConditional,
        "deny" => DecisionVerdict::Deny,
        "require_approval" => DecisionVerdict::RequireApproval,
        other => panic!("unknown verdict {other}"),
    }
}

fn parse_hint(s: &str) -> VisibilityHint {
    match s {
        "allowed" => VisibilityHint::Allowed,
        "requires_approval" => VisibilityHint::RequiresApproval,
        "conditional" => VisibilityHint::Conditional,
        "denied" => VisibilityHint::Denied,
        _ => VisibilityHint::Unknown,
    }
}

#[tokio::test]
async fn test_two_phase_authorization_fixture() {
    let fixture = load_fixture("two_phase_authorization.json");
    let contract = &fixture["driver_contract"];
    let module_id = contract["module_id"].as_str().unwrap();
    let module_version = contract["module_version"].as_str().unwrap();
    let input_schema = contract["input_schema"].clone();

    for case in fixture["test_cases"].as_array().unwrap() {
        let case_id = case["id"].as_str().unwrap();
        let expected = &case["expected"];

        if case["entry"].as_str() == Some("visibility") {
            let reg = Arc::new(Registry::new());
            let mod_inst = Box::new(AuthzMod {
                validation_ran: Arc::default(),
                input_schema: input_schema.clone(),
                starts: Arc::new(AtomicUsize::new(0)),
                preview_ran: Arc::new(AtomicBool::new(false)),
            });
            reg.register_versioned(module_id, mod_inst, Some(module_version), None)
                .unwrap();
            let ctx = Context::anonymous();
            let fault = case["visibility_fault"].as_bool().unwrap_or(false);
            let hint_str = case["visibility_hint"]
                .as_str()
                .unwrap_or("unknown")
                .to_string();
            let auth = Arc::new(
                CallbackAuthorizer::new(|_req| async { Ok(AccessDecision::allow()) })
                    .with_visibility(move |_mid, _d, _c| {
                        if fault {
                            Err(ModuleError::new(
                                ErrorCode::GeneralInternalError,
                                "visibility boom",
                            ))
                        } else {
                            Ok(VisibilityDecision::new(true, parse_hint(&hint_str)))
                        }
                    }),
            );
            let mut gov = GovernedConfig::default();
            gov.authorizer = Some(auth.clone());
            let exe = Executor::in_memory_governed(reg.clone(), gov);
            let page = exe
                .list_callable(Some(&ctx), apcore::CapabilityQuery::default())
                .unwrap();
            let desc = exe.get_callable_descriptor(module_id, None, Some(&ctx));
            let visible = page.items.iter().any(|item| item.module_id == module_id);
            assert_eq!(
                visible,
                expected["visible"].as_bool().unwrap(),
                "case {case_id}: visible"
            );
            assert_eq!(desc.is_some(), expected["visible"].as_bool().unwrap());
            let dec = safe_check_visibility(
                Some(auth.as_ref()),
                module_id,
                &reg.get_definition(module_id).unwrap().unwrap(),
                &ctx,
            );
            assert_eq!(
                dec.access_hint.as_str(),
                expected["access_hint"].as_str().unwrap(),
                "case {case_id}: access_hint"
            );
            continue;
        }

        let starts = Arc::new(AtomicUsize::new(0));
        let preview_ran = Arc::new(AtomicBool::new(false));
        let approval_requests = Arc::new(AtomicUsize::new(0));
        let phase2_called = Arc::new(AtomicBool::new(false));
        let validation_ran = Arc::new(AtomicBool::new(false));

        let reg = Arc::new(Registry::new());
        let mod_inst = Box::new(AuthzMod {
            validation_ran: validation_ran.clone(),
            input_schema: input_schema.clone(),
            starts: starts.clone(),
            preview_ran: preview_ran.clone(),
        });
        reg.register_versioned(module_id, mod_inst, Some(module_version), None)
            .unwrap();
        if case["module_disabled"].as_bool().unwrap_or(false) {
            reg.disable(module_id).unwrap();
        }

        let p1_verdict = case["phase1_verdict"]
            .as_str()
            .unwrap_or("allow")
            .to_string();
        let p2_verdict = case["phase2_verdict"]
            .as_str()
            .unwrap_or("allow")
            .to_string();
        let p2_flag = phase2_called.clone();
        let auth = Arc::new(CallbackAuthorizer::new(
            move |req: &AuthorizationRequest| {
                let phase = req.phase;
                let p1 = p1_verdict.clone();
                let p2 = p2_verdict.clone();
                let p2_flag = p2_flag.clone();
                async move {
                    if phase == AuthorizationPhase::PreExecute {
                        if p1 == "throw" {
                            return Err(ModuleError::new(
                                ErrorCode::GeneralInternalError,
                                "pdp fault",
                            ));
                        }
                        Ok(AccessDecision::new(parse_verdict(&p1)))
                    } else {
                        p2_flag.store(true, Ordering::SeqCst);
                        Ok(AccessDecision::new(parse_verdict(&p2)))
                    }
                }
            },
        ));

        let mut gov = GovernedConfig::default();
        gov.authorizer = Some(auth);
        gov.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
        gov.approval_handler = Some(Arc::new(SpyApprovalHandler {
            inner: Arc::new(InMemoryApprovalHandler::new("approved")),
            mode: "authorization".into(),
            clock: Arc::new(FakeClock::new(0, None)),
            approval_requests: approval_requests.clone(),
            verify_calls: Arc::default(),
            consume_calls: Arc::default(),
            barrier: None,
            expected_authority: None,
        }));

        // Discard registration-time schema reads. Step 5 requests the input schema again.
        validation_ran.store(false, Ordering::SeqCst);
        let exe = Executor::in_memory_governed(reg, gov);
        let inputs = case.get("inputs").cloned().unwrap_or_else(|| json!({}));
        let err_code = if case["entry"].as_str() == Some("preview") {
            let pre = exe
                .validate(module_id, &inputs, Some(&Context::anonymous()))
                .await
                .unwrap();
            if pre.valid {
                None
            } else {
                pre.checks
                    .iter()
                    .find(|c| !c.passed)
                    .and_then(|c| c.error.as_ref())
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            }
        } else {
            let res = exe
                .call(module_id, inputs, Some(&Context::anonymous()), None)
                .await;
            res.as_ref().err().map(|e| e.wire_code().into_owned())
        };

        assert_eq!(
            err_code.as_deref(),
            expected["error_code"].as_str(),
            "case {case_id}: error_code"
        );
        if let Some(v) = expected.get("module_starts").and_then(Value::as_u64) {
            assert_eq!(
                starts.load(Ordering::SeqCst) as u64,
                v,
                "case {case_id}: starts"
            );
        }
        if let Some(v) = expected.get("validation_ran").and_then(Value::as_bool) {
            assert_eq!(
                validation_ran.load(Ordering::SeqCst),
                v,
                "case {case_id}: validation_ran"
            );
        }
        if let Some(v) = expected.get("preview_ran").and_then(Value::as_bool) {
            assert_eq!(
                preview_ran.load(Ordering::SeqCst),
                v,
                "case {case_id}: preview_ran"
            );
        }
        if let Some(v) = expected.get("phase2_called").and_then(Value::as_bool) {
            assert_eq!(
                phase2_called.load(Ordering::SeqCst),
                v,
                "case {case_id}: phase2_called"
            );
        }
        if let Some(v) = expected.get("approval_prompted").and_then(Value::as_bool) {
            assert_eq!(
                approval_requests.load(Ordering::SeqCst) > 0,
                v,
                "case {case_id}: approval_prompted"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 2. final_snapshot_approval_binding.json
// ---------------------------------------------------------------------------

struct ApprovalMod {
    input_schema: Value,
    live_requires_approval: bool,
    starts: Arc<AtomicUsize>,
    leaked: Arc<AtomicBool>,
}

#[async_trait]
impl Module for ApprovalMod {
    fn description(&self) -> &'static str {
        "Approval binding module"
    }
    fn tags(&self) -> Vec<String> {
        vec!["reports".to_string()]
    }
    fn input_schema(&self) -> Value {
        self.input_schema.clone()
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            requires_approval: self.live_requires_approval,
            ..ModuleAnnotations::default()
        }
    }
    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        if inputs.get("_approval_token").is_some() {
            self.leaked.store(true, Ordering::SeqCst);
        }
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"ok": true}))
    }
}

#[derive(Debug)]
struct SpyApprovalHandler {
    inner: Arc<InMemoryApprovalHandler>,
    mode: String,
    clock: Arc<FakeClock>,
    approval_requests: Arc<AtomicUsize>,
    verify_calls: Arc<AtomicUsize>,
    consume_calls: Arc<AtomicUsize>,
    barrier: Option<Arc<tokio::sync::Barrier>>,
    expected_authority: Option<(Value, Value, Value)>,
}

#[async_trait]
impl ApprovalHandler for SpyApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        if self.mode != "authorization" {
            assert_eq!(
                request.description.as_deref(),
                Some("Approval binding module")
            );
            assert_eq!(request.tags, ["reports"]);
        }
        assert!(request.annotations.requires_approval);
        if let Some((chain, scopes, partition)) = &self.expected_authority {
            let binding = request.binding.as_ref().unwrap();
            let scope = binding.scope.as_ref().unwrap();
            assert_eq!(json!(scope.partition_id), *partition);
            let authority = &scope.authority_scope;
            assert_eq!(json!(authority.delegation_chain), *chain);
            assert_eq!(json!(authority.scopes), *scopes);
        }
        self.approval_requests.fetch_add(1, Ordering::SeqCst);
        self.inner.request_approval(request).await
    }

    async fn verify_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        now_ms: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        self.verify_calls.fetch_add(1, Ordering::SeqCst);
        if self.mode == "reject_credential" {
            return Ok(ApprovalVerification {
                valid: false,
                status: "rejected".to_string(),
                reason: Some("Stale or mismatched credential".to_string()),
                approval_correlation_id: None,
            });
        }
        let res = self
            .inner
            .verify_approval(credential, binding, now_ms)
            .await?;
        if let Some(b) = &self.barrier {
            b.wait().await;
        }
        if self.mode == "expire_before_consume" {
            self.clock.advance(100);
        }
        if matches!(
            self.mode.as_str(),
            "revoke_after_verify" | "revoke_other_partition"
        ) {
            assert!(res.valid);
            let partition = if self.mode == "revoke_after_verify" {
                "default"
            } else {
                "other"
            };
            self.inner.bump_revocation_epoch(partition)?;
        }
        Ok(res)
    }

    async fn consume_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        now_ms: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        self.consume_calls.fetch_add(1, Ordering::SeqCst);
        if self.mode == "consume_timeout" {
            return Err(ModuleError::new(
                ErrorCode::ApprovalTimeout,
                "approval store timed out",
            ));
        }
        self.inner
            .consume_approval(credential, binding, now_ms)
            .await
    }
}

#[tokio::test]
async fn test_final_snapshot_approval_binding_fixture() {
    let fixture = load_fixture("final_snapshot_approval_binding.json");
    let contract = &fixture["driver_contract"];
    let module_id = contract["module_id"].as_str().unwrap();
    let module_version = contract["module_version"].as_str().unwrap();
    let input_schema = contract["input_schema"].clone();

    for case in fixture["test_cases"].as_array().unwrap() {
        let case_id = case["id"].as_str().unwrap();
        let expected = &case["expected"];

        if let Some(scenarios) = case["human_decisions"].as_array() {
            use apcore::approval_scope::{ApprovalDecisionState, ScopedApprovalStore};

            let results: Vec<_> = scenarios
                .iter()
                .map(|scenario| {
                    let now = scenario["now_ms"].as_i64().unwrap();
                    let store = ScopedApprovalStore::with_authoritative_clock(std::sync::Arc::new(
                        move || now,
                    ));
                    let (_, correlation) = store.create_pending_grant(
                        None,
                        "attempt",
                        false,
                        scenario["expires_at_ms"].as_i64(),
                        None,
                    );
                    scenario["decisions"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|decision| {
                            let decision: ApprovalDecisionState =
                                serde_json::from_value(decision.clone()).unwrap();
                            store.record_human_decision(&correlation, decision)
                        })
                        .collect::<Vec<_>>()
                })
                .collect();
            assert_eq!(json!(results), expected["decision_results"], "{case_id}");
            continue;
        }
        if let Some(confirmations) = case["audit_confirmations"].as_array() {
            use apcore::approval_scope::{ApprovalAuditCoordinator, ScopedApprovalStore};

            let store = ScopedApprovalStore::default();
            let mut correlations = std::collections::HashMap::new();
            let mut confirmed = Vec::new();
            for attempt in confirmations {
                let key = attempt["grant_attempt_id"].as_str().unwrap();
                let correlation = correlations
                    .entry(key)
                    .or_insert_with(|| store.create_pending_grant(None, key, true, None, None).1);
                let result = store
                    .confirm_approval_audit(
                        correlation,
                        attempt["attempt_id"].as_str().unwrap(),
                        "audit-1",
                        attempt["receipt"].as_str(),
                    )
                    .await
                    .unwrap();
                confirmed.push(result.confirmed);
            }
            assert_eq!(json!(confirmed), expected["confirmations"], "{case_id}");
            continue;
        }

        let starts = Arc::new(AtomicUsize::new(0));
        let leaked = Arc::new(AtomicBool::new(false));
        let approval_requests = Arc::new(AtomicUsize::new(0));
        let verify_calls = Arc::new(AtomicUsize::new(0));
        let consume_calls = Arc::new(AtomicUsize::new(0));

        let reg = Arc::new(Registry::new());
        let live_req = case["live_requires_approval"].as_bool().unwrap_or(false);
        let mod_inst = Box::new(ApprovalMod {
            input_schema: input_schema.clone(),
            live_requires_approval: live_req,
            starts: starts.clone(),
            leaked: leaked.clone(),
        });
        if let Some(reg_req) = case
            .get("registry_requires_approval")
            .and_then(Value::as_bool)
        {
            let mut desc: ModuleDescriptor = serde_json::from_value(json!({
                "module_id": module_id,
                "description": "Approval binding module",
                "tags": ["reports"],
                "input_schema": input_schema,
                "output_schema": {"type": "object"},
                "version": module_version
            }))
            .unwrap();
            desc.annotations = Some(ModuleAnnotations {
                requires_approval: reg_req,
                ..ModuleAnnotations::default()
            });
            reg.register_with_context(module_id, mod_inst, desc, None)
                .unwrap();
        } else {
            reg.register_versioned(module_id, mod_inst, Some(module_version), None)
                .unwrap();
        }

        let clock = Arc::new(FakeClock::new(1000, None));
        let base_inputs = json!({"amount": 42, "secret": "s3cr3t"});
        let handle = reg.current_generation_handle(module_id, None).unwrap();
        let live_req = case["live_requires_approval"].as_bool().unwrap_or(false);
        let reg_req = case["registry_requires_approval"]
            .as_bool()
            .unwrap_or(false);
        let strict_pol = case["execution_policy_strict"].as_bool().unwrap_or(true);
        let req_val = json!({
            "ann_destructive": false,
            "ann_requires_approval": live_req || reg_req,
            "needs_approval": live_req || reg_req,
            "p1_metadata": Value::Null,
            "p1_requires": false,
            "p2_metadata": Value::Null,
            "p2_requires": false,
            "policy_requires": strict_pol && (live_req || reg_req),
        });
        let req_digest = canonical_args_digest(&req_val).unwrap();
        let mode = case["handler_mode"].as_str().unwrap().to_string();
        let inner = Arc::new(match mode.as_str() {
            "reference_default" => InMemoryApprovalHandler::default(),
            "timeout" => InMemoryApprovalHandler::new("timeout"),
            _ => InMemoryApprovalHandler::new("approved"),
        });
        let revocation_epoch = if mode == "rebind_partition_epoch" {
            inner.bump_revocation_epoch("default").unwrap()
        } else {
            0
        };
        let binding = ApprovalBinding {
            registry_namespace: reg.registry_namespace().to_string(),
            resolved_module_id: module_id.to_string(),
            module_version: module_version.to_string(),
            version_slot: handle.version_slot.clone(),
            registration_generation: handle.generation,
            caller_id: None,
            identity_projection: None,
            canonical_args_digest: canonical_args_digest(&base_inputs).unwrap(),
            digest_encoding_version: ApprovalBinding::DEFAULT_DIGEST_ENCODING_VERSION.to_string(),
            scope: Some(apcore::approval_scope::ApprovalScope {
                entry_id: "default".to_string(),
                partition_id: "default".to_string(),
                authority_scope: apcore::approval_scope::AuthorityScope::default(),
                approval_requirement_digest: req_digest,
                revocation_epoch,
            }),
        };

        let supply_cred = case.get("supply_credential").and_then(Value::as_str);
        if let Some(cred) = supply_cred {
            if matches!(
                mode.as_str(),
                "valid_single_use"
                    | "expire_before_consume"
                    | "consume_timeout"
                    | "revoke_after_verify"
                    | "revoke_other_partition"
                    | "rebind_partition_epoch"
            ) {
                let exp = if mode == "expire_before_consume" {
                    Some(1050)
                } else {
                    Some(5000)
                };
                inner.issue_grant(cred, binding.clone(), "approved", exp, None);
            }
        }

        let concurrent_n = case
            .get("concurrent_resumes")
            .and_then(Value::as_u64)
            .unwrap_or(1) as usize;
        let barrier = if concurrent_n > 1 {
            Some(Arc::new(tokio::sync::Barrier::new(concurrent_n)))
        } else {
            None
        };

        let spy = Arc::new(SpyApprovalHandler {
            inner: inner.clone(),
            mode: mode.clone(),
            clock: clock.clone(),
            approval_requests: approval_requests.clone(),
            verify_calls: verify_calls.clone(),
            consume_calls: consume_calls.clone(),
            barrier,
            expected_authority: expected.get("delegation_chain").map(|chain| {
                (
                    chain.clone(),
                    expected["authority_scopes"].clone(),
                    expected["partition_id"].clone(),
                )
            }),
        });

        let sink = Arc::new(InMemoryAuditSink::new(
            !case["audit_intent_fail"].as_bool().unwrap_or(false),
            None,
        ));
        let strict = case["execution_policy_strict"].as_bool().unwrap_or(true);
        let policy = Arc::new(ExecutionPolicy::new(vec![]).with_strict(strict));

        let mut gov = GovernedConfig::default();
        gov.authorizer = if let Some(metadata) = case.get("approval_metadata").cloned() {
            Some(Arc::new(CallbackAuthorizer::new(move |_request| {
                let metadata = metadata.clone();
                async move {
                    let mut decision = AccessDecision::new(DecisionVerdict::Allow);
                    decision.approval_metadata = Some(metadata);
                    Ok(decision)
                }
            })))
        } else {
            Some(Arc::new(AllowAllAuthorizer))
        };
        gov.audit_sink = Some(sink.clone());
        gov.audit_failure_policy = AuditFailurePolicy::FailClosed;
        let store = (mode == "scoped_store_round_trip")
            .then(|| Arc::new(apcore::approval_scope::ScopedApprovalStore::new()));
        if let Some(store) = &store {
            gov.approval_handler = Some(store.clone());
            gov.approval_audit_coordinator = Some(store.clone());
        } else {
            gov.approval_handler = if mode == "none" { None } else { Some(spy) };
        }
        gov.policy = Some(policy);
        gov.clock = Some(clock.clone());
        if mode == "rebind_partition_epoch" {
            gov.entry_scope = Some(
                apcore::entry::compile_entry_scope(&apcore::entry::EntrySpec {
                    entry_id: Some("default".into()),
                    sink_present: true,
                    has_provider: true,
                    partition_revocation_epochs: [("default".into(), revocation_epoch)].into(),
                    ..Default::default()
                })
                .unwrap(),
            );
        }

        let exe = Arc::new(Executor::in_memory_governed(reg.clone(), gov));

        if let Some(store) = store {
            let first = exe.invoke(module_id, base_inputs.clone(), None, None).await;
            let projected = first.to_conformance_projection();
            assert_eq!(projected["status"], expected["first_status"]);
            let credential = store.last_issued_credential().unwrap();
            assert!(!projected.to_string().contains(&credential));
            let correlation = projected["approval"]["approval_correlation_id"]
                .as_str()
                .unwrap();
            assert!(store.record_human_decision(
                correlation,
                apcore::approval_scope::ApprovalDecisionState::Approved
            ));
            let mut resume = base_inputs.clone();
            resume["_approval_token"] = json!(credential);
            let result = exe.invoke(module_id, resume.clone(), None, None).await;
            assert_eq!(
                result.to_conformance_projection()["status"],
                expected["resume_status"]
            );
            let replay = exe.invoke(module_id, resume, None, None).await;
            assert_eq!(
                replay.to_conformance_projection()["error"]["code"],
                expected["replay_error"]
            );
            assert_eq!(
                json!(starts.load(Ordering::SeqCst)),
                expected["module_starts"]
            );
            continue;
        }

        let mut call_inputs = base_inputs.clone();
        if let Some(cred) = supply_cred {
            call_inputs["_approval_token"] = Value::String(cred.to_string());
        }

        if concurrent_n > 1 {
            let mut tasks = Vec::new();
            for _ in 0..concurrent_n {
                let exe_c = exe.clone();
                let mid = module_id.to_string();
                let inp = call_inputs.clone();
                let clk = clock.clone();
                tasks.push(tokio::spawn(async move {
                    let ctx = Context::anonymous().with_clock(clk);
                    match exe_c.call(&mid, inp, Some(&ctx), None).await {
                        Ok(_) => None,
                        Err(e) => Some(e.wire_code().into_owned()),
                    }
                }));
            }
            let mut successful = 0usize;
            let mut denied = 0usize;
            for t in tasks {
                match t.await.unwrap() {
                    None => successful += 1,
                    Some(c) if c == "APPROVAL_DENIED" => denied += 1,
                    Some(other) => panic!("unexpected error {other}"),
                }
            }
            assert_eq!(
                successful as u64,
                expected["successful_dispatches"].as_u64().unwrap(),
                "case {case_id}: successful_dispatches"
            );
            assert_eq!(
                denied as u64,
                expected["denied_resumes"].as_u64().unwrap(),
                "case {case_id}: denied_resumes"
            );
            assert_eq!(
                consume_calls.load(Ordering::SeqCst) as u64,
                expected["consume_attempts"].as_u64().unwrap(),
                "case {case_id}: consume_attempts"
            );
            assert_eq!(
                starts.load(Ordering::SeqCst) as u64,
                expected["module_starts"].as_u64().unwrap(),
                "case {case_id}: module_starts"
            );
            continue;
        }

        let ctx = if let Some(chain) = case["identity_chain"].as_array() {
            let actor = |id: &Value| {
                apcore::context::Identity::new(
                    id.as_str().unwrap().into(),
                    "user".into(),
                    vec![],
                    serde_json::from_value(case["identity_attrs"].clone()).unwrap(),
                )
            };
            let mut identity = actor(&chain[0])
                .with_authority(
                    Some(vec!["orders:read".into(), "orders:write".into()]),
                    None,
                )
                .unwrap();
            for id in &chain[1..] {
                identity = identity
                    .delegate(actor(id), vec!["orders:read".into()])
                    .unwrap();
            }
            Context::new(identity)
        } else {
            Context::anonymous()
        }
        .with_clock(clock.clone());
        let result = exe.invoke(module_id, call_inputs, Some(&ctx), None).await;
        let err_code = result.error.as_ref().map(|e| e.code.as_str());

        assert_eq!(
            err_code,
            expected["error_code"].as_str(),
            "case {case_id}: error_code"
        );
        assert_eq!(
            starts.load(Ordering::SeqCst) as u64,
            expected["module_starts"].as_u64().unwrap(),
            "case {case_id}: module_starts"
        );
        if let Some(v) = expected.get("approval_requests").and_then(Value::as_u64) {
            assert_eq!(
                approval_requests.load(Ordering::SeqCst) as u64,
                v,
                "case {case_id}"
            );
        }
        if let Some(v) = expected.get("verify_calls").and_then(Value::as_u64) {
            assert_eq!(
                verify_calls.load(Ordering::SeqCst) as u64,
                v,
                "case {case_id}"
            );
        }
        if let Some(v) = expected.get("consume_calls").and_then(Value::as_u64) {
            assert_eq!(
                consume_calls.load(Ordering::SeqCst) as u64,
                v,
                "case {case_id}"
            );
        }
        if let Some(v) = expected.get("grant_consumed").and_then(Value::as_bool) {
            // Inspect the original grant at issuance time so expiry cannot mask consumption.
            let grant = inner
                .verify_approval(supply_cred.unwrap(), &binding, 1000)
                .await
                .unwrap();
            assert_eq!(
                grant.status == "consumed",
                v,
                "case {case_id}: grant_consumed"
            );
            assert_eq!(grant.valid, !v, "case {case_id}: original grant");
        }
        if let Some(v) = expected.get("execution_state").and_then(Value::as_str) {
            assert_eq!(
                result.execution_state.as_str(),
                v,
                "case {case_id}: execution_state"
            );
            let records = sink.records();
            let outcome = records
                .iter()
                .find(|r| r.phase == AuditPhase::Outcome && r.attempt_id == result.attempt_id)
                .unwrap();
            assert_eq!(
                outcome.execution_state.as_str(),
                v,
                "case {case_id}: execution_state"
            );
        }
        if let Some(v) = expected.get("executed").and_then(Value::as_bool) {
            assert_eq!(result.executed, Some(v), "case {case_id}: executed");
        }
        if let Some(v) = expected.get("credential_leaked").and_then(Value::as_bool) {
            assert_eq!(leaked.load(Ordering::SeqCst), v, "case {case_id}");
        }
        if let Some(v) = expected.get("active_leases_after").and_then(Value::as_u64) {
            assert_eq!(reg.active_leases(&handle) as u64, v, "case {case_id}");
        }
        if let Some(v) = expected
            .get("audit_outcome_recorded")
            .and_then(Value::as_bool)
        {
            let has_outcome = sink
                .records()
                .iter()
                .any(|r| r.phase == AuditPhase::Outcome);
            assert_eq!(has_outcome, v, "case {case_id}");
        }
    }
}

// ---------------------------------------------------------------------------
// 3. audit_side_effect_semantics.json
// ---------------------------------------------------------------------------

struct AuditMod {
    input_schema: Value,
    behavior: String,
    starts: Arc<AtomicUsize>,
}

#[async_trait]
impl Module for AuditMod {
    fn description(&self) -> &'static str {
        "Audit effects module"
    }
    fn input_schema(&self) -> Value {
        self.input_schema.clone()
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        if self.behavior == "retryable_error" {
            return Err(
                ModuleError::new(ErrorCode::ModuleExecuteError, "transient").with_retryable(true)
            );
        }
        Ok(json!({"status": "done"}))
    }
}

#[derive(Debug)]
struct SpySink {
    intent_ack: bool,
    outcome_ack: bool,
    order_log: Arc<Mutex<Vec<String>>>,
    recorded: Arc<Mutex<Vec<AuditRecord>>>,
}

#[tokio::test]
async fn audit_capture_is_local_to_each_call_with_shared_application_data() {
    let registry = Registry::new();
    registry
        .register_module(
            "audit.capture",
            Box::new(AuditMod {
                input_schema: json!({"type": "object"}),
                behavior: "success".into(),
                starts: Arc::default(),
            }),
        )
        .unwrap();
    let records = Arc::new(Mutex::new(Vec::new()));
    let mut governance = GovernedConfig::default();
    governance.authorizer = Some(Arc::new(AllowAllAuthorizer));
    governance.audit_sink = Some(Arc::new(SpySink {
        intent_ack: false,
        outcome_ack: true,
        order_log: Arc::default(),
        recorded: records.clone(),
    }));
    governance.audit_failure_policy = AuditFailurePolicy::FailOpen;
    let executor = Executor::in_memory_governed(registry, governance);
    let parent = Context::anonymous();
    let (first, first_capture) = parent
        .clone()
        .with_idempotency_key("first")
        .with_audit_diagnostic_capture();
    let (second, second_capture) = parent
        .with_idempotency_key("second")
        .with_audit_diagnostic_capture();
    let (one, two) = tokio::join!(
        executor.call("audit.capture", json!({}), Some(&first), None),
        executor.call("audit.capture", json!({}), Some(&second), None),
    );
    one.unwrap();
    two.unwrap();
    let one = first_capture.diagnostic().unwrap();
    let two = second_capture.diagnostic().unwrap();
    assert_eq!(one.trace_id, two.trace_id);
    assert_ne!(one.attempt_id, two.attempt_id);
    for (diagnostic, key) in [(&one, "first"), (&two, "second")] {
        assert_eq!(
            diagnostic.audit_status,
            apcore::AuditStatus::DroppedFailOpen
        );
        assert_eq!(diagnostic.execution_state, apcore::ExecutionState::Executed);
        assert_eq!(diagnostic.idempotency_key.as_deref(), Some(key));
        assert!(records.lock().unwrap().iter().any(|record| {
            record.audit_id == diagnostic.audit_id && record.phase == AuditPhase::Intent
        }));
    }
    executor
        .call("audit.capture", json!({}), Some(&first), None)
        .await
        .unwrap();
    assert_eq!(first_capture.diagnostic().as_ref(), Some(&one));
}

#[async_trait]
impl AuditSink for SpySink {
    async fn record(&self, entry: AuditRecord) -> Result<AuditAck, ModuleError> {
        let audit_id = entry.audit_id.clone();
        let phase = entry.phase;
        self.recorded.lock().unwrap().push(entry);
        if phase == AuditPhase::Outcome {
            self.order_log.lock().unwrap().push("audit_outcome".into());
            Ok(AuditAck {
                acknowledged: self.outcome_ack,
                record_id: Some(audit_id),
                error: None,
            })
        } else {
            Ok(AuditAck {
                acknowledged: self.intent_ack,
                record_id: Some(audit_id),
                error: None,
            })
        }
    }
}

#[derive(Debug)]
struct ObserverHook {
    order_log: Arc<Mutex<Vec<String>>>,
}

impl OutcomeObserver for ObserverHook {
    fn observe(&self, redacted_outcome: &Value) {
        if redacted_outcome["error_code"].is_null() {
            self.order_log.lock().unwrap().push("after".into());
        } else {
            self.order_log.lock().unwrap().push("on_error".into());
        }
    }
}

#[tokio::test]
async fn test_audit_side_effect_semantics_fixture() {
    let fixture = load_fixture("audit_side_effect_semantics.json");
    let contract = &fixture["driver_contract"];
    let module_id = contract["module_id"].as_str().unwrap();
    let module_version = contract["module_version"].as_str().unwrap();
    let input_schema = contract["input_schema"].clone();

    for case in fixture["test_cases"].as_array().unwrap() {
        let case_id = case["id"].as_str().unwrap();
        let expected = &case["expected"];

        let starts = Arc::new(AtomicUsize::new(0));
        let order_log = Arc::new(Mutex::new(Vec::<String>::new()));
        let recorded = Arc::new(Mutex::new(Vec::<AuditRecord>::new()));

        let reg = Arc::new(Registry::new());
        let mod_inst = Box::new(AuditMod {
            input_schema: input_schema.clone(),
            behavior: case["module_behavior"].as_str().unwrap().to_string(),
            starts: starts.clone(),
        });
        reg.register_versioned(module_id, mod_inst, Some(module_version), None)
            .unwrap();

        let handler = Arc::new(InMemoryApprovalHandler::new("approved"));
        let mut call_inputs = json!({"target": "prod", "api_key": "super-secret-value"});
        if case["with_approval_correlation"].as_bool().unwrap_or(false) {
            let handle = reg.current_generation_handle(module_id, None).unwrap();
            let req_val = json!({
                "ann_destructive": false,
                "ann_requires_approval": false,
                "needs_approval": false,
                "p1_metadata": Value::Null,
                "p1_requires": false,
                "p2_metadata": Value::Null,
                "p2_requires": false,
                "policy_requires": false,
            });
            let binding = ApprovalBinding {
                registry_namespace: reg.registry_namespace().to_string(),
                resolved_module_id: module_id.to_string(),
                module_version: module_version.to_string(),
                version_slot: handle.version_slot,
                registration_generation: handle.generation,
                caller_id: None,
                identity_projection: None,
                canonical_args_digest: canonical_args_digest(&call_inputs).unwrap(),
                digest_encoding_version: ApprovalBinding::DEFAULT_DIGEST_ENCODING_VERSION
                    .to_string(),
                scope: Some(apcore::approval_scope::ApprovalScope {
                    entry_id: "default".to_string(),
                    partition_id: "default".to_string(),
                    authority_scope: apcore::approval_scope::AuthorityScope::default(),
                    approval_requirement_digest: canonical_args_digest(&req_val).unwrap(),
                    revocation_epoch: 0,
                }),
            };
            handler.issue_grant(
                "secret-resume-cred",
                binding,
                "approved",
                None,
                Some("corr-public-123".to_string()),
            );
            call_inputs["_approval_token"] = Value::String("secret-resume-cred".to_string());
        }

        let sink_present = case["sink_present"].as_bool().unwrap_or(true);
        let spy_sink = Arc::new(SpySink {
            intent_ack: case["intent_ack"].as_bool().unwrap_or(true),
            outcome_ack: case["outcome_ack"].as_bool().unwrap_or(true),
            order_log: order_log.clone(),
            recorded: recorded.clone(),
        });

        let mut gov = GovernedConfig::default();
        gov.authorizer = Some(Arc::new(AllowAllAuthorizer));
        gov.audit_sink = if sink_present { Some(spy_sink) } else { None };
        gov.audit_failure_policy = if case["audit_policy"].as_str() == Some("fail_open") {
            AuditFailurePolicy::FailOpen
        } else {
            AuditFailurePolicy::FailClosed
        };
        gov.approval_handler = Some(handler);

        let exe = Executor::in_memory_governed(reg, gov);
        exe.add_outcome_observer(Arc::new(ObserverHook {
            order_log: order_log.clone(),
        }));

        let (ctx, capture) = Context::anonymous()
            .with_idempotency_key("idem-1")
            .with_audit_diagnostic_capture();
        let res = exe.call(module_id, call_inputs, Some(&ctx), None).await;
        if let Some(result) = expected.get("result") {
            assert_eq!(res.as_ref().ok(), Some(result), "case {case_id}: {res:?}");
        }
        let caught = res.err();
        let diag = exe
            .governed_config()
            .and_then(GovernedConfig::last_diagnostic);
        assert_eq!(
            capture.diagnostic(),
            diag,
            "case {case_id}: invocation capture"
        );

        if expected.get("error_code").is_some() {
            assert_eq!(
                caught
                    .as_ref()
                    .map(|e| e.wire_code().into_owned())
                    .as_deref(),
                expected["error_code"].as_str(),
                "case {case_id}: error_code"
            );
        }
        if let Some(v) = expected.get("module_starts").and_then(Value::as_u64) {
            assert_eq!(starts.load(Ordering::SeqCst) as u64, v, "case {case_id}");
        }
        if let Some(v) = expected.get("execution_state").and_then(Value::as_str) {
            let actual = caught
                .as_ref()
                .and_then(|e| e.details.get("execution_state").and_then(Value::as_str))
                .or_else(|| diag.as_ref().map(|d| d.execution_state.as_str()));
            assert_eq!(actual, Some(v), "case {case_id}: execution_state");
        }
        if let Some(v) = expected.get("executed") {
            let actual = caught
                .as_ref()
                .and_then(|e| e.details.get("executed").cloned())
                .or_else(|| {
                    diag.as_ref()
                        .map(|d| d.executed.map_or(Value::Null, Value::Bool))
                });
            assert_eq!(actual.as_ref(), Some(v), "case {case_id}: executed");
        }
        if let Some(v) = expected.get("audit_status").and_then(Value::as_str) {
            let actual = caught
                .as_ref()
                .and_then(|e| e.details.get("audit_status").and_then(Value::as_str))
                .or_else(|| diag.as_ref().map(|d| d.audit_status.as_str()));
            assert_eq!(actual, Some(v), "case {case_id}: audit_status");
        }
        if let Some(v) = expected.get("module_outcome").and_then(Value::as_str) {
            let actual = caught
                .as_ref()
                .and_then(|e| e.details.get("module_outcome").and_then(Value::as_str))
                .or_else(|| diag.as_ref().map(|d| d.module_outcome.as_str()));
            assert_eq!(actual, Some(v), "case {case_id}: module_outcome");
        }
        if let Some(v) = expected.get("retryable").and_then(Value::as_bool) {
            assert_eq!(
                caught.as_ref().and_then(|e| e.retryable),
                Some(v),
                "case {case_id}: retryable"
            );
        }
        if let Some(v) = expected
            .get("audit_settled_before_on_error")
            .and_then(Value::as_bool)
        {
            let log = order_log.lock().unwrap();
            let aud_pos = log.iter().position(|s| s == "audit_outcome").unwrap();
            let err_pos = log.iter().position(|s| s == "on_error").unwrap();
            assert!((aud_pos < err_pos) == v, "case {case_id}: ordering");
        }
        if let Some(order) = expected.get("observer_order") {
            assert_eq!(json!(*order_log.lock().unwrap()), *order, "case {case_id}");
        }
        if let Some(v) = expected.get("secret_in_audit").and_then(Value::as_bool) {
            let serialized = serde_json::to_string(&*recorded.lock().unwrap()).unwrap();
            assert_eq!(
                serialized.contains("secret-resume-cred"),
                v,
                "case {case_id}: secret_in_audit"
            );
        }
        if let Some(v) = expected.get("sensitive_redacted").and_then(Value::as_bool) {
            let recs = recorded.lock().unwrap();
            let outcome = recs
                .iter()
                .rfind(|r| r.phase == AuditPhase::Outcome)
                .unwrap();
            let redacted = outcome
                .redacted_inputs
                .as_ref()
                .and_then(|m| m.get("api_key"))
                .and_then(Value::as_str);
            assert_eq!(redacted == Some("***REDACTED***"), v, "case {case_id}");
        }
        if let Some(v) = expected.get("has_correlation_id").and_then(Value::as_bool) {
            let recs = recorded.lock().unwrap();
            let outcome = recs
                .iter()
                .rfind(|r| r.phase == AuditPhase::Outcome)
                .unwrap();
            assert_eq!(
                outcome.approval_correlation_id.as_deref() == Some("corr-public-123"),
                v,
                "case {case_id}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 4. registry_generation_replace.json
// ---------------------------------------------------------------------------

struct DummyGenMod {
    tag: String,
}

#[async_trait]
impl Module for DummyGenMod {
    fn description(&self) -> &'static str {
        "Gen module"
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"tag": self.tag}))
    }
}

#[tokio::test]
async fn test_registry_generation_replace_fixture() {
    let fixture = load_fixture("registry_generation_replace.json");
    let module_id = fixture["driver_contract"]["module_id"].as_str().unwrap();

    for case in fixture["test_cases"].as_array().unwrap() {
        let case_id = case["id"].as_str().unwrap();
        let expected = &case["expected"];
        let action = case["action"].as_str().unwrap();
        let reg = Arc::new(Registry::new());

        match action {
            "reregister_disabled" => {
                let version = case["version"].as_str();
                reg.register_versioned(
                    module_id,
                    Box::new(DummyGenMod { tag: "a".into() }),
                    version,
                    None,
                )
                .unwrap();
                reg.disable(module_id).unwrap();
                assert!(reg.unregister(module_id).unwrap());
                reg.register_versioned(
                    module_id,
                    Box::new(DummyGenMod { tag: "b".into() }),
                    version,
                    None,
                )
                .unwrap();
                let handle = reg.current_generation_handle(module_id, None).unwrap();
                assert_eq!(
                    json!(reg.is_slot_enabled(module_id, version).unwrap()),
                    expected["enabled"],
                    "{case_id}"
                );
                assert_eq!(
                    json!(reg.acquire_generation_lease(&handle, None).is_ok()),
                    expected["admitted"],
                    "{case_id}"
                );
            }
            "drain_with_additional_lease" => {
                reg.register_versioned(
                    module_id,
                    Box::new(DummyGenMod { tag: "a".into() }),
                    case["version"].as_str(),
                    None,
                )
                .unwrap();
                let handle = reg.current_generation_handle(module_id, None).unwrap();
                let first = reg.acquire_generation_lease(&handle, None).unwrap();
                let drain = reg.wait_for_drain(&handle, None, None);
                tokio::pin!(drain);
                assert!(futures_util::poll!(&mut drain).is_pending());
                let second = reg.acquire_generation_lease(&handle, None).unwrap();
                drop(second);
                assert!(futures_util::poll!(&mut drain).is_pending());
                drop(first);
                let drained = tokio::time::timeout(std::time::Duration::from_secs(1), drain)
                    .await
                    .expect("drain must finish when both leases are released");
                assert_eq!(json!(drained), expected["drained"], "{case_id}");
            }
            "same_version_replace" => {
                let ver = case["version"].as_str().unwrap();
                reg.register_versioned(
                    module_id,
                    Box::new(DummyGenMod { tag: "a".into() }),
                    Some(ver),
                    None,
                )
                .unwrap();
                let res = reg.begin_reload(module_id, None).unwrap();
                let h = reg
                    .commit_replace(res, Arc::new(DummyGenMod { tag: "b".into() }))
                    .unwrap();
                assert_eq!(
                    h.generation,
                    expected["new_generation"].as_u64().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    h.version_slot,
                    expected["active_version"].as_str().unwrap(),
                    "{case_id}"
                );
            }
            "concurrent_begin_reload" => {
                let ver = case["version"].as_str().unwrap();
                reg.register_versioned(
                    module_id,
                    Box::new(DummyGenMod { tag: "a".into() }),
                    Some(ver),
                    None,
                )
                .unwrap();
                let _r1 = reg.begin_reload(module_id, None).unwrap();
                let err = reg.begin_reload(module_id, None).unwrap_err();
                assert_eq!(
                    err.wire_code().as_ref(),
                    expected["error_code"].as_str().unwrap(),
                    "{case_id}"
                );
            }
            "multi_slot_replace" => {
                let slot_a = case["slot_a"].as_str().unwrap();
                let slot_b = case["slot_b"].as_str().unwrap();
                reg.register_versioned(
                    module_id,
                    Box::new(DummyGenMod { tag: "a".into() }),
                    Some(slot_a),
                    None,
                )
                .unwrap();
                reg.register_versioned(
                    module_id,
                    Box::new(DummyGenMod { tag: "b".into() }),
                    Some(slot_b),
                    None,
                )
                .unwrap();
                let h_b = reg
                    .current_generation_handle(module_id, Some(slot_b))
                    .unwrap();
                let _lease_b = reg.acquire_generation_lease(&h_b, None).unwrap();
                let res_a = reg.begin_reload(module_id, Some(slot_a)).unwrap();
                let h_a2 = reg
                    .commit_replace(res_a, Arc::new(DummyGenMod { tag: "a2".into() }))
                    .unwrap();
                assert_eq!(
                    h_a2.generation,
                    expected["slot_a_generation"].as_u64().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    reg.current_generation_handle(module_id, Some(slot_b))
                        .unwrap()
                        .generation,
                    expected["slot_b_generation"].as_u64().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    reg.active_leases(&h_b) as u64,
                    expected["slot_b_leases"].as_u64().unwrap(),
                    "{case_id}"
                );
            }
            "disable_then_enable" => {
                let ver = case["version"].as_str().unwrap();
                reg.register_versioned(
                    module_id,
                    Box::new(DummyGenMod { tag: "a".into() }),
                    Some(ver),
                    None,
                )
                .unwrap();
                let h1 = reg.current_generation_handle(module_id, None).unwrap();
                let handler = Arc::new(InMemoryApprovalHandler::default());
                let binding = ApprovalBinding {
                    registry_namespace: reg.registry_namespace().to_string(),
                    resolved_module_id: module_id.to_string(),
                    module_version: ver.to_string(),
                    version_slot: h1.version_slot,
                    registration_generation: h1.generation,
                    caller_id: None,
                    identity_projection: None,
                    canonical_args_digest: canonical_args_digest(&json!({})).unwrap(),
                    digest_encoding_version: ApprovalBinding::DEFAULT_DIGEST_ENCODING_VERSION
                        .to_string(),
                    scope: None,
                };
                handler.issue_grant("gen1-token", binding, "approved", None, None);
                let h2 = reg.disable_slot(module_id, None).unwrap();
                let h3 = reg.enable_slot(module_id, None).unwrap();
                assert_eq!(
                    h2.generation,
                    expected["disabled_generation"].as_u64().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    h3.generation,
                    expected["reenabled_generation"].as_u64().unwrap(),
                    "{case_id}"
                );

                let mut gov = GovernedConfig::default();
                gov.authorizer = Some(Arc::new(AllowAllAuthorizer));
                gov.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
                gov.approval_handler = Some(handler);
                let exe = Executor::in_memory_governed(reg.clone(), gov);
                let err = exe
                    .call(
                        module_id,
                        json!({"_approval_token": "gen1-token"}),
                        Some(&Context::anonymous()),
                        None,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(
                    err.wire_code().as_ref(),
                    expected["stale_grant_error"].as_str().unwrap(),
                    "{case_id}"
                );
            }
            "replace_while_disabled" => {
                let ver = case["version"].as_str().unwrap();
                reg.register_versioned(
                    module_id,
                    Box::new(DummyGenMod { tag: "a".into() }),
                    Some(ver),
                    None,
                )
                .unwrap();
                reg.disable(module_id).unwrap();
                let res = reg.begin_reload(module_id, None).unwrap();
                let h_new = reg
                    .commit_replace(res, Arc::new(DummyGenMod { tag: "b".into() }))
                    .unwrap();
                assert_eq!(
                    reg.is_slot_enabled(module_id, None).unwrap(),
                    expected["enabled_after_replace"].as_bool().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    h_new.generation,
                    expected["new_generation"].as_u64().unwrap(),
                    "{case_id}"
                );
            }
            "in_flight_replace" => {
                let ver = case["version"].as_str().unwrap();
                reg.register_versioned(
                    module_id,
                    Box::new(DummyGenMod { tag: "a".into() }),
                    Some(ver),
                    None,
                )
                .unwrap();
                let h1 = reg.current_generation_handle(module_id, None).unwrap();
                {
                    let _lease = reg.acquire_generation_lease(&h1, None).unwrap();
                    let res = reg.begin_reload(module_id, None).unwrap();
                    let h2 = reg
                        .commit_replace(res, Arc::new(DummyGenMod { tag: "b".into() }))
                        .unwrap();
                    assert_eq!(
                        reg.active_leases(&h1) as u64,
                        expected["old_gen_leases_during_call"].as_u64().unwrap(),
                        "{case_id}"
                    );
                    assert_eq!(
                        h2.generation,
                        expected["new_call_generation"].as_u64().unwrap(),
                        "{case_id}"
                    );
                }
                assert_eq!(
                    reg.active_leases(&h1) as u64,
                    expected["old_gen_leases_after_release"].as_u64().unwrap(),
                    "{case_id}"
                );
            }
            "abort_reload" => {
                let ver = case["version"].as_str().unwrap();
                reg.register_versioned(
                    module_id,
                    Box::new(DummyGenMod { tag: "a".into() }),
                    Some(ver),
                    None,
                )
                .unwrap();
                let res = reg.begin_reload(module_id, None).unwrap();
                let handle = res.handle.clone();
                reg.close_admissions(&res).unwrap();
                assert!(!reg.admissions_open(&handle));
                reg.abort_reload(res.clone());
                assert_eq!(
                    reg.admissions_open(&handle),
                    expected["admissions_open_after_abort"].as_bool().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    reg.current_generation_handle(module_id, None)
                        .unwrap()
                        .generation,
                    expected["generation_after_abort"].as_u64().unwrap(),
                    "{case_id}"
                );
                let successor = reg.begin_reload(module_id, None).unwrap();
                let error = reg.close_admissions(&res).unwrap_err();
                assert_eq!(
                    json!(error.wire_code()),
                    expected["expired_reservation_error"],
                    "{case_id}"
                );
                assert_eq!(
                    json!(reg.admissions_open(&successor.handle)),
                    expected["admissions_open_after_expired_reservation"],
                    "{case_id}"
                );
                reg.abort_reload(successor);
            }
            other => panic!("unknown action {other}"),
        }
    }
}

// ---------------------------------------------------------------------------
// 5. cancel_reason_and_clock.json
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_cancel_reason_and_clock_fixture() {
    let fixture = load_fixture("cancel_reason_and_clock.json");
    for case in fixture["test_cases"].as_array().unwrap() {
        let case_id = case["id"].as_str().unwrap();
        let expected = &case["expected"];
        match case["action"].as_str().unwrap() {
            "escalate_sequence" => {
                let tok = CancelToken::new();
                let mut observed = Vec::new();
                for r in case["reasons"].as_array().unwrap() {
                    tok.cancel_with_reason(
                        CancelReason::from_str_opt(r.as_str().unwrap()).unwrap(),
                    );
                    observed.push(tok.reason().unwrap().as_str());
                }
                let exp: Vec<&str> = expected["reasons_after_steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap())
                    .collect();
                assert_eq!(observed, exp, "{case_id}");
            }
            "parent_first_transition_over_cancelled_child" => {
                let parent = CancelToken::new();
                let child = parent.derive();
                child.cancel_with_reason(
                    CancelReason::from_str_opt(case["child_initial_reason"].as_str().unwrap())
                        .unwrap(),
                );
                parent.cancel_with_reason(
                    CancelReason::from_str_opt(case["parent_reason"].as_str().unwrap()).unwrap(),
                );
                assert_eq!(
                    parent.reason().map(CancelReason::as_str),
                    expected["parent_reason"].as_str(),
                    "{case_id}"
                );
                assert_eq!(
                    child.reason().map(CancelReason::as_str),
                    expected["child_reason"].as_str(),
                    "{case_id}"
                );
            }
            "derive_child_after_parent_cancel" => {
                let parent = CancelToken::new();
                parent.cancel_with_reason(
                    CancelReason::from_str_opt(case["parent_reason"].as_str().unwrap()).unwrap(),
                );
                let child = parent.derive();
                assert_eq!(
                    child.is_cancelled(),
                    expected["child_cancelled"].as_bool().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    child.reason().map(CancelReason::as_str),
                    expected["child_reason"].as_str(),
                    "{case_id}"
                );
            }
            "ancestor_reset_preserves_descendant" => {
                let parent = CancelToken::new();
                let child = parent.derive();
                let grandchild = child.derive();
                for reason in case["reasons"].as_array().unwrap() {
                    parent.cancel_with_reason(
                        CancelReason::from_str_opt(reason.as_str().unwrap()).unwrap(),
                    );
                }
                parent.reset();
                assert_eq!(
                    Some(parent.is_cancelled()),
                    expected["parent_cancelled"].as_bool(),
                    "{case_id}"
                );
                assert_eq!(
                    child.reason().map(CancelReason::as_str),
                    expected["existing_child_reason"].as_str(),
                    "{case_id}"
                );
                assert_eq!(
                    grandchild.reason().map(CancelReason::as_str),
                    expected["existing_grandchild_reason"].as_str(),
                    "{case_id}"
                );
                assert_eq!(
                    Some(parent.derive().is_cancelled()),
                    expected["new_child_cancelled"].as_bool(),
                    "{case_id}"
                );
            }
            "cancel_child_only" => {
                let parent = CancelToken::new();
                let child = parent.derive();
                child.cancel_with_reason(
                    CancelReason::from_str_opt(case["child_reason"].as_str().unwrap()).unwrap(),
                );
                assert_eq!(
                    parent.is_cancelled(),
                    expected["parent_cancelled"].as_bool().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    parent.reason().map(CancelReason::as_str),
                    expected["parent_reason"].as_str(),
                    "{case_id}"
                );
            }
            "deadline_race_errors" => {
                assert_eq!(
                    deadline_race_error_code(Some(CancelReason::EmergencyStop)),
                    expected["emergency_stop_error"].as_str().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    deadline_race_error_code(Some(CancelReason::HostShutdown)),
                    expected["host_shutdown_error"].as_str().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    deadline_race_error_code(Some(CancelReason::BudgetExceeded)),
                    expected["budget_exceeded_error"].as_str().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    deadline_race_error_code(Some(CancelReason::Timeout)),
                    expected["timeout_error"].as_str().unwrap(),
                    "{case_id}"
                );
            }
            "fake_clock_sleep_until" => {
                use apcore::Clock;
                let start = case["start_ms"].as_i64().unwrap();
                let deadline = case["deadline_ms"].as_i64().unwrap();
                let clk = Arc::new(FakeClock::new(start, None));
                let clk_wait = clk.clone();
                let waiter = tokio::spawn(async move {
                    clk_wait.sleep_until_ms(deadline).await;
                    clk_wait.monotonic_ms()
                });
                tokio::task::yield_now().await;
                clk.advance(deadline - start);
                let woke_at = waiter.await.unwrap();
                assert_eq!(
                    woke_at,
                    expected["woke_at_ms"].as_i64().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    clk.wall_utc_ms(),
                    expected["wall_utc_ms"].as_i64(),
                    "{case_id}"
                );
            }
            other => panic!("unknown action {other}"),
        }
    }
}

// ---------------------------------------------------------------------------
// 6. perception_pure_memory.json
// ---------------------------------------------------------------------------

#[test]
fn test_perception_pure_memory_fixture() {
    let fixture = load_fixture("perception_pure_memory.json");
    for case in fixture["test_cases"].as_array().unwrap() {
        let case_id = case["id"].as_str().unwrap();
        let expected = &case["expected"];
        match case["action"].as_str().unwrap() {
            "error_history_replay" => (), // Driven by test_observability_hardening_conformance.
            "error_history_evict" => {
                let clk = Arc::new(FakeClock::new(100, None));
                let hist = ErrorHistory::new(
                    case["max_entries"].as_u64().unwrap() as usize,
                    Some(clk.clone()),
                );
                let evs = case["events"].as_array().unwrap();
                for ev in evs {
                    let code = ev.as_str().unwrap();
                    clk.advance(10);
                    hist.record(code, "demo.mod", format!("msg {code}"), None);
                }
                let entries = hist.list_entries(None);
                assert_eq!(
                    entries.len() as u64,
                    expected["count"].as_u64().unwrap(),
                    "{case_id}"
                );
                let oldest = evs[0].as_str().unwrap();
                let evicted_oldest = !entries.iter().any(|e| e.error_code == oldest);
                assert_eq!(
                    evicted_oldest,
                    expected["evicted_oldest"].as_bool().unwrap(),
                    "{case_id}"
                );
            }
            "error_history_dedup" => {
                let clk = Arc::new(FakeClock::new(100, None));
                let hist = ErrorHistory::new(10, Some(clk.clone()));
                let err_code = case["error_code"].as_str().unwrap();
                let mod_id = case["module_id"].as_str().unwrap();
                for msg in case["messages"].as_array().unwrap() {
                    clk.advance(5);
                    hist.record(err_code, mod_id, msg.as_str().unwrap(), None);
                }
                let entries = hist.list_entries(None);
                assert_eq!(
                    entries.len() as u64,
                    expected["unique_entries"].as_u64().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    entries[0].count,
                    expected["top_count"].as_u64().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    entries[0].fingerprint,
                    expected["fingerprint"].as_str().unwrap(),
                    "{case_id}: fingerprint"
                );
            }
            "observe_outcomes" => {
                let collector = Arc::new(UsageCollector::new(60_000, None));
                let history = Arc::new(ErrorHistory::new(10, None));
                let usage_observer = UsageObserver::new(collector.clone());
                let history_observer = ErrorHistoryObserver::new(history.clone());
                for outcome in case["outcomes"].as_array().unwrap() {
                    let record = json!({"module_id": "demo.mod", "module_outcome": outcome});
                    usage_observer.observe(&record);
                    history_observer.observe(&record);
                }
                assert_eq!(
                    Some(collector.get_stats("demo.mod").error_count),
                    expected["non_ok_count"].as_u64(),
                    "{case_id}"
                );
                let entries = history.list_entries(None);
                assert_eq!(entries.len(), 1, "{case_id}");
                assert_eq!(
                    Some(entries[0].error_code.as_str()),
                    expected["history_error_code"].as_str(),
                    "{case_id}"
                );
            }
            "usage_fake_clock" => {
                let clock = Arc::new(FakeClock::new(100, None));
                let collector =
                    UsageCollector::new(case["window_ms"].as_i64().unwrap(), Some(clock.clone()));
                collector.record_call("demo.mod", false, 0.0);
                assert_eq!(
                    Some(collector.get_stats("demo.mod").call_count),
                    expected["calls_before_advance"].as_u64(),
                    "{case_id}"
                );
                clock.advance(case["advance_ms"].as_i64().unwrap());
                assert_eq!(
                    Some(collector.get_stats("demo.mod").call_count),
                    expected["calls_after_advance"].as_u64(),
                    "{case_id}"
                );
            }
            "alert_callback_isolation" => {
                let emitted = Arc::new(Mutex::new(Vec::new()));
                let emitted_cb = emitted.clone();
                let observer = ThresholdAlertObserver::new(
                    AlertThreshold {
                        error_rate_threshold: case["error_rate_threshold"].as_f64(),
                        latency_ms_threshold: case["latency_threshold_ms"].as_f64(),
                        min_samples: 1,
                        ..AlertThreshold::default()
                    },
                    4,
                    None,
                    Some(Arc::new(move |event| {
                        let metric = event.metric.as_str();
                        emitted_cb.lock().unwrap().push(metric);
                        assert_ne!(metric, "error_rate", "probe callback failed");
                    })),
                );
                observer.record_outcome("demo.mod", true, case["duration_ms"].as_f64().unwrap());
                let emitted = emitted.lock().unwrap();
                assert_eq!(
                    Some(emitted.contains(&"error_rate")),
                    expected["error_rate_delivered"].as_bool(),
                    "{case_id}"
                );
                assert_eq!(
                    Some(emitted.contains(&"latency_ms")),
                    expected["latency_delivered"].as_bool(),
                    "{case_id}"
                );
            }
            "usage_stats" => {
                let clk = Arc::new(FakeClock::new(0, None));
                let collector = UsageCollector::new(60_000, Some(clk.clone()));
                for outcome in case["outcomes"].as_array().unwrap() {
                    clk.advance(10);
                    collector.record_call("demo.mod", outcome.as_str().unwrap() == "error", 5.0);
                }
                let stats = collector.get_stats("demo.mod");
                assert_eq!(
                    stats.call_count,
                    expected["total_calls"].as_u64().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    stats.error_count,
                    expected["error_count"].as_u64().unwrap(),
                    "{case_id}"
                );
                assert_eq!(
                    stats.error_rate >= 0.3,
                    expected["error_rate_ge_0_3"].as_bool().unwrap(),
                    "{case_id}"
                );
            }
            "alert_breach" | "alert_hysteresis" => {
                let clk = Arc::new(FakeClock::new(0, None));
                let fired = Arc::new(Mutex::new(Vec::<AlertEvent>::new()));
                let fired_cb = fired.clone();
                let thr = AlertThreshold {
                    error_rate_threshold: case["error_rate_threshold"].as_f64(),
                    clear_threshold: case.get("clear_threshold").and_then(Value::as_f64),
                    latency_ms_threshold: None,
                    min_samples: case["min_calls"].as_u64().unwrap() as usize,
                    hysteresis_ratio: 0.8,
                };
                let mw = ThresholdAlertObserver::new(
                    thr,
                    100,
                    Some(clk.clone()),
                    Some(Arc::new(move |ev| {
                        fired_cb.lock().unwrap().push(ev);
                    })),
                );
                for outcome in case["outcomes"].as_array().unwrap() {
                    clk.advance(5);
                    mw.record_outcome("demo.mod", outcome.as_str().unwrap() == "error", 1.0);
                }
                let evs = fired.lock().unwrap();
                let firing_evs: Vec<&AlertEvent> = evs
                    .iter()
                    .filter(|e| e.state.as_str() == "firing")
                    .collect();
                assert_eq!(
                    firing_evs.len() as u64,
                    expected["alerts_fired"].as_u64().unwrap(),
                    "{case_id}"
                );
                if let Some(metric) = expected.get("alert_metric").and_then(Value::as_str) {
                    assert_eq!(firing_evs[0].metric.as_str(), metric, "{case_id}");
                }
            }
            "alert_recover_and_refire" => {
                let clk = Arc::new(FakeClock::new(0, None));
                let fired = Arc::new(Mutex::new(Vec::<AlertEvent>::new()));
                let fired_cb = fired.clone();
                let thr = AlertThreshold {
                    error_rate_threshold: case["error_rate_threshold"].as_f64(),
                    clear_threshold: case.get("clear_threshold").and_then(Value::as_f64),
                    latency_ms_threshold: None,
                    min_samples: case["min_calls"].as_u64().unwrap() as usize,
                    hysteresis_ratio: 0.8,
                };
                let mw = ThresholdAlertObserver::new(
                    thr,
                    4,
                    Some(clk.clone()),
                    Some(Arc::new(move |ev| {
                        fired_cb.lock().unwrap().push(ev);
                    })),
                );
                for is_err in [true, true, false, false, false, false, true, true] {
                    clk.advance(5);
                    mw.record_outcome("demo.mod", is_err, 1.0);
                }
                let evs = fired.lock().unwrap();
                let firing_count =
                    evs.iter().filter(|e| e.state.as_str() == "firing").count() as u64;
                assert_eq!(
                    firing_count,
                    expected["alerts_fired"].as_u64().unwrap(),
                    "{case_id}"
                );
            }
            other => panic!("unknown action {other}"),
        }
    }
}

// ---------------------------------------------------------------------------
// 7. Governed public paths & Codex review hardening assertions
// ---------------------------------------------------------------------------

struct StreamDemoMod {
    started: Arc<AtomicBool>,
    output_schema: Value,
    empty: bool,
    native: bool,
}

#[async_trait]
impl Module for StreamDemoMod {
    fn description(&self) -> &'static str {
        "Streaming demo module"
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        self.output_schema.clone()
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        self.started.store(true, Ordering::SeqCst);
        Ok(json!({"part": 1}))
    }
    fn as_streaming(&self) -> Option<&dyn apcore::StreamingModule> {
        self.native.then_some(self)
    }
}

impl apcore::StreamingModule for StreamDemoMod {
    fn stream_typed(&self, _inputs: Value, _ctx: &Context<Value>) -> apcore::ChunkStream {
        self.started.store(true, Ordering::SeqCst);
        let chunks = if self.empty {
            vec![]
        } else {
            vec![json!({"part": 1}), json!({"part": 2})]
        };
        Box::pin(futures_util::stream::iter(chunks.into_iter().map(Ok)))
    }
}

#[tokio::test]
async fn test_governed_stream_preserves_module_stream_hook() {
    use futures_util::StreamExt;

    struct UntypedStream;

    #[async_trait]
    impl Module for UntypedStream {
        fn description(&self) -> &'static str {
            "Module with a legacy stream hook"
        }

        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }

        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, ModuleError> {
            panic!("streaming entry must use Module::stream")
        }

        fn stream(&self, _inputs: Value, _ctx: &Context<Value>) -> Option<apcore::ChunkStream> {
            Some(Box::pin(futures_util::stream::iter([
                Ok(json!({"part": 1})),
                Ok(json!({"part": 2})),
            ])))
        }
    }

    let registry = Registry::new();
    registry
        .register_versioned("demo.untyped_stream", Box::new(UntypedStream), None, None)
        .unwrap();
    let mut config = GovernedConfig::default();
    config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let executor = Executor::in_memory_governed(registry, config);
    let chunks: Vec<_> = executor
        .stream("demo.untyped_stream", json!({}), None, None)
        .collect()
        .await;
    let values = chunks.into_iter().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(values, [json!({"part": 1}), json!({"part": 2})]);
}

#[tokio::test]
async fn test_governed_stream_receipt_reports_validation_and_after_outcomes() {
    use apcore::{StreamEndReason, StreamFailureDisposition, StreamSkipReason, StreamStepOutcome};
    use futures_util::StreamExt;

    #[derive(Debug)]
    struct PanickingObserver {
        audit: Arc<InMemoryAuditSink>,
        observed: Arc<AtomicUsize>,
    }
    impl OutcomeObserver for PanickingObserver {
        fn observe(&self, redacted_outcome: &Value) {
            assert_eq!(
                self.audit.records().last().unwrap().phase,
                AuditPhase::Outcome
            );
            if redacted_outcome["error_code"].is_null() {
                self.observed.fetch_add(1, Ordering::SeqCst);
                panic!("observer failed");
            }
        }
    }

    for (valid, empty) in [(true, false), (false, false), (true, true)] {
        let registry = Registry::new();
        registry
            .register_versioned(
                "demo.stream",
                Box::new(StreamDemoMod {
                    started: Arc::new(AtomicBool::new(false)),
                    output_schema: json!({"type": "object", "properties": {"part": {
                        "type": if valid { "integer" } else { "string" },
                    }}}),
                    empty,
                    native: true,
                }),
                Some("1.0.0"),
                None,
            )
            .unwrap();
        let audit = Arc::new(InMemoryAuditSink::default());
        let mut config = GovernedConfig::default();
        config.audit_sink = Some(audit.clone());
        config.authorizer = Some(Arc::new(AllowAllAuthorizer));
        let executor = Executor::in_memory_governed(registry, config);
        let after_calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&after_calls);
        executor.add_outcome_observer(Arc::new(PanickingObserver {
            audit: Arc::clone(&audit),
            observed,
        }));

        let (mut chunks, completion) =
            executor.stream_with_completion("demo.stream", json!({}), None, None);
        if valid {
            if !empty {
                assert_eq!(chunks.next().await.unwrap().unwrap(), json!({"part": 1}));
                assert_eq!(chunks.next().await.unwrap().unwrap(), json!({"part": 2}));
            }
            assert!(chunks.next().await.is_none());
        } else {
            // A governed stream validates each native chunk against the output
            // schema before delivering it, so an invalid chunk never becomes
            // visible (`conformance/fixtures/stream_completion.json` governs
            // this for `invalid_native_output_remains_visible`).
            assert_eq!(
                chunks.next().await.unwrap().unwrap_err().code,
                ErrorCode::SchemaValidationError
            );
            assert!(chunks.next().await.is_none());
        }

        let receipt = completion.await;
        if valid {
            assert_eq!(
                receipt.output,
                Some(if empty { json!({}) } else { json!({"part": 2}) })
            );
        } else {
            // The rejected chunk is merged into the receipt before the stream
            // aborts, so the receipt names the partial output that failed
            // validation rather than claiming nothing was produced.
            assert_eq!(receipt.output, Some(json!({"part": 1})));
        }
        if valid {
            assert_eq!(receipt.reason, StreamEndReason::Completed);
            assert_eq!(receipt.output_validation, StreamStepOutcome::Passed);
            assert_eq!(
                receipt.middleware_after,
                StreamStepOutcome::Failed {
                    disposition: StreamFailureDisposition::Ignored
                }
            );
            assert_eq!(after_calls.load(Ordering::SeqCst), 1);
        } else {
            assert_eq!(receipt.reason, StreamEndReason::Failed);
            assert_eq!(
                receipt.output_validation,
                StreamStepOutcome::Failed {
                    disposition: StreamFailureDisposition::Unhandled
                }
            );
            assert_eq!(
                receipt.middleware_after,
                StreamStepOutcome::Skipped {
                    reason: StreamSkipReason::NotReached
                }
            );
            assert_eq!(after_calls.load(Ordering::SeqCst), 0);
        }
    }
}

#[tokio::test]
async fn test_governed_stream_fallback_delivers_only_after_validation_and_audit() {
    use apcore::{StreamFailureDisposition, StreamStepOutcome};
    use futures_util::StreamExt;

    for (valid, audit_ack, error_code) in [
        (true, true, None),
        (false, true, Some("SCHEMA_VALIDATION_ERROR")),
        (true, false, Some("AUDIT_POST_COMMIT_FAILED")),
    ] {
        let registry = Registry::new();
        registry
            .register_versioned(
                "demo.fallback",
                Box::new(StreamDemoMod {
                    started: Arc::new(AtomicBool::new(false)),
                    output_schema: json!({"type": "object", "properties": {"part": {
                        "type": if valid { "integer" } else { "string" },
                    }}}),
                    empty: false,
                    native: false,
                }),
                Some("1.0.0"),
                None,
            )
            .unwrap();
        let recorded = Arc::new(Mutex::new(vec![]));
        let mut config = GovernedConfig::default();
        config.authorizer = Some(Arc::new(AllowAllAuthorizer));
        config.audit_sink = Some(Arc::new(SpySink {
            intent_ack: true,
            outcome_ack: audit_ack,
            order_log: Arc::new(Mutex::new(vec![])),
            recorded: Arc::clone(&recorded),
        }));
        let executor = Executor::in_memory_governed(registry, config);
        let (mut chunks, completion) =
            executor.stream_with_completion("demo.fallback", json!({}), None, None);
        let first = chunks.next().await.unwrap();
        assert_eq!(
            recorded.lock().unwrap().last().unwrap().phase,
            AuditPhase::Outcome
        );
        if let Some(code) = error_code {
            assert_eq!(first.unwrap_err().wire_code(), code);
        } else {
            assert_eq!(first.unwrap(), json!({"part": 1}));
        }
        assert!(chunks.next().await.is_none());
        let receipt = completion.await;
        assert_eq!(
            receipt.output,
            error_code.is_none().then(|| json!({"part": 1}))
        );
        assert_eq!(
            receipt.output_validation,
            if valid {
                StreamStepOutcome::Passed
            } else {
                StreamStepOutcome::Failed {
                    disposition: StreamFailureDisposition::Unhandled,
                }
            }
        );
    }
}

#[tokio::test]
async fn test_governed_stream_observer_timeout_or_cancellation_cannot_change_the_audited_result() {
    use apcore::{StreamEndReason, StreamFailureDisposition, StreamStepOutcome};
    use futures_util::StreamExt;

    #[derive(Debug)]
    struct CancelOrTimeoutObserver {
        audit: Arc<InMemoryAuditSink>,
        token: CancelToken,
        clock: Arc<FakeClock>,
        cancel: bool,
    }
    impl OutcomeObserver for CancelOrTimeoutObserver {
        fn observe(&self, _redacted_outcome: &Value) {
            assert_eq!(
                self.audit.records().last().unwrap().phase,
                AuditPhase::Outcome
            );
            if self.cancel {
                self.token.cancel();
            } else {
                self.clock.advance(1000);
            }
            panic!("observer failed after audit settlement");
        }
    }

    for (native, cancel) in [(true, true), (true, false), (false, true), (false, false)] {
        let registry = Registry::new();
        registry
            .register_versioned(
                "demo.observed",
                Box::new(StreamDemoMod {
                    started: Arc::new(AtomicBool::new(false)),
                    output_schema: json!({"type": "object"}),
                    empty: false,
                    native,
                }),
                Some("1.0.0"),
                None,
            )
            .unwrap();
        let audit = Arc::new(InMemoryAuditSink::default());
        let clock = Arc::new(FakeClock::new(0, None));
        let mut config = GovernedConfig::default();
        config.authorizer = Some(Arc::new(AllowAllAuthorizer));
        config.audit_sink = Some(audit.clone());
        config.clock = Some(clock.clone());
        let executor = Executor::in_memory_governed(registry, config);
        let token = CancelToken::new();
        executor.add_outcome_observer(Arc::new(CancelOrTimeoutObserver {
            audit: Arc::clone(&audit),
            token: token.clone(),
            clock: Arc::clone(&clock),
            cancel,
        }));
        let mut context = Context::anonymous();
        context.cancel_token = Some(token.clone());
        context.global_deadline = Some(1.0);
        let (mut chunks, completion) =
            executor.stream_with_completion("demo.observed", json!({}), Some(&context), None);
        if native {
            assert_eq!(chunks.next().await.unwrap().unwrap(), json!({"part": 1}));
            assert_eq!(chunks.next().await.unwrap().unwrap(), json!({"part": 2}));
        }
        let next = chunks.next().await;
        if native {
            assert!(next.is_none());
        } else {
            assert_eq!(next.unwrap().unwrap(), json!({"part": 1}));
            assert!(chunks.next().await.is_none());
        }
        let receipt = completion.await;
        assert_eq!(receipt.reason, StreamEndReason::Completed);
        assert_eq!(
            receipt.output,
            Some(json!({"part": if native { 2 } else { 1 }}))
        );
        assert_eq!(
            receipt.middleware_after,
            StreamStepOutcome::Failed {
                disposition: StreamFailureDisposition::Ignored
            }
        );
    }
}

#[tokio::test]
async fn test_governed_stream_receipt_preserves_native_cancel_and_timeout_reasons() {
    use apcore::{StreamEndReason, StreamSkipReason, StreamStepOutcome};
    use futures_util::StreamExt;

    for (cancel, expected) in [
        (true, StreamEndReason::Cancelled),
        (false, StreamEndReason::TimedOut),
    ] {
        let registry = Registry::new();
        registry
            .register_versioned(
                "demo.interrupted",
                Box::new(StreamDemoMod {
                    started: Arc::new(AtomicBool::new(false)),
                    output_schema: json!({"type": "object"}),
                    empty: false,
                    native: true,
                }),
                Some("1.0.0"),
                None,
            )
            .unwrap();
        let clock = Arc::new(FakeClock::new(0, None));
        let mut config = GovernedConfig::default();
        config.authorizer = Some(Arc::new(AllowAllAuthorizer));
        config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
        config.clock = Some(clock.clone());
        let executor = Executor::in_memory_governed(registry, config);
        let token = CancelToken::new();
        let mut context = Context::anonymous();
        context.cancel_token = Some(token.clone());
        context.global_deadline = Some(1.0);
        let (mut chunks, completion) =
            executor.stream_with_completion("demo.interrupted", json!({}), Some(&context), None);
        assert_eq!(chunks.next().await.unwrap().unwrap(), json!({"part": 1}));
        if cancel {
            token.cancel();
        } else {
            clock.advance(1000);
        }
        assert!(chunks.next().await.unwrap().is_err());
        let receipt = completion.await;
        assert_eq!(receipt.reason, expected);
        assert_eq!(receipt.output, None);
        assert_eq!(
            receipt.output_validation,
            StreamStepOutcome::Skipped {
                reason: StreamSkipReason::NotReached
            }
        );
    }
}

struct BadOutputMod;

#[async_trait]
impl Module for BadOutputMod {
    fn description(&self) -> &'static str {
        "Invalid output schema module"
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object", "properties": {"count": {"type": "integer"}}, "required": ["count"]})
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"count": "not-an-int"}))
    }
}

struct PendingMod;

#[async_trait]
impl Module for PendingMod {
    fn description(&self) -> &'static str {
        "Pending approval module"
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            requires_approval: true,
            ..ModuleAnnotations::default()
        }
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"ok": true}))
    }
}

struct SlowClockMod {
    clock: Arc<FakeClock>,
}

#[async_trait]
impl Module for SlowClockMod {
    fn description(&self) -> &'static str {
        "Slow clock module"
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        use apcore::Clock;
        self.clock.sleep_until_ms(5000).await;
        Ok(json!({"ok": true}))
    }
}

#[tokio::test]
async fn test_governed_public_paths_and_hardening() {
    use futures_util::StreamExt;

    // 1. Streaming + stream_with_completion routed through Authorizer & AuditSink
    let reg = Arc::new(Registry::new());
    let started = Arc::new(AtomicBool::new(false));
    reg.register_versioned(
        "demo.stream",
        Box::new(StreamDemoMod {
            started: started.clone(),
            output_schema: json!({"type": "object"}),
            empty: false,
            native: true,
        }),
        Some("1.0.0"),
        None,
    )
    .unwrap();

    let deny_sink = Arc::new(InMemoryAuditSink::default());
    let mut deny_gov = GovernedConfig::default();
    deny_gov.authorizer = Some(Arc::new(CallbackAuthorizer::new(|_req| async {
        Ok(AccessDecision::deny("no"))
    })));
    deny_gov.audit_sink = Some(deny_sink.clone());
    let deny_exe = Executor::in_memory_governed(reg.clone(), deny_gov);
    let mut s = deny_exe.stream("demo.stream", json!({}), Some(&Context::anonymous()), None);
    let first = s.next().await.unwrap();
    assert!(first.is_err());
    assert!(!started.load(Ordering::SeqCst));
    assert!(deny_sink
        .records()
        .iter()
        .any(|r| r.phase == AuditPhase::Outcome
            && r.outcome == apcore::AuditOutcome::Denied
            && r.auth_phase == Some(AuthorizationPhase::PreExecute)));

    let allow_sink = Arc::new(InMemoryAuditSink::default());
    let mut allow_gov = GovernedConfig::default();
    allow_gov.authorizer = Some(Arc::new(AllowAllAuthorizer));
    allow_gov.audit_sink = Some(allow_sink.clone());
    let allow_exe = Executor::in_memory_governed(reg.clone(), allow_gov);
    let (mut chunks, completion_handle) = allow_exe.stream_with_completion(
        "demo.stream",
        json!({}),
        Some(&Context::anonymous()),
        None,
    );
    let mut collected = Vec::new();
    while let Some(item) = chunks.next().await {
        collected.push(item.unwrap());
    }
    let completion = completion_handle.await;
    assert_eq!(collected.len(), 2);
    assert_eq!(completion.reason, apcore::StreamEndReason::Completed);
    assert_eq!(
        completion.output_validation,
        apcore::StreamStepOutcome::Passed
    );
    assert_eq!(
        completion.middleware_after,
        apcore::StreamStepOutcome::Passed
    );
    assert_eq!(
        allow_sink
            .records()
            .iter()
            .filter(|r| r.phase == AuditPhase::Outcome && r.outcome == apcore::AuditOutcome::Ok)
            .count(),
        1
    );

    // 2. Phase 2 allow_conditional rejected with POLICY_EVALUATION_ERROR before MODULE_DISABLED
    let reg2 = Arc::new(Registry::new());
    reg2.register_versioned("demo.cond", Box::new(PendingMod), Some("1.0.0"), None)
        .unwrap();
    reg2.disable("demo.cond").unwrap();
    let mut cond_gov = GovernedConfig::default();
    cond_gov.authorizer = Some(Arc::new(CallbackAuthorizer::new(|_req| async {
        Ok(AccessDecision::new(DecisionVerdict::AllowConditional))
    })));
    cond_gov.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let cond_exe = Executor::in_memory_governed(reg2, cond_gov);
    let err = cond_exe
        .call("demo.cond", json!({}), Some(&Context::anonymous()), None)
        .await
        .unwrap_err();
    assert_eq!(err.wire_code(), "POLICY_EVALUATION_ERROR");

    // 3. Step 10 output schema validation preserves ExecutionState::Executed
    let reg3 = Arc::new(Registry::new());
    reg3.register_versioned("demo.out", Box::new(BadOutputMod), Some("1.0.0"), None)
        .unwrap();
    let out_sink = Arc::new(InMemoryAuditSink::default());
    let mut out_gov = GovernedConfig::default();
    out_gov.authorizer = Some(Arc::new(AllowAllAuthorizer));
    out_gov.audit_sink = Some(out_sink.clone());
    let out_exe = Executor::in_memory_governed(reg3, out_gov);
    let out_err = out_exe
        .call("demo.out", json!({}), Some(&Context::anonymous()), None)
        .await
        .unwrap_err();
    assert_eq!(out_err.wire_code(), "SCHEMA_VALIDATION_ERROR");
    assert_eq!(out_err.details["errors"][0]["path"], "/count");
    assert_eq!(out_err.details["errors"][0]["keyword"], "type");
    let outcome_rec = out_sink
        .records()
        .into_iter()
        .find(|r| r.phase == AuditPhase::Outcome)
        .unwrap();
    assert_eq!(
        outcome_rec.execution_state,
        apcore::ExecutionState::Executed
    );

    // 4. Sanitized ApprovalPending + 9-field binding persisted + empty _approval_token rejected
    let reg4 = Arc::new(Registry::new());
    reg4.register_versioned("demo.pend", Box::new(PendingMod), Some("1.0.0"), None)
        .unwrap();
    let pend_handler = Arc::new(InMemoryApprovalHandler::new("pending"));
    let pend_sink = Arc::new(InMemoryAuditSink::default());
    let mut pend_gov = GovernedConfig::default();
    pend_gov.authorizer = Some(Arc::new(AllowAllAuthorizer));
    pend_gov.audit_sink = Some(pend_sink.clone());
    pend_gov.audit_failure_policy = AuditFailurePolicy::FailOpen;
    pend_gov.approval_handler = Some(pend_handler.clone());
    let pend_exe = Executor::in_memory_governed(reg4, pend_gov);
    let pend_err = pend_exe
        .call("demo.pend", json!({}), Some(&Context::anonymous()), None)
        .await
        .unwrap_err();
    assert_eq!(pend_err.wire_code(), "APPROVAL_PENDING");
    assert!(!pend_err.details.contains_key("approval_id"));
    assert!(pend_handler.last_issued_credential().is_some());
    assert!(pend_sink
        .records()
        .iter()
        .any(|r| r.phase == AuditPhase::Outcome
            && r.outcome == apcore::AuditOutcome::Error
            && r.error_code.as_deref() == Some("APPROVAL_PENDING")));

    let empty_tok_err = pend_exe
        .call(
            "demo.pend",
            json!({"_approval_token": ""}),
            Some(&Context::anonymous()),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(empty_tok_err.wire_code(), "GENERAL_INVALID_INPUT");

    // 5. Out-of-safe-range canonical integer rejected with POLICY_EVALUATION_ERROR
    let huge = json!({"n": 9_007_199_254_740_993_i64});
    assert_eq!(
        canonical_args_digest(&huge).unwrap_err().wire_code(),
        "POLICY_EVALUATION_ERROR"
    );

    // 6. Unregister + re-register monotonically increments generation & SHA-256 fingerprint
    let reg6 = Arc::new(Registry::new());
    reg6.register_versioned("demo.regen", Box::new(PendingMod), Some("1.0.0"), None)
        .unwrap();
    let g1 = reg6
        .current_generation_handle("demo.regen", None)
        .unwrap()
        .generation;
    reg6.unregister("demo.regen").unwrap();
    reg6.register_versioned("demo.regen", Box::new(PendingMod), Some("1.0.0"), None)
        .unwrap();
    let g2 = reg6
        .current_generation_handle("demo.regen", None)
        .unwrap()
        .generation;
    assert!(g2 > g1);

    let hist = ErrorHistory::new(10, Some(Arc::new(FakeClock::new(100, None))));
    let entry = hist.record(
        "ERR_CODE",
        "demo.mod",
        "Failed for 12345 at 2026-01-01T00:00:00Z",
        None,
    );
    assert_eq!(entry.fingerprint.len(), 64);
    assert!(entry.fingerprint.chars().all(|c| c.is_ascii_hexdigit()));

    // 7. governance_state + FakeClock global_deadline enforcement
    let clk = Arc::new(FakeClock::new(1000, None));
    let reg7 = Arc::new(Registry::new());
    reg7.register_versioned(
        "demo.slow",
        Box::new(SlowClockMod { clock: clk.clone() }),
        Some("1.0.0"),
        None,
    )
    .unwrap();
    let mut slow_gov = GovernedConfig::default();
    slow_gov.authorizer = Some(Arc::new(AllowAllAuthorizer));
    slow_gov.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    slow_gov.clock = Some(clk.clone());
    let slow_exe = Executor::in_memory_governed(reg7, slow_gov);
    let gs = slow_exe.governance_state();
    assert!(gs.governed_assembly);
    assert!(gs.builtin_acl_gate_wired);
    assert!(gs.acl_configured);
    assert!(gs.builtin_approval_gate_wired);
    assert!(gs.policy_strict);

    let mut ctx = Context::anonymous().with_clock(clk.clone());
    ctx.global_deadline = Some(2.0);
    let clk_adv = clk.clone();
    let advancer = tokio::spawn(async move {
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        clk_adv.advance(1500);
    });
    let timeout_err = slow_exe
        .call("demo.slow", json!({}), Some(&ctx), None)
        .await
        .unwrap_err();
    advancer.await.unwrap();
    assert_eq!(timeout_err.wire_code(), "MODULE_TIMEOUT");

    // 8. Public list_callable(), CallBudget, expired deadline, and StreamCompletion audit metadata
    #[allow(clippy::items_after_statements)]
    struct SensitiveStreamMod {
        runs: Arc<AtomicUsize>,
    }
    #[allow(clippy::items_after_statements)]
    #[async_trait]
    impl Module for SensitiveStreamMod {
        fn description(&self) -> &str {
            "Public sensitive stream test module"
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": {
                    "secret": {"type": "string", "x-sensitive": true},
                    "ok": {"type": "boolean"}
                }
            })
        }
        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, ModuleError> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"secret": "top-secret", "ok": true}))
        }
    }

    let runs = Arc::new(AtomicUsize::new(0));
    let reg8 = Arc::new(Registry::new());
    reg8.register_versioned(
        "demo.pub",
        Box::new(SensitiveStreamMod { runs: runs.clone() }),
        Some("1.0.0"),
        None,
    )
    .unwrap();
    let sink8 = Arc::new(InMemoryAuditSink::default());
    let mut gov8 = GovernedConfig::default();
    gov8.authorizer = Some(Arc::new(AllowAllAuthorizer));
    gov8.audit_sink = Some(sink8.clone());
    let exe8 = Executor::in_memory_governed(reg8, gov8);

    let page = exe8
        .list_callable(
            Some(&Context::anonymous()),
            apcore::CapabilityQuery::default(),
        )
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].module_id, "demo.pub");

    // CallBudget(max_calls=1) enforced on governed path
    let budget =
        Arc::new(apcore::CallBudget::new(Some(1), None, std::collections::HashMap::new()).unwrap());
    let budget_ctx = Context::anonymous().with_budget(Some(budget));
    assert!(exe8
        .call("demo.pub", json!({}), Some(&budget_ctx), None)
        .await
        .is_ok());
    let over = exe8
        .call("demo.pub", json!({}), Some(&budget_ctx), None)
        .await
        .unwrap_err();
    assert_eq!(over.wire_code(), "CALL_BUDGET_EXCEEDED");

    // Expired deadline blocks BEFORE dispatch
    let before_runs = runs.load(Ordering::SeqCst);
    let exp_clk = Arc::new(FakeClock::new(5000, Some(5000)));
    let mut exp_ctx = Context::anonymous().with_clock(exp_clk);
    exp_ctx.global_deadline = Some(1.0);
    let exp_err = exe8
        .call("demo.pub", json!({}), Some(&exp_ctx), None)
        .await
        .unwrap_err();
    assert_eq!(exp_err.wire_code(), "MODULE_TIMEOUT");
    assert_eq!(runs.load(Ordering::SeqCst), before_runs);

    // StreamCompletion carries execution_state + audit_status + x-sensitive redaction
    let (mut chunks, completion_handle) =
        exe8.stream_with_completion("demo.pub", json!({}), Some(&Context::anonymous()), None);
    let mut collected = Vec::new();
    while let Some(item) = futures_util::StreamExt::next(&mut chunks).await {
        collected.push(item.unwrap());
    }
    let comp = completion_handle.await;
    assert_eq!(collected, vec![json!({"secret": "top-secret", "ok": true})]);
    assert_eq!(comp.execution_state, Some(apcore::ExecutionState::Executed));
    assert_eq!(comp.executed, Some(true));
    assert_eq!(comp.audit_status, Some(apcore::AuditStatus::Recorded));
    assert!(comp.attempt_id.is_some());
    let last_outcome = sink8
        .records()
        .into_iter()
        .rev()
        .find(|r| r.phase == AuditPhase::Outcome)
        .unwrap();
    assert_eq!(
        last_outcome.redacted_output.as_ref().unwrap()["secret"],
        json!("***REDACTED***")
    );
}

#[tokio::test]
async fn governed_usage_timing_isolates_siblings_while_audit_settles() {
    struct TimedModule {
        clock: Arc<FakeClock>,
        duration_ms: i64,
    }

    #[async_trait]
    impl Module for TimedModule {
        fn description(&self) -> &str {
            "Advance the execution clock"
        }

        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }

        async fn execute(
            &self,
            _inputs: Value,
            _context: &Context<Value>,
        ) -> Result<Value, ModuleError> {
            self.clock.advance(self.duration_ms);
            Ok(json!({}))
        }
    }

    #[derive(Debug, Default)]
    struct BlockingAuditSink {
        settling: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    #[async_trait]
    impl AuditSink for BlockingAuditSink {
        async fn record(&self, entry: AuditRecord) -> Result<AuditAck, ModuleError> {
            if entry.phase == AuditPhase::Outcome && entry.module_id == "probe.first" {
                self.settling.notify_one();
                self.release.notified().await;
            }
            Ok(AuditAck {
                acknowledged: true,
                record_id: Some(entry.audit_id),
                error: None,
            })
        }
    }

    let clock = Arc::new(FakeClock::new(0, None));
    let registry = Arc::new(Registry::new());
    for (id, duration_ms) in [("probe.first", 13), ("probe.second", 5)] {
        registry
            .register_versioned(
                id,
                Box::new(TimedModule {
                    clock: clock.clone(),
                    duration_ms,
                }),
                None,
                None,
            )
            .unwrap();
    }
    let usage = Arc::new(UsageCollector::new(60_000, Some(clock.clone())));
    let sink = Arc::new(BlockingAuditSink::default());
    let mut governed = GovernedConfig::default();
    governed.authorizer = Some(Arc::new(AllowAllAuthorizer));
    governed.audit_sink = Some(sink.clone());
    governed.clock = Some(clock.clone());
    let executor = Executor::in_memory_governed(registry, governed);
    executor.add_outcome_observer(Arc::new(UsageObserver::new(usage.clone())));
    let parent = Context::anonymous();
    let first = executor.call("probe.first", json!({}), Some(&parent), None);
    let sibling = async {
        sink.settling.notified().await;
        let result = executor
            .call("probe.second", json!({}), Some(&parent), None)
            .await;
        sink.release.notify_one();
        result
    };
    let (first, second) = Box::pin(tokio::time::timeout(
        std::time::Duration::from_secs(2),
        async { tokio::join!(first, sibling) },
    ))
    .await
    .unwrap();
    first.unwrap();
    second.unwrap();
    assert_eq!(usage.get_stats("probe.first").avg_duration_ms, 13.0);
    assert_eq!(usage.get_stats("probe.second").avg_duration_ms, 5.0);
    assert!(!parent
        .data
        .read()
        .contains_key("_apcore.governed.duration_ms"));

    for (setting, origin, code) in [
        (
            "executor.max_module_repeat",
            "probe.second",
            "CALL_FREQUENCY_EXCEEDED",
        ),
        (
            "executor.max_call_depth",
            "probe.parent",
            "CALL_DEPTH_EXCEEDED",
        ),
    ] {
        executor.update_setting(setting, &json!(1)).unwrap();
        let nested = parent.child(origin);
        let validation = executor
            .validate("probe.second", &json!({}), Some(&nested))
            .await
            .unwrap();
        assert!(!validation.valid);
        assert!(validation.checks.iter().any(|check| check
            .error
            .as_ref()
            .is_some_and(|error| error["code"] == code)));
        let rejection = executor
            .call("probe.second", json!({}), Some(&nested), None)
            .await
            .unwrap_err();
        assert_eq!(rejection.wire_code(), code);
    }
    assert_eq!(usage.get_stats("probe.second").call_count, 1);
}
