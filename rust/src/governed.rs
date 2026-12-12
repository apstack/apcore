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

use crate::approval::{ApprovalBinding, ApprovalRequest, GovernedApprovalHandler};
use crate::audit::{
    AuditApprovalStatus, AuditFailurePolicy, AuditOutcome, AuditPhase, AuditRecord,
    AuditRecoveryPayload, AuditSink, AuditStatus, ExecutionState, ModuleOutcome,
};
use crate::authorizer::{
    AccessDecision, AuthorizationPhase, AuthorizationRequest, Authorizer, DecisionVerdict,
};
use crate::builtin_steps::resolve_effective_timeout_ms;
use crate::cancel::{deadline_race_error_code, wait_for_cancellation, CancelReason, CancelToken};
use crate::clock::{Clock, SystemClock};
use crate::context::Context;
use crate::errors::{ErrorCode, ModuleError};
use crate::executor::{
    deep_merge_value, redact_sensitive_with, stream_chunk_not_object_error,
    validate_against_schema, ExecutorSettings,
};
use crate::middleware::{Middleware, MiddlewareManager};
use crate::module::{
    Module, ModuleAnnotations, PreflightCheckResult, PreflightResult, ACL_CHECK_NAME,
    MODULE_PREFLIGHT_CHECK_NAME, MODULE_PREVIEW_CHECK_NAME,
};
use crate::policy::{final_arguments_digest, ExecutionPolicy};
use crate::registry::{GenerationHandle, GenerationLease, Registry};
use crate::stream_completion::{StreamAuditMetadata, StreamEndReason, StreamRecorder};
use crate::utils::redaction::RedactionConfig;
use crate::utils::{guard_call_chain, propagate_module_error};

pub const DIGEST_ENCODING_VERSION: &str = "apcore-canon-v1";
const APPROVAL_TOKEN_KEY: &str = "_approval_token";
const MAX_DIAGNOSTICS: usize = 1024;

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

