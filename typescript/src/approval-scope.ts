/**
 * ApprovalScope (v2 binding) and ApprovalAuditCoordinator (pending audit gate) for APCore 0.35.
 * Recursively copies, canonically sorts sets (preserving delegation chain order),
 * deeply freezes, and compares by value — never reference equality or shallow freeze.
 */

import { uuidV4 as uuidv4 } from './utils/uuid.js';
import {
  approvalBindingsEqual,
  createApprovalResult,
  type ApprovalBinding,
  type ApprovalHandler,
  type ApprovalRequest,
  type ApprovalResult,
  type ApprovalConsumeResult,
  type ApprovalVerification,
} from './approval.js';

export const APPROVAL_BINDING_FORMAT_V2 = 'apcore-approval-v2';

export type ApprovalDecisionState = 'pending' | 'approved' | 'rejected' | 'expired';
export type ApprovalAuditGateState = 'not_required' | 'pending' | 'confirmed' | 'failed';
export type ApprovalConsumptionState = 'unused' | 'consumed';

function deepCopyAndFreeze<T>(value: T): T {
  if (value === null || typeof value !== 'object') {
    return value;
  }
  if (Array.isArray(value)) {
    const copied = value.map((item) => deepCopyAndFreeze(item));
    return Object.freeze(copied) as unknown as T;
  }
  const obj = value as Record<string, unknown>;
  const sortedKeys = Object.keys(obj).sort();
  const out: Record<string, unknown> = {};
  for (const k of sortedKeys) {
    out[k] = deepCopyAndFreeze(obj[k]);
  }
  return Object.freeze(out) as T;
}

function deepValueEqual(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') {
    return false;
  }
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) {
      if (!deepValueEqual(a[i], b[i])) return false;
    }
    return true;
  }
  const objA = a as Record<string, unknown>;
  const objB = b as Record<string, unknown>;
  const keysA = Object.keys(objA);
  const keysB = Object.keys(objB);
  if (keysA.length !== keysB.length) return false;
  for (const k of keysA) {
    if (!Object.prototype.hasOwnProperty.call(objB, k)) return false;
    if (!deepValueEqual(objA[k], objB[k])) return false;
  }
  return true;
}

export interface AuthorityScope {
  readonly permissions: readonly string[];
  readonly roles: readonly string[];
  readonly scopes: readonly string[];
  readonly delegationChain: readonly string[];
  readonly constraints: Readonly<Record<string, unknown>>;
}

export function canonicalizeAuthorityScope(input: {
  permissions?: readonly string[];
  roles?: readonly string[];
  scopes?: readonly string[];
  delegationChain?: readonly string[];
  constraints?: Readonly<Record<string, unknown>>;
}): AuthorityScope {
  const uniqSort = (arr?: readonly string[]): readonly string[] =>
    Object.freeze([...new Set(arr ?? [])].sort());
  return Object.freeze({
    permissions: uniqSort(input.permissions),
    roles: uniqSort(input.roles),
    scopes: uniqSort(input.scopes),
    delegationChain: Object.freeze([...(input.delegationChain ?? [])]),
    constraints: deepCopyAndFreeze({ ...(input.constraints ?? {}) }),
  });
}

export interface ApprovalScope {
  readonly entryId: string;
  readonly partitionId: string;
  readonly authorityScope: AuthorityScope;
  readonly approvalRequirementDigest: string;
  readonly revocationEpoch: number;
}

export function createApprovalScope(input: {
  entryId: string;
  partitionId: string;
  authorityScope: AuthorityScope;
  approvalRequirementDigest: string;
  revocationEpoch?: number;
}): ApprovalScope {
  const epoch = input.revocationEpoch ?? 0;
  if (!input.entryId) throw new Error('ApprovalScope.entryId must be non-empty');
  if (!input.partitionId) throw new Error('ApprovalScope.partitionId must be non-empty');
  if (!input.approvalRequirementDigest) {
    throw new Error('ApprovalScope.approvalRequirementDigest must be non-empty');
  }
  if (!Number.isSafeInteger(epoch) || epoch < 0) {
    throw new Error('ApprovalScope.revocationEpoch must be a non-negative safe integer');
  }
  return Object.freeze({
    entryId: input.entryId,
    partitionId: input.partitionId,
    authorityScope: canonicalizeAuthorityScope(input.authorityScope),
    approvalRequirementDigest: input.approvalRequirementDigest,
    revocationEpoch: epoch,
  });
}

