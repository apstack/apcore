// Checkpoint A blocking verification tests (Rust):
// 1. Same UnitOfWork: async scoped borrow guard, cancellation, seal+wait, unique Box<dyn UnitOfWork> take,
//    validation rollback visible as 0 writes on second connection, compile-time commit/rollback exclusivity.
// 2. Approval Audit Gate: non-redeemable until ACK, idempotent coordinator recovery.
// 3. Approval Scope: 5-field mismatch rejection, set order invariance, revocation_epoch bump.
// 4. Compound Failure: ok + commit unknown + post_commit_failed -> AUDIT_POST_COMMIT_FAILED + reconcile + retryable=false.
// 5. IV-20: InMemoryAuditSink::try_new(true, Some(0)) rejected at construction; capacity 1 keeps latest.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use apcore::{
    resolve_invocation_outcome, ApprovalAuditCoordinator, ApprovalBinding, ApprovalDecisionState,
    ApprovalScope, AuditPhase, AuditRecord, AuditSink, AuditStatus, AuthorityScope, CommitResult,
    CommitResultState, CommitState, ExecutionState, InMemoryAuditSink, InjectKey, InvocationStatus,
    ModuleOutcome, RecoveryAction, ResolveOutcomeInput, RollbackResult, RollbackResultState,
    ScopedApprovalBinding, ScopedApprovalStore, ScopedBorrowGuard, ScopedViewClosedError,
    UnitOfWork,
};
use async_trait::async_trait;
use tokio::sync::Notify;

#[derive(Debug, Default)]
struct MockDb {
    committed: Mutex<Vec<String>>,
}

impl MockDb {
    fn query_from_second_connection(&self) -> Vec<String> {
        self.committed.lock().unwrap().clone()
    }
}

/// Scoped business view injected into module — exposes ONLY `stage_write`,
/// NEVER `commit`, `rollback`, or `close`.
#[derive(Debug)]
struct ScopedRepoView {
    staged: Arc<Mutex<Vec<String>>>,
    guard: ScopedBorrowGuard,
}

impl ScopedRepoView {
    async fn stage_write_async(
        &self,
        item: String,
        hold_gate: Option<(Arc<Notify>, Arc<Notify>)>,
    ) -> Result<(), ScopedViewClosedError> {
        let _token = self.guard.try_borrow()?;
        if let Some((entered, release)) = hold_gate {
            entered.notify_one();
            release.notified().await;
        }
        self.staged.lock().unwrap().push(item);
        Ok(())
    }
}

#[derive(Debug)]
struct TestUnitOfWork {
    db: Arc<MockDb>,
    staged: Arc<Mutex<Vec<String>>>,
    guard: ScopedBorrowGuard,
    view: Arc<ScopedRepoView>,
}

impl TestUnitOfWork {
    fn new(db: Arc<MockDb>) -> Self {
        let staged = Arc::new(Mutex::new(Vec::new()));
        let guard = ScopedBorrowGuard::new();
        let view = Arc::new(ScopedRepoView {
            staged: Arc::clone(&staged),
            guard: guard.clone(),
        });
        Self {
            db,
            staged,
            guard,
            view,
        }
    }
}

#[async_trait]
impl UnitOfWork for TestUnitOfWork {
    fn value(&self) -> Arc<dyn Any + Send + Sync> {
        Arc::clone(&self.view) as Arc<dyn Any + Send + Sync>
    }

    async fn commit(self: Box<Self>) -> CommitResult {
        self.guard.seal_and_wait().await;
        let items = std::mem::take(&mut *self.staged.lock().unwrap());
        self.db.committed.lock().unwrap().extend(items);
        CommitResult {
            state: CommitResultState::Committed,
            diagnostic: None,
        }
    }

    async fn rollback(self: Box<Self>) -> RollbackResult {
        self.guard.seal_and_wait().await;
        self.staged.lock().unwrap().clear();
        RollbackResult {
            state: RollbackResultState::RolledBack,
            diagnostic: None,
        }
    }
}

