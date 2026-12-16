/**
 * Central module registry for discovering, registering, and querying modules.
 */

import { Kind } from '@sinclair/typebox';
import type { Context } from '../context.js';
import type { CancelReason, CancelToken } from '../cancel.js';
import { type Clock, SystemClock } from '../clock.js';
import { uuidV4 } from '../utils/uuid.js';
import {
  DuplicateModuleIdError,
  ErrorCodes,
  InvalidInputError,
  ModuleError,
  ModuleNotFoundError,
  ModuleReloadConflictError,
  StreamingInterfaceError,
} from '../errors.js';
import {
  type DrainAbortReason,
  type DrainContext,
  LifecycleCallbacks,
  LifecycleCompletion,
  lifecycleError,
  LifecycleProgress,
  type LifecycleOperation,
  type ModuleLifecycleProgress,
  type ShutdownOptions,
  type UnregisterOptions,
  validateLifecycleOptions,
} from '../lifecycle.js';
import { createObservationEvent, type Observer, ObserverRegistry } from '../observer.js';
import { isStreamingModule } from '../streaming.js';
import type { Module, ModuleAnnotations, ModuleExample } from '../module.js';
import { mergeModuleMetadata, parseDependencies, snapshotRegistryData } from './metadata-pure.js';
import { governanceUnion } from '../schema/annotations.js';
import { jsonSchemaToTypeBox, sortedKeysStringify, sourceSchemaFor } from '../schema/loader-pure.js';
import { getSchema } from './schema-query.js';
import { toStrictSchema } from '../schema/strict.js';
import type { DependencyInfo, ModuleDescriptor, OutputDeclaration } from './types.js';
import { detectIdConflicts, validateModule } from './validation.js';
import { matchesVersionHint } from './version.js';

/** @internal Opt-in policy for one generation. */
export interface ManagedDrainPolicy {
  readonly timeoutMs: number;
  readonly action: 'continue_waiting' | 'abort_reload' | 'cancel_then_force';
  readonly cancelGraceMs?: number;
}

interface DrainOptions {
  readonly owner: LifecycleProgress;
  readonly callbackOwner: object;
  readonly module: Module;
  readonly progress: ModuleLifecycleProgress;
  readonly policy: ManagedDrainPolicy;
  readonly activeCount: () => number;
  readonly idle: Promise<unknown>;
  readonly cancelExecutions: () => void;
  readonly reportTimeout: (activeCount: number) => void;
}

/** @internal Stop or wait for exactly the executions retained by one removal. */
export async function runManagedDrain(options: DrainOptions): Promise<{ forced: boolean; abort?: DrainAbortReason }> {
  const { owner, callbackOwner, module, progress, policy, activeCount, idle } = options;
  const deadline = performance.now() + policy.timeoutMs;
  const signal = new AbortController();
  const decision = new LifecycleCompletion();
  const isReload = owner.report.kind === 'reload';
  const canAdvance = (): boolean => progress.activeHook === undefined &&
    ((isReload && progress.error !== undefined) || activeCount() === 0);
  const wakeIfReady = (): void => { if (canAdvance()) decision.settle(); };
  const context: DrainContext = {
    operationId: owner.report.operationId, moduleId: progress.moduleId,
    reasonKind: owner.report.kind === 'unregister_many' ? 'unregister' : owner.report.kind, signal: signal.signal,
    remainingMs: () => Math.max(0, Math.floor(deadline - performance.now())),
  };
  void idle.then(wakeIfReady);
  const hook = invokeDrainHook(module, context, progress, owner.callbacks, [callbackOwner, owner], wakeIfReady);
  wakeIfReady();
  await decision.wait(Math.max(0, Math.ceil(deadline - performance.now())));

  // Resolve simultaneous failure/deadline observations as drain_error.
  if (isReload && progress.error) return { forced: false, abort: 'drain_error' };
  if (canAdvance()) return { forced: false };

  progress.drainTimedOut = true;
  options.reportTimeout(activeCount());
  if (progress.activeHook === 'on_drain') signal.abort();
  if (policy.action === 'abort_reload') {
    await hook;
    return { forced: false, abort: 'drain_timeout' };
  }
  if (policy.action === 'cancel_then_force') {
    const grace = new LifecycleCompletion();
    void idle.then(() => grace.settle());
    options.cancelExecutions();
    await Promise.all([hook, grace.wait(policy.cancelGraceMs ?? 1_000)]);
    return { forced: activeCount() > 0 };
  }
  await decision.wait();
  return isReload && progress.error ? { forced: false, abort: 'drain_error' } : { forced: false };
}

function invokeDrainHook(
  module: Module,
  context: DrainContext,
  progress: ModuleLifecycleProgress,
  callbacks: LifecycleCallbacks,
  owners: readonly object[],
  onSettle: () => void,
): void | Promise<void> {
  const finish = (): void => { delete progress.activeHook; onSettle(); };
  const fail = (error: unknown): void => {
    progress.error = lifecycleError(error, 'draining');
    finish();
  };
  try {
    const hook = module.onDrain;
    if (typeof hook !== 'function') return;
    progress.activeHook = 'on_drain';
    const work = callbacks.run(owners, () => hook.call(module, context));
    if (work !== undefined) return Promise.resolve(work).then(finish, fail);
    finish();
  } catch (error) {
    fail(error);
  }
}

/** Capture data properties without invoking getters or serialization hooks. */
function snapshotOutputSchema(value: unknown, visiting = new Set<object>()): unknown {
  if (value === null || typeof value === 'string' || typeof value === 'boolean' ||
      (typeof value === 'number' && Number.isFinite(value))) return value;
  if (typeof value !== 'object' || visiting.has(value)) {
    throw new TypeError('Expected an acyclic output schema JSON value');
  }
  visiting.add(value);
  const prototype: unknown = Object.getPrototypeOf(value);
  const array = Array.isArray(value);
  if (array ? prototype !== Array.prototype : prototype !== Object.prototype && prototype !== null) {
    throw new TypeError('Expected plain output schema data');
  }
  const descriptors = Object.getOwnPropertyDescriptors(value);
  const entries = Object.entries(descriptors).filter(([name]) => !array || name !== 'length');
  if (array && (entries.length !== descriptors['length']?.value ||
      entries.some(([name], index) => name !== String(index)))) {
    throw new TypeError('Expected a dense output schema array');
  }
  const fields = entries.map(([key, descriptor]) => {
    if (!descriptor.enumerable || !Object.hasOwn(descriptor, 'value')) {
      throw new TypeError('Expected output schema data properties');
    }
    return [key, snapshotOutputSchema(descriptor.value, visiting)] as const;
  });
  visiting.delete(value);
  return array ? fields.map(([, item]) => item) : Object.fromEntries(fields);
}

function outputSchemaDigest(schema: Record<string, unknown>): string {
  return sortedKeysStringify(snapshotOutputSchema(schema));
}

/** @internal Registration state used to compensate for a failed reload. */
export interface RegistrationSnapshot {
  readonly overrides?: Record<string, unknown>;
  readonly moduleId: string;
  readonly module: unknown;
  readonly metadata: Record<string, unknown>;
  readonly sourceFile: string | undefined;
  readonly generation: ExecutionGeneration;
}

export interface RegistryOptions {
  lifecycleCallbacks?: LifecycleCallbacks;
  /** Explicit namespace identifier used for 9-field approval bindings. */
  registryNamespace?: string | null;
}

/**
 * Slot-qualified immutable registration handle (0.35 Core Contracts §2.3).
 */
export interface GenerationHandle {
  readonly moduleId: string;
  readonly versionSlot: string;
  readonly generation: number;
}

/**
 * Exclusive reload ownership token for a single (moduleId, versionSlot) (0.35 Core Contracts §2.3).
 */
export interface SlotReloadReservation {
  readonly handle: GenerationHandle;
  readonly reservationId: string;
}

export interface GenerationLease {
  readonly handle: GenerationHandle;
  release(): void;
}

interface ExecutionGeneration {
  readonly discoveryToken: object;
  references: number;
  readonly drainWaiters: Set<() => void>;
  executions?: Map<CancelToken, number>;
}

interface ModuleRemoval {
  readonly generation: ExecutionGeneration;
  readonly completion: Promise<boolean>;
  readonly module: unknown;
  readonly sourceFile: string | undefined;
  readonly progress: ModuleLifecycleProgress;
  readonly setDrainDeadline?: (timeoutMs: number) => void;
}

interface RemovalOptions {
  readonly forceAfterMs?: number;
  readonly managed?: ManagedDrainPolicy;
  readonly progress?: ModuleLifecycleProgress;
  readonly owner?: LifecycleProgress;
  readonly context?: Context | null;
  readonly beforeUnload?: (module: unknown) => void | Promise<void>;
}

interface RegistryShutdown {
  readonly lifecycle: LifecycleProgress;
  readonly completion: Promise<void>;
  readonly timeoutMs: number;
  readonly force: boolean;
  readonly policy?: ManagedDrainPolicy;
  readonly rows: ReadonlyMap<ExecutionGeneration, ModuleLifecycleProgress>;
}

type BeforePublish = (moduleId: string, module: unknown) => void | Promise<void>;

/** Registry events emitted for changes to published registrations. */
export const REGISTRY_EVENTS = Object.freeze({
  REGISTER: "register",
  UNREGISTER: "unregister",
} as const);

/**
 * Valid module ID pattern. Only lowercase letters, digits, underscores, and dots.
 * Hyphens are prohibited to ensure bijective MCP/OpenAI tool name normalization.
 */
export const MODULE_ID_PATTERN = /^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$/;

/**
 * Maximum allowed length for a module ID.
 *
 * Per PROTOCOL_SPEC §2.7 EBNF constraint #1. 192 is filesystem-safe
 * (192 + ".binding.yaml".length = 205 < 255-byte filename limit on
 * ext4/xfs/NTFS/APFS/btrfs) and accommodates Java/.NET deep-namespace
 * FQN-derived IDs. Bumped from 128 in spec 1.6.0-draft (2026-04-08).
 */
export const MAX_MODULE_ID_LENGTH = 192;

/**
 * Reserved words that cannot appear as the first segment of a module ID.
 */
export const RESERVED_WORDS = new Set(['system', 'internal', 'core', 'apcore', 'plugin', 'schema', 'acl']);

/**
 * Namespace prefix reserved for programmatically-registered modules
 * synthesized at runtime (protocol-spec §2.5.1). IDs in this namespace MUST
 * be registered through {@link Registry.register} only — the filesystem
 * discoverer rejects matching IDs because the namespace has no
 * directory-rooted source of truth, and {@link Registry.registerInternal}
 * rejects them too so the audit-trail provenance distinction between
 * framework-emitted (`system.*`) and caller-emitted (`ephemeral.*`)
 * modules stays clean.
 *
 * The trailing dot is required so module IDs whose first segment merely
 * *starts with* `ephemeral` (e.g. `ephemerals`) are not falsely classified.
 */
export const EPHEMERAL_NAMESPACE_PREFIX = 'ephemeral.';

/** Return true when `moduleId` belongs to the reserved `ephemeral.*` namespace. */
export function isEphemeralModuleId(moduleId: string): boolean {
  return moduleId === 'ephemeral' || moduleId.startsWith(EPHEMERAL_NAMESPACE_PREFIX);
}

/**
 * Validate a module ID against PROTOCOL_SPEC §2.7 in canonical order.
 *
 * Order: empty → pattern → length → reserved (first-segment).
 * Duplicate detection is the caller's responsibility (it requires registry
 * state).
 *
 * When `allowReserved` is true the first-segment reserved word check is
 * skipped — used by `Registry.registerInternal` so sys modules can use the
 * `system.*` prefix. All other validations (empty, pattern, length) still
 * apply.
 *
 * Aligned with `apcore-python._validate_module_id` and
 * `apcore::registry::registry::validate_module_id`.
 *
 * @internal
 */
/** @internal Validate an identifier before publishing a registration. */
export function validateModuleId(moduleId: string, allowReserved: boolean): void {
  // 1. empty check (message byte-aligned with apcore-python and apcore-rust)
  if (!moduleId || typeof moduleId !== 'string') {
    throw new InvalidInputError(
      'module_id must be a non-empty string',
      undefined,
      ErrorCodes.INVALID_MODULE_ID,
    );
  }

  // 2. EBNF pattern check (message byte-aligned with apcore-python and apcore-rust:
  // single quotes around the offending ID; bare regex source without /…/ delimiters)
  if (!MODULE_ID_PATTERN.test(moduleId)) {
    throw new InvalidInputError(
      `Invalid module ID: '${moduleId}'. Must match pattern: ${MODULE_ID_PATTERN.source} (lowercase, digits, underscores, dots only; no hyphens)`,
      undefined,
      ErrorCodes.INVALID_MODULE_ID,
    );
  }

  // 3. length check
  if (moduleId.length > MAX_MODULE_ID_LENGTH) {
    throw new InvalidInputError(
      `Module ID exceeds maximum length of ${MAX_MODULE_ID_LENGTH}: ${moduleId.length}`,
      undefined,
      ErrorCodes.INVALID_MODULE_ID,
    );
  }

  // 4. reserved word first-segment check (skipped for registerInternal)
  if (!allowReserved) {
    const firstSegment = moduleId.split('.')[0];
    if (RESERVED_WORDS.has(firstSegment)) {
      throw new InvalidInputError(
        `Module ID contains reserved word: '${firstSegment}'`,
        undefined,
        ErrorCodes.INVALID_MODULE_ID,
      );
    }
  }
}

