// APCore Protocol — 0.35 Governed Assembly Mode PEP engine (P0-1 & P0-2 normative pipeline)

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use futures_core::Stream;
use futures_util::{FutureExt, StreamExt};
use serde_json::{Map, Value};
use tracing::Instrument;

use crate::approval::{ApprovalBinding, ApprovalHandler, ApprovalRequest};
use crate::audit::{
    AuditApprovalStatus, AuditFailurePolicy, AuditOutcome, AuditPhase, AuditRecord,
    AuditRecoveryPayload, AuditSink, AuditStatus, CommitState, ExecutionState, ModuleOutcome,
};
use crate::authorizer::{
    AccessDecision, AuthorizationPhase, AuthorizationRequest, Authorizer, DecisionVerdict,
};
use crate::cancel::{
    deadline_race_error_code, wait_for_cancellation, CancelReason, CancelToken,
    ExecutionCancelledError,
};
use crate::clock::{Clock, SystemClock};
use crate::context::Context;
use crate::errors::{ErrorCode, ModuleError};
use crate::executor::{
    deep_merge_value, redact_sensitive_with, stream_chunk_not_object_error,
    validate_against_schema, ExecutorSettings,
};
use crate::module::{
    Module, ModuleAnnotations, PreflightCheckResult, PreflightResult, ACL_CHECK_NAME,
    MODULE_PREFLIGHT_CHECK_NAME, MODULE_PREVIEW_CHECK_NAME,
};
use crate::policy::{final_arguments_digest, ExecutionPolicy};
use crate::registry::{GenerationHandle, GenerationLease, Registry};
use crate::resources::{
    AdmissionPermit, AdmissionView, CloseReason, CommitResultState, PermitOutcomeFacts,
    ReadonlyResourceMap, ResourceLease, ResourceScope, RollbackResultState, UnitOfWork,
};
use crate::stream_completion::{StreamAuditMetadata, StreamEndReason, StreamRecorder};
use crate::utils::redaction::RedactionConfig;
use crate::utils::{guard_call_chain, propagate_module_error};

pub const DIGEST_ENCODING_VERSION: &str = "apcore-canon-v1";
const APPROVAL_TOKEN_KEY: &str = "_approval_token";
const MAX_DIAGNOSTICS: usize = 1024;
const AUDIT_SETTLEMENT_TIMEOUT_MS: i64 = 2_000;

pub type InputNormalizer = Arc<dyn Fn(&str, Value, &Context<Value>) -> Value + Send + Sync>;

/// Detached, immutable invocation snapshot created at Step 5 (0.35 Core Contracts §2.4).
#[derive(Debug, Clone)]
pub struct InvocationSnapshot {
    pub registry_namespace: String,
    pub resolved_module_id: String,
    pub module_version: String,
    pub version_slot: String,
    pub registration_generation: u64,
    pub caller_id: Option<String>,
    pub identity_projection: Option<String>,
    pub inputs: Value,
    pub canonical_args_digest: String,
    pub redacted_inputs: Value,
    pub digest_encoding_version: String,
}

type SlotLockMap = Mutex<HashMap<(String, String), Arc<tokio::sync::Mutex<()>>>>;
type OutcomeObserverRegistration = (u64, Arc<dyn crate::resources::OutcomeObserver>);

/// Configuration for Governed Assembly Mode on [`crate::Executor`].
#[derive(Clone)]
pub struct GovernedConfig {
    pub authorizer: Option<Arc<dyn Authorizer>>,
    pub audit_sink: Option<Arc<dyn AuditSink>>,
    pub audit_failure_policy: AuditFailurePolicy,
    pub approval_handler: Option<Arc<dyn ApprovalHandler>>,
    pub policy: Option<Arc<ExecutionPolicy>>,
    pub clock: Option<Arc<dyn Clock>>,
    pub normalizers: Vec<InputNormalizer>,
    pub local_zero_config: bool,
    pub audit_disabled: bool,
    pub admission_guards: Vec<Arc<dyn crate::resources::AdmissionGuard>>,
    pub resource_factories: Vec<Arc<dyn crate::resources::ResourceFactory>>,
    pub unit_of_work_factory: Option<Arc<dyn crate::resources::UnitOfWorkFactory>>,
    pub outcome_observers: Vec<Arc<dyn crate::resources::OutcomeObserver>>,
    pub approval_audit_coordinator:
        Option<Arc<dyn crate::approval_scope::ApprovalAuditCoordinator>>,
    pub entry_scope: Option<crate::entry::EntryScope>,
    pub last_diagnostic: Arc<Mutex<Option<AuditRecoveryPayload>>>,
    diagnostics: Arc<Mutex<VecDeque<(String, AuditRecoveryPayload)>>>,
    slot_locks: Arc<SlotLockMap>,
    extra_outcome_observers: Arc<Mutex<Vec<OutcomeObserverRegistration>>>,
    next_observer_id: Arc<std::sync::atomic::AtomicU64>,
}

impl fmt::Debug for GovernedConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GovernedConfig")
            .field("has_authorizer", &self.authorizer.is_some())
            .field("has_audit_sink", &self.audit_sink.is_some())
            .field("audit_failure_policy", &self.audit_failure_policy)
            .field("has_approval_handler", &self.approval_handler.is_some())
            .field("normalizers", &self.normalizers.len())
            .finish_non_exhaustive()
    }
}

impl Default for GovernedConfig {
    fn default() -> Self {
        Self {
            authorizer: None,
            audit_sink: None,
            audit_failure_policy: AuditFailurePolicy::FailClosed,
            approval_handler: None,
            policy: None,
            clock: None,
            normalizers: Vec::new(),
            local_zero_config: false,
            audit_disabled: false,
            admission_guards: Vec::new(),
            resource_factories: Vec::new(),
            unit_of_work_factory: None,
            outcome_observers: Vec::new(),
            approval_audit_coordinator: None,
            entry_scope: None,
            last_diagnostic: Arc::new(Mutex::new(None)),
            diagnostics: Arc::new(Mutex::new(VecDeque::new())),
            slot_locks: Arc::new(Mutex::new(HashMap::new())),
            extra_outcome_observers: Arc::new(Mutex::new(Vec::new())),
            next_observer_id: Arc::new(std::sync::atomic::AtomicU64::new(1)),
        }
    }
}

impl GovernedConfig {
    /// Register an [`crate::resources::OutcomeObserver`] dynamically on this config.
    pub fn add_outcome_observer(
        &self,
        observer: Arc<dyn crate::resources::OutcomeObserver>,
    ) -> u64 {
        let id = self
            .next_observer_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.extra_outcome_observers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((id, observer));
        id
    }

    /// Remove a dynamically registered [`crate::resources::OutcomeObserver`] by handle ID.
    pub fn remove_outcome_observer(&self, id: u64) -> bool {
        let mut guard = self
            .extra_outcome_observers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = guard.len();
        guard.retain(|(entry_id, _)| *entry_id != id);
        guard.len() < before
    }

    pub(crate) fn snapshot_outcome_observers(
        &self,
    ) -> Vec<Arc<dyn crate::resources::OutcomeObserver>> {
        let mut all = self.outcome_observers.clone();
        let extra = self
            .extra_outcome_observers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (_, obs) in extra.iter() {
            all.push(Arc::clone(obs));
        }
        all
    }
    #[must_use]
    pub fn last_diagnostic(&self) -> Option<AuditRecoveryPayload> {
        self.last_diagnostic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn diagnostic_for(&self, attempt_id: &str) -> Option<AuditRecoveryPayload> {
        self.diagnostics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .rev()
            .find(|(id, _)| id == attempt_id)
            .map(|(_, payload)| payload.clone())
    }

    fn record_diagnostic(&self, context: &Context<Value>, payload: &AuditRecoveryPayload) {
        if let Some(capture) = &context.runtime.audit_capture {
            capture.record(payload);
        }
        *self
            .last_diagnostic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(payload.clone());
        {
            let mut diags = self
                .diagnostics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            diags.push_back((payload.attempt_id.clone(), payload.clone()));
            while diags.len() > MAX_DIAGNOSTICS {
                diags.pop_front();
            }
        }
        if let Ok(val) = serde_json::to_value(payload) {
            let mut data = context.data.write();
            data.insert("_apcore.audit_diagnostic".to_string(), val.clone());
            data.insert(
                "_apcore.last_attempt_id".to_string(),
                Value::String(payload.attempt_id.clone()),
            );
            let entry = data
                .entry("_apcore.audit_diagnostics".to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Value::Object(map) = entry {
                map.insert(payload.attempt_id.clone(), val);
                while map.len() > MAX_DIAGNOSTICS {
                    if let Some(first_key) = map.keys().next().cloned() {
                        map.remove(&first_key);
                    } else {
                        break;
                    }
                }
            }
        }
    }

    fn slot_lock(&self, key: (String, String)) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .slot_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(
            locks
                .entry(key)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }
}

/// Compute the deterministic `apcore-canon-v1` SHA-256 hex digest of validated inputs.
///
/// Rejects values outside `apcore-canon-v1` (integers outside JS safe range or non-finite floats)
/// with [`ErrorCode::PolicyEvaluationError`].
pub fn canonical_args_digest(inputs: &Value) -> Result<String, ModuleError> {
    final_arguments_digest(inputs)
}

fn identity_projection(context: &Context<Value>) -> Option<String> {
    let ident = context.identity.as_ref()?;
    let parts = match ident.authority_key() {
        Some(auth_key) => serde_json::json!([ident.identity_type(), ident.id(), auth_key]),
        None => serde_json::json!([ident.identity_type(), ident.id()]),
    };
    serde_json::to_string(&parts).ok()
}

fn identity_value(context: &Context<Value>) -> Option<Value> {
    let ident = context.identity.as_ref()?;
    Some(serde_json::json!({
        "id": ident.id(),
        "type": ident.identity_type(),
        "roles": ident.roles(),
    }))
}

fn trusted_partition_id(context: &Context<Value>) -> String {
    let partition = context.identity.as_ref().and_then(|identity| {
        ["partition_id", "tenant_id"].iter().find_map(|key| {
            identity
                .attrs()
                .get(*key)
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
        })
    });
    partition.unwrap_or("default").to_owned()
}

fn monotonic_deadline_ms(deadline_secs: f64, clock: &dyn Clock) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    let raw_ms = (deadline_secs * 1000.0) as i64;
    if let Some(wall_ms) = clock.wall_utc_ms() {
        let remaining = raw_ms.saturating_sub(wall_ms);
        clock.monotonic_ms().saturating_add(remaining)
    } else {
        raw_ms
    }
}

fn apply_global_timeout(context: &mut Context<Value>, clock: &Arc<dyn Clock>, timeout_ms: u64) {
    context.runtime.clock = Some(Arc::clone(clock));
    if context.runtime.governed_deadline_ms.is_some() {
        return;
    }
    if let Some(deadline) = context.global_deadline {
        context.runtime.governed_deadline_ms =
            Some(monotonic_deadline_ms(deadline, clock.as_ref()));
    } else if timeout_ms > 0 {
        let now = clock.monotonic_ms();
        let epoch_now = clock.wall_utc_ms().unwrap_or(now);
        let timeout = i64::try_from(timeout_ms).unwrap_or(i64::MAX);
        context.runtime.governed_deadline_ms = Some(now.saturating_add(timeout));
        #[allow(clippy::cast_precision_loss)]
        let seconds = epoch_now.saturating_add(timeout) as f64 / 1000.0;
        context.global_deadline = Some(seconds);
    }
}

/// Freeze the Step 9 timeout reported to callers before opening resources.
/// Only module duration starts later, immediately before dispatch.
fn execution_deadline(
    context: &Context<Value>,
    clock: &dyn Clock,
    timeout_ms: u64,
) -> (Option<i64>, u64) {
    let now = clock.monotonic_ms();
    let mut deadline = context.runtime.governed_deadline_ms;
    if timeout_ms > 0 {
        let module_deadline = now.saturating_add(i64::try_from(timeout_ms).unwrap_or(i64::MAX));
        deadline = Some(deadline.map_or(module_deadline, |global| global.min(module_deadline)));
    }
    let budget = deadline.map_or(0, |dl| u64::try_from(dl.saturating_sub(now)).unwrap_or(0));
    (deadline, budget)
}

fn extract_credential(raw_inputs: Value) -> Result<(Value, Option<String>), ModuleError> {
    match raw_inputs {
        Value::Object(mut map) => {
            let cred = if let Some(raw_val) = map.remove(APPROVAL_TOKEN_KEY) {
                match raw_val.as_str() {
                    Some(s) if !s.is_empty() => Some(s.to_owned()),
                    _ => {
                        return Err(ModuleError::invalid_input(
                            "_approval_token must be a non-empty string when supplied",
                        ));
                    }
                }
            } else {
                None
            };
            Ok((Value::Object(map), cred))
        }
        Value::Null => Ok((Value::Object(Map::new()), None)),
        other => Ok((other, None)),
    }
}

fn safe_correlation_id(cid: Option<String>, credential: Option<&str>) -> Option<String> {
    cid.filter(|value| !value.trim().is_empty() && Some(value.as_str()) != credential)
}

pub(crate) fn audit_settlement_deadline(clock: &dyn Clock) -> i64 {
    clock
        .monotonic_ms()
        .saturating_add(AUDIT_SETTLEMENT_TIMEOUT_MS)
}

pub(crate) async fn wait_for_audit_operation<T>(
    operation: impl Future<Output = T>,
    clock: &dyn Clock,
    deadline: Option<i64>,
    token: Option<&CancelToken>,
) -> Option<T> {
    let interrupted = || {
        token.is_some_and(CancelToken::is_cancelled)
            || deadline.is_some_and(|end| clock.monotonic_ms() >= end)
    };
    if interrupted() {
        return None;
    }
    tokio::select! {
        biased;
        result = operation => Some(result),
        () = wait_for_cancellation(token) => None,
        () = wait_for_execution_deadline(clock, deadline) => None,
    }
}

async fn emit_audit_ack(
    sink: Option<&Arc<dyn AuditSink>>,
    record: AuditRecord,
    context: &Context<Value>,
    clock: &dyn Clock,
    deadline: Option<i64>,
    token: Option<&CancelToken>,
) -> (bool, Option<String>) {
    let Some(sink) = sink else {
        return (false, None);
    };
    let fallback_id = record.audit_id.clone();
    let phase = record.phase;
    let execution_state = record.execution_state;
    match wait_for_audit_operation(sink.record(record), clock, deadline, token).await {
        Some(Ok(ack)) if ack.acknowledged => {
            if phase == AuditPhase::Outcome {
                if let Some(capture) = &context.runtime.audit_capture {
                    capture.settle_execution_state(execution_state);
                }
            }
            (true, Some(ack.record_id.unwrap_or(fallback_id)))
        }
        _ => (false, None),
    }
}

async fn emit_audit(
    sink: Option<&Arc<dyn AuditSink>>,
    record: AuditRecord,
    context: &Context<Value>,
    clock: &dyn Clock,
) -> bool {
    let (deadline, token) = if record.phase == AuditPhase::Intent {
        (
            context.runtime.governed_deadline_ms,
            context.cancel_token.as_ref(),
        )
    } else {
        (Some(audit_settlement_deadline(clock)), None)
    };
    emit_audit_ack(sink, record, context, clock, deadline, token)
        .await
        .0
}

async fn authorize_phase(
    authorizer: Option<&Arc<dyn Authorizer>>,
    request: &AuthorizationRequest,
    clock: &dyn Clock,
) -> Result<AccessDecision, ModuleError> {
    let Some(auth) = authorizer else {
        return Ok(AccessDecision::deny(
            "No Authorizer configured (fail-closed)",
        ));
    };
    let context = &request.context;
    let token = context.cancel_token.as_ref();
    let deadline = context.runtime.governed_deadline_ms;
    let timeout_ms = deadline.map_or(0, |deadline| {
        u64::try_from(deadline.saturating_sub(clock.monotonic_ms())).unwrap_or(0)
    });
    let check_interruption = || {
        let expired = deadline.is_some_and(|deadline| clock.monotonic_ms() >= deadline);
        if expired {
            if let Some(token) = token {
                token.cancel_with_reason(CancelReason::Timeout);
            }
        }
        if expired || token.is_some_and(CancelToken::is_cancelled) {
            return Err(deadline_race_error(&request.module_id, context, timeout_ms));
        }
        Ok(())
    };
    check_interruption()?;
    let result = tokio::select! {
        biased;
        () = wait_for_cancellation(token) => None,
        () = async {
            match deadline {
                Some(deadline) => clock.sleep_until_ms(deadline).await,
                None => std::future::pending().await,
            }
        } => None,
        result = auth.authorize(request) => Some(result),
    };
    check_interruption()?;
    let Some(Ok(decision)) = result else {
        return Err(ModuleError::new(
            ErrorCode::PolicyEvaluationError,
            "Authorizer evaluation failed",
        ));
    };
    if request.phase == AuthorizationPhase::PostValidation
        && decision.verdict == DecisionVerdict::AllowConditional
    {
        return Err(ModuleError::new(
            ErrorCode::PolicyEvaluationError,
            "Authorizer returned allow_conditional in post_validation phase",
        ));
    }
    Ok(decision)
}

#[allow(clippy::too_many_arguments)]
fn make_audit_record(
    attempt_id: &str,
    phase: AuditPhase,
    context: &Context<Value>,
    module_id: &str,
    handle: Option<&GenerationHandle>,
    canonical_digest: Option<String>,
    redacted_inputs: Option<Value>,
    redacted_output: Option<Value>,
    auth_verdict: Option<DecisionVerdict>,
    auth_rule_id: Option<String>,
    auth_phase: Option<AuthorizationPhase>,
    approval_status: AuditApprovalStatus,
    approval_correlation_id: Option<String>,
    execution_state: ExecutionState,
    outcome: AuditOutcome,
    error_code: Option<String>,
    start_ms: i64,
    clock: &dyn Clock,
) -> AuditRecord {
    let now_ms = clock.monotonic_ms();
    AuditRecord {
        audit_id: format!("aud-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]),
        attempt_id: attempt_id.to_string(),
        phase,
        trace_id: context.trace_id.clone(),
        module_id: module_id.to_string(),
        module_version: handle.map(|h| h.version_slot.clone()),
        version_slot: handle.map(|h| h.version_slot.clone()),
        registration_generation: handle.map(|h| h.generation),
        caller_id: context.caller_id.clone(),
        identity: identity_value(context),
        idempotency_key: context.idempotency_key().map(str::to_owned),
        canonical_args_digest: canonical_digest,
        redacted_inputs,
        redacted_output,
        auth_verdict,
        auth_rule_id: auth_rule_id.filter(|rule_id| crate::audit::safe_rule_id(rule_id)),
        auth_phase,
        approval_status,
        approval_correlation_id,
        execution_state,
        commit_state: CommitState::NotApplicable,
        outcome,
        error_code,
        duration_ms: if phase == AuditPhase::Intent {
            0
        } else {
            (now_ms - start_ms).max(0)
        },
        monotonic_ms: now_ms,
        wall_utc_ms: clock.wall_utc_ms(),
        prev_hash: None,
        signature: None,
    }
}

fn map_to_hashmap(map: Map<String, Value>) -> HashMap<String, Value> {
    map.into_iter().collect()
}

fn derive_invocation_context(parent: &Context<Value>, module_id: &str) -> Context<Value> {
    let mut exec_ctx = parent.child(module_id);
    exec_ctx.runtime.audit_capture = parent
        .runtime
        .audit_capture
        .as_ref()
        .filter(|capture| capture.claim())
        .cloned();
    if exec_ctx.caller_id.is_none() {
        exec_ctx.caller_id.clone_from(&parent.caller_id);
    }
    if let Some(key) = parent.idempotency_key_for_invocation() {
        exec_ctx.runtime.idempotency_key = Some(key.to_string());
        exec_ctx.runtime.idempotency_key_depth = Some(parent.call_chain.len());
    }
    let derived_token = parent
        .cancel_token
        .as_ref()
        .map_or_else(CancelToken::new, CancelToken::child);
    exec_ctx.cancel_token = Some(derived_token);
    exec_ctx
}

fn deadline_race_error(module_id: &str, context: &Context<Value>, timeout_ms: u64) -> ModuleError {
    let reason = context.cancel_token.as_ref().and_then(CancelToken::reason);
    match deadline_race_error_code(reason) {
        "CALL_BUDGET_EXCEEDED" => ModuleError::new(
            ErrorCode::CallBudgetExceeded,
            format!("Call budget exceeded for '{module_id}'"),
        ),
        "MODULE_TIMEOUT" => ModuleError::module_timeout(module_id, timeout_ms),
        _ => ExecutionCancelledError::new(
            module_id,
            format!("Execution of '{module_id}' was cancelled"),
        )
        .with_reason(reason)
        .into(),
    }
}

fn execution_interruption(
    module_id: &str,
    context: &Context<Value>,
    clock: &dyn Clock,
    deadline_ms: Option<i64>,
    timeout_ms: u64,
) -> Option<ModuleError> {
    let expired = deadline_ms.is_some_and(|deadline| clock.monotonic_ms() >= deadline);
    if expired {
        if let Some(token) = &context.cancel_token {
            token.cancel_with_reason(CancelReason::Timeout);
        }
    }
    if expired
        || context
            .cancel_token
            .as_ref()
            .is_some_and(CancelToken::is_cancelled)
    {
        Some(deadline_race_error(module_id, context, timeout_ms))
    } else {
        None
    }
}

fn interruption_close_reason(error: &ModuleError) -> CloseReason {
    if error.code == ErrorCode::ModuleTimeout {
        CloseReason::Timeout
    } else {
        CloseReason::Cancelled
    }
}

#[allow(clippy::too_many_arguments)]
async fn emit_safe_pre_dispatch_outcome(
    config: &GovernedConfig,
    attempt_id: &str,
    context: &Context<Value>,
    module_id: &str,
    handle: Option<&GenerationHandle>,
    canonical_digest: Option<String>,
    redacted_inputs: Option<Value>,
    auth_verdict: Option<DecisionVerdict>,
    auth_rule_id: Option<String>,
    auth_phase: Option<AuthorizationPhase>,
    approval_status: AuditApprovalStatus,
    approval_correlation_id: Option<String>,
    outcome: AuditOutcome,
    error_code: &str,
    start_ms: i64,
    clock: &dyn Clock,
) -> AuditStatus {
    let rec = make_audit_record(
        attempt_id,
        AuditPhase::Outcome,
        context,
        module_id,
        handle,
        canonical_digest,
        redacted_inputs,
        None,
        auth_verdict,
        auth_rule_id,
        auth_phase,
        approval_status,
        approval_correlation_id,
        ExecutionState::NotExecuted,
        outcome,
        Some(error_code.to_string()),
        start_ms,
        clock,
    );
    let rec_audit_id = rec.audit_id.clone();
    let rec_corr = rec.approval_correlation_id.clone();
    let acknowledged = if config.audit_disabled {
        true
    } else {
        emit_audit(config.audit_sink.as_ref(), rec, context, clock).await
    };
    let pre_audit_status = if config.audit_disabled {
        AuditStatus::Disabled
    } else if acknowledged {
        AuditStatus::Recorded
    } else if config.audit_failure_policy == AuditFailurePolicy::FailOpen {
        AuditStatus::DroppedFailOpen
    } else {
        AuditStatus::PreDispatchOutcomeFailed
    };
    if let Some(capture) = &context.runtime.audit_capture {
        if acknowledged {
            capture.settle_execution_state(ExecutionState::NotExecuted);
        }
        let pre_commit = if config.unit_of_work_factory.is_some() {
            Some(CommitState::NotStarted)
        } else {
            Some(CommitState::NotApplicable)
        };
        capture.record_settled_facts(
            crate::audit::SettledOutcomeFacts {
                attempt_id: attempt_id.to_string(),
                audit_id: if config.audit_disabled {
                    None
                } else {
                    Some(rec_audit_id)
                },
                execution_state: ExecutionState::NotExecuted,
                module_outcome: ModuleOutcome::Unknown,
                commit_state: pre_commit,
                audit_status: pre_audit_status,
                module_error_code: None,
                approval_correlation_id: rec_corr,
            },
            false,
        );
    }
    pre_audit_status
}

#[derive(Clone)]
struct Steps1To6 {
    module: Arc<dyn Module>,
    merged_ann: ModuleAnnotations,
    timeout_annotations: ModuleAnnotations,
    description: String,
    tags: Vec<String>,
    handle: GenerationHandle,
    snapshot: InvocationSnapshot,
    p1_decision: AccessDecision,
    p2_decision: AccessDecision,
    credential: Option<String>,
}

struct StepTraceRecorder<'a> {
    trace: &'a mut crate::pipeline::PipelineTrace,
    last_step_ms: i64,
}

impl<'a> StepTraceRecorder<'a> {
    fn new(trace: &'a mut crate::pipeline::PipelineTrace, start_ms: i64) -> Self {
        Self {
            trace,
            last_step_ms: start_ms,
        }
    }

