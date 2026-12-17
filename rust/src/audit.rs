// APCore Protocol — Two-phase AuditSink / AuditAck contract (0.35 Core Contracts §2.5)

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::authorizer::{AuthorizationPhase, DecisionVerdict};
use crate::errors::ModuleError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditPhase {
    Intent,
    Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    Ok,
    #[serde(alias = "approval_pending")]
    Error,
    Denied,
    Cancelled,
    #[serde(alias = "pending")]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionState {
    NotExecuted,
    Unknown,
    Executed,
}

impl ExecutionState {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotExecuted => "not_executed",
            Self::Unknown => "unknown",
            Self::Executed => "executed",
        }
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CommitState {
    #[default]
    NotApplicable,
    NotStarted,
    Committed,
    RolledBack,
    Unknown,
}

impl CommitState {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotApplicable => "not_applicable",
            Self::NotStarted => "not_started",
            Self::Committed => "committed",
            Self::RolledBack => "rolled_back",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditStatus {
    Disabled,
    Recorded,
    ReservationFailed,
    PreDispatchOutcomeFailed,
    PostCommitFailed,
    DroppedFailOpen,
}

impl AuditStatus {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Recorded => "recorded",
            Self::ReservationFailed => "reservation_failed",
            Self::PreDispatchOutcomeFailed => "pre_dispatch_outcome_failed",
            Self::PostCommitFailed => "post_commit_failed",
            Self::DroppedFailOpen => "dropped_fail_open",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModuleOutcome {
    Ok,
    Error,
    Cancelled,
    Unknown,
}

impl ModuleOutcome {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditFailurePolicy {
    #[default]
    FailClosed,
    FailOpen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditApprovalStatus {
    NotRequired,
    Approved,
    Rejected,
    Pending,
    Timeout,
    Expired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditRecord {
    pub audit_id: String,
    pub attempt_id: String,
    pub phase: AuditPhase,
    pub trace_id: String,
    pub module_id: String,
    pub module_version: Option<String>,
    pub version_slot: Option<String>,
    pub registration_generation: Option<u64>,
    pub caller_id: Option<String>,
    pub identity: Option<Value>,
    pub idempotency_key: Option<String>,
    pub canonical_args_digest: Option<String>,
    pub redacted_inputs: Option<Value>,
    pub redacted_output: Option<Value>,
    #[serde(
        default,
        serialize_with = "serialize_audit_verdict",
        deserialize_with = "deserialize_audit_verdict"
    )]
    pub auth_verdict: Option<DecisionVerdict>,
    pub auth_rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_phase: Option<AuthorizationPhase>,
    pub approval_status: AuditApprovalStatus,
    pub approval_correlation_id: Option<String>,
    pub execution_state: ExecutionState,
    #[serde(default)]
    pub commit_state: CommitState,
    pub outcome: AuditOutcome,
    pub error_code: Option<String>,
    pub duration_ms: i64,
    pub monotonic_ms: i64,
    pub wall_utc_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[allow(clippy::ref_option, clippy::trivially_copy_pass_by_ref)] // serde passes field references.
fn serialize_audit_verdict<S>(
    verdict: &Option<DecisionVerdict>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match verdict {
        Some(value) => value.serialize(serializer),
        None => serializer.serialize_str("not_evaluated"),
    }
}

fn deserialize_audit_verdict<'de, D>(deserializer: D) -> Result<Option<DecisionVerdict>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<String>::deserialize(deserializer)? {
        None => Ok(None),
        Some(value) if value == "not_evaluated" => Ok(None),
        Some(value) => {
            DecisionVerdict::deserialize(serde::de::value::StringDeserializer::new(value)).map(Some)
        }
    }
}

pub(crate) fn safe_rule_id(rule_id: &str) -> bool {
    let mut bytes = rule_id.bytes();
    rule_id.len() <= 64
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && bytes
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b':' | b'-'))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditAck {
    pub acknowledged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl AuditAck {
    #[must_use]
    pub fn ok(record_id: impl Into<String>) -> Self {
        Self {
            acknowledged: true,
            record_id: Some(record_id.into()),
            error: None,
        }
    }

    #[must_use]
    pub fn rejected(record_id: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            acknowledged: false,
            record_id: Some(record_id.into()),
            error: Some(error.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecoveryPayload {
    pub audit_id: String,
    pub attempt_id: String,
    pub trace_id: String,
    pub idempotency_key: Option<String>,
    pub execution_state: ExecutionState,
    pub executed: Option<bool>,
    pub audit_status: AuditStatus,
    pub module_outcome: ModuleOutcome,
    pub module_error_code: Option<String>,
    pub retryable: bool,
}

impl AuditRecoveryPayload {
    #[must_use]
    pub fn to_details(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("audit_id".into(), Value::String(self.audit_id.clone()));
        map.insert("attempt_id".into(), Value::String(self.attempt_id.clone()));
        map.insert("trace_id".into(), Value::String(self.trace_id.clone()));
        map.insert(
            "idempotency_key".into(),
            match &self.idempotency_key {
                Some(k) => Value::String(k.clone()),
                None => Value::Null,
            },
        );
        map.insert(
            "execution_state".into(),
            Value::String(self.execution_state.as_str().to_string()),
        );
        map.insert(
            "executed".into(),
            match self.executed {
                Some(b) => Value::Bool(b),
                None => Value::Null,
            },
        );
        map.insert(
            "audit_status".into(),
            Value::String(self.audit_status.as_str().to_string()),
        );
        map.insert(
            "module_outcome".into(),
            Value::String(self.module_outcome.as_str().to_string()),
        );
        map.insert(
            "module_error_code".into(),
            match &self.module_error_code {
                Some(c) => Value::String(c.clone()),
                None => Value::Null,
            },
        );
        map.insert("retryable".into(), Value::Bool(self.retryable));
        map
    }
}

/// Read-only handle for an audit diagnostic from one governed invocation.
#[derive(Clone, Debug)]
pub(crate) struct SettledOutcomeFacts {
    pub attempt_id: String,
    pub audit_id: Option<String>,
    pub execution_state: ExecutionState,
    pub module_outcome: ModuleOutcome,
    pub commit_state: Option<CommitState>,
    pub audit_status: AuditStatus,
    pub module_error_code: Option<String>,
    pub approval_correlation_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AuditDiagnosticCapture(Arc<Mutex<CaptureState>>);

#[derive(Debug, Default)]
struct CaptureState {
    claimed: bool,
    diagnostic: Option<AuditRecoveryPayload>,
    settled_execution_state: Option<ExecutionState>,
    settled_facts: Option<SettledOutcomeFacts>,
}

impl AuditDiagnosticCapture {
    /// Return Core's execution state after outcome audit handling completes.
    #[must_use]
    pub fn settled_execution_state(&self) -> Option<ExecutionState> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .settled_execution_state
    }

    pub(crate) fn settle_execution_state(&self, state: ExecutionState) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .settled_execution_state = Some(state);
    }

    pub(crate) fn record_settled_facts(&self, facts: SettledOutcomeFacts, only_if_absent: bool) {
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if only_if_absent && guard.settled_facts.is_some() {
            return;
        }
        guard.settled_facts = Some(facts);
    }

    pub(crate) fn settled_facts(&self) -> Option<SettledOutcomeFacts> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .settled_facts
            .clone()
    }

    /// Return the latest diagnostic for the captured invocation.
    #[must_use]
    pub fn diagnostic(&self) -> Option<AuditRecoveryPayload> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .diagnostic
            .clone()
    }

    pub(crate) fn claim(&self) -> bool {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !std::mem::replace(&mut state.claimed, true)
    }

    pub(crate) fn record(&self, diagnostic: &AuditRecoveryPayload) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.diagnostic = Some(diagnostic.clone());
        let (commit_state, approval_correlation_id) =
            state.settled_facts.as_ref().map_or((None, None), |facts| {
                (facts.commit_state, facts.approval_correlation_id.clone())
            });
        state.settled_facts = Some(SettledOutcomeFacts {
            attempt_id: diagnostic.attempt_id.clone(),
            audit_id: Some(diagnostic.audit_id.clone()),
            execution_state: diagnostic.execution_state,
            module_outcome: diagnostic.module_outcome,
            commit_state,
            audit_status: diagnostic.audit_status,
            module_error_code: diagnostic.module_error_code.clone(),
            approval_correlation_id,
        });
    }
}

#[async_trait]
pub trait AuditSink: Send + Sync + std::fmt::Debug {
    /// Whether this sink acknowledges without retaining audit records.
    fn discards_records(&self) -> bool {
        false
    }