#[tokio::test]
async fn checkpoint_a1_rust_async_borrow_seal_and_unique_uow_take() {
    let db = Arc::new(MockDb::default());
    let mut owned_uow: Option<Box<dyn UnitOfWork>> =
        Some(Box::new(TestUnitOfWork::new(Arc::clone(&db))));

    let key: InjectKey<ScopedRepoView> = InjectKey::new("refund.repo");
    assert_eq!(key.name(), "refund.repo");

    let view = owned_uow
        .as_ref()
        .unwrap()
        .value()
        .downcast::<ScopedRepoView>()
        .unwrap();

    // Spawn an in-flight async borrow that holds a ScopedBorrowToken across an await point
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let view_for_task = Arc::clone(&view);
    let entered_t = Arc::clone(&entered);
    let release_t = Arc::clone(&release);
    let writer = tokio::spawn(async move {
        view_for_task
            .stage_write_async("refund:order-1".to_string(), Some((entered_t, release_t)))
            .await
    });

    entered.notified().await;
    // Second connection observes 0 writes
    assert_eq!(db.query_from_second_connection().len(), 0);

    // Runtime uniquely takes the UnitOfWork (consuming Option) to roll back on validation failure
    let uow_to_rollback = owned_uow.take().expect("unique UoW owner");
    assert!(owned_uow.is_none()); // Cannot be taken a second time!

    let rollback_task = tokio::spawn(async move { uow_to_rollback.rollback().await });
    // Let the in-flight borrow finish so seal_and_wait unblocks rollback
    tokio::task::yield_now().await;
    release.notify_one();

    assert!(writer.await.unwrap().is_ok());
    let rb = rollback_task.await.unwrap();
    assert_eq!(rb.state, RollbackResultState::RolledBack);
    // Second connection still sees 0 committed rows after rollback
    assert_eq!(db.query_from_second_connection().len(), 0);

    // Late borrow after seal MUST fail with ScopedViewClosedError
    let late = view.stage_write_async("late".to_string(), None).await;
    assert_eq!(late, Err(ScopedViewClosedError));
}

#[tokio::test]
async fn checkpoint_a2_approval_audit_gate_non_redeemable_before_ack() {
    let store = ScopedApprovalStore::new();
    let core = ApprovalBinding {
        registry_namespace: "ns-1".into(),
        resolved_module_id: "billing.refund".into(),
        module_version: "1.0.0".into(),
        version_slot: "default".into(),
        registration_generation: 1,
        caller_id: Some("agent.a".into()),
        identity_projection: Some("user:alice".into()),
        canonical_args_digest: "sha256:abc".into(),
        digest_encoding_version: "apcore-canon-v1".into(),
        scope: None,
    };
    let scope = ApprovalScope::try_new(
        "mcp:prod",
        "tenant-a",
        AuthorityScope::canonical(
            ["billing:refund".to_string()],
            [],
            [],
            vec![],
            BTreeMap::new(),
        ),
        "req-v1",
        0,
    )
    .unwrap();
    let binding = ScopedApprovalBinding::new(core, scope);
    let (cred, corr) =
        store.create_pending_grant(Some(binding.clone()), "att-1", true, None, Some("op-1"));
    assert_eq!(
        store.create_pending_grant(Some(binding.clone()), "att-1", true, None, Some("op-1")),
        (cred.clone(), corr.clone())
    );

    assert!(store.record_human_decision(&corr, ApprovalDecisionState::Approved));
    assert!(
        !store
            .verify_scoped(&cred, Some(&binding), 100, None)
            .await
            .valid
    );
    assert!(
        !store
            .consume_scoped(&cred, Some(&binding), 100, None)
            .await
            .consumed
    );

    let r1 = store
        .confirm_approval_audit(&corr, "att-1", "aud-1", Some("rcpt-1"))
        .await
        .unwrap();
    let r2 = store
        .confirm_approval_audit(&corr, "att-1", "aud-1", Some("rcpt-1"))
        .await
        .unwrap();
    assert!(r1.confirmed && r2.confirmed);

    assert!(
        store
            .verify_scoped(&cred, Some(&binding), 100, None)
            .await
            .valid
    );
    assert!(
        store
            .consume_scoped(&cred, Some(&binding), 100, None)
            .await
            .consumed
    );
    let c2 = store.consume_scoped(&cred, Some(&binding), 100, None).await;
    assert!(!c2.consumed && c2.status == "already_consumed");
}