    fn record(&mut self, name: &str, clock: &dyn Clock) {
        let now_ms = clock.monotonic_ms();
        #[allow(clippy::cast_precision_loss)]
        let duration_ms = (now_ms - self.last_step_ms).max(0) as f64;
        self.trace.steps.push(crate::pipeline::StepTrace {
            name: name.to_string(),
            duration_ms,
            result: crate::pipeline::StepResult::continue_step(),
            skipped: false,
            decision_point: false,
            skip_reason: None,
        });
        self.last_step_ms = now_ms;
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn admit_steps_1_to_6(
    registry: &Registry,
    config: &GovernedConfig,
    settings: &ExecutorSettings,
    module_id: &str,
    inputs: Value,
    context: &Context<Value>,
    version_hint: Option<&str>,
    attempt_id: &str,
    start_ms: i64,
    clock: &dyn Clock,
    pre_admission_granted: Option<&mut bool>,
    mut trace: Option<&mut StepTraceRecorder<'_>>,
) -> Result<Steps1To6, ModuleError> {
    let redaction = settings.redaction.as_ref();
    // Invocation guard: call-chain depth / cycle / frequency check before authorization.
    if !context.call_chain.is_empty() {
        if let Err(err) = guard_call_chain(
            module_id,
            &context.call_chain,
            settings.max_call_depth as usize,
            settings.max_module_repeat as usize,
        ) {
            emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                None,
                None,
                None,
                None,
                None,
                None,
                AuditApprovalStatus::NotRequired,
                None,
                AuditOutcome::Error,
                &err.wire_code(),
                start_ms,
                clock,
            )
            .await;
            return Err(err);
        }
    }

    if config
        .audit_sink
        .as_ref()
        .is_some_and(|sink| sink.discards_records())
    {
        return Err(ModuleError::new(
            ErrorCode::Official("CONFIG_INVALID"),
            "Discarding audit sinks are rejected",
        )
        .with_retryable(false)
        .with_user_fixable(true));
    }

    // Step 1: Strip and validate credential format before any downstream step.
    let (business_inputs, credential) = match extract_credential(inputs) {
        Ok(pair) => pair,
        Err(err) => {
            emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                None,
                None,
                None,
                None,
                None,
                None,
                AuditApprovalStatus::NotRequired,
                None,
                AuditOutcome::Error,
                &err.wire_code(),
                start_ms,
                clock,
            )
            .await;
            return Err(err);
        }
    };
    if let Some(tok) = &context.cancel_token {
        if tok.is_cancelled() {
            emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                None,
                None,
                None,
                None,
                None,
                None,
                AuditApprovalStatus::NotRequired,
                None,
                AuditOutcome::Cancelled,
                "EXECUTION_CANCELLED",
                start_ms,
                clock,
            )
            .await;
            tok.check().map_err(ModuleError::from)?;
        }
    }
    if let Some(tr) = trace.as_deref_mut() {
        tr.record("context_creation", clock);
    }

    // Step 2: Atomic coherent (module, descriptor, handle) resolution (do NOT disclose MODULE_DISABLED before auth).
    let snapshot = if registry.is_draining(module_id) {
        Err(ModuleError::module_not_found(module_id))
    } else {
        registry.resolve_slot_snapshot(module_id, version_hint)
    };
    let (module, descriptor, handle) = match snapshot {
        Ok(triple) => triple,
        Err(err) => {
            emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                None,
                None,
                None,
                None,
                None,
                None,
                AuditApprovalStatus::NotRequired,
                None,
                AuditOutcome::Error,
                &err.wire_code(),
                start_ms,
                clock,
            )
            .await;
            return Err(err);
        }
    };
    let module_version = handle.version_slot.clone();
    let live_ann = module.annotations();
    let merged_ann =
        ModuleAnnotations::governance_union(Some(&live_ann), descriptor.annotations.as_ref())
            .unwrap_or_default();

    let initial_caller_id = context.caller_id.clone();
    let initial_identity_proj = identity_projection(context);
    if let Some(tr) = trace.as_deref_mut() {
        tr.record("module_lookup", clock);
    }

    // Step 3: Pre-Admission Authorization (phase=PreExecute, inputs=None).
    let p1_req = AuthorizationRequest {
        module_id: module_id.to_string(),
        module_version: module_version.clone(),
        annotations: merged_ann.clone(),
        context: context.clone(),
        phase: AuthorizationPhase::PreExecute,
        inputs: None,
        canonical_args_digest: None,
        caller_id: context.caller_id.clone(),
    };
    let p1_decision = if config.authorizer.is_none() && config.local_zero_config {
        AccessDecision::allow()
    } else {
        match authorize_phase(config.authorizer.as_ref(), &p1_req, clock).await {
            Ok(dec) => dec,
            Err(err) => {
                emit_safe_pre_dispatch_outcome(
                    config,
                    attempt_id,
                    context,
                    module_id,
                    Some(&handle),
                    None,
                    None,
                    None,
                    None,
                    Some(AuthorizationPhase::PreExecute),
                    AuditApprovalStatus::NotRequired,
                    None,
                    AuditOutcome::Error,
                    &err.wire_code(),
                    start_ms,
                    clock,
                )
                .await;
                return Err(err);
            }
        }
    };
    if p1_decision.verdict == DecisionVerdict::Deny {
        // Safe pre-admission allowlist: redacted_inputs=None, canonical_args_digest=None.
        emit_safe_pre_dispatch_outcome(
            config,
            attempt_id,
            context,
            module_id,
            Some(&handle),
            None,
            None,
            Some(DecisionVerdict::Deny),
            p1_decision.rule_id.clone(),
            Some(AuthorizationPhase::PreExecute),
            AuditApprovalStatus::NotRequired,
            None,
            AuditOutcome::Denied,
            "ACL_DENIED",
            start_ms,
            clock,
        )
        .await;
        return Err(ModuleError::acl_denied(
            context.caller_id.as_deref(),
            module_id,
        ));
    }

    if let Some(granted) = pre_admission_granted {
        *granted = p1_decision.verdict != DecisionVerdict::AllowConditional;
    }

    // Mask MODULE_DISABLED until Step 6 when Phase 1 returned AllowConditional.
    let is_disabled = !registry.is_slot_enabled(module_id, Some(&handle.version_slot))?;
    if is_disabled && p1_decision.verdict != DecisionVerdict::AllowConditional {
        emit_safe_pre_dispatch_outcome(
            config,
            attempt_id,
            context,
            module_id,
            Some(&handle),
            None,
            None,
            Some(p1_decision.verdict),
            p1_decision.rule_id.clone(),
            Some(AuthorizationPhase::PreExecute),
            AuditApprovalStatus::NotRequired,
            None,
            AuditOutcome::Error,
            "MODULE_DISABLED",
            start_ms,
            clock,
        )
        .await;
        return Err(ModuleError::new(
            ErrorCode::ModuleDisabled,
            format!("Module is disabled: {module_id}"),
        ));
    }
    if let Some(tr) = trace.as_deref_mut() {
        tr.record("pre_execute_authorization", clock);
    }

    // Step 4: Declared pure input normalization (never sees credential).
    let mut normalized = business_inputs;
    for normalizer in &config.normalizers {
        normalized = normalizer(module_id, normalized, context);
    }
    if context.caller_id != initial_caller_id
        || identity_projection(context) != initial_identity_proj
    {
        emit_safe_pre_dispatch_outcome(
            config,
            attempt_id,
            context,
            module_id,
            Some(&handle),
            None,
            None,
            Some(p1_decision.verdict),
            p1_decision.rule_id.clone(),
            Some(AuthorizationPhase::PreExecute),
            AuditApprovalStatus::NotRequired,
            None,
            AuditOutcome::Error,
            "POLICY_EVALUATION_ERROR",
            start_ms,
            clock,
        )
        .await;
        return Err(ModuleError::new(
            ErrorCode::PolicyEvaluationError,
            "Principal mutated between authorization phases",
        ));
    }
    if let Some(tr) = trace.as_deref_mut() {
        tr.record("input_normalization", clock);
    }

    // Step 5: Input schema validation & detached immutable InvocationSnapshot.
    let input_schema = module.input_schema();
    let validate_inputs = |inputs: &Value| {
        if !input_schema.is_object() {
            return Ok(());
        }
        validate_against_schema(inputs, &input_schema, "Input")
    };
    let validated = (|| {
        validate_inputs(&normalized)?;
        #[cfg(feature = "macros")]
        if let Some(declared) = module.normalize_declared_inputs(&normalized)? {
            if declared != normalized {
                validate_inputs(&declared)?;
            }
            return Ok(declared);
        }
        Ok::<_, ModuleError>(normalized)
    })();
    let normalized = match validated {
        Ok(inputs) => inputs,
        Err(err) => {
            emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                Some(&handle),
                None,
                None,
                Some(p1_decision.verdict),
                p1_decision.rule_id.clone(),
                Some(AuthorizationPhase::PreExecute),
                AuditApprovalStatus::NotRequired,
                None,
                AuditOutcome::Error,
                &err.wire_code(),
                start_ms,
                clock,
            )
            .await;
            return Err(err);
        }
    };
    let digest = match canonical_args_digest(&normalized) {
        Ok(d) => d,
        Err(err) => {
            emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                Some(&handle),
                None,
                None,
                Some(p1_decision.verdict),
                p1_decision.rule_id.clone(),
                Some(AuthorizationPhase::PreExecute),
                AuditApprovalStatus::NotRequired,
                None,
                AuditOutcome::Error,
                &err.wire_code(),
                start_ms,
                clock,
            )
            .await;
            return Err(err);
        }
    };
    let redacted_in = redact_sensitive_with(&normalized, &input_schema, Some(redaction));
    let snapshot = InvocationSnapshot {
        registry_namespace: registry.registry_namespace().to_string(),
        resolved_module_id: module_id.to_string(),
        module_version: module_version.clone(),
        version_slot: handle.version_slot.clone(),
        registration_generation: handle.generation,
        caller_id: context.caller_id.clone(),
        identity_projection: identity_projection(context),
        inputs: normalized,
        canonical_args_digest: digest,
        redacted_inputs: redacted_in,
        digest_encoding_version: DIGEST_ENCODING_VERSION.to_string(),
    };
    if let Some(tr) = trace.as_deref_mut() {
        tr.record("input_validation", clock);
    }

    // Step 6: Post-Validation Authorization (rejects AllowConditional with PolicyEvaluationError BEFORE MODULE_DISABLED).
    let p2_req = AuthorizationRequest {
        module_id: module_id.to_string(),
        module_version,
        annotations: merged_ann.clone(),
        context: context.clone(),
        phase: AuthorizationPhase::PostValidation,
        inputs: Some(snapshot.inputs.clone()),
        canonical_args_digest: Some(snapshot.canonical_args_digest.clone()),
        caller_id: context.caller_id.clone(),
    };
    let p2_decision = if config.authorizer.is_none() && config.local_zero_config {
        AccessDecision::allow()
    } else {
        match authorize_phase(config.authorizer.as_ref(), &p2_req, clock).await {
            Ok(dec) => dec,
            Err(err) => {
                emit_safe_pre_dispatch_outcome(
                    config,
                    attempt_id,
                    context,
                    module_id,
                    Some(&handle),
                    Some(snapshot.canonical_args_digest.clone()),
                    Some(snapshot.redacted_inputs.clone()),
                    Some(p1_decision.verdict),
                    p1_decision.rule_id.clone(),
                    Some(AuthorizationPhase::PostValidation),
                    AuditApprovalStatus::NotRequired,
                    None,
                    AuditOutcome::Error,
                    &err.wire_code(),
                    start_ms,
                    clock,
                )
                .await;
                return Err(err);
            }
        }
    };
    if p2_decision.verdict == DecisionVerdict::Deny {
        emit_safe_pre_dispatch_outcome(
            config,
            attempt_id,
            context,
            module_id,
            Some(&handle),
            Some(snapshot.canonical_args_digest.clone()),
            Some(snapshot.redacted_inputs.clone()),
            Some(DecisionVerdict::Deny),
            p2_decision
                .rule_id
                .clone()
                .or_else(|| p1_decision.rule_id.clone()),
            Some(AuthorizationPhase::PostValidation),
            AuditApprovalStatus::NotRequired,
            None,
            AuditOutcome::Denied,
            "ACL_DENIED",
            start_ms,
            clock,
        )
        .await;
        return Err(ModuleError::acl_denied(
            context.caller_id.as_deref(),
            module_id,
        ));
    }

    // Deferred MODULE_DISABLED check after AllowConditional passes Step 6.
    if !registry.is_slot_enabled(module_id, Some(&handle.version_slot))? {
        emit_safe_pre_dispatch_outcome(
            config,
            attempt_id,
            context,
            module_id,
            Some(&handle),
            Some(snapshot.canonical_args_digest.clone()),
            Some(snapshot.redacted_inputs.clone()),
            Some(p2_decision.verdict),
            p2_decision
                .rule_id
                .clone()
                .or_else(|| p1_decision.rule_id.clone()),
            Some(AuthorizationPhase::PostValidation),
            AuditApprovalStatus::NotRequired,
            None,
            AuditOutcome::Error,
            "MODULE_DISABLED",
            start_ms,
            clock,
        )
        .await;
        return Err(ModuleError::new(
            ErrorCode::ModuleDisabled,
            format!("Module is disabled: {module_id}"),
        ));
    }
    if let Some(tr) = trace {
        tr.record("post_validation_authorization", clock);
    }

    Ok(Steps1To6 {
        module,
        merged_ann,
        timeout_annotations: descriptor.annotations.unwrap_or(live_ann),
        description: descriptor.description,
        tags: descriptor.tags,
        handle,
        snapshot,
        p1_decision,
        p2_decision,
        credential,
    })
}

struct Steps7And8 {
    approval_status: AuditApprovalStatus,
    approval_correlation_id: Option<String>,
    lease: Arc<GenerationLease>,
    release_guard: Arc<AttemptReleaseGuard>,
}

/// Shared RAII holder for Step 8 AdmissionPermits and Step 9 ResourceLeases.
/// Ensures `record_outcome()` runs once at settlement while `close()` and
/// `release_capacity()` run in reverse order ONLY after both settlement AND
/// any background producer task exit (EX-09).
struct AttemptReleaseGuard {
    permits: Mutex<Vec<Box<dyn AdmissionPermit>>>,
    resources: Mutex<Vec<Box<dyn ResourceLease>>>,
    deferred_uow: Mutex<Option<Box<dyn UnitOfWork>>>,
    generation_lease: Mutex<Option<Arc<GenerationLease>>>,
    attempt_guard: Mutex<Option<crate::executor::ActiveAttemptGuard>>,
    close_reason: Mutex<CloseReason>,
    recorded: AtomicBool,
}