export interface ScopedApprovalBinding {
  readonly core: ApprovalBinding;
  readonly scope: ApprovalScope;
  readonly bindingFormatVersion: string;
}

export function createScopedApprovalBinding(
  core: ApprovalBinding,
  scope: ApprovalScope,
): ScopedApprovalBinding {
  return Object.freeze({
    core: Object.freeze({ ...core }),
    scope: createApprovalScope(scope),
    bindingFormatVersion: APPROVAL_BINDING_FORMAT_V2,
  });
}

export function approvalScopesEqual(a: ApprovalScope, b: ApprovalScope): boolean {
  return (
    a.entryId === b.entryId &&
    a.partitionId === b.partitionId &&
    a.approvalRequirementDigest === b.approvalRequirementDigest &&
    a.revocationEpoch === b.revocationEpoch &&
    deepValueEqual(a.authorityScope, b.authorityScope)
  );
}

export function scopedBindingsEqual(
  a: ScopedApprovalBinding | null | undefined,
  b: ScopedApprovalBinding | null | undefined,
): boolean {
  if (!a || !b) return false;
  if (
    a.bindingFormatVersion !== APPROVAL_BINDING_FORMAT_V2 ||
    b.bindingFormatVersion !== APPROVAL_BINDING_FORMAT_V2
  ) {
    return false;
  }
  return approvalBindingsEqual(a.core, b.core) && approvalScopesEqual(a.scope, b.scope);
}

export interface AuditGateConfirmResult {
  readonly confirmed: boolean;
  readonly gateState: ApprovalAuditGateState;
  readonly reason?: string | null;
}

export interface ApprovalAuditCoordinator {
  confirmApprovalAudit(
    correlationId: string,
    attemptId: string,
    auditId: string,
    receipt: string | null,
  ): Promise<AuditGateConfirmResult>;
}

interface ScopedGrantRecord {
  readonly credential: string;
  readonly correlationId: string;
  readonly attemptId: string;
  readonly operationKey: string | null;
  readonly binding: ScopedApprovalBinding | null;
  decision: ApprovalDecisionState;
  auditGate: ApprovalAuditGateState;
  consumption: ApprovalConsumptionState;
  readonly expiresAtMs: number | null;
  confirmedAuditId: string | null;
  confirmedReceipt: string | null;
}

export class ScopedApprovalStore implements ApprovalAuditCoordinator, ApprovalHandler {
  private readonly _byCredential = new Map<string, ScopedGrantRecord>();
  private readonly _byCorrelation = new Map<string, ScopedGrantRecord>();
  private readonly _byOpKey = new Map<string, ScopedGrantRecord>();
  private readonly _revocationEpochs = new Map<string, number>();
  private readonly _authoritativeNowMs?: () => number;
  private _lastIssuedCredential: string | null = null;

  constructor(options: { authoritativeNowMs?: () => number } = {}) {
    this._authoritativeNowMs = options.authoritativeNowMs;
  }

  /** Most recently issued credential for the trusted host's out-of-band channel. */
  get lastIssuedCredential(): string | null {
    return this._lastIssuedCredential;
  }

  async requestApproval(request: ApprovalRequest): Promise<ApprovalResult> {
    const binding = request.binding;
    const { credential, correlationId } = this.createPendingGrant({
      binding: binding?.scope ? createScopedApprovalBinding(binding, binding.scope) : null,
      attemptId: request.attemptId ?? '',
      requiredAudit: request.auditRequired === true,
    });
    this._lastIssuedCredential = credential;
    return createApprovalResult({ status: 'pending', auditId: correlationId });
  }

  verifyApproval(credential: string, binding: ApprovalBinding, nowMs: number): Promise<ApprovalVerification> {
    return this.verifyScoped(credential, binding.scope ? createScopedApprovalBinding(binding, binding.scope) : null, nowMs);
  }