#[tokio::test]
async fn checkpoint_a3_approval_scope_five_fields_and_revocation() {
    let store = ScopedApprovalStore::new();
    let core = ApprovalBinding {
        registry_namespace: "ns-1".into(),
        resolved_module_id: "billing.refund".into(),
        module_version: "1.0.0".into(),
        version_slot: "default".into(),
        registration_generation: 1,
        caller_id: Some("agent.a".into()),
        identity_projection: Some("user:alice".into()),
        canonical_args_digest: "sha256:abc".into(),
        digest_encoding_version: "apcore-canon-v1".into(),
        scope: None,
    };
    let base_scope = ApprovalScope::try_new(
        "mcp:prod",
        "tenant-a",
        AuthorityScope::canonical(
            ["b".to_string(), "a".to_string(), "a".to_string()],
            [],
            [],
            vec!["root".into(), "delegate".into()],
            BTreeMap::new(),
        ),
        "req-v1",
        0,
    )
    .unwrap();
    let base_binding = ScopedApprovalBinding::new(core.clone(), base_scope.clone());
    let (cred, corr) =
        store.create_pending_grant(Some(base_binding.clone()), "att-1", false, None, None);
    store.record_human_decision(&corr, ApprovalDecisionState::Approved);

    let reordered = ScopedApprovalBinding::new(
        core.clone(),
        ApprovalScope::try_new(
            "mcp:prod",
            "tenant-a",
            AuthorityScope::canonical(
                ["a".to_string(), "b".to_string()],
                [],
                [],
                vec!["root".into(), "delegate".into()],
                BTreeMap::new(),
            ),
            "req-v1",
            0,
        )
        .unwrap(),
    );
    assert!(
        store
            .verify_scoped(&cred, Some(&reordered), 10, None)
            .await
            .valid
    );

    let bad_scopes = vec![
        ApprovalScope::try_new(
            "cli:prod",
            "tenant-a",
            base_scope.authority_scope.clone(),
            "req-v1",
            0,
        )
        .unwrap(),
        ApprovalScope::try_new(
            "mcp:prod",
            "tenant-b",
            base_scope.authority_scope.clone(),
            "req-v1",
            0,
        )
        .unwrap(),
        ApprovalScope::try_new(
            "mcp:prod",
            "tenant-a",
            AuthorityScope::canonical(
                ["a".to_string()],
                [],
                [],
                vec!["root".into(), "delegate".into()],
                BTreeMap::new(),
            ),
            "req-v1",
            0,
        )
        .unwrap(),
        ApprovalScope::try_new(
            "mcp:prod",
            "tenant-a",
            AuthorityScope::canonical(
                ["a".to_string(), "b".to_string()],
                [],
                [],
                vec!["delegate".into(), "root".into()],
                BTreeMap::new(),
            ),
            "req-v1",
            0,
        )
        .unwrap(),
        ApprovalScope::try_new(
            "mcp:prod",
            "tenant-a",
            base_scope.authority_scope.clone(),
            "req-v2",
            0,
        )
        .unwrap(),
        ApprovalScope::try_new(
            "mcp:prod",
            "tenant-a",
            base_scope.authority_scope.clone(),
            "req-v1",
            1,
        )
        .unwrap(),
    ];
    for bad in bad_scopes {
        let candidate = ScopedApprovalBinding::new(core.clone(), bad);
        assert!(
            !store
                .verify_scoped(&cred, Some(&candidate), 10, None)
                .await
                .valid
        );
    }
    assert!(!store.verify_scoped(&cred, None, 10, None).await.valid);

    store.bump_revocation_epoch("tenant-a").unwrap();
    assert!(
        !store
            .verify_scoped(&cred, Some(&base_binding), 10, None)
            .await
            .valid
    );
    assert!(
        !store
            .consume_scoped(&cred, Some(&base_binding), 10, None)
            .await
            .consumed
    );
}

#[test]
fn checkpoint_a4_compound_failure_precedence() {
    let outcome = resolve_invocation_outcome(ResolveOutcomeInput {
        invocation_id: "inv-1".into(),
        attempt_id: "att-1".into(),
        trace_id: "a".repeat(32),
        idempotency_key: Some("idem-1".into()),
        audit_id: Some("aud-1".into()),
        execution_state: ExecutionState::Unknown,
        module_outcome: ModuleOutcome::Ok,
        commit_state: CommitState::Unknown,
        audit_status: AuditStatus::PostCommitFailed,
        output: None,
        module_error_code: None,
        error_code: Some("TRANSACTION_COMMIT_UNKNOWN".into()),
        error_message: Some("Commit ACK lost".into()),
        approval: None,
        transient_retryable: true,
        pending_audit_activation_failed: false,
        diagnostics: vec![],
    });
    assert_eq!(outcome.status, InvocationStatus::Failed);
    assert_eq!(
        outcome.error.as_ref().unwrap().code,
        "AUDIT_POST_COMMIT_FAILED"
    );
    assert_eq!(outcome.module_outcome, ModuleOutcome::Ok);
    assert_eq!(outcome.commit_state, CommitState::Unknown);
    assert_eq!(outcome.execution_state, ExecutionState::Unknown);
    assert_eq!(outcome.executed, None);
    assert!(!outcome.retryable);
    assert_eq!(
        outcome.recovery.as_ref().unwrap().action,
        RecoveryAction::Reconcile
    );
    let proj = outcome.to_conformance_projection();
    assert_eq!(proj["audit_status"], "post_commit_failed");
    assert_eq!(proj["commit_state"], "unknown");

    // Validate the projection against the authoritative invocation-outcome schema.
    let schema_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../schemas/invocation-outcome.schema.json");
    let schema: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&schema_path).unwrap()).unwrap();
    let validator = jsonschema::options()
        .should_validate_formats(false)
        .build(&schema)
        .unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&proj)
        .map(|error| error.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "invocation-outcome projection failed schema: {errors:?}"
    );
}

