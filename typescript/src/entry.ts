/**
 * Per-entry trust binding, EntryScope compilation, and BoundEntry (APCore 0.35).
 * Implements the exact 600-case entry assembly matrix from application.md.
 */

import { uuidV4 as uuidv4 } from './utils/uuid.js';
import { ModuleError } from './errors.js';
import { isDiscardingAuditSink, safeAuditRuleId, type AuditRecord, type AuditSink } from './audit.js';
import { AllowAllAuthorizer, type AccessDecision, type AuthorizationRequest, type Authorizer, type VisibilityDecision } from './authorizer.js';
import type { ApprovalHandler } from './approval.js';
import type { Clock } from './clock.js';
import type { ExecutorSettings } from './executor-settings.js';
import type { StreamExecution } from './stream-completion.js';
import type { Context } from './context.js';
import { Executor } from './executor.js';
import type { InputNormalizer } from './governed.js';
import type { ExecutionPolicy } from './policy.js';
import type { Registry } from './registry/registry.js';
import { governanceUnion } from './schema/annotations.js';

export type EntryAccessMode = 'local' | 'public' | 'host_managed' | 'authorized' | 'omitted';
export type AuditDeclaration = 'omitted' | 'disabled' | 'required' | 'best_effort';
export type EffectiveAuditMode = 'disabled' | 'required' | 'best_effort';
export type EffectiveAccessSource = 'none' | 'provider' | 'acl' | 'root' | 'discovery' | 'public' | 'host';

export class AssemblyConfigError extends ModuleError {
  constructor(message: string, fieldName?: string) {
    super(
      'CONFIG_INVALID',
      message,
      fieldName ? { field: fieldName } : {},
      undefined,
      undefined,
      false,
      null,
      true,
    );
    this.name = 'AssemblyConfigError';
  }
}

export interface PublicOpenWorldGrant {
  readonly moduleId: string;
  readonly moduleVersion: string;
  readonly resourceScope: string;
}

export interface EntrySpec {
  readonly mode?: EntryAccessMode;
  readonly remote?: boolean;
  readonly multiTenant?: boolean;
  readonly entryId?: string;
  readonly audit?: AuditDeclaration;
  readonly sinkPresent?: boolean;
  readonly sinkDiscards?: boolean;
  readonly hasProvider?: boolean;
  readonly providerDefaultAllow?: boolean;
  readonly hasAcl?: boolean;
  readonly aclRootState?: 'none' | 'valid' | 'invalid';
  readonly discover?: boolean;
  readonly implicitState?: 'none' | 'valid' | 'invalid' | 'missing';
  readonly hasIdentitySource?: boolean;
  readonly hasHostVerifier?: boolean;
  readonly hasPartitionSource?: boolean;
  readonly publicCatalogueState?:
    | 'none'
    | 'exact_public_readonly'
    | 'wildcard'
    | 'write'
    | 'approval'
    | 'unclassified';
  readonly publicOpenWorld?: boolean | null;
  readonly publicAllowOpenWorld?: boolean;
  readonly publicResourceScope?: string | null;
  readonly allowedTargets?: readonly string[];
  readonly openWorldGrants?: readonly PublicOpenWorldGrant[];
  readonly policyRevision?: string;
  readonly revocationEpoch?: number;
  readonly partitionRevocationEpochs?: Readonly<Record<string, number>>;
  readonly requiresPendingApprovalCoordination?: boolean;
  readonly hasApprovalAuditCoordinator?: boolean;
}

export interface EntryScope {
  readonly entryId: string;
  readonly mode: 'local' | 'public' | 'host_managed' | 'authorized';
  readonly remote: boolean;
  readonly multiTenant: boolean;
  readonly accessSource: EffectiveAccessSource;
  readonly auditMode: EffectiveAuditMode;
  readonly allowedTargets: ReadonlySet<string> | null;
  readonly openWorldGrants: Readonly<Record<string, string>>;
  readonly policyRevision: string;
  readonly revocationEpoch: number;
  readonly partitionRevocationEpochs?: Readonly<Record<string, number>>;
  readonly localInstanceScopeId: string | null;
}

function readonlyTargets(values: readonly string[]): ReadonlySet<string> {
  const data = new Set(values);
  const view: ReadonlySet<string> = Object.freeze({
    size: data.size,
    has: (value: string) => data.has(value),
    entries: () => data.entries(),
    keys: () => data.keys(),
    values: () => data.values(),
    [Symbol.iterator]: () => data.values(),
    forEach(callback: (value: string, key: string, set: ReadonlySet<string>) => void, thisArg?: unknown) {
      for (const value of data) callback.call(thisArg, value, value, view);
    },
  });
  return view;
}

function snapshotGrants(grants: readonly PublicOpenWorldGrant[] = []): Readonly<Record<string, string>> {
  return Object.freeze(Object.fromEntries(grants.map((grant) => [
    grantKey(grant.moduleId, grant.moduleVersion), grant.resourceScope,
  ])));
}

function grantKey(moduleId: string, version: string): string {
  return JSON.stringify([moduleId, version]);
}

function scopeWithGrants(scope: EntryScope, grants?: readonly PublicOpenWorldGrant[]): EntryScope {
  if (!grants?.length) return scope;
  return Object.freeze({
    ...scope,
    openWorldGrants: Object.freeze({ ...snapshotGrants(grants), ...scope.openWorldGrants }),
  });
}