/**
 * Interface for custom module validation.
 */
export interface ModuleValidator {
  validate(module: unknown): string[] | Promise<string[]>;
}

/** Registry event callback for a published module. */
type EventCallback = (moduleId: string, module: unknown) => void;

/** First non-empty `dependencies` list among the merged views. */
function _pickDependencies(meta: Record<string, unknown>): Array<Record<string, unknown>> {
  const top = meta['dependencies'];
  if (Array.isArray(top) && top.length > 0) return top as Array<Record<string, unknown>>;
  const nested = (meta['metadata'] as Record<string, unknown> | undefined)?.['dependencies'];
  if (Array.isArray(nested) && nested.length > 0) return nested as Array<Record<string, unknown>>;
  return [];
}

export class Registry {
  private _modules: Map<string, unknown> = new Map();
  private _moduleMeta: Map<string, Record<string, unknown>> = new Map();
  private _callbacks: Map<string, EventCallback[]> = new Map([
    [REGISTRY_EVENTS.REGISTER, []],
    [REGISTRY_EVENTS.UNREGISTER, []],
  ]);
  private _lowercaseMap: Map<string, string> = new Map();
  private _schemaCache: Map<string, Record<string, unknown>> = new Map();
  private _customValidator: ModuleValidator | null = null;

  /**
   * `<moduleId>@<version>@<canonical x-deprecation>` keys already warned about
   * by {@link _warnModuleDeprecated}. `getDefinition` is a read that callers
   * make repeatedly, so the notice is emitted once per module version per
   * registry rather than once per call — apcore-python routes its warning
   * through `logger.warning`, which a host filters by level; `console.warn`
   * has no such control.
   *
   * The NOTICE is part of the key (D-89, spec v1.59.0), and the key is never
   * cleared on `unregister`. Keying on `<moduleId>@<version>` alone made this
   * SDK swallow a genuinely new or changed deprecation block on a
   * re-registered module. The replacement's notice was silently deduped against the
   * one it replaced. Clearing on unregister is the other wrong answer: it
   * re-warns for every deprecated module on every hot reload, which is the
   * traffic-proportional spam D-89 exists to prevent.
   */
  private _deprecationWarned: Set<string> = new Set();

  // Safe hot-reload state (F09 / Algorithm A21)
  private readonly _sourceFiles = new Map<string, string>();
  private readonly _executionGenerations = new Map<string, ExecutionGeneration>();
  private readonly _manualReferences = new Map<string, Map<ExecutionGeneration, number>>();
  private readonly _removals = new Map<string, Set<ModuleRemoval>>();
  private _draining: Set<string> = new Set();
  private _shutdown: RegistryShutdown | undefined;

  /**
   * In-flight async registrations: modules whose async onLoad has not yet
   * resolved. Keys in this map are NOT visible via get()/has() until the
   * promise resolves and the module is committed to _modules.
   * This enforces deferred-publish for async onLoad (issue #65).
   */
  private _inFlight: Map<string, Promise<void>> = new Map();

  private readonly _coreObservers = new ObserverRegistry();

  /** @internal Used by components that share this registry's lifecycle. */
  readonly lifecycleCallbacks: LifecycleCallbacks;
  /** Namespace identifier used for 9-field approval bindings. */
  readonly registryNamespace: string;

  // 0.35 slot-qualified generation / reload / enable-disable state
  private readonly _versionSlots = new Map<string, Map<string, unknown>>();
  // Keep host overrides separate from the old module defaults across replacements.
  private readonly _slotOverrides = new Map<string, Record<string, unknown>>();
  private readonly _versionSlotMeta = new Map<string, Map<string, Record<string, unknown>>>();
  private readonly _slotGenerations = new Map<string, number>();
  private readonly _slotDisabled = new Set<string>();
  private readonly _slotReservations = new Map<string, SlotReloadReservation>();
  private readonly _ownedReloads = new Set<Promise<void>>();
  private readonly _slotClosedAdmissions = new Set<string>();
  private readonly _genLeases = new Map<string, number>();
  private readonly _genTokens = new Map<string, Set<CancelToken>>();
  private readonly _genCommitTokens = new Map<string, Set<CancelToken>>();
  private readonly _genDrainWaiters = new Map<string, Set<() => void>>();

  constructor(options?: RegistryOptions) {
    this.lifecycleCallbacks = options?.lifecycleCallbacks ?? new LifecycleCallbacks();
    this.registryNamespace = options?.registryNamespace ?? `reg-${uuidV4().replace(/-/g, '').slice(0, 12)}`;
  }

  setValidator(validator: ModuleValidator): void {
    this._customValidator = validator;
  }

  /**
   * Register a module.
   *
   * Validation order (PROTOCOL_SPEC §2.7, aligned with apcore-python and
   * apcore-rust): empty → pattern → length → reserved (per-segment) →
   * duplicate.
   *
   * The optional `version` and `metadata` parameters mirror apcore-python's
   * `Registry.register(module_id, module, version=None, metadata=None)` for
   * cross-language signature parity (sync finding A-001). Multi-version
   * coexistence is not yet implemented in this SDK — when supplied, both
   * fields are merged into the module's metadata so callers can read them
   * back via `getDefinition()` and `list({tags})`. See PROTOCOL_SPEC §5.4.
   *
   * Returns a Promise that resolves once `onLoad` (if any) completes and the
   * module is fully visible. For modules without `onLoad` or with a sync
   * `onLoad`, the module is visible immediately (before the promise resolves)
   * so existing sync callers that do not `await` continue to work.
   *
   * All sync validation errors (invalid ID, duplicate, streaming mismatch,
   * sync onLoad failure) are thrown synchronously for backward compatibility
   * with callers that use `expect(() => register(...)).toThrow(...)` patterns.
   */
  register(
    moduleId: string,
    module: unknown,
    version?: string | null,
    metadata?: Record<string, unknown> | null,
    options?: { context?: Context | null },
  ): Promise<void> {
    this._assertOpen();
    // 1. ID validation (always sync — throws synchronously for backward compat)
    validateModuleId(moduleId, false);

    // ephemeral.* registrations only land via this programmatic path —
    // host discovery rejects matching IDs upstream. When invoked here protocol-spec
    // §2.5.1 recommends `requires_approval=true` so a human gates execution of
    // agent-synthesized code; we soft-warn but never refuse.
    const ephemeral = isEphemeralModuleId(moduleId);
    if (ephemeral) {
      this._warnIfMissingApproval(moduleId, module, metadata);
    }

    // 2. Module-structure validation (sync — preserves .toThrow() compat).
    // Runs BEFORE duplicate detection: registry-system.md "Side Effects
    // (ordered)" puts "validate module_id and module structure" at step 2 and
    // the duplicate check at step 3, and apcore-python validates the streaming
    // signature before entering the lock. With the order inverted, a module
    // declaring `streaming: true` without `stream()` reported
    // DuplicateModuleIdError in TypeScript where Python and Rust report
    // StreamingInterfaceError.
    this._assertModuleStructure(moduleId, module);

    // 3. Custom validator (may be async).
    //
    // Runs BEFORE duplicate detection, matching apcore-python
    // (registry.py:1305) and apcore-rust (registry.rs:1094). With the order
    // inverted, `setValidator(v)` rejecting a module and then
    // `register(existingId, module)` reported DuplicateModuleIdError here
    // where Python reported InvalidInputError and Rust ModuleLoadError —
    // three codes for one call — and a stateful validator was invoked on
    // Python/Rust but skipped here.
    //
    // The duplicate check below stays SYNCHRONOUS for the no-validator and
    // sync-validator cases, which is what the `.toThrow()` callers depend on.
    // Only an async validator defers it into the returned Promise, and that
    // path already deferred everything after it (including onLoad failures),
    // so no caller that throws synchronously today stops doing so.
    if (this._customValidator !== null) {
      const result = this._customValidator.validate(module);
      if (result instanceof Promise) {
        return result.then((errors) => {
          if (errors.length > 0) {
            throw new InvalidInputError(`Custom validator rejected module '${moduleId}': ${errors.join('; ')}`);
          }
          this._assertNoIdConflict(moduleId);
          return this._registerWithOnLoad(moduleId, module, version, metadata, options, ephemeral);
        });
      }
      if (result.length > 0) {
        throw new InvalidInputError(`Custom validator rejected module '${moduleId}': ${result.join('; ')}`);
      }
    }

    // 4. Duplicate detection (sync — preserves backward compat with `.toThrow()` tests)
    this._assertNoIdConflict(moduleId);

    return this._registerWithOnLoad(moduleId, module, version, metadata, options, ephemeral);
  }

  /** Register modules in input order, retaining the successful prefix if a registration fails. */
  async registerMany(entries: Iterable<readonly [string, unknown]>): Promise<void> {
    for (const [moduleId, module] of entries) {
      await this.register(moduleId, module);
    }
  }

  /**
   * Algorithm A03 conflict detection for the public `register()` path.
   *
   * Extracted so the sync and async-validator branches run the identical
   * check: the duplicate set is `_modules ∪ _inFlight` (the reservation rule),
   * and a `duplicate_id` conflict is reported as DuplicateModuleIdError while
   * every other error-severity conflict is InvalidInputError.
   */
  private _assertNoIdConflict(
    moduleId: string,
    reservedWords: ReadonlySet<string> = RESERVED_WORDS,
  ): void {
    const conflict = detectIdConflicts(
      moduleId,
      new Set([...this._modules.keys(), ...this._inFlight.keys()]),
      reservedWords,
      this._lowercaseMap,
    );
    if (conflict === null) return;
    if (conflict.severity === 'error') {
      if (conflict.type === 'duplicate_id') {
        throw new DuplicateModuleIdError(moduleId);
      }
      throw new InvalidInputError(conflict.message);
    }
    console.warn(`[apcore:registry] ID conflict: ${conflict.message}`);
  }

  /**
   * Core registration logic after all sync validation has passed.
   * Handles both sync and async onLoad with deferred-publish for async.
   *
   * For sync or absent onLoad: module becomes visible immediately, returns
   * a resolved Promise (backward-compatible sync usage continues to work).
   * For async onLoad: module is tracked in _inFlight and hidden from get()/has()
   * until onLoad resolves; then committed to _modules and made visible.
   */
  private _registerWithOnLoad(
    moduleId: string,
    module: unknown,
    version?: string | null,
    metadata?: Record<string, unknown> | null,
    options?: {
      context?: Context | null;
      sourceFile?: string;
      throwSyncLoadFailure?: boolean;
      mergedMetadata?: Record<string, unknown>;
      beforePublish?: BeforePublish;
    },
    ephemeral?: boolean,
  ): Promise<void> {
    this._assertOpen();
    for (const removal of this._removals.get(moduleId) ?? []) {
      if (removal.module === module && removal.progress.phase !== 'done') throw new DuplicateModuleIdError(moduleId);
    }
    const overrides = snapshotRegistryData({ ...(metadata ?? {}) });
    if (version != null) overrides['version'] = version;
    const mod = module as Record<string, unknown>;
    const merged = options?.mergedMetadata ?? mergeModuleMetadata(mod, overrides);

    const onLoad = mod['onLoad'];
    const assertPublicationOpen = (): void => {
      if (this._shutdown?.force === false) this._assertOpen();
    };
    const failLoad = (error: unknown): void => {
      this._inFlight.delete(moduleId);
      this._emitModuleLoadFailed(moduleId, error);
    };
    const commit = (): void => {
      assertPublicationOpen();
      this._inFlight.delete(moduleId);
      this._modules.set(moduleId, module);
      this._executionGenerations.set(moduleId, {
        discoveryToken: Object.freeze({}), references: 0, drainWaiters: new Set(),
      });
      this._moduleMeta.set(moduleId, merged);
      const slotVersion = String(merged['version'] ?? '1.0.0');
      let slots = this._versionSlots.get(moduleId);
      if (!slots) {
        slots = new Map();
        this._versionSlots.set(moduleId, slots);
      }
      slots.set(slotVersion, module);
      const slotKey = this._slotKey(moduleId, slotVersion);
      this._slotOverrides.set(slotKey, snapshotRegistryData(overrides));
      // Advance generation monotonically on every publication (including re-registration after unregister).
      this._slotGenerations.set(slotKey, (this._slotGenerations.get(slotKey) ?? 0) + 1);
      this._lowercaseMap.set(moduleId.toLowerCase(), moduleId);
      if (options?.sourceFile !== undefined) this._sourceFiles.set(moduleId, options.sourceFile);
      this._triggerEvent(REGISTRY_EVENTS.REGISTER, moduleId, module, options?.context);
    };
    const failPublication = (error: unknown): never | Promise<void> => {
      const fail = (): never => {
        failLoad(error);
        throw error;
      };
      const cleanup = typeof onLoad === 'function'
        ? this.lifecycleCallbacks.run([this], () => this._runOnUnload(moduleId, module)) : undefined;
      if (cleanup === undefined) return fail();
      const failedPublication = cleanup.then(fail);
      this._inFlight.set(moduleId, failedPublication);
      return failedPublication;
    };
    const publish = (): void | Promise<void> => {
      try {
        assertPublicationOpen();
        if (options?.beforePublish) {
          if (!this._inFlight.has(moduleId)) this._inFlight.set(moduleId, Promise.resolve());
          const before = this.lifecycleCallbacks.run([this], () => options.beforePublish!(moduleId, module));
          if (before !== undefined) {
            const publication = Promise.resolve(before).then(commit).catch(failPublication);
            this._inFlight.set(moduleId, publication);
            return publication;
          }
        }
        commit();
      } catch (error) {
        return failPublication(error);
      }
    };

    if (typeof onLoad === 'function') {
      this._inFlight.set(moduleId, Promise.resolve());
      try {
        const result: unknown = this.lifecycleCallbacks.run([this], () => onLoad.call(module));
        if (result != null && typeof (result as PromiseLike<unknown>).then === 'function') {
          const promise = Promise.resolve(result).then(publish, (error: unknown) => {
            failLoad(error);
            throw error;
          });
          this._inFlight.set(moduleId, promise);
          void promise.catch(() => {});
          return promise;
        }
      } catch (error) {
        failLoad(error);
        if (options?.throwSyncLoadFailure) throw error;
        const rejected = Promise.reject(error);
        void rejected.catch(() => {});
        return rejected;
      }
    }

    return publish() ?? Promise.resolve();
  }