#[tokio::test]
async fn iv20_in_memory_audit_sink_rejects_zero_and_bounds_capacity_one() {
    assert!(InMemoryAuditSink::try_new(true, Some(0)).is_err());
    let sink = InMemoryAuditSink::try_new(true, Some(1)).unwrap();
    for i in 1..=2 {
        let rec = AuditRecord {
            audit_id: format!("aud-{i}"),
            attempt_id: format!("att-{i}"),
            phase: AuditPhase::Outcome,
            trace_id: "a".repeat(32),
            module_id: "greet".into(),
            module_version: None,
            version_slot: None,
            registration_generation: None,
            caller_id: None,
            identity: None,
            idempotency_key: None,
            canonical_args_digest: None,
            redacted_inputs: None,
            redacted_output: None,
            auth_verdict: None,
            auth_rule_id: None,
            auth_phase: None,
            approval_status: apcore::AuditApprovalStatus::NotRequired,
            approval_correlation_id: None,
            execution_state: ExecutionState::NotExecuted,
            commit_state: apcore::CommitState::NotApplicable,
            outcome: apcore::AuditOutcome::Ok,
            error_code: None,
            duration_ms: 0,
            monotonic_ms: 0,
            wall_utc_ms: None,
            prev_hash: None,
            signature: None,
        };
        assert!(sink.record(rec).await.unwrap().acknowledged);
    }
    let records = sink.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].audit_id, "aud-2");
}

#[test]
fn checkpoint_a_emit_assembly_evidence_if_requested() {
    let Ok(in_path) = std::env::var("APCORE_ASSEMBLY_CASES") else {
        return;
    };
    let Ok(out_path) = std::env::var("APCORE_ASSEMBLY_OUT") else {
        return;
    };
    let content = std::fs::read_to_string(&in_path).expect("read assembly cases");
    let mut out_lines = Vec::new();
    for line in content.lines().filter(|l| !l.trim().is_empty()) {
        let row: serde_json::Value = serde_json::from_str(line).expect("parse case");
        let id = row["id"].as_str().expect("id");
        let actual = apcore::evaluate_assembly_matrix_case(&row["input"]);
        out_lines.push(serde_json::json!({"id": id, "actual": actual}).to_string());
    }
    std::fs::write(&out_path, out_lines.join("\n") + "\n").expect("write rs-bind.jsonl");
}

