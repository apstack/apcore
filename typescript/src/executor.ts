/**
 * Executor and related utilities for apcore.
 *
 * The public executor routes every invocation through Governed Assembly.
 */

import type { ApprovalHandler } from './approval.js';
import { isDiscardingAuditSink, type AuditFailurePolicy, type AuditSink } from './audit.js';
import { AllowAllAuthorizer, type Authorizer, safeCheckVisibility } from './authorizer.js';
import { CancelToken } from './cancel.js';
import {
  type CallableDefinition,
  type CapabilityAccessHint,
  CapabilityCursorStore,
  type CapabilityPage,
  type CapabilitySearchOptions,
  type CapabilitySearchProvider,
  type ModuleSummary,
  matchesCapability,
  normalizeCapabilitySearch,
} from './capability-discovery.js';
import type { Clock } from './clock.js';
import { Context } from './context.js';
import type { BoundDeclaration } from './declaration-invocation.js';
import type { EntryScope } from './entry.js';
import {
  ConfigError,
  ContextBindingError,
  ErrorCodes,
  InvalidInputError,
  ModuleError,
  ModuleNotFoundError,
} from './errors.js';
import { ExecutorSettings } from './executor-settings.js';
import {
  type GovernedConfig,
  type InputNormalizer,
  runGovernedCall,
  runGovernedPreflight,
  runGovernedStream,
  sanitizeErrorMessage,
} from './governed.js';
import type { ModuleAnnotations, PreflightCheckResult, PreflightResult } from './module.js';
import { createPreflightResult } from './module.js';
import { type Observer, ObserverRegistry, createObservationEvent } from './observer.js';
import type { GovernanceState, PipelineTrace, StrategyInfo } from './pipeline.js';
import { ExecutionPolicy } from './policy.js';
import { snapshotRegistryData } from './registry/metadata-pure.js';
import { MAX_MODULE_ID_LENGTH, MODULE_ID_PATTERN } from './registry/registry.js';
import type { Registry } from './registry/registry.js';
import type { ModuleDescriptor } from './registry/types.js';
import type { AdmissionGuard, OutcomeObserver, ResourceFactory, UnitOfWorkFactory } from './resources.js';
import { governanceUnion } from './schema/annotations.js';
import { sourceSchemaFor } from './schema/loader-pure.js';
import {
  StreamCompletionTracker,
  type StreamExecution,
  createStreamExecution,
} from './stream-completion.js';
import { isMergeRecord } from './utils/chunk-merge.js';
import {
  type RedactionReferenceContext,
  createRedactionReferenceContext,
  resolveLocalDynamicSchemaReference,
  resolveRedactionReference,
  schemaResourceUri,
} from './utils/redaction-references.js';
import { RedactionConfig, type RedactionRules } from './utils/redaction-rules.js';
import { uuidV4 as uuidv4 } from './utils/uuid.js';

export const REDACTED_VALUE: string = '***REDACTED***';

/**
 * @deprecated Nothing reads or writes this key any more. Spec v1.50.0 D-100
 * makes the first-class `Context.globalDeadline` field the storage for the
 * execution budget: `data` is caller-visible, caller-writable and shared by
 * reference with child contexts, so a budget kept there could not be read
 * back through the documented `Context.create` parameter and could not be
 * scoped to one call. Read `context.globalDeadline` (epoch seconds) instead.
 * The constant is retained only so the public export does not disappear
 * mid-major; it will be removed at 2.0.
 */
export const CTX_GLOBAL_DEADLINE = '_apcore.executor.global_deadline';

/** Well-known context.data keys used internally by the runtime. */

/**
 * Redact for the executor's input/output capture point.
 *
 * PROTOCOL_SPEC §10.6.1 "Where the rules apply": the union of §10.6's
 * `x-sensitive` rule and the two configured `obs.redaction.*` rules MUST hold
 * at BOTH log emission and this capture point, with the same rules at each.
 * Until `rules` existed this function had no parameter for them at all — the
 * signature was `(data, schemaDict)`, faithfully mirroring §10.6's published
 * algorithm — so an operator's `regex_patterns` entry redacted a bearer token
 * in the log line they were watching and stored it in the audit record they
 * were not (aiperceivable/apcore#120).
 *
 * `rules` omitted means the spec DEFAULTS, per requirement 3: "no
 * configuration" means the defaults, never no redaction. That is what this
 * function did before, so an unconfigured caller sees no change.
 */
export function redactSensitive(
  data: Record<string, unknown>,
  schemaDict: Record<string, unknown>,
  rules?: (Pick<RedactionRules, 'redact'> & Partial<Pick<RedactionRules, 'replacement'>>) | null,
): Record<string, unknown> {
  const redacted = (captureRedactableValue(data, new Set()) ?? {}) as Record<string, unknown>;
  const sourceSchema = sourceSchemaFor(schemaDict);
  const configured = rules ?? RedactionConfig.default();
  const replacement = configured.replacement ?? REDACTED_VALUE;
  redactFields(redacted, sourceSchema, createRedactionReferenceContext(sourceSchema), replacement, []);
  return configured.redact(redacted) as Record<string, unknown>;
}

/** Copy JSON-shaped data for capture without serializing opaque module values. */
function captureRedactableValue(value: unknown, active: Set<object>): unknown {
  if (value === null || typeof value === 'string' || typeof value === 'boolean') return value;
  if (typeof value === 'number') return Number.isFinite(value) ? value : null;
  if (typeof value !== 'object' || active.has(value)) return null;
  active.add(value);
  try {
    if (Array.isArray(value)) return value.map((item) => captureRedactableValue(item, active));
    if (value instanceof Date) return Date.prototype.toJSON.call(value);
    if (!isMergeRecord(value)) return null;
    const entries: [string, unknown][] = [];
    for (const [key, descriptor] of Object.entries(Object.getOwnPropertyDescriptors(value))) {
      if (!descriptor.enumerable) continue;
      const item = descriptor.value;
      if (item === undefined && Object.hasOwn(descriptor, 'value')) continue;
      entries.push([key, captureRedactableValue(item, active)]);
    }
    return Object.fromEntries(entries);
  } catch {
    return null;
  } finally {
    active.delete(value);
  }
}