  /**
   * Remove a registration immediately. If executions are still active, cleanup
   * waits for them to finish. Use safeUnregister to await cleanup.
   */
  unregister(moduleId: string, options?: { context?: Context | null }): boolean {
    if (this._shutdown?.force === false) return false;
    const generation = this._executionGenerations.get(moduleId);
    if (generation === undefined) return false;
    this._startRemoval(moduleId, generation, { context: options?.context });
    return true;
  }

  /** Drain and unregister modules in input order, returning the outcome for each ID. */
  async unregisterMany(moduleIds: Iterable<string>, timeoutMs: number = 5000): Promise<boolean[]> {
    const outcomes: boolean[] = [];
    for (const moduleId of moduleIds) {
      outcomes.push(await this.safeUnregister(moduleId, timeoutMs));
    }
    return outcomes;
  }

  /** Start an ordered batch that waits for each owned generation to finish. */
  startUnregisterMany(moduleIds: Iterable<string>, options: UnregisterOptions = {}): LifecycleOperation {
    validateLifecycleOptions(options, 'operationTimeoutMs');
    this._assertOpen();
    if (typeof moduleIds === 'string' || moduleIds == null || typeof moduleIds[Symbol.iterator] !== 'function') {
      throw new InvalidInputError('moduleIds must be an iterable of module IDs');
    }
    const ids = Array.from(moduleIds);
    for (const id of ids) validateModuleId(id, true);
    this._assertOpen();
    const generations = ids.map(id => this._executionGenerations.get(id) ?? this._latestRemoval(id)?.generation);
    const rows = ids.map((moduleId): ModuleLifecycleProgress => ({ moduleId, phase: 'pending' }));
    const lifecycle = new LifecycleProgress('unregister_many', rows, [], this.lifecycleCallbacks);
    const { drainTimeoutMs = 5_000, operationTimeoutMs, onDrainTimeout = 'continue_waiting', cancelGraceMs } = options;
    const policy: ManagedDrainPolicy = { timeoutMs: drainTimeoutMs, action: onDrainTimeout, cancelGraceMs };
    const deadline = operationTimeoutMs === undefined ? Infinity : performance.now() + operationTimeoutMs;
    if (rows.length === 0) lifecycle.finish();
    else void lifecycle.run(() => this._runUnregisterBatch(lifecycle, generations, policy, deadline));
    return lifecycle.operation;
  }

  private async _runUnregisterBatch(
    lifecycle: LifecycleProgress,
    generations: readonly (ExecutionGeneration | undefined)[],
    policy: ManagedDrainPolicy,
    deadline: number,
  ): Promise<void> {
    for (const [index, row] of lifecycle.report.modules.entries()) {
      const remaining = deadline - performance.now();
      if (remaining <= 0) {
        lifecycle.report.stopReason = 'operation_deadline';
        row.phase = 'done';
        row.outcome = 'not_started';
        continue;
      }
      const generation = generations[index];
      const id = row.moduleId;
      if (generation && generation === this._executionGenerations.get(id) && !this._shutdown) {
        await this._startRemoval(id, generation, {
          managed: { ...policy, timeoutMs: Math.min(policy.timeoutMs, Math.ceil(remaining)) }, progress: row, owner: lifecycle,
        }).completion;
      } else {
        row.phase = 'done';
        row.outcome = generation && (generation === this._executionGenerations.get(id) ||
          Array.from(this._removals.get(id) ?? []).some(removal => removal.generation === generation))
          ? 'already_removing' : 'absent';
      }
    }
  }

  private _detach(moduleId: string): unknown {
    const module = this._modules.get(moduleId);
    this._modules.delete(moduleId);
    this._versionSlots.delete(moduleId);
    this._versionSlotMeta.delete(moduleId);
    this._moduleMeta.delete(moduleId);
    this._sourceFiles.delete(moduleId);
    this._schemaCache.delete(moduleId);
    this._lowercaseMap.delete(moduleId.toLowerCase());

    this._draining.delete(moduleId);
    this._executionGenerations.delete(moduleId);
    // Advance all slot generations for moduleId and cancel in-flight commit tokens so
    // no stale Step 8 admission can lease or dispatch a removed registration.
    const prefix = `${moduleId}@`;
    for (const key of [...this._slotGenerations.keys()]) {
      if (key.startsWith(prefix)) {
        this._slotOverrides.delete(key);
        this._slotGenerations.set(key, (this._slotGenerations.get(key) ?? 0) + 1);
      }
    }
    for (const [hKey, ctokens] of [...this._genCommitTokens.entries()]) {
      if (hKey.startsWith(prefix)) {
        this._genCommitTokens.delete(hKey);
        for (const tok of ctokens) {
          tok.cancel('host_shutdown');
        }
      }
    }
    return module;
  }

  private _notifyUnregister(moduleId: string, module: unknown, context?: Context | null): void {
    this._triggerEvent(REGISTRY_EVENTS.UNREGISTER, moduleId, module, context);
  }

  private _runOnUnload(moduleId: string, module: unknown, onError?: (error: unknown) => void): Promise<void> | undefined {
    const warnUnloadFailure = (error: unknown): void => {
      console.warn(`[apcore:registry] onUnload failed for ${moduleId}:`, error);
      onError?.(error);
    };
    try {
      const onUnload = (module as Record<string, unknown>)['onUnload'];
      if (typeof onUnload === 'function') {
        const result: unknown = onUnload.call(module);
        if (result != null && typeof (result as PromiseLike<unknown>).then === 'function') {
          return Promise.resolve(result).then(() => undefined, warnUnloadFailure);
        }
      }
    } catch (error) {
      warnUnloadFailure(error);
    }
    return undefined;
  }

  /**
   * Look up a registered module by ID.
   *
   * @param moduleId - Module identifier (must be non-empty).
   * @param versionHint - Deprecated semver range. This SDK returns the
   *   single registered module and warns once per module when a hint is supplied (D-126).
   */
  get(moduleId: string, versionHint?: string | null): unknown | null {
    if (moduleId === '') {
      throw new ModuleNotFoundError('');
    }
    this._warnIgnoredVersionHint('get', moduleId, versionHint);
    // In-flight modules are not yet visible — spec #65: module MUST NOT be
    // observable via get() until onLoad completes. Cross-SDK canonical
    // behaviour (Python/Rust, A-D-002) is to return null for an in-flight id,
    // matching this SDK's own well-formed-unregistered → null contract and
    // getDefinition()'s null return for the same case (asymmetry removed).
    if (this._inFlight.has(moduleId)) {
      return null;
    }
    return this._modules.get(moduleId) ?? null;
  }

  private _warnIgnoredVersionHint(
    method: 'get' | 'getDefinition',
    moduleId: string,
    versionHint?: string | null,
  ): void {
    if (versionHint == null || versionHint === '') return;
    const key = `version-hint:${moduleId}`;
    // D-89 sets one warning per module per registry, shared by both lookup APIs.
    if (this._deprecationWarned.has(key)) return;
    this._deprecationWarned.add(key);
    console.warn(
      `[apcore:registry] ${method}('${moduleId}', '${versionHint}'): the version hint is ` +
      `ignored by this SDK and will be removed at 2.0 (spec D-126). ` +
      `Multi-version coexistence (spec §5.4) is optional and not implemented here, ` +
      `so the single registered module is returned regardless of the hint. ` +
      `Drop the argument, or use apcore-python if you need version resolution.`,
    );
  }

  has(moduleId: string): boolean {
    // In-flight modules are not visible (same invariant as get())
    if (this._inFlight.has(moduleId)) return false;
    return this._modules.has(moduleId);
  }

  /**
   * Return sorted list of registered module IDs, optionally filtered by
   * `prefix` / `tags`.
   *
   * Modules whose `ModuleAnnotations.discoverable === false` are excluded
   * by default per PROTOCOL_SPEC §4.4 (protocol-spec §2.5.1). Pass
   * `includeHidden: true` to enumerate every registered module — useful
   * for introspection tools, debug consoles, and tests.
   */
  /**
   * Return sorted list of unique registered module IDs, optionally filtered.
   *
   * @param options.tags When supplied, only modules carrying *all* of the given tags are returned.
   * @param options.prefix When supplied, only IDs starting with the prefix are returned.
   * @param options.visibility Filter by module visibility. Supported: `['public', 'hidden']`.
   *                           Defaults to `['public']` (protocol-spec §4.4 `discoverable`).
   * @param options.includeHidden Deprecated. Use `visibility: ['public', 'hidden']` instead.
   */
  list(options?: {
    tags?: string[];
    prefix?: string;
    visibility?: string[];
    includeHidden?: boolean;
  }): string[] {
    let ids = [...this._modules.keys()];

    // protocol-spec §4.4 `discoverable`: the visibility list takes precedence over the
    // deprecated includeHidden bool.
    const vis = options?.visibility ?? (options?.includeHidden === true ? ['public', 'hidden'] : ['public']);
    const showPublic = vis.includes('public');
    const showHidden = vis.includes('hidden');

    ids = ids.filter((id) => {
      const isDisc = this._isDiscoverable(id);
      return (isDisc && showPublic) || (!isDisc && showHidden);
    });

    if (options?.prefix != null) {
      ids = ids.filter((id) => id.startsWith(options.prefix!));
    }

    if (options?.tags != null) {
      const tagSet = new Set(options.tags);
      ids = ids.filter((id) => {
        const mod = this._modules.get(id) as Record<string, unknown>;
        const modTags = new Set((mod['tags'] as string[]) ?? []);
        const metaTags = (this._moduleMeta.get(id) ?? {})['tags'];
        if (Array.isArray(metaTags)) {
          for (const t of metaTags) modTags.add(t as string);
        }
        for (const t of tagSet) {
          if (!modTags.has(t)) return false;
        }
        return true;
      });
    }

    return ids.sort();
  }

  /**
   * Iterate `[moduleId, module]` pairs. Hides modules annotated
   * `discoverable: false` by default; pass `includeHidden: true` to walk
   * every registered module.
   */
  iter(options?: { includeHidden?: boolean }): IterableIterator<[string, unknown]> {
    if (options?.includeHidden === true) {
      return this._modules.entries();
    }
    const visible: Array<[string, unknown]> = [];
    for (const [id, mod] of this._modules.entries()) {
      if (this._isDiscoverable(id)) visible.push([id, mod]);
    }
    return visible[Symbol.iterator]();
  }

  /** Total number of registered modules (includes `discoverable: false`). */
  get count(): number {
    return this._modules.size;
  }

  /**
   * Sorted list of registered module IDs (excludes
   * `ModuleAnnotations.discoverable === false` modules). Use
   * {@link list} with `includeHidden: true` when the full set is required.
   */
  get moduleIds(): string[] {
    return [...this._modules.keys()]
      .filter((id) => this._isDiscoverable(id))
      .sort();
  }

  /**
   * Return false when the module's annotations declare
   * `discoverable: false`. Anything else (including missing annotations)
   * keeps the module visible — the default `true` preserves backward
   * compatibility.
   *
   * Resolution order matches `mergeModuleMetadata`:
   * 1. The merged `annotations` slot in `_moduleMeta` (which already
   *    accounts for YAML > code precedence).
   * 2. The module instance's `annotations` attribute (covers paths that
   *    bypassed the merge, e.g. `registerInternal`).
   */
  private _isDiscoverable(moduleId: string): boolean {
    const meta = this._moduleMeta.get(moduleId);
    if (meta != null) {
      const ann = meta['annotations'];
      if (ann != null) {
        const dv = this._readDiscoverable(ann);
        if (dv === false) return false;
        if (dv === true) return true;
      }
    }
    const mod = this._modules.get(moduleId);
    if (mod == null) return true;
    const ann = (mod as Record<string, unknown>)['annotations'];
    if (ann == null) return true;
    return this._readDiscoverable(ann) !== false;
  }

