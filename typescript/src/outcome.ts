/**
 * Five-dimension InvocationOutcome model and resolution rules (APCore 0.35).
 * Portable across browsers, edge runtimes, and Node.js.
 */

import type { AuditStatus, CommitState, ExecutionState, ModuleOutcome } from './audit.js';

export type InvocationStatus =
  | 'succeeded'
  | 'failed'
  | 'denied'
  | 'pending_approval'
  | 'cancelled'
  | 'timed_out';

export type RecoveryAction =
  | 'fix_input'
  | 'request_access'
  | 'await_approval'
  | 'discover_alternative'
  | 'retry'
  | 'reconcile'
  | 'stop';

export type OutcomeApprovalStatus =
  | 'not_required'
  | 'pending'
  | 'approved'
  | 'rejected'
  | 'timeout'
  | 'expired';

export const RETRYABLE_CANDIDATE_CODES: readonly string[] = Object.freeze([
  'CIRCUIT_BREAKER_OPEN',
  'POLICY_EVALUATION_ERROR',
  'GENERAL_INTERNAL_ERROR',
  'APPROVAL_TIMEOUT',
  'MODULE_TIMEOUT',
]);

export interface OutcomeError {
  readonly code: string;
  readonly message: string;
}

export interface OutcomeApproval {
  readonly status: OutcomeApprovalStatus;
  readonly approvalCorrelationId: string | null;
}

export interface OutcomeRecovery {
  readonly action: RecoveryAction;
}

export interface InvocationOutcome<T = Record<string, unknown>> {
  readonly invocationId: string;
  readonly attemptId: string;
  readonly traceId: string;
  readonly idempotencyKey: string | null;
  readonly auditId: string | null;
  readonly status: InvocationStatus;
  readonly executionState: ExecutionState;
  readonly executed: boolean | null;
  readonly moduleOutcome: ModuleOutcome;
  readonly commitState: CommitState;
  readonly moduleErrorCode: string | null;
  readonly auditStatus: AuditStatus;
  readonly retryable: boolean;
  readonly output?: T;
  readonly error?: OutcomeError;
  readonly approval?: OutcomeApproval;
  readonly recovery?: OutcomeRecovery;
  readonly diagnostics: readonly Readonly<Record<string, unknown>>[];
}

export function executedFromState(executionState: ExecutionState): boolean | null {
  if (executionState === 'not_executed') return false;
  if (executionState === 'executed') return true;
  return null;
}

export function toConformanceProjection<T>(outcome: InvocationOutcome<T>): Record<string, unknown> {
  const proj: Record<string, unknown> = {
    invocation_id: outcome.invocationId,
    attempt_id: outcome.attemptId,
    trace_id: outcome.traceId,
    idempotency_key: outcome.idempotencyKey,
    audit_id: outcome.auditId,
    status: outcome.status,
    execution_state: outcome.executionState,
    executed: outcome.executed,
    module_outcome: outcome.moduleOutcome,
    commit_state: outcome.commitState,
    module_error_code: outcome.moduleErrorCode,
    audit_status: outcome.auditStatus,
    retryable: outcome.retryable,
  };
  if (outcome.status === 'succeeded') {
    const out = outcome.output;
    proj.output = out && typeof out === 'object' && !Array.isArray(out) ? out : {};
  } else if (outcome.error !== undefined) {
    proj.error = { code: outcome.error.code, message: outcome.error.message };
  }
  if (outcome.approval !== undefined) {
    proj.approval = {
      status: outcome.approval.status,
      approval_correlation_id: outcome.approval.approvalCorrelationId,
    };
  }
  if (outcome.recovery !== undefined && outcome.status !== 'succeeded') {
    proj.recovery = { action: outcome.recovery.action };
  }
  return proj;
}