function resolveAudit(
  declaration: AuditDeclaration,
  sinkPresent: boolean,
  sinkDiscards: boolean,
): EffectiveAuditMode {
  if (sinkDiscards) {
    throw new AssemblyConfigError(
      'Discarding audit sinks (including NoopAuditSink) are not valid audit sinks',
      'audit_sink',
    );
  }
  if (declaration === 'omitted') {
    return sinkPresent ? 'required' : 'disabled';
  }
  if (declaration === 'disabled') {
    if (sinkPresent) {
      throw new AssemblyConfigError(
        "audit='disabled' conflicts with an explicitly configured audit_sink",
        'audit',
      );
    }
    return 'disabled';
  }
  if (declaration === 'required') {
    if (!sinkPresent) {
      throw new AssemblyConfigError(
        "audit='required' requires a real (non-discarding) audit_sink",
        'audit_sink',
      );
    }
    return 'required';
  }
  if (declaration === 'best_effort') {
    if (!sinkPresent) {
      throw new AssemblyConfigError(
        "audit='best_effort' requires a real (non-discarding) audit_sink",
        'audit_sink',
      );
    }
    return 'best_effort';
  }
  throw new AssemblyConfigError(`Unknown audit declaration: ${String(declaration)}`, 'audit');
}

export function compileEntryScope(spec: EntrySpec): EntryScope {
  const mode = spec.mode ?? 'local';
  const audit = spec.audit ?? 'omitted';
  const sinkPresent = Boolean(spec.sinkPresent);
  const sinkDiscards = Boolean(spec.sinkDiscards);
  const effectiveAudit = resolveAudit(audit, sinkPresent, sinkDiscards);

  const isRemote = Boolean(spec.remote) || mode !== 'local';
  if (mode === 'omitted') {
    throw new AssemblyConfigError('Remote entries must explicitly declare an access mode', 'mode');
  }

  if (isRemote) {
    if (effectiveAudit !== 'required' && !(mode === 'public' && effectiveAudit === 'best_effort')) {
      throw new AssemblyConfigError(
        `Remote mode '${mode}' does not permit audit='${effectiveAudit}'`,
        'audit',
      );
    }
  }

  if (
    spec.requiresPendingApprovalCoordination &&
    effectiveAudit === 'required' &&
    !spec.hasApprovalAuditCoordinator
  ) {
    throw new AssemblyConfigError(
      'Required audit with pending approvals requires an ApprovalAuditCoordinator or atomic store',
      'approval_audit_coordinator',
    );
  }

  const explicitSources: EffectiveAccessSource[] = [];
  if (spec.hasProvider) explicitSources.push('provider');
  if (spec.hasAcl) explicitSources.push('acl');
  if (spec.aclRootState && spec.aclRootState !== 'none') {
    if (spec.aclRootState === 'invalid') {
      throw new AssemblyConfigError('Explicit acl.root path is invalid or missing', 'acl.root');
    }
    explicitSources.push('root');
  }
  if (spec.discover) {
    if (spec.implicitState !== 'valid') {
      throw new AssemblyConfigError(
        'Explicit ACL discovery enabled but no valid policy found at ./acl',
        'discover',
      );
    }
    explicitSources.push('discovery');
  }

  let accessSource: EffectiveAccessSource;
  if (mode === 'local') {
    if (spec.remote) {
      throw new AssemblyConfigError('Local mode cannot be bound to a remote surface', 'mode');
    }
    if (spec.multiTenant) {
      throw new AssemblyConfigError('Local mode cannot be multi-tenant', 'multi_tenant');
    }
    if (explicitSources.length > 1) {
      throw new AssemblyConfigError(
        `Conflicting authorization sources: ${explicitSources.join(', ')}`,
        'authorizer',
      );
    }
    accessSource = explicitSources[0] ?? 'none';
  } else if (mode === 'public') {
    if (spec.multiTenant) {
      throw new AssemblyConfigError('Public mode is strictly single-tenant', 'multi_tenant');
    }
    if (explicitSources.length > 0) {
      throw new AssemblyConfigError(
        'Public mode does not accept additional provider, ACL, acl.root, or discovery sources',
        'authorizer',
      );
    }
    if (spec.publicCatalogueState !== 'exact_public_readonly') {
      throw new AssemblyConfigError(
        `Public mode requires an exact readonly public catalogue, got '${spec.publicCatalogueState ?? 'none'}'`,
        'catalogue',
      );
    }
    const effectiveOpenWorld =
      spec.publicOpenWorld === undefined || spec.publicOpenWorld === null
        ? true
        : spec.publicOpenWorld;
    if (effectiveOpenWorld) {
      if (!spec.publicAllowOpenWorld || !spec.publicResourceScope) {
        throw new AssemblyConfigError(
          'Public capability with open_world=true requires explicit allowOpenWorld=true and bounded resource_scope',
          'open_world',
        );
      }
    }
    accessSource = 'public';
  } else if (mode === 'host_managed') {
    if (explicitSources.length > 0) {
      throw new AssemblyConfigError(
        'HostManaged mode does not accept separate provider, ACL, acl.root, or discovery sources',
        'authorizer',
      );
    }
    if (!spec.hasIdentitySource || !spec.hasHostVerifier) {
      throw new AssemblyConfigError(
        'HostManaged mode requires both a trusted identity source and a per-operation verifier',
        'verifier',
      );
    }
    if (spec.multiTenant && !spec.hasPartitionSource) {
      throw new AssemblyConfigError(
        'Multi-tenant HostManaged mode requires a trusted partition_source',
        'partition_source',
      );
    }
    accessSource = 'host';
  } else if (mode === 'authorized') {
    if (!spec.hasIdentitySource) {
      throw new AssemblyConfigError('Authorized mode requires a trusted identity source', 'identity');
    }
    if (spec.providerDefaultAllow) {
      throw new AssemblyConfigError(
        'Authorized mode rejects default-allow / AllowAll authorizers',
        'authorizer',
      );
    }
    if (explicitSources.length !== 1) {
      throw new AssemblyConfigError(
        `Authorized mode requires exactly one authorization source, got ${explicitSources.length}`,
        'authorizer',
      );
    }
    if (spec.multiTenant && !spec.hasPartitionSource) {
      throw new AssemblyConfigError(
        'Multi-tenant Authorized mode requires a trusted partition_source',
        'partition_source',
      );
    }
    accessSource = explicitSources[0]!;
  } else {
    throw new AssemblyConfigError(`Unsupported entry mode: ${String(mode)}`, 'mode');
  }

  const revocationEpoch = spec.revocationEpoch ?? 0;
  const partitionRevocationEpochs = Object.freeze({ ...spec.partitionRevocationEpochs });
  const invalidPartitionEpoch = Object.entries(partitionRevocationEpochs).some(
    ([partition, epoch]) => !partition || !Number.isSafeInteger(epoch) || epoch < 0,
  );
  if (!Number.isSafeInteger(revocationEpoch) || revocationEpoch < 0 || invalidPartitionEpoch) {
    throw new AssemblyConfigError('Invalid approval revocation epoch configuration', 'revocation_epoch');
  }
  return Object.freeze({
    entryId: spec.entryId ?? `${mode}:${uuidv4()}`,
    mode,
    remote: isRemote,
    multiTenant: Boolean(spec.multiTenant),
    accessSource,
    auditMode: effectiveAudit,
    allowedTargets: spec.allowedTargets ? readonlyTargets(spec.allowedTargets) : null,
    openWorldGrants: snapshotGrants(spec.openWorldGrants),
    policyRevision: spec.policyRevision ?? '0',
    revocationEpoch,
    partitionRevocationEpochs,
    localInstanceScopeId: mode === 'local' ? uuidv4() : null,
  });
}