impl AttemptReleaseGuard {
    fn new(permits: Vec<Box<dyn AdmissionPermit>>, lease: Arc<GenerationLease>) -> Self {
        Self {
            permits: Mutex::new(permits),
            resources: Mutex::new(Vec::new()),
            deferred_uow: Mutex::new(None),
            generation_lease: Mutex::new(Some(lease)),
            attempt_guard: Mutex::new(None),
            close_reason: Mutex::new(CloseReason::Completed),
            recorded: AtomicBool::new(false),
        }
    }

    fn push_resource(&self, lease: Box<dyn ResourceLease>) {
        self.resources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(lease);
    }

    fn set_deferred_uow(&self, uow: Box<dyn UnitOfWork>) {
        if let Some(guard) = uow.borrow_guard() {
            guard.seal();
        }
        *self
            .deferred_uow
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(uow);
    }

    fn set_attempt_guard(&self, guard: crate::executor::ActiveAttemptGuard) {
        *self
            .attempt_guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(guard);
    }

    fn set_close_reason(&self, reason: CloseReason) {
        *self
            .close_reason
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = reason;
    }

    fn take_generation_lease(&self) -> Option<Arc<GenerationLease>> {
        self.generation_lease
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    fn record_outcome_once(&self, facts: &PermitOutcomeFacts) {
        if self.recorded.swap(true, Ordering::AcqRel) {
            return;
        }
        let permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for p in permits.iter() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                p.record_outcome(facts);
            }));
        }
    }

    async fn release_async(self: Arc<Self>) {
        if let Ok(owned) = Arc::try_unwrap(self) {
            let reason = *owned
                .close_reason
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let deferred_uow = owned
                .deferred_uow
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(uow) = deferred_uow {
                if let Some(guard) = uow.borrow_guard() {
                    guard.seal_and_wait().await;
                }
                let _ = uow.rollback().await;
            }
            let resources = std::mem::take(
                &mut *owned
                    .resources
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            for lease in resources.into_iter().rev() {
                let _ = lease.close(reason).await;
            }
            let permits = std::mem::take(
                &mut *owned
                    .permits
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            for permit in permits.into_iter().rev() {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    permit.release_capacity();
                }));
            }
            drop(owned.take_generation_lease());
            let _attempt_guard = owned
                .attempt_guard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
        }
        // Otherwise a background producer still holds an Arc clone and Drop will
        // rollback deferred_uow, close resources, release permits, and retire the lease and attempt
        // once the producer actually exits.
    }
}

impl Drop for AttemptReleaseGuard {
    fn drop(&mut self) {
        let reason = *self
            .close_reason
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let deferred_uow = self
            .deferred_uow
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let resources = std::mem::take(
            &mut *self
                .resources
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let permits = std::mem::take(
            &mut *self
                .permits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let attempt_guard = self
            .attempt_guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let generation_lease = self.take_generation_lease();
        if deferred_uow.is_none() && resources.is_empty() {
            for permit in permits.into_iter().rev() {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    permit.release_capacity();
                }));
            }
            drop(generation_lease);
            drop(attempt_guard);
        } else {
            let cleanup = async move {
                if let Some(uow) = deferred_uow {
                    if let Some(guard) = uow.borrow_guard() {
                        guard.seal_and_wait().await;
                    }
                    let _ = uow.rollback().await;
                }
                for lease in resources.into_iter().rev() {
                    let _ = lease.close(reason).await;
                }
                for permit in permits.into_iter().rev() {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        permit.release_capacity();
                    }));
                }
                drop(generation_lease);
                drop(attempt_guard);
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(cleanup);
            } else if let Ok(rt) = crate::internal_runtime::background_runtime() {
                rt.spawn(cleanup);
            }
        }
    }
}

/// Scoped RAII guard for Step 8.0 permits during admission: if any later Step 8
/// check fails before returning `Steps7And8`, `Drop` records non-dispatched abort
/// and releases permits in reverse order (EX-03, EX-10).
struct Step8PermitGuard {
    permits: Vec<Box<dyn AdmissionPermit>>,
    audit_disabled: bool,
    audit_status: Option<AuditStatus>,
    abort_error_code: Option<String>,
    armed: bool,
}

impl Step8PermitGuard {
    fn new(audit_disabled: bool) -> Self {
        Self {
            permits: Vec::new(),
            audit_disabled,
            audit_status: None,
            abort_error_code: None,
            armed: true,
        }
    }

    fn set_abort_code(&mut self, code: impl Into<String>) {
        self.abort_error_code = Some(code.into());
    }

    fn set_abort(&mut self, code: impl Into<String>, status: AuditStatus) {
        self.set_abort_code(code);
        self.audit_status = Some(status);
    }

    fn disarm(mut self) -> Vec<Box<dyn AdmissionPermit>> {
        self.armed = false;
        std::mem::take(&mut self.permits)
    }
}

impl Drop for Step8PermitGuard {
    fn drop(&mut self) {
        if !self.armed || self.permits.is_empty() {
            return;
        }
        let audit_status = self.audit_status.unwrap_or(if self.audit_disabled {
            AuditStatus::Disabled
        } else {
            AuditStatus::Recorded
        });
        let facts = PermitOutcomeFacts {
            dispatched: false,
            execution_state: ExecutionState::NotExecuted,
            module_outcome: ModuleOutcome::Unknown,
            commit_state: CommitState::NotApplicable,
            audit_status,
            error_code: self.abort_error_code.clone(),
            timed_out: self.abort_error_code.as_deref() == Some("MODULE_TIMEOUT"),
            cancelled: self.abort_error_code.as_deref() == Some("EXECUTION_CANCELLED"),
        };
        for p in &self.permits {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                p.record_outcome(&facts);
            }));
        }
        for p in self.permits.iter().rev() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                p.release_capacity();
            }));
        }
    }
}

async fn await_approval_with_deadline<T, F>(
    fut: F,
    context: &Context<Value>,
    clock: &dyn Clock,
) -> Result<Result<T, ModuleError>, bool>
where
    F: Future<Output = Result<T, ModuleError>>,
{
    let deadline_ms = context.runtime.governed_deadline_ms;
    if let Some(dl) = deadline_ms {
        if clock.monotonic_ms() >= dl {
            if let Some(tok) = &context.cancel_token {
                tok.cancel_with_reason(CancelReason::Timeout);
            }
            return Err(true);
        }
    }
    match (&context.cancel_token, deadline_ms) {
        (Some(tok), Some(dl)) => {
            tokio::select! {
                biased;
                () = tok.cancelled() => Err(true),
                () = clock.sleep_until_ms(dl) => {
                    tok.cancel_with_reason(CancelReason::Timeout);
                    Err(true)
                }
                res = fut => Ok(res),
            }
        }
        (Some(tok), None) => {
            tokio::select! {
                biased;
                () = tok.cancelled() => Err(true),
                res = fut => Ok(res),
            }
        }
        (None, Some(dl)) => {
            tokio::select! {
                biased;
                () = clock.sleep_until_ms(dl) => Err(true),
                res = fut => Ok(res),
            }
        }
        (None, None) => Ok(fut.await),
    }
}

pub(crate) fn sanitize_error_message(error_code: &str, raw_message: &str) -> String {
    match error_code {
        "MODULE_EXECUTE_ERROR" => "Module execution failed".to_string(),
        "RESOURCE_ACQUISITION_FAILED" => "Resource acquisition failed".to_string(),
        "TRANSACTION_BEGIN_FAILED" => "Transaction begin failed".to_string(),
        "GENERAL_INTERNAL_ERROR" => "Internal execution error".to_string(),
        "POLICY_EVALUATION_ERROR" => "Policy evaluation error".to_string(),
        _ => raw_message.to_string(),
    }
}

fn strip_required_deep(schema: &Value) -> Value {
    match schema {
        Value::Array(arr) => Value::Array(arr.iter().map(strip_required_deep).collect()),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if k == "required" {
                    continue;
                }
                if matches!(
                    k.as_str(),
                    "properties" | "$defs" | "definitions" | "patternProperties"
                ) {
                    if let Value::Object(sub) = v {
                        let mut p_out = Map::new();
                        for (pk, pv) in sub {
                            p_out.insert(pk.clone(), strip_required_deep(pv));
                        }
                        out.insert(k.clone(), Value::Object(p_out));
                    } else {
                        out.insert(k.clone(), v.clone());
                    }
                } else if matches!(
                    k.as_str(),
                    "allOf"
                        | "anyOf"
                        | "oneOf"
                        | "additionalProperties"
                        | "items"
                        | "prefixItems"
                        | "additionalItems"
                ) {
                    out.insert(k.clone(), strip_required_deep(v));
                } else {
                    out.insert(k.clone(), v.clone());
                }
            }
            Value::Object(out)
        }
        _ => schema.clone(),
    }
}

fn validate_stream_chunk_against_schema(
    output_schema: &Value,
    chunk: &Value,
) -> Result<(), ModuleError> {
    if !output_schema.is_object() {
        return Ok(());
    }
    let partial = strip_required_deep(output_schema);
    validate_against_schema(chunk, &partial, "Output")
}

struct Step9OpenError {
    error: ModuleError,
    execution_state: ExecutionState,
    commit_state: CommitState,
    module_outcome: ModuleOutcome,
}

fn step9_open_error(error: ModuleError, commit_state: CommitState) -> Step9OpenError {
    let execution_state = match error.wire_code().as_ref() {
        "RESOURCE_ACQUISITION_FAILED" | "TRANSACTION_BEGIN_FAILED" => ExecutionState::Unknown,
        _ => ExecutionState::NotExecuted,
    };
    let module_outcome = if error.code == ErrorCode::ExecutionCancelled {
        ModuleOutcome::Cancelled
    } else {
        ModuleOutcome::Unknown
    };
    Step9OpenError {
        error,
        execution_state,
        commit_state,
        module_outcome,
    }
}

enum Acquisition<T> {
    Ready(T),
    Failed(Box<ModuleError>),
    Interrupted { started: bool },
}

/// Keep the normal acquisition inline. On interruption, let a cooperative factory
/// finish cleanup under the same attempt guard as the module would have held.
async fn await_acquisition<T, F>(
    scope: &ResourceScope,
    clock: &dyn Clock,
    guard: &Arc<AttemptReleaseGuard>,
    budget: Option<&Arc<crate::call_budget::ActiveBudget>>,
    acquire: impl FnOnce(ResourceScope) -> F,
    retain_late: fn(&AttemptReleaseGuard, T),
) -> Acquisition<T>
where
    T: Send + 'static,
    F: Future<Output = Result<T, ModuleError>> + Send + 'static,
{
    let token = &scope.cancel_token;
    let (cancel_token, observed) = token.observe_cancellation();
    let mut pending = Box::pin(acquire(ResourceScope {
        cancel_token,
        ..scope.clone()
    }));
    let mut started = false;
    tokio::select! {
        biased;
        () = token.cancelled() => {},
        () = wait_for_execution_deadline(clock, scope.deadline_ms) => {
            token.cancel_with_reason(CancelReason::Timeout);
        }
        result = async {
            started = true;
            (&mut pending).await
        } => return match result {
            Ok(resource) => Acquisition::Ready(resource),
            Err(error) => Acquisition::Failed(Box::new(error)),
        },
    }
    // Never start a factory in the cleanup task if the deadline won the first poll.
    if !started {
        return Acquisition::Interrupted { started };
    }
    let guard = Arc::clone(guard);
    let budget = budget.cloned();
    let task_token = token.clone();
    token.spawn_tracked(async move {
        let _budget = budget;
        if let Some(Ok(resource)) =
            poll_until_cancelled_or_cleaned(pending, &task_token, &observed).await
        {
            retain_late(&guard, resource);
        }
        guard.release_async().await;
    });
    Acquisition::Interrupted { started }
}

// Keep resource acquisition together with each failure path that unwinds it.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn open_step9_resources(
    config: &GovernedConfig,
    context: &mut Context<Value>,
    module_id: &str,
    attempt_id: &str,
    generation: u64,
    clock: &dyn Clock,
    deadline_ms: Option<i64>,
    timeout_ms: u64,
    is_stream: bool,
    release_guard: &Arc<AttemptReleaseGuard>,
    budget: Option<&Arc<crate::call_budget::ActiveBudget>>,
) -> Result<(Option<Box<dyn UnitOfWork>>, CommitState), Step9OpenError> {
    if is_stream && config.unit_of_work_factory.is_some() {
        return Err(Step9OpenError {
            error: ModuleError::new(
                ErrorCode::Official("CONFIG_INVALID"),
                "UnitOfWorkFactory is not permitted on streaming invocations",
            ),
            execution_state: ExecutionState::NotExecuted,
            commit_state: CommitState::NotApplicable,
            module_outcome: ModuleOutcome::Unknown,
        });
    }
    let partition_id = trusted_partition_id(context);
    let scope = ResourceScope {
        partition_id,
        module_id: module_id.to_string(),
        caller_id: context.caller_id.clone(),
        attempt_id: attempt_id.to_string(),
        generation,
        deadline_ms,
        cancel_token: context.cancel_token.clone().unwrap_or_default(),
    };

    let initial_commit_state = if config.unit_of_work_factory.is_some() {
        CommitState::NotStarted
    } else {
        CommitState::NotApplicable
    };
    let interrupted = |started| {
        let err = execution_interruption(module_id, context, clock, deadline_ms, timeout_ms)?;
        release_guard.set_close_reason(interruption_close_reason(&err));
        let mut failure = step9_open_error(err, initial_commit_state);
        if started {
            failure.execution_state = ExecutionState::Unknown;
        }
        Some(failure)
    };
    // Once a factory has been polled, a lost response cannot establish that
    // it performed no work. In particular, a failed begin may have opened a
    // transaction even though no handle was returned to the runtime.
    let failed = |error: ModuleError, beginning: bool| {
        let commit_state = if beginning {
            CommitState::Unknown
        } else {
            initial_commit_state
        };
        if let Some(mut failure) = interrupted(true) {
            failure.commit_state = commit_state;
            return failure;
        }
        let error = if matches!(
            error.code,
            ErrorCode::ModuleTimeout
                | ErrorCode::ExecutionCancelled
                | ErrorCode::CallBudgetExceeded
        ) {
            release_guard.set_close_reason(interruption_close_reason(&error));
            error
        } else {
            release_guard.set_close_reason(CloseReason::AcquisitionFailed);
            let (code, message) = if beginning {
                ("TRANSACTION_BEGIN_FAILED", "UnitOfWork begin failed")
            } else {
                (
                    "RESOURCE_ACQUISITION_FAILED",
                    "ResourceFactory acquisition failed",
                )
            };
            ModuleError::new(ErrorCode::Official(code), message)
        };
        let mut failure = step9_open_error(error.with_retryable(false), commit_state);
        failure.execution_state = ExecutionState::Unknown;
        failure
    };
    let mut injected: HashMap<String, Arc<dyn std::any::Any + Send + Sync>> = HashMap::new();
    if let Some(failure) = interrupted(false) {
        return Err(failure);
    }

    for factory in &config.resource_factories {
        let key_name = factory.inject_key_name();
        if injected.contains_key(key_name) {
            release_guard.set_close_reason(CloseReason::AcquisitionFailed);
            let mut err = ModuleError::new(
                ErrorCode::Official("RESOURCE_ACQUISITION_FAILED"),
                format!("Duplicate InjectKey registered: '{key_name}'"),
            );
            err.retryable = Some(false);
            return Err(step9_open_error(err, initial_commit_state));
        }
        for dep in factory.depends_on() {
            if !injected.contains_key(dep) {
                release_guard.set_close_reason(CloseReason::AcquisitionFailed);
                let mut err = ModuleError::new(
                    ErrorCode::Official("RESOURCE_ACQUISITION_FAILED"),
                    format!("Missing dependency InjectKey '{dep}' for '{key_name}'"),
                );
                err.retryable = Some(false);
                return Err(step9_open_error(err, initial_commit_state));
            }
        }
        let ro_map = ReadonlyResourceMap::from_filtered(&injected, factory.depends_on());
        let opener = Arc::clone(factory);
        match await_acquisition(
            &scope,
            clock,
            release_guard,
            budget,
            move |scope| async move { opener.open(&scope, &ro_map).await },
            AttemptReleaseGuard::push_resource,
        )
        .await
        {
            Acquisition::Interrupted { started } => {
                return Err(
                    interrupted(started || !injected.is_empty()).expect("acquisition cancelled")
                );
            }
            Acquisition::Ready(r_lease) => {
                injected.insert(key_name.to_string(), r_lease.value());
                // Register ownership immediately so Drop/release_async closes this lease
                // even if a subsequent factory open or stream pull is cancelled/dropped.
                release_guard.push_resource(r_lease);
                if let Some(failure) = interrupted(true) {
                    return Err(failure);
                }
            }
            Acquisition::Failed(error) => return Err(failed(*error, false)),
        }
    }

    let uow = if let Some(uow_factory) = &config.unit_of_work_factory {
        let key_name = uow_factory.inject_key_name();
        if injected.contains_key(key_name) {
            release_guard.set_close_reason(CloseReason::AcquisitionFailed);
            let mut err = ModuleError::new(
                ErrorCode::Official("TRANSACTION_BEGIN_FAILED"),
                format!("Duplicate InjectKey for UnitOfWork: '{key_name}'"),
            );
            err.retryable = Some(false);
            return Err(step9_open_error(err, initial_commit_state));
        }
        for dep in uow_factory.depends_on() {
            if !injected.contains_key(dep) {
                release_guard.set_close_reason(CloseReason::AcquisitionFailed);
                let mut err = ModuleError::new(
                    ErrorCode::Official("TRANSACTION_BEGIN_FAILED"),
                    format!("Missing dependency InjectKey '{dep}' for UnitOfWork '{key_name}'"),
                );
                err.retryable = Some(false);
                return Err(step9_open_error(err, initial_commit_state));
            }
        }
        let ro_map = ReadonlyResourceMap::from_filtered(&injected, uow_factory.depends_on());
        let opener = Arc::clone(uow_factory);
        match await_acquisition(
            &scope,
            clock,
            release_guard,
            budget,
            move |scope| async move { opener.begin(&scope, &ro_map).await },
            AttemptReleaseGuard::set_deferred_uow,
        )
        .await
        {
            Acquisition::Interrupted { started } => {
                let mut failure = interrupted(started || !injected.is_empty())
                    .expect("transaction begin cancelled");
                if started {
                    failure.commit_state = CommitState::Unknown;
                }
                return Err(failure);
            }
            Acquisition::Ready(tx) => {
                if let Some(mut failure) = interrupted(true) {
                    if let Some(guard) = tx.borrow_guard() {
                        guard.seal_and_wait().await;
                    }
                    match tx.rollback().await.state {
                        RollbackResultState::RolledBack => {
                            failure.commit_state = CommitState::RolledBack;
                        }
                        RollbackResultState::Unknown => {
                            failure.error = ModuleError::new(
                                ErrorCode::Official("TRANSACTION_ROLLBACK_FAILED"),
                                "UnitOfWork rollback confirmation failed; reconcile transaction state",
                            ).with_retryable(false);
                            failure.commit_state = CommitState::Unknown;
                        }
                    }
                    return Err(failure);
                }
                // Bind ONLY the restricted scoped business view, never the UnitOfWork controller.
                injected.insert(key_name.to_string(), tx.value());
                Some(tx)
            }
            Acquisition::Failed(error) => return Err(failed(*error, true)),
        }
    } else {
        None
    };

    context.runtime.injected_resources = Arc::new(injected);
    Ok((uow, initial_commit_state))
}