function defaultRecoveryAction(params: {
  errorCode: string;
  executionState: ExecutionState;
  commitState: CommitState;
  auditStatus: AuditStatus;
  retryable: boolean;
}): RecoveryAction {
  const { errorCode, executionState, commitState, auditStatus, retryable } = params;
  if (
    executionState === 'unknown' ||
    commitState === 'unknown' ||
    auditStatus === 'post_commit_failed' ||
    errorCode === 'AUDIT_POST_COMMIT_FAILED' ||
    errorCode === 'AUDIT_PRE_DISPATCH_FAILED' ||
    errorCode === 'TRANSACTION_COMMIT_UNKNOWN' ||
    errorCode === 'TRANSACTION_ROLLBACK_FAILED'
  ) {
    return 'reconcile';
  }
  if (errorCode === 'APPROVAL_PENDING') return 'await_approval';
  if (
    errorCode === 'SCHEMA_VALIDATION_ERROR' ||
    errorCode === 'GENERAL_INVALID_INPUT' ||
    errorCode === 'INVALID_MODULE_ID'
  ) {
    return 'fix_input';
  }
  if (
    errorCode === 'ACL_DENIED' ||
    errorCode === 'POLICY_DENIED' ||
    errorCode === 'APPROVAL_DENIED'
  ) {
    return 'request_access';
  }
  if (errorCode === 'MODULE_NOT_FOUND' || errorCode === 'MODULE_DISABLED') {
    return 'discover_alternative';
  }
  if (retryable) return 'retry';
  return 'stop';
}

function statusForError(errorCode: string): InvocationStatus {
  if (errorCode === 'APPROVAL_PENDING') return 'pending_approval';
  if (errorCode === 'EXECUTION_CANCELLED') return 'cancelled';
  if (errorCode === 'MODULE_TIMEOUT' || errorCode === 'APPROVAL_TIMEOUT') return 'timed_out';
  if (
    errorCode === 'ACL_DENIED' ||
    errorCode === 'POLICY_DENIED' ||
    errorCode === 'APPROVAL_DENIED'
  ) {
    return 'denied';
  }
  return 'failed';
}

export interface ResolveOutcomeInput<T = Record<string, unknown>> {
  readonly invocationId: string;
  readonly attemptId: string;
  readonly traceId: string;
  readonly idempotencyKey?: string | null;
  readonly auditId?: string | null;
  readonly executionState: ExecutionState;
  readonly moduleOutcome: ModuleOutcome;
  readonly commitState: CommitState;
  readonly auditStatus: AuditStatus;
  readonly output?: T;
  readonly moduleErrorCode?: string | null;
  readonly errorCode?: string | null;
  readonly errorMessage?: string | null;
  readonly approval?: OutcomeApproval;
  readonly transientRetryable?: boolean;
  readonly pendingAuditActivationFailed?: boolean;
  readonly diagnostics?: readonly Readonly<Record<string, unknown>>[];
}