export function evaluateAssemblyMatrixCase(inp: Record<string, unknown>): Record<string, string> {
  const sinkRaw = inp.sink ?? false;
  const spec: EntrySpec = {
    mode: (inp.mode as EntryAccessMode | undefined) ?? 'local',
    remote: Boolean(inp.remote),
    multiTenant: Boolean(inp.multi_tenant),
    audit: (inp.audit as AuditDeclaration | undefined) ?? 'omitted',
    sinkPresent: sinkRaw === true,
    sinkDiscards: sinkRaw === 'noop',
    hasProvider: Boolean(inp.provider),
    providerDefaultAllow: Boolean(inp.default_allow),
    hasAcl: Boolean(inp.acl),
    aclRootState:
      inp.root === 'valid' ? 'valid' : inp.root === 'invalid' ? 'invalid' : 'none',
    discover: Boolean(inp.discover),
    implicitState:
      inp.implicit === 'valid' || inp.implicit === 'invalid' || inp.implicit === 'missing'
        ? inp.implicit
        : 'none',
    hasIdentitySource: Boolean(inp.identity),
    hasHostVerifier: Boolean(inp.verifier),
    hasPartitionSource: Boolean(inp.partition_source),
    publicCatalogueState:
      typeof inp.catalogue === 'string'
        ? (inp.catalogue as EntrySpec['publicCatalogueState'])
        : 'none',
    publicOpenWorld:
      typeof inp.open_world === 'boolean' ? inp.open_world : null,
    publicAllowOpenWorld: Boolean(inp.allow_open_world),
    publicResourceScope:
      typeof inp.resource_scope === 'string' ? inp.resource_scope : null,
  };
  try {
    const scope = compileEntryScope(spec);
    return { access_source: scope.accessSource, audit: scope.auditMode };
  } catch (err) {
    if (err instanceof AssemblyConfigError) {
      return { error: err.code };
    }
    throw err;
  }
}

const MODEL_SAFE_MESSAGES: Readonly<Record<string, string>> = Object.freeze({
  ACL_DENIED: 'Access denied',
  POLICY_DENIED: 'Policy denied',
  APPROVAL_DENIED: 'Approval denied',
  APPROVAL_PENDING: 'Approval required',
  APPROVAL_TIMEOUT: 'Approval timed out',
  SCHEMA_VALIDATION_ERROR: 'Validation failed',
  GENERAL_INVALID_INPUT: 'Invalid input',
  INVALID_MODULE_ID: 'Invalid input',
  MODULE_NOT_FOUND: 'Capability not found',
  MODULE_DISABLED: 'Capability is disabled',
  MODULE_TIMEOUT: 'Execution timed out',
  EXECUTION_CANCELLED: 'Execution cancelled',
  MODULE_EXECUTE_ERROR: 'Execution failed',
  RESOURCE_ACQUISITION_FAILED: 'Resource unavailable',
  TRANSACTION_BEGIN_FAILED: 'Transaction failed to start',
  TRANSACTION_COMMIT_FAILED: 'Transaction commit failed',
  TRANSACTION_COMMIT_UNKNOWN: 'Transaction outcome uncertain; reconcile required',
  TRANSACTION_ROLLBACK_FAILED: 'Transaction rollback uncertain; reconcile required',
  AUDIT_RESERVATION_FAILED: 'Audit reservation failed',
  AUDIT_PRE_DISPATCH_FAILED: 'Audit confirmation failed',
  AUDIT_POST_COMMIT_FAILED: 'Audit recording failed; reconcile required',
});