const COMBINATORS = ['anyOf', 'oneOf', 'allOf'] as const;

/**
 * A schema and every `anyOf` / `oneOf` / `allOf` branch beneath it.
 *
 * The redaction walk does not decide which branch a value matched: a value is
 * sensitive when ANY schema describing it carries `x-sensitive`, and the
 * properties declared in any branch are fields of the object like those
 * declared directly (protocol-spec §10.6, A13, D-152). `Secret | None` puts the
 * marker in `anyOf[0]`, so a walk that read only the top level logged it.
 */
interface RedactionSchemaView {
  schema: Record<string, unknown>;
  scope: readonly string[];
}

function schemaVariants(
  schema: Record<string, unknown>,
  context: RedactionReferenceContext,
  outerScope: readonly string[],
): RedactionSchemaView[] {
  const variants: RedactionSchemaView[] = [];
  const pending = [{ schema, scope: outerScope }];
  const visited = new Map<object, Set<string>>();
  while (pending.length > 0) {
    const view = pending.pop();
    if (view === undefined) continue;
    const variant = view.schema;
    const resource = schemaResourceUri(context, variant);
    const scope = context.hasDynamicReferences && !view.scope.includes(resource)
      ? [...view.scope, resource]
      : view.scope;
    const key = JSON.stringify(scope);
    let visitedScopes = visited.get(variant);
    if (visitedScopes === undefined) {
      visitedScopes = new Set();
      visited.set(variant, visitedScopes);
    }
    if (visitedScopes.has(key)) continue;
    visitedScopes.add(key);
    variants.push({ schema: variant, scope });
    const reference = variant['$ref'];
    if (typeof reference === 'string') {
      const target = resolveRedactionReference(reference, context, variant);
      if (target !== undefined) pending.push({ schema: target, scope });
    }
    const dynamicReference = variant['$dynamicRef'];
    const dialect = context.dialects.get(variant);
    if (typeof dynamicReference === 'string' &&
        !(typeof dialect === 'string' && !dialect.includes('2020-12'))) {
      const target = resolveLocalDynamicSchemaReference(dynamicReference, context, variant, scope);
      if (isPlainObject(target)) pending.push({ schema: target, scope });
    }
    for (const keyword of COMBINATORS) {
      const branches = variant[keyword];
      if (!Array.isArray(branches)) continue;
      for (const branch of branches) {
        if (isPlainObject(branch)) pending.push({ schema: branch, scope });
      }
    }
  }
  return variants;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** Redact `value` as described by `schema`; returns the value to store. */
function redactBySchema(
  value: unknown,
  schema: Record<string, unknown>,
  context: RedactionReferenceContext,
  replacement: string,
  scope: readonly string[],
): unknown {
  if (value === null || value === undefined) return value;
  const variants = schemaVariants(schema, context, scope);
  if (variants.some((view) => view.schema['x-sensitive'] === true)) {
    return replacement;
  }

  if (Array.isArray(value)) {
    for (const view of variants) redactArrayBySchema(value, view.schema, context, replacement, view.scope);
    return value;
  }

  if (isPlainObject(value)) {
    redactFields(value, schema, context, replacement, scope);
  }
  return value;
}

function redactArrayBySchema(
  value: unknown[],
  schema: Record<string, unknown>,
  context: RedactionReferenceContext,
  replacement: string,
  scope: readonly string[],
): void {
  const dialect = context.dialects.get(schema) ?? context.rootSchema['$schema'];
  const legacyTuple =
    typeof dialect === 'string' &&
    (dialect.includes('/draft-07/') || dialect.includes('/2019-09/'));
  const tuple = legacyTuple && Array.isArray(schema['items']) ? schema['items'] : undefined;
  const prefix =
    !legacyTuple && Array.isArray(schema['prefixItems']) ? schema['prefixItems'] : undefined;
  for (let index = 0; index < value.length; index++) {
    const itemSchema = prefix
      ? (prefix[index] ?? schema['items'])
      : tuple
        ? (tuple[index] ?? schema['additionalItems'])
        : schema['items'];
    if (isPlainObject(itemSchema)) {
      value[index] = redactBySchema(value[index], itemSchema, context, replacement, scope);
    }
  }
}

function redactFields(
  data: Record<string, unknown>,
  schemaDict: Record<string, unknown>,
  context: RedactionReferenceContext,
  replacement: string,
  scope: readonly string[],
): void {
  for (const { schema: variant, scope: localScope } of schemaVariants(schemaDict, context, scope)) {
    const properties = variant['properties'];
    const patternProperties = variant['patternProperties'];
    const additionalProperties = variant['additionalProperties'];
    const matchedKeys = new Set<string>();
    if (isPlainObject(properties)) {
      for (const [fieldName, fieldSchema] of Object.entries(properties)) {
        if (!(fieldName in data) || !isPlainObject(fieldSchema)) continue;
        matchedKeys.add(fieldName);
        data[fieldName] = redactBySchema(data[fieldName], fieldSchema, context, replacement, localScope);
      }
    }
    if (isPlainObject(patternProperties)) {
      for (const [pattern, fieldSchema] of Object.entries(patternProperties)) {
        if (!isPlainObject(fieldSchema)) continue;
        let regex: RegExp;
        try {
          regex = new RegExp(pattern, 'u');
        } catch {
          continue;
        }
        for (const fieldName of Object.keys(data)) {
          if (!regex.test(fieldName)) continue;
          matchedKeys.add(fieldName);
          data[fieldName] = redactBySchema(data[fieldName], fieldSchema, context, replacement, localScope);
        }
      }
    }
    if (isPlainObject(additionalProperties)) {
      for (const fieldName of Object.keys(data)) {
        if (matchedKeys.has(fieldName)) continue;
        data[fieldName] = redactBySchema(data[fieldName], additionalProperties, context, replacement, localScope);
      }
    }
  }
}

export { deepMergeChunk } from './utils/chunk-merge.js';

/**
 * Bind the Executor to a Context, tolerating both the current public method
 * (`withExecutor`) and the deprecated alias (`_withExecutor`). This keeps the
 * Executor robust against foreign Context implementations (e.g. the duck-typed
 * BridgeContext in apcore-mcp-typescript) during the deprecation window, where
 * either name may be the only one present.
 */
function bindExecutorToCtx<C>(ctx: C, executor: unknown): C {
  const c = ctx as any;
  return (
    typeof c.withExecutor === 'function' ? c.withExecutor(executor) : c._withExecutor(executor)
  ) as C;
}

export interface ExecutionExtensions {
  readonly normalizers: readonly InputNormalizer[];
  readonly admissionGuards: readonly AdmissionGuard[];
  readonly resourceFactories: readonly ResourceFactory[];
  readonly unitOfWorkFactory: UnitOfWorkFactory | null;
  readonly outcomeObservers: readonly OutcomeObserver[];
}

export class Executor {
  private _registry: Registry;
  private readonly _settings: ExecutorSettings;
  private readonly _settingsProvider?: () => ExecutorSettings;
  private _capabilitySearchProvider: CapabilitySearchProvider | null = null;
  private readonly _capabilityCursors: CapabilityCursorStore;
  private readonly _coreObservers = new ObserverRegistry();
  private readonly _governedConfig: GovernedConfig;
  private readonly _activeAttempts = new Set<Promise<unknown>>();
  private _extensionsSealed = false;
  private _assemblyOutcomeObservers: readonly unknown[];

  constructor(options: {
    registry: Registry;
    settings?: Partial<ExecutorSettings> | null;
    settingsProvider?: () => ExecutorSettings;
    policy?: ExecutionPolicy | null;
    capabilitySearchProvider?: CapabilitySearchProvider | null;
    maxCallDepth?: number;
    maxModuleRepeat?: number;
    authorizer?: Authorizer | null;
    auditSink?: AuditSink | null;
    auditFailurePolicy?: AuditFailurePolicy;
    approvalHandler?: ApprovalHandler | null;
    clock?: Clock | null;
    normalizers?: readonly InputNormalizer[];
    localZeroConfig?: boolean;
    auditDisabled?: boolean;
    admissionGuards?: readonly unknown[];
    resourceFactories?: readonly unknown[];
    unitOfWorkFactory?: unknown;
    outcomeObservers?: readonly unknown[];
    approvalAuditCoordinator?: unknown;
    entryScope?: unknown;
  }) {
    if (
      ['acl', 'strategy', 'policyEvaluator', 'middlewares', 'governed'].some(
        (key) =>
          Reflect.get(options, key) != null &&
          !(key === 'governed' && Reflect.get(options, key) === true),
      )
    ) {
      throw new InvalidInputError(
        'Use Authorizer, ApprovalHandler, and typed extensions (normalizers, admissionGuards, resourceFactories, unitOfWorkFactory, outcomeObservers)',
      );
    }
    if (
      options.settingsProvider !== undefined &&
      (options.settings != null ||
        options.maxCallDepth !== undefined ||
        options.maxModuleRepeat !== undefined)
    ) {
      throw new InvalidInputError('A settings provider takes the place of static settings');
    }
    this._registry = options.registry;
    this._settingsProvider = options.settingsProvider;
    this._settings = new ExecutorSettings({
      ...options.settings,
      maxCallDepth: options.maxCallDepth ?? options.settings?.maxCallDepth,
      maxModuleRepeat: options.maxModuleRepeat ?? options.settings?.maxModuleRepeat,
    });
    const approvalHandler = options.approvalHandler ?? null;
    if (
      approvalHandler !== null &&
      (typeof approvalHandler.requestApproval !== 'function' ||
        typeof approvalHandler.verifyApproval !== 'function' ||
        typeof approvalHandler.consumeApproval !== 'function')
    ) {
      throw new InvalidInputError(
        'An ApprovalHandler implementing requestApproval, verifyApproval, and consumeApproval is required',
      );
    }
    if (isDiscardingAuditSink(options.auditSink)) {
      throw new ConfigError('Discarding audit sinks are rejected');
    }
    this._governedConfig = {
      authorizer: options.authorizer ?? null,
      auditSink: options.auditSink ?? null,
      auditFailurePolicy: options.auditFailurePolicy ?? 'fail_closed',
      approvalHandler,
      policy: options.policy ?? null,
      clock: options.clock ?? null,
      normalizers: [...(options.normalizers ?? [])],
      lastDiagnostic: null,
      localZeroConfig: Boolean(options.localZeroConfig),
      auditDisabled: Boolean(options.auditDisabled),
      admissionGuards: options.admissionGuards ? [...options.admissionGuards] : [],
      resourceFactories: options.resourceFactories ? [...options.resourceFactories] : [],
      unitOfWorkFactory: options.unitOfWorkFactory ?? null,
      outcomeObservers: options.outcomeObservers ? [...options.outcomeObservers] : [],
      approvalAuditCoordinator: options.approvalAuditCoordinator ?? null,
      entryScope: options.entryScope ?? null,
    };
    this._capabilityCursors = new CapabilityCursorStore(options.clock ?? undefined);
    this._assemblyOutcomeObservers = this._governedConfig.outcomeObservers ?? [];
    this.setCapabilitySearchProvider(options.capabilitySearchProvider ?? null);
  }

  listStrategies(): StrategyInfo[] {
    return [this.describePipeline()];
  }

  /** Describe the fixed governed strategy. */
  describePipeline(): StrategyInfo {
    const steps = [
      'context_creation',
      'module_lookup',
      'pre_execute_authorization',
      'input_normalization',
      'input_validation',
      'post_validation_authorization',
      'approval_verification',
      'dispatch_admission',
      'execute',
      'output_validation',
      'audit_outcome',
    ];
    return {
      name: 'governed',
      stepCount: steps.length,
      stepNames: steps,
      description: 'Fixed governed execution pipeline',
    };
  }

  private _moduleGovernanceAnnotations(moduleId: string): ModuleAnnotations | null {
    return governanceUnion(
      (this._registry.get(moduleId) as Record<string, unknown> | null)?.['annotations'],
      this._registry.getDeclaredAnnotations(moduleId),
    );
  }

  /**
   * Summarize currently callable public registrations without executing a module.
   * A continuation uses its original ordering and rechecks visibility on each page.
   */
  listCallable(
    context: Context | null = null,
    options: CapabilitySearchOptions = {},
  ): CapabilityPage {
    const filters = normalizeCapabilitySearch(options);
    const parent = (context ?? Context.create()).withExecutor(this);
    const provider = this._capabilitySearchProvider;
    const position =
      options.cursor == null
        ? { candidates: this._capabilityCandidates(parent, provider, filters), offset: 0 }
        : this._capabilityCursors.read(options.cursor, context, filters);
    const items: ModuleSummary[] = [];
    let nextCursor: string | null = null;
    for (let offset = position.offset; offset < position.candidates.length; offset++) {
      const summary = this._capabilitySummary(position.candidates[offset], parent);
      if (summary === null || !matchesCapability(summary, filters, provider === null)) continue;
      if (items.length === filters.limit) {
        nextCursor = this._capabilityCursors.issue(
          { candidates: position.candidates, offset },
          context,
          filters,
        );
        break;
      }
      items.push(summary);
    }
    return { items, nextCursor };
  }

  /** Return complete schemas for visible IDs, in first-seen request order. */
  getCallableDefinitions(
    moduleIds: readonly string[],
    context: Context | null = null,
  ): CallableDefinition[] {
    if (!Array.isArray(moduleIds) || moduleIds.some((id) => typeof id !== 'string')) {
      throw new InvalidInputError('Capability module IDs must be a list of strings');
    }
    const definitions: CallableDefinition[] = [];
    for (const moduleId of new Set(moduleIds)) {
      const definition = this.getCallableDefinition(moduleId, context);
      if (definition !== null) definitions.push(definition);
    }
    return definitions;
  }

  /** Return complete schemas for one live, visible registration. */
  getCallableDefinition(
    moduleId: string,
    context: Context | null = null,
    versionHint: string | null = null,
  ): CallableDefinition | null {
    const descriptor = this.getCallableDescriptor(moduleId, context, versionHint);
    if (descriptor === null) return null;
    const { version, inputSchema, outputSchema } = descriptor;
    return { moduleId, version, inputSchema, outputSchema };
  }

  /** Obtain the authorized live descriptor for a host's protocol projection. */
  getCallableDescriptor(
    moduleId: string,
    context: Context | null = null,
    versionHint: string | null = null,
  ): ModuleDescriptor | null {
    const parent = (context ?? Context.create()).withExecutor(this);
    const generation = this._registry.publicGeneration(moduleId);
    if (generation === null) return null;
    try {
      const { module, descriptor, handle } = this._registry.resolveSlotSnapshot(
        moduleId,
        versionHint,
      );
      if (
        descriptor === null ||
        descriptor.annotations?.discoverable === false ||
        !this._registry.isEnabled(moduleId, handle.versionSlot)
      )
        return null;
      const liveAnnotations = (module as Record<string, unknown>)['annotations'];
      const annotations = governanceUnion(liveAnnotations, descriptor.annotations);
      const visibleDescriptor = snapshotRegistryData({ ...descriptor, annotations });
      const visibility =
        this._governedConfig.authorizer === null && this._governedConfig.localZeroConfig
          ? {
              visible: true,
              accessHint: annotations?.requiresApproval
                ? ('requires_approval' as const)
                : ('allowed' as const),
            }
          : safeCheckVisibility(
              this._governedConfig.authorizer,
              moduleId,
              visibleDescriptor,
              parent.child(moduleId),
            );
      if (
        !visibility.visible ||
        visibility.accessHint === 'denied' ||
        this._registry.publicGeneration(moduleId) !== generation
      )
        return null;
      const current = this._registry.currentGenerationHandle(moduleId, versionHint);
      return current.versionSlot === handle.versionSlot && current.generation === handle.generation
        ? visibleDescriptor
        : null;
    } catch (error) {
      if (error instanceof ModuleNotFoundError) return null;
      throw error;
    }
  }

  private _capabilityCandidates(
    parent: Context,
    provider: CapabilitySearchProvider | null,
    filters: ReturnType<typeof normalizeCapabilitySearch>,
  ): string[] {
    const ids = this._registry.list();
    if (provider === null) return ids;
    const eligible = new Set(
      ids.filter((id) => {
        const summary = this._capabilitySummary(id, parent);
        return summary !== null && matchesCapability(summary, filters, false);
      }),
    );
    const ranked = provider.search(filters.query || undefined, [...eligible]);
    if (!Array.isArray(ranked))
      throw new InvalidInputError('Capability search must return a list of module IDs');
    return [...new Set(ranked)].filter((id) => eligible.has(id));
  }

  private _capabilitySummary(moduleId: string, parent: Context): ModuleSummary | null {
    const generation = this._registry.publicGeneration(moduleId);
    if (generation === null) return null;
    const descriptor = this._registry.getDefinition(moduleId);
    if (descriptor === null) return null;
    if (!this._registry.isEnabled(moduleId, descriptor.version)) return null;
    const liveMod = this._registry.get(moduleId) as Record<string, unknown> | null;
    const liveAnn = (liveMod?.['annotations'] as ModuleAnnotations | undefined) ?? null;
    const mergedAnn = governanceUnion(liveAnn, descriptor.annotations ?? null);
    const visDescriptor: ModuleDescriptor = { ...descriptor, annotations: mergedAnn };
    const vis =
      this._governedConfig.authorizer === null && this._governedConfig.localZeroConfig
        ? {
            visible: true,
            accessHint: mergedAnn?.requiresApproval
              ? ('requires_approval' as const)
              : ('allowed' as const),
          }
        : safeCheckVisibility(
            this._governedConfig.authorizer,
            moduleId,
            visDescriptor,
            parent.child(moduleId),
          );
    if (!vis.visible || vis.accessHint === 'denied') return null;
    let accessHint: CapabilityAccessHint =
      vis.accessHint === 'allowed' ||
      vis.accessHint === 'requires_approval' ||
      vis.accessHint === 'conditional'
        ? vis.accessHint
        : 'conditional';
    const needsApproval = this._effectiveRequiresApproval(moduleId, mergedAnn);
    if (needsApproval && accessHint === 'allowed') {
      accessHint = 'requires_approval';
    }
    if (this._registry.publicGeneration(moduleId) !== generation) return null;
    return {
      moduleId,
      version: descriptor.version,
      description: descriptor.description,
      tags: [...descriptor.tags],
      readonly: descriptor.annotations?.readonly === true,
      accessHint,
    };
  }

  /** Required approvals are always enforced by the executor. */
  ungatedApprovalModules(): string[] {
    return [];
  }

  /**
   * Return what is actually gating this executor (PROTOCOL_SPEC 6.6.5).
   *
   * A **pure read**: it never enforces, warns, throws or mutates. What to do
   * about an unprotected control surface belongs to the caller — a serve-time
   * adapter may warn or refuse, a test may assert, a health endpoint may
   * report. Putting the reaction here would make it unavoidable and
   * untestable.
   *
   * Computed from the currently installed governed providers and registrations.
   */
  private _effectiveRequiresApproval(moduleId: string, annotations?: ModuleAnnotations | null): boolean {
    const policy = this._governedConfig.policy ?? new ExecutionPolicy();
    return annotations?.requiresApproval === true || policy.resolve(moduleId, annotations ?? undefined).needsApproval;
  }

  governanceState(): GovernanceState {
    const allIds = this._registry.list({ visibility: ['public', 'hidden'] });
    const controlIds = allIds.filter((id) => id.startsWith('system.control.'));
    const readModulesRegistered = allIds.some(
      (id) =>
        id.startsWith('system.health.') ||
        id.startsWith('system.usage.') ||
        id.startsWith('system.manifest.'),
    );
    const allControlModulesRequireApproval =
      controlIds.length > 0 &&
      controlIds.every((id) => this._effectiveRequiresApproval(id, this._moduleGovernanceAnnotations(id)));
    const aclConfigured = this._governedConfig.authorizer !== null;
    const approvalHandlerConfigured = this._governedConfig.approvalHandler !== null;
    const unprotectedControlSurface =
      controlIds.length > 0 && !aclConfigured && !allControlModulesRequireApproval;
    return {
      controlModulesRegistered: controlIds.length > 0,
      readModulesRegistered,
      aclConfigured,
      builtinAclGateWired: true,
      approvalHandlerConfigured,
      builtinApprovalGateWired: true,
      policyStrict: true,
      allControlModulesRequireApproval,
      unprotectedControlSurface,
      governedAssembly: true,
    };
  }

  static fromRegistry(
    registry: Registry,
    options?: Omit<ConstructorParameters<typeof Executor>[0], 'registry'>,
  ): Executor {
    return new Executor({ ...options, registry });
  }

  get registry(): Registry {
    return this._registry;
  }

  /** Register a Core observer. */
  addObserver(observer: Observer): void {
    this._coreObservers.add(observer);
  }

  removeObserver(observer: Observer): boolean {
    return this._coreObservers.remove(observer);
  }

  /** Snapshot the typed extensions installed on this executor. */
  get executionExtensions(): ExecutionExtensions {
    const config = this._governedConfig;
    return Object.freeze({
      normalizers: Object.freeze([...config.normalizers]),
      admissionGuards: Object.freeze([...((config.admissionGuards ?? []) as readonly AdmissionGuard[])]),
      resourceFactories: Object.freeze([...((config.resourceFactories ?? []) as readonly ResourceFactory[])]),
      unitOfWorkFactory: (config.unitOfWorkFactory ?? null) as UnitOfWorkFactory | null,
      outcomeObservers: Object.freeze([...((config.outcomeObservers ?? []) as readonly OutcomeObserver[])]),
    });
  }

  /** Configure typed extensions during assembly, before the first invocation or preflight. */
  configureExecutionExtensions(options: Partial<ExecutionExtensions>): void {
    if (this._extensionsSealed) {
      throw new ModuleError(
        'CONFIG_INVALID',
        'Cannot change execution extensions after execution or binding has started',
        {},
        undefined,
        undefined,
        false,
      );
    }
    const config = this._governedConfig;
    if (options.normalizers !== undefined) config.normalizers = [...options.normalizers];
    if (options.admissionGuards !== undefined) config.admissionGuards = [...options.admissionGuards];
    if (options.resourceFactories !== undefined) config.resourceFactories = [...options.resourceFactories];
    if (options.unitOfWorkFactory !== undefined) config.unitOfWorkFactory = options.unitOfWorkFactory;
    if (options.outcomeObservers !== undefined) {
      const attached = (config.outcomeObservers ?? []).filter(
        (observer) => !this._assemblyOutcomeObservers.includes(observer),
      );
      this._assemblyOutcomeObservers = [...options.outcomeObservers];
      config.outcomeObservers = [...this._assemblyOutcomeObservers, ...attached];
    }
  }

  /** Freeze the extension assembly before publishing a host entry. */
  sealExecutionExtensions(): void {
    this._extensionsSealed = true;
  }

  /** Whether this executor enforces exactly this entry scope. */
  isBoundToEntryScope(scope: EntryScope): boolean {
    return this._governedConfig.entryScope === scope;
  }

  /** Attach a read-only Step 11 OutcomeObserver (isolated; cannot mutate outputs). */
  addOutcomeObserver(observer: { observe(redactedOutcome: unknown): void }): Executor {
    if (!observer || typeof observer.observe !== 'function') {
      throw new InvalidInputError('OutcomeObserver must implement observe(redactedOutcome)');
    }
    const existing = this._governedConfig.outcomeObservers ?? [];
    this._governedConfig.outcomeObservers = [...existing, observer];
    return this;
  }

  removeOutcomeObserver(observer: unknown): boolean {
    const existing = this._governedConfig.outcomeObservers ?? [];
    const idx = existing.indexOf(observer);
    if (idx < 0) return false;
    this._governedConfig.outcomeObservers = [...existing.slice(0, idx), ...existing.slice(idx + 1)];
    return true;
  }

  setPolicy(policy: ExecutionPolicy | null): void {
    this._governedConfig.policy = policy;
  }

  /** Install or clear the optional capability ranking extension. */
  setCapabilitySearchProvider(provider: CapabilitySearchProvider | null): void {
    if (provider !== null && typeof provider.search !== 'function') {
      throw new TypeError('A capability search provider must provide a search method');
    }
    this._capabilitySearchProvider = provider;
    this._capabilityCursors.clear();
  }

  async call(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
  ): Promise<Record<string, unknown>> {
    const [output] = await this._callWithTrace(moduleId, inputs, context, versionHint);
    return output;
  }

  /** @internal Execute a typed handle over the ordinary pipeline using its original registration. */
  async callDeclaration(
    moduleId: string,
    declaration: BoundDeclaration,
    inputs: Record<string, unknown>,
    context?: Context | null,
    versionHint?: string | null,
  ): Promise<Record<string, unknown>> {
    const [output] = await this._callWithTrace(moduleId, inputs, context, versionHint, declaration);
    return output;
  }

  /** Whether this executor is configured in 0.35 Governed Assembly Mode. */
  get isGoverned(): boolean {
    return true;
  }

  /** Whether this assembly satisfies 0.35 remote governance invariants. */
  get remoteGovernanceReady(): boolean {
    const cfg = this._governedConfig;
    if (cfg.localZeroConfig) return false;
    const scope = cfg.entryScope as
      | { remote?: boolean; mode?: string; auditMode?: string }
      | null
      | undefined;
    if (scope && !scope.remote) return false;
    const authorizer = cfg.authorizer;
    if (authorizer === null || authorizer instanceof AllowAllAuthorizer) return false;
    if (cfg.auditDisabled) return false;
    if (cfg.auditSink === null || cfg.auditSink.discardsRecords === true) return false;
    if (cfg.auditFailurePolicy !== 'fail_closed') {
      const isPublicBestEffort = scope?.mode === 'public' && scope?.auditMode === 'best_effort';
      if (!isPublicBestEffort) return false;
    }
    return true;
  }

  /** Bind the unified three-method ApprovalHandler once during host assembly. */
  bindApprovalHandler(handler: ApprovalHandler): void {
    const config = this._governedConfig;
    if (
      typeof handler?.requestApproval !== 'function' ||
      typeof handler.verifyApproval !== 'function' ||
      typeof handler.consumeApproval !== 'function'
    ) {
      throw new InvalidInputError(
        'An ApprovalHandler implementing requestApproval, verifyApproval, and consumeApproval is required',
      );
    }
    if (config.approvalHandler !== null) {
      throw new InvalidInputError('The supplied Core executor already has an approval handler');
    }
    config.approvalHandler = handler;
  }

  /** @internal Access the governed assembly configuration (including last diagnostic). */
  get governedConfig(): GovernedConfig {
    return this._governedConfig;
  }

  private _settingsForInvocation(): ExecutorSettings {
    const settings = this._settingsProvider?.();
    return settings === undefined ? this._settings : new ExecutorSettings(settings);
  }

  get activeAttemptsCount(): number {
    return this._activeAttempts.size;
  }

  async waitForActiveAttempts(): Promise<void> {
    while (this._activeAttempts.size > 0) {
      await Promise.allSettled([...this._activeAttempts]);
    }
  }

  private async _callWithTrace(
    moduleId: string,
    inputs: Record<string, unknown> | null | undefined,
    context: Context | null | undefined,
    versionHint: string | null | undefined,
    declaration?: BoundDeclaration,
  ): Promise<[Record<string, unknown>, PipelineTrace]> {
    this.sealExecutionExtensions();
    try {
      this._validateModuleId(moduleId);
    } catch (err) {
      this._coreObservers.notify(
        createObservationEvent('executor.call_failed', moduleId, {
          errorCode: err instanceof ModuleError ? err.code : null,
          traceId: context?.traceId ?? null,
        }),
      );
      throw err;
    }
    let ctx = context ?? Context.create();
    ctx = bindExecutorToCtx(ctx, this);
    const settings = this._settingsForInvocation();
    const trace: PipelineTrace = {
      moduleId,
      strategyName: 'governed',
      steps: [],
      totalDurationMs: 0,
      success: false,
    };
    const attemptPromise = runGovernedCall({
      registry: this._registry,
      config: this._governedConfig,
      redactFn: (data, schema) => redactSensitive(data, schema ?? {}, settings.auditRedaction),
      moduleId,
      inputs,
      context: ctx,
      versionHint,
      declaration,
      trace,
      ...settings,
    });
    const tracked = attemptPromise.then(
      () => undefined,
      () => undefined,
    );
    this._activeAttempts.add(tracked);
    void tracked.finally(() => {
      this._activeAttempts.delete(tracked);
    });
    let output: Record<string, unknown>;
    try {
      output = await attemptPromise;
    } catch (err) {
      this._coreObservers.notify(
        createObservationEvent('executor.call_failed', moduleId, {
          errorCode: err instanceof ModuleError ? err.code : null,
          traceId: ctx.traceId,
        }),
      );
      throw err;
    }
    this._coreObservers.notify(
      createObservationEvent('executor.call_completed', moduleId, {
        traceId: ctx.traceId,
      }),
    );
    return [output, trace];
  }

  async invoke<T = Record<string, unknown>>(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
    options?: { invocationId?: string },
  ): Promise<import('./outcome.js').InvocationOutcome<T>> {
    const { resolveInvocationOutcome } = await import('./outcome.js');
    const invocationId = options?.invocationId ?? `inv-${uuidv4()}`;
    const attemptId = `att-${uuidv4()}`;
    const baseCtx = context ?? Context.create();
    const captured = baseCtx.withAuditDiagnosticCapture();
    const auditDisabled = Boolean(this._governedConfig.auditDisabled);
    const hasUow = Boolean(this._governedConfig.unitOfWorkFactory);
    const defaultPreCommit = hasUow ? ('not_started' as const) : ('not_applicable' as const);
    try {
      const output = await this.call(moduleId, inputs, captured.context, versionHint);
      const facts = captured.settledFacts();
      const diag = captured.diagnostic();
      const auditStatus = auditDisabled
        ? 'disabled'
        : facts
          ? facts.auditStatus
          : diag?.auditStatus === 'dropped_fail_open'
            ? 'dropped_fail_open'
            : 'recorded';
      return resolveInvocationOutcome<T>({
        invocationId,
        attemptId: facts?.attemptId ?? diag?.attemptId ?? attemptId,
        traceId: captured.context.traceId,
        idempotencyKey: captured.context._idempotencyKeyForInvocation(),
        auditId: auditDisabled ? null : (facts?.auditId ?? diag?.auditId ?? `aud-${uuidv4()}`),
        executionState: 'executed',
        moduleOutcome: 'ok',
        commitState: facts?.commitState ?? diag?.commitState ?? 'not_applicable',
        auditStatus,
        output: output as T,
      });
    } catch (err) {
      const facts = captured.settledFacts();
      const diag = captured.diagnostic();
      const modErr = err instanceof ModuleError ? err : null;
      const errCode = modErr?.code ?? 'GENERAL_INTERNAL_ERROR';
      const errMsg = err instanceof Error ? err.message : String(err);
      const details = (modErr?.details ?? {}) as Record<string, unknown>;
      let execState: 'not_executed' | 'executed' | 'unknown';
      let modOut: 'ok' | 'error' | 'cancelled' | 'unknown';
      let commitSt: 'not_applicable' | 'not_started' | 'committed' | 'rolled_back' | 'unknown';
      let auditStatus: import('./audit.js').AuditStatus;
      let auditId: string | null;
      let settledAttemptId: string;
      let modErrCode: string | null;
      if (facts) {
        execState = facts.executionState;
        modOut = facts.moduleOutcome;
        commitSt = facts.commitState ?? defaultPreCommit;
        auditStatus = auditDisabled ? 'disabled' : facts.auditStatus;
        if (
          !auditDisabled &&
          auditStatus === 'pre_dispatch_outcome_failed' &&
          this._governedConfig.auditFailurePolicy === 'fail_open'
        ) {
          auditStatus = 'dropped_fail_open';
        }
        auditId = auditDisabled ? null : (facts.auditId ?? `aud-${uuidv4()}`);
        settledAttemptId = facts.attemptId;
        modErrCode = facts.moduleErrorCode;
      } else {
        execState =
          diag?.executionState ??
          (details['execution_state'] as 'not_executed' | 'executed' | 'unknown' | undefined) ??
          (!auditDisabled && (errCode === 'MODULE_TIMEOUT' || errCode === 'EXECUTION_CANCELLED')
            ? 'unknown'
            : 'not_executed');
        modOut =
          diag?.moduleOutcome ??
          (details['module_outcome'] as 'ok' | 'error' | 'cancelled' | 'unknown' | undefined) ??
          (errCode === 'EXECUTION_CANCELLED' ? 'cancelled' : 'unknown');
        commitSt =
          diag?.commitState ??
          (details['commit_state'] as
            | 'not_applicable'
            | 'not_started'
            | 'committed'
            | 'rolled_back'
            | 'unknown'
            | undefined) ??
          defaultPreCommit;
        auditStatus = auditDisabled
          ? 'disabled'
          : (diag?.auditStatus ??
            (details['audit_status'] as import('./audit.js').AuditStatus | undefined) ??
            (errCode === 'AUDIT_RESERVATION_FAILED'
              ? 'reservation_failed'
              : errCode === 'AUDIT_POST_COMMIT_FAILED'
                ? 'post_commit_failed'
                : this._governedConfig.auditFailurePolicy === 'fail_open'
                  ? 'dropped_fail_open'
                  : 'pre_dispatch_outcome_failed'));
        auditId = auditDisabled
          ? null
          : (diag?.auditId ??
            (typeof details['audit_id'] === 'string' ? details['audit_id'] : `aud-${uuidv4()}`));
        settledAttemptId =
          diag?.attemptId ??
          (typeof details['attempt_id'] === 'string' ? details['attempt_id'] : attemptId);
        modErrCode =
          diag?.moduleErrorCode ??
          (typeof details['module_error_code'] === 'string'
            ? details['module_error_code']
            : modOut === 'error'
              ? errCode
              : null);
      }
      const approval =
        errCode === 'APPROVAL_PENDING'
          ? {
              status: 'pending' as const,
              approvalCorrelationId:
                facts?.approvalCorrelationId ??
                (typeof details['approval_correlation_id'] === 'string'
                  ? details['approval_correlation_id']
                  : null),
            }
          : undefined;
      const extraDiagnostics =
        typeof details['underlying_error_code'] === 'string'
          ? [Object.freeze({ underlying_error_code: details['underlying_error_code'] })]
          : undefined;
      return resolveInvocationOutcome<T>({
        invocationId,
        attemptId: settledAttemptId,
        traceId: captured.context.traceId,
        idempotencyKey: captured.context._idempotencyKeyForInvocation(),
        auditId,
        executionState: execState,
        moduleOutcome: modOut,
        commitState: commitSt,
        auditStatus,
        moduleErrorCode: modErrCode,
        errorCode: errCode,
        errorMessage: sanitizeErrorMessage(errCode, errMsg),
        approval,
        transientRetryable: modErr?.retryable === true,
        pendingAuditActivationFailed: details['activation_pending_reconcile'] === true,
        diagnostics: extraDiagnostics,
      });
    }
  }

  /**
   * Alias for call(). Provided for compatibility with MCP bridge packages
   * that may call callAsync() by convention.
   */
  async callAsync(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
  ): Promise<Record<string, unknown>> {
    return this.call(moduleId, inputs, context, versionHint);
  }

  /** Execute a module and return its governed execution summary. */
  async callWithTrace(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    options?: { strategy?: never } | null,
    versionHint?: string | null,
  ): Promise<[Record<string, unknown>, PipelineTrace]> {
    if (options?.strategy != null)
      throw new InvalidInputError('Governed Assembly uses a fixed execution pipeline');
    return this._callWithTrace(moduleId, inputs, context, versionHint);
  }

  /**
   * Authorize and admit a governed stream before polling its producer.
   * A unary module yields its validated, audited result as one chunk.
   */
  async *stream(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
  ): AsyncGenerator<Record<string, unknown>> {
    yield* this._stream(moduleId, inputs, context, versionHint);
  }

  /** Open a lazy, single-invocation stream and its independent completion receipt. */
  streamWithCompletion(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
  ): StreamExecution {
    const parent = context ?? Context.create();
    const token = new CancelToken(parent.cancelToken);
    const tracker = new StreamCompletionTracker();
    const chunks = this._stream(
      moduleId,
      inputs,
      parent._withCancellationScope(token),
      versionHint,
      tracker,
    );
    return createStreamExecution(chunks, token, moduleId, tracker);
  }

  private async *_stream(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
    tracker?: StreamCompletionTracker,
  ): AsyncGenerator<Record<string, unknown>> {
    this.sealExecutionExtensions();
    let resolveAttempt!: () => void;
    const attempt = new Promise<void>((resolve) => {
      resolveAttempt = resolve;
    });
    this._activeAttempts.add(attempt);
    try {
      try {
        this._validateModuleId(moduleId);
      } catch (err) {
        this._coreObservers.notify(
          createObservationEvent('executor.call_failed', moduleId, {
            errorCode: err instanceof ModuleError ? err.code : null,
            traceId: context?.traceId ?? null,
          }),
        );
        throw err;
      }
      let ctx = context ?? Context.create();
      ctx = bindExecutorToCtx(ctx, this);
      const settings = this._settingsForInvocation();
      yield* runGovernedStream({
        registry: this._registry,
        config: this._governedConfig,
        redactFn: (data, schema) => redactSensitive(data, schema ?? {}, settings.auditRedaction),
        moduleId,
        inputs,
        context: ctx,
        versionHint,
        ...settings,
        mergeDepthCap: settings.maxStreamMergeDepth,
        observation: tracker,
      });
    } finally {
      resolveAttempt();
      this._activeAttempts.delete(attempt);
    }
  }

  /**
   * Run authorization and validation without dispatching or consuming approval.
   */
  async validate(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
  ): Promise<PreflightResult> {
    return this._validate(moduleId, inputs, context, undefined, versionHint);
  }

  /** @internal Preflight a typed handle against its original registration. */
  validateDeclaration(
    moduleId: string,
    declaration: BoundDeclaration,
    inputs: Record<string, unknown>,
    context?: Context | null,
  ): Promise<PreflightResult> {
    return this._validate(moduleId, inputs, context, declaration);
  }

  private async _validate(
    moduleId: string,
    inputs: Record<string, unknown> | null | undefined,
    context: Context | null | undefined,
    declaration?: BoundDeclaration,
    versionHint?: string | null,
  ): Promise<PreflightResult> {
    this.sealExecutionExtensions();
    const checks: PreflightCheckResult[] = [];

    // Check 0: module_id format (before pipeline)
    try {
      this._validateModuleId(moduleId);
      checks.push({ check: 'module_id', passed: true });
    } catch (e) {
      checks.push({
        check: 'module_id',
        passed: false,
        error: (e as InvalidInputError).toJSON(),
      });
      return createPreflightResult(checks);
    }
    let validateCtx = context ?? Context.create();
    try {
      validateCtx = bindExecutorToCtx(validateCtx, this);
    } catch (e) {
      if (e instanceof ContextBindingError) {
        checks.push({
          check: 'executor_binding',
          passed: false,
          error: { code: e.code, message: e.message },
        });
        return createPreflightResult(checks);
      }
      throw e;
    }
    const settings = this._settingsForInvocation();
    return runGovernedPreflight({
      registry: this._registry,
      config: this._governedConfig,
      redactFn: (data, schema) => redactSensitive(data, schema ?? {}, settings.auditRedaction),
      moduleId,
      inputs,
      context: validateCtx,
      versionHint,
      declaration,
      ...settings,
    });
  }

  /** Validate module_id format at public entry points. */
  private _validateModuleId(moduleId: string): void {
    if (!moduleId || !MODULE_ID_PATTERN.test(moduleId)) {
      throw new InvalidInputError(
        `Invalid module ID: '${moduleId}'. Must match pattern: ${MODULE_ID_PATTERN.source}`,
        undefined,
        ErrorCodes.INVALID_MODULE_ID,
      );
    }
    // The length bound is part of this entry guard, not only of the registry:
    // core-executor.md "Contract: Executor.call" requires empty / over-length /
    // malformed IDs to be rejected *before* the PipelineContext is constructed.
    // Enforcing it in the registry alone let a 300-character well-formed ID
    // build a context and come back as MODULE_NOT_FOUND (spec v1.49.0, D-75).
    if (moduleId.length > MAX_MODULE_ID_LENGTH) {
      throw new InvalidInputError(
        `Module ID exceeds maximum length of ${MAX_MODULE_ID_LENGTH}: ${moduleId.length}`,
        undefined,
        ErrorCodes.INVALID_MODULE_ID,
      );
    }
  }
}