async fn consume_with_cancel_and_deadline(
    handler: &Arc<dyn ApprovalHandler>,
    cred: &str,
    binding: &ApprovalBinding,
    context: &Context<Value>,
    clock: &dyn Clock,
) -> Result<crate::approval::ApprovalConsumeResult, bool> {
    // Returns Err(true) if cancelled/timed out, Err(false) if handler returned error.
    let deadline_ms = context.runtime.governed_deadline_ms;
    if let Some(dl) = deadline_ms {
        if clock.monotonic_ms() >= dl {
            if let Some(tok) = &context.cancel_token {
                tok.cancel_with_reason(CancelReason::Timeout);
            }
            return Err(true);
        }
    }
    let now_ms = clock.monotonic_ms();
    let consume_fut = handler.consume_approval(cred, binding, now_ms);
    match (&context.cancel_token, deadline_ms) {
        (Some(tok), Some(dl)) => {
            tokio::select! {
                biased;
                () = tok.cancelled() => Err(true),
                () = clock.sleep_until_ms(dl) => {
                    tok.cancel_with_reason(CancelReason::Timeout);
                    Err(true)
                }
                res = consume_fut => res.map_err(|_| false),
            }
        }
        (Some(tok), None) => {
            tokio::select! {
                biased;
                () = tok.cancelled() => Err(true),
                res = consume_fut => res.map_err(|_| false),
            }
        }
        (None, Some(dl)) => {
            tokio::select! {
                biased;
                () = clock.sleep_until_ms(dl) => Err(true),
                res = consume_fut => res.map_err(|_| false),
            }
        }
        (None, None) => consume_fut.await.map_err(|_| false),
    }
}

async fn wait_for_execution_deadline(clock: &dyn Clock, deadline_ms: Option<i64>) {
    match deadline_ms {
        Some(deadline) => clock.sleep_until_ms(deadline).await,
        None => std::future::pending().await,
    }
}

/// Give the module's pending poll the first chance to observe cancellation.
/// Once it acknowledges the signal, keep its lease until cleanup completes.
/// Otherwise drop the pending Rust future to release its owned resources.
async fn poll_until_cancelled_or_cleaned<F: Future>(
    future: F,
    token: &CancelToken,
    cancellation_observed: &AtomicBool,
) -> Option<F::Output> {
    tokio::pin!(future);
    tokio::select! {
        biased;
        value = &mut future => Some(value),
        () = token.cancelled() => {
            if cancellation_observed.load(Ordering::Acquire) {
                Some(future.await)
            } else {
                None
            }
        }
    }
}

/// Share a generation lease between Step 11 and the tracked module task so
/// audit and cooperative cleanup can settle in either order.
// Pass the lease, guard, and budget explicitly so the tracked task holds each until cleanup.
#[allow(clippy::too_many_arguments)]
async fn execute_tracked_unary(
    admission: &Steps1To6,
    context: &Context<Value>,
    lease: Arc<GenerationLease>,
    release_guard: Arc<AttemptReleaseGuard>,
    budget: Option<Arc<crate::call_budget::ActiveBudget>>,
    clock: &Arc<dyn Clock>,
    deadline_ms: Option<i64>,
    timeout_ms: u64,
) -> Result<Value, ModuleError> {
    let module_id = &admission.handle.module_id;
    let token = context
        .cancel_token
        .as_ref()
        .expect("governed invocation has a token");
    token.check_for(module_id)?;
    let task_module_id = module_id.clone();
    let task_token = token.clone();
    let module = Arc::clone(&admission.module);
    let inputs = admission.snapshot.inputs.clone();
    let (module_token, cancellation_observed) = token.observe_cancellation();
    let mut exec_ctx = context.clone();
    exec_ctx.cancel_token = Some(module_token);
    let dispatch_clock = Arc::clone(clock);
    let invocation = token.spawn_tracked(
        async move {
            let _lease = lease;
            let _release_guard = release_guard;
            let _budget = budget;
            task_token.check_for(&task_module_id)?;
            if let Some(error) = execution_interruption(
                &task_module_id,
                &exec_ctx,
                dispatch_clock.as_ref(),
                deadline_ms,
                timeout_ms,
            ) {
                return Err(error);
            }
            let output = poll_until_cancelled_or_cleaned(
                module.execute(inputs, &exec_ctx),
                &task_token,
                &cancellation_observed,
            )
            .await
            .unwrap_or_else(|| Err(deadline_race_error(&task_module_id, &exec_ctx, timeout_ms)))?;
            if !output.is_object() {
                let reason = if output.is_null() {
                    "Return value cannot be None"
                } else {
                    "Return value must be Map"
                };
                return Err(ModuleError::new(ErrorCode::ModuleExecuteError, reason));
            }
            Ok(output)
        }
        .instrument(tracing::Span::current()),
    );
    tokio::select! {
        biased;
        () = token.cancelled() => Err(deadline_race_error(module_id, context, timeout_ms)),
        () = wait_for_execution_deadline(clock.as_ref(), deadline_ms) => {
            token.cancel_with_reason(CancelReason::Timeout);
            Err(deadline_race_error(module_id, context, timeout_ms))
        }
        result = invocation => result.map_err(|error| ModuleError::new(
            ErrorCode::GeneralInternalError,
            format!("Module execution task failed: {error}"),
        ))?,
    }
}

type ChunkDelivery = tokio::sync::oneshot::Sender<Option<Result<Value, ModuleError>>>;

/// Poll the producer on demand, holding its lease through cooperative cleanup.
fn track_native_producer(
    mut producer: crate::module::ChunkStream,
    token: &CancelToken,
    cancellation_observed: Arc<AtomicBool>,
    lease: Arc<GenerationLease>,
    release_guard: Arc<AttemptReleaseGuard>,
    budget: Option<Arc<crate::call_budget::ActiveBudget>>,
) -> crate::module::ChunkStream {
    let (requests, mut demand) = tokio::sync::mpsc::channel::<ChunkDelivery>(1);
    let task_token = token.clone();
    token.spawn_tracked(
        async move {
            let _lease = lease;
            let _release_guard = release_guard;
            let _budget = budget;
            while let Some(send) = demand.recv().await {
                let poll = std::panic::AssertUnwindSafe(producer.next()).catch_unwind();
                let Some(result) =
                    poll_until_cancelled_or_cleaned(poll, &task_token, &cancellation_observed)
                        .await
                else {
                    break;
                };
                let item = result.unwrap_or_else(|_| {
                    Some(Err(ModuleError::new(
                        ErrorCode::GeneralInternalError,
                        "Streaming executor panicked.",
                    )))
                });
                let finished = !matches!(item, Some(Ok(_)));
                if send.send(item).is_err() || finished {
                    break;
                }
            }
            drop(producer);
        }
        .instrument(tracing::Span::current()),
    );
    Box::pin(async_stream::stream! {
        loop {
            let (send, received) = tokio::sync::oneshot::channel();
            if requests.send(send).await.is_err() {
                yield Err(ModuleError::new(ErrorCode::GeneralInternalError, "Stream producer task stopped"));
                break;
            }
            match received.await {
                Ok(Some(item)) => yield item,
                Ok(None) => break,
                Err(_) => {
                    yield Err(ModuleError::new(ErrorCode::GeneralInternalError, "Stream producer task stopped"));
                    break;
                }
            }
        }
    })
}

