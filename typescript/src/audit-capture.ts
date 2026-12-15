import type { AuditRecoveryPayload, ExecutionState } from './audit.js';

interface Capture {
  claimed: boolean;
  diagnostic: AuditRecoveryPayload | null;
  settledExecutionState: ExecutionState | null;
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
} {
  const capture: Capture = { claimed: false, diagnostic: null, settledExecutionState: null };
  pending.set(context, capture);
  return {
    diagnostic: () => capture.diagnostic,
    settledExecutionState: () => capture.settledExecutionState,
  };
}

export function copyAuditState(source: object, target: object): void {
  const capture = pending.get(source);
  if (capture) pending.set(target, capture);
  const state = active.get(source);
  if (state) active.set(target, state);
}

export function claimAuditCapture(parent: object, invocation: object): void {
  const capture = pending.get(parent);
  if (!capture || capture.claimed) return;
  capture.claimed = true;
  active.set(invocation, { capture });
}

export function captureAuditDiagnostic(context: object, payload: AuditRecoveryPayload): void {
  const capture = active.get(context)?.capture;
  if (capture) capture.diagnostic = payload;
}

export function captureSettledExecutionState(context: object, state: ExecutionState): void {
  const capture = active.get(context)?.capture;
  if (capture) capture.settledExecutionState = state;
}

export function markAuditIntentFailure(context: object, auditId: string): void {
  const state = active.get(context) ?? {};
  state.intentFailure = auditId;
  active.set(context, state);
}

export function auditIntentFailure(context: object): string | undefined {
  return active.get(context)?.intentFailure;
}
