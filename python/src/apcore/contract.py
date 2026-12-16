"""APCore 0.35 Pure Contract Surface (`apcore.contract`).

Intended for capability authors, domain libraries, plugins, and framework adapters.
Importing `apcore.contract` MUST NOT import `apcore.executor` or `apcore.governed`,
construct a Registry/Executor, read files/environment variables, or perform I/O.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass, replace
from typing import Any

from apcore.approval import (
    ApprovalBinding,
    ApprovalConsumeResult,
    ApprovalHandler,
    ApprovalRequest,
    ApprovalResult,
    ApprovalVerification,
)
from apcore.approval_scope import (
    APPROVAL_BINDING_FORMAT_V2,
    ApprovalAuditCoordinator,
    ApprovalAuditGateState,
    ApprovalConsumptionState,
    ApprovalDecisionState,
    ApprovalScope,
    AuditGateConfirmResult,
    AuthorityScope,
    ScopedApprovalBinding,
    approval_scopes_equal,
    canonicalize_authority_scope,
    scoped_bindings_equal,
)
from apcore.audit import (
    AuditAck,
    AuditApprovalStatus,
    AuditFailurePolicy,
    AuditOutcome,
    AuditPhase,
    AuditRecord,
    AuditRecoveryPayload,
    AuditSink,
    AuditStatus,
    CommitState,
    ExecutionState,
    ModuleOutcome,
)
from apcore.authorizer import (
    AccessDecision as AuthorizationDecision,
    AuthorizationPhase,
    AuthorizationRequest,
    Authorizer,
    DecisionVerdict,
    VisibilityDecision as AuthorizerVisibilityDecision,
    VisibilityHint,
)
from apcore.call_budget import CallBudget, CallBudgetSnapshot
from apcore.cancel import CancelReason, CancelToken, ExecutionCancelledError
from apcore.clock import Clock
from apcore.context import Context, Identity
from apcore.decorator import FunctionModule, _make_auto_id
from apcore.errors import ErrorCodes, InvalidInputError, ModuleError
from apcore.module import (
    Module,
    ModuleAnnotations,
    ModuleExample,
    PreflightCheckResult,
    PreflightResult,
    PreviewResult,
)
from apcore.outcome import (
    RETRYABLE_CANDIDATE_CODES,
    InvocationOutcome,
    InvocationStatus,
    OutcomeApproval,
    OutcomeApprovalStatus,
    OutcomeError,
    OutcomeRecovery,
    executed_from_state,
    RecoveryAction,
)
from apcore.registry.types import DependencyInfo, ModuleDescriptor
from apcore.resources import (
    AdmissionGuard,
    AdmissionPermit,
    AdmissionView,
    CloseReason,
    CommitResult,
    CommitResultState,
    InjectKey,
    Normalizer,
    Observer,
    PermitOutcomeFacts,
    ResourceFactory,
    ResourceLease,
    ResourceScope,
    RollbackResult,
    RollbackResultState,
    ScopedBorrowGuard,
    ScopedViewClosedError,
    UnitOfWork,
    UnitOfWorkFactory,
)

from apcore.resources import Observer as OutcomeObserver

__all__ = [
    "CapabilityDeclaration",
    "capability",
    "Module",
    "ModuleAnnotations",
    "ModuleDescriptor",
    "ModuleExample",
    "DependencyInfo",
    "PreflightCheckResult",
    "PreflightResult",
    "PreviewResult",
    "Context",
    "Identity",
    "CancelReason",
    "CancelToken",
    "ExecutionCancelledError",
    "CallBudget",
    "CallBudgetSnapshot",
    "Clock",
    "ModuleError",
    "ErrorCodes",
    "InvalidInputError",
    "Authorizer",
    "AuthorizationRequest",
    "AuthorizationDecision",
    "AuthorizationPhase",
    "AuthorizerVisibilityDecision",
    "DecisionVerdict",
    "VisibilityHint",
    "ApprovalHandler",
    "ApprovalRequest",
    "ApprovalResult",
    "ApprovalBinding",
    "ApprovalVerification",
    "ApprovalConsumeResult",
    "APPROVAL_BINDING_FORMAT_V2",
    "ApprovalDecisionState",
    "ApprovalAuditGateState",
    "ApprovalConsumptionState",
    "AuthorityScope",
    "ApprovalScope",
    "ScopedApprovalBinding",
    "AuditGateConfirmResult",
    "ApprovalAuditCoordinator",
    "canonicalize_authority_scope",
    "approval_scopes_equal",
    "scoped_bindings_equal",
    "AuditPhase",
    "ExecutionState",
    "CommitState",
    "AuditStatus",
    "ModuleOutcome",
    "AuditOutcome",
    "AuditApprovalStatus",
    "AuditFailurePolicy",
    "AuditAck",
    "AuditRecord",
    "AuditRecoveryPayload",
    "AuditSink",
    "InvocationOutcome",
    "InvocationStatus",
    "RecoveryAction",
    "OutcomeApprovalStatus",
    "OutcomeError",
    "OutcomeApproval",
    "OutcomeRecovery",
    "executed_from_state",
    "RETRYABLE_CANDIDATE_CODES",
    "CloseReason",
    "CommitResultState",
    "RollbackResultState",
    "AdmissionView",
    "PermitOutcomeFacts",
    "AdmissionPermit",
    "AdmissionGuard",
    "Normalizer",
    "OutcomeObserver",
    "Observer",
    "InjectKey",
    "ResourceScope",
    "ResourceLease",
    "ResourceFactory",
    "CommitResult",
    "RollbackResult",
    "UnitOfWork",
    "UnitOfWorkFactory",
    "ScopedBorrowGuard",
    "ScopedViewClosedError",
]


@dataclass(frozen=True)
class CapabilityDeclaration:
    """Pure, registration-free capability declaration produced by `@capability`.

    Importing a module containing `@capability` creates zero registries, executors,
    or global state. Hosts explicitly register declarations on an `APCore` or `App`
    instance via `register(...)`.
    """

    module_id: str
    func: Callable[..., Any]
    module: FunctionModule
    version: str = "1.0.0"

    def __call__(self, *args: Any, **kwargs: Any) -> Any:
        """Direct call invokes the underlying function without SDK governance."""
        return self.func(*args, **kwargs)


def capability(
    *,
    id: str | None = None,  # noqa: A002
    description: str | None = None,
    documentation: str | None = None,
    annotations: ModuleAnnotations | dict[str, Any] | None = None,
    tags: list[str] | None = None,
    version: str = "1.0.0",
    metadata: dict[str, Any] | None = None,
    display: dict[str, Any] | None = None,
    examples: list[ModuleExample] | None = None,
    readonly: bool | None = None,
    destructive: bool | None = None,
    idempotent: bool | None = None,
    requires_approval: bool | None = None,
    open_world: bool | None = None,
) -> Callable[[Callable[..., Any]], CapabilityDeclaration]:
    """Declare a pure capability without touching any global Registry or Executor."""

    def _decorator(func: Callable[..., Any]) -> CapabilityDeclaration:
        mod_id = id or _make_auto_id(func)
        ann: ModuleAnnotations | None
        if isinstance(annotations, dict):
            ann = ModuleAnnotations(**annotations)
        else:
            ann = annotations
        overrides: dict[str, Any] = {}
        if readonly is not None:
            overrides["readonly"] = readonly
        if destructive is not None:
            overrides["destructive"] = destructive
        if idempotent is not None:
            overrides["idempotent"] = idempotent
        if requires_approval is not None:
            overrides["requires_approval"] = requires_approval
        if open_world is not None:
            overrides["open_world"] = open_world
        if overrides:
            ann = replace(ann if ann is not None else ModuleAnnotations(), **overrides)

        fm = FunctionModule(
            func,
            module_id=mod_id,
            description=description,
            documentation=documentation,
            annotations=ann,
            tags=tags,
            version=version,
            metadata=metadata,
            display=display,
            examples=examples,
        )
        decl = CapabilityDeclaration(module_id=mod_id, func=func, module=fm, version=version)
        return decl

    return _decorator