fn step8_approval_denied(
    reason: impl Into<String>,
    attempt_id: &str,
    trace_id: &str,
) -> ModuleError {
    let mut err = ModuleError::new(ErrorCode::ApprovalDenied, reason);
    err.details.insert(
        "execution_state".to_string(),
        Value::String("not_executed".to_string()),
    );
    err.details
        .insert("executed".to_string(), Value::Bool(false));
    err.details.insert(
        "attempt_id".to_string(),
        Value::String(attempt_id.to_string()),
    );
    err.details
        .insert("trace_id".to_string(), Value::String(trace_id.to_string()));
    err
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn admit_steps_7_and_8(
    registry: &Registry,
    config: &GovernedConfig,
    module_id: &str,
    s16: &Steps1To6,
    context: &mut Context<Value>,
    attempt_id: &str,
    start_ms: i64,
    clock: &dyn Clock,
    recorder: Option<&StreamRecorder>,
    mut trace: Option<&mut StepTraceRecorder<'_>>,
) -> Result<Steps7And8, ModuleError> {
    let handle = &s16.handle;
    let snapshot = &s16.snapshot;
    let merged_ann = &s16.merged_ann;
    let p1_decision = &s16.p1_decision;
    let p2_decision = &s16.p2_decision;
    let auth_rule_id = p2_decision
        .rule_id
        .clone()
        .or_else(|| p1_decision.rule_id.clone());

    // Step 7: Merged Approval Gate & Read-Only Credential Verification.
    let policy = ExecutionPolicy::effective(config.policy.as_deref());
    let policy_decision = policy.resolve(module_id, Some(merged_ann));
    let policy_requires = policy_decision.needs_approval;
    let needs_approval = merged_ann.requires_approval
        || policy_requires
        || p1_decision.verdict == DecisionVerdict::RequireApproval
        || p1_decision.approval_required
        || p2_decision.verdict == DecisionVerdict::RequireApproval
        || p2_decision.approval_required;

    let approval_scope = {
        let entry_id = config
            .entry_scope
            .as_ref()
            .map_or_else(|| "default".to_string(), |s| s.entry_id.clone());
        let partition_id = trusted_partition_id(context);
        let authority_scope = if let Some(ident) = context.identity.as_ref() {
            let permissions: Vec<String> = ident
                .attrs()
                .get("permissions")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let scopes = ident.scopes().unwrap_or_default().iter().cloned();
            let mut delegation_chain: Vec<String> = ident
                .lineage()
                .map(|actor| actor.id().to_string())
                .collect();
            delegation_chain.reverse();
            let mut constraints = std::collections::BTreeMap::new();
            if let Some(issuer) = ident.issuer().filter(|s| !s.is_empty()) {
                constraints.insert("issuer".to_string(), Value::String(issuer.to_string()));
            }
            if !ident.identity_type().is_empty() {
                constraints.insert(
                    "identity_type".to_string(),
                    Value::String(ident.identity_type().to_string()),
                );
            }
            crate::approval_scope::AuthorityScope::canonical(
                permissions,
                ident.roles().to_vec(),
                scopes,
                delegation_chain,
                constraints,
            )
        } else {
            crate::approval_scope::AuthorityScope::default()
        };
        let revocation_epoch = config.entry_scope.as_ref().map_or(0, |scope| {
            scope
                .partition_revocation_epochs
                .get(&partition_id)
                .copied()
                .unwrap_or(scope.revocation_epoch)
        });
        let req_val = serde_json::json!({
            "ann_destructive": merged_ann.destructive,
            "ann_requires_approval": merged_ann.requires_approval,
            "needs_approval": needs_approval,
            "p1_metadata": p1_decision.approval_metadata,
            "p1_requires": p1_decision.verdict == DecisionVerdict::RequireApproval || p1_decision.approval_required,
            "p2_metadata": p2_decision.approval_metadata,
            "p2_requires": p2_decision.verdict == DecisionVerdict::RequireApproval || p2_decision.approval_required,
            "policy_requires": policy_requires,
        });
        let req_digest = final_arguments_digest(&req_val)?;
        crate::approval_scope::ApprovalScope {
            entry_id,
            partition_id,
            authority_scope,
            approval_requirement_digest: req_digest,
            revocation_epoch,
        }
    };

    let binding = ApprovalBinding {
        registry_namespace: snapshot.registry_namespace.clone(),
        resolved_module_id: snapshot.resolved_module_id.clone(),
        module_version: snapshot.module_version.clone(),
        version_slot: snapshot.version_slot.clone(),
        registration_generation: snapshot.registration_generation,
        caller_id: snapshot.caller_id.clone(),
        identity_projection: snapshot.identity_projection.clone(),
        canonical_args_digest: snapshot.canonical_args_digest.clone(),
        digest_encoding_version: snapshot.digest_encoding_version.clone(),
        scope: Some(approval_scope),
    };

    let mut approval_correlation_id: Option<String> = None;
    let mut approval_status = AuditApprovalStatus::NotRequired;

    if let Some(cred) = s16.credential.as_deref() {
        let Some(handler) = &config.approval_handler else {
            emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                Some(handle),
                Some(snapshot.canonical_args_digest.clone()),
                Some(snapshot.redacted_inputs.clone()),
                Some(p2_decision.verdict),
                auth_rule_id.clone(),
                Some(AuthorizationPhase::PostValidation),
                AuditApprovalStatus::Rejected,
                None,
                AuditOutcome::Error,
                "APPROVAL_DENIED",
                start_ms,
                clock,
            )
            .await;
            return Err(ModuleError::new(
                ErrorCode::ApprovalDenied,
                "Resume credential supplied but no ApprovalHandler is configured",
            ));
        };
        let ver = match await_approval_with_deadline(
            handler.verify_approval(cred, &binding, clock.monotonic_ms()),
            context,
            clock,
        )
        .await
        {
            Ok(Ok(ver)) => ver,
            Err(true) => {
                let err = deadline_race_error(module_id, context, 0);
                emit_safe_pre_dispatch_outcome(
                    config,
                    attempt_id,
                    context,
                    module_id,
                    Some(handle),
                    Some(snapshot.canonical_args_digest.clone()),
                    Some(snapshot.redacted_inputs.clone()),
                    Some(p2_decision.verdict),
                    auth_rule_id.clone(),
                    Some(AuthorizationPhase::PostValidation),
                    if err.code == ErrorCode::ModuleTimeout {
                        AuditApprovalStatus::Timeout
                    } else {
                        AuditApprovalStatus::Rejected
                    },
                    None,
                    if err.code == ErrorCode::ExecutionCancelled {
                        AuditOutcome::Cancelled
                    } else {
                        AuditOutcome::Error
                    },
                    &err.wire_code(),
                    start_ms,
                    clock,
                )
                .await;
                return Err(err);
            }
            _ => {
                emit_safe_pre_dispatch_outcome(
                    config,
                    attempt_id,
                    context,
                    module_id,
                    Some(handle),
                    Some(snapshot.canonical_args_digest.clone()),
                    Some(snapshot.redacted_inputs.clone()),
                    Some(p2_decision.verdict),
                    auth_rule_id.clone(),
                    Some(AuthorizationPhase::PostValidation),
                    AuditApprovalStatus::Rejected,
                    None,
                    AuditOutcome::Error,
                    "APPROVAL_DENIED",
                    start_ms,
                    clock,
                )
                .await;
                return Err(ModuleError::new(
                    ErrorCode::ApprovalDenied,
                    "Approval verification failed",
                ));
            }
        };
        approval_correlation_id = safe_correlation_id(ver.approval_correlation_id, Some(cred));
        if !ver.valid {
            emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                Some(handle),
                Some(snapshot.canonical_args_digest.clone()),
                Some(snapshot.redacted_inputs.clone()),
                Some(p2_decision.verdict),
                auth_rule_id.clone(),
                Some(AuthorizationPhase::PostValidation),
                AuditApprovalStatus::Rejected,
                approval_correlation_id.clone(),
                AuditOutcome::Error,
                "APPROVAL_DENIED",
                start_ms,
                clock,
            )
            .await;
            return Err(ModuleError::new(
                ErrorCode::ApprovalDenied,
                "Approval verification rejected",
            ));
        }
        approval_status = AuditApprovalStatus::Approved;
    } else if needs_approval {
        let Some(handler) = &config.approval_handler else {
            emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                Some(handle),
                Some(snapshot.canonical_args_digest.clone()),
                Some(snapshot.redacted_inputs.clone()),
                Some(p2_decision.verdict),
                auth_rule_id.clone(),
                Some(AuthorizationPhase::PostValidation),
                AuditApprovalStatus::Rejected,
                None,
                AuditOutcome::Error,
                "APPROVAL_DENIED",
                start_ms,
                clock,
            )
            .await;
            return Err(ModuleError::new(
                ErrorCode::ApprovalDenied,
                "Approval required in Governed Assembly Mode but no ApprovalHandler is configured",
            ));
        };
        // §7.4 rule 3: whatever source raised the requirement — annotation,
        // policy or an ACL decision — the handler must observe the EFFECTIVE
        // value, not the module's raw annotation.
        let mut effective_ann = merged_ann.clone();
        effective_ann.requires_approval = true;
        effective_ann.destructive |= policy_decision.destructive;
        let req = ApprovalRequest {
            module_id: module_id.to_string(),
            arguments: snapshot.redacted_inputs.clone(),
            module_version: Some(snapshot.module_version.clone()),
            canonical_args_digest: Some(snapshot.canonical_args_digest.clone()),
            context: Some(context.clone()),
            annotations: effective_ann,
            description: Some(s16.description.clone()),
            tags: s16.tags.clone(),
            caller_id: context.caller_id.clone(),
            action: module_id.to_string(),
            binding: Some(binding.clone()),
            attempt_id: Some(attempt_id.to_string()),
            audit_required: !config.audit_disabled
                && config.audit_failure_policy == AuditFailurePolicy::FailClosed,
            ..ApprovalRequest::default()
        };
        let res = match await_approval_with_deadline(handler.request_approval(&req), context, clock)
            .await
        {
            Ok(Ok(res)) => res,
            Err(true) => {
                let err = deadline_race_error(module_id, context, 0);
                emit_safe_pre_dispatch_outcome(
                    config,
                    attempt_id,
                    context,
                    module_id,
                    Some(handle),
                    Some(snapshot.canonical_args_digest.clone()),
                    Some(snapshot.redacted_inputs.clone()),
                    Some(p2_decision.verdict),
                    auth_rule_id.clone(),
                    Some(AuthorizationPhase::PostValidation),
                    if err.code == ErrorCode::ModuleTimeout {
                        AuditApprovalStatus::Timeout
                    } else {
                        AuditApprovalStatus::Rejected
                    },
                    None,
                    if err.code == ErrorCode::ExecutionCancelled {
                        AuditOutcome::Cancelled
                    } else {
                        AuditOutcome::Error
                    },
                    &err.wire_code(),
                    start_ms,
                    clock,
                )
                .await;
                return Err(err);
            }
            _ => {
                emit_safe_pre_dispatch_outcome(
                    config,
                    attempt_id,
                    context,
                    module_id,
                    Some(handle),
                    Some(snapshot.canonical_args_digest.clone()),
                    Some(snapshot.redacted_inputs.clone()),
                    Some(p2_decision.verdict),
                    auth_rule_id.clone(),
                    Some(AuthorizationPhase::PostValidation),
                    AuditApprovalStatus::Rejected,
                    None,
                    AuditOutcome::Error,
                    "APPROVAL_DENIED",
                    start_ms,
                    clock,
                )
                .await;
                return Err(ModuleError::new(
                    ErrorCode::ApprovalDenied,
                    "Approval request failed",
                ));
            }
        };
        approval_correlation_id =
            safe_correlation_id(res.observable_id(None).map(str::to_owned), None);
        match res.status.as_str() {
            "approved" => approval_status = AuditApprovalStatus::Approved,
            "pending" => {
                let pending_record = make_audit_record(
                    attempt_id,
                    AuditPhase::Outcome,
                    context,
                    module_id,
                    Some(handle),
                    Some(snapshot.canonical_args_digest.clone()),
                    Some(snapshot.redacted_inputs.clone()),
                    None,
                    Some(p2_decision.verdict),
                    auth_rule_id.clone(),
                    Some(AuthorizationPhase::PostValidation),
                    AuditApprovalStatus::Pending,
                    approval_correlation_id.clone(),
                    ExecutionState::NotExecuted,
                    AuditOutcome::Error,
                    Some("APPROVAL_PENDING".to_string()),
                    start_ms,
                    clock,
                );
                let pending_audit_id = pending_record.audit_id.clone();
                if !config.audit_disabled {
                    let settlement_deadline = Some(audit_settlement_deadline(clock));
                    let (pending_acked, pending_receipt) = emit_audit_ack(
                        config.audit_sink.as_ref(),
                        pending_record,
                        context,
                        clock,
                        settlement_deadline,
                        None,
                    )
                    .await;
                    let pending_audit_status = if pending_acked {
                        AuditStatus::Recorded
                    } else if config.audit_failure_policy == AuditFailurePolicy::FailOpen {
                        AuditStatus::DroppedFailOpen
                    } else {
                        AuditStatus::PreDispatchOutcomeFailed
                    };
                    if let Some(capture) = &context.runtime.audit_capture {
                        if pending_acked {
                            capture.settle_execution_state(ExecutionState::NotExecuted);
                        }
                        let pre_commit = if config.unit_of_work_factory.is_some() {
                            Some(CommitState::NotStarted)
                        } else {
                            Some(CommitState::NotApplicable)
                        };
                        capture.record_settled_facts(
                            crate::audit::SettledOutcomeFacts {
                                attempt_id: attempt_id.to_string(),
                                audit_id: Some(pending_audit_id.clone()),
                                execution_state: ExecutionState::NotExecuted,
                                module_outcome: ModuleOutcome::Unknown,
                                commit_state: pre_commit,
                                audit_status: pending_audit_status,
                                module_error_code: None,
                                approval_correlation_id: approval_correlation_id.clone(),
                            },
                            false,
                        );
                    }
                    if config.audit_failure_policy == AuditFailurePolicy::FailClosed {
                        if !pending_acked {
                            let recovery = AuditRecoveryPayload {
                                audit_id: pending_audit_id,
                                attempt_id: attempt_id.to_string(),
                                trace_id: context.trace_id.clone(),
                                idempotency_key: context.idempotency_key().map(str::to_owned),
                                execution_state: ExecutionState::NotExecuted,
                                executed: Some(false),
                                audit_status: AuditStatus::PreDispatchOutcomeFailed,
                                module_outcome: ModuleOutcome::Unknown,
                                module_error_code: None,
                                retryable: false,
                            };
                            config.record_diagnostic(context, &recovery);
                            let mut err = ModuleError::new(
                                ErrorCode::Official("AUDIT_PRE_DISPATCH_FAILED"),
                                "Required pending approval audit write failed; reconcile approval store",
                            );
                            err.retryable = Some(false);
                            err.details = map_to_hashmap(recovery.to_details());
                            return Err(err);
                        }
                        let confirmed = if let (Some(coord), Some(corr)) = (
                            &config.approval_audit_coordinator,
                            approval_correlation_id.as_deref(),
                        ) {
                            wait_for_audit_operation(
                                coord.confirm_approval_audit(
                                    corr,
                                    attempt_id,
                                    &pending_audit_id,
                                    pending_receipt.as_deref(),
                                ),
                                clock,
                                settlement_deadline,
                                None,
                            )
                            .await
                            .is_some_and(|result| result.is_ok_and(|ack| ack.confirmed))
                        } else {
                            false
                        };
                        if !confirmed {
                            let recovery = AuditRecoveryPayload {
                                audit_id: pending_audit_id,
                                attempt_id: attempt_id.to_string(),
                                trace_id: context.trace_id.clone(),
                                idempotency_key: context.idempotency_key().map(str::to_owned),
                                execution_state: ExecutionState::NotExecuted,
                                executed: Some(false),
                                audit_status: AuditStatus::Recorded,
                                module_outcome: ModuleOutcome::Unknown,
                                module_error_code: None,
                                retryable: false,
                            };
                            config.record_diagnostic(context, &recovery);
                            let mut err = ModuleError::new(
                                ErrorCode::Official("AUDIT_PRE_DISPATCH_FAILED"),
                                "Pending approval audit gate activation unconfirmed; reconcile approval store",
                            );
                            err.retryable = Some(false);
                            err.details = map_to_hashmap(recovery.to_details());
                            err.details.insert(
                                "activation_pending_reconcile".to_string(),
                                Value::Bool(true),
                            );
                            return Err(err);
                        }
                    }
                }
                // Only the public audit identifier crosses the pending error boundary.
                let mut err = ModuleError::new(ErrorCode::ApprovalPending, "Approval pending");
                if let Some(cid) = approval_correlation_id {
                    err.details.insert(
                        "approval_correlation_id".to_string(),
                        Value::String(cid.clone()),
                    );
                    // Preserve the direct call error's historical approval alias.
                    err.details
                        .insert("audit_id".to_string(), Value::String(cid));
                }
                return Err(err);
            }
            "timeout" => {
                emit_safe_pre_dispatch_outcome(
                    config,
                    attempt_id,
                    context,
                    module_id,
                    Some(handle),
                    Some(snapshot.canonical_args_digest.clone()),
                    Some(snapshot.redacted_inputs.clone()),
                    Some(p2_decision.verdict),
                    auth_rule_id.clone(),
                    Some(AuthorizationPhase::PostValidation),
                    AuditApprovalStatus::Timeout,
                    approval_correlation_id.clone(),
                    AuditOutcome::Error,
                    "APPROVAL_TIMEOUT",
                    start_ms,
                    clock,
                )
                .await;
                return Err(ModuleError::new(
                    ErrorCode::ApprovalTimeout,
                    "Approval timed out",
                ));
            }
            _ => {
                emit_safe_pre_dispatch_outcome(
                    config,
                    attempt_id,
                    context,
                    module_id,
                    Some(handle),
                    Some(snapshot.canonical_args_digest.clone()),
                    Some(snapshot.redacted_inputs.clone()),
                    Some(p2_decision.verdict),
                    auth_rule_id.clone(),
                    Some(AuthorizationPhase::PostValidation),
                    AuditApprovalStatus::Rejected,
                    approval_correlation_id.clone(),
                    AuditOutcome::Error,
                    "APPROVAL_DENIED",
                    start_ms,
                    clock,
                )
                .await;
                return Err(ModuleError::new(
                    ErrorCode::ApprovalDenied,
                    "Approval rejected",
                ));
            }
        }
    }

    // Fail fast with MODULE_TIMEOUT before Step 8 intent reservation if deadline already expired.
    if let Some(dl_pre) = context.runtime.governed_deadline_ms {
        if clock.monotonic_ms() >= dl_pre {
            if let Some(tok) = &context.cancel_token {
                tok.cancel_with_reason(CancelReason::Timeout);
            }
            let err = deadline_race_error(module_id, context, 0);
            emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                Some(handle),
                Some(snapshot.canonical_args_digest.clone()),
                Some(snapshot.redacted_inputs.clone()),
                Some(p2_decision.verdict),
                auth_rule_id.clone(),
                Some(AuthorizationPhase::PostValidation),
                approval_status,
                approval_correlation_id.clone(),
                if err.code == ErrorCode::ExecutionCancelled {
                    AuditOutcome::Cancelled
                } else {
                    AuditOutcome::Error
                },
                &err.wire_code(),
                start_ms,
                clock,
            )
            .await;
            return Err(err);
        }
    }

    if let Some(tr) = trace.as_deref_mut() {
        tr.record("approval_verification", clock);
    }

    // Step 8.0 (W4): Acquire reversible pure-memory AdmissionGuard permits (EX-01..04, EX-10).
    let mut permit_guard = Step8PermitGuard::new(config.audit_disabled);
    if !config.admission_guards.is_empty() {
        let rem_ms = context
            .runtime
            .governed_deadline_ms
            .map(|dl| (dl - clock.monotonic_ms()).max(0));
        let partition_id = trusted_partition_id(context);
        let view = AdmissionView {
            partition_id,
            module_id: module_id.to_string(),
            caller_id: context.caller_id.clone(),
            attempt_id: attempt_id.to_string(),
            generation: handle.generation,
            remaining_ms: rem_ms,
        };
        for guard in &config.admission_guards {
            match guard.acquire(&view) {
                Ok(permit) => permit_guard.permits.push(permit),
                Err(guard_err) => {
                    let err_code = guard_err.wire_code().into_owned();
                    let audit_status = emit_safe_pre_dispatch_outcome(
                        config,
                        attempt_id,
                        context,
                        module_id,
                        Some(handle),
                        Some(snapshot.canonical_args_digest.clone()),
                        Some(snapshot.redacted_inputs.clone()),
                        Some(p2_decision.verdict),
                        auth_rule_id.clone(),
                        Some(AuthorizationPhase::PostValidation),
                        approval_status,
                        approval_correlation_id.clone(),
                        AuditOutcome::Error,
                        &err_code,
                        start_ms,
                        clock,
                    )
                    .await;
                    permit_guard.set_abort(err_code, audit_status);
                    return Err(guard_err);
                }
            }
        }
    }

    // Step 8: Pre-Dispatch Audit Reservation & Serialized Atomic Admission Commit.
    let intent_record = make_audit_record(
        attempt_id,
        AuditPhase::Intent,
        context,
        module_id,
        Some(handle),
        Some(snapshot.canonical_args_digest.clone()),
        Some(snapshot.redacted_inputs.clone()),
        None,
        Some(p2_decision.verdict),
        auth_rule_id.clone(),
        Some(AuthorizationPhase::PostValidation),
        approval_status,
        approval_correlation_id.clone(),
        ExecutionState::NotExecuted,
        AuditOutcome::Unknown,
        None,
        start_ms,
        clock,
    );
    let intent_audit_id = intent_record.audit_id.clone();

    if !config.audit_disabled {
        match config.audit_failure_policy {
            AuditFailurePolicy::FailClosed => {
                if !emit_audit(config.audit_sink.as_ref(), intent_record, context, clock).await {
                    // Attempt to emit a terminal outcome record before returning AUDIT_RESERVATION_FAILED.
                    emit_safe_pre_dispatch_outcome(
                        config,
                        attempt_id,
                        context,
                        module_id,
                        Some(handle),
                        Some(snapshot.canonical_args_digest.clone()),
                        Some(snapshot.redacted_inputs.clone()),
                        Some(p2_decision.verdict),
                        auth_rule_id.clone(),
                        Some(AuthorizationPhase::PostValidation),
                        approval_status,
                        approval_correlation_id.clone(),
                        AuditOutcome::Error,
                        "AUDIT_RESERVATION_FAILED",
                        start_ms,
                        clock,
                    )
                    .await;
                    let recovery = AuditRecoveryPayload {
                        audit_id: intent_audit_id,
                        attempt_id: attempt_id.to_string(),
                        trace_id: context.trace_id.clone(),
                        idempotency_key: context.idempotency_key().map(str::to_owned),
                        execution_state: ExecutionState::NotExecuted,
                        executed: Some(false),
                        audit_status: AuditStatus::ReservationFailed,
                        module_outcome: ModuleOutcome::Unknown,
                        module_error_code: None,
                        retryable: false,
                    };
                    config.record_diagnostic(context, &recovery);
                    if let Some(recorder) = recorder {
                        recorder.record_audit_metadata(StreamAuditMetadata {
                            audit_id: Some(recovery.audit_id.clone()),
                            attempt_id: recovery.attempt_id.clone(),
                            trace_id: recovery.trace_id.clone(),
                            idempotency_key: recovery.idempotency_key.clone(),
                            execution_state: recovery.execution_state,
                            commit_state: if config.unit_of_work_factory.is_some() {
                                CommitState::NotStarted
                            } else {
                                CommitState::NotApplicable
                            },
                            executed: recovery.executed,
                            audit_status: recovery.audit_status,
                            module_outcome: recovery.module_outcome,
                            module_error_code: None,
                            retryable: Some(recovery.retryable),
                        });
                    }
                    permit_guard
                        .set_abort("AUDIT_RESERVATION_FAILED", AuditStatus::ReservationFailed);
                    return Err(ModuleError::audit_reservation_failed(
                        "Pre-dispatch audit reservation failed",
                        map_to_hashmap(recovery.to_details()),
                    ));
                }
            }
            AuditFailurePolicy::FailOpen => {
                if config.audit_sink.is_some()
                    && !emit_audit(config.audit_sink.as_ref(), intent_record, context, clock).await
                {
                    context.runtime.audit_intent_failure = Some(intent_audit_id.clone());
                    config.record_diagnostic(
                        context,
                        &AuditRecoveryPayload {
                            audit_id: intent_audit_id,
                            attempt_id: attempt_id.to_string(),
                            trace_id: context.trace_id.clone(),
                            idempotency_key: context.idempotency_key().map(str::to_owned),
                            execution_state: ExecutionState::NotExecuted,
                            executed: Some(false),
                            audit_status: AuditStatus::DroppedFailOpen,
                            module_outcome: ModuleOutcome::Unknown,
                            module_error_code: None,
                            retryable: false,
                        },
                    );
                }
            }
        }
    }

    // Serialize slot admission commit, lease acquisition, and approval consumption per slot.
    let slot_mutex = config.slot_lock((handle.module_id.clone(), handle.version_slot.clone()));
    let _slot_guard = slot_mutex.lock().await;

    if let Some(tok) = &context.cancel_token {
        if tok.is_cancelled() {
            let audit_status = emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                Some(handle),
                Some(snapshot.canonical_args_digest.clone()),
                Some(snapshot.redacted_inputs.clone()),
                Some(p2_decision.verdict),
                auth_rule_id.clone(),
                Some(AuthorizationPhase::PostValidation),
                approval_status,
                approval_correlation_id.clone(),
                AuditOutcome::Cancelled,
                "EXECUTION_CANCELLED",
                start_ms,
                clock,
            )
            .await;
            permit_guard.set_abort("EXECUTION_CANCELLED", audit_status);
            tok.check().map_err(ModuleError::from)?;
        }
    }
    if context.caller_id != snapshot.caller_id
        || identity_projection(context) != snapshot.identity_projection
    {
        let audit_status = emit_safe_pre_dispatch_outcome(
            config,
            attempt_id,
            context,
            module_id,
            Some(handle),
            Some(snapshot.canonical_args_digest.clone()),
            Some(snapshot.redacted_inputs.clone()),
            Some(p2_decision.verdict),
            auth_rule_id.clone(),
            Some(AuthorizationPhase::PostValidation),
            approval_status,
            approval_correlation_id.clone(),
            AuditOutcome::Error,
            "POLICY_EVALUATION_ERROR",
            start_ms,
            clock,
        )
        .await;
        permit_guard.set_abort("POLICY_EVALUATION_ERROR", audit_status);
        return Err(ModuleError::new(
            ErrorCode::PolicyEvaluationError,
            "Admission context mutated before Step 8 commit",
        ));
    }

    // Check deadline BEFORE acquiring lease or spending any single-use approval grant.
    if let Some(dl) = context.runtime.governed_deadline_ms {
        if clock.monotonic_ms() >= dl {
            if let Some(tok) = &context.cancel_token {
                tok.cancel_with_reason(CancelReason::Timeout);
            }
            let err = deadline_race_error(module_id, context, 0);
            let err_code = err.wire_code().into_owned();
            let audit_status = emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                Some(handle),
                Some(snapshot.canonical_args_digest.clone()),
                Some(snapshot.redacted_inputs.clone()),
                Some(p2_decision.verdict),
                auth_rule_id.clone(),
                Some(AuthorizationPhase::PostValidation),
                approval_status,
                approval_correlation_id.clone(),
                if err.code == ErrorCode::ExecutionCancelled {
                    AuditOutcome::Cancelled
                } else {
                    AuditOutcome::Error
                },
                &err_code,
                start_ms,
                clock,
            )
            .await;
            permit_guard.set_abort(err_code, audit_status);
            return Err(err);
        }
    }

    // Register Step 8 admission commit under Registry's atomic lock WITHOUT acquiring an
    // execution lease (active_leases stays strictly 0 until consume_approval succeeds, per §2.5.B).
    let _commit_guard = match registry.begin_admission_commit(handle, context.cancel_token.clone())
    {
        Ok(guard) => guard,
        Err(cause) => {
            let (mut error, status) =
                if cause.code == ErrorCode::ModuleDisabled || s16.credential.is_none() {
                    (cause, approval_status)
                } else {
                    (
                        step8_approval_denied(
                            "Registration disabled, draining, or generation stale",
                            attempt_id,
                            &context.trace_id,
                        ),
                        AuditApprovalStatus::Rejected,
                    )
                };
            error
                .details
                .insert("execution_state".into(), serde_json::json!("not_executed"));
            error
                .details
                .insert("executed".into(), serde_json::json!(false));
            error
                .details
                .insert("attempt_id".into(), serde_json::json!(attempt_id));
            error
                .details
                .insert("trace_id".into(), serde_json::json!(context.trace_id));
            let code = error.wire_code().into_owned();
            let audit_status = emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                Some(handle),
                Some(snapshot.canonical_args_digest.clone()),
                Some(snapshot.redacted_inputs.clone()),
                Some(p2_decision.verdict),
                auth_rule_id.clone(),
                Some(AuthorizationPhase::PostValidation),
                status,
                approval_correlation_id.clone(),
                AuditOutcome::Error,
                &code,
                start_ms,
                clock,
            )
            .await;
            permit_guard.set_abort(&code, audit_status);
            return Err(error);
        }
    };

    if let (Some(cred), Some(handler)) =
        (s16.credential.as_deref(), config.approval_handler.as_ref())
    {
        match consume_with_cancel_and_deadline(handler, cred, &binding, context, clock).await {
            Ok(consumed) => {
                let consumed_cid =
                    safe_correlation_id(consumed.approval_correlation_id.clone(), Some(cred));
                if !consumed.consumed {
                    let audit_status = emit_safe_pre_dispatch_outcome(
                        config,
                        attempt_id,
                        context,
                        module_id,
                        Some(handle),
                        Some(snapshot.canonical_args_digest.clone()),
                        Some(snapshot.redacted_inputs.clone()),
                        Some(p2_decision.verdict),
                        auth_rule_id.clone(),
                        Some(AuthorizationPhase::PostValidation),
                        AuditApprovalStatus::Rejected,
                        consumed_cid.or_else(|| approval_correlation_id.clone()),
                        AuditOutcome::Error,
                        "APPROVAL_DENIED",
                        start_ms,
                        clock,
                    )
                    .await;
                    permit_guard.set_abort("APPROVAL_DENIED", audit_status);
                    return Err(step8_approval_denied(
                        "Approval consumption rejected",
                        attempt_id,
                        &context.trace_id,
                    ));
                }
                if let Some(cid) = consumed_cid {
                    approval_correlation_id = Some(cid);
                }
                let cancelled = context
                    .cancel_token
                    .as_ref()
                    .is_some_and(CancelToken::is_cancelled);
                if cancelled {
                    let audit_status = emit_safe_pre_dispatch_outcome(
                        config,
                        attempt_id,
                        context,
                        module_id,
                        Some(handle),
                        Some(snapshot.canonical_args_digest.clone()),
                        Some(snapshot.redacted_inputs.clone()),
                        Some(p2_decision.verdict),
                        auth_rule_id.clone(),
                        Some(AuthorizationPhase::PostValidation),
                        AuditApprovalStatus::Rejected,
                        approval_correlation_id.clone(),
                        AuditOutcome::Cancelled,
                        "APPROVAL_DENIED",
                        start_ms,
                        clock,
                    )
                    .await;
                    permit_guard.set_abort("EXECUTION_CANCELLED", audit_status);
                    return Err(step8_approval_denied(
                        "Cancelled or slot changed during approval consumption",
                        attempt_id,
                        &context.trace_id,
                    ));
                }
            }
            Err(was_cancelled) => {
                let audit_status = emit_safe_pre_dispatch_outcome(
                    config,
                    attempt_id,
                    context,
                    module_id,
                    Some(handle),
                    Some(snapshot.canonical_args_digest.clone()),
                    Some(snapshot.redacted_inputs.clone()),
                    Some(p2_decision.verdict),
                    auth_rule_id.clone(),
                    Some(AuthorizationPhase::PostValidation),
                    AuditApprovalStatus::Rejected,
                    approval_correlation_id.clone(),
                    if was_cancelled {
                        AuditOutcome::Cancelled
                    } else {
                        AuditOutcome::Error
                    },
                    "APPROVAL_DENIED",
                    start_ms,
                    clock,
                )
                .await;
                if was_cancelled {
                    permit_guard.set_abort("EXECUTION_CANCELLED", audit_status);
                } else {
                    permit_guard.set_abort("APPROVAL_DENIED", audit_status);
                }
                return Err(step8_approval_denied(
                    "Approval consumption failed or timed out",
                    attempt_id,
                    &context.trace_id,
                ));
            }
        }
    }

    // Promote to execution GenerationLease ONLY AFTER consumption succeeded (§2.5.B).
    let lease = match registry.acquire_generation_lease(handle, context.cancel_token.clone()) {
        Ok(guard) => guard,
        Err(cause) => {
            let (mut error, status) =
                if cause.code == ErrorCode::ModuleDisabled || s16.credential.is_none() {
                    (cause, approval_status)
                } else {
                    (
                        step8_approval_denied(
                            "Cancelled or slot changed during approval consumption",
                            attempt_id,
                            &context.trace_id,
                        ),
                        AuditApprovalStatus::Rejected,
                    )
                };
            error
                .details
                .insert("execution_state".into(), serde_json::json!("not_executed"));
            error
                .details
                .insert("executed".into(), serde_json::json!(false));
            error
                .details
                .insert("attempt_id".into(), serde_json::json!(attempt_id));
            error
                .details
                .insert("trace_id".into(), serde_json::json!(context.trace_id));
            let code = error.wire_code().into_owned();
            let audit_status = emit_safe_pre_dispatch_outcome(
                config,
                attempt_id,
                context,
                module_id,
                Some(handle),
                Some(snapshot.canonical_args_digest.clone()),
                Some(snapshot.redacted_inputs.clone()),
                Some(p2_decision.verdict),
                auth_rule_id.clone(),
                Some(AuthorizationPhase::PostValidation),
                status,
                approval_correlation_id.clone(),
                AuditOutcome::Error,
                &code,
                start_ms,
                clock,
            )
            .await;
            permit_guard.set_abort(&code, audit_status);
            return Err(error);
        }
    };

    let acquired_permits = permit_guard.disarm();
    if let Some(tr) = trace {
        tr.record("dispatch_admission", clock);
    }
    let lease = Arc::new(lease);
    Ok(Steps7And8 {
        approval_status,
        approval_correlation_id,
        release_guard: Arc::new(AttemptReleaseGuard::new(
            acquired_permits,
            Arc::clone(&lease),
        )),
        lease,
    })
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn settle_outcome(
    config: &GovernedConfig,
    redaction: &RedactionConfig,
    recorder: Option<&StreamRecorder>,
    module_id: &str,
    s16: &Steps1To6,
    approval_status: AuditApprovalStatus,
    approval_correlation_id: Option<String>,
    mut execution_state: ExecutionState,
    mut module_outcome: ModuleOutcome,
    mut module_output: Option<Value>,
    mut module_error: Option<ModuleError>,
    output_schema: Option<&Value>,
    context: &Context<Value>,
    attempt_id: &str,
    start_ms: i64,
    clock: &dyn Clock,
    uow: Option<(Box<dyn UnitOfWork>, Option<i64>, u64)>,
    initial_commit_state: CommitState,
    release_guard: Option<&AttemptReleaseGuard>,
    mut trace: Option<&mut StepTraceRecorder<'_>>,
) -> Result<Value, ModuleError> {
    let handle = &s16.handle;
    let snapshot = &s16.snapshot;
    let mut commit_state = initial_commit_state;
    // 0.35 W1/W2 contract: once dispatched (execution_state=unknown), top-level
    // retryable MUST be false even when annotations.idempotent == true.
    if execution_state == ExecutionState::Unknown {
        if let Some(error) = &mut module_error {
            if error.code == ErrorCode::ModuleTimeout {
                error.retryable = Some(false);
            }
        }
    }
    let auth_rule_id = s16
        .p2_decision
        .rule_id
        .clone()
        .or_else(|| s16.p1_decision.rule_id.clone());

    // Step 10: Output schema validation (preserving ExecutionState::Executed on failure) + redaction.
    if module_error.is_none() {
        if let Some(out) = module_output.as_ref() {
            let validation = output_schema
                .filter(|schema| schema.is_object())
                .map(|schema| validate_against_schema(out, schema, "Output"));
            if let Some(rec) = recorder {
                rec.record_governed_output(out, validation.as_ref().map(Result::is_ok));
            }
            if let Some(Err(error)) = validation {
                module_error = Some(error);
                module_outcome = ModuleOutcome::Error;
                module_output = None;
            }
        }
    }

    // Step 10.5 (W4): Runtime-owned single-owner exclusive commit / rollback AFTER output validation.
    if let Some((tx, deadline_ms, timeout_ms)) = uow {
        if module_error.is_none() {
            if let Some(error) =
                execution_interruption(module_id, context, clock, deadline_ms, timeout_ms)
            {
                if let Some(guard) = release_guard {
                    guard.set_close_reason(interruption_close_reason(&error));
                }
                module_outcome = if error.code == ErrorCode::ExecutionCancelled {
                    ModuleOutcome::Cancelled
                } else {
                    ModuleOutcome::Error
                };
                module_error = Some(error);
                execution_state = ExecutionState::Unknown;
                module_output = None;
            }
        }
        if module_error.is_none() {
            match tx.commit().await.state {
                CommitResultState::Committed => {
                    commit_state = CommitState::Committed;
                }
                CommitResultState::RolledBack => {
                    commit_state = CommitState::RolledBack;
                    execution_state = ExecutionState::Executed;
                    module_outcome = ModuleOutcome::Ok;
                    module_output = None;
                    let mut err = ModuleError::new(
                        ErrorCode::Official("TRANSACTION_COMMIT_FAILED"),
                        "UnitOfWork commit confirmed rolled back",
                    );
                    err.retryable = Some(false);
                    module_error = Some(err);
                }
                CommitResultState::Unknown => {
                    commit_state = CommitState::Unknown;
                    execution_state = ExecutionState::Unknown;
                    module_outcome = ModuleOutcome::Ok;
                    module_output = None;
                    let mut err = ModuleError::new(
                        ErrorCode::Official("TRANSACTION_COMMIT_UNKNOWN"),
                        "UnitOfWork commit acknowledgement lost; reconcile before retrying",
                    );
                    err.retryable = Some(false);
                    module_error = Some(err);
                }
            }
        } else {
            match tx.rollback().await.state {
                RollbackResultState::RolledBack => {
                    commit_state = CommitState::RolledBack;
                }
                RollbackResultState::Unknown => {
                    commit_state = CommitState::Unknown;
                    execution_state = ExecutionState::Unknown;
                    module_output = None;
                    let mut err = ModuleError::new(
                        ErrorCode::Official("TRANSACTION_ROLLBACK_FAILED"),
                        "UnitOfWork rollback confirmation failed; reconcile transaction state",
                    );
                    err.retryable = Some(false);
                    module_error = Some(err);
                }
            }
        }
    }

    let empty_schema = Value::Object(Map::new());
    let redacted_out = match (module_output.as_ref(), output_schema) {
        (Some(out), Some(schema)) => Some(redact_sensitive_with(out, schema, Some(redaction))),
        (Some(out), None) => Some(redact_sensitive_with(out, &empty_schema, Some(redaction))),
        _ => None,
    };
    if let Some(tr) = trace.as_deref_mut() {
        tr.record("output_validation", clock);
    }

    // Step 11.1: Finalize outcome audit FIRST (strictly before on_error / after observers).
    let err_code = module_error.as_ref().map(|e| e.wire_code().into_owned());
    let audit_outcome = match module_outcome {
        ModuleOutcome::Ok => AuditOutcome::Ok,
        ModuleOutcome::Cancelled => AuditOutcome::Cancelled,
        ModuleOutcome::Error | ModuleOutcome::Unknown => AuditOutcome::Error,
    };
    let mut outcome_record = make_audit_record(
        attempt_id,
        AuditPhase::Outcome,
        context,
        module_id,
        Some(handle),
        Some(snapshot.canonical_args_digest.clone()),
        Some(snapshot.redacted_inputs.clone()),
        redacted_out.clone(),
        Some(s16.p2_decision.verdict),
        auth_rule_id,
        Some(AuthorizationPhase::PostValidation),
        approval_status,
        approval_correlation_id.clone(),
        execution_state,
        audit_outcome,
        err_code.clone(),
        start_ms,
        clock,
    );
    outcome_record.commit_state = commit_state;
    let outcome_audit_id = outcome_record.audit_id.clone();
    let outcome_acked = if config.audit_disabled {
        true
    } else {
        emit_audit(config.audit_sink.as_ref(), outcome_record, context, clock).await
    };
    let executed_bool = match execution_state {
        ExecutionState::NotExecuted => Some(false),
        ExecutionState::Executed => Some(true),
        ExecutionState::Unknown => None,
    };

    let audit_id = if outcome_acked {
        context
            .runtime
            .audit_intent_failure
            .as_ref()
            .unwrap_or(&outcome_audit_id)
    } else {
        &outcome_audit_id
    };
    let mut final_error = module_error;
    let timed_out_flag = final_error
        .as_ref()
        .is_some_and(|e| e.code == ErrorCode::ModuleTimeout);
    let audit_status = if config.audit_disabled {
        AuditStatus::Disabled
    } else if outcome_acked && context.runtime.audit_intent_failure.is_none() {
        AuditStatus::Recorded
    } else {
        match config.audit_failure_policy {
            AuditFailurePolicy::FailClosed => {
                if execution_state == ExecutionState::NotExecuted {
                    let recovery = AuditRecoveryPayload {
                        audit_id: outcome_audit_id.clone(),
                        attempt_id: attempt_id.to_string(),
                        trace_id: context.trace_id.clone(),
                        idempotency_key: context.idempotency_key().map(str::to_owned),
                        execution_state,
                        executed: executed_bool,
                        audit_status: AuditStatus::PreDispatchOutcomeFailed,
                        module_outcome: ModuleOutcome::Unknown,
                        module_error_code: None,
                        retryable: false,
                    };
                    let mut details = map_to_hashmap(recovery.to_details());
                    if let Some(ref ec) = err_code {
                        if ec != "AUDIT_POST_COMMIT_FAILED" {
                            details.insert(
                                "underlying_error_code".to_string(),
                                Value::String(ec.clone()),
                            );
                        }
                    }
                    config.record_diagnostic(context, &recovery);
                    let mut err = ModuleError::new(
                        ErrorCode::Official("AUDIT_PRE_DISPATCH_FAILED"),
                        "Required pre-dispatch outcome audit write failed",
                    );
                    err.retryable = Some(false);
                    err.details = details;
                    final_error = Some(err);
                    AuditStatus::PreDispatchOutcomeFailed
                } else {
                    let recovery = AuditRecoveryPayload {
                        audit_id: outcome_audit_id.clone(),
                        attempt_id: attempt_id.to_string(),
                        trace_id: context.trace_id.clone(),
                        idempotency_key: context.idempotency_key().map(str::to_owned),
                        execution_state,
                        executed: executed_bool,
                        audit_status: AuditStatus::PostCommitFailed,
                        module_outcome,
                        module_error_code: err_code.clone(),
                        retryable: false,
                    };
                    let mut details = map_to_hashmap(recovery.to_details());
                    if let Some(ref ec) = err_code {
                        if ec != "AUDIT_POST_COMMIT_FAILED" {
                            details.insert(
                                "underlying_error_code".to_string(),
                                Value::String(ec.clone()),
                            );
                        }
                    }
                    config.record_diagnostic(context, &recovery);
                    final_error = Some(ModuleError::audit_post_commit_failed(
                        "Post-dispatch audit outcome recording failed",
                        details,
                    ));
                    AuditStatus::PostCommitFailed
                }
            }
            AuditFailurePolicy::FailOpen => {
                let recovery = AuditRecoveryPayload {
                    audit_id: audit_id.clone(),
                    attempt_id: attempt_id.to_string(),
                    trace_id: context.trace_id.clone(),
                    idempotency_key: context.idempotency_key().map(str::to_owned),
                    execution_state,
                    executed: executed_bool,
                    audit_status: AuditStatus::DroppedFailOpen,
                    module_outcome,
                    module_error_code: err_code.clone(),
                    retryable: false,
                };
                let details = recovery.to_details();
                config.record_diagnostic(context, &recovery);
                if let Some(ref mut err) = final_error {
                    if execution_state != ExecutionState::NotExecuted {
                        err.retryable = Some(false);
                    }
                    for (k, v) in details {
                        err.details.insert(k, v);
                    }
                }
                AuditStatus::DroppedFailOpen
            }
        }
    };

    if let Some(capture) = &context.runtime.audit_capture {
        capture.settle_execution_state(execution_state);
        capture.record_settled_facts(
            crate::audit::SettledOutcomeFacts {
                attempt_id: attempt_id.to_string(),
                audit_id: if audit_status == AuditStatus::Disabled {
                    None
                } else {
                    Some(audit_id.clone())
                },
                execution_state,
                module_outcome,
                commit_state: Some(commit_state),
                audit_status,
                module_error_code: if module_outcome == ModuleOutcome::Error {
                    err_code.clone()
                } else {
                    None
                },
                approval_correlation_id: approval_correlation_id.clone(),
            },
            false,
        );
    }

    if audit_status == AuditStatus::Recorded && module_outcome == ModuleOutcome::Cancelled {
        if let Some(capture) = &context.runtime.audit_capture {
            capture.record(&AuditRecoveryPayload {
                audit_id: outcome_audit_id.clone(),
                attempt_id: attempt_id.to_string(),
                trace_id: context.trace_id.clone(),
                idempotency_key: context.idempotency_key().map(str::to_owned),
                execution_state,
                executed: executed_bool,
                audit_status,
                module_outcome,
                module_error_code: err_code.clone(),
                retryable: false,
            });
        }
    }

    if let Some(rec) = recorder {
        let effective_retryable = if execution_state != ExecutionState::NotExecuted
            || !matches!(audit_status, AuditStatus::Recorded | AuditStatus::Disabled)
            || !matches!(
                commit_state,
                CommitState::NotApplicable | CommitState::NotStarted
            )
            || !err_code
                .as_deref()
                .is_some_and(|code| crate::outcome::RETRYABLE_CANDIDATE_CODES.contains(&code))
        {
            Some(false)
        } else {
            final_error.as_ref().and_then(|e| e.retryable)
        };
        rec.record_audit_metadata(StreamAuditMetadata {
            execution_state,
            commit_state,
            executed: executed_bool,
            audit_status,
            audit_id: if audit_status == AuditStatus::Disabled {
                None
            } else {
                Some(audit_id.clone())
            },
            attempt_id: attempt_id.to_string(),
            trace_id: context.trace_id.clone(),
            idempotency_key: context.idempotency_key().map(str::to_owned),
            module_outcome,
            module_error_code: err_code,
            retryable: effective_retryable,
        });
    }

    // Step 11.1b (W4): Record settled outcome facts once on Step 8 AdmissionPermits
    // and notify read-only OutcomeObservers (isolating observer panics — EX-08).
    if let Some(guard) = release_guard {
        let settled_facts = PermitOutcomeFacts {
            dispatched: execution_state != ExecutionState::NotExecuted,
            execution_state,
            module_outcome,
            commit_state,
            audit_status,
            error_code: final_error.as_ref().map(|e| e.wire_code().into_owned()),
            timed_out: timed_out_flag,
            cancelled: module_outcome == ModuleOutcome::Cancelled,
        };
        guard.record_outcome_once(&settled_facts);
    }
    let all_observers = config.snapshot_outcome_observers();
    let mut observer_failed = false;
    if !all_observers.is_empty() {
        let duration_ms = context.runtime.governed_duration_ms;
        let obs_err_code = final_error.as_ref().map(|e| e.wire_code().into_owned());
        let obs_err_msg = final_error
            .as_ref()
            .map(|e| sanitize_error_message(&e.wire_code(), &e.message));
        let redacted_snap = serde_json::json!({
            "attempt_id": attempt_id,
            "trace_id": context.trace_id,
            "module_id": module_id,
            "caller_id": context.caller_id,
            "execution_state": execution_state,
            "module_outcome": module_outcome,
            "commit_state": commit_state,
            "audit_status": audit_status,
            "error_code": obs_err_code,
            "error_message": obs_err_msg,
            "duration_ms": duration_ms,
            "redacted_inputs": snapshot.redacted_inputs,
            "redacted_output": redacted_out,
        });
        for obs in &all_observers {
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                obs.observe(&redacted_snap);
            }))
            .is_err();
            observer_failed |= panicked;
        }
    }

    if let Some(err) = final_error {
        let err = propagate_module_error(err, module_id, context);
        return Err(err);
    }

    let out = module_output.unwrap_or(Value::Null);
    if let Some(rec) = recorder {
        rec.record_governed_observers(observer_failed, &out);
    }
    if let Some(tr) = trace {
        tr.record("audit_outcome", clock);
    }
    Ok(out)
}