  private _readDiscoverable(ann: unknown): boolean | undefined {
    if (ann == null) return undefined;
    if (typeof ann === 'object') {
      // Accept both ModuleAnnotations instances and YAML-style dicts.
      const rec = ann as Record<string, unknown>;
      const v = rec['discoverable'];
      if (v === true || v === false) return v;
    }
    return undefined;
  }

  /**
   * Return the merged metadata stored for a module, or `{}` when the module is
   * unknown. Mirrors apcore-python `Registry.get_module_metadata`.
   *
   * This is the post-registration view of `mergeModuleMetadata` — the only
   * public surface carrying fields `ModuleDescriptor` does not model, notably
   * `dependencies`, which `ReloadModule` reads to order a bulk reload.
   * A shallow copy is returned so callers cannot mutate registry state.
   */
  getModuleMetadata(moduleId: string): Record<string, unknown> {
    return { ...(this._moduleMeta.get(moduleId) ?? {}) };
  }

  /**
   * Return the merged (descriptor) annotations for a module, or `null`.
   *
   * The SECOND governance source PROTOCOL_SPEC §7.4 (D-96) unions with the live
   * module instance. It is not a duplicate of the instance's own `annotations`:
   * `mergeModuleMetadata` folds a `*_meta.yaml` / `metadata` declaration into
   * this slot with YAML > code precedence, so an operator can declare
   * governance HERE that the instance never carries.
   *
   * Reading it is what closes a bypass: before this existed, a metadata source
   * declaring `requires_approval: true` reached `getDefinition()` and the
   * manifest, and reached no gate — the module executed ungated with an
   * approval handler configured.
   *
   * Cheap by design: one map read, because the approval gate consults it on
   * every call. Callers union it with the instance's annotations via
   * `governanceUnion`; they MUST NOT use it alone, since the merge's
   * YAML > code precedence would let a metadata `false` cancel a module that
   * asks to be gated.
   */
  getDeclaredAnnotations(moduleId: string): ModuleAnnotations | null {
    const meta = this._moduleMeta.get(moduleId);
    if (meta === undefined) return null;
    return (meta['annotations'] as ModuleAnnotations | null) ?? null;
  }

  /** @internal Read the generation eligible for public discovery without acquiring it. */
  publicGeneration(moduleId: string): object | null {
    if (this._shutdown || this._inFlight.has(moduleId) || this._draining.has(moduleId) ||
        !this._isDiscoverable(moduleId)) return null;
    return this._executionGenerations.get(moduleId)?.discoveryToken ?? null;
  }

  /** Capture an output schema bound to its current published registration. */
  captureOutputDeclaration(moduleId: string): OutputDeclaration | null {
    const generation = this.publicGeneration(moduleId);
    const module = this._modules.get(moduleId) as Record<string, unknown> | undefined;
    if (generation === null || !module) return null;

    const read = () => {
      if (this.publicGeneration(moduleId) !== generation) return null;
      const schema = module['outputSchema'] as Record<string, unknown> | undefined;
      if (schema == null || typeof schema !== 'object' || Array.isArray(schema)) return null;
      const annotations = module['annotations'] as ModuleAnnotations | null | undefined;
      return {
        schema,
        source: sourceSchemaFor(schema),
        streaming: typeof module['stream'] === 'function' || annotations?.streaming === true ||
          this.getDeclaredAnnotations(moduleId)?.streaming === true,
      };
    };
    try {
      const captured = read();
      if (captured === null || this.publicGeneration(moduleId) !== generation) return null;
      const schema = snapshotOutputSchema(captured.source) as Record<string, unknown>;
      const sourceDigest = sortedKeysStringify(schema);
      // Core may lazily compile a JSON declaration during its first call.
      // Accept that exact representation, including its preserved annotations.
      const expectedCompiled = outputSchemaDigest(Kind in captured.source
        ? captured.source : jsonSchemaToTypeBox(captured.source));
      if (Kind in captured.schema && outputSchemaDigest(captured.schema) !== expectedCompiled) return null;
      return {
        schema,
        streaming: captured.streaming,
        isCurrent: () => {
          try {
            const current = read();
            return current !== null && current.streaming === captured.streaming &&
              outputSchemaDigest(current.source) === sourceDigest &&
              (!(Kind in current.schema) || outputSchemaDigest(current.schema) === expectedCompiled) &&
              this.publicGeneration(moduleId) === generation;
          } catch {
            return false;
          }
        },
      };
    } catch {
      return null;
    }
  }

  /** Return the module descriptor with detached schemas and metadata records. */
  getDefinition(moduleId: string, versionHint?: string | null): ModuleDescriptor | null {
    // Keep the same invalid-ID error as the instance lookup.
    if (moduleId === '') {
      throw new ModuleNotFoundError('');
    }
    this._warnIgnoredVersionHint('getDefinition', moduleId, versionHint);
    return this._definition(moduleId, true);
  }

  /** @internal Build a detached descriptor for a generation authorized by the executor. */
  publicDefinition(moduleId: string, generation: object): ModuleDescriptor | null {
    if (this.publicGeneration(moduleId) !== generation) return null;
    const definition = this._definition(moduleId, false);
    return this.publicGeneration(moduleId) === generation ? definition : null;
  }

  private _definition(moduleId: string, warnDeprecated: boolean): ModuleDescriptor | null {
    const module = this._modules.get(moduleId);
    if (module == null) return null;
    // INVARIANT: every registration site (`register`, `registerInternal`,
    // explicit registration) populates `_moduleMeta` via `mergeModuleMetadata`,
    // so `meta` always contains the full set of canonical keys including
    // an `annotations` slot. Read fields directly from it. The schemas
    // come straight from the module instance because they are not part
    // of the merged metadata payload.
    const meta = this._moduleMeta.get(moduleId) ?? {};
    const mod = module as Record<string, unknown>;
    const effectiveMetadata = (meta['metadata'] as Record<string, unknown>) ?? {};
    const version = (meta['version'] as string) ?? '1.0.0';

    // `sunsetDate` is derived from the `x-deprecation` extension block, which
    // is where a module declares it — `mergeModuleMetadata` never writes a
    // top-level `sunsetDate` key, so reading one returned null for every
    // module ever registered and no deprecation notice was ever emitted.
    // Mirrors apcore-python `Registry.get_definition` /
    // `_log_deprecation_warning`.
    const deprecation = effectiveMetadata['x-deprecation'];
    let sunsetDate: string | null = null;
    if (deprecation != null && typeof deprecation === 'object') {
      const dep = deprecation as Record<string, unknown>;
      const declared = dep['sunset_date'];
      sunsetDate = typeof declared === 'string' ? declared : null;
      if (warnDeprecated) this._warnModuleDeprecated(moduleId, version, dep);
    }

    return snapshotRegistryData({
      moduleId,
      name: (meta['name'] as string | null) ?? null,
      description: (meta['description'] as string) ?? '',
      documentation: (meta['documentation'] as string | null) ?? null,
      inputSchema: (mod['inputSchema'] as Record<string, unknown>) ?? {},
      outputSchema: (mod['outputSchema'] as Record<string, unknown>) ?? {},
      version,
      tags: (meta['tags'] as string[]) ?? [],
      annotations: (meta['annotations'] as ModuleAnnotations | null) ?? null,
      examples: (meta['examples'] as ModuleExample[]) ?? [],
      metadata: effectiveMetadata,
      sunsetDate,
      // Parsed once here so consumers get typed DependencyInfo rather than
      // re-deriving `{module_id, version?, optional?}` from raw JSON at every
      // call site (PROTOCOL_SPEC §12.2; sync finding A-D-004).
      // `meta` is checked first because `mergeModuleMetadata` lifts a declared
      // `dependencies` to the top level; the nested `metadata.dependencies`
      // form is what the manual register path supplies.
      // `mergeModuleMetadata` lifts a declared `dependencies` to the top level,
      // but a module carrying them as CODE metadata (`module.metadata`) leaves
      // the top-level entry an empty array while the nested block holds them —
      // so fall through on empty, not merely on null.
      dependencies: parseDependencies(_pickDependencies(meta)),
    });
  }

  /**
   * Canonical rendering of an `x-deprecation` block, for the D-89 dedupe key.
   *
   * Sorted keys and no incidental whitespace, so two structurally equal
   * notices dedupe regardless of how they were built (spec v1.59.0).
   */
  private static _canonicalDeprecation(deprecation: Record<string, unknown>): string {
    const sorted: Record<string, unknown> = {};
    for (const k of Object.keys(deprecation).sort()) sorted[k] = deprecation[k];
    try {
      return JSON.stringify(sorted);
    } catch {
      // A cyclic or otherwise unserialisable notice: fall back to the key set,
      // which is stable enough for an equality key and never throws on a read.
      return Object.keys(sorted).join(',');
    }
  }

  /**
   * Warn that a module version is deprecated, once per
   * `<moduleId>@<version>@<canonical notice>`.
   *
   * Message shape mirrors apcore-python `Registry._log_deprecation_warning`
   * so an operator reading two SDKs' logs sees the same sentence.
   */
  private _warnModuleDeprecated(
    moduleId: string,
    version: string,
    deprecation: Record<string, unknown>,
  ): void {
    const key = `${moduleId}@${version}@${Registry._canonicalDeprecation(deprecation)}`;
    if (this._deprecationWarned.has(key)) return;
    this._deprecationWarned.add(key);

    const deprecatedSince = (deprecation['deprecated_since'] as string) ?? 'unknown';
    const sunsetVersion = (deprecation['sunset_version'] as string) ?? 'unknown';
    const migrationGuide = (deprecation['migration_guide'] as string) ?? '';
    let msg =
      `[apcore:registry] Module '${moduleId}' v${version} is deprecated ` +
      `(since ${deprecatedSince}, sunset in ${sunsetVersion}).`;
    if (migrationGuide) {
      msg += ` Migration: ${migrationGuide}`;
    }
    console.warn(msg);
  }

  describe(moduleId: string): string {
    const module = this.get(moduleId);
    if (module === null) {
      throw new ModuleNotFoundError(moduleId);
    }

    // Module-supplied override (spec v1.49.0, D-77 — "Contract: Registry.describe").
    //
    // `Module.describe()` is declared as returning a `ModuleDescription` mapping
    // (possibly a Promise of one), so passing its result straight through a
    // method this class types as `string` handed callers an object or a Promise
    // and broke the first `.split('\n')` they wrote. Only a genuine string is
    // the author's deliberate override; anything else — a structured return, a
    // Promise this synchronous method cannot resolve, null/undefined — falls
    // through to the generated envelope. Never stringify the mapping:
    // `get_definition` is already the structured accessor.
    const modObj = module as Record<string, unknown>;
    if (typeof modObj['describe'] === 'function') {
      const result = (modObj['describe'] as () => unknown).call(module);
      if (typeof result === 'string') {
        return result;
      }
      // A Promise we are about to discard must not become an unhandled
      // rejection — the caller never had a handle on it to attach one.
      if (result != null && typeof (result as PromiseLike<unknown>).then === 'function') {
        void Promise.resolve(result).catch(() => undefined);
      }
    }

    // Auto-generate from descriptor
    const descriptor = this.getDefinition(moduleId);
    if (descriptor === null) {
      return `Module: ${moduleId}\n\nNo description available.`;
    }

    const lines: string[] = [`# ${descriptor.moduleId}`];
    if (descriptor.description) {
      lines.push(`\n${descriptor.description}`);
    }
    if (descriptor.tags.length > 0) {
      lines.push(`\n**Tags:** ${descriptor.tags.join(', ')}`);
    }
    const props = descriptor.inputSchema['properties'] as Record<string, Record<string, unknown>> | undefined;
    if (props && Object.keys(props).length > 0) {
      lines.push('\n**Parameters:**');
      const requiredFields = (descriptor.inputSchema['required'] as string[]) ?? [];
      for (const [param, schema] of Object.entries(props)) {
        const paramType = (schema['type'] as string) ?? 'any';
        const paramDesc = (schema['description'] as string) ?? '';
        const isRequired = requiredFields.includes(param);
        const reqMarker = isRequired ? ' (required)' : '';
        lines.push(`- \`${param}\` (${paramType})${reqMarker}: ${paramDesc}`);
      }
    }
    if (descriptor.documentation) {
      lines.push(`\n**Documentation:**\n${descriptor.documentation}`);
    }
    return lines.join('\n');
  }

  on(event: string, callback: EventCallback): void {
    const validEvents = Object.values(REGISTRY_EVENTS) as string[];
    if (!validEvents.includes(event)) {
      throw new InvalidInputError(
        `Invalid event: ${event}. Must be one of: ${validEvents.map((e) => `'${e}'`).join(', ')}`,
      );
    }
    this._callbacks.get(event)!.push(callback);
  }

  off(event: string, callback: EventCallback): boolean {
    const validEvents = Object.values(REGISTRY_EVENTS) as string[];
    if (!validEvents.includes(event)) {
      throw new InvalidInputError(
        `Invalid event: ${event}. Must be one of: ${validEvents.map((e) => `'${e}'`).join(', ')}`,
      );
    }
    const callbacks = this._callbacks.get(event)!;
    const idx = callbacks.indexOf(callback);
    if (idx === -1) return false;
    callbacks.splice(idx, 1);
    return true;
  }