#[tokio::test]
async fn w3_zero_config_local_apcore_and_sub_entries() {
    use apcore::contract::{
        AuditStatus as CStatus, CommitState as CCommit, ExecutionState as CExec,
    };
    use apcore::runtime::APCore;

    let mut core = APCore::new();
    core.module(
        "text.slug",
        "Produce a URL slug",
        serde_json::json!({"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}),
        serde_json::json!({"type": "object"}),
        None,
        vec![],
        None,
        None,
        vec![],
        None,
        |inputs: serde_json::Value, _ctx: &apcore::Context<serde_json::Value>| {
            let s = inputs["text"].as_str().unwrap_or("").to_string();
            Box::pin(async move {
                let slug = s.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-");
                Ok(serde_json::json!({"slug": slug}))
            })
        },
    )
    .unwrap();

    let out = core
        .invoke(
            "text.slug",
            serde_json::json!({"text": "Hello World"}),
            None,
            None,
        )
        .await;
    assert_eq!(out.status, InvocationStatus::Succeeded);
    assert_eq!(out.output, Some(serde_json::json!({"slug": "hello-world"})));
    assert_eq!(out.audit_status, CStatus::Disabled);
    assert_eq!(out.audit_id, None);
    assert_eq!(out.execution_state, CExec::Executed);
    assert_eq!(out.commit_state, CCommit::NotApplicable);
}

#[tokio::test]
async fn r2_executor_wires_approval_scope_and_audit_ack_receipt() {
    use apcore::approval::{
        ApprovalHandler, ApprovalRequest, ApprovalResult, InMemoryApprovalHandler,
    };
    use apcore::approval_scope::{ApprovalAuditGateState, AuditGateConfirmResult};
    use apcore::audit::{AuditAck, AuditRecord, AuditSink};
    use apcore::entry::{
        compile_bound_entry, compile_bound_entry_with_approval, AuditDeclaration, EntryAccessMode,
        EntrySpec,
    };
    use apcore::module::{Module, ModuleAnnotations};
    use apcore::registry::ModuleDescriptor;
    use std::sync::{Arc, Mutex};

    struct ApprovalMod;
    #[async_trait::async_trait]
    impl Module for ApprovalMod {
        fn description(&self) -> &str {
            "needs approval"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        fn output_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations {
                requires_approval: true,
                ..Default::default()
            }
        }
        async fn execute(
            &self,
            _inputs: serde_json::Value,
            _ctx: &apcore::Context<serde_json::Value>,
        ) -> Result<serde_json::Value, apcore::ModuleError> {
            Ok(serde_json::json!({"ok": true}))
        }
    }

    #[derive(Debug)]
    struct InspectHandler {
        inner: InMemoryApprovalHandler,
        bindings: Mutex<Vec<ApprovalBinding>>,
    }
    #[async_trait::async_trait]
    impl ApprovalHandler for InspectHandler {
        async fn request_approval(
            &self,
            req: &ApprovalRequest,
        ) -> Result<ApprovalResult, apcore::ModuleError> {
            if let Some(b) = req.binding.clone() {
                self.bindings.lock().unwrap().push(b);
            }
            self.inner.request_approval(req).await
        }
        async fn verify_approval(
            &self,
            c: &str,
            b: &ApprovalBinding,
            now: i64,
        ) -> Result<apcore::approval::ApprovalVerification, apcore::ModuleError> {
            self.inner.verify_approval(c, b, now).await
        }
        async fn consume_approval(
            &self,
            c: &str,
            b: &ApprovalBinding,
            now: i64,
        ) -> Result<apcore::approval::ApprovalConsumeResult, apcore::ModuleError> {
            self.inner.consume_approval(c, b, now).await
        }
    }

    #[derive(Debug)]
    struct ReceiptSink;
    #[async_trait::async_trait]
    impl AuditSink for ReceiptSink {
        async fn record(&self, _entry: AuditRecord) -> Result<AuditAck, apcore::ModuleError> {
            Ok(AuditAck::ok("store-ack-rs"))
        }
    }

    #[derive(Debug, Default)]
    struct InspectCoord(Mutex<Vec<(String, Option<String>)>>);
    #[async_trait::async_trait]
    impl ApprovalAuditCoordinator for InspectCoord {
        async fn confirm_approval_audit(
            &self,
            _corr: &str,
            _att: &str,
            audit_id: &str,
            receipt: Option<&str>,
        ) -> Result<AuditGateConfirmResult, apcore::ModuleError> {
            self.0
                .lock()
                .unwrap()
                .push((audit_id.to_string(), receipt.map(str::to_owned)));
            Ok(AuditGateConfirmResult {
                confirmed: true,
                gate_state: ApprovalAuditGateState::Confirmed,
                reason: None,
            })
        }
    }

    let reg = Arc::new(apcore::Registry::new());
    let mut desc: ModuleDescriptor = serde_json::from_value(serde_json::json!({
        "module_id": "demo.task",
        "description": "needs approval",
        "input_schema": {"type": "object"},
        "output_schema": {"type": "object"}
    }))
    .unwrap();
    desc.annotations = Some(ModuleAnnotations {
        requires_approval: true,
        ..Default::default()
    });
    reg.register("demo.task", Box::new(ApprovalMod), desc)
        .unwrap();

    let handler = Arc::new(InspectHandler {
        inner: InMemoryApprovalHandler::new("pending"),
        bindings: Mutex::new(Vec::new()),
    });
    let coord = Arc::new(InspectCoord::default());

    for i in 1u64..=2 {
        let spec = EntrySpec {
            mode: EntryAccessMode::Local,
            entry_id: Some(format!("entry-{i}")),
            revocation_epoch: i,
            has_provider: true,
            sink_present: true,
            audit: AuditDeclaration::Required,
            requires_pending_approval_coordination: true,
            ..EntrySpec::default()
        };
        let mut spec_without_components = spec.clone();
        spec_without_components.has_approval_audit_coordinator = true;
        assert!(compile_bound_entry(
            Arc::clone(&reg),
            &spec_without_components,
            Some(Arc::new(apcore::AllowAllAuthorizer)),
            Some(Arc::new(ReceiptSink)),
            std::collections::HashMap::new(),
        )
        .is_err());
        let bound = compile_bound_entry_with_approval(
            Arc::clone(&reg),
            &spec,
            Some(Arc::new(apcore::AllowAllAuthorizer)),
            Some(Arc::new(ReceiptSink)),
            Some(Arc::clone(&handler) as Arc<dyn ApprovalHandler>),
            Some(Arc::clone(&coord) as Arc<dyn ApprovalAuditCoordinator>),
            std::collections::HashMap::new(),
        )
        .unwrap();
        let mut attrs = std::collections::HashMap::new();
        attrs.insert(
            "partition_id".to_string(),
            serde_json::json!(format!("p-{i}")),
        );
        let ctx = apcore::Context::new(apcore::Identity::new(
            "u1".into(),
            "user".into(),
            vec![],
            attrs,
        ));
        let out = bound
            .invoke("demo.task", serde_json::json!({}), Some(&ctx), None)
            .await
            .unwrap();
        assert_eq!(out.status, InvocationStatus::PendingApproval);
    }

    let bindings = handler.bindings.lock().unwrap();
    assert_eq!(bindings.len(), 2);
    assert_ne!(bindings[0], bindings[1]);
    assert_eq!(bindings[0].scope.as_ref().unwrap().entry_id, "entry-1");
    assert_eq!(bindings[1].scope.as_ref().unwrap().entry_id, "entry-2");
    assert_eq!(bindings[0].scope.as_ref().unwrap().revocation_epoch, 1);
    assert_eq!(bindings[1].scope.as_ref().unwrap().revocation_epoch, 2);
    assert_eq!(bindings[0].scope.as_ref().unwrap().partition_id, "p-1");
    assert_eq!(bindings[1].scope.as_ref().unwrap().partition_id, "p-2");

    let receipts = coord.0.lock().unwrap();
    assert_eq!(receipts.len(), 2);
    for (audit_id, receipt) in receipts.iter() {
        assert_eq!(receipt.as_deref(), Some("store-ack-rs"));
        assert_ne!(receipt.as_deref(), Some(audit_id.as_str()));
    }
}

#[tokio::test]
async fn r3_truthful_audit_commit_state_and_disabled_stream() {
    use futures_util::StreamExt;
    use std::sync::Arc;

    struct StrictMod;
    #[async_trait::async_trait]
    impl apcore::Module for StrictMod {
        fn description(&self) -> &str {
            "strict"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "required": ["x"],
                "properties": { "x": { "type": "integer" } }
            })
        }
        fn output_schema(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "required": ["y"],
                "properties": { "y": { "type": "integer" } }
            })
        }
        async fn execute(
            &self,
            inputs: serde_json::Value,
            _ctx: &apcore::Context<serde_json::Value>,
        ) -> Result<serde_json::Value, apcore::ModuleError> {
            let x = inputs["x"].as_i64().unwrap_or(0);
            Ok(serde_json::json!({ "y": x + 1 }))
        }
    }

    let reg = Arc::new(apcore::Registry::new());
    let desc: apcore::contract::ModuleDescriptor = serde_json::from_value(serde_json::json!({
        "module_id": "demo.r3",
        "description": "strict",
        "input_schema": {
            "type": "object",
            "required": ["x"],
            "properties": { "x": { "type": "integer" } }
        },
        "output_schema": {
            "type": "object",
            "required": ["y"],
            "properties": { "y": { "type": "integer" } }
        }
    }))
    .unwrap();
    reg.register("demo.r3", Box::new(StrictMod), desc).unwrap();

    // 1. Input validation failure writes 1 pre-dispatch outcome audit record
    let sink = Arc::new(InMemoryAuditSink::new(true, None));
    let mut gov = apcore::GovernedConfig::default();
    gov.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov.audit_sink = Some(Arc::clone(&sink) as Arc<dyn apcore::AuditSink>);
    let ex = apcore::Executor::in_memory_governed(Arc::clone(&reg), gov);
    let out = ex
        .invoke("demo.r3", serde_json::json!({"x": "bad"}), None, None)
        .await;
    assert_eq!(out.status, InvocationStatus::Failed);
    assert_eq!(out.audit_status, AuditStatus::Recorded);
    let recs = sink.records();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].phase, AuditPhase::Outcome);
    assert_eq!(
        recs[0].error_code.as_deref(),
        Some("SCHEMA_VALIDATION_ERROR")
    );
    assert_eq!(out.audit_id.as_deref(), Some(recs[0].audit_id.as_str()));

    // 2. Failing sink never fabricates recorded
    let fail_sink = Arc::new(InMemoryAuditSink::new(false, None));
    let mut gov_fail = apcore::GovernedConfig::default();
    gov_fail.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov_fail.audit_sink = Some(fail_sink);
    let ex_fail = apcore::Executor::in_memory_governed(Arc::clone(&reg), gov_fail);
    let out_fail = ex_fail
        .invoke("demo.r3", serde_json::json!({"x": "bad"}), None, None)
        .await;
    assert_eq!(out_fail.audit_status, AuditStatus::PreDispatchOutcomeFailed);

    // 3. UoW commit_state matches AuditRecord.commit_state + WR-14 compound diagnostics
    #[derive(Debug)]
    struct TestUow(apcore::CommitResultState);
    #[async_trait::async_trait]
    impl UnitOfWork for TestUow {
        fn value(&self) -> Arc<dyn std::any::Any + Send + Sync> {
            Arc::new(self.0)
        }
        async fn commit(self: Box<Self>) -> apcore::CommitResult {
            apcore::CommitResult {
                state: self.0,
                diagnostic: None,
            }
        }
        async fn rollback(self: Box<Self>) -> apcore::RollbackResult {
            apcore::RollbackResult {
                state: apcore::RollbackResultState::RolledBack,
                diagnostic: None,
            }
        }
    }
    #[derive(Debug)]
    struct TestUowFactory(apcore::CommitResultState);
    #[async_trait::async_trait]
    impl apcore::UnitOfWorkFactory for TestUowFactory {
        fn inject_key_name(&self) -> &str {
            "db"
        }
        async fn begin(
            &self,
            _scope: &apcore::ResourceScope,
            _resources: &apcore::ReadonlyResourceMap,
        ) -> Result<Box<dyn UnitOfWork>, apcore::ModuleError> {
            Ok(Box::new(TestUow(self.0)))
        }
    }
    let sink_ok = Arc::new(InMemoryAuditSink::new(true, None));
    let mut gov_uow = apcore::GovernedConfig::default();
    gov_uow.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov_uow.audit_sink = Some(Arc::clone(&sink_ok) as Arc<dyn apcore::AuditSink>);
    gov_uow.unit_of_work_factory = Some(Arc::new(TestUowFactory(
        apcore::CommitResultState::Committed,
    )));
    let ex_uow = apcore::Executor::in_memory_governed(Arc::clone(&reg), gov_uow);
    let out_ok = ex_uow
        .invoke("demo.r3", serde_json::json!({"x": 1}), None, None)
        .await;
    assert_eq!(out_ok.commit_state, CommitState::Committed);
    assert_eq!(
        sink_ok.records().last().unwrap().commit_state,
        CommitState::Committed
    );

    #[derive(Debug)]
    struct FailOutcomeSink;
    #[async_trait::async_trait]
    impl apcore::AuditSink for FailOutcomeSink {
        async fn record(
            &self,
            record: AuditRecord,
        ) -> Result<apcore::AuditAck, apcore::ModuleError> {
            Ok(apcore::AuditAck {
                acknowledged: record.phase == AuditPhase::Intent,
                record_id: None,
                error: None,
            })
        }
    }
    let mut gov_comp = apcore::GovernedConfig::default();
    gov_comp.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov_comp.audit_sink = Some(Arc::new(FailOutcomeSink));
    gov_comp.unit_of_work_factory =
        Some(Arc::new(TestUowFactory(apcore::CommitResultState::Unknown)));
    let ex_comp = apcore::Executor::in_memory_governed(Arc::clone(&reg), gov_comp);
    let out_comp = ex_comp
        .invoke("demo.r3", serde_json::json!({"x": 1}), None, None)
        .await;
    assert_eq!(out_comp.audit_status, AuditStatus::PostCommitFailed);
    assert_eq!(out_comp.commit_state, CommitState::Unknown);
    assert!(out_comp
        .diagnostics
        .iter()
        .any(|d| d.get("underlying_error_code").and_then(|v| v.as_str())
            == Some("TRANSACTION_COMMIT_UNKNOWN")));

    // 4. Disabled audit stream reports audit_status=Disabled and audit_id=None
    let mut gov_dis = apcore::GovernedConfig::default();
    gov_dis.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov_dis.audit_disabled = true;
    let ex_dis = apcore::Executor::in_memory_governed(Arc::clone(&reg), gov_dis);
    let (mut chunks, completion) =
        ex_dis.stream_with_completion("demo.r3", serde_json::json!({"x": 1}), None, None);
    while let Some(_item) = chunks.next().await {}
    let comp = completion.await;
    assert_eq!(comp.audit_status, Some(AuditStatus::Disabled));
    assert_eq!(comp.audit_id, None);
}