  consumeApproval(credential: string, binding: ApprovalBinding, nowMs: number): Promise<ApprovalConsumeResult> {
    return this.consumeScoped(credential, binding.scope ? createScopedApprovalBinding(binding, binding.scope) : null, nowMs);
  }

  private _storeNowMs(fallbackMs: number): number {
    return this._authoritativeNowMs ? this._authoritativeNowMs() : fallbackMs;
  }

  currentRevocationEpoch(revocationScope: string): number {
    return this._revocationEpochs.get(revocationScope) ?? 0;
  }

  bumpRevocationEpoch(revocationScope: string): number {
    const next = (this._revocationEpochs.get(revocationScope) ?? 0) + 1;
    if (!Number.isSafeInteger(next)) throw new RangeError('Approval revocation epoch exhausted');
    this._revocationEpochs.set(revocationScope, next);
    return next;
  }

  createPendingGrant(options: {
    binding: ScopedApprovalBinding | null;
    attemptId: string;
    requiredAudit: boolean;
    expiresAtMs?: number | null;
    operationKey?: string | null;
    credential?: string;
    correlationId?: string;
  }): { credential: string; correlationId: string } {
    if (options.operationKey && this._byOpKey.has(options.operationKey)) {
      const existing = this._byOpKey.get(options.operationKey)!;
      return { credential: existing.credential, correlationId: existing.correlationId };
    }
    const credential = options.credential ?? `cred-${uuidv4()}`;
    const correlationId = options.correlationId ?? `corr-${uuidv4().slice(0, 12)}`;
    const frozenBinding = options.binding
      ? createScopedApprovalBinding(options.binding.core, options.binding.scope)
      : null;
    const rec: ScopedGrantRecord = {
      credential,
      correlationId,
      attemptId: options.attemptId,
      operationKey: options.operationKey ?? null,
      binding: frozenBinding,
      decision: 'pending',
      auditGate: options.requiredAudit ? 'pending' : 'not_required',
      consumption: 'unused',
      expiresAtMs: options.expiresAtMs ?? null,
      confirmedAuditId: null,
      confirmedReceipt: null,
    };
    this._byCredential.set(credential, rec);
    this._byCorrelation.set(correlationId, rec);
    if (options.operationKey) this._byOpKey.set(options.operationKey, rec);
    return { credential, correlationId };
  }

  recordHumanDecision(correlationId: string, decision: 'approved' | 'rejected'): boolean {
    const rec = this._byCorrelation.get(correlationId);
    if (!rec || rec.consumption === 'consumed' || rec.decision !== 'pending') return false;
    if (rec.expiresAtMs !== null && this._authoritativeNowMs) {
      if (this._authoritativeNowMs() >= rec.expiresAtMs) {
        rec.decision = 'expired';
        return false;
      }
    }
    rec.decision = decision;
    return true;
  }

  async confirmApprovalAudit(
    correlationId: string,
    attemptId: string,
    auditId: string,
    receipt: string | null,
  ): Promise<AuditGateConfirmResult> {
    const rec = this._byCorrelation.get(correlationId);
    if (!rec) return { confirmed: false, gateState: 'failed', reason: 'Unknown correlationId' };
    if (!attemptId || rec.attemptId !== attemptId) {
      return { confirmed: false, gateState: rec.auditGate, reason: 'Mismatched attemptId' };
    }
    if (!auditId) {
      return { confirmed: false, gateState: rec.auditGate, reason: 'Missing auditId' };
    }
    if (rec.decision === 'expired' || rec.decision === 'rejected' || rec.consumption === 'consumed') {
      return {
        confirmed: false,
        gateState: rec.auditGate,
        reason: 'Cannot activate expired, rejected, or consumed grant',
      };
    }
    if (rec.auditGate === 'confirmed') {
      if (rec.confirmedAuditId === auditId && rec.confirmedReceipt === receipt) {
        return { confirmed: true, gateState: 'confirmed' };
      }
      return { confirmed: false, gateState: 'confirmed', reason: 'Conflicting audit acknowledgment' };
    }
    if (rec.auditGate === 'not_required') return { confirmed: true, gateState: 'not_required' };
    if (rec.auditGate === 'failed') {
      return { confirmed: false, gateState: 'failed', reason: 'Audit gate permanently failed' };
    }
    rec.auditGate = 'confirmed';
    rec.confirmedAuditId = auditId;
    rec.confirmedReceipt = receipt;
    return { confirmed: true, gateState: 'confirmed' };
  }