    async fn record(&self, entry: AuditRecord) -> Result<AuditAck, ModuleError>;
}

/// Pure-memory reference AuditSink for testing and local inspection.
#[derive(Debug)]
pub struct InMemoryAuditSink {
    records: Mutex<VecDeque<AuditRecord>>,
    acknowledge: AtomicBool,
    max_entries: Option<std::num::NonZeroUsize>,
}

impl Default for InMemoryAuditSink {
    fn default() -> Self {
        Self::new(true, None)
    }
}

impl InMemoryAuditSink {
    /// Construct an in-memory audit sink with a validated optional capacity.
    ///
    /// Rejects `Some(0)` at construction time (IV-20) to prevent unbounded spin-loops.
    pub fn try_new(acknowledge: bool, max_entries: Option<usize>) -> Result<Self, ModuleError> {
        let validated = match max_entries {
            None => None,
            Some(0) => {
                return Err(ModuleError::invalid_input(
                    "InMemoryAuditSink max_entries must be a positive integer (>= 1)",
                ));
            }
            Some(n) => std::num::NonZeroUsize::new(n),
        };
        Ok(Self {
            records: Mutex::new(VecDeque::new()),
            acknowledge: AtomicBool::new(acknowledge),
            max_entries: validated,
        })
    }

    /// Construct with a `NonZeroUsize` capacity (infallible at the type level).
    #[must_use]
    pub fn with_capacity(acknowledge: bool, max_entries: Option<std::num::NonZeroUsize>) -> Self {
        Self {
            records: Mutex::new(VecDeque::new()),
            acknowledge: AtomicBool::new(acknowledge),
            max_entries,
        }
    }