#[tokio::test]
async fn r4_stream_mid_acquisition_drop_closes_opened_resource_and_open_cancel_skips_execute() {
    use futures_util::StreamExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let res1_closed = Arc::new(AtomicBool::new(false));
    let res2_entered = Arc::new(tokio::sync::Notify::new());

    #[derive(Debug)]
    struct TrackingLease(Arc<AtomicBool>);
    #[async_trait::async_trait]
    impl apcore::ResourceLease for TrackingLease {
        fn value(&self) -> Arc<dyn std::any::Any + Send + Sync> {
            Arc::new(())
        }
        async fn close(
            self: Box<Self>,
            _reason: apcore::CloseReason,
        ) -> Result<(), apcore::ModuleError> {
            self.0.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    #[derive(Debug)]
    struct FirstFactory(Arc<AtomicBool>);
    #[async_trait::async_trait]
    impl apcore::ResourceFactory for FirstFactory {
        fn inject_key_name(&self) -> &str {
            "r1"
        }
        async fn open(
            &self,
            _scope: &apcore::ResourceScope,
            _res: &apcore::ReadonlyResourceMap,
        ) -> Result<Box<dyn apcore::ResourceLease>, apcore::ModuleError> {
            Ok(Box::new(TrackingLease(Arc::clone(&self.0))))
        }
    }

    #[derive(Debug)]
    struct HangingFactory(Arc<tokio::sync::Notify>);
    #[async_trait::async_trait]
    impl apcore::ResourceFactory for HangingFactory {
        fn inject_key_name(&self) -> &str {
            "r2"
        }
        async fn open(
            &self,
            _scope: &apcore::ResourceScope,
            _res: &apcore::ReadonlyResourceMap,
        ) -> Result<Box<dyn apcore::ResourceLease>, apcore::ModuleError> {
            self.0.notify_one();
            std::future::pending::<()>().await;
            unreachable!()
        }
    }

    struct SimpleMod(Arc<AtomicBool>);
    #[async_trait::async_trait]
    impl apcore::Module for SimpleMod {
        fn description(&self) -> &str {
            "r4"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        fn output_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        async fn execute(
            &self,
            _i: serde_json::Value,
            _c: &apcore::Context<serde_json::Value>,
        ) -> Result<serde_json::Value, apcore::ModuleError> {
            self.0.store(true, Ordering::SeqCst);
            Ok(serde_json::json!({}))
        }
    }

    let executed = Arc::new(AtomicBool::new(false));
    let reg = Arc::new(apcore::Registry::new());
    let desc: apcore::contract::ModuleDescriptor = serde_json::from_value(serde_json::json!({
        "module_id": "demo.r4",
        "description": "r4",
        "input_schema": {"type": "object"},
        "output_schema": {"type": "object"}
    }))
    .unwrap();
    reg.register("demo.r4", Box::new(SimpleMod(Arc::clone(&executed))), desc)
        .unwrap();

    // 1. Dropping stream future mid-acquisition still closes already-opened r1 asynchronously
    let mut gov = apcore::GovernedConfig::default();
    gov.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov.audit_sink = Some(Arc::new(InMemoryAuditSink::new(true, None)));
    gov.resource_factories = vec![
        Arc::new(FirstFactory(Arc::clone(&res1_closed))),
        Arc::new(HangingFactory(Arc::clone(&res2_entered))),
    ];
    let ex = apcore::Executor::in_memory_governed(Arc::clone(&reg), gov);
    {
        let mut s = ex.stream("demo.r4", serde_json::json!({}), None, None);
        let notify_wait = res2_entered.notified();
        tokio::select! {
            _ = s.next() => panic!("stream should hang in r2 open"),
            () = notify_wait => {}
        }
        // Dropping `s` here while suspended inside r2.open() MUST close r1!
    }
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(
        res1_closed.load(Ordering::SeqCst),
        "r1 must be closed asynchronously when stream is dropped mid-acquisition"
    );
    assert!(!executed.load(Ordering::SeqCst));

    // 2. Cancellation during resource open closes resource and skips execute
    #[derive(Debug)]
    struct CancelOpenFactory(Arc<AtomicBool>);
    #[async_trait::async_trait]
    impl apcore::ResourceFactory for CancelOpenFactory {
        fn inject_key_name(&self) -> &str {
            "r_cancel"
        }
        async fn open(
            &self,
            scope: &apcore::ResourceScope,
            _res: &apcore::ReadonlyResourceMap,
        ) -> Result<Box<dyn apcore::ResourceLease>, apcore::ModuleError> {
            scope.cancel_token.cancel();
            Ok(Box::new(TrackingLease(Arc::clone(&self.0))))
        }
    }
    let cancel_closed = Arc::new(AtomicBool::new(false));
    let mut gov2 = apcore::GovernedConfig::default();
    gov2.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    gov2.audit_sink = Some(Arc::new(InMemoryAuditSink::new(true, None)));
    gov2.resource_factories = vec![Arc::new(CancelOpenFactory(Arc::clone(&cancel_closed)))];
    let ex2 = apcore::Executor::in_memory_governed(Arc::clone(&reg), gov2);
    let out2 = ex2
        .invoke("demo.r4", serde_json::json!({}), None, None)
        .await;
    assert_eq!(out2.status, InvocationStatus::Cancelled);
    // Resource initialization has started, even though the business module is skipped.
    assert_eq!(out2.execution_state, ExecutionState::Unknown);
    assert!(cancel_closed.load(Ordering::SeqCst));
    assert!(!executed.load(Ordering::SeqCst));
}
