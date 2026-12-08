/**
 * Approval system: interfaces, data types, built-in handlers.
 *
 * Provides a pluggable gate at Executor Step 4.5, between ACL enforcement
 * and input validation. When a module declares requiresApproval=true and
 * an ApprovalHandler is configured, the handler is invoked before execution.
 */

import type { Context } from './context.js';
import { InvalidInputError } from './errors.js';
import type { ModuleAnnotations } from './module.js';
import type { PipelineContext } from './pipeline.js';

// A pending credential is internal to one pipeline attempt. Step middleware
// can inspect PipelineContext and application inputs, so neither carries it.
const approvalCredentials = new WeakMap<PipelineContext, string | null>();

/** @internal Return application inputs without exposing the approval credential. */
export function stripApprovalToken(inputs: Record<string, unknown>): Record<string, unknown> {
  if (!('_approval_token' in inputs)) return inputs;
  const { _approval_token: _, ...argumentsOnly } = inputs;
  return argumentsOnly;
}

/** @internal Extract the credential before the pipeline visits any steps. */
export function prepareApprovalInputs(ctx: PipelineContext): void {
  let credential: string | null = null;
  if ('_approval_token' in ctx.inputs) {
    const { _approval_token: token, ...argumentsOnly } = ctx.inputs;
    ctx.inputs = argumentsOnly;
    if (typeof token !== 'string') throw new InvalidInputError('_approval_token must be a string');
    credential = token;
  }
  approvalCredentials.set(ctx, credential);
}

/** @internal Consume the credential at the approval gate. */
export function takeApprovalToken(ctx: PipelineContext): string | null {
  // Low-level callers can invoke the built-in step with a raw context.
  if (!approvalCredentials.has(ctx)) prepareApprovalInputs(ctx);
  const credential = approvalCredentials.get(ctx) ?? null;
  approvalCredentials.set(ctx, null);
  return credential;
}

/** @internal Release an unused credential at the end of an invocation. */
export function discardApprovalToken(ctx: PipelineContext): void {
  approvalCredentials.delete(ctx);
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
  /** 9-field canonical binding attached in Governed Assembly Mode. */
  readonly binding?: ApprovalBinding;
}

/**
 * Create a frozen ApprovalRequest.
 *
 * `callerId` defaults to `null` (a top-level call) and `action` to
 * `moduleId` (D-03's populating rule, `action = module_id`) so existing
 * callers that predate both fields keep compiling and get the right value
 * for free. `BuiltinApprovalGate` (`src/builtin-steps.ts`) is the one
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
    ...(options.canonicalArgsDigest !== undefined ? { canonicalArgsDigest: options.canonicalArgsDigest } : {}),
    ...(options.authorityKey !== undefined ? { authorityKey: options.authorityKey } : {}),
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
 * Protocol for pluggable approval handlers.
 *
 * Implementations receive an ApprovalRequest and return an ApprovalResult.
 * Both methods are asynchronous.
 */
export interface ApprovalHandler {
  /** Opt in to issuing and consuming approvals bound to the final invocation. */
  readonly supportsFinalScope?: boolean;
  /** Opt in to issuing and consuming approvals bound to a current authority key. */
  readonly supportsAuthorityScope?: boolean;
  requestApproval(request: ApprovalRequest): Promise<ApprovalResult>;
  checkApproval(approvalId: string): Promise<ApprovalResult>;
  /** Validate the current call's identity, target and arguments, then consume the approval. */
  checkApprovalForCall?(approvalId: string, request: ApprovalRequest): Promise<ApprovalResult>;
}

/**
 * Built-in handler that always rejects. Safe default for enforcement.
 */
export class AlwaysDenyHandler implements ApprovalHandler {
  async requestApproval(_request: ApprovalRequest): Promise<ApprovalResult> {
    return createApprovalResult({ status: 'rejected', reason: 'Always denied' });
  }

  async checkApproval(_approvalId: string): Promise<ApprovalResult> {
    return createApprovalResult({ status: 'rejected', reason: 'Always denied' });
  }
}

/**
 * Built-in handler that always approves. For testing and development.
 */
export class AutoApproveHandler implements ApprovalHandler {
  async requestApproval(_request: ApprovalRequest): Promise<ApprovalResult> {
    return createApprovalResult({ status: 'approved', approvedBy: 'auto' });
  }

  async checkApproval(_approvalId: string): Promise<ApprovalResult> {
    return createApprovalResult({ status: 'approved', approvedBy: 'auto' });
  }
}

/**
 * Built-in handler that delegates to a user-provided async callback.
 */
export class CallbackApprovalHandler implements ApprovalHandler {
  private _callback: (request: ApprovalRequest) => Promise<ApprovalResult>;

  constructor(callback: (request: ApprovalRequest) => Promise<ApprovalResult>) {
    this._callback = callback;
  }

  async requestApproval(request: ApprovalRequest): Promise<ApprovalResult> {
    return this._callback(request);
  }

  async checkApproval(_approvalId: string): Promise<ApprovalResult> {
    return createApprovalResult({
      status: 'rejected',
      reason: 'Phase B not supported by callback handler',
    });
  }
}

/**
 * 9-field canonical approval binding for single-use governed resume (0.35 Core Contracts §2.4).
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
}

export function approvalBindingsEqual(a: ApprovalBinding, b: ApprovalBinding): boolean {
  return (
    a.registryNamespace === b.registryNamespace &&
    a.resolvedModuleId === b.resolvedModuleId &&
    a.moduleVersion === b.moduleVersion &&
    a.versionSlot === b.versionSlot &&
    a.registrationGeneration === b.registrationGeneration &&
    a.callerId === b.callerId &&
    a.identityProjection === b.identityProjection &&
    a.canonicalArgsDigest === b.canonicalArgsDigest &&
    (a.digestEncodingVersion ?? 'apcore-canon-v1') === (b.digestEncodingVersion ?? 'apcore-canon-v1')
  );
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
 * Governed approval handler contract separating read-only Step 7 verify from atomic Step 8 consume.
 */
export interface GovernedApprovalHandler {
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
 * Pure-memory reference implementation of GovernedApprovalHandler with single-use CAS semantics.
 */
export class InMemoryGovernedApprovalHandler implements GovernedApprovalHandler {
  private readonly _defaultDecision: 'approved' | 'rejected' | 'pending' | 'timeout';
  private readonly _grants = new Map<string, StoredGrant>();
  private _seq = 0;
  private _lastIssuedCredential: string | null = null;

  constructor(defaultDecision: 'approved' | 'rejected' | 'pending' | 'timeout' = 'rejected') {
    this._defaultDecision = defaultDecision;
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
      reason: this._defaultDecision === 'approved' ? null : `Default decision: ${this._defaultDecision}`,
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
      return Object.freeze({ valid: false, status: 'rejected' as const, reason: 'Unknown approval credential' });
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
    if (!approvalBindingsEqual(grant.binding, binding)) {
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
      return Object.freeze({ consumed: false, status: 'rejected' as const, reason: 'Unknown approval credential' });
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
    if (grant.status !== 'approved' || !approvalBindingsEqual(grant.binding, binding)) {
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