export function projectSafeOutcomeForModel(outcome: {
  readonly status: string;
  readonly executionState: string;
  readonly retryable: boolean;
  readonly output?: unknown;
  readonly error?: { readonly code: string; readonly message: string };
  readonly recovery?: { readonly action: string };
  readonly approval?: { readonly status: string; readonly approvalCorrelationId: string | null };
}): Record<string, unknown> {
  if (outcome.status === 'succeeded') {
    const out = outcome.output;
    return {
      status: 'succeeded',
      output: out && typeof out === 'object' && !Array.isArray(out) ? out : {},
    };
  }
  const projected: Record<string, unknown> = {
    status: outcome.status,
    execution_state: outcome.executionState,
    retryable: outcome.retryable,
  };
  if (outcome.error) {
    const code = outcome.error.code;
    projected.error = {
      code,
      message: Object.prototype.hasOwnProperty.call(MODEL_SAFE_MESSAGES, code)
        ? MODEL_SAFE_MESSAGES[code]!
        : 'Execution failed',
    };
  }
  if (outcome.recovery) {
    projected.recovery = { action: outcome.recovery.action };
  }
  if (outcome.status === 'pending_approval' && outcome.approval) {
    projected.approval = {
      status: outcome.approval.status,
      approval_correlation_id: outcome.approval.approvalCorrelationId,
    };
  }
  return projected;
}

export interface BoundEntryTargetExecutor {
  listCallable(context?: unknown, options?: unknown): { readonly items: readonly { readonly moduleId: string; readonly version?: string }[]; readonly nextCursor?: string | null; readonly totalCount?: number };
  validate(moduleId: string, inputs?: Record<string, unknown> | null, context?: unknown, versionHint?: string | null): Promise<unknown>;
  invoke(moduleId: string, inputs?: Record<string, unknown> | null, context?: unknown, versionHint?: string | null): Promise<unknown>;
  call(moduleId: string, inputs?: Record<string, unknown> | null, context?: unknown, versionHint?: string | null): Promise<Record<string, unknown>>;
}

type ScopeGovernanceAnnotations = {
  readonly readonly?: boolean;
  readonly destructive?: boolean;
  readonly requiresApproval?: boolean;
  readonly openWorld?: boolean;
} | null;

export interface BoundEntryRegistryLike {
  getDefinition(moduleId: string): { version?: string; annotations?: ScopeGovernanceAnnotations } | null;
  get?(moduleId: string): unknown;
  getDeclaredAnnotations?(moduleId: string): ScopeGovernanceAnnotations;
  resolveSlotSnapshot?(moduleId: string, versionSlot?: string | null): {
    module: unknown;
    descriptor: { version?: string; annotations?: ScopeGovernanceAnnotations } | null;
    handle: { versionSlot: string };
  };
}

interface EffectiveTargetGovernance {
  readonly annotations: ScopeGovernanceAnnotations;
  readonly version: string;
}

interface TargetGovernanceOverride {
  readonly annotations?: ScopeGovernanceAnnotations | undefined;
  readonly version?: string | null;
}

function mergePublicAnnotations(live: unknown, declared: unknown): ScopeGovernanceAnnotations {
  const liveAnnotations = governanceUnion(live, null);
  const declaredAnnotations = governanceUnion(declared, null);
  const merged = governanceUnion(liveAnnotations, declaredAnnotations);
  if (merged === null || liveAnnotations === null || declaredAnnotations === null) return merged;
  return {
    ...merged,
    readonly: liveAnnotations.readonly && declaredAnnotations.readonly,
    openWorld: liveAnnotations.openWorld || declaredAnnotations.openWorld,
  };
}

function resolveTargetGovernance(
  registry: BoundEntryRegistryLike,
  moduleId: string,
  override?: TargetGovernanceOverride,
  versionHint?: string | null,
): EffectiveTargetGovernance | null {
  let descriptor: { version?: string; annotations?: ScopeGovernanceAnnotations } | null = null;
  let liveAnnotations: unknown = null;
  let slotVersion: string | null = null;
  const lookupVersion = versionHint ?? override?.version ?? null;

  if (
    lookupVersion != null &&
    lookupVersion !== '' &&
    typeof registry.resolveSlotSnapshot === 'function'
  ) {
    try {
      const snapshot = registry.resolveSlotSnapshot(moduleId, lookupVersion);
      const liveModule = snapshot.module as Record<string, unknown> | null;
      liveAnnotations = liveModule?.['annotations'] ?? null;
      descriptor = snapshot.descriptor;
      slotVersion = snapshot.handle?.versionSlot ?? null;
    } catch {
      return null;
    }
  }
  if (descriptor === null && slotVersion === null) {
    descriptor = registry.getDefinition(moduleId);
    if (typeof registry.get === 'function') {
      const liveModule = registry.get(moduleId) as Record<string, unknown> | null;
      liveAnnotations = liveModule?.['annotations'] ?? null;
    }
  }

  if (descriptor === null && liveAnnotations === null) return null;
  const declared = slotVersion === null && typeof registry.getDeclaredAnnotations === 'function'
    ? registry.getDeclaredAnnotations(moduleId)
    : descriptor?.annotations;
  const annotations = mergePublicAnnotations(
    mergePublicAnnotations(liveAnnotations, declared),
    override?.annotations,
  );
  return {
    annotations,
    version: slotVersion ?? descriptor?.version ?? override?.version ?? '1.0.0',
  };
}