/// Execute a governed unary module call following the 11-step 0.35 Core Contracts PEP.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub async fn run_governed_call(
    registry: &Registry,
    config: &GovernedConfig,
    settings: &ExecutorSettings,
    module_id: &str,
    inputs: Value,
    context: &Context<Value>,
    version_hint: Option<&str>,
) -> Result<Value, ModuleError> {
    run_governed_call_with_trace(
        registry,
        config,
        settings,
        module_id,
        inputs,
        context,
        version_hint,
    )
    .await
    .map(|(out, _)| out)
}

/// Execute a governed unary module call and return its real per-step `Clock`-timed `PipelineTrace`.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub async fn run_governed_call_with_trace(
    registry: &Registry,
    config: &GovernedConfig,
    settings: &ExecutorSettings,
    module_id: &str,
    inputs: Value,
    context: &Context<Value>,
    version_hint: Option<&str>,
) -> Result<(Value, crate::pipeline::PipelineTrace), ModuleError> {
    run_governed_call_with_trace_managed(
        registry,
        config,
        Arc::new(settings.clone()),
        module_id,
        inputs,
        context,
        version_hint,
        None,
    )
    .await
}

/// Execute a governed unary module call where Steps 1-8 run inline on the caller's task
/// and Step 9-11 execution + settlement optionally runs on a runtime-owned task (W2: IV-12).
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) async fn run_governed_call_with_trace_managed(
    registry: &Registry,
    config: &GovernedConfig,
    settings: Arc<ExecutorSettings>,
    module_id: &str,
    inputs: Value,
    context: &Context<Value>,
    version_hint: Option<&str>,
    managed_attempt: Option<(
        Arc<crate::executor::ActiveAttemptTable>,
        crate::cancel::CancelToken,
    )>,
) -> Result<(Value, crate::pipeline::PipelineTrace), ModuleError> {
    let clock: Arc<dyn Clock> = context
        .clock()
        .or_else(|| config.clock.clone())
        .unwrap_or_else(|| Arc::new(SystemClock::new()));
    let start_ms = clock.monotonic_ms();
    let mut pipeline_trace =
        crate::pipeline::PipelineTrace::new(module_id.to_string(), "governed".to_string());
    let mut trace_rec = StepTraceRecorder::new(&mut pipeline_trace, start_ms);
    let attempt_id = format!("att-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    let mut exec_ctx = derive_invocation_context(context, module_id);
    apply_global_timeout(&mut exec_ctx, &clock, settings.global_timeout);

    // Reserve CallBudget slot before admission (auto-released on drop if not started).
    let budget_reservation = if let Some(budget) = exec_ctx.runtime.budget.as_ref() {
        match budget.reserve(module_id) {
            Ok(res) => Some(res),
            Err(err) => {
                emit_safe_pre_dispatch_outcome(
                    config,
                    &attempt_id,
                    &exec_ctx,
                    module_id,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    AuditApprovalStatus::NotRequired,
                    None,
                    AuditOutcome::Error,
                    &err.wire_code(),
                    start_ms,
                    clock.as_ref(),
                )
                .await;
                return Err(err);
            }
        }
    } else {
        None
    };

    let s16 = admit_steps_1_to_6(
        registry,
        config,
        settings.as_ref(),
        module_id,
        inputs,
        &exec_ctx,
        version_hint,
        &attempt_id,
        start_ms,
        clock.as_ref(),
        None,
        Some(&mut trace_rec),
    )
    .await?;
    let timeout_ms = resolve_effective_timeout_ms(
        Some(&s16.timeout_annotations),
        module_id,
        None,
        settings.default_timeout,
    )?;
    let s78 = admit_steps_7_and_8(
        registry,
        config,
        module_id,
        &s16,
        &mut exec_ctx,
        &attempt_id,
        start_ms,
        clock.as_ref(),
        None,
        Some(&mut trace_rec),
    )
    .await?;
    let last_step_ms = trace_rec.last_step_ms;

    let config_owned = config.clone();
    let module_id_owned = module_id.to_string();

    let managed_token = if let Some((active_attempts, child_token)) = managed_attempt {
        s78.release_guard
            .set_attempt_guard(active_attempts.register());
        Some(child_token)
    } else {
        None
    };

    let step9_to_11 = async move {
        let config = &config_owned;
        let module_id = module_id_owned.as_str();
        let redaction = settings.redaction.as_ref();
        let mut trace_rec = StepTraceRecorder::new(&mut pipeline_trace, last_step_ms);

        let Steps7And8 {
            approval_status,
            approval_correlation_id,
            lease,
            release_guard,
        } = s78;
        let output_schema = s16.module.output_schema();
        let default_commit_state = if config.unit_of_work_factory.is_some() {
            CommitState::NotStarted
        } else {
            CommitState::NotApplicable
        };

        // Pre-dispatch deadline check before entering Step 9 (never dispatches an expired call).
        let (deadline_ms, timeout_ms) = execution_deadline(&exec_ctx, clock.as_ref(), timeout_ms);
        if let Some(dl) = deadline_ms {
            if clock.monotonic_ms() >= dl {
                if let Some(tok) = &exec_ctx.cancel_token {
                    tok.cancel_with_reason(CancelReason::Timeout);
                }
                let err = deadline_race_error(module_id, &exec_ctx, 0);
                let res = settle_outcome(
                    config,
                    redaction,
                    None,
                    module_id,
                    &s16,
                    approval_status,
                    approval_correlation_id,
                    ExecutionState::NotExecuted,
                    ModuleOutcome::Unknown,
                    None,
                    Some(err),
                    Some(&output_schema),
                    &exec_ctx,
                    &attempt_id,
                    start_ms,
                    clock.as_ref(),
                    None,
                    default_commit_state,
                    Some(release_guard.as_ref()),
                    Some(&mut trace_rec),
                )
                .await;
                release_guard.release_async().await;
                return res.map(|out| (out, pipeline_trace));
            }
        }

        // Commit CallBudget permit before Step 9.0 resource/tx side effects, matching stream mode.
        let active_budget = if let Some(reservation) = budget_reservation.as_ref() {
            if let Some(permit) = reservation.permit(module_id) {
                match permit.start() {
                    Ok(active) => {
                        active.bind(&mut exec_ctx);
                        Some(Arc::new(active))
                    }
                    Err(err) => {
                        let res = settle_outcome(
                            config,
                            redaction,
                            None,
                            module_id,
                            &s16,
                            approval_status,
                            approval_correlation_id,
                            ExecutionState::NotExecuted,
                            ModuleOutcome::Unknown,
                            None,
                            Some(err),
                            Some(&output_schema),
                            &exec_ctx,
                            &attempt_id,
                            start_ms,
                            clock.as_ref(),
                            None,
                            default_commit_state,
                            Some(release_guard.as_ref()),
                            Some(&mut trace_rec),
                        )
                        .await;
                        release_guard.set_close_reason(CloseReason::Error);
                        release_guard.release_async().await;
                        return res.map(|out| (out, pipeline_trace));
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        // Step 9.0 (W4): Open ResourceFactories & optional UnitOfWorkFactory before module.execute().
        let (uow, initial_commit_state) = match open_step9_resources(
            config,
            &mut exec_ctx,
            module_id,
            &attempt_id,
            s16.handle.generation,
            clock.as_ref(),
            deadline_ms,
            timeout_ms,
            false,
            &release_guard,
            active_budget.as_ref(),
        )
        .await
        {
            Ok(opened) => opened,
            Err(open_err) => {
                let Step9OpenError {
                    error: res_err,
                    execution_state: res_exec_state,
                    commit_state: res_commit_state,
                    module_outcome: res_mod_outcome,
                } = open_err;
                let res = settle_outcome(
                    config,
                    redaction,
                    None,
                    module_id,
                    &s16,
                    approval_status,
                    approval_correlation_id,
                    res_exec_state,
                    res_mod_outcome,
                    None,
                    Some(res_err),
                    Some(&output_schema),
                    &exec_ctx,
                    &attempt_id,
                    start_ms,
                    clock.as_ref(),
                    None,
                    res_commit_state,
                    Some(release_guard.as_ref()),
                    Some(&mut trace_rec),
                )
                .await;
                release_guard.release_async().await;
                return res.map(|out| (out, pipeline_trace));
            }
        };

        // Step 9: Tracked execution boundary (no mutating `before` middleware) with Clock deadline + cancel race.
        let exec_start_ms = clock.monotonic_ms();
        let exec_result = execute_tracked_unary(
            &s16,
            &exec_ctx,
            lease,
            Arc::clone(&release_guard),
            active_budget,
            &clock,
            deadline_ms,
            timeout_ms,
        )
        .await;
        #[allow(clippy::cast_precision_loss)]
        let exec_duration_ms = (clock.monotonic_ms() - exec_start_ms).max(0) as f64;
        exec_ctx.runtime.governed_duration_ms = Some(exec_duration_ms);
        trace_rec.record("execute", clock.as_ref());

        let (
            mut execution_state,
            mut module_outcome,
            mut module_output,
            mut module_error,
            close_reason,
        ) = match exec_result {
            Ok(out) => (
                ExecutionState::Executed,
                ModuleOutcome::Ok,
                Some(out),
                None,
                CloseReason::Completed,
            ),
            Err(err) if err.code == ErrorCode::ExecutionCancelled => (
                ExecutionState::Unknown,
                ModuleOutcome::Cancelled,
                None,
                Some(err),
                CloseReason::Cancelled,
            ),
            Err(err) if err.code == ErrorCode::ModuleTimeout => (
                ExecutionState::Unknown,
                ModuleOutcome::Error,
                None,
                Some(err),
                CloseReason::Timeout,
            ),
            Err(err) => (
                ExecutionState::Executed,
                ModuleOutcome::Error,
                None,
                Some(err),
                CloseReason::Error,
            ),
        };
        release_guard.set_close_reason(close_reason);

        let body_still_running = Arc::strong_count(&release_guard) > 1;
        let mut defer_transaction = body_still_running && uow.is_some();
        if let Some(transaction) = uow.as_deref().filter(|_| !body_still_running) {
            if let Some(guard) = transaction.borrow_guard() {
                guard.seal();
                tokio::select! {
                    biased;
                    () = wait_for_cancellation(exec_ctx.cancel_token.as_ref()) => {},
                    () = wait_for_execution_deadline(clock.as_ref(), deadline_ms) => {},
                    () = guard.seal_and_wait() => {},
                }
                defer_transaction = guard.active_borrows() > 0;
            }
            if module_error.is_none() {
                if let Some(error) = execution_interruption(
                    module_id,
                    &exec_ctx,
                    clock.as_ref(),
                    deadline_ms,
                    timeout_ms,
                ) {
                    release_guard.set_close_reason(interruption_close_reason(&error));
                    module_outcome = if error.code == ErrorCode::ExecutionCancelled {
                        ModuleOutcome::Cancelled
                    } else {
                        ModuleOutcome::Error
                    };
                    module_error = Some(error.with_retryable(false));
                    module_output = None;
                }
            }
        }
        let (settle_uow, settle_initial_commit_state) = if defer_transaction {
            if let Some(tx) = uow {
                execution_state = ExecutionState::Unknown;
                release_guard.set_deferred_uow(tx);
                (None, CommitState::Unknown)
            } else {
                (None, initial_commit_state)
            }
        } else {
            (uow, initial_commit_state)
        };

        let res = settle_outcome(
            config,
            redaction,
            None,
            module_id,
            &s16,
            approval_status,
            approval_correlation_id,
            execution_state,
            module_outcome,
            module_output,
            module_error,
            Some(&output_schema),
            &exec_ctx,
            &attempt_id,
            start_ms,
            clock.as_ref(),
            settle_uow.map(|transaction| (transaction, deadline_ms, timeout_ms)),
            settle_initial_commit_state,
            Some(release_guard.as_ref()),
            Some(&mut trace_rec),
        )
        .await;
        if defer_transaction {
            drop(release_guard);
        } else {
            release_guard.release_async().await;
        }
        let out = res?;
        #[allow(clippy::cast_precision_loss)]
        {
            pipeline_trace.total_duration_ms = (clock.monotonic_ms() - start_ms).max(0) as f64;
        }
        pipeline_trace.success = true;
        Ok((out, pipeline_trace))
    };

    if let Some(child_token) = managed_token {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let managed = async move {
            let res = step9_to_11.await;
            let _ = tx.send(res);
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(managed);
        } else {
            let bg = crate::internal_runtime::background_runtime().map_err(|err| {
                ModuleError::new(
                    ErrorCode::GeneralInternalError,
                    format!("Failed to acquire background runtime: {err}"),
                )
            })?;
            bg.spawn(managed);
        }
        let mut waiter_guard = crate::executor::WaiterDropGuard {
            child_token,
            completed: false,
        };
        let result = rx.await;
        waiter_guard.completed = true;
        result.map_err(|_| {
            ModuleError::new(
                ErrorCode::GeneralInternalError,
                "Runtime attempt task terminated unexpectedly before publishing outcome",
            )
        })?
    } else {
        step9_to_11.await
    }
}

/// Execute governed Steps 1–6 before invoking module `preflight()` / `preview()` (never bypasses Authorizer).
fn preflight_passed(check: &str) -> PreflightCheckResult {
    PreflightCheckResult {
        check: check.to_owned(),
        passed: true,
        error: None,
        warnings: vec![],
    }
}

/// Run Steps 1–6 before reporting advisory module preflight and preview.
#[allow(clippy::too_many_lines)]
pub async fn run_governed_preflight(
    registry: &Registry,
    config: &GovernedConfig,
    settings: &ExecutorSettings,
    module_id: &str,
    inputs: Value,
    context: &Context<Value>,
    version_hint: Option<&str>,
) -> PreflightResult {
    let clock: Arc<dyn Clock> = context
        .clock()
        .or_else(|| config.clock.clone())
        .unwrap_or_else(|| Arc::new(SystemClock::new()));
    let start_ms = clock.monotonic_ms();
    let attempt_id = format!("att-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    let mut validation_context = context.clone();
    validation_context.runtime.audit_capture = None;
    let mut exec_ctx = derive_invocation_context(&validation_context, module_id);
    let mut validation_config = config.clone();
    validation_config.audit_disabled = true;
    apply_global_timeout(&mut exec_ctx, &clock, settings.global_timeout);
    let mut checks = vec![PreflightCheckResult {
        check: "module_id".to_string(),
        passed: true,
        error: None,
        warnings: vec![],
    }];

    let mut pre_admission_granted = false;
    match admit_steps_1_to_6(
        registry,
        &validation_config,
        settings,
        module_id,
        inputs,
        &exec_ctx,
        version_hint,
        &attempt_id,
        start_ms,
        clock.as_ref(),
        Some(&mut pre_admission_granted),
        None,
    )
    .await
    {
        Ok(s16) => {
            checks.extend(["module_lookup", ACL_CHECK_NAME, "schema"].map(preflight_passed));
            let policy = ExecutionPolicy::effective(config.policy.as_deref());
            let policy_requires = policy
                .resolve(module_id, Some(&s16.merged_ann))
                .needs_approval;
            let requires_approval = s16.merged_ann.requires_approval
                || policy_requires
                || s16.p1_decision.verdict == DecisionVerdict::RequireApproval
                || s16.p1_decision.approval_required
                || s16.p2_decision.verdict == DecisionVerdict::RequireApproval
                || s16.p2_decision.approval_required;

            let warnings = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                s16.module.preflight(&s16.snapshot.inputs, Some(&exec_ctx))
            }))
            .unwrap_or_else(|_| vec!["Module preflight() panicked".to_owned()]);
            checks.push(PreflightCheckResult {
                check: MODULE_PREFLIGHT_CHECK_NAME.to_string(),
                passed: true,
                error: None,
                warnings,
            });
            let mut predicted_changes = Vec::new();
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                s16.module.preview(&s16.snapshot.inputs, Some(&exec_ctx))
            })) {
                Ok(Some(preview)) => {
                    predicted_changes = preview.changes;
                    checks.push(PreflightCheckResult {
                        check: MODULE_PREVIEW_CHECK_NAME.to_string(),
                        passed: true,
                        error: None,
                        warnings: vec![],
                    });
                }
                Err(_) => checks.push(PreflightCheckResult {
                    check: MODULE_PREVIEW_CHECK_NAME.to_string(),
                    passed: true,
                    error: None,
                    warnings: vec!["Module preview() panicked".to_owned()],
                }),
                Ok(None) => {}
            }
            PreflightResult {
                valid: true,
                checks,
                requires_approval,
                predicted_changes,
            }
        }
        Err(err) => {
            if err.code == ErrorCode::SchemaValidationError && pre_admission_granted {
                checks.extend(["module_lookup", ACL_CHECK_NAME].map(preflight_passed));
            }
            let check_name = match err.code {
                ErrorCode::ACLDenied | ErrorCode::PolicyEvaluationError => ACL_CHECK_NAME,
                ErrorCode::ModuleNotFound | ErrorCode::ModuleDisabled => "module_lookup",
                _ => "schema",
            };
            checks.push(PreflightCheckResult {
                check: check_name.to_string(),
                passed: false,
                error: Some(serde_json::json!({
                    "code": err.wire_code(),
                    "message": err.message,
                })),
                warnings: vec![],
            });
            // Preserve the advisory requirement on schema failure only after
            // unconditional pre-admission has allowed access to this target.
            let requires_approval =
                pre_admission_granted && err.code == ErrorCode::SchemaValidationError && {
                    let merged_ann = registry.governance_annotations(module_id);
                    merged_ann.as_ref().is_some_and(|ann| ann.requires_approval)
                        || ExecutionPolicy::effective(config.policy.as_deref())
                            .resolve(module_id, merged_ann.as_ref())
                            .needs_approval
                };
            PreflightResult {
                valid: false,
                checks,
                requires_approval,
                predicted_changes: vec![],
            }
        }
    }
}