export function resolveInvocationOutcome<T = Record<string, unknown>>(
  input: ResolveOutcomeInput<T>,
): InvocationOutcome<T> {
  let effExec: ExecutionState = input.executionState;
  const effCommit: CommitState = input.commitState;
  let effModOutcome: ModuleOutcome = input.moduleOutcome;
  let effModErr: string | null =
    effModOutcome === 'error' ? (input.moduleErrorCode ?? null) : null;
  const effAuditId: string | null =
    input.auditStatus === 'disabled' ? null : (input.auditId ?? null);

  if (effCommit === 'unknown') {
    effExec = 'unknown';
  }
  if (effExec === 'not_executed') {
    effModOutcome = 'unknown';
    effModErr = null;
  }

  let effErrorCode = input.errorCode ?? null;
  let effErrorMsg = input.errorMessage ?? null;
  let effApproval = input.approval;
  const extraDiag: Readonly<Record<string, unknown>>[] = [...(input.diagnostics ?? [])];

  if (input.auditStatus === 'post_commit_failed') {
    if (effErrorCode && effErrorCode !== 'AUDIT_POST_COMMIT_FAILED') {
      extraDiag.push(
        Object.freeze({
          underlying_error_code: effErrorCode,
          underlying_message: effErrorMsg,
        }),
      );
    }
    effErrorCode = 'AUDIT_POST_COMMIT_FAILED';
    effErrorMsg =
      effErrorMsg ?? 'Post-dispatch required audit write failed; reconcile before retrying.';
    if (effApproval?.status === 'pending') {
      effApproval = undefined;
    }
  } else if (input.auditStatus === 'reservation_failed') {
    effExec = 'not_executed';
    effModOutcome = 'unknown';
    effModErr = null;
    effErrorCode = 'AUDIT_RESERVATION_FAILED';
    effErrorMsg = effErrorMsg ?? 'Required pre-dispatch audit intent reservation failed.';
    if (effApproval?.status === 'pending') {
      effApproval = undefined;
    }
  } else if (
    input.pendingAuditActivationFailed ||
    (effErrorCode === 'APPROVAL_PENDING' && input.auditStatus === 'pre_dispatch_outcome_failed')
  ) {
    effExec = 'not_executed';
    effModOutcome = 'unknown';
    effModErr = null;
    effErrorCode = 'AUDIT_PRE_DISPATCH_FAILED';
    effErrorMsg =
      effErrorMsg ??
      'Required pending approval audit confirmation failed; reconcile approval store.';
    effApproval = undefined;
  }

  if (
    effErrorCode === null &&
    effExec === 'executed' &&
    effModOutcome === 'ok' &&
    (effCommit === 'committed' || effCommit === 'not_applicable')
  ) {
    const safeApproval =
      effApproval !== undefined && effApproval.status !== 'pending' ? effApproval : undefined;
    return Object.freeze({
      invocationId: input.invocationId,
      attemptId: input.attemptId,
      traceId: input.traceId,
      idempotencyKey: input.idempotencyKey ?? null,
      auditId: effAuditId,
      status: 'succeeded',
      executionState: 'executed',
      executed: true,
      moduleOutcome: 'ok',
      commitState: effCommit,
      moduleErrorCode: null,
      auditStatus: input.auditStatus,
      retryable: false,
      output: (input.output ?? ({} as T)),
      ...(safeApproval !== undefined ? { approval: safeApproval } : {}),
      diagnostics: Object.freeze(extraDiag),
    });
  }

  const finalCode = effErrorCode ?? 'GENERAL_INTERNAL_ERROR';
  const finalMsg = effErrorMsg ?? finalCode;
  const status = statusForError(finalCode);

  const retryable = Boolean(
    input.transientRetryable &&
      effExec === 'not_executed' &&
      (effCommit === 'not_applicable' || effCommit === 'not_started') &&
      (status === 'failed' || status === 'timed_out') &&
      (input.auditStatus === 'recorded' || input.auditStatus === 'disabled') &&
      RETRYABLE_CANDIDATE_CODES.includes(finalCode),
  );

  const action = defaultRecoveryAction({
    errorCode: finalCode,
    executionState: effExec,
    commitState: effCommit,
    auditStatus: input.auditStatus,
    retryable,
  });

  return Object.freeze({
    invocationId: input.invocationId,
    attemptId: input.attemptId,
    traceId: input.traceId,
    idempotencyKey: input.idempotencyKey ?? null,
    auditId: effAuditId,
    status,
    executionState: effExec,
    executed: executedFromState(effExec),
    moduleOutcome: effModOutcome,
    commitState: effCommit,
    moduleErrorCode: effModErr,
    auditStatus: input.auditStatus,
    retryable,
    error: Object.freeze({ code: finalCode, message: finalMsg }),
    ...(effApproval !== undefined ? { approval: effApproval } : {}),
    recovery: Object.freeze({ action }),
    diagnostics: Object.freeze(extraDiag),
  });
}