  private _triggerEvent(event: string, moduleId: string, module: unknown, context?: Context | null): void {
    const observeIdentity = (event === REGISTRY_EVENTS.REGISTER || event === REGISTRY_EVENTS.UNREGISTER)
      && isEphemeralModuleId(moduleId);
    let payload: Record<string, unknown> | undefined;
    if (observeIdentity) {
      try {
        payload = this._buildEphemeralAuditPayload(context ?? null);
      } catch {
        payload = { caller_id: '@external', identity: null, namespace_class: 'ephemeral' };
      }
    }
    this._coreObservers.notify(createObservationEvent(`registry.${event}`, moduleId, payload));
    const callbacks = this._callbacks.get(event) ?? [];
    for (const cb of [...callbacks]) {
      try {
        cb(moduleId, module);
      } catch (e) {
        console.warn(`[apcore:registry] Event callback error for '${event}' on ${moduleId}:`, e);
      }
    }
  }

  /**
   * Register a sys/internal module that bypasses **only** the reserved word
   * check. All other PROTOCOL_SPEC §2.7 validations (empty, EBNF pattern,
   * length, duplicate) still apply.
   *
   * Used exclusively by the sys-modules subsystem for `system.*` IDs.
   * Aligned with apcore-python `Registry.register_internal` and apcore-rust
   * `Registry::register_internal`.
   */
  private _assertModuleStructure(moduleId: string, module: unknown, requireMetadata = true): void {
    const errors = validateModule(module, { requireMetadata, allowStaticSchemas: !requireMetadata });
    if (errors.length > 0) {
      throw new InvalidInputError(`Invalid module '${moduleId}': ${errors.join('; ')}`);
    }
    const mod = module as Record<string, unknown>;
    const ann = mod['annotations'];
    if (ann == null || typeof ann !== 'object') return;
    if ((ann as Record<string, unknown>)['streaming'] !== true) return;
    if (isStreamingModule(module as unknown as import('../module.js').Module)) return;
    const hasStreamMethod = typeof mod['stream'] === 'function';
    const hasMarker =
      (mod as unknown as Record<symbol, unknown>)[Symbol.for('apcore.streaming')] === true;
    throw new StreamingInterfaceError(moduleId, true, hasStreamMethod, hasMarker);
  }

  registerInternal(moduleId: string, module: unknown): Promise<void> | void {
    // protocol-spec §2.5.1: ephemeral.* IDs MUST be rejected here. Namespace →
    // registration-mechanism is a 1:1 mapping; mixing blurs the audit-trail
    // distinction between framework-emitted (`system.*`) and caller-emitted
    // (`ephemeral.*`) modules.
    if (isEphemeralModuleId(moduleId)) {
      throw new InvalidInputError(
        `ephemeral.* module IDs must be registered via Registry.register(), ` +
        `not registerInternal() (got: '${moduleId}'). ` +
        `See protocol-spec §2.5.1 for rationale.`,
        undefined,
        ErrorCodes.INVALID_MODULE_ID,
      );
    }
    validateModuleId(moduleId, true);

    // STR-5: module-structure validation, before duplicate detection — the
    // order registry-system.md's "Side Effects (ordered)" states and D-86
    // settles (module_id -> structure/streaming -> validator -> duplicate).
    this._assertModuleStructure(moduleId, module, false);

    this._assertNoIdConflict(moduleId, new Set());
    return this._registerWithOnLoad(moduleId, module, null, null, { throwSyncLoadFailure: true });
  }

  /** @internal Capture the published registration before unloading its module. */
  snapshotRegistration(moduleId: string): RegistrationSnapshot | null {
    const generation = this._executionGenerations.get(moduleId);
    if (!generation) return null;
    const metadata = this.getModuleMetadata(moduleId);
    const key = this._slotKey(moduleId, String(metadata['version'] ?? '1.0.0'));
    return {
      moduleId,
      module: this._modules.get(moduleId),
      metadata,
      overrides: snapshotRegistryData(this._slotOverrides.get(key)),
      sourceFile: this._sourceFiles.get(moduleId),
      generation,
    };
  }

  /** @internal Republish a previous registration after its load hook completes. */
  async restoreRegistration(snapshot: RegistrationSnapshot, beforePublish?: BeforePublish): Promise<void> {
    const { moduleId, module, metadata, sourceFile } = snapshot;
    validateModuleId(moduleId, true);
    this._assertModuleStructure(moduleId, module, false);
    this._assertNoIdConflict(moduleId, new Set());
    await this._registerWithOnLoad(moduleId, module, null, snapshot.overrides, {
      sourceFile,
      mergedMetadata: metadata,
      beforePublish,
    }, isEphemeralModuleId(moduleId));
  }

  private async _runManagedDrain(
    module: Module, generation: ExecutionGeneration, owner: LifecycleProgress, row: ModuleLifecycleProgress,
    policy: ManagedDrainPolicy,
  ): Promise<{ forced: boolean; abort?: DrainAbortReason }> {
    row.phase = 'draining';
    const reason = owner.report.kind === 'unregister_many' ? 'unregister' : owner.report.kind;
    const drain = generation.references > 0 ? this._waitForDrain(generation) : undefined;
    this._emitLifecycleObservation('module_drain_started', owner, row, {
      reason_kind: reason, drain_timeout_ms: policy.timeoutMs,
    });
    try {
      return await runManagedDrain({
        owner, callbackOwner: this, module, progress: row, policy,
        activeCount: () => generation.references,
        idle: drain?.completion ?? Promise.resolve(),
        cancelExecutions: () => { for (const token of generation.executions?.keys() ?? []) token.cancel(); },
        reportTimeout: activeCount => this._emitLifecycleObservation('module_drain_timed_out', owner, row, {
          reason_kind: reason, action: policy.action, active_count: activeCount,
        }),
      });
    } finally {
      drain?.stop();
    }
  }

  private _emitLifecycleObservation(
    name: string, owner: LifecycleProgress, row: ModuleLifecycleProgress, data: Record<string, unknown>,
  ): void {
    this.lifecycleCallbacks.run([this, owner], () => this._coreObservers.notify(
      createObservationEvent(`registry.${name}`, row.moduleId, { operation_id: owner.report.operationId, ...data }),
    ));
  }

  /**
   * Export the JSON Schema for a registered module.
   *
   * Returns a detached schema object (`Record<string, unknown> | null`),
   * matching Python's `dict | None` and Rust's `Option<Value>` return types.
   * Returns `null` if the module is not registered.
   * Use the standalone `exportSchema` function from `schema-export.ts` for
   * serialized (JSON/YAML) output.
   */
  exportSchema(
    moduleId: string,
    strict: boolean = false,
  ): Record<string, unknown> | null {
    const schema = getSchema(this, moduleId);
    if (schema === null) return null;
    if (strict) {
      schema['input_schema'] = toStrictSchema(schema['input_schema'] as Record<string, unknown>);
      schema['output_schema'] = toStrictSchema(schema['output_schema'] as Record<string, unknown>);
    }
    return schema;
  }

  clearCache(): void {
    this._schemaCache.clear();
  }

  // ── Safe Hot-Reload (F09 / Algorithm A21) ───────────────────────

  /**
   * Number of in-flight executions per module.
   */
  get refCount(): ReadonlyMap<string, number> {
    const counts = new Map<string, number>();
    for (const [id, generation] of this._executionGenerations) {
      if (generation.references > 0) counts.set(id, generation.references);
    }
    return counts;
  }

  /**
   * Acquire a reference to a module for execution.
   *
   * Increments the reference count. Throws ModuleNotFoundError if the
   * module is draining or not registered. Call {@link release} when done.
   */
  acquire(moduleId: string): unknown {
    const generation = this._acquireGeneration(moduleId);
    const references = this._manualReferences.get(moduleId) ?? new Map();
    references.set(generation, (references.get(generation) ?? 0) + 1);
    this._manualReferences.set(moduleId, references);
    return this._modules.get(moduleId);
  }

  private _acquireGeneration(moduleId: string): ExecutionGeneration {
    const generation = this._executionGenerations.get(moduleId);
    if (this._shutdown || generation === undefined || this._draining.has(moduleId)) {
      throw new ModuleNotFoundError(moduleId);
    }
    generation.references++;
    return generation;
  }

  /** @internal Hold an execution reference to the instance resolved by lookup. */
  acquireExecution(moduleId: string, expectedModule: unknown, token?: CancelToken | null): () => void {
    if (this._modules.get(moduleId) !== expectedModule) {
      throw new ModuleNotFoundError(moduleId);
    }
    const generation = this._acquireGeneration(moduleId);
    return this._trackExecution(generation, token);
  }

  private _trackExecution(generation: ExecutionGeneration, token?: CancelToken | null): () => void {
    if (token) {
      generation.executions ??= new Map();
      generation.executions.set(token, (generation.executions.get(token) ?? 0) + 1);
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      if (token && generation.executions) {
        const count = generation.executions.get(token)!;
        if (count <= 1) generation.executions.delete(token);
        else generation.executions.set(token, count - 1);
      }
      this._releaseGeneration(generation);
    };
  }

  /** @internal Check that a captured registration still refers to the same generation. */
  bindRegistration(moduleId: string, expectedModule: unknown): () => boolean {
    const expectedGeneration = this._executionGenerations.get(moduleId);
    return () => expectedGeneration !== undefined && this._modules.get(moduleId) === expectedModule &&
      this._executionGenerations.get(moduleId) === expectedGeneration;
  }

  /** @internal Capture the registration now and acquire its execution reference later. */
  bindExecution(moduleId: string, expectedModule: unknown, token?: CancelToken | null): () => () => void {
    const isCurrent = this.bindRegistration(moduleId, expectedModule);
    return () => {
      if (!isCurrent()) {
        throw new ModuleNotFoundError(moduleId);
      }
      return this.acquireExecution(moduleId, expectedModule, token);
    };
  }

  /**
   * Release a previously acquired module reference.
   *
   * Decrements the reference count and notifies drain waiters when it
   * reaches zero.
   */
  release(moduleId: string): void {
    const references = this._manualReferences.get(moduleId);
    if (references === undefined) return;
    const first = references.entries().next().value;
    if (first === undefined) return;
    const [generation, count] = first;
    if (count === 1) references.delete(generation);
    else references.set(generation, count - 1);
    if (references.size === 0) this._manualReferences.delete(moduleId);
    this._releaseGeneration(generation);
  }

  private _releaseGeneration(generation: ExecutionGeneration): void {
    generation.references--;
    if (generation.references === 0) {
      for (const resolve of generation.drainWaiters) resolve();
    }
  }

  /**
   * Check whether a module is marked for unload (draining).
   */
  isDraining(moduleId: string): boolean {
    return this._draining.has(moduleId) || (
      !this._executionGenerations.has(moduleId) &&
      (this._latestRemoval(moduleId)?.generation.references ?? 0) > 0
    );
  }

  /** @internal Whether this registry has stopped admitting executions. */
  get isClosed(): boolean {
    return this._shutdown !== undefined;
  }

  /**
   * Mark a module as draining so no new acquire() calls are accepted.
   */
  beginDrain(moduleId: string): void {
    this._draining.add(moduleId);
  }

  /**
   * Remove a draining mark set by beginDrain. Existing references remain valid.
   */
  endDrain(moduleId: string): void {
    this._draining.delete(moduleId);
  }

  /**
   * Wait until all in-flight executions of a module have completed.
   *
   * Returns a promise that resolves to `true` if the module drained
   * cleanly, or `false` if the timeout was reached.
   */
  waitDrained(moduleId: string, timeoutMs: number = 5000): Promise<boolean> {
    const generation = this._executionGenerations.get(moduleId) ?? this._latestRemoval(moduleId)?.generation;
    if (generation === undefined || generation.references === 0) return Promise.resolve(true);
    const drain = this._waitForDrain(generation);
    drain.setDeadline(timeoutMs);
    return drain.completion.then((forcedAfterMs) => forcedAfterMs === undefined);
  }

  /** Wait indefinitely unless the removal owner or shutdown sets a deadline. */
  private _waitForDrain(generation: ExecutionGeneration): {
    completion: Promise<number | undefined>;
    setDeadline: (timeoutMs: number) => void;
    stop: () => void;
  } {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let finish!: (forcedAfterMs?: number) => void;
    const drained = (): void => { finish(); };
    const completion = new Promise<number | undefined>((resolve) => {
      finish = (forcedAfterMs): void => {
        if (timer !== undefined) clearTimeout(timer);
        generation.drainWaiters.delete(drained);
        resolve(forcedAfterMs);
      };
    });
    generation.drainWaiters.add(drained);
    return {
      completion,
      stop: drained,
      setDeadline: (timeoutMs): void => {
        if (timer !== undefined || !generation.drainWaiters.has(drained)) return;
        timer = setTimeout(() => finish(timeoutMs), timeoutMs);
      },
    };
  }

  // ── Ephemeral namespace pilot (protocol-spec §2.5.1) ──────