/// Owned settlement state installed once a governed stream enters Step 9, so an
/// explicit `StreamChunks::close()` or drop settles outcome audit BEFORE resolving
/// `StreamCompletionHandle`.
pub(crate) struct GovernedStreamCloseState {
    config: GovernedConfig,
    redaction: Arc<RedactionConfig>,
    module_id: String,
    s16: Steps1To6,
    approval_status: AuditApprovalStatus,
    approval_correlation_id: Option<String>,
    output_schema: Value,
    exec_ctx: Context<Value>,
    attempt_id: String,
    start_ms: i64,
    exec_start_ms: Option<i64>,
    clock: Arc<dyn Clock>,
    lease: Option<Arc<GenerationLease>>,
    release_guard: Option<Arc<AttemptReleaseGuard>>,
}

pub(crate) enum CloseSlotState {
    Active(Box<GovernedStreamCloseState>),
    Settling(tokio::sync::oneshot::Receiver<Option<ModuleError>>),
}

pub(crate) type GovernedStreamCloseSlot = Arc<Mutex<Option<CloseSlotState>>>;

pub(crate) fn new_stream_close_slot() -> GovernedStreamCloseSlot {
    Arc::new(Mutex::new(None))
}

fn spawn_close_settlement(mut state: GovernedStreamCloseState, recorder: Option<StreamRecorder>) {
    // Cancel the invocation token synchronously on drop so producer tasks and
    // pending resource acquisitions observe cancellation even without a runtime.
    if let Some(token) = state.exec_ctx.cancel_token.as_ref() {
        token.cancel_with_reason(CancelReason::CallerCancelled);
    }
    let handle = tokio::runtime::Handle::try_current()
        .or_else(|_| crate::internal_runtime::background_runtime());
    let Ok(handle) = handle else {
        if let Some(rec) = recorder {
            rec.finish_with(StreamEndReason::ConsumerClosed, None);
        }
        return;
    };
    // Measure at drop, excluding any delay scheduling the settlement task.
    #[allow(clippy::cast_precision_loss)]
    let duration = state
        .exec_start_ms
        .map(|start| (state.clock.monotonic_ms() - start).max(0) as f64);
    state.exec_ctx.runtime.governed_duration_ms = duration;
    handle.spawn(async move {
        // Hold the slot GenerationLease across close outcome audit settlement so drain
        // never completes before audit settles.
        let closing_lease = state.lease;
        let release_guard = state.release_guard;
        let cancel_err = ExecutionCancelledError::new(
            &state.module_id,
            format!("Stream '{}' closed by consumer", state.module_id),
        )
        .with_reason(
            state
                .exec_ctx
                .cancel_token
                .as_ref()
                .and_then(CancelToken::reason)
                .or(Some(CancelReason::CallerCancelled)),
        )
        .into();
        let res = settle_outcome(
            &state.config,
            state.redaction.as_ref(),
            recorder.as_ref(),
            &state.module_id,
            &state.s16,
            state.approval_status,
            state.approval_correlation_id,
            ExecutionState::Unknown,
            ModuleOutcome::Cancelled,
            None,
            Some(cancel_err),
            Some(&state.output_schema),
            &state.exec_ctx,
            &state.attempt_id,
            state.start_ms,
            state.clock.as_ref(),
            None,
            CommitState::NotApplicable,
            release_guard.as_deref(),
            None,
        )
        .await;
        if let Some(rg) = release_guard {
            rg.set_close_reason(CloseReason::Cancelled);
            rg.release_async().await;
        }
        drop(closing_lease);
        if let Some(rec) = recorder {
            let err = res
                .err()
                .filter(|error| error.code != ErrorCode::ExecutionCancelled);
            rec.finish_with(StreamEndReason::ConsumerClosed, err.as_ref());
        }
    });
}

pub(crate) fn finalize_closed_governed_stream(
    slot: &GovernedStreamCloseSlot,
    recorder: StreamRecorder,
) {
    let state = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    match state {
        Some(CloseSlotState::Active(active)) => spawn_close_settlement(*active, Some(recorder)),
        Some(CloseSlotState::Settling(rx)) => {
            let handle = tokio::runtime::Handle::try_current()
                .or_else(|_| crate::internal_runtime::background_runtime());
            if let Ok(handle) = handle {
                handle.spawn(async move {
                    let err = rx
                        .await
                        .ok()
                        .flatten()
                        .filter(|error| error.code != ErrorCode::ExecutionCancelled);
                    recorder.finish_with(StreamEndReason::ConsumerClosed, err.as_ref());
                });
            } else {
                recorder.finish_with(StreamEndReason::ConsumerClosed, None);
            }
        }
        None => recorder.finish_with(StreamEndReason::ConsumerClosed, None),
    }
}

pub(crate) fn finalize_closed_governed_stream_plain(slot: &GovernedStreamCloseSlot) {
    let state = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(CloseSlotState::Active(active)) = state {
        spawn_close_settlement(*active, None);
    }
}

/// Wrapper for plain `Executor::stream()` in Governed Assembly Mode that triggers
/// close-outcome audit settlement while holding `GenerationLease` if dropped early.
pub(crate) struct GovernedPlainStream<'a> {
    inner: Pin<Box<dyn Stream<Item = Result<Value, ModuleError>> + Send + 'a>>,
    close_slot: GovernedStreamCloseSlot,
}

