/**
 * Approval system: interfaces, data types, built-in handlers.
 *
 * Step 7 requests or verifies approval against the validated invocation.
 * Step 8 atomically consumes a verified grant before execution.
 */

import type { ApprovalScope } from './approval-scope.js';
import type { Context } from './context.js';
import type { ModuleAnnotations } from './module.js';

/** @internal Return application inputs without exposing the approval credential. */
export function stripApprovalToken(inputs: Record<string, unknown>): Record<string, unknown> {
  if (!('_approval_token' in inputs)) return inputs;
  const { _approval_token: _, ...argumentsOnly } = inputs;
  return argumentsOnly;
}

/**
 * Carries invocation context to the approval handler.
 *
 * `callerId` and `action` (spec v2026-05 D-03) let a handler — a Slack
 * approver, an audit log — read who is calling and what is being invoked off
 * this one flat record, without traversing `context` or treating `moduleId`
 * as double duty for "the thing being approved". `callerId` is read straight
 * off `Context.callerId` with no substitution: it is `null` for a top-level
 * call, exactly as `Context.callerId` is, never the `"@external"` sentinel
 * ACL evaluation substitutes internally. `action` always equals the invoked
 * module's ID.
 */
export interface ApprovalRequest {
  readonly moduleId: string;
  readonly callerId: string | null;
  readonly action: string;
  readonly arguments: Record<string, unknown>;
  readonly context: Context;
  readonly annotations: ModuleAnnotations;
  readonly description: string | null;
  readonly tags: readonly string[];
  /** The resolved registration version of a final-scope request. */
  readonly moduleVersion?: string | null;
  /** Present on approvals bound to the final validated invocation. */
  readonly canonicalArgsDigest?: string;
  /** Present when approval is bound to scoped or issuer-qualified authority. */
  readonly authorityKey?: string;
  /** The governed attempt ID this approval belongs to. */
  readonly attemptId?: string;
  readonly auditRequired?: boolean;
  /** 9-field canonical binding attached in Governed Assembly Mode. */
  readonly binding?: ApprovalBinding;
}

/**
 * Create a frozen ApprovalRequest.
 *
 * `callerId` defaults to `null` (a top-level call) and `action` to
 * `moduleId` (D-03's populating rule, `action = module_id`) so existing
 * callers that predate both fields keep compiling and get the right value
 * for free. The governed approval gate (`src/governed.ts`) is the one
 * production call site and passes both explicitly from the call's own
 * `Context` and module ID rather than relying on the default.
 */
export function createApprovalRequest(options: {
  moduleId: string;
  arguments: Record<string, unknown>;
  context: Context;
  annotations: ModuleAnnotations;
  description?: string | null;
  tags?: string[];
  callerId?: string | null;
  action?: string;
  moduleVersion?: string | null;
  canonicalArgsDigest?: string;
  authorityKey?: string;
  attemptId?: string;
  auditRequired?: boolean;
  binding?: ApprovalBinding;
}): ApprovalRequest {
  return Object.freeze({
    moduleId: options.moduleId,
    callerId: options.callerId ?? null,
    action: options.action ?? options.moduleId,
    arguments: options.arguments,
    context: options.context,
    annotations: options.annotations,
    description: options.description ?? null,
    tags: Object.freeze([...(options.tags ?? [])]),
    ...(options.moduleVersion !== undefined ? { moduleVersion: options.moduleVersion } : {}),
    ...(options.canonicalArgsDigest !== undefined
      ? { canonicalArgsDigest: options.canonicalArgsDigest }
      : {}),
    ...(options.authorityKey !== undefined ? { authorityKey: options.authorityKey } : {}),
    ...(options.attemptId !== undefined ? { attemptId: options.attemptId } : {}),
    ...(options.auditRequired !== undefined ? { auditRequired: options.auditRequired } : {}),
    ...(options.binding !== undefined ? { binding: options.binding } : {}),
  });
}

/**
 * Carries the approval handler's decision.
 */
export interface ApprovalResult {
  readonly status: 'approved' | 'rejected' | 'timeout' | 'pending';
  readonly approvedBy: string | null;
  readonly reason: string | null;
  readonly approvalId: string | null;
  /** An optional, non-secret identifier for approval telemetry. */
  readonly auditId?: string | null;
  readonly metadata: Record<string, unknown> | null;
}

/**
 * Create a frozen ApprovalResult.
 */
export function createApprovalResult(options: {
  status: 'approved' | 'rejected' | 'timeout' | 'pending';
  approvedBy?: string | null;
  reason?: string | null;
  approvalId?: string | null;
  auditId?: string | null;
  metadata?: Record<string, unknown> | null;
}): ApprovalResult {
  return Object.freeze({
    status: options.status,
    approvedBy: options.approvedBy ?? null,
    reason: options.reason ?? null,
    approvalId: options.approvalId ?? null,
    ...(options.auditId !== undefined ? { auditId: options.auditId } : {}),
    metadata: options.metadata ?? null,
  });
}

