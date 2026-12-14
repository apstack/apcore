import type { AuditRecoveryPayload, AuditStatus, CommitState, ExecutionState, ModuleOutcome } from './audit.js';

export interface SettledOutcomeFacts {
  readonly attemptId: string;
  readonly auditId: string | null;
  readonly executionState: ExecutionState;
  readonly moduleOutcome: ModuleOutcome;
  readonly commitState: CommitState | null;
  readonly auditStatus: AuditStatus;
  readonly moduleErrorCode: string | null;
  readonly approvalCorrelationId?: string | null;
}

interface Capture {
  claimed: boolean;
  diagnostic: AuditRecoveryPayload | null;
  settledExecutionState: ExecutionState | null;
  settledFacts: SettledOutcomeFacts | null;
}

interface AuditState {
  capture?: Capture;
  intentFailure?: string;
}

const pending = new WeakMap<object, Capture>();
const active = new WeakMap<object, AuditState>();

export function attachAuditCapture(context: object): {
  diagnostic: () => AuditRecoveryPayload | null;
  settledExecutionState: () => ExecutionState | null;
  settledFacts: () => SettledOutcomeFacts | null;
} {
  const capture: Capture = {
    claimed: false,
    diagnostic: null,
    settledExecutionState: null,
    settledFacts: null,
  };
  pending.set(context, capture);
  return {
    diagnostic: () => capture.diagnostic,
    settledExecutionState: () => capture.settledExecutionState,
    settledFacts: () => capture.settledFacts,
  };
}

export function copyAuditState(source: object, target: object): void {
  const capture = pending.get(source);
  if (capture) pending.set(target, capture);
  const state = active.get(source);
  if (state) active.set(target, state);
}

export function claimAuditCapture(parent: object, invocation: object): {
  diagnostic: () => AuditRecoveryPayload | null;
  settledExecutionState: () => ExecutionState | null;
  settledFacts: () => SettledOutcomeFacts | null;
} | null {
  const capture = pending.get(parent);
  if (!capture || capture.claimed) return null;
  capture.claimed = true;
  active.set(invocation, { capture });
  return {
    diagnostic: () => capture.diagnostic,
    settledExecutionState: () => capture.settledExecutionState,
    settledFacts: () => capture.settledFacts,
  };
}

export function ensureClaimAuditCapture(parent: object, invocation: object): {
  diagnostic: () => AuditRecoveryPayload | null;
  settledExecutionState: () => ExecutionState | null;
  settledFacts: () => SettledOutcomeFacts | null;
} {
  const claimed = claimAuditCapture(parent, invocation);
  if (claimed) return claimed;
  const capture: Capture = {
    claimed: true,
    diagnostic: null,
    settledExecutionState: null,
    settledFacts: null,
  };
  active.set(invocation, { capture });
  return {
    diagnostic: () => capture.diagnostic,
    settledExecutionState: () => capture.settledExecutionState,
    settledFacts: () => capture.settledFacts,
  };
}

export function captureAuditDiagnostic(context: object, payload: AuditRecoveryPayload): void {
  const capture = active.get(context)?.capture;
  if (capture) {
    capture.diagnostic = payload;
    capture.settledFacts = {
      attemptId: payload.attemptId,
      auditId: payload.auditId,
      executionState: payload.executionState,
      moduleOutcome: payload.moduleOutcome,
      commitState: payload.commitState ?? null,
      auditStatus: payload.auditStatus,
      moduleErrorCode: payload.moduleErrorCode ?? null,
    };
  }
}

export function captureSettledExecutionState(context: object, state: ExecutionState): void {
  const capture = active.get(context)?.capture;
  if (capture) capture.settledExecutionState = state;
}

export function captureSettledFacts(
  context: object,
  facts: SettledOutcomeFacts,
  onlyIfAbsent = false,
): void {
  const capture = active.get(context)?.capture;
  if (!capture) return;
  if (onlyIfAbsent && capture.settledFacts !== null) return;
  capture.settledFacts = facts;
}

export function markAuditIntentFailure(context: object, auditId: string): void {
  const state = active.get(context) ?? {};
  state.intentFailure = auditId;
  active.set(context, state);
}

export function auditIntentFailure(context: object): string | undefined {
  return active.get(context)?.intentFailure;
}
