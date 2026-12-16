// APCore 0.35 Pure Contract Surface (`apcore::contract`).
// Intended for capability authors, domain libraries, plugins, and framework adapters.

pub use crate::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
    ApprovalVerification,
};
pub use crate::approval_scope::{
    ApprovalAuditCoordinator, ApprovalAuditGateState, ApprovalConsumptionState,
    ApprovalDecisionState, ApprovalScope, AuditGateConfirmResult, AuthorityScope,
    ScopedApprovalBinding, APPROVAL_BINDING_FORMAT_V2,
};
pub use crate::audit::{
    AuditAck, AuditApprovalStatus, AuditFailurePolicy, AuditOutcome, AuditPhase, AuditRecord,
    AuditRecoveryPayload, AuditSink, AuditStatus, CommitState, ExecutionState, ModuleOutcome,
};
pub use crate::authorizer::AccessDecision;
pub use crate::authorizer::{
    AccessDecision as AuthorizationDecision, AuthorizationPhase, AuthorizationRequest, Authorizer,
    DecisionVerdict, VisibilityDecision as AuthorizerVisibilityDecision, VisibilityHint,
};
pub use crate::call_budget::{CallBudget, CallBudgetSnapshot};
pub use crate::cancel::{CancelReason, CancelToken, ExecutionCancelledError};
pub use crate::clock::Clock;
pub use crate::context::{Context, Identity};
pub use crate::errors::{ErrorCode, ModuleError};
pub use crate::module::{
    Module, ModuleAnnotations, ModuleExample, PreflightCheckResult, PreflightResult, PreviewResult,
};
pub use crate::outcome::{
    executed_from_state, InvocationOutcome, InvocationStatus, OutcomeApproval,
    OutcomeApprovalStatus, OutcomeError, OutcomeRecovery, RecoveryAction,
    RETRYABLE_CANDIDATE_CODES,
};
pub use crate::registry::ModuleDescriptor;
pub use crate::resources::{
    AdmissionGuard, AdmissionPermit, AdmissionView, CloseReason, CommitResult, CommitResultState,
    InjectKey, Normalizer, OutcomeObserver, PermitOutcomeFacts, ReadonlyResourceMap,
    ResourceFactory, ResourceLease, ResourceScope, RollbackResult, RollbackResultState,
    ScopedBorrowGuard, ScopedBorrowToken, ScopedViewClosedError, UnitOfWork, UnitOfWorkFactory,
};