/**
 * 0.35 v2 canonical approval binding: 9 core fields + ApprovalScope.
 */
export interface ApprovalBinding {
  readonly registryNamespace: string;
  readonly resolvedModuleId: string;
  readonly moduleVersion: string;
  readonly versionSlot: string;
  readonly registrationGeneration: number;
  readonly callerId: string | null;
  readonly identityProjection: string | null;
  readonly canonicalArgsDigest: string;
  readonly digestEncodingVersion?: string;
  readonly scope?: ApprovalScope | null;
  readonly bindingFormatVersion?: string;
}

function deepValueEqual(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') return false;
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

function deepFreezeCopy<T>(value: T): T {
  if (value === null || typeof value !== 'object') return value;
  if (Array.isArray(value))
    return Object.freeze(value.map((x) => deepFreezeCopy(x))) as unknown as T;
  const obj = value as Record<string, unknown>;
  const out: Record<string, unknown> = {};
  for (const k of Object.keys(obj).sort()) {
    out[k] = deepFreezeCopy(obj[k]);
  }
  return Object.freeze(out) as T;
}

export function approvalBindingsEqual(a: ApprovalBinding, b: ApprovalBinding): boolean {
  const coreMatch =
    a.registryNamespace === b.registryNamespace &&
    a.resolvedModuleId === b.resolvedModuleId &&
    a.moduleVersion === b.moduleVersion &&
    a.versionSlot === b.versionSlot &&
    a.registrationGeneration === b.registrationGeneration &&
    a.callerId === b.callerId &&
    a.identityProjection === b.identityProjection &&
    a.canonicalArgsDigest === b.canonicalArgsDigest &&
    (a.digestEncodingVersion ?? 'apcore-canon-v1') ===
      (b.digestEncodingVersion ?? 'apcore-canon-v1');
  if (!coreMatch) return false;
  const scopeA = a.scope ?? null;
  const scopeB = b.scope ?? null;
  if (scopeA === null && scopeB === null) return true;
  if (scopeA === null || scopeB === null) return false;
  return deepValueEqual(scopeA, scopeB);
}

export interface ApprovalVerification {
  readonly valid: boolean;
  readonly status: 'approved' | 'rejected' | 'pending' | 'expired' | 'consumed';
  readonly reason?: string | null;
  readonly approvalCorrelationId?: string | null;
}

export interface ApprovalConsumeResult {
  readonly consumed: boolean;
  readonly status: 'consumed' | 'rejected' | 'expired' | 'already_consumed';
  readonly reason?: string | null;
  readonly approvalCorrelationId?: string | null;
}

/**
 * Unified three-method approval handler separating read-only Step 7 verify from atomic Step 8 consume.
 */
export interface ApprovalHandler {
  requestApproval(request: ApprovalRequest): Promise<ApprovalResult>;
  verifyApproval(
    credential: string,
    binding: ApprovalBinding,
    nowMs: number,
  ): Promise<ApprovalVerification>;
  consumeApproval(
    credential: string,
    binding: ApprovalBinding,
    nowMs: number,
  ): Promise<ApprovalConsumeResult>;
}

interface StoredGrant {
  readonly binding: ApprovalBinding;
  readonly status: 'approved' | 'rejected' | 'pending';
  readonly expiresAtMs: number | null;
  readonly correlationId: string;
  consumed: boolean;
}

/**
 * Pure-memory reference implementation of ApprovalHandler with single-use CAS semantics.
 */
export class InMemoryApprovalHandler implements ApprovalHandler {
  private readonly _defaultDecision: 'approved' | 'rejected' | 'pending' | 'timeout';
  private readonly _grants = new Map<string, StoredGrant>();
  private readonly _revocationEpochs = new Map<string, number>();
  private _seq = 0;
  private _lastIssuedCredential: string | null = null;

  constructor(defaultDecision: 'approved' | 'rejected' | 'pending' | 'timeout' = 'rejected') {
    this._defaultDecision = defaultDecision;
  }

  /** Advance the authoritative epoch for a trusted partition in this store. */
  bumpRevocationEpoch(partitionId: string): number {
    const epoch = (this._revocationEpochs.get(partitionId) ?? 0) + 1;
    if (!Number.isSafeInteger(epoch)) throw new RangeError('Approval revocation epoch exhausted');
    this._revocationEpochs.set(partitionId, epoch);
    return epoch;
  }

  private _epochMatches(binding: ApprovalBinding): boolean {
    const scope = binding.scope;
    return scope != null && scope.revocationEpoch === (this._revocationEpochs.get(scope.partitionId) ?? 0);
  }

  /** Out-of-band accessor for the most recently issued pending resume credential. */
  get lastIssuedCredential(): string | null {
    return this._lastIssuedCredential;
  }

  issueGrant(
    credential: string,
    binding: ApprovalBinding,
    options: {
      status?: 'approved' | 'rejected' | 'pending';
      expiresAtMs?: number | null;
      correlationId?: string | null;
    } = {},
  ): string {
    const corr = options.correlationId ?? `corr-${++this._seq}`;
    this._grants.set(credential, {
      binding: Object.freeze({
        ...binding,
        digestEncodingVersion: binding.digestEncodingVersion ?? 'apcore-canon-v1',
        ...(binding.scope != null ? { scope: deepFreezeCopy(binding.scope) } : {}),
      }),
      status: options.status ?? 'approved',
      expiresAtMs: options.expiresAtMs ?? null,
      correlationId: corr,
      consumed: false,
    });
    this._lastIssuedCredential = credential;
    return corr;
  }

  async requestApproval(request: ApprovalRequest): Promise<ApprovalResult> {
    const corr = `corr-${++this._seq}`;
    if (this._defaultDecision === 'pending') {
      const cred = `cred-${this._seq}-${Math.random().toString(36).slice(2, 10)}`;
      if (request.binding) {
        this.issueGrant(cred, request.binding, { status: 'pending', correlationId: corr });
      } else {
        this._lastIssuedCredential = cred;
      }
      // Never place a redeemable bearer credential in public approvalId or auditId.
      return createApprovalResult({
        status: 'pending',
        approvedBy: null,
        reason: 'Approval pending',
        approvalId: null,
        auditId: corr,
      });
    }
    return createApprovalResult({
      status: this._defaultDecision,
      approvedBy: this._defaultDecision === 'approved' ? 'in-memory' : null,
      reason:
        this._defaultDecision === 'approved' ? null : `Default decision: ${this._defaultDecision}`,
      approvalId: null,
      auditId: corr,
    });
  }

  async verifyApproval(
    credential: string,
    binding: ApprovalBinding,
    nowMs: number,
  ): Promise<ApprovalVerification> {
    const grant = this._grants.get(credential);
    if (!grant) {
      return Object.freeze({
        valid: false,
        status: 'rejected' as const,
        reason: 'Unknown approval credential',
      });
    }
    if (grant.consumed) {
      return Object.freeze({
        valid: false,
        status: 'consumed' as const,
        reason: 'Approval credential already consumed',
        approvalCorrelationId: grant.correlationId,
      });
    }
    if (grant.expiresAtMs !== null && nowMs >= grant.expiresAtMs) {
      return Object.freeze({
        valid: false,
        status: 'expired' as const,
        reason: 'Approval credential expired',
        approvalCorrelationId: grant.correlationId,
      });
    }
    if (grant.status !== 'approved') {
      return Object.freeze({
        valid: false,
        status: grant.status,
        reason: `Approval status is ${grant.status}`,
        approvalCorrelationId: grant.correlationId,
      });
    }
    if (!approvalBindingsEqual(grant.binding, binding) || !this._epochMatches(binding)) {
      return Object.freeze({
        valid: false,
        status: 'rejected' as const,
        reason: 'Approval binding mismatch',
        approvalCorrelationId: grant.correlationId,
      });
    }
    return Object.freeze({
      valid: true,
      status: 'approved' as const,
      approvalCorrelationId: grant.correlationId,
    });
  }

  async consumeApproval(
    credential: string,
    binding: ApprovalBinding,
    nowMs: number,
  ): Promise<ApprovalConsumeResult> {
    const grant = this._grants.get(credential);
    if (!grant) {
      return Object.freeze({
        consumed: false,
        status: 'rejected' as const,
        reason: 'Unknown approval credential',
      });
    }
    if (grant.consumed) {
      return Object.freeze({
        consumed: false,
        status: 'already_consumed' as const,
        reason: 'Approval credential already consumed',
        approvalCorrelationId: grant.correlationId,
      });
    }
    if (grant.expiresAtMs !== null && nowMs >= grant.expiresAtMs) {
      return Object.freeze({
        consumed: false,
        status: 'expired' as const,
        reason: 'Approval credential expired',
        approvalCorrelationId: grant.correlationId,
      });
    }
    if (grant.status !== 'approved' || !approvalBindingsEqual(grant.binding, binding) || !this._epochMatches(binding)) {
      return Object.freeze({
        consumed: false,
        status: 'rejected' as const,
        reason: 'Approval binding mismatch or unapproved',
        approvalCorrelationId: grant.correlationId,
      });
    }
    grant.consumed = true;
    return Object.freeze({
      consumed: true,
      status: 'consumed' as const,
      approvalCorrelationId: grant.correlationId,
    });
  }
}
