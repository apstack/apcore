/**
 * Unified two-phase PEP/PDP authorization contract and pure-memory stubs (0.35 Core Contracts §2.2).
 * Portable across browsers, edge runtimes, and Node.js.
 */

import type { Context } from './context.js';
import type { ModuleAnnotations } from './module.js';
import type { ModuleDescriptor } from './registry/types.js';

export type AuthorizationPhase = 'visibility' | 'pre_execute' | 'post_validation';
export type DecisionVerdict = 'allow' | 'allow_conditional' | 'deny' | 'require_approval';
export type VisibilityHint = 'allowed' | 'requires_approval' | 'conditional' | 'denied' | 'unknown';

const VALID_HINTS: ReadonlySet<string> = new Set([
  'allowed',
  'requires_approval',
  'conditional',
  'denied',
  'unknown',
]);

export interface AuthorizationRequest {
  readonly moduleId: string;
  readonly moduleVersion: string;
  readonly annotations: ModuleAnnotations;
  readonly context: Context;
  readonly phase: AuthorizationPhase;
  readonly inputs: Record<string, unknown> | null;
  readonly canonicalArgsDigest: string | null;
  readonly callerId: string | null;
}

export interface AccessDecision {
  readonly verdict: DecisionVerdict;
  readonly reason?: string | null;
  readonly ruleId?: string | null;
  readonly approvalMetadata?: Record<string, unknown> | null;
  readonly approvalRequired?: boolean;
}

export interface VisibilityDecision {
  readonly visible: boolean;
  readonly accessHint: VisibilityHint;
  readonly reason?: string | null;
}

export interface Authorizer {
  authorize(request: AuthorizationRequest): Promise<AccessDecision> | AccessDecision;
  checkVisibility(
    moduleId: string,
    descriptor: ModuleDescriptor,
    context: Context,
  ): VisibilityDecision;
}

export class AllowAllAuthorizer implements Authorizer {
  async authorize(_request: AuthorizationRequest): Promise<AccessDecision> {
    return Object.freeze({ verdict: 'allow' as const });
  }

  checkVisibility(
    _moduleId: string,
    _descriptor: ModuleDescriptor,
    _context: Context,
  ): VisibilityDecision {
    return Object.freeze({ visible: true, accessHint: 'allowed' as const });
  }
}

export class DenyAllAuthorizer implements Authorizer {
  private readonly _reason: string;

  constructor(reason = 'Access denied by DenyAllAuthorizer') {
    this._reason = reason;
  }

  async authorize(_request: AuthorizationRequest): Promise<AccessDecision> {
    return Object.freeze({
      verdict: 'deny' as const,
      reason: this._reason,
      ruleId: 'deny_all',
    });
  }

  checkVisibility(
    _moduleId: string,
    _descriptor: ModuleDescriptor,
    _context: Context,
  ): VisibilityDecision {
    return Object.freeze({
      visible: false,
      accessHint: 'denied' as const,
      reason: this._reason,
    });
  }
}

export class CallbackAuthorizer implements Authorizer {
  private readonly _authorizeFn: (
    request: AuthorizationRequest,
  ) => AccessDecision | Promise<AccessDecision>;
  private readonly _visibilityFn:
    | ((moduleId: string, descriptor: ModuleDescriptor, context: Context) => VisibilityDecision)
    | undefined;

  constructor(
    authorizeFn: (request: AuthorizationRequest) => AccessDecision | Promise<AccessDecision>,
    visibilityFn?: (
      moduleId: string,
      descriptor: ModuleDescriptor,
      context: Context,
    ) => VisibilityDecision,
  ) {
    this._authorizeFn = authorizeFn;
    this._visibilityFn = visibilityFn;
  }

  async authorize(request: AuthorizationRequest): Promise<AccessDecision> {
    return await this._authorizeFn(request);
  }

  checkVisibility(
    moduleId: string,
    descriptor: ModuleDescriptor,
    context: Context,
  ): VisibilityDecision {
    if (!this._visibilityFn) {
      return Object.freeze({ visible: true, accessHint: 'unknown' as const });
    }
    return this._visibilityFn(moduleId, descriptor, context);
  }
}

export class StaticAllowlistAuthorizer implements Authorizer {
  private readonly _allowed: ReadonlyMap<string | null, ReadonlySet<string>>;

  constructor(allowedPairs: Iterable<readonly [string | null, string]>) {
    const allowed = new Map<string | null, Set<string>>();
    for (const [callerId, moduleId] of allowedPairs) {
      let modules = allowed.get(callerId);
      if (modules === undefined) {
        modules = new Set();
        allowed.set(callerId, modules);
      }
      modules.add(moduleId);
    }
    this._allowed = allowed;
  }

  private _matches(callerId: string | null, moduleId: string): boolean {
    return this._allowed.get(callerId)?.has(moduleId) ?? false;
  }

  async authorize(request: AuthorizationRequest): Promise<AccessDecision> {
    if (this._matches(request.callerId, request.moduleId)) {
      return Object.freeze({ verdict: 'allow' as const, ruleId: 'static_allowlist' });
    }
    return Object.freeze({
      verdict: 'deny' as const,
      reason: `Caller ${JSON.stringify(request.callerId)} not allowlisted for ${JSON.stringify(request.moduleId)}`,
      ruleId: 'static_allowlist_deny',
    });
  }

  checkVisibility(
    moduleId: string,
    _descriptor: ModuleDescriptor,
    context: Context,
  ): VisibilityDecision {
    if (this._matches(context.callerId, moduleId)) {
      return Object.freeze({ visible: true, accessHint: 'allowed' as const });
    }
    return Object.freeze({ visible: false, accessHint: 'denied' as const });
  }
}

export function safeCheckVisibility(
  authorizer: Authorizer | null | undefined,
  moduleId: string,
  descriptor: ModuleDescriptor,
  context: Context,
): VisibilityDecision {
  if (!authorizer) {
    return Object.freeze({
      visible: false,
      accessHint: 'denied' as const,
      reason: 'No Authorizer configured',
    });
  }
  try {
    const decision = authorizer.checkVisibility(moduleId, descriptor, context);
    if (
      decision === null ||
      typeof decision !== 'object' ||
      typeof decision.visible !== 'boolean' ||
      !VALID_HINTS.has(decision.accessHint)
    ) {
      return Object.freeze({
        visible: false,
        accessHint: 'denied' as const,
        reason: 'Invalid visibility decision',
      });
    }
    return decision;
  } catch {
    return Object.freeze({
      visible: false,
      accessHint: 'denied' as const,
      reason: 'Visibility check failed',
    });
  }
}