/// Configuration for Governed Assembly Mode on [`crate::Executor`].
#[derive(Clone)]
pub struct GovernedConfig {
    pub authorizer: Option<Arc<dyn Authorizer>>,
    pub audit_sink: Option<Arc<dyn AuditSink>>,
    pub audit_failure_policy: AuditFailurePolicy,
    pub approval_handler: Option<Arc<dyn GovernedApprovalHandler>>,
    pub policy: Option<Arc<ExecutionPolicy>>,
    pub clock: Option<Arc<dyn Clock>>,
    pub normalizers: Vec<InputNormalizer>,
    pub last_diagnostic: Arc<Mutex<Option<AuditRecoveryPayload>>>,
    diagnostics: Arc<Mutex<VecDeque<(String, AuditRecoveryPayload)>>>,
    slot_locks: Arc<SlotLockMap>,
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
            last_diagnostic: Arc::new(Mutex::new(None)),
            diagnostics: Arc::new(Mutex::new(VecDeque::new())),
            slot_locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl GovernedConfig {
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

fn execution_deadline_ms(
    context: &Context<Value>,
    clock: &dyn Clock,
    timeout_ms: u64,
) -> Option<i64> {
    let global_deadline = context.runtime.governed_deadline_ms;
    if timeout_ms == 0 {
        return global_deadline;
    }
    let module_deadline = clock
        .monotonic_ms()
        .saturating_add(i64::try_from(timeout_ms).unwrap_or(i64::MAX));
    Some(global_deadline.map_or(module_deadline, |global| global.min(module_deadline)))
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
    match (cid, credential) {
        (Some(c), Some(cred)) if c == cred => None,
        (other, _) => other,
    }
}

async fn emit_audit(
    sink: Option<&Arc<dyn AuditSink>>,
    record: AuditRecord,
    context: &Context<Value>,
    clock: &dyn Clock,
    strict_deadline: bool,
) -> bool {
    let Some(sink) = sink else {
        return false;
    };
    if strict_deadline
        && context
            .cancel_token
            .as_ref()
            .is_some_and(CancelToken::is_cancelled)
    {
        return false;
    }
    let dl_ms = context.runtime.governed_deadline_ms.map(|raw_dl| {
        let now = clock.monotonic_ms();
        if strict_deadline || raw_dl > now {
            raw_dl
        } else {
            now.saturating_add(5000)
        }
    });
    if strict_deadline && dl_ms.is_some_and(|dl| clock.monotonic_ms() >= dl) {
        return false;
    }
    let cancel_tok = if strict_deadline {
        context.cancel_token.clone()
    } else {
        None
    };
    match (dl_ms, cancel_tok) {
        (Some(dl), Some(tok)) => {
            tokio::select! {
                biased;
                res = sink.record(record) => res.is_ok_and(|ack| ack.acknowledged),
                () = tok.cancelled() => false,
                () = clock.sleep_until_ms(dl) => false,
            }
        }
        (Some(dl), None) => {
            tokio::select! {
                biased;
                res = sink.record(record) => res.is_ok_and(|ack| ack.acknowledged),
                () = clock.sleep_until_ms(dl) => false,
            }
        }
        (None, Some(tok)) => {
            tokio::select! {
                biased;
                res = sink.record(record) => res.is_ok_and(|ack| ack.acknowledged),
                () = tok.cancelled() => false,
            }
        }
        (None, None) => sink.record(record).await.is_ok_and(|ack| ack.acknowledged),
    }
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

fn safe_rule_id(rule_id: &str) -> bool {
    let mut bytes = rule_id.bytes();
    rule_id.len() <= 64
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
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
        auth_rule_id: auth_rule_id.filter(|rule_id| safe_rule_id(rule_id)),
        auth_phase,
        approval_status,
        approval_correlation_id,
        execution_state,
        outcome,
        error_code,
        duration_ms: (now_ms - start_ms).max(0),
        monotonic_ms: now_ms,
        wall_utc_ms: clock.wall_utc_ms(),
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
    if let Some(key) = parent.idempotency_key() {
        exec_ctx = exec_ctx.with_idempotency_key(key);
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
        _ => ModuleError::new(
            ErrorCode::ExecutionCancelled,
            format!("Execution of '{module_id}' was cancelled"),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
async fn emit_safe_pre_dispatch_outcome_with_deadline(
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
    strict_deadline: bool,
) {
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
    let acknowledged = emit_audit(
        config.audit_sink.as_ref(),
        rec,
        context,
        clock,
        strict_deadline,
    )
    .await;
    if acknowledged {
        if let Some(capture) = &context.runtime.audit_capture {
            capture.settle_execution_state(ExecutionState::NotExecuted);
        }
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
) {
    emit_safe_pre_dispatch_outcome_with_deadline(
        config,
        attempt_id,
        context,
        module_id,
        handle,
        canonical_digest,
        redacted_inputs,
        auth_verdict,
        auth_rule_id,
        auth_phase,
        approval_status,
        approval_correlation_id,
        outcome,
        error_code,
        start_ms,
        clock,
        true,
    )
    .await;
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
    let p1_decision = match authorize_phase(config.authorizer.as_ref(), &p1_req, clock).await {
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
    let p2_decision = match authorize_phase(config.authorizer.as_ref(), &p2_req, clock).await {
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
}

async fn consume_with_cancel_and_deadline(
    handler: &Arc<dyn GovernedApprovalHandler>,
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
async fn execute_tracked_unary(
    admission: &Steps1To6,
    context: &Context<Value>,
    lease: Arc<GenerationLease>,
    budget: Option<Arc<crate::call_budget::ActiveBudget>>,
    clock: &dyn Clock,
    deadline_ms: Option<i64>,
    start_ms: i64,
) -> Result<Value, ModuleError> {
    let module_id = &admission.handle.module_id;
    let token = context
        .cancel_token
        .as_ref()
        .expect("governed invocation has a token");
    token.check_for(module_id)?;
    let timeout_ms = deadline_ms.map_or(0, |deadline| {
        u64::try_from(deadline.saturating_sub(start_ms)).unwrap_or(0)
    });
    let task_module_id = module_id.clone();
    let task_token = token.clone();
    let module = Arc::clone(&admission.module);
    let inputs = admission.snapshot.inputs.clone();
    let (module_token, cancellation_observed) = token.observe_cancellation();
    let mut exec_ctx = context.clone();
    exec_ctx.cancel_token = Some(module_token);
    let invocation = token.spawn_tracked(
        async move {
            let _lease = lease;
            let _budget = budget;
            task_token.check_for(&task_module_id)?;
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
        () = wait_for_execution_deadline(clock, deadline_ms) => {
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
    budget: Option<Arc<crate::call_budget::ActiveBudget>>,
) -> crate::module::ChunkStream {
    let (requests, mut demand) = tokio::sync::mpsc::channel::<ChunkDelivery>(1);
    let task_token = token.clone();
    token.spawn_tracked(
        async move {
            let _lease = lease;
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
                "Resume credential supplied but no GovernedApprovalHandler is configured",
            ));
        };
        let Ok(ver) = handler
            .verify_approval(cred, &binding, clock.monotonic_ms())
            .await
        else {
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
                ver.reason
                    .unwrap_or_else(|| format!("Approval {}", ver.status)),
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
            ..ApprovalRequest::default()
        };
        let Ok(res) = handler.request_approval(&req).await else {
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
        };
        approval_correlation_id = res.observable_id(None).map(str::to_owned);
        match res.status.as_str() {
            "approved" => approval_status = AuditApprovalStatus::Approved,
            "pending" => {
                emit_safe_pre_dispatch_outcome_with_deadline(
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
                    AuditApprovalStatus::Pending,
                    approval_correlation_id.clone(),
                    AuditOutcome::ApprovalPending,
                    "APPROVAL_PENDING",
                    start_ms,
                    clock,
                    false,
                )
                .await;
                // Only the public audit identifier crosses the pending error boundary.
                let mut err = ModuleError::new(ErrorCode::ApprovalPending, "Approval pending");
                if let Some(cid) = approval_correlation_id {
                    err.details
                        .insert("audit_id".to_string(), Value::String(cid));
                }
                return Err(err);
            }
            "timeout" => {
                emit_safe_pre_dispatch_outcome_with_deadline(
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
                    false,
                )
                .await;
                return Err(ModuleError::new(
                    ErrorCode::ApprovalTimeout,
                    res.reason
                        .unwrap_or_else(|| "Approval timed out".to_string()),
                ));
            }
            _ => {
                emit_safe_pre_dispatch_outcome_with_deadline(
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
                    false,
                )
                .await;
                return Err(ModuleError::new(
                    ErrorCode::ApprovalDenied,
                    res.reason
                        .unwrap_or_else(|| "Approval rejected".to_string()),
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
            emit_safe_pre_dispatch_outcome_with_deadline(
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
                false,
            )
            .await;
            return Err(err);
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

    match config.audit_failure_policy {
        AuditFailurePolicy::FailClosed => {
            if !emit_audit(
                config.audit_sink.as_ref(),
                intent_record,
                context,
                clock,
                true,
            )
            .await
            {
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
                        audit_id: recovery.audit_id.clone(),
                        attempt_id: recovery.attempt_id.clone(),
                        trace_id: recovery.trace_id.clone(),
                        idempotency_key: recovery.idempotency_key.clone(),
                        execution_state: recovery.execution_state,
                        executed: recovery.executed,
                        audit_status: recovery.audit_status,
                        module_outcome: recovery.module_outcome,
                        module_error_code: None,
                        retryable: Some(recovery.retryable),
                    });
                }
                return Err(ModuleError::audit_reservation_failed(
                    "Pre-dispatch audit reservation failed",
                    map_to_hashmap(recovery.to_details()),
                ));
            }
        }
        AuditFailurePolicy::FailOpen => {
            if config.audit_sink.is_some()
                && !emit_audit(
                    config.audit_sink.as_ref(),
                    intent_record,
                    context,
                    clock,
                    true,
                )
                .await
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

    // Serialize slot admission commit, lease acquisition, and approval consumption per slot.
    let slot_mutex = config.slot_lock((handle.module_id.clone(), handle.version_slot.clone()));
    let _slot_guard = slot_mutex.lock().await;

    if let Some(tok) = &context.cancel_token {
        if tok.is_cancelled() {
            emit_safe_pre_dispatch_outcome_with_deadline(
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
                false,
            )
            .await;
            tok.check().map_err(ModuleError::from)?;
        }
    }
    if context.caller_id != snapshot.caller_id
        || identity_projection(context) != snapshot.identity_projection
    {
        emit_safe_pre_dispatch_outcome_with_deadline(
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
            false,
        )
        .await;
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
            emit_safe_pre_dispatch_outcome_with_deadline(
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
                false,
            )
            .await;
            return Err(err);
        }
    }

    // Register Step 8 admission commit under Registry's atomic lock WITHOUT acquiring an
    // execution lease (active_leases stays strictly 0 until consume_approval succeeds, per §2.5.B).
    let Ok(_commit_guard) = registry.begin_admission_commit(handle, context.cancel_token.clone())
    else {
        emit_safe_pre_dispatch_outcome_with_deadline(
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
            false,
        )
        .await;
        return Err(step8_approval_denied(
            "Registration disabled, draining, or generation stale",
            attempt_id,
            &context.trace_id,
        ));
    };

    if let (Some(cred), Some(handler)) =
        (s16.credential.as_deref(), config.approval_handler.as_ref())
    {
        match consume_with_cancel_and_deadline(handler, cred, &binding, context, clock).await {
            Ok(consumed) => {
                let consumed_cid =
                    safe_correlation_id(consumed.approval_correlation_id.clone(), Some(cred));
                if !consumed.consumed {
                    emit_safe_pre_dispatch_outcome_with_deadline(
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
                        false,
                    )
                    .await;
                    return Err(step8_approval_denied(
                        consumed.reason.unwrap_or_else(|| {
                            format!("Approval consume failed ({})", consumed.status)
                        }),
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
                    emit_safe_pre_dispatch_outcome_with_deadline(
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
                        false,
                    )
                    .await;
                    return Err(step8_approval_denied(
                        "Cancelled or slot changed during approval consumption",
                        attempt_id,
                        &context.trace_id,
                    ));
                }
            }
            Err(was_cancelled) => {
                emit_safe_pre_dispatch_outcome_with_deadline(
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
                    false,
                )
                .await;
                return Err(step8_approval_denied(
                    "Approval consumption failed or timed out",
                    attempt_id,
                    &context.trace_id,
                ));
            }
        }
    }

    // Promote to execution GenerationLease ONLY AFTER consumption succeeded (§2.5.B).
    let Ok(lease) = registry.acquire_generation_lease(handle, context.cancel_token.clone()) else {
        emit_safe_pre_dispatch_outcome_with_deadline(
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
            false,
        )
        .await;
        return Err(step8_approval_denied(
            "Cancelled or slot changed during approval consumption",
            attempt_id,
            &context.trace_id,
        ));
    };

    Ok(Steps7And8 {
        approval_status,
        approval_correlation_id,
        lease: Arc::new(lease),
    })
}

async fn settle_stream_observer<T>(
    result: impl std::future::Future<Output = Result<T, ModuleError>>,
    context: &Context<Value>,
    clock: &dyn Clock,
) -> bool {
    let deadline = context.runtime.governed_deadline_ms;
    tokio::select! {
        biased;
        result = result => result.is_ok(),
        () = async {
            match &context.cancel_token {
                Some(token) => token.cancelled().await,
                None => std::future::pending().await,
            }
        } => false,
        () = async {
            match deadline {
                Some(deadline) => clock.sleep_until_ms(deadline).await,
                None => std::future::pending().await,
            }
        } => false,
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn settle_outcome(
    config: &GovernedConfig,
    active_mws: &[Arc<dyn Middleware>],
    redaction: &RedactionConfig,
    recorder: Option<&StreamRecorder>,
    stream: bool,
    module_id: &str,
    s16: &Steps1To6,
    approval_status: AuditApprovalStatus,
    approval_correlation_id: Option<String>,
    execution_state: ExecutionState,
    mut module_outcome: ModuleOutcome,
    mut module_output: Option<Value>,
    mut module_error: Option<ModuleError>,
    output_schema: Option<&Value>,
    context: &Context<Value>,
    attempt_id: &str,
    start_ms: i64,
    clock: &dyn Clock,
) -> Result<Value, ModuleError> {
    let handle = &s16.handle;
    let snapshot = &s16.snapshot;
    if execution_state == ExecutionState::Unknown && !s16.merged_ann.idempotent {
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

    let empty_schema = Value::Object(Map::new());
    let redacted_out = match (module_output.as_ref(), output_schema) {
        (Some(out), Some(schema)) => Some(redact_sensitive_with(out, schema, Some(redaction))),
        (Some(out), None) => Some(redact_sensitive_with(out, &empty_schema, Some(redaction))),
        _ => None,
    };

    // Step 11.1: Finalize outcome audit FIRST (strictly before on_error / after observers).
    let err_code = module_error.as_ref().map(|e| e.wire_code().into_owned());
    let audit_outcome = match module_outcome {
        ModuleOutcome::Ok => AuditOutcome::Ok,
        ModuleOutcome::Cancelled => AuditOutcome::Cancelled,
        ModuleOutcome::Error | ModuleOutcome::Unknown => AuditOutcome::Error,
    };
    let outcome_record = make_audit_record(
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
        approval_correlation_id,
        execution_state,
        audit_outcome,
        err_code.clone(),
        start_ms,
        clock,
    );
    let outcome_audit_id = outcome_record.audit_id.clone();
    let outcome_acked = emit_audit(
        config.audit_sink.as_ref(),
        outcome_record,
        context,
        clock,
        false,
    )
    .await;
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
    let audit_status = if outcome_acked && context.runtime.audit_intent_failure.is_none() {
        AuditStatus::Recorded
    } else {
        match config.audit_failure_policy {
            AuditFailurePolicy::FailClosed => {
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
                let details = map_to_hashmap(recovery.to_details());
                config.record_diagnostic(context, &recovery);
                final_error = Some(ModuleError::audit_post_commit_failed(
                    "Post-dispatch audit outcome recording failed",
                    details,
                ));
                AuditStatus::PostCommitFailed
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
        let effective_retryable = if audit_status != AuditStatus::Recorded
            && execution_state != ExecutionState::NotExecuted
        {
            Some(false)
        } else {
            final_error.as_ref().and_then(|e| e.retryable)
        };
        rec.record_audit_metadata(StreamAuditMetadata {
            execution_state,
            executed: executed_bool,
            audit_status,
            audit_id: audit_id.clone(),
            attempt_id: attempt_id.to_string(),
            trace_id: context.trace_id.clone(),
            idempotency_key: context.idempotency_key().map(str::to_owned),
            module_outcome,
            module_error_code: err_code,
            retryable: effective_retryable,
        });
    }

    // Step 11.2: Observer-only middleware after / on_error (strictly AFTER audit settles,
    // receiving redacted inputs & output so raw secrets never cross governance boundaries).
    let mut observer_context = context.clone();
    observer_context.redacted_inputs = snapshot
        .redacted_inputs
        .as_object()
        .map(|values| values.clone().into_iter().collect());
    observer_context.redacted_output = redacted_out
        .as_ref()
        .and_then(Value::as_object)
        .map(|values| values.clone().into_iter().collect());
    if let Some(err) = final_error {
        let err = propagate_module_error(err, module_id, context);
        if module_outcome == ModuleOutcome::Cancelled {
            return Err(err);
        }
        for mw in active_mws.iter().rev() {
            let result = mw.on_error(
                module_id,
                snapshot.redacted_inputs.clone(),
                &err,
                &observer_context,
            );
            if stream {
                let _ = settle_stream_observer(result, &observer_context, clock).await;
            } else {
                let _ = result.await;
            }
        }
        return Err(err);
    }

    let out = module_output.unwrap_or(Value::Null);
    let observer_out = redacted_out.unwrap_or(Value::Null);
    let mut observer_failed = false;
    for mw in active_mws.iter().rev() {
        let result = mw.after(
            module_id,
            snapshot.redacted_inputs.clone(),
            observer_out.clone(),
            &observer_context,
        );
        observer_failed |= if stream {
            !settle_stream_observer(result, &observer_context, clock).await
        } else {
            result.await.is_err()
        };
    }
    if let Some(rec) = recorder {
        rec.record_governed_observers(observer_failed, &out);
    }
    Ok(out)
}

/// Execute a governed unary module call following the 11-step 0.35 Core Contracts PEP.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub async fn run_governed_call(
    registry: &Registry,
    config: &GovernedConfig,
    middleware_manager: &MiddlewareManager,
    settings: &ExecutorSettings,
    module_id: &str,
    inputs: Value,
    context: &Context<Value>,
    version_hint: Option<&str>,
) -> Result<Value, ModuleError> {
    let redaction = settings.redaction.as_ref();
    let clock: Arc<dyn Clock> = context
        .clock()
        .or_else(|| config.clock.clone())
        .unwrap_or_else(|| Arc::new(SystemClock::new()));
    let start_ms = clock.monotonic_ms();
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
        settings,
        module_id,
        inputs,
        &exec_ctx,
        version_hint,
        &attempt_id,
        start_ms,
        clock.as_ref(),
        None,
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
    )
    .await?;

    let lease = Arc::clone(&s78.lease);
    let active_mws = middleware_manager.execution_snapshot();
    let output_schema = s16.module.output_schema();

    // Commit CallBudget permit right before entering Step 9.
    let active_budget = if let Some(reservation) = budget_reservation.as_ref() {
        if let Some(permit) = reservation.permit(module_id) {
            match permit.start() {
                Ok(active) => {
                    active.bind(&mut exec_ctx);
                    Some(Arc::new(active))
                }
                Err(err) => {
                    return settle_outcome(
                        config,
                        &active_mws,
                        redaction,
                        None,
                        false,
                        module_id,
                        &s16,
                        s78.approval_status,
                        s78.approval_correlation_id,
                        ExecutionState::NotExecuted,
                        ModuleOutcome::Error,
                        None,
                        Some(err),
                        Some(&output_schema),
                        &exec_ctx,
                        &attempt_id,
                        start_ms,
                        clock.as_ref(),
                    )
                    .await;
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    // Pre-dispatch deadline check before entering Step 9 (never dispatches an expired call).
    let deadline_ms = execution_deadline_ms(&exec_ctx, clock.as_ref(), timeout_ms);
    if let Some(dl) = deadline_ms {
        if clock.monotonic_ms() >= dl {
            if let Some(tok) = &exec_ctx.cancel_token {
                tok.cancel_with_reason(CancelReason::Timeout);
            }
            let err = deadline_race_error(module_id, &exec_ctx, 0);
            let outcome = if err.code == ErrorCode::ExecutionCancelled {
                ModuleOutcome::Cancelled
            } else {
                ModuleOutcome::Error
            };
            return settle_outcome(
                config,
                &active_mws,
                redaction,
                None,
                false,
                module_id,
                &s16,
                s78.approval_status,
                s78.approval_correlation_id,
                ExecutionState::NotExecuted,
                outcome,
                None,
                Some(err),
                Some(&output_schema),
                &exec_ctx,
                &attempt_id,
                start_ms,
                clock.as_ref(),
            )
            .await;
        }
    }

    // Step 9: Tracked execution boundary (no mutating `before` middleware) with Clock deadline + cancel race.
    let exec_start_ms = clock.monotonic_ms();
    let exec_result = execute_tracked_unary(
        &s16,
        &exec_ctx,
        lease,
        active_budget,
        clock.as_ref(),
        deadline_ms,
        exec_start_ms,
    )
    .await;
    #[allow(clippy::cast_precision_loss)]
    let exec_duration_ms = (clock.monotonic_ms() - exec_start_ms).max(0) as f64;
    exec_ctx.runtime.governed_duration_ms = Some(exec_duration_ms);

    let (execution_state, module_outcome, module_output, module_error) = match exec_result {
        Ok(out) => (ExecutionState::Executed, ModuleOutcome::Ok, Some(out), None),
        Err(err) if err.code == ErrorCode::ExecutionCancelled => (
            ExecutionState::Unknown,
            ModuleOutcome::Cancelled,
            None,
            Some(err),
        ),
        Err(err) if err.code == ErrorCode::ModuleTimeout => (
            ExecutionState::Unknown,
            ModuleOutcome::Error,
            None,
            Some(err),
        ),
        Err(err) => (
            ExecutionState::Executed,
            ModuleOutcome::Error,
            None,
            Some(err),
        ),
    };

    settle_outcome(
        config,
        &active_mws,
        redaction,
        None,
        false,
        module_id,
        &s16,
        s78.approval_status,
        s78.approval_correlation_id,
        execution_state,
        module_outcome,
        module_output,
        module_error,
        Some(&output_schema),
        &exec_ctx,
        &attempt_id,
        start_ms,
        clock.as_ref(),
    )
    .await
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
    let mut exec_ctx = derive_invocation_context(context, module_id);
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
        config,
        settings,
        module_id,
        inputs,
        &exec_ctx,
        version_hint,
        &attempt_id,
        start_ms,
        clock.as_ref(),
        Some(&mut pre_admission_granted),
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
            // `requires_approval` is a module property, not an outcome of the
            // denial: a caller must still learn that the module is gated even
            // though this admission was refused. Preflight therefore projects
            // the descriptor annotation (plus any policy requirement) without
            // running the module, exactly as the accepted path does.
            let module_requires_approval = registry
                .get_definition(module_id)
                .ok()
                .flatten()
                .and_then(|descriptor| descriptor.annotations)
                .is_some_and(|annotations| annotations.requires_approval);
            let policy_requires_approval = ExecutionPolicy::effective(config.policy.as_deref())
                .resolve(module_id, None)
                .needs_approval;
            PreflightResult {
                valid: false,
                checks,
                requires_approval: module_requires_approval || policy_requires_approval,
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
    active_mws: Vec<Arc<dyn Middleware>>,
    redaction: Arc<RedactionConfig>,
    module_id: String,
    s16: Steps1To6,
    approval_status: AuditApprovalStatus,
    approval_correlation_id: Option<String>,
    output_schema: Value,
    exec_ctx: Context<Value>,
    attempt_id: String,
    start_ms: i64,
    exec_start_ms: i64,
    clock: Arc<dyn Clock>,
    lease: Option<Arc<GenerationLease>>,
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
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        if let Some(rec) = recorder {
            rec.finish_with(StreamEndReason::ConsumerClosed, None);
        }
        return;
    };
    handle.spawn(async move {
        // Hold the slot GenerationLease across close outcome audit settlement so drain
        // never completes before audit settles.
        let _lease = state.lease;
        #[allow(clippy::cast_precision_loss)]
        let exec_duration_ms = (state.clock.monotonic_ms() - state.exec_start_ms).max(0) as f64;
        state.exec_ctx.runtime.governed_duration_ms = Some(exec_duration_ms);
        let cancel_err = ModuleError::new(
            ErrorCode::ExecutionCancelled,
            format!("Stream '{}' closed by consumer", state.module_id),
        );
        let res = settle_outcome(
            &state.config,
            &state.active_mws,
            state.redaction.as_ref(),
            recorder.as_ref(),
            true,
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
        )
        .await;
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
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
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
    middleware_manager: &'a MiddlewareManager,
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
        )
        .await?;

        let mut stream_lease = Some(Arc::clone(&s78.lease));
        let active_mws = middleware_manager.execution_snapshot();
        let output_schema = s16.module.output_schema();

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
                            &active_mws,
                            redaction.as_ref(),
                            recorder.as_ref(),
                            true,
                            &module_id,
                            &s16,
                            s78.approval_status,
                            s78.approval_correlation_id,
                            ExecutionState::NotExecuted,
                            ModuleOutcome::Error,
                            None,
                            Some(err),
                            Some(&output_schema),
                            &exec_ctx,
                            &attempt_id,
                            start_ms,
                            clock.as_ref(),
                        )
                        .await;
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

        // Pre-dispatch deadline check before entering Step 9.
        let deadline_ms = execution_deadline_ms(&exec_ctx, clock.as_ref(), timeout_ms);
        if let Some(dl) = deadline_ms {
            if clock.monotonic_ms() >= dl {
                if let Some(tok) = &exec_ctx.cancel_token {
                    tok.cancel_with_reason(CancelReason::Timeout);
                }
                let err = deadline_race_error(&module_id, &exec_ctx, 0);
                let outcome = if err.code == ErrorCode::ExecutionCancelled {
                    ModuleOutcome::Cancelled
                } else {
                    ModuleOutcome::Error
                };
                let settled = settle_outcome(
                    config,
                    &active_mws,
                    redaction.as_ref(),
                    recorder.as_ref(),
                    true,
                    &module_id,
                    &s16,
                    s78.approval_status,
                    s78.approval_correlation_id,
                    ExecutionState::NotExecuted,
                    outcome,
                    None,
                    Some(err),
                    Some(&output_schema),
                    &exec_ctx,
                    &attempt_id,
                    start_ms,
                    clock.as_ref(),
                )
                .await;
                if let Err(e) = settled {
                    Err(e)?;
                }
                return;
            }
        }

        let exec_start_ms = clock.monotonic_ms();
        let mut execution_state = ExecutionState::Unknown;
        let mut module_outcome = ModuleOutcome::Unknown;
        let mut module_error: Option<ModuleError> = None;
        let mut accumulated = Value::Object(Map::new());

        if let Some(slot) = &close_slot {
            *slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(CloseSlotState::Active(Box::new(GovernedStreamCloseState {
                    config: config.clone(),
                    active_mws: active_mws.clone(),
                    redaction: Arc::clone(&redaction),
                    module_id: module_id.clone(),
                    s16: s16.clone(),
                    approval_status: s78.approval_status,
                    approval_correlation_id: s78.approval_correlation_id.clone(),
                    output_schema: output_schema.clone(),
                    exec_ctx: exec_ctx.clone(),
                    attempt_id: attempt_id.clone(),
                    start_ms,
                    exec_start_ms,
                    clock: Arc::clone(&clock),
                    lease: stream_lease.take(),
                })));
        }

        let token = exec_ctx.cancel_token.as_ref().expect("governed invocation has a token");
        let (module_token, cancellation_observed) = token.observe_cancellation();
        let mut stream_context = exec_ctx.clone();
        stream_context.cancel_token = Some(module_token);
        let stream = s16
            .module
            .as_streaming()
            .map(|streaming| streaming.stream_typed(s16.snapshot.inputs.clone(), &stream_context))
            .or_else(|| s16.module.stream(s16.snapshot.inputs.clone(), &stream_context));
        let streamed = stream.is_some();
        if let Some(producer) = stream {
            let mut inner = track_native_producer(
                producer, token, cancellation_observed, Arc::clone(&s78.lease), active_budget,
            );
            let mut chunk_index: usize = 0;
            loop {
                if let Some(tok) = &exec_ctx.cancel_token {
                    if let Err(cancel_err) = tok.check() {
                        module_error = Some(ModuleError::from(cancel_err));
                        execution_state = ExecutionState::Unknown;
                        module_outcome = ModuleOutcome::Cancelled;
                        break;
                    }
                }
                if let Some(dl) = deadline_ms {
                    if clock.monotonic_ms() >= dl {
                        if let Some(tok) = &exec_ctx.cancel_token {
                            tok.cancel_with_reason(CancelReason::Timeout);
                        }
                        let timeout_ms = u64::try_from((dl - exec_start_ms).max(0)).unwrap_or(0);
                        let err = deadline_race_error(&module_id, &exec_ctx, timeout_ms);
                        module_outcome = if err.code == ErrorCode::ExecutionCancelled {
                            ModuleOutcome::Cancelled
                        } else {
                            ModuleOutcome::Error
                        };
                        execution_state = ExecutionState::Unknown;
                        module_error = Some(err);
                        break;
                    }
                }
                let timeout_ms = deadline_ms.map_or(0, |dl| {
                    u64::try_from(dl.saturating_sub(exec_start_ms)).unwrap_or(0)
                });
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
        } else {
            if let Some(rec) = recorder.as_ref() {
                rec.mark_governed_fallback();
            }
            let exec_res = execute_tracked_unary(
                &s16, &exec_ctx, Arc::clone(&s78.lease), active_budget,
                clock.as_ref(), deadline_ms, exec_start_ms,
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
        let exec_duration_ms = (clock.monotonic_ms() - exec_start_ms).max(0) as f64;
        exec_ctx.runtime.governed_duration_ms = Some(exec_duration_ms);

        let final_output = module_error.is_none().then_some(accumulated);

        let settled = if let Some(rt) = has_rt {
            let cfg_owned = config.clone();
            let mws_owned = active_mws;
            let redaction_owned = Arc::clone(&redaction);
            let recorder_owned = recorder.clone();
            let module_id_owned = module_id.clone();
            let s16_owned = s16.clone();
            let approval_status_owned = s78.approval_status;
            let approval_cid_owned = s78.approval_correlation_id.clone();
            let output_schema_owned = output_schema.clone();
            let exec_ctx_owned = exec_ctx.clone();
            let attempt_id_owned = attempt_id.clone();
            let clock_owned = Arc::clone(&clock);
            let lease_owned = stream_lease.take();
            let join = rt.spawn(async move {
                let _lease = lease_owned;
                let res = settle_outcome(
                    &cfg_owned,
                    &mws_owned,
                    redaction_owned.as_ref(),
                    recorder_owned.as_ref(),
                    true,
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
                )
                .await;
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
            settle_outcome(
                config,
                &active_mws,
                redaction.as_ref(),
                recorder.as_ref(),
                true,
                &module_id,
                &s16,
                s78.approval_status,
                s78.approval_correlation_id,
                execution_state,
                module_outcome,
                final_output,
                module_error,
                Some(&output_schema),
                &exec_ctx,
                &attempt_id,
                start_ms,
                clock.as_ref(),
            )
            .await
        };
        let output = settled?;
        if !streamed {
            yield output;
        }
    })
}