    /// Construct an in-memory audit sink. Panics if `max_entries` is `Some(0)`;
    /// prefer [`InMemoryAuditSink::try_new`] or [`InMemoryAuditSink::with_capacity`].
    #[must_use]
    pub fn new(acknowledge: bool, max_entries: Option<usize>) -> Self {
        Self::try_new(acknowledge, max_entries).expect("InMemoryAuditSink max_entries must be >= 1")
    }

    pub fn set_acknowledge(&self, acknowledge: bool) {
        self.acknowledge.store(acknowledge, Ordering::SeqCst);
    }

    #[must_use]
    pub fn records(&self) -> Vec<AuditRecord> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    pub fn clear(&self) {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

#[async_trait]
impl AuditSink for InMemoryAuditSink {
    async fn record(&self, entry: AuditRecord) -> Result<AuditAck, ModuleError> {
        let audit_id = entry.audit_id.clone();
        {
            let mut guard = self
                .records
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(max) = self.max_entries {
                let limit = max.get();
                while guard.len() >= limit {
                    guard.pop_front();
                }
            }
            guard.push_back(entry);
        }
        if self.acknowledge.load(Ordering::SeqCst) {
            Ok(AuditAck::ok(audit_id))
        } else {
            Ok(AuditAck::rejected(
                audit_id,
                "Simulated audit sink rejection",
            ))
        }
    }
}