  /**
   * Soft-warn when an `ephemeral.*` module is registered without
   * `requiresApproval: true`. Per protocol-spec §2.5.1,
   * agent-synthesized modules SHOULD declare `requiresApproval` so a
   * human gates execution. The registry only warns; it does not refuse
   * the registration.
   */
  private _warnIfMissingApproval(
    moduleId: string,
    module: unknown,
    metadata?: Record<string, unknown> | null,
  ): void {
    // The two sources are unioned (PROTOCOL_SPEC §7.4, D-96) because that is
    // what the approval gate reads: a requirement declared in the `metadata` /
    // `*_meta.yaml` source gates the module just as a code-level one does.
    // Reading the instance alone advised an author to set something they had
    // already set, in the one place the registry itself records it — an
    // advisory that fires against correct configuration is one operators learn
    // to ignore.
    const effective = governanceUnion(
      (module as { annotations?: unknown })?.annotations,
      metadata?.['annotations'],
    );
    if (effective === null || !effective.requiresApproval) {
      console.warn(
        `[apcore:registry] ephemeral.* module '${moduleId}' registered without ` +
        `requiresApproval=true. The apcore protocol-spec §2.5.1 ` +
        `recommends setting ModuleAnnotations.requiresApproval=true so ` +
        `agent-synthesized code does not run unattended.`,
      );
    }
  }

  /**
   * Build the D-35 audit payload (`caller_id` plus optional `identity`
   * snapshot) for an ephemeral.* register/unregister. Mirrors the shape
   * `extractAuditIdentity` produces for `system.control.*` events so
   * subscribers can apply identical redaction rules.
   */
  private _buildEphemeralAuditPayload(context: Context | null): Record<string, unknown> {
    const callerIdRaw = context?.callerId;
    const callerId = callerIdRaw == null || callerIdRaw === '' ? '@external' : callerIdRaw;
    const ident = context?.identity ?? null;
    if (!ident) {
      return { caller_id: callerId, identity: null, namespace_class: 'ephemeral' };
    }
    const snapshot: Record<string, unknown> = {
      id: ident.id,
      type: ident.type,
      roles: [...ident.roles],
    };
    const displayName = (ident.attrs as Record<string, unknown>)['display_name'];
    if (typeof displayName === 'string' && displayName.length > 0) {
      snapshot['display_name'] = displayName;
    }
    return { caller_id: callerId, identity: snapshot, namespace_class: 'ephemeral' };
  }

  /** Report an onLoad failure after rolling back the in-flight registration. */
  private _emitModuleLoadFailed(moduleId: string, err: unknown): void {
    const error = err instanceof Error ? err : new Error(String(err));
    this._coreObservers.notify(createObservationEvent('registry.module_load_failed', moduleId, {
      module_id: moduleId,
      callback_name: 'module.onLoad',
      error_type: error.constructor?.name ?? 'Error',
      error_message: error.message,
      timestamp: new Date().toISOString(),
    }));
  }

  /** Drain and remove the current registration. An absent or already detached ID returns false. */
  safeUnregister(moduleId: string, timeoutMs?: number): Promise<boolean>;
  /** @internal Reload can capture state after drain and before resource release. */
  safeUnregister(moduleId: string, timeoutMs?: number, beforeUnload?: RemovalOptions['beforeUnload']): Promise<boolean>;
  safeUnregister(
    moduleId: string,
    timeoutMs: number = 5000,
    beforeUnload?: RemovalOptions['beforeUnload'],
  ): Promise<boolean> {
    if (this._shutdown?.force === false) return Promise.resolve(false);
    const generation = this._executionGenerations.get(moduleId);
    if (generation === undefined) return Promise.resolve(false);
    return this._startRemoval(moduleId, generation, { forceAfterMs: timeoutMs, beforeUnload }).completion;
  }

  private _latestRemoval(moduleId: string): ModuleRemoval | undefined {
    const removals = this._removals.get(moduleId);
    return removals === undefined ? undefined : Array.from(removals).at(-1);
  }

  private _startRemoval(
    moduleId: string,
    generation: ExecutionGeneration,
    options: RemovalOptions,
  ): ModuleRemoval {
    const sourceFile = this._sourceFiles.get(moduleId);
    const module = this._detach(moduleId);
    const drain = !options.managed && generation.references > 0 ? this._waitForDrain(generation) : undefined;
    const progress = options.progress ?? this._shutdown?.rows.get(generation) ?? { moduleId, phase: 'pending' };
    progress.phase = options.managed || drain ? 'draining' : 'unloading';
    let finish!: (clean: boolean) => void;
    const completion = new Promise<boolean>((resolve) => { finish = resolve; });
    const removal: ModuleRemoval = {
      generation, completion, module, sourceFile, progress,
      setDrainDeadline: drain?.setDeadline,
    };
    const removals = this._removals.get(moduleId) ?? new Set();
    removals.add(removal);
    this._removals.set(moduleId, removals);

    const unload = (forcedAfterMs?: number): void => this._unloadRemoval(removal, removals, options, forcedAfterMs, finish);

    if (options.managed && options.owner) {
      const { managed, owner } = options;
      void this._runManagedDrain(module as Module, generation, owner, progress, managed)
        .then(({ forced }) => unload(forced ? managed.timeoutMs : undefined));
    } else if (drain === undefined) unload();
    else {
      if (options.forceAfterMs !== undefined) drain.setDeadline(options.forceAfterMs);
      void drain.completion.then(unload);
    }
    return removal;
  }

  private _unloadRemoval(
    removal: ModuleRemoval,
    removals: Set<ModuleRemoval>,
    options: RemovalOptions,
    forcedAfterMs: number | undefined,
    finish: (clean: boolean) => void,
  ): void {
    const { progress, generation, module } = removal;
    const { moduleId } = progress;
    const owners = options.owner ? [this, options.owner] : [this];
    progress.phase = 'unloading';
    if (forcedAfterMs !== undefined) {
      progress.drainTimedOut = true;
      progress.activeAtUnload = generation.references;
      console.warn(
        `[apcore:registry] Force-unloading module ${moduleId} after ${forcedAfterMs}ms timeout ` +
        `(${generation.references} in-flight executions)`,
      );
    }

    const finishRemoval = (): void => {
      removals.delete(removal);
      if (removals.size === 0) this._removals.delete(moduleId);
      progress.phase = 'done';
      finish(forcedAfterMs === undefined);
    };
    const completeUnload = (): void => {
      delete progress.activeHook;
      this.lifecycleCallbacks.run(owners, () => this._notifyUnregister(moduleId, module, options.context));
      progress.outcome = progress.error ? 'failed' : forcedAfterMs === undefined ? 'removed' : 'forced_removed';
      if (forcedAfterMs !== undefined && generation.references > 0) {
        progress.cleanupPending = true;
        void this._waitForDrain(generation).completion.then(() => {
          progress.cleanupPending = false;
          finishRemoval();
        });
        if (!options.managed) {
          // Compatibility waits for unload, while managed shutdown can still join the retiring generation.
          progress.phase = 'done';
          finish(false);
        }
        return;
      }
      finishRemoval();
    };
    const unload = (): void => {
      progress.activeHook = 'on_unload';
      const cleanup = this.lifecycleCallbacks.run(owners, () => this._runOnUnload(moduleId, module, error => {
        progress.error ??= lifecycleError(error, 'unloading');
      }));
      if (cleanup === undefined) completeUnload();
      else void cleanup.then(completeUnload);
    };

    if (forcedAfterMs === undefined && options.beforeUnload) {
      const warn = (error: unknown): void => { console.warn(`[apcore:registry] Pre-unload hook failed for ${moduleId}:`, error); };
      try {
        const before = this.lifecycleCallbacks.run(owners, () => options.beforeUnload!(module));
        if (before !== undefined) {
          void before.catch(warn).then(unload);
          return;
        }
      } catch (error) {
        warn(error);
      }
    }
    unload();
  }

  /** Reject a blocking lifecycle wait from a callback that owns this registry's progress. */
  assertLifecycleWaitAllowed(): void {
    const error = this.lifecycleCallbacks.waitError([this]);
    if (error) throw error;
  }

  /** Start or join shutdown of registered modules. Hosts manage their own event flush. */
  startShutdown(options: Omit<ShutdownOptions, 'eventFlushTimeoutMs'> = {}): LifecycleOperation {
    validateLifecycleOptions(options);
    if (this._shutdown) {
      if (options.drainTimeoutMs !== undefined && options.drainTimeoutMs !== this._shutdown.timeoutMs) {
        throw new InvalidInputError('drainTimeoutMs conflicts with the active registry shutdown');
      }
      if (options.onDrainTimeout !== undefined && options.onDrainTimeout !== this._shutdown.policy?.action) {
        throw new InvalidInputError('onDrainTimeout conflicts with the active registry shutdown');
      }
      if (options.cancelGraceMs !== undefined && options.cancelGraceMs !== this._shutdown.policy?.cancelGraceMs) {
        throw new InvalidInputError('cancelGraceMs conflicts with the active registry shutdown');
      }
      return this._shutdown.lifecycle.operation;
    }
    const { drainTimeoutMs = 5_000, onDrainTimeout = 'continue_waiting', cancelGraceMs = 1_000 } = options;
    return this._startShutdown(drainTimeoutMs, { timeoutMs: drainTimeoutMs, action: onDrainTimeout, cancelGraceMs }).lifecycle.operation;
  }

  /** @internal Stop discovery and drain every registration, including hidden modules. */
  shutdown(timeoutMs: number = 5000): Promise<void> {
    return (this._shutdown ?? this._startShutdown(timeoutMs)).completion;
  }

  private _startShutdown(timeoutMs: number, policy?: ManagedDrainPolicy): RegistryShutdown {
    const force = policy === undefined;
    const rows = new Map<ExecutionGeneration, ModuleLifecycleProgress>();
    for (const [moduleId, generation] of this._executionGenerations) rows.set(generation, { moduleId, phase: 'pending' });
    const removals = new Set(Array.from(this._removals.values()).flatMap(entries => [...entries]));
    for (const removal of removals) rows.set(removal.generation, removal.progress);
    const lifecycle = new LifecycleProgress('shutdown', [...rows.values()], [this], this.lifecycleCallbacks);
    const completion = lifecycle.run(async () => {
      await Promise.all(this._ownedReloads);
      this._scheduleShutdownRemovals(lifecycle, rows, removals, timeoutMs, policy);
      await Promise.allSettled(this._inFlight.values());
      this._scheduleShutdownRemovals(lifecycle, rows, removals, timeoutMs, policy);
      await Promise.all([...removals].map(removal => removal.completion));
      if (!force) {
        await Promise.all([...removals]
          .filter(removal => removal.generation.references > 0)
          .map(removal => this._waitForDrain(removal.generation).completion));
      }
    });
    const shutdown: RegistryShutdown = { lifecycle, completion, timeoutMs, force, policy, rows };
    this._shutdown = shutdown;
    return shutdown;
  }

  private _scheduleShutdownRemovals(
    lifecycle: LifecycleProgress,
    rows: Map<ExecutionGeneration, ModuleLifecycleProgress>,
    joined: Set<ModuleRemoval>,
    timeoutMs: number,
    policy?: ManagedDrainPolicy,
  ): void {
    for (const [id, generation] of this._executionGenerations) {
      const row = rows.get(generation) ?? { moduleId: id, phase: 'pending' };
      if (!rows.has(generation)) lifecycle.report.modules.push(row);
      rows.set(generation, row);
      joined.add(this._startRemoval(id, generation, {
        progress: row, owner: lifecycle, ...(policy ? { managed: policy } : { forceAfterMs: timeoutMs }),
      }));
    }
    for (const removals of this._removals.values()) {
      for (const removal of removals) {
        if (!policy) removal.setDrainDeadline?.(timeoutMs);
        if (joined.has(removal)) continue;
        joined.add(removal);
        if (!rows.has(removal.generation)) {
          lifecycle.report.modules.push(removal.progress);
          rows.set(removal.generation, removal.progress);
        }
      }
    }
  }

  private _assertOpen(): void {
    if (this._shutdown) throw new InvalidInputError('Registry has been shut down');
  }

  // ----- 0.35 Slot-Qualified Generation & Reload Primitives -----

  private _slotKey(moduleId: string, versionSlot: string): string {
    return `${moduleId}@${versionSlot}`;
  }

  private _handleKey(handle: GenerationHandle): string {
    return `${handle.moduleId}@${handle.versionSlot}#${handle.generation}`;
  }

  private _resolveSlot(moduleId: string, versionSlot?: string | null): [string, string] {
    if (!this._modules.has(moduleId) && !this._versionSlots.has(moduleId)) {
      throw new ModuleNotFoundError(moduleId);
    }
    const slots = this._versionSlots.get(moduleId);
    if (versionSlot != null) {
      if (slots && slots.has(versionSlot)) {
        return [moduleId, versionSlot];
      }
      const metaVersion = String(this._moduleMeta.get(moduleId)?.['version'] ?? '1.0.0');
      if (metaVersion === versionSlot) {
        return [moduleId, versionSlot];
      }
      throw new ModuleNotFoundError(moduleId);
    }
    const metaVersion = String(this._moduleMeta.get(moduleId)?.['version'] ?? '1.0.0');
    return [moduleId, metaVersion];
  }

