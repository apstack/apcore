// APCore 0.35 — ApprovalScope (v2 binding) and ApprovalAuditCoordinator (pending audit gate).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
    ApprovalVerification,
};
use crate::errors::ModuleError;

pub const APPROVAL_BINDING_FORMAT_V2: &str = "apcore-approval-v2";
pub(crate) const MAX_REVOCATION_EPOCH: u64 = (1 << 53) - 1;

pub(crate) fn advance_revocation_epoch(
    epochs: &mut HashMap<String, u64>,
    partition_id: &str,
) -> Result<u64, ModuleError> {
    let current = epochs.get(partition_id).copied().unwrap_or(0);
    if current >= MAX_REVOCATION_EPOCH {
        return Err(ModuleError::invalid_input(
            "Approval revocation epoch exhausted",
        ));
    }
    let next = current + 1;
    epochs.insert(partition_id.to_owned(), next);
    Ok(next)
}

pub(crate) fn epoch_matches(epochs: &HashMap<String, u64>, scope: Option<&ApprovalScope>) -> bool {
    scope.is_some_and(|scope| {
        scope.revocation_epoch == epochs.get(&scope.partition_id).copied().unwrap_or(0)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecisionState {
    Pending,
    Approved,
    Rejected,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalAuditGateState {
    NotRequired,
    Pending,
    Confirmed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalConsumptionState {
    Unused,
    Consumed,
}

/// Canonical authority scope: sets deduplicated & sorted, delegation order preserved.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthorityScope {
    pub permissions: BTreeSet<String>,
    pub roles: BTreeSet<String>,
    pub scopes: BTreeSet<String>,
    pub delegation_chain: Vec<String>,
    pub constraints: BTreeMap<String, Value>,
}

impl AuthorityScope {
    #[must_use]
    pub fn canonical(
        permissions: impl IntoIterator<Item = String>,
        roles: impl IntoIterator<Item = String>,
        scopes: impl IntoIterator<Item = String>,
        delegation_chain: Vec<String>,
        constraints: BTreeMap<String, Value>,
    ) -> Self {
        Self {
            permissions: permissions.into_iter().collect(),
            roles: roles.into_iter().collect(),
            scopes: scopes.into_iter().collect(),
            delegation_chain,
            constraints,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalScope {
    pub entry_id: String,
    pub partition_id: String,
    pub authority_scope: AuthorityScope,
    pub approval_requirement_digest: String,
    pub revocation_epoch: u64,
}

impl ApprovalScope {
    pub fn try_new(
        entry_id: impl Into<String>,
        partition_id: impl Into<String>,
        authority_scope: AuthorityScope,
        approval_requirement_digest: impl Into<String>,
        revocation_epoch: u64,
    ) -> Result<Self, ModuleError> {
        let entry_id = entry_id.into();
        let partition_id = partition_id.into();
        let approval_requirement_digest = approval_requirement_digest.into();
        if entry_id.is_empty() || partition_id.is_empty() || approval_requirement_digest.is_empty()
        {
            return Err(ModuleError::invalid_input(
                "ApprovalScope requires non-empty entry_id, partition_id, and approval_requirement_digest",
            ));
        }
        if revocation_epoch > MAX_REVOCATION_EPOCH {
            return Err(ModuleError::invalid_input(
                "ApprovalScope.revocation_epoch must be a non-negative safe integer",
            ));
        }
        Ok(Self {
            entry_id,
            partition_id,
            authority_scope,
            approval_requirement_digest,
            revocation_epoch,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedApprovalBinding {
    pub core: ApprovalBinding,
    pub scope: ApprovalScope,
    pub binding_format_version: String,
}

impl ScopedApprovalBinding {
    #[must_use]
    pub fn new(core: ApprovalBinding, scope: ApprovalScope) -> Self {
        Self {
            core,
            scope,
            binding_format_version: APPROVAL_BINDING_FORMAT_V2.to_string(),
        }
    }

    #[must_use]
    pub fn matches(&self, other: &Self) -> bool {
        self.binding_format_version == APPROVAL_BINDING_FORMAT_V2
            && other.binding_format_version == APPROVAL_BINDING_FORMAT_V2
            && self.core == other.core
            && self.scope == other.scope
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditGateConfirmResult {
    pub confirmed: bool,
    pub gate_state: ApprovalAuditGateState,
    pub reason: Option<String>,
}

#[async_trait]
pub trait ApprovalAuditCoordinator: Send + Sync + std::fmt::Debug {
    async fn confirm_approval_audit(
        &self,
        correlation_id: &str,
        attempt_id: &str,
        audit_id: &str,
        receipt: Option<&str>,
    ) -> Result<AuditGateConfirmResult, ModuleError>;
}

#[derive(Debug, Clone)]
struct ScopedGrantRecord {
    credential: String,
    correlation_id: String,
    attempt_id: String,
    binding: Option<ScopedApprovalBinding>,
    decision: ApprovalDecisionState,
    audit_gate: ApprovalAuditGateState,
    consumption: ApprovalConsumptionState,
    expires_at_ms: Option<i64>,
    confirmed_audit_id: Option<String>,
    confirmed_receipt: Option<String>,
}

#[derive(Default)]
struct StoreInner {
    by_credential: HashMap<String, ScopedGrantRecord>,
    by_correlation: HashMap<String, String>,
    by_op_key: HashMap<String, String>,
    revocation_epochs: HashMap<String, u64>,
    last_issued_credential: Option<String>,
}

pub struct ScopedApprovalStore {
    inner: Mutex<StoreInner>,
    authoritative_now_ms: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

impl std::fmt::Debug for ScopedApprovalStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopedApprovalStore").finish()
    }
}

impl Default for ScopedApprovalStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ScopedApprovalStore {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(StoreInner::default()),
            authoritative_now_ms: None,
        }
    }

    #[must_use]
    pub fn with_authoritative_clock(clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self {
            inner: Mutex::new(StoreInner::default()),
            authoritative_now_ms: Some(clock),
        }
    }

    /// Most recently issued credential for the trusted host's out-of-band channel.
    #[must_use]
    pub fn last_issued_credential(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_issued_credential
            .clone()
    }

    fn store_now_ms(&self, fallback_ms: i64) -> i64 {
        self.authoritative_now_ms
            .as_ref()
            .map_or(fallback_ms, |f| f())
    }

    #[must_use]
    pub fn current_revocation_epoch(&self, revocation_scope: &str) -> u64 {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard.revocation_epochs.get(revocation_scope).unwrap_or(&0)
    }

    pub fn bump_revocation_epoch(&self, revocation_scope: &str) -> Result<u64, ModuleError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        advance_revocation_epoch(&mut guard.revocation_epochs, revocation_scope)
    }

    pub fn create_pending_grant(
        &self,
        binding: Option<ScopedApprovalBinding>,
        attempt_id: impl Into<String>,
        required_audit: bool,
        expires_at_ms: Option<i64>,
        operation_key: Option<&str>,
    ) -> (String, String) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(op) = operation_key {
            if let Some(existing_cred) = guard.by_op_key.get(op).cloned() {
                if let Some(rec) = guard.by_credential.get(&existing_cred) {
                    return (rec.credential.clone(), rec.correlation_id.clone());
                }
            }
        }
        let cred = format!("cred-{}", Uuid::new_v4());
        let corr = format!("corr-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let rec = ScopedGrantRecord {
            credential: cred.clone(),
            correlation_id: corr.clone(),
            attempt_id: attempt_id.into(),
            binding,
            decision: ApprovalDecisionState::Pending,
            audit_gate: if required_audit {
                ApprovalAuditGateState::Pending
            } else {
                ApprovalAuditGateState::NotRequired
            },
            consumption: ApprovalConsumptionState::Unused,
            expires_at_ms,
            confirmed_audit_id: None,
            confirmed_receipt: None,
        };
        guard.by_credential.insert(cred.clone(), rec);
        guard.by_correlation.insert(corr.clone(), cred.clone());
        if let Some(op) = operation_key {
            guard.by_op_key.insert(op.to_string(), cred.clone());
        }
        (cred, corr)
    }

    pub fn record_human_decision(
        &self,
        correlation_id: &str,
        decision: ApprovalDecisionState,
    ) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(cred) = guard.by_correlation.get(correlation_id).cloned() else {
            return false;
        };
        let Some(rec) = guard.by_credential.get_mut(&cred) else {
            return false;
        };
        // Only a pending, unused, unexpired grant may transition. Rejected and
        // expired are terminal states (0.35 Core Contracts §2.5.B).
        if rec.consumption == ApprovalConsumptionState::Consumed
            || rec.decision != ApprovalDecisionState::Pending
        {
            return false;
        }
        if let (Some(now), Some(expires_at)) = (
            self.authoritative_now_ms.as_ref().map(|clock| clock()),
            rec.expires_at_ms,
        ) {
            if now >= expires_at {
                rec.decision = ApprovalDecisionState::Expired;
                return false;
            }
        }
        rec.decision = decision;
        true
    }

    pub fn mark_audit_gate_failed(&self, correlation_id: &str) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cred) = guard.by_correlation.get(correlation_id).cloned() {
            if let Some(rec) = guard.by_credential.get_mut(&cred) {
                if rec.audit_gate == ApprovalAuditGateState::Pending {
                    rec.audit_gate = ApprovalAuditGateState::Failed;
                }
            }
        }
    }

    #[must_use]
    pub fn get_state(
        &self,
        correlation_id: &str,
    ) -> Option<(
        ApprovalDecisionState,
        ApprovalAuditGateState,
        ApprovalConsumptionState,
    )> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cred = guard.by_correlation.get(correlation_id)?;
        let rec = guard.by_credential.get(cred)?;
        Some((rec.decision, rec.audit_gate, rec.consumption))
    }

    fn check_redeemable(
        rec: &ScopedGrantRecord,
        binding: Option<&ScopedApprovalBinding>,
        store_now: i64,
        revocation_epochs: &HashMap<String, u64>,
        revocation_scope: Option<&str>,
    ) -> (bool, &'static str, Option<String>) {
        let (Some(stored), Some(incoming)) = (&rec.binding, binding) else {
            return (
                false,
                "rejected",
                Some("Legacy approval binding without ApprovalScope is rejected".to_string()),
            );
        };
        if !stored.matches(incoming) {
            return (
                false,
                "rejected",
                Some("Approval binding or scope mismatch".to_string()),
            );
        }
        if !epoch_matches(revocation_epochs, Some(&stored.scope))
            || revocation_scope.is_some_and(|key| {
                stored.scope.revocation_epoch != revocation_epochs.get(key).copied().unwrap_or(0)
            })
        {
            return (
                false,
                "rejected",
                Some("Approval grant revoked or epoch unavailable".to_string()),
            );
        }
        if rec.consumption == ApprovalConsumptionState::Consumed {
            return (
                false,
                "consumed",
                Some("Approval grant already consumed".to_string()),
            );
        }
        if let Some(exp) = rec.expires_at_ms {
            if store_now >= exp {
                return (false, "expired", Some("Approval grant expired".to_string()));
            }
        }
        match rec.decision {
            ApprovalDecisionState::Expired => {
                return (false, "expired", Some("Approval grant expired".to_string()))
            }
            ApprovalDecisionState::Rejected => {
                return (
                    false,
                    "rejected",
                    Some("Approval grant rejected".to_string()),
                )
            }
            ApprovalDecisionState::Pending => {
                return (
                    false,
                    "pending",
                    Some("Approval still pending human decision".to_string()),
                )
            }
            ApprovalDecisionState::Approved => {}
        }
        match rec.audit_gate {
            ApprovalAuditGateState::Confirmed | ApprovalAuditGateState::NotRequired => {
                (true, "approved", None)
            }
            other => (
                false,
                "rejected",
                Some(format!("Approval audit_gate is {other:?} (not confirmed)")),
            ),
        }
    }

    // Keep the approval store operation awaitable for callers of this API.
    #[allow(clippy::unused_async, clippy::unused_async_trait_impl)]
    pub async fn verify_scoped(
        &self,
        credential: &str,
        binding: Option<&ScopedApprovalBinding>,
        now_ms: i64,
        revocation_scope: Option<&str>,
    ) -> ApprovalVerification {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let store_now = self.store_now_ms(now_ms);
        let Some(rec) = guard.by_credential.get(credential) else {
            return ApprovalVerification {
                valid: false,
                status: "rejected".to_string(),
                reason: Some("Unknown credential".to_string()),
                approval_correlation_id: None,
            };
        };
        let (ok, status, reason) = Self::check_redeemable(
            rec,
            binding,
            store_now,
            &guard.revocation_epochs,
            revocation_scope,
        );
        ApprovalVerification {
            valid: ok,
            status: status.to_string(),
            reason,
            approval_correlation_id: Some(rec.correlation_id.clone()),
        }
    }

    // Keep the approval store operation awaitable for callers of this API.
    #[allow(clippy::unused_async, clippy::unused_async_trait_impl)]
    pub async fn consume_scoped(
        &self,
        credential: &str,
        binding: Option<&ScopedApprovalBinding>,
        now_ms: i64,
        revocation_scope: Option<&str>,
    ) -> ApprovalConsumeResult {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let store_now = self.store_now_ms(now_ms);
        let StoreInner {
            by_credential,
            revocation_epochs,
            ..
        } = &mut *guard;
        let Some(rec) = by_credential.get_mut(credential) else {
            return ApprovalConsumeResult {
                consumed: false,
                status: "rejected".to_string(),
                reason: Some("Unknown credential".to_string()),
                approval_correlation_id: None,
            };
        };
        let (ok, status, reason) =
            Self::check_redeemable(rec, binding, store_now, revocation_epochs, revocation_scope);
        if !ok {
            let mapped = match status {
                "consumed" => "already_consumed",
                "expired" => "expired",
                _ => "rejected",
            };
            return ApprovalConsumeResult {
                consumed: false,
                status: mapped.to_string(),
                reason,
                approval_correlation_id: Some(rec.correlation_id.clone()),
            };
        }
        rec.consumption = ApprovalConsumptionState::Consumed;
        ApprovalConsumeResult {
            consumed: true,
            status: "consumed".to_string(),
            reason: None,
            approval_correlation_id: Some(rec.correlation_id.clone()),
        }
    }
}

#[async_trait]
impl ApprovalHandler for ScopedApprovalStore {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        let binding = request.binding.as_ref().and_then(|core| {
            core.scope
                .clone()
                .map(|scope| ScopedApprovalBinding::new(core.clone(), scope))
        });
        let (credential, correlation_id) = self.create_pending_grant(
            binding,
            request.attempt_id.as_deref().unwrap_or_default(),
            request.audit_required,
            None,
            None,
        );
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_issued_credential = Some(credential);
        Ok(ApprovalResult {
            status: "pending".to_owned(),
            audit_id: Some(correlation_id),
            ..ApprovalResult::default()
        })
    }

    async fn verify_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        now_ms: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        let scoped = binding
            .scope
            .clone()
            .map(|scope| ScopedApprovalBinding::new(binding.clone(), scope));
        Ok(self
            .verify_scoped(credential, scoped.as_ref(), now_ms, None)
            .await)
    }

    async fn consume_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        now_ms: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        let scoped = binding
            .scope
            .clone()
            .map(|scope| ScopedApprovalBinding::new(binding.clone(), scope));
        Ok(self
            .consume_scoped(credential, scoped.as_ref(), now_ms, None)
            .await)
    }
}

#[async_trait]
impl ApprovalAuditCoordinator for ScopedApprovalStore {
    async fn confirm_approval_audit(
        &self,
        correlation_id: &str,
        attempt_id: &str,
        audit_id: &str,
        receipt: Option<&str>,
    ) -> Result<AuditGateConfirmResult, ModuleError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(cred) = guard.by_correlation.get(correlation_id).cloned() else {
            return Ok(AuditGateConfirmResult {
                confirmed: false,
                gate_state: ApprovalAuditGateState::Failed,
                reason: Some("Unknown approval correlation_id".to_string()),
            });
        };
        let Some(rec) = guard.by_credential.get_mut(&cred) else {
            return Ok(AuditGateConfirmResult {
                confirmed: false,
                gate_state: ApprovalAuditGateState::Failed,
                reason: Some("Unknown approval record".to_string()),
            });
        };
        if attempt_id.is_empty() || rec.attempt_id != attempt_id {
            return Ok(AuditGateConfirmResult {
                confirmed: false,
                gate_state: rec.audit_gate,
                reason: Some("Mismatched attempt_id".to_string()),
            });
        }
        if audit_id.is_empty() {
            return Ok(AuditGateConfirmResult {
                confirmed: false,
                gate_state: rec.audit_gate,
                reason: Some("Missing audit_id".to_string()),
            });
        }
        if matches!(
            rec.decision,
            ApprovalDecisionState::Expired | ApprovalDecisionState::Rejected
        ) || rec.consumption == ApprovalConsumptionState::Consumed
        {
            return Ok(AuditGateConfirmResult {
                confirmed: false,
                gate_state: rec.audit_gate,
                reason: Some("Cannot activate expired, rejected, or consumed grant".to_string()),
            });
        }
        match rec.audit_gate {
            ApprovalAuditGateState::Confirmed => {
                if rec.confirmed_audit_id.as_deref() == Some(audit_id)
                    && rec.confirmed_receipt.as_deref() == receipt
                {
                    Ok(AuditGateConfirmResult {
                        confirmed: true,
                        gate_state: ApprovalAuditGateState::Confirmed,
                        reason: None,
                    })
                } else {
                    Ok(AuditGateConfirmResult {
                        confirmed: false,
                        gate_state: ApprovalAuditGateState::Confirmed,
                        reason: Some("Conflicting audit acknowledgment".to_string()),
                    })
                }
            }
            ApprovalAuditGateState::NotRequired => Ok(AuditGateConfirmResult {
                confirmed: true,
                gate_state: ApprovalAuditGateState::NotRequired,
                reason: None,
            }),
            ApprovalAuditGateState::Failed => Ok(AuditGateConfirmResult {
                confirmed: false,
                gate_state: ApprovalAuditGateState::Failed,
                reason: Some("Audit gate permanently failed".to_string()),
            }),
            ApprovalAuditGateState::Pending => {
                rec.audit_gate = ApprovalAuditGateState::Confirmed;
                rec.confirmed_audit_id = Some(audit_id.to_string());
                rec.confirmed_receipt = receipt.map(ToOwned::to_owned);
                Ok(AuditGateConfirmResult {
                    confirmed: true,
                    gate_state: ApprovalAuditGateState::Confirmed,
                    reason: None,
                })
            }
        }
    }
}
