/**
 * Two-phase AuditSink / AuditAck contract and pure-memory stubs (0.35 Core Contracts §2.5).
 * Portable across browsers, edge runtimes, and Node.js.
 */

import type { AuthorizationPhase, DecisionVerdict } from './authorizer.js';

export type AuditPhase = 'intent' | 'outcome';
export type AuditOutcome = 'ok' | 'error' | 'denied' | 'cancelled' | 'unknown';
export type ExecutionState = 'not_executed' | 'unknown' | 'executed';
export type CommitState = 'not_applicable' | 'not_started' | 'committed' | 'rolled_back' | 'unknown';
export type AuditStatus =
  | 'disabled'
  | 'recorded'
  | 'reservation_failed'
  | 'pre_dispatch_outcome_failed'
  | 'post_commit_failed'
  | 'dropped_fail_open';
export type ModuleOutcome = 'ok' | 'error' | 'cancelled' | 'unknown';
export type AuditFailurePolicy = 'fail_closed' | 'fail_open';
export type AuditApprovalStatus = 'not_required' | 'approved' | 'rejected' | 'pending' | 'timeout' | 'expired';

export interface AuditRecord {
  readonly auditId: string;
  readonly attemptId: string;
  readonly phase: AuditPhase;
  readonly traceId: string;
  readonly moduleId: string;
  readonly moduleVersion: string | null;
  readonly versionSlot: string | null;
  readonly registrationGeneration: number | null;
  readonly callerId: string | null;
  readonly identity: Record<string, unknown> | null;
  readonly idempotencyKey: string | null;
  readonly canonicalArgsDigest: string | null;
  readonly redactedInputs: Record<string, unknown> | null;
  readonly redactedOutput: Record<string, unknown> | null;
  readonly authVerdict: DecisionVerdict | 'not_evaluated';
  readonly authRuleId: string | null;
  readonly authPhase?: AuthorizationPhase | null;
  readonly approvalStatus: AuditApprovalStatus;
  readonly approvalCorrelationId: string | null;
  readonly executionState: ExecutionState;
  readonly commitState?: CommitState;
  readonly outcome: AuditOutcome;
  readonly errorCode: string | null;
  readonly durationMs: number;
  readonly monotonicMs: number;
  readonly wallUtcMs: number | null;
  readonly prevHash?: string | null;
  readonly signature?: string | null;
}

export interface AuditAck {
  readonly acknowledged: boolean;
  readonly recordId?: string | null;
  readonly error?: string | null;
}

export interface AuditRecoveryPayload {
  readonly auditId: string | null;
  readonly attemptId: string;
  readonly traceId: string;
  readonly idempotencyKey: string | null;
  readonly executionState: ExecutionState;
  readonly executed: boolean | null;
  readonly auditStatus: AuditStatus;
  readonly moduleOutcome: ModuleOutcome;
  readonly commitState?: CommitState;
  readonly moduleErrorCode?: string | null;
  readonly retryable: boolean;
}

export function auditRecoveryToDetails(payload: AuditRecoveryPayload): Record<string, unknown> {
  return {
    audit_id: payload.auditId,
    attempt_id: payload.attemptId,
    trace_id: payload.traceId,
    idempotency_key: payload.idempotencyKey,
    execution_state: payload.executionState,
    executed: payload.executed,
    audit_status: payload.auditStatus,
    module_outcome: payload.moduleOutcome,
    commit_state: payload.commitState ?? 'not_applicable',
    module_error_code: payload.moduleErrorCode ?? null,
    retryable: payload.retryable,
  };
}

export interface AuditSink {
  readonly discardsRecords?: boolean;
  record(entry: AuditRecord): Promise<AuditAck> | AuditAck;
}

export class InMemoryAuditSink implements AuditSink {
  private readonly _records: AuditRecord[] = [];
  private _acknowledge: boolean;
  private readonly _maxEntries: number | null;

  constructor(options: { acknowledge?: boolean; maxEntries?: number | null } = {}) {
    const maxEntries = options.maxEntries ?? null;
    if (
      maxEntries !== null &&
      (typeof maxEntries !== 'number' || !Number.isInteger(maxEntries) || maxEntries <= 0)
    ) {
      throw new RangeError(`InMemoryAuditSink maxEntries must be a positive integer, got ${String(maxEntries)}`);
    }
    this._acknowledge = options.acknowledge ?? true;
    this._maxEntries = maxEntries;
  }

  get records(): readonly AuditRecord[] {
    return [...this._records];
  }

  setAcknowledge(acknowledge: boolean): void {
    this._acknowledge = acknowledge;
  }

  async record(entry: AuditRecord): Promise<AuditAck> {
    if (this._maxEntries !== null) {
      while (this._records.length >= this._maxEntries) {
        this._records.shift();
      }
    }
    this._records.push(entry);
    if (!this._acknowledge) {
      return Object.freeze({
        acknowledged: false,
        recordId: entry.auditId,
        error: 'Simulated audit sink rejection',
      });
    }
    return Object.freeze({ acknowledged: true, recordId: entry.auditId });
  }

  clear(): void {
    this._records.length = 0;
  }
}

export class NoopAuditSink implements AuditSink {
  readonly discardsRecords = true;

  async record(entry: AuditRecord): Promise<AuditAck> {
    return Object.freeze({ acknowledged: true, recordId: entry.auditId });
  }
}

/** @internal Accept only safe static rule identifiers in audit records. */
export function safeAuditRuleId(ruleId: string | null): string | null {
  return typeof ruleId === 'string' && ruleId.length <= 64 &&
    /^[A-Za-z0-9]/.test(ruleId) && !/[^A-Za-z0-9_.:-]/.test(ruleId) ? ruleId : null;
}

export function isDiscardingAuditSink(sink: AuditSink | null | undefined): boolean {
  if (sink == null) return false;
  return sink instanceof NoopAuditSink || sink.discardsRecords === true;
}
