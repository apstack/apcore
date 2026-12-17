/**
 * APCore 0.35 Pure Contract Surface (`apcore-js/contract`).
 *
 * Intended for capability authors, domain libraries, plugins, and framework adapters.
 * Zero imports from Executor, Registry, or Node-specific modules; 100% browser/Edge safe.
 */

export {
  APPROVAL_BINDING_FORMAT_V2,
  approvalScopesEqual,
  canonicalizeAuthorityScope,
  createApprovalScope,
  createScopedApprovalBinding,
  scopedBindingsEqual,
  type ApprovalAuditCoordinator,
  type ApprovalAuditGateState,
  type ApprovalConsumptionState,
  type ApprovalDecisionState,
  type ApprovalScope,
  type AuditGateConfirmResult,
  type AuthorityScope,
  type ScopedApprovalBinding,
} from './approval-scope.js';
export type {
  ApprovalBinding,
  ApprovalConsumeResult,
  ApprovalHandler,
  ApprovalRequest,
  ApprovalResult,
  ApprovalVerification,
} from './approval.js';
export type {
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
} from './audit.js';
export type {
  AccessDecision as AuthorizationDecision,
  AuthorizationPhase,
  AuthorizationRequest,
  Authorizer,
  DecisionVerdict,
  VisibilityDecision as AuthorizerVisibilityDecision,
  VisibilityHint,
} from './authorizer.js';
export { CallBudget, type CallBudgetSnapshot } from './call-budget.js';
export { CancelToken, ExecutionCancelledError, type CancelReason } from './cancel.js';
export type { Clock } from './clock.js';
export { Context } from './context.js';
export { ErrorCodes, InvalidInputError, ModuleError } from './errors.js';
export { Identity } from './identity.js';
export {
  createAnnotations,
  type Module,
  type ModuleAnnotations,
  type ModuleExample,
  type PreflightCheckResult,
  type PreflightResult,
  type PreviewResult,
} from './module.js';
export {
  RETRYABLE_CANDIDATE_CODES,
  executedFromState,
  type InvocationOutcome,
  type InvocationStatus,
  type OutcomeApproval,
  type OutcomeApprovalStatus,
  type OutcomeError,
  type OutcomeRecovery,
  type RecoveryAction,
} from './outcome.js';
export type { ModuleDescriptor } from './registry/types.js';
export {
  ScopedBorrowGuard,
  ScopedViewClosedError,
  createInjectKey,
  createReadonlyResourceMap,
  type AdmissionGuard,
  type AdmissionPermit,
  type AdmissionView,
  type CloseReason,
  type CommitResult,
  type CommitResultState,
  type InjectKey,
  type Normalizer,
  type OutcomeObserver,
  type PermitOutcomeFacts,
  type ReadonlyResourceMap,
  type ResourceFactory,
  type ResourceLease,
  type ResourceScope,
  type RollbackResult,
  type RollbackResultState,
  type UnitOfWork,
  type UnitOfWorkFactory,
} from './resources.js';

import type { Context } from './context.js';
import type { Module, ModuleAnnotations, ModuleExample } from './module.js';

export interface CapabilityDefinition {
  readonly id: string;
  readonly version: string;
  readonly module: Module;
}

/**
 * Pure capability declaration helper (`defineCapability`).
 * Produces a registration-free definition object with zero global state or I/O.
 */
export function defineCapability(options: {
  id: string;
  description: string;
  inputSchema: Record<string, unknown>;
  outputSchema: Record<string, unknown>;
  version?: string;
  annotations?: ModuleAnnotations;
  tags?: string[];
  examples?: ModuleExample[];
  execute: (
    inputs: Record<string, unknown>,
    context: Context,
  ) => Promise<Record<string, unknown>> | Record<string, unknown>;
}): CapabilityDefinition {
  const version = options.version ?? '1.0.0';
  const mod = {
    inputSchema: options.inputSchema as Module['inputSchema'],
    outputSchema: options.outputSchema as Module['outputSchema'],
    description: options.description,
    version,
    ...(options.tags !== undefined ? { tags: [...options.tags] } : {}),
    ...(options.examples !== undefined ? { examples: [...options.examples] } : {}),
    ...(options.annotations ? { annotations: options.annotations } : {}),
    execute: options.execute,
  } as Module;
  return Object.freeze({
    id: options.id,
    version,
    module: mod,
  });
}