function targetAllowedByScope(
  registry: BoundEntryRegistryLike,
  scope: EntryScope,
  moduleId: string,
  override?: TargetGovernanceOverride,
  versionHint?: string | null,
): boolean {
  if (scope.allowedTargets !== null && !scope.allowedTargets.has(moduleId)) {
    return false;
  }
  if (scope.mode === 'public') {
    const target = resolveTargetGovernance(registry, moduleId, override, versionHint);
    if (!target) return false;
    const ann = target.annotations;
    if (!ann || ann.readonly !== true || ann.destructive === true || ann.requiresApproval === true) {
      return false;
    }
    const openWorld = ann.openWorld ?? true;
    if (openWorld) {
      const key = grantKey(moduleId, target.version);
      if (!Object.hasOwn(scope.openWorldGrants, key)) return false;
    }
  }
  return true;
}

export class PublicEntryAuthorizer implements Authorizer {
  private readonly _registry: BoundEntryRegistryLike;
  private readonly _scope: EntryScope;

  constructor(
    registry: BoundEntryRegistryLike,
    scope: EntryScope,
    openWorldGrants?: readonly PublicOpenWorldGrant[],
  ) {
    this._registry = registry;
    this._scope = scopeWithGrants(scope, openWorldGrants);
  }

  authorize(request: AuthorizationRequest): AccessDecision {
    const allowed = targetAllowedByScope(
      this._registry,
      this._scope,
      request.moduleId,
      { annotations: request.annotations, version: request.moduleVersion },
    );
    if (allowed) {
      return { verdict: 'allow', ruleId: `public:${this._scope.entryId}` };
    }
    return {
      verdict: 'deny',
      reason: `Target '${request.moduleId}' is outside public entry scope '${this._scope.entryId}'`,
      ruleId: `scope:${this._scope.entryId}`,
    };
  }

  checkVisibility(
    moduleId: string,
    descriptor?: { version?: string; annotations?: ScopeGovernanceAnnotations } | null,
    _context?: unknown,
  ): VisibilityDecision {
    const override: TargetGovernanceOverride | undefined = descriptor
      ? {
          ...(Object.prototype.hasOwnProperty.call(descriptor, 'annotations')
            ? { annotations: descriptor.annotations }
            : {}),
          ...(typeof descriptor.version === 'string' ? { version: descriptor.version } : {}),
        }
      : undefined;
    if (
      targetAllowedByScope(
        this._registry,
        this._scope,
        moduleId,
        override,
      )
    ) {
      return { visible: true, accessHint: 'allowed' };
    }
    return {
      visible: false,
      accessHint: 'denied',
      reason: `Target '${moduleId}' is outside public entry scope '${this._scope.entryId}'`,
    };
  }
}

export class ScopedAuthorizer implements Authorizer {
  private readonly _registry: BoundEntryRegistryLike;
  private readonly _inner: Authorizer | null;
  private readonly _scope: EntryScope;

  constructor(
    registry: BoundEntryRegistryLike,
    inner: Authorizer | null,
    scope: EntryScope,
    openWorldGrants?: readonly PublicOpenWorldGrant[],
  ) {
    this._registry = registry;
    this._inner = inner;
    this._scope = scopeWithGrants(scope, openWorldGrants);
  }

  authorize(request: AuthorizationRequest): Promise<AccessDecision> | AccessDecision {
    if (
      !targetAllowedByScope(
        this._registry,
        this._scope,
        request.moduleId,
        { annotations: request.annotations, version: request.moduleVersion },
      )
    ) {
      return {
        verdict: 'deny',
        reason: `Target '${request.moduleId}' is outside entry scope '${this._scope.entryId}'`,
        ruleId: `scope:${this._scope.entryId}`,
      };
    }
    if (!this._inner) {
      return { verdict: 'allow', ruleId: `scope:${this._scope.entryId}` };
    }
    return this._inner.authorize(request);
  }

  checkVisibility(moduleId: string, descriptor: unknown, context: unknown): VisibilityDecision {
    const desc =
      descriptor !== null && typeof descriptor === 'object'
        ? (descriptor as { version?: string; annotations?: ScopeGovernanceAnnotations })
        : null;
    const override: TargetGovernanceOverride | undefined = desc
      ? {
          ...(Object.prototype.hasOwnProperty.call(desc, 'annotations')
            ? { annotations: desc.annotations }
            : {}),
          ...(typeof desc.version === 'string' ? { version: desc.version } : {}),
        }
      : undefined;
    if (
      !targetAllowedByScope(
        this._registry,
        this._scope,
        moduleId,
        override,
      )
    ) {
      return {
        visible: false,
        accessHint: 'denied',
        reason: `Target '${moduleId}' is outside entry scope '${this._scope.entryId}'`,
      };
    }
    if (!this._inner) {
      return { visible: true, accessHint: 'allowed' };
    }
    return this._inner.checkVisibility(moduleId, descriptor as never, context as never);
  }
}