impl<'a> GovernedPlainStream<'a> {
    pub(crate) fn new(
        inner: Pin<Box<dyn Stream<Item = Result<Value, ModuleError>> + Send + 'a>>,
        close_slot: GovernedStreamCloseSlot,
    ) -> Self {
        Self { inner, close_slot }
    }
}

impl Stream for GovernedPlainStream<'_> {
    type Item = Result<Value, ModuleError>;

    fn poll_next(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

impl Drop for GovernedPlainStream<'_> {
    fn drop(&mut self) {
        finalize_closed_governed_stream_plain(&self.close_slot);
    }
}

/// Execute governed Steps 1–8 admission, hold slot lease across streaming, and settle outcome audit before completion.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn run_governed_stream<'a>(
    registry: &'a Registry,
    config: &'a GovernedConfig,
    settings: Arc<ExecutorSettings>,
    module_id: String,
    inputs: Value,
    context: Context<Value>,
    version_hint: Option<String>,
    recorder: Option<StreamRecorder>,
    close_slot: Option<GovernedStreamCloseSlot>,
) -> Pin<Box<dyn Stream<Item = Result<Value, ModuleError>> + Send + 'a>> {
    Box::pin(async_stream::try_stream! {
        let redaction = Arc::clone(&settings.redaction);
        let merge_depth = settings.max_merge_depth;
        let clock: Arc<dyn Clock> = context
            .clock()
            .or_else(|| config.clock.clone())
            .unwrap_or_else(|| Arc::new(SystemClock::new()));
        let start_ms = clock.monotonic_ms();
        let attempt_id = format!("att-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
        let mut exec_ctx = derive_invocation_context(&context, &module_id);
        apply_global_timeout(&mut exec_ctx, &clock, settings.global_timeout);

        // WR-08: Reject UnitOfWorkFactory on streaming invocations BEFORE Step 1-8 side effects.
        if config.unit_of_work_factory.is_some() {
            Err(ModuleError::new(
                ErrorCode::Official("CONFIG_INVALID"),
                "UnitOfWorkFactory is not permitted on streaming invocations",
            ))?;
            return;
        }

        // Reserve CallBudget slot before admission.
        let budget_reservation = if let Some(budget) = exec_ctx.runtime.budget.as_ref() {
            match budget.reserve(&module_id) {
                Ok(res) => Some(res),
                Err(err) => {
                    emit_safe_pre_dispatch_outcome(
                        config,
                        &attempt_id,
                        &exec_ctx,
                        &module_id,
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                        AuditApprovalStatus::NotRequired,
                        None,
                        AuditOutcome::Error,
                        &err.wire_code(),
                        start_ms,
                        clock.as_ref(),
                    )
                    .await;
                    Err(err)?;
                    return;
                }
            }
        } else {
            None
        };

        let s16 = admit_steps_1_to_6(
            registry,
            config,
            settings.as_ref(),
            &module_id,
            inputs,
            &exec_ctx,
            version_hint.as_deref(),
            &attempt_id,
            start_ms,
            clock.as_ref(),
            None,
            None,
        )
        .await?;
        let timeout_ms = resolve_effective_timeout_ms(
            Some(&s16.timeout_annotations),
            &module_id,
            None,
            settings.default_timeout,
        )?;
        let s78 = admit_steps_7_and_8(
            registry,
            config,
            &module_id,
            &s16,
            &mut exec_ctx,
            &attempt_id,
            start_ms,
            clock.as_ref(),
            recorder.as_ref(),
            None,
        )
        .await?;

        let Steps7And8 {
            approval_status: s78_approval_status,
            approval_correlation_id: s78_approval_correlation_id,
            lease: s78_lease,
            release_guard: stream_release_guard,
        } = s78;
        let mut stream_lease = Some(Arc::clone(&s78_lease));
        let output_schema = s16.module.output_schema();

        // Pre-dispatch deadline check before entering Step 9.
        let (deadline_ms, timeout_ms) = execution_deadline(&exec_ctx, clock.as_ref(), timeout_ms);
        if let Some(dl) = deadline_ms {
            if clock.monotonic_ms() >= dl {
                if let Some(tok) = &exec_ctx.cancel_token {
                    tok.cancel_with_reason(CancelReason::Timeout);
                }
                let err = deadline_race_error(&module_id, &exec_ctx, 0);
                let settled = settle_outcome(
                    config,
                    redaction.as_ref(),
                    recorder.as_ref(),
                    &module_id,
                    &s16,
                    s78_approval_status,
                    s78_approval_correlation_id,
                    ExecutionState::NotExecuted,
                    ModuleOutcome::Unknown,
                    None,
                    Some(err),
                    Some(&output_schema),
                    &exec_ctx,
                    &attempt_id,
                    start_ms,
                    clock.as_ref(),
                    None,
                    CommitState::NotApplicable,
                    Some(stream_release_guard.as_ref()),
                    None,
                )
                .await;
                stream_release_guard.release_async().await;
                if let Err(e) = settled {
                    Err(e)?;
                }
                return;
            }
        }

        // Start CallBudget permit right before entering Step 9.
        let active_budget = if let Some(reservation) = budget_reservation.as_ref() {
            if let Some(permit) = reservation.permit(&module_id) {
                match permit.start() {
                    Ok(active) => {
                        active.bind(&mut exec_ctx);
                        Some(Arc::new(active))
                    }
                    Err(err) => {
                        let settled = settle_outcome(
                            config,
                            redaction.as_ref(),
                            recorder.as_ref(),
                            &module_id,
                            &s16,
                            s78_approval_status,
                            s78_approval_correlation_id,
                            ExecutionState::NotExecuted,
                            ModuleOutcome::Unknown,
                            None,
                            Some(err),
                            Some(&output_schema),
                            &exec_ctx,
                            &attempt_id,
                            start_ms,
                            clock.as_ref(),
                            None,
                            CommitState::NotApplicable,
                            Some(stream_release_guard.as_ref()),
                            None,
                        )
                        .await;
                        stream_release_guard.release_async().await;
                        if let Err(e) = settled {
                            Err(e)?;
                        }
                        return;
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        // Install the close-settlement slot BEFORE resource acquisition so a stream
        // dropped while awaiting factory.open() still emits its terminal outcome audit.
        if let Some(slot) = &close_slot {
            *slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(CloseSlotState::Active(Box::new(GovernedStreamCloseState {
                    config: config.clone(),
                    redaction: Arc::clone(&redaction),
                    module_id: module_id.clone(),
                    s16: s16.clone(),
                    approval_status: s78_approval_status,
                    approval_correlation_id: s78_approval_correlation_id.clone(),
                    output_schema: output_schema.clone(),
                    exec_ctx: exec_ctx.clone(),
                    attempt_id: attempt_id.clone(),
                    start_ms,
                    exec_start_ms: None,
                    clock: Arc::clone(&clock),
                    lease: stream_lease.take(),
                    release_guard: Some(Arc::clone(&stream_release_guard)),
                })));
        }

        // Step 9.0 (W4): Open ResourceFactories across stream producer lifetime.
        match open_step9_resources(
            config,
            &mut exec_ctx,
            &module_id,
            &attempt_id,
            s16.handle.generation,
            clock.as_ref(),
            deadline_ms,
            timeout_ms,
            true,
            &stream_release_guard,
            active_budget.as_ref(),
        )
        .await
        {
            Ok(_) => {}
            Err(open_err) => {
                let Step9OpenError {
                    error: res_err,
                    execution_state: res_exec_state,
                    commit_state: res_commit_state,
                    module_outcome: res_mod_outcome,
                } = open_err;
                let settled = settle_outcome(
                    config,
                    redaction.as_ref(),
                    recorder.as_ref(),
                    &module_id,
                    &s16,
                    s78_approval_status,
                    s78_approval_correlation_id,
                    res_exec_state,
                    res_mod_outcome,
                    None,
                    Some(res_err),
                    Some(&output_schema),
                    &exec_ctx,
                    &attempt_id,
                    start_ms,
                    clock.as_ref(),
                    None,
                    res_commit_state,
                    Some(stream_release_guard.as_ref()),
                    None,
                )
                .await;
                if let Some(slot) = &close_slot {
                    slot.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take();
                }
                stream_release_guard.release_async().await;
                if let Err(e) = settled {
                    Err(e)?;
                }
                return;
            }
        }

        let mut execution_state = ExecutionState::Unknown;
        let mut module_outcome = ModuleOutcome::Unknown;
        let mut module_error: Option<ModuleError> = None;
        let mut accumulated = Value::Object(Map::new());

        let token = exec_ctx.cancel_token.as_ref().expect("governed invocation has a token");
        let (module_token, cancellation_observed) = token.observe_cancellation();
        let mut stream_context = exec_ctx.clone();
        stream_context.cancel_token = Some(module_token);
        let mut exec_start_ms = None;
        let stream = if let Some(error) =
            execution_interruption(&module_id, &exec_ctx, clock.as_ref(), deadline_ms, timeout_ms)
        {
            if config.resource_factories.is_empty() {
                execution_state = ExecutionState::NotExecuted;
            }
            module_outcome = if error.code == ErrorCode::ExecutionCancelled {
                ModuleOutcome::Cancelled
            } else {
                ModuleOutcome::Error
            };
            module_error = Some(error);
            None
        } else {
            // Resource acquisition is outside the module duration, including on early close.
            exec_start_ms = Some(clock.monotonic_ms());
            if let Some(slot) = &close_slot {
                let mut guard = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(CloseSlotState::Active(state)) = guard.as_mut() {
                    state.exec_start_ms = exec_start_ms;
                }
            }
            s16.module
                .as_streaming()
                .map(|streaming| streaming.stream_typed(s16.snapshot.inputs.clone(), &stream_context))
                .or_else(|| s16.module.stream(s16.snapshot.inputs.clone(), &stream_context))
        };
        let streamed = stream.is_some();
        if let Some(producer) = stream {
            let mut inner = track_native_producer(
                producer,
                token,
                cancellation_observed,
                Arc::clone(&s78_lease),
                Arc::clone(&stream_release_guard),
                active_budget,
            );
            let mut chunk_index: usize = 0;
            loop {
                if let Some(error) = execution_interruption(
                    &module_id, &exec_ctx, clock.as_ref(), deadline_ms, timeout_ms,
                ) {
                    module_outcome = if error.code == ErrorCode::ExecutionCancelled {
                        ModuleOutcome::Cancelled
                    } else {
                        ModuleOutcome::Error
                    };
                    execution_state = ExecutionState::Unknown;
                    module_error = Some(error);
                    break;
                }
                let next_item = tokio::select! {
                    biased;
                    () = token.cancelled() => Err(deadline_race_error(&module_id, &exec_ctx, timeout_ms)),
                    () = wait_for_execution_deadline(clock.as_ref(), deadline_ms) => {
                        token.cancel_with_reason(CancelReason::Timeout);
                        Err(deadline_race_error(&module_id, &exec_ctx, timeout_ms))
                    }
                    item = inner.next() => Ok(item),
                };

                match next_item {
                    Err(race_err) => {
                        module_outcome = if race_err.code == ErrorCode::ExecutionCancelled {
                            ModuleOutcome::Cancelled
                        } else {
                            ModuleOutcome::Error
                        };
                        execution_state = ExecutionState::Unknown;
                        module_error = Some(race_err);
                        break;
                    }
                    Ok(None) => break,
                    Ok(Some(Ok(chunk))) => {
                        if !chunk.is_object() {
                            module_error = Some(stream_chunk_not_object_error(chunk_index, &chunk));
                            execution_state = ExecutionState::Executed;
                            module_outcome = ModuleOutcome::Error;
                            break;
                        }
                        if let Err(val_err) = validate_stream_chunk_against_schema(&output_schema, &chunk) {
                            deep_merge_value(&mut accumulated, &chunk, 0, merge_depth);
                            if let Some(ref rec) = recorder {
                                rec.record_governed_output(&accumulated, Some(false));
                            }
                            module_error = Some(val_err);
                            execution_state = ExecutionState::Executed;
                            module_outcome = ModuleOutcome::Error;
                            break;
                        }
                        deep_merge_value(&mut accumulated, &chunk, 0, merge_depth);
                        chunk_index += 1;
                        yield chunk;
                    }
                    Ok(Some(Err(err))) => {
                        if err.code == ErrorCode::ExecutionCancelled {
                            execution_state = ExecutionState::Unknown;
                            module_outcome = ModuleOutcome::Cancelled;
                        } else if err.code == ErrorCode::ModuleTimeout {
                            execution_state = ExecutionState::Unknown;
                            module_outcome = ModuleOutcome::Error;
                        } else {
                            execution_state = ExecutionState::Executed;
                            module_outcome = ModuleOutcome::Error;
                        }
                        module_error = Some(err);
                        break;
                    }
                }
            }
            if module_error.is_none() {
                execution_state = ExecutionState::Executed;
                module_outcome = ModuleOutcome::Ok;
            }
        } else if exec_start_ms.is_some() {
            if let Some(rec) = recorder.as_ref() {
                rec.mark_governed_fallback();
            }
            let exec_res = execute_tracked_unary(
                &s16,
                &exec_ctx,
                Arc::clone(&s78_lease),
                Arc::clone(&stream_release_guard),
                active_budget,
                &clock,
                deadline_ms,
                timeout_ms,
            ).await;
            match exec_res {
                Ok(out) => {
                    deep_merge_value(&mut accumulated, &out, 0, merge_depth);
                    execution_state = ExecutionState::Executed;
                    module_outcome = ModuleOutcome::Ok;
                }
                Err(err) if err.code == ErrorCode::ExecutionCancelled => {
                    execution_state = ExecutionState::Unknown;
                    module_outcome = ModuleOutcome::Cancelled;
                    module_error = Some(err);
                }
                Err(err) if err.code == ErrorCode::ModuleTimeout => {
                    execution_state = ExecutionState::Unknown;
                    module_outcome = ModuleOutcome::Error;
                    module_error = Some(err);
                }
                Err(err) => {
                    execution_state = ExecutionState::Executed;
                    module_outcome = ModuleOutcome::Error;
                    module_error = Some(err);
                }
            }
        }

        drop(s78_lease);
        // Transition close_slot atomically from Active -> Settling(rx) and reclaim GenerationLease.
        // Run final settlement in a spawned Tokio task owning the lease so even if the consumer
        // drops or calls close() while awaiting final audit, settlement completes uninterrupted
        // while holding GenerationLease and StreamCompletionHandle waits for it.
        let (settle_tx, settle_rx) = tokio::sync::oneshot::channel::<Option<ModuleError>>();
        let has_rt = tokio::runtime::Handle::try_current().ok();
        if let Some(slot) = &close_slot {
            let mut guard = slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(CloseSlotState::Active(mut st)) = guard.take() {
                stream_lease = st.lease.take();
            }
            if has_rt.is_some() {
                *guard = Some(CloseSlotState::Settling(settle_rx));
            }
        }

        #[allow(clippy::cast_precision_loss)]
        let exec_duration_ms = exec_start_ms.map(|start| (clock.monotonic_ms() - start).max(0) as f64);
        exec_ctx.runtime.governed_duration_ms = exec_duration_ms;

        let final_output = module_error.is_none().then_some(accumulated);
        let close_reason = match &module_error {
            None => CloseReason::Completed,
            Some(err) if err.code == ErrorCode::ModuleTimeout => CloseReason::Timeout,
            Some(err) if err.code == ErrorCode::ExecutionCancelled => CloseReason::Cancelled,
            Some(_) => CloseReason::Error,
        };
        stream_release_guard.set_close_reason(close_reason);

        let settled = if let Some(rt) = has_rt {
            let cfg_owned = config.clone();
            let redaction_owned = Arc::clone(&redaction);
            let recorder_owned = recorder.clone();
            let module_id_owned = module_id.clone();
            let s16_owned = s16.clone();
            let approval_status_owned = s78_approval_status;
            let approval_cid_owned = s78_approval_correlation_id.clone();
            let output_schema_owned = output_schema.clone();
            let exec_ctx_owned = exec_ctx.clone();
            let attempt_id_owned = attempt_id.clone();
            let clock_owned = Arc::clone(&clock);
            let lease_owned = stream_lease.take();
            let rg_owned = stream_release_guard;
            let join = rt.spawn(async move {
                let settlement_lease = lease_owned;
                let res = settle_outcome(
                    &cfg_owned,
                    redaction_owned.as_ref(),
                    recorder_owned.as_ref(),
                    &module_id_owned,
                    &s16_owned,
                    approval_status_owned,
                    approval_cid_owned,
                    execution_state,
                    module_outcome,
                    final_output,
                    module_error,
                    Some(&output_schema_owned),
                    &exec_ctx_owned,
                    &attempt_id_owned,
                    start_ms,
                    clock_owned.as_ref(),
                    None,
                    CommitState::NotApplicable,
                    Some(rg_owned.as_ref()),
                    None,
                )
                .await;
                rg_owned.release_async().await;
                drop(settlement_lease);
                let _ = settle_tx.send(res.as_ref().err().cloned());
                res
            });
            let res = match join.await {
                Ok(res) => res,
                Err(_) => Err(ModuleError::new(
                    ErrorCode::GeneralInternalError,
                    "Stream settlement task panicked",
                )),
            };
            if let Some(slot) = &close_slot {
                slot.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
            }
            res
        } else {
            let _active_lease_guard = stream_lease;
            let res = settle_outcome(
                config,
                redaction.as_ref(),
                recorder.as_ref(),
                &module_id,
                &s16,
                s78_approval_status,
                s78_approval_correlation_id,
                execution_state,
                module_outcome,
                final_output,
                module_error,
                Some(&output_schema),
                &exec_ctx,
                &attempt_id,
                start_ms,
                clock.as_ref(),
                None,
                CommitState::NotApplicable,
                Some(stream_release_guard.as_ref()),
                None,
            )
            .await;
            stream_release_guard.release_async().await;
            res
        };
        let output = settled?;
        if !streamed {
            yield output;
        }
    })
}

/// Resolve the effective per-call timeout in milliseconds.
///
/// Starts from the module's declared `annotations.extra["resources"]["timeout"]`
/// (spec D-11), falls back to `settings.default_timeout`, then clamps against
/// whatever remains of `global_deadline`. `0` means "no timeout".
fn resolve_effective_timeout_ms(
    annotations: Option<&ModuleAnnotations>,
    module_id: &str,
    global_deadline: Option<f64>,
    default_timeout: u64,
) -> Result<u64, ModuleError> {
    let declared_timeout = annotations
        .and_then(|ann| ann.extra.get("resources"))
        .and_then(|resources| resources.get("timeout"));
    if let Some(v) = declared_timeout {
        let is_negative = v.as_i64().is_some_and(|n| n < 0) || v.as_f64().is_some_and(|f| f < 0.0);
        if is_negative {
            return Err(ModuleError::new(
                ErrorCode::GeneralInvalidInput,
                format!(
                    "Module '{module_id}' declares a negative timeout ({v}); timeout must be non-negative"
                ),
            ));
        }
    }
    let per_module_timeout_ms = declared_timeout.and_then(Value::as_u64);
    let mut timeout_ms = per_module_timeout_ms.unwrap_or(default_timeout);
    if let Some(deadline) = global_deadline {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let remaining_ms = ((deadline - now) * 1000.0) as u64;
        if remaining_ms == 0 {
            let retryable = annotations.is_some_and(|ann| ann.idempotent);
            return Err(ModuleError::new(
                ErrorCode::ModuleTimeout,
                format!("Module '{module_id}' execution aborted: global deadline already exceeded"),
            )
            .with_retryable(retryable));
        }
        if timeout_ms == 0 || remaining_ms < timeout_ms {
            timeout_ms = remaining_ms;
        }
    }
    Ok(timeout_ms)
}