  private _slotGeneration(slotKey: string): number {
    return this._slotGenerations.get(slotKey) ?? 1;
  }

  resolveSlotSnapshot(
    moduleId: string,
    versionSlot?: string | null,
  ): { module: unknown; descriptor: ModuleDescriptor | null; handle: GenerationHandle } {
    const [mid, slot] = this._resolveSlot(moduleId, versionSlot);
    const mod = this._versionSlots.get(mid)?.get(slot) ?? this._modules.get(mid);
    if (mod === undefined) {
      throw new ModuleNotFoundError(mid);
    }
    const key = this._slotKey(mid, slot);
    const generation = this._slotGeneration(key);
    this._slotGenerations.set(key, generation);
    const handle: GenerationHandle = Object.freeze({ moduleId: mid, versionSlot: slot, generation });
    const slotMeta = this._versionSlotMeta.get(mid)?.get(slot);
    let descriptor: ModuleDescriptor | null;
    if (slotMeta !== undefined) {
      const m = mod as Record<string, unknown>;
      const slotAnn = (slotMeta['annotations'] as ModuleAnnotations | null | undefined) ?? null;
      descriptor = {
        moduleId: mid,
        name: String(slotMeta['name'] ?? mid),
        description: String(slotMeta['description'] ?? m['description'] ?? ''),
        documentation: typeof slotMeta['documentation'] === 'string' ? slotMeta['documentation'] : null,
        inputSchema: (m['inputSchema'] ?? m['input_schema'] ?? { type: 'object' }) as Record<string, unknown>,
        outputSchema: (m['outputSchema'] ?? m['output_schema'] ?? { type: 'object' }) as Record<string, unknown>,
        version: slot,
        tags: Array.isArray(slotMeta['tags']) ? (slotMeta['tags'] as string[]) : [],
        annotations: slotAnn,
        examples: [],
        metadata: { ...slotMeta },
        sunsetDate: null,
        dependencies: parseDependencies(_pickDependencies(slotMeta)),
      };
    } else {
      descriptor = this.getDefinition(mid);
    }
    return { module: mod, descriptor, handle };
  }

  getSlotModule(moduleId: string, versionSlot?: string | null): unknown {
    const [mid, slot] = this._resolveSlot(moduleId, versionSlot);
    return this._versionSlots.get(mid)?.get(slot) ?? this._modules.get(mid);
  }

  /** Register an additional distinct version slot for an already-registered moduleId. */
  async registerVersionSlot(
    moduleId: string,
    module: unknown,
    versionSlot: string,
    metadata?: Record<string, unknown> | null,
  ): Promise<GenerationHandle> {
    this._assertOpen();
    validateModuleId(moduleId, false);
    this._assertModuleStructure(moduleId, module);
    if (!this._modules.has(moduleId)) {
      await this.register(moduleId, module, versionSlot, metadata);
      return this.currentGenerationHandle(moduleId, versionSlot);
    }
    let slots = this._versionSlots.get(moduleId);
    if (!slots) {
      slots = new Map();
      const existingVer = String(this._moduleMeta.get(moduleId)?.['version'] ?? '1.0.0');
      slots.set(existingVer, this._modules.get(moduleId));
      this._versionSlots.set(moduleId, slots);
    }
    if (slots.has(versionSlot)) {
      throw new DuplicateModuleIdError(moduleId);
    }
    const overrides = snapshotRegistryData({ ...(metadata ?? {}), version: versionSlot });
    const mergedSlotMeta = mergeModuleMetadata(module as Record<string, unknown>, overrides);
    slots.set(versionSlot, module);
    let slotMetas = this._versionSlotMeta.get(moduleId);
    if (!slotMetas) {
      slotMetas = new Map();
      this._versionSlotMeta.set(moduleId, slotMetas);
    }
    const key = this._slotKey(moduleId, versionSlot);
    this._slotOverrides.set(key, snapshotRegistryData(overrides));
    slotMetas.set(versionSlot, mergedSlotMeta);
    // Advance monotonically across unregister + re-register (never reset back to 1).
    const nextGen = (this._slotGenerations.get(key) ?? 0) + 1;
    this._slotGenerations.set(key, nextGen);
    return Object.freeze({ moduleId, versionSlot, generation: nextGen });
  }

  currentGenerationHandle(moduleId: string, versionSlot?: string | null): GenerationHandle {
    const [mid, slot] = this._resolveSlot(moduleId, versionSlot);
    const key = this._slotKey(mid, slot);
    const generation = this._slotGeneration(key);
    this._slotGenerations.set(key, generation);
    return Object.freeze({ moduleId: mid, versionSlot: slot, generation });
  }

  isEnabled(moduleId: string, versionSlot?: string | null): boolean {
    const [mid, slot] = this._resolveSlot(moduleId, versionSlot);
    return !this._slotDisabled.has(this._slotKey(mid, slot));
  }

  disable(moduleId: string, versionSlot?: string | null): GenerationHandle {
    const [mid, slot] = this._resolveSlot(moduleId, versionSlot);
    const key = this._slotKey(mid, slot);
    this._slotDisabled.add(key);
    const gen = this._slotGeneration(key) + 1;
    this._slotGenerations.set(key, gen);
    const handle = Object.freeze({ moduleId: mid, versionSlot: slot, generation: gen });
    this._coreObservers.notify(
      createObservationEvent('registry.disabled', handle.moduleId, {
        versionSlot: handle.versionSlot,
        generation: handle.generation,
      }),
    );
    return handle;
  }

  enable(moduleId: string, versionSlot?: string | null): GenerationHandle {
    const [mid, slot] = this._resolveSlot(moduleId, versionSlot);
    const key = this._slotKey(mid, slot);
    this._slotDisabled.delete(key);
    const gen = this._slotGeneration(key) + 1;
    this._slotGenerations.set(key, gen);
    const handle = Object.freeze({ moduleId: mid, versionSlot: slot, generation: gen });
    this._coreObservers.notify(
      createObservationEvent('registry.enabled', handle.moduleId, {
        versionSlot: handle.versionSlot,
        generation: handle.generation,
      }),
    );
    return handle;
  }

  addObserver(observer: Observer): void {
    this._coreObservers.add(observer);
  }

  removeObserver(observer: Observer): boolean {
    return this._coreObservers.remove(observer);
  }

  replace(moduleId: string, newModule: unknown, versionSlot?: string | null): GenerationHandle {
    const reservation = this.beginReload(moduleId, versionSlot);
    try {
      return this.commitReplace(reservation, newModule);
    } catch (err) {
      this.abortReload(reservation);
      throw err;
    }
  }

  beginReload(moduleId: string, versionSlot?: string | null): SlotReloadReservation {
    if (this._shutdown) throw new ModuleReloadConflictError('The module registry is shut down');
    const [mid, slot] = this._resolveSlot(moduleId, versionSlot);
    const key = this._slotKey(mid, slot);
    if (this._slotReservations.has(key)) {
      throw new ModuleReloadConflictError(`Reload already in progress for '${mid}' slot '${slot}'`);
    }
    const gen = this._slotGeneration(key);
    const handle: GenerationHandle = Object.freeze({ moduleId: mid, versionSlot: slot, generation: gen });
    const reservation: SlotReloadReservation = Object.freeze({
      handle,
      reservationId: `rld-${uuidV4().replace(/-/g, '').slice(0, 12)}`,
    });
    this._slotReservations.set(key, reservation);
    return reservation;
  }

  /** Join candidate cleanup and retirement callbacks before completing shutdown. */
  async ownReload<T>(
    moduleId: string,
    versionSlot: string | null,
    reload: (reservation: SlotReloadReservation) => Promise<T>,
  ): Promise<T> {
    const reservation = this.beginReload(moduleId, versionSlot);
    let complete!: () => void;
    const pending = new Promise<void>(resolve => { complete = resolve; });
    this._ownedReloads.add(pending);
    try {
      return await this.lifecycleCallbacks.run([this], () => reload(reservation));
    } finally {
      this.abortReload(reservation, false);
      this._ownedReloads.delete(pending);
      complete();
    }
  }

  closeAdmissions(handle: GenerationHandle): void {
    if (this._shutdown) throw new ModuleReloadConflictError('The module registry is shut down');
    const key = this._slotKey(handle.moduleId, handle.versionSlot);
    if (this._slotGeneration(key) !== handle.generation) {
      throw new ModuleReloadConflictError(`Stale GenerationHandle for '${handle.moduleId}'`);
    }
    this._slotClosedAdmissions.add(key);
  }

  admissionsOpen(handle: GenerationHandle): boolean {
    const key = this._slotKey(handle.moduleId, handle.versionSlot);
    return (
      !this._shutdown &&
      this._slotStillRegistered(handle) &&
      !this._draining.has(handle.moduleId) &&
      !this._slotClosedAdmissions.has(key) &&
      this._slotGeneration(key) === handle.generation
    );
  }

  activeLeases(handle: GenerationHandle): number {
    return this._genLeases.get(this._handleKey(handle)) ?? 0;
  }

  private _slotStillRegistered(handle: GenerationHandle): boolean {
    if (!this._modules.has(handle.moduleId)) return false;
    const desc = this._moduleMeta.get(handle.moduleId);
    if (desc && desc.version === handle.versionSlot) return true;
    return this._versionSlots.get(handle.moduleId)?.has(handle.versionSlot) === true;
  }

  /**
   * Register an in-flight Step 8 admission commit WITHOUT incrementing `activeLeases(handle)`.
   * Guarantees zero execution leases are visible during failed/stalled approval consumption (§2.5.B).
   */
  beginAdmissionCommit(
    handle: GenerationHandle,
    cancelToken?: CancelToken | null,
  ): { release: () => void } {
    const slotKey = this._slotKey(handle.moduleId, handle.versionSlot);
    if (
      this._shutdown != null ||
      !this._slotStillRegistered(handle) ||
      this._draining.has(handle.moduleId) ||
      this._slotClosedAdmissions.has(slotKey) ||
      this._slotDisabled.has(slotKey) ||
      this._slotGeneration(slotKey) !== handle.generation
    ) {
      throw new ModuleReloadConflictError(`Admissions closed or generation stale for '${handle.moduleId}'`);
    }
    const hKey = this._handleKey(handle);
    if (cancelToken) {
      let ctokens = this._genCommitTokens.get(hKey);
      if (!ctokens) {
        ctokens = new Set();
        this._genCommitTokens.set(hKey, ctokens);
      }
      ctokens.add(cancelToken);
    }
    let released = false;
    return {
      release: () => {
        if (released) return;
        released = true;
        if (cancelToken) {
          const ctokens = this._genCommitTokens.get(hKey);
          if (ctokens) {
            ctokens.delete(cancelToken);
            if (ctokens.size === 0) this._genCommitTokens.delete(hKey);
          }
        }
      },
    };
  }

  acquireGenerationLease(
    handle: GenerationHandle,
    cancelToken?: CancelToken | null,
  ): GenerationLease {
    const slotKey = this._slotKey(handle.moduleId, handle.versionSlot);
    if (
      this._shutdown != null ||
      !this._slotStillRegistered(handle) ||
      this._draining.has(handle.moduleId) ||
      this._slotClosedAdmissions.has(slotKey) ||
      this._slotDisabled.has(slotKey) ||
      this._slotGeneration(slotKey) !== handle.generation
    ) {
      throw new ModuleReloadConflictError(`Admissions closed or generation stale for '${handle.moduleId}'`);
    }
    const hKey = this._handleKey(handle);
    this._genLeases.set(hKey, (this._genLeases.get(hKey) ?? 0) + 1);
    const execGen = this._executionGenerations.get(handle.moduleId);
    if (execGen) execGen.references++;
    const releaseExecution = execGen ? this._trackExecution(execGen, cancelToken) : undefined;
    if (cancelToken) {
      let tokens = this._genTokens.get(hKey);
      if (!tokens) {
        tokens = new Set();
        this._genTokens.set(hKey, tokens);
      }
      tokens.add(cancelToken);
    }
    let released = false;
    return {
      handle,
      release: () => {
        if (released) return;
        released = true;
        releaseExecution?.();
        if (cancelToken) {
          const tokens = this._genTokens.get(hKey);
          if (tokens) {
            tokens.delete(cancelToken);
            if (tokens.size === 0) this._genTokens.delete(hKey);
          }
        }
        const count = this._genLeases.get(hKey) ?? 0;
        if (count <= 1) {
          this._genLeases.delete(hKey);
          const waiters = this._genDrainWaiters.get(hKey);
          if (waiters) {
            this._genDrainWaiters.delete(hKey);
            for (const wake of waiters) wake();
          }
        } else {
          this._genLeases.set(hKey, count - 1);
        }
      },
    };
  }