export interface CompileBoundEntryOptions {
  readonly auditSink?: AuditSink | null;
  readonly authorizer?: Authorizer | null;
  readonly hostVerifier?: Authorizer | null;
  readonly identitySource?: unknown;
  readonly approvalHandler?: ApprovalHandler | null;
  readonly policy?: ExecutionPolicy | null;
  readonly approvalAuditCoordinator?: unknown;
  readonly normalizers?: readonly InputNormalizer[];
  readonly admissionGuards?: readonly unknown[];
  readonly resourceFactories?: readonly unknown[];
  readonly unitOfWorkFactory?: unknown;
  readonly outcomeObservers?: readonly unknown[];
  readonly clock?: Clock | null;
  readonly settingsProvider?: () => ExecutorSettings;
}

export function compileBoundEntry(
  registry: Registry,
  spec: EntrySpec,
  executorCtor: new (opts: ConstructorParameters<typeof Executor>[0]) => BoundEntryTargetExecutor,
  opts: CompileBoundEntryOptions = {},
): BoundEntry {
  const mode = spec.mode ?? 'local';
  const auditSink = opts.auditSink ?? null;
  const authorizer = opts.authorizer ?? null;
  const hostVerifier = opts.hostVerifier ?? null;

  // 1. Validate real audit sink against spec
  const actualSinkPresent = auditSink !== null;
  const actualSinkDiscards = isDiscardingAuditSink(auditSink);
  if (spec.sinkPresent && !actualSinkPresent) {
    throw new AssemblyConfigError(
      'EntrySpec declares sinkPresent=true, but no real auditSink was supplied',
      'audit_sink',
    );
  }
  if (actualSinkDiscards) {
    throw new AssemblyConfigError(
      'Discarding audit sinks (including NoopAuditSink) are not valid audit sinks',
      'audit_sink',
    );
  }

  // 2. Validate real authorization / host verifier components
  const effectiveVerifier = hostVerifier ?? authorizer;
  const isPermissiveAuth = effectiveVerifier instanceof AllowAllAuthorizer;

  if (mode === 'public') {
    if (authorizer !== null || hostVerifier !== null) {
      throw new AssemblyConfigError(
        'Public mode does not accept an external Authorizer or host verifier',
        'authorizer',
      );
    }
  } else if (mode === 'host_managed') {
    if (effectiveVerifier === null || isPermissiveAuth) {
      throw new AssemblyConfigError(
        'HostManaged mode requires a real, non-permissive host verifier / Authorizer component',
        'verifier',
      );
    }
  } else if (mode === 'authorized') {
    if (authorizer === null) {
      throw new AssemblyConfigError(
        'Authorized mode requires a real Authorizer component',
        'authorizer',
      );
    }
    if (authorizer instanceof AllowAllAuthorizer) {
      throw new AssemblyConfigError(
        'Authorized mode rejects default-allow / AllowAll authorizers',
        'authorizer',
      );
    }
  } else if (mode === 'local') {
    if (spec.hasProvider && authorizer === null) {
      throw new AssemblyConfigError(
        'EntrySpec declares hasProvider=true, but no Authorizer component was supplied',
        'authorizer',
      );
    }
  }

  // 3. Validate approval audit coordinator
  const actualCoordinator = opts.approvalAuditCoordinator != null;
  if (spec.hasApprovalAuditCoordinator && !actualCoordinator) {
    throw new AssemblyConfigError(
      'EntrySpec declares hasApprovalAuditCoordinator=true, but no coordinator was supplied',
      'approval_audit_coordinator',
    );
  }

  const reconciledSpec: EntrySpec = {
    ...spec,
    sinkPresent: actualSinkPresent,
    sinkDiscards: actualSinkDiscards,
    hasProvider:
      Boolean(spec.hasProvider) ||
      (mode === 'authorized' &&
        authorizer !== null &&
        !spec.hasAcl &&
        (!spec.aclRootState || spec.aclRootState === 'none') &&
        !spec.discover),
    providerDefaultAllow: Boolean(spec.providerDefaultAllow) || isPermissiveAuth,
    hasHostVerifier:
      (Boolean(spec.hasHostVerifier) && effectiveVerifier !== null) || hostVerifier !== null,
    hasIdentitySource: Boolean(spec.hasIdentitySource) || opts.identitySource != null,
    hasApprovalAuditCoordinator: actualCoordinator,
  };
  const scope = compileEntryScope(reconciledSpec);

  // 4. Construct compiled Authorizer bound to EntryScope
  let compiledAuthorizer: Authorizer | undefined;
  let localZeroConfig = false;
  if (scope.mode === 'public') {
    compiledAuthorizer = new PublicEntryAuthorizer(registry, scope);
  } else if (scope.mode === 'local') {
    if (authorizer === null && scope.allowedTargets === null) {
      compiledAuthorizer = undefined;
      localZeroConfig = true;
    } else if (scope.allowedTargets !== null) {
      compiledAuthorizer = new ScopedAuthorizer(registry, authorizer, scope);
    } else {
      compiledAuthorizer = authorizer ?? undefined;
    }
  } else if (scope.mode === 'host_managed') {
    compiledAuthorizer =
      scope.allowedTargets !== null
        ? new ScopedAuthorizer(registry, effectiveVerifier, scope)
        : (effectiveVerifier ?? undefined);
  } else {
    compiledAuthorizer =
      scope.allowedTargets !== null
        ? new ScopedAuthorizer(registry, authorizer, scope)
        : (authorizer ?? undefined);
  }

  const ex = new executorCtor({
    registry,
    authorizer: compiledAuthorizer,
    auditSink,
    auditFailurePolicy: scope.auditMode === 'required' ? 'fail_closed' : 'fail_open',
    auditDisabled: scope.auditMode === 'disabled',
    localZeroConfig,
    approvalHandler: opts.approvalHandler ?? undefined,
    policy: opts.policy ?? undefined,
    approvalAuditCoordinator: opts.approvalAuditCoordinator ?? undefined,
    normalizers: opts.normalizers,
    admissionGuards: opts.admissionGuards,
    resourceFactories: opts.resourceFactories,
    unitOfWorkFactory: opts.unitOfWorkFactory,
    outcomeObservers: opts.outcomeObservers,
    clock: opts.clock ?? undefined,
    settingsProvider: opts.settingsProvider,
    entryScope: scope,
  });

  if (ex instanceof Executor) ex.sealExecutionExtensions();

  return new BoundEntry({
    registry,
    executor: ex,
    scope,
  });
}