  markAuditGateFailed(correlationId: string): void {
    const rec = this._byCorrelation.get(correlationId);
    if (rec && rec.auditGate === 'pending') rec.auditGate = 'failed';
  }

  getState(correlationId: string): {
    decision: ApprovalDecisionState;
    auditGate: ApprovalAuditGateState;
    consumption: ApprovalConsumptionState;
  } | null {
    const rec = this._byCorrelation.get(correlationId);
    if (!rec) return null;
    return { decision: rec.decision, auditGate: rec.auditGate, consumption: rec.consumption };
  }

  private _checkRedeemable(
    rec: ScopedGrantRecord,
    binding: ScopedApprovalBinding | null | undefined,
    nowMs: number,
    revocationScope?: string,
  ): {
    ok: boolean;
    status: 'approved' | 'rejected' | 'pending' | 'expired' | 'consumed';
    reason?: string;
  } {
    if (!rec.binding || !binding || !scopedBindingsEqual(rec.binding, binding)) {
      return { ok: false, status: 'rejected', reason: 'Approval binding or scope mismatch' };
    }
    const scope = rec.binding.scope;
    if (scope.revocationEpoch !== this.currentRevocationEpoch(scope.partitionId)
        || (revocationScope !== undefined
            && scope.revocationEpoch !== this.currentRevocationEpoch(revocationScope))) {
      return { ok: false, status: 'rejected', reason: 'Approval grant revoked or epoch unavailable' };
    }
    if (rec.consumption === 'consumed') {
      return { ok: false, status: 'consumed', reason: 'Approval grant already consumed' };
    }
    const storeNow = this._storeNowMs(nowMs);
    if (rec.expiresAtMs !== null && storeNow >= rec.expiresAtMs) {
      return { ok: false, status: 'expired', reason: 'Approval grant expired' };
    }
    if (rec.decision === 'expired') return { ok: false, status: 'expired', reason: 'Expired' };
    if (rec.decision === 'rejected') return { ok: false, status: 'rejected', reason: 'Rejected' };
    if (rec.decision === 'pending') return { ok: false, status: 'pending', reason: 'Pending' };
    if (rec.auditGate !== 'confirmed' && rec.auditGate !== 'not_required') {
      return {
        ok: false,
        status: 'rejected',
        reason: `Approval audit_gate is '${rec.auditGate}' (not confirmed)`,
      };
    }
    return { ok: true, status: 'approved' };
  }

  async verifyScoped(
    credential: string,
    binding: ScopedApprovalBinding | null | undefined,
    nowMs: number,
    options: { revocationScope?: string } = {},
  ): Promise<ApprovalVerification> {
    const rec = this._byCredential.get(credential);
    if (!rec) return { valid: false, status: 'rejected', reason: 'Unknown credential' };
    const check = this._checkRedeemable(rec, binding, nowMs, options.revocationScope);
    return {
      valid: check.ok,
      status: check.status,
      reason: check.reason ?? null,
      approvalCorrelationId: rec.correlationId,
    };
  }

  async consumeScoped(
    credential: string,
    binding: ScopedApprovalBinding | null | undefined,
    nowMs: number,
    options: { revocationScope?: string } = {},
  ): Promise<ApprovalConsumeResult> {
    const rec = this._byCredential.get(credential);
    if (!rec) return { consumed: false, status: 'rejected', reason: 'Unknown credential' };
    const check = this._checkRedeemable(rec, binding, nowMs, options.revocationScope);
    if (!check.ok) {
      return {
        consumed: false,
        status:
          check.status === 'consumed'
            ? 'already_consumed'
            : check.status === 'expired'
              ? 'expired'
              : 'rejected',
        reason: check.reason ?? null,
        approvalCorrelationId: rec.correlationId,
      };
    }
    rec.consumption = 'consumed';
    return {
      consumed: true,
      status: 'consumed',
      approvalCorrelationId: rec.correlationId,
    };
  }
}