  async waitForDrain(
    handle: GenerationHandle,
    timeoutMs?: number | null,
    clock?: Clock | null,
  ): Promise<boolean> {
    const hKey = this._handleKey(handle);
    if ((this._genLeases.get(hKey) ?? 0) === 0) return true;
    const clk = clock ?? new SystemClock();
    const deadline = timeoutMs != null ? clk.monotonicMs() + timeoutMs : null;
    if (deadline !== null && clk.monotonicMs() >= deadline) return false;

    let waiters = this._genDrainWaiters.get(hKey);
    if (!waiters) {
      waiters = new Set();
      this._genDrainWaiters.set(hKey, waiters);
    }
    let onDrain!: () => void;
    const drained = new Promise<boolean>((resolve) => {
      onDrain = () => resolve(true);
    });
    waiters.add(onDrain);
    const timer = new AbortController();
    try {
      if (deadline === null) return await drained;
      const expired = clk.sleepUntilMs(deadline, timer.signal)
        .then(() => (this._genLeases.get(hKey) ?? 0) === 0);
      return await Promise.race([drained, expired]);
    } finally {
      timer.abort();
      waiters.delete(onDrain);
      if (waiters.size === 0 && this._genDrainWaiters.get(hKey) === waiters) {
        this._genDrainWaiters.delete(hKey);
      }
    }
  }

  cancelGeneration(handle: GenerationHandle, reason: CancelReason = 'host_shutdown'): number {
    const hKey = this._handleKey(handle);
    const tokens = [...(this._genTokens.get(hKey) ?? [])];
    const commitTokens = [...(this._genCommitTokens.get(hKey) ?? [])];
    for (const token of tokens) {
      token.cancel(reason);
    }
    for (const token of commitTokens) {
      token.cancel(reason);
    }
    return tokens.length;
  }

  private _validateReplacementSchema(moduleId: string, schema: unknown, label: string): void {
    const validTypes = new Set(['object', 'array', 'string', 'integer', 'number', 'boolean', 'null']);
    const numericKeys = ['minimum', 'maximum', 'exclusiveMinimum', 'exclusiveMaximum', 'multipleOf'] as const;
    const nonnegIntKeys = ['minLength', 'maxLength', 'minItems', 'maxItems', 'minProperties', 'maxProperties'] as const;

    const checkNode = (node: unknown, path: string, depth: number): void => {
      if (depth > 64) {
        throw new InvalidInputError(`Replacement module '${moduleId}' ${label} exceeds max depth`);
      }
      if (typeof node === 'boolean') return;
      if (node == null || typeof node !== 'object' || Array.isArray(node)) {
        throw new InvalidInputError(`Replacement module '${moduleId}' has non-object schema node at ${path}`);
      }
      const rec = node as Record<string, unknown>;
      if ('type' in rec) {
        const t = rec['type'];
        if (typeof t === 'string') {
          if (!validTypes.has(t)) {
            throw new InvalidInputError(`Replacement module '${moduleId}' has invalid ${path}.type: ${t}`);
          }
        } else if (Array.isArray(t)) {
          if (
            t.length === 0 ||
            !t.every((item) => typeof item === 'string' && validTypes.has(item)) ||
            new Set(t).size !== t.length
          ) {
            throw new InvalidInputError(`Replacement module '${moduleId}' has invalid ${path}.type list`);
          }
        } else {
          throw new InvalidInputError(`Replacement module '${moduleId}' has invalid ${path}.type`);
        }
      }
      for (const nk of numericKeys) {
        if (nk in rec && rec[nk] !== undefined) {
          const val = rec[nk];
          if (typeof val !== 'number' || !Number.isFinite(val)) {
            throw new InvalidInputError(`Replacement module '${moduleId}' has invalid ${path}.${nk}`);
          }
          if (nk === 'multipleOf' && val <= 0) {
            throw new InvalidInputError(`Replacement module '${moduleId}' has non-positive ${path}.multipleOf`);
          }
        }
      }
      for (const ik of nonnegIntKeys) {
        if (ik in rec && rec[ik] !== undefined) {
          const val = rec[ik];
          if (typeof val !== 'number' || !Number.isInteger(val) || val < 0) {
            throw new InvalidInputError(`Replacement module '${moduleId}' has invalid ${path}.${ik}`);
          }
        }
      }
      if ('pattern' in rec && rec['pattern'] !== undefined) {
        const pat = rec['pattern'];
        if (typeof pat !== 'string') {
          throw new InvalidInputError(`Replacement module '${moduleId}' has non-string ${path}.pattern`);
        }
        try {
          new RegExp(pat);
        } catch {
          throw new InvalidInputError(`Replacement module '${moduleId}' has invalid regex at ${path}.pattern`);
        }
      }
      if ('enum' in rec && rec['enum'] !== undefined) {
        if (!Array.isArray(rec['enum']) || rec['enum'].length === 0) {
          throw new InvalidInputError(`Replacement module '${moduleId}' has invalid ${path}.enum`);
        }
      }
      if ('uniqueItems' in rec && rec['uniqueItems'] !== undefined && typeof rec['uniqueItems'] !== 'boolean') {
        throw new InvalidInputError(`Replacement module '${moduleId}' has non-boolean ${path}.uniqueItems`);
      }
      if ('required' in rec) {
        const req = rec['required'];
        if (
          !Array.isArray(req) ||
          !req.every((r) => typeof r === 'string') ||
          new Set(req).size !== req.length
        ) {
          throw new InvalidInputError(`Replacement module '${moduleId}' has invalid ${path}.required`);
        }
      }
      if ('dependentRequired' in rec) {
        const dreq = rec['dependentRequired'];
        if (dreq === null || typeof dreq !== 'object' || Array.isArray(dreq)) {
          throw new InvalidInputError(`Replacement module '${moduleId}' has non-object ${path}.dependentRequired`);
        }
        for (const [k, v] of Object.entries(dreq as Record<string, unknown>)) {
          if (
            !Array.isArray(v) ||
            !v.every((item) => typeof item === 'string') ||
            new Set(v).size !== v.length
          ) {
            throw new InvalidInputError(
              `Replacement module '${moduleId}' has invalid ${path}.dependentRequired.${k}`,
            );
          }
        }
      }
      for (const ik of ['minContains', 'maxContains'] as const) {
        if (ik in rec) {
          const val = rec[ik];
          if (typeof val !== 'number' || !Number.isInteger(val) || val < 0) {
            throw new InvalidInputError(`Replacement module '${moduleId}' has invalid ${path}.${ik}`);
          }
        }
      }
      if ('properties' in rec && rec['properties'] !== undefined) {
        const props = rec['properties'];
        if (props === null || typeof props !== 'object' || Array.isArray(props)) {
          throw new InvalidInputError(`Replacement module '${moduleId}' has non-object ${path}.properties`);
        }
        for (const [k, v] of Object.entries(props as Record<string, unknown>)) {
          checkNode(v, `${path}.properties.${k}`, depth + 1);
        }
      }
      if ('patternProperties' in rec && rec['patternProperties'] !== undefined) {
        const pprops = rec['patternProperties'];
        if (pprops === null || typeof pprops !== 'object' || Array.isArray(pprops)) {
          throw new InvalidInputError(`Replacement module '${moduleId}' has non-object ${path}.patternProperties`);
        }
        for (const [patKey, v] of Object.entries(pprops as Record<string, unknown>)) {
          try {
            new RegExp(patKey);
          } catch {
            throw new InvalidInputError(`Replacement module '${moduleId}' has invalid regex key in ${path}.patternProperties`);
          }
          checkNode(v, `${path}.patternProperties.${patKey}`, depth + 1);
        }
      }
      if ('dependentSchemas' in rec && rec['dependentSchemas'] !== undefined) {
        const dschemas = rec['dependentSchemas'];
        if (dschemas === null || typeof dschemas !== 'object' || Array.isArray(dschemas)) {
          throw new InvalidInputError(`Replacement module '${moduleId}' has non-object ${path}.dependentSchemas`);
        }
        for (const [k, v] of Object.entries(dschemas as Record<string, unknown>)) {
          checkNode(v, `${path}.dependentSchemas.${k}`, depth + 1);
        }
      }
      for (const subKey of [
        'additionalProperties',
        'unevaluatedProperties',
        'unevaluatedItems',
        'propertyNames',
        'contains',
        'if',
        'then',
        'else',
      ] as const) {
        if (subKey in rec && rec[subKey] !== undefined) {
          checkNode(rec[subKey], `${path}.${subKey}`, depth + 1);
        }
      }
      if ('items' in rec && rec['items'] !== undefined) {
        if (Array.isArray(rec['items'])) {
          rec['items'].forEach((item, idx) => checkNode(item, `${path}.items[${idx}]`, depth + 1));
        } else {
          checkNode(rec['items'], `${path}.items`, depth + 1);
        }
      }
      for (const comb of ['anyOf', 'oneOf', 'allOf', 'prefixItems'] as const) {
        if (comb in rec && rec[comb] !== undefined) {
          const arr = rec[comb];
          if (!Array.isArray(arr) || arr.length === 0) {
            throw new InvalidInputError(`Replacement module '${moduleId}' has invalid ${path}.${comb}`);
          }
          arr.forEach((sub, idx) => checkNode(sub, `${path}.${comb}[${idx}]`, depth + 1));
        }
      }
      if ('not' in rec && rec['not'] !== undefined) {
        checkNode(rec['not'], `${path}.not`, depth + 1);
      }
      for (const defsKey of ['$defs', 'definitions'] as const) {
        if (defsKey in rec && rec[defsKey] !== undefined) {
          const defs = rec[defsKey];
          if (defs === null || typeof defs !== 'object' || Array.isArray(defs)) {
            throw new InvalidInputError(`Replacement module '${moduleId}' has non-object ${path}.${defsKey}`);
          }
          for (const [k, v] of Object.entries(defs as Record<string, unknown>)) {
            checkNode(v, `${path}.${defsKey}.${k}`, depth + 1);
          }
        }
      }
    };

    if (schema == null || typeof schema !== 'object' || Array.isArray(schema)) {
      throw new InvalidInputError(`Replacement module '${moduleId}' has invalid ${label}: must be an object`);
    }
    checkNode(schema, label, 0);
  }

  commitReplace(reservation: SlotReloadReservation, newModule: unknown): GenerationHandle {
    if (this._shutdown) throw new ModuleReloadConflictError('The module registry is shut down');
    // Validate candidate module structure and schemas before publishing.
    this._assertModuleStructure(reservation.handle.moduleId, newModule);
    const modRec = newModule as Record<string, unknown>;
    this._validateReplacementSchema(
      reservation.handle.moduleId,
      modRec['inputSchema'] ?? modRec['input_schema'],
      'inputSchema',
    );
    this._validateReplacementSchema(
      reservation.handle.moduleId,
      modRec['outputSchema'] ?? modRec['output_schema'],
      'outputSchema',
    );
    const { moduleId, versionSlot, generation } = reservation.handle;
    const slotKey = this._slotKey(moduleId, versionSlot);
    // Candidate metadata getters can re-enter the registry. Finish reading them
    // before the final ownership and generation checks.
    const updatedMeta = mergeModuleMetadata(newModule as Record<string, unknown>, {
      ...snapshotRegistryData(this._slotOverrides.get(slotKey)),
      version: versionSlot,
    });
    if (this._shutdown) throw new ModuleReloadConflictError('The module registry is shut down');
    const active = this._slotReservations.get(slotKey);
    if (!active || active.reservationId !== reservation.reservationId) {
      throw new ModuleReloadConflictError(`Reservation '${reservation.reservationId}' no longer owns '${slotKey}'`);
    }
    const curGen = this._slotGeneration(slotKey);
    if (curGen !== generation) {
      throw new ModuleReloadConflictError(
        `Generation mismatch for '${slotKey}': expected ${generation}, got ${curGen}`,
      );
    }
    const newGen = curGen + 1;
    let slots = this._versionSlots.get(moduleId);
    if (!slots) {
      slots = new Map();
      this._versionSlots.set(moduleId, slots);
    }
    slots.set(versionSlot, newModule);
    const slotMeta = this._versionSlotMeta.get(moduleId);
    if (slotMeta?.has(versionSlot)) slotMeta.set(versionSlot, updatedMeta);
    if (String(this._moduleMeta.get(moduleId)?.['version'] ?? '1.0.0') === versionSlot) {
      this._modules.set(moduleId, newModule);
      this._moduleMeta.set(moduleId, updatedMeta);
    }
    this._schemaCache.delete(moduleId);
    this._slotGenerations.set(slotKey, newGen);
    this._slotReservations.delete(slotKey);
    this._slotClosedAdmissions.delete(slotKey);
    const handle = Object.freeze({ moduleId, versionSlot, generation: newGen });
    this._coreObservers.notify(
      createObservationEvent('registry.replaced', handle.moduleId, {
        versionSlot: handle.versionSlot,
        generation: handle.generation,
      }),
    );
    return handle;
  }

  /** Release reload ownership. Keep the slot closed if readiness could not be restored. */
  abortReload(reservation: SlotReloadReservation, reopenAdmissions = true): void {
    const slotKey = this._slotKey(reservation.handle.moduleId, reservation.handle.versionSlot);
    const active = this._slotReservations.get(slotKey);
    if (active && active.reservationId === reservation.reservationId) {
      this._slotReservations.delete(slotKey);
      if (reopenAdmissions) {
        this._slotClosedAdmissions.delete(slotKey);
      } else if (this._slotGeneration(slotKey) === reservation.handle.generation) {
        this._slotClosedAdmissions.add(slotKey);
      }
    }
  }
}