export class BoundEntry {
  private readonly _registry: BoundEntryRegistryLike;
  private readonly _executor: BoundEntryTargetExecutor;
  private readonly _scope: EntryScope;
  private _closed = false;

  constructor(options: {
    registry: BoundEntryRegistryLike;
    executor: BoundEntryTargetExecutor;
    scope: EntryScope;
    openWorldGrants?: readonly PublicOpenWorldGrant[];
  }) {
    this._registry = options.registry;
    this._executor = options.executor;
    this._scope = scopeWithGrants(options.scope, options.openWorldGrants);
  }

  get scope(): EntryScope {
    return this._scope;
  }

  get registry(): BoundEntryRegistryLike {
    return this._registry;
  }

  get executor(): BoundEntryTargetExecutor {
    return this._executor;
  }

  get isClosed(): boolean {
    return this._closed;
  }

  /** Whether this live entry is enforced by a matching remote Core runtime. */
  get remoteGovernanceReady(): boolean {
    return !this._closed
      && this._scope.remote
      && this._executor instanceof Executor
      && this._executor.registry === this._registry
      && this._executorEnforcesScope()
      && this._executor.remoteGovernanceReady;
  }

  private _ensureOpen(): void {
    if (this._closed) {
      throw new ModuleError('EXECUTION_CANCELLED', `BoundEntry '${this._scope.entryId}' is closed`, {}, undefined, undefined, false);
    }
  }

  private _targetAllowedByScope(moduleId: string, versionHint?: string | null): boolean {
    return targetAllowedByScope(
      this._registry,
      this._scope,
      moduleId,
      undefined,
      versionHint,
    );
  }

  private _executorEnforcesScope(): boolean {
    return this._executor instanceof Executor && this._executor.isBoundToEntryScope(this._scope);
  }

  discover(context?: unknown, options?: unknown): { readonly items: readonly { readonly moduleId: string; readonly version?: string }[]; readonly nextCursor?: string | null; readonly totalCount?: number } {
    this._ensureOpen();
    const page = this._executor.listCallable(context, options);
    if (this._scope.allowedTargets === null && this._scope.mode !== 'public') return page;
    const filtered = page.items.filter((item) => this._targetAllowedByScope(item.moduleId, item.version));
    return { ...page, items: filtered, totalCount: filtered.length };
  }

  async preflight(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: unknown,
    versionHint?: string | null,
  ): Promise<unknown> {
    this._ensureOpen();
    if (!this._targetAllowedByScope(moduleId, versionHint)) {
      return {
        valid: false,
        checks: [
          {
            check: 'entry_scope',
            passed: false,
            error: { code: 'ACL_DENIED', message: `Target '${moduleId}' not allowed in entry scope` },
          },
        ],
      };
    }
    return this._executor.validate(moduleId, inputs, context, versionHint);
  }

  private _scopeDeniedContext(context: unknown): {
    traceId: string;
    callerId: string | null;
    idempotencyKey: string | null;
    identity: Record<string, unknown> | null;
    sink: AuditSink | null;
    monotonicMs: number;
    wallUtcMs: number | null;
  } {
    const ctx =
      context !== null && typeof context === 'object'
        ? (context as Record<string, unknown>)
        : null;
    const traceId =
      typeof ctx?.['traceId'] === 'string' && ctx['traceId'].length > 0
        ? ctx['traceId']
        : uuidv4().replace(/-/g, '');
    const callerId = typeof ctx?.['callerId'] === 'string' ? ctx['callerId'] : null;
    const idempotencyKey =
      typeof ctx?.['idempotencyKey'] === 'string' ? ctx['idempotencyKey'] : null;
    const rawIdentity = ctx?.['identity'];
    let identity: Record<string, unknown> | null = null;
    if (rawIdentity !== null && typeof rawIdentity === 'object') {
      const ident = rawIdentity as Record<string, unknown>;
      identity = {
        id: ident['id'],
        type: ident['type'],
        roles: Array.isArray(ident['roles']) ? [...ident['roles']] : [],
      };
    }
    const gov = (
      this._executor as {
        governedConfig?: { auditSink?: AuditSink | null; clock?: Clock | null };
      }
    ).governedConfig;
    const clock = gov?.clock ?? (ctx?.['clock'] as Clock | null | undefined) ?? null;
    const monotonicMs =
      clock !== null && typeof clock.monotonicMs === 'function' ? clock.monotonicMs() : 0;
    const wallUtcMs =
      clock !== null && typeof clock.wallUtcMs === 'function' ? clock.wallUtcMs() : null;
    return {
      traceId,
      callerId,
      idempotencyKey,
      identity,
      sink: gov?.auditSink ?? null,
      monotonicMs,
      wallUtcMs,
    };
  }

