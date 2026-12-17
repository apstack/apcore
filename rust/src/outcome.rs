// APCore 0.35 — Five-dimension InvocationOutcome model and resolution rules.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::audit::{AuditStatus, CommitState, ExecutionState, ModuleOutcome};

pub const RETRYABLE_CANDIDATE_CODES: &[&str] = &[
    "CIRCUIT_BREAKER_OPEN",
    "POLICY_EVALUATION_ERROR",
    "GENERAL_INTERNAL_ERROR",
    "APPROVAL_TIMEOUT",
    "MODULE_TIMEOUT",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvocationStatus {
    Succeeded,
    Failed,
    Denied,
    PendingApproval,
    Cancelled,
    TimedOut,
}

impl InvocationStatus {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Denied => "denied",
            Self::PendingApproval => "pending_approval",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    FixInput,
    RequestAccess,
    AwaitApproval,
    DiscoverAlternative,
    Retry,
    Reconcile,
    Stop,
}

impl RecoveryAction {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::FixInput => "fix_input",
            Self::RequestAccess => "request_access",
            Self::AwaitApproval => "await_approval",
            Self::DiscoverAlternative => "discover_alternative",
            Self::Retry => "retry",
            Self::Reconcile => "reconcile",
            Self::Stop => "stop",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeApprovalStatus {
    NotRequired,
    Pending,
    Approved,
    Rejected,
    Timeout,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutcomeError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutcomeApproval {
    pub status: OutcomeApprovalStatus,
    pub approval_correlation_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutcomeRecovery {
    pub action: RecoveryAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvocationOutcome<T = Value> {
    pub invocation_id: String,
    pub attempt_id: String,
    pub trace_id: String,
    pub idempotency_key: Option<String>,
    pub audit_id: Option<String>,
    pub status: InvocationStatus,
    pub execution_state: ExecutionState,
    pub executed: Option<bool>,
    pub module_outcome: ModuleOutcome,
    pub commit_state: CommitState,
    pub module_error_code: Option<String>,
    pub audit_status: AuditStatus,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<OutcomeError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<OutcomeApproval>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery: Option<OutcomeRecovery>,
    #[serde(skip)]
    pub diagnostics: Vec<Value>,
}

impl InvocationOutcome<Value> {
    /// Produce the closed JSON projection validated by `invocation-outcome.schema.json`.
    #[must_use]
    pub fn to_conformance_projection(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("invocation_id".into(), json!(self.invocation_id));
        obj.insert("attempt_id".into(), json!(self.attempt_id));
        obj.insert("trace_id".into(), json!(self.trace_id));
        obj.insert("idempotency_key".into(), json!(self.idempotency_key));
        obj.insert("audit_id".into(), json!(self.audit_id));
        obj.insert("status".into(), json!(self.status));
        obj.insert("execution_state".into(), json!(self.execution_state));
        obj.insert("executed".into(), json!(self.executed));
        obj.insert("module_outcome".into(), json!(self.module_outcome));
        obj.insert("commit_state".into(), json!(self.commit_state));
        obj.insert("module_error_code".into(), json!(self.module_error_code));
        obj.insert("audit_status".into(), json!(self.audit_status));
        obj.insert("retryable".into(), json!(self.retryable));
        if self.status == InvocationStatus::Succeeded {
            let out = match &self.output {
                Some(Value::Object(m)) => Value::Object(m.clone()),
                _ => json!({}),
            };
            obj.insert("output".into(), out);
        } else if let Some(err) = &self.error {
            obj.insert("error".into(), json!(err));
        }
        if let Some(approval) = &self.approval {
            obj.insert("approval".into(), json!(approval));
        }
        if self.status != InvocationStatus::Succeeded {
            if let Some(rec) = &self.recovery {
                obj.insert("recovery".into(), json!(rec));
            }
        }
        Value::Object(obj)
    }
}

#[must_use]
pub fn executed_from_state(state: ExecutionState) -> Option<bool> {
    match state {
        ExecutionState::NotExecuted => Some(false),
        ExecutionState::Executed => Some(true),
        ExecutionState::Unknown => None,
    }
}

fn default_recovery_action(
    error_code: &str,
    execution_state: ExecutionState,
    commit_state: CommitState,
    audit_status: AuditStatus,
    retryable: bool,
) -> RecoveryAction {
    if execution_state == ExecutionState::Unknown
        || commit_state == CommitState::Unknown
        || audit_status == AuditStatus::PostCommitFailed
        || matches!(
            error_code,
            "AUDIT_POST_COMMIT_FAILED"
                | "AUDIT_PRE_DISPATCH_FAILED"
                | "TRANSACTION_COMMIT_UNKNOWN"
                | "TRANSACTION_ROLLBACK_FAILED"
        )
    {
        return RecoveryAction::Reconcile;
    }
    match error_code {
        "APPROVAL_PENDING" => RecoveryAction::AwaitApproval,
        "SCHEMA_VALIDATION_ERROR" | "GENERAL_INVALID_INPUT" | "INVALID_MODULE_ID" => {
            RecoveryAction::FixInput
        }
        "ACL_DENIED" | "POLICY_DENIED" | "APPROVAL_DENIED" => RecoveryAction::RequestAccess,
        "MODULE_NOT_FOUND" | "MODULE_DISABLED" => RecoveryAction::DiscoverAlternative,
        _ if retryable => RecoveryAction::Retry,
        _ => RecoveryAction::Stop,
    }
}

fn status_for_error(error_code: &str) -> InvocationStatus {
    match error_code {
        "APPROVAL_PENDING" => InvocationStatus::PendingApproval,
        "EXECUTION_CANCELLED" => InvocationStatus::Cancelled,
        "MODULE_TIMEOUT" | "APPROVAL_TIMEOUT" => InvocationStatus::TimedOut,
        "ACL_DENIED" | "POLICY_DENIED" | "APPROVAL_DENIED" => InvocationStatus::Denied,
        _ => InvocationStatus::Failed,
    }
}

#[derive(Debug, Clone)]
pub struct ResolveOutcomeInput {
    pub invocation_id: String,
    pub attempt_id: String,
    pub trace_id: String,
    pub idempotency_key: Option<String>,
    pub audit_id: Option<String>,
    pub execution_state: ExecutionState,
    pub module_outcome: ModuleOutcome,
    pub commit_state: CommitState,
    pub audit_status: AuditStatus,
    pub output: Option<Value>,
    pub module_error_code: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub approval: Option<OutcomeApproval>,
    pub transient_retryable: bool,
    pub pending_audit_activation_failed: bool,
    pub diagnostics: Vec<Value>,
}

// The ordered resolution rules combine execution, module, commit, and audit facts.
#[allow(clippy::too_many_lines)]
#[must_use]
pub fn resolve_invocation_outcome(input: ResolveOutcomeInput) -> InvocationOutcome<Value> {
    let mut eff_exec = input.execution_state;
    let eff_commit = input.commit_state;
    let mut eff_mod_outcome = input.module_outcome;
    let mut eff_mod_err = if eff_mod_outcome == ModuleOutcome::Error {
        input.module_error_code
    } else {
        None
    };
    let eff_audit_id = if input.audit_status == AuditStatus::Disabled {
        None
    } else {
        input.audit_id
    };

    if eff_commit == CommitState::Unknown {
        eff_exec = ExecutionState::Unknown;
    }
    if eff_exec == ExecutionState::NotExecuted {
        eff_mod_outcome = ModuleOutcome::Unknown;
        eff_mod_err = None;
    }

    let mut eff_error_code = input.error_code;
    let mut eff_error_msg = input.error_message;
    let mut eff_approval = input.approval;
    let mut extra_diag = input.diagnostics;

    if input.audit_status == AuditStatus::PostCommitFailed {
        if let Some(ref prev_code) = eff_error_code {
            if prev_code != "AUDIT_POST_COMMIT_FAILED" {
                extra_diag.push(json!({
                    "underlying_error_code": prev_code,
                    "underlying_message": eff_error_msg,
                }));
            }
        }
        let promoted_from_other = eff_error_code.as_deref() != Some("AUDIT_POST_COMMIT_FAILED");
        eff_error_code = Some("AUDIT_POST_COMMIT_FAILED".to_string());
        if promoted_from_other || eff_error_msg.is_none() {
            eff_error_msg = Some(
                "Post-dispatch required audit write failed; reconcile before retrying.".to_string(),
            );
        }
        if matches!(
            eff_approval.as_ref().map(|a| a.status),
            Some(OutcomeApprovalStatus::Pending)
        ) {
            eff_approval = None;
        }
    } else if input.audit_status == AuditStatus::ReservationFailed {
        eff_exec = ExecutionState::NotExecuted;
        eff_mod_outcome = ModuleOutcome::Unknown;
        eff_mod_err = None;
        let promoted_from_other = eff_error_code.as_deref() != Some("AUDIT_RESERVATION_FAILED");
        eff_error_code = Some("AUDIT_RESERVATION_FAILED".to_string());
        if promoted_from_other || eff_error_msg.is_none() {
            eff_error_msg =
                Some("Required pre-dispatch audit intent reservation failed.".to_string());
        }
        if matches!(
            eff_approval.as_ref().map(|a| a.status),
            Some(OutcomeApprovalStatus::Pending)
        ) {
            eff_approval = None;
        }
    } else if input.pending_audit_activation_failed
        || (eff_error_code.as_deref() == Some("APPROVAL_PENDING")
            && input.audit_status == AuditStatus::PreDispatchOutcomeFailed)
    {
        eff_exec = ExecutionState::NotExecuted;
        eff_mod_outcome = ModuleOutcome::Unknown;
        eff_mod_err = None;
        let promoted_from_other = eff_error_code.as_deref() != Some("AUDIT_PRE_DISPATCH_FAILED");
        eff_error_code = Some("AUDIT_PRE_DISPATCH_FAILED".to_string());
        if promoted_from_other || eff_error_msg.is_none() {
            eff_error_msg = Some(
                "Required pending approval audit confirmation failed; reconcile approval store."
                    .to_string(),
            );
        }
        eff_approval = None;
    }

    if eff_error_code.is_none()
        && eff_exec == ExecutionState::Executed
        && eff_mod_outcome == ModuleOutcome::Ok
        && matches!(
            eff_commit,
            CommitState::Committed | CommitState::NotApplicable
        )
    {
        let safe_approval = eff_approval.filter(|a| a.status != OutcomeApprovalStatus::Pending);
        return InvocationOutcome {
            invocation_id: input.invocation_id,
            attempt_id: input.attempt_id,
            trace_id: input.trace_id,
            idempotency_key: input.idempotency_key,
            audit_id: eff_audit_id,
            status: InvocationStatus::Succeeded,
            execution_state: ExecutionState::Executed,
            executed: Some(true),
            module_outcome: ModuleOutcome::Ok,
            commit_state: eff_commit,
            module_error_code: None,
            audit_status: input.audit_status,
            retryable: false,
            output: Some(input.output.unwrap_or_else(|| json!({}))),
            error: None,
            approval: safe_approval,
            recovery: None,
            diagnostics: extra_diag,
        };
    }

    let final_code = eff_error_code.unwrap_or_else(|| "GENERAL_INTERNAL_ERROR".to_string());
    let final_msg = eff_error_msg
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| final_code.clone());
    let status = status_for_error(&final_code);

    let retryable = input.transient_retryable
        && eff_exec == ExecutionState::NotExecuted
        && matches!(
            eff_commit,
            CommitState::NotApplicable | CommitState::NotStarted
        )
        && matches!(
            status,
            InvocationStatus::Failed | InvocationStatus::TimedOut
        )
        && matches!(
            input.audit_status,
            AuditStatus::Recorded | AuditStatus::Disabled
        )
        && RETRYABLE_CANDIDATE_CODES.contains(&final_code.as_str());

    let action = default_recovery_action(
        &final_code,
        eff_exec,
        eff_commit,
        input.audit_status,
        retryable,
    );

    InvocationOutcome {
        invocation_id: input.invocation_id,
        attempt_id: input.attempt_id,
        trace_id: input.trace_id,
        idempotency_key: input.idempotency_key,
        audit_id: eff_audit_id,
        status,
        execution_state: eff_exec,
        executed: executed_from_state(eff_exec),
        module_outcome: eff_mod_outcome,
        commit_state: eff_commit,
        module_error_code: eff_mod_err,
        audit_status: input.audit_status,
        retryable,
        output: None,
        error: Some(OutcomeError {
            code: final_code,
            message: final_msg,
        }),
        approval: eff_approval,
        recovery: Some(OutcomeRecovery { action }),
        diagnostics: extra_diag,
    }
}