  private async _scopeDeniedOutcome(
    moduleId: string,
    context: unknown,
  ): Promise<import('./outcome.js').InvocationOutcome> {
    const { resolveInvocationOutcome } = await import('./outcome.js');
    const info = this._scopeDeniedContext(context);
    const attemptId = `att-${uuidv4()}`;
    const invocationId = `inv-${uuidv4()}`;
    const errorMessage = `Target '${moduleId}' is outside entry scope '${this._scope.entryId}'`;
    if (this._scope.auditMode === 'disabled') {
      return resolveInvocationOutcome({
        invocationId,
        attemptId,
        traceId: info.traceId,
        idempotencyKey: info.idempotencyKey,
        auditId: null,
        executionState: 'not_executed',
        moduleOutcome: 'unknown',
        commitState: 'not_applicable',
        auditStatus: 'disabled',
        errorCode: 'ACL_DENIED',
        errorMessage,
      });
    }
    const auditId = `aud-${uuidv4()}`;
    const failedAuditStatus: 'pre_dispatch_outcome_failed' | 'dropped_fail_open' =
      this._scope.auditMode === 'best_effort' ? 'dropped_fail_open' : 'pre_dispatch_outcome_failed';
    let auditStatus: 'recorded' | 'pre_dispatch_outcome_failed' | 'dropped_fail_open' =
      failedAuditStatus;
    if (info.sink && !isDiscardingAuditSink(info.sink)) {
      try {
        const rec: AuditRecord = {
          auditId,
          attemptId,
          phase: 'outcome',
          traceId: info.traceId,
          moduleId,
          moduleVersion: null,
          versionSlot: null,
          registrationGeneration: null,
          callerId: info.callerId,
          identity: info.identity,
          idempotencyKey: info.idempotencyKey,
          canonicalArgsDigest: null,
          redactedInputs: null,
          redactedOutput: null,
          authVerdict: 'deny',
          authRuleId: safeAuditRuleId(`scope:${this._scope.entryId}`),
          authPhase: 'pre_execute',
          approvalStatus: 'not_required',
          approvalCorrelationId: null,
          executionState: 'not_executed',
          commitState: 'not_applicable',
          outcome: 'denied',
          errorCode: 'ACL_DENIED',
          durationMs: 0,
          monotonicMs: info.monotonicMs,
          wallUtcMs: info.wallUtcMs,
        };
        const ack = await info.sink.record(rec);
        if (ack?.acknowledged === true) {
          auditStatus = 'recorded';
        }
      } catch {
        auditStatus = failedAuditStatus;
      }
    }
    return resolveInvocationOutcome({
      invocationId,
      attemptId,
      traceId: info.traceId,
      idempotencyKey: info.idempotencyKey,
      auditId,
      executionState: 'not_executed',
      moduleOutcome: 'unknown',
      commitState: 'not_applicable',
      auditStatus,
      errorCode: 'ACL_DENIED',
      errorMessage,
    });
  }

  async invoke(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: unknown,
    versionHint?: string | null,
  ): Promise<unknown> {
    this._ensureOpen();
    if (this._executorEnforcesScope() || this._targetAllowedByScope(moduleId, versionHint)) {
      return this._executor.invoke(moduleId, inputs, context, versionHint);
    }
    return this._scopeDeniedOutcome(moduleId, context);
  }

  async call(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: unknown,
    versionHint?: string | null,
  ): Promise<Record<string, unknown>> {
    this._ensureOpen();
    if (this._executorEnforcesScope() || this._targetAllowedByScope(moduleId, versionHint)) {
      return this._executor.call(moduleId, inputs, context, versionHint);
    }
    const outcome = await this._scopeDeniedOutcome(moduleId, context);
    throw new ModuleError(
      'ACL_DENIED',
      `Target '${moduleId}' is outside entry scope '${this._scope.entryId}'`,
      {},
      undefined,
      outcome.traceId,
      false,
    );
  }

  /** Only a scope-bound executor can enforce the entry at lazy stream admission. */
  streamWithCompletion(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
  ): StreamExecution {
    this._ensureOpen();
    if (!(this._executor instanceof Executor) || !this._executorEnforcesScope()) {
      throw new AssemblyConfigError('Streaming requires an executor bound to this entry scope');
    }
    return this._executor.streamWithCompletion(moduleId, inputs, context, versionHint);
  }

  stream(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
  ): StreamExecution['chunks'] {
    return this.streamWithCompletion(moduleId, inputs, context, versionHint).chunks;
  }

  async close(): Promise<void> {
    this._closed = true;
  }
}
