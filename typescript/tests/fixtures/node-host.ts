/** Node test assembly for the pre-slim source-level integration suite. */
import { buildGovernanceProjection, type AclProvider } from '../../src/acl-provider.js';
import type { GovernedApprovalHandler } from '../../src/approval.js';
import { NoopAuditSink, type AuditFailurePolicy, type AuditSink } from '../../src/audit.js';
import { AllowAllAuthorizer, CallbackAuthorizer, type Authorizer } from '../../src/authorizer.js';
import type { CapabilitySearchProvider } from '../../src/capability-discovery.js';
import { APCore as RuntimeAPCore } from '../../src/client.js';
import type { Clock } from '../../src/clock.js';
import { DependencyVersionMismatchError, ErrorCodes, InvalidInputError, ModuleError, ModuleLoadError } from '../../src/errors.js';
import { Executor } from '../../src/executor.js';
import { ExecutorSettings } from '../../src/executor-settings.js';
import { createRedactionRules } from '../../src/utils/redaction-rules.js';
import type { LifecycleCallbacks } from '../../src/lifecycle.js';
import type { Middleware } from '../../src/middleware/index.js';
import type { ExecutionPolicy } from '../../src/policy.js';
import { createNodeLifecycleCallbacks } from './node-lifecycle.js';
import { createRegistryFilesystem, type RegistryFilesystem } from './node-registry-filesystem.js';
import { resolveEntryPoint } from './legacy-entry-point.js';
import type { DependencyInfo } from '../../src/registry/types.js';
import type { DiscoveredModule } from './discovery-types.js';
import { parseDependencies } from '../../src/registry/metadata-pure.js';
import { detectIdConflicts, validateModule } from '../../src/registry/validation.js';
import { matchesVersionHint } from '../../src/registry/version.js';
import { Registry as RuntimeRegistry, RESERVED_WORDS, isEphemeralModuleId, validateModuleId, type RegistryOptions } from '../../src/registry/registry.js';

export * from './node-host-exports.js';
export { createNodeLifecyclePlugin } from './node-lifecycle.js';

export interface NodeRegistryOptions extends RegistryOptions {
  extensionsDir?: string | null;
  extensionsDirs?: Array<string | Record<string, unknown>> | null;
  idMapPath?: string | null;
  maxDiscoveryDepth?: number;
  followDiscoverySymlinks?: boolean;
  discoveryIgnorePatterns?: readonly string[];
  /** Pass a capability to enable discovery explicitly, or null to use only in-memory operations. */
  filesystem?: RegistryFilesystem | null;
  config?: NodeAssemblyConfig | null;
}

/**
 * Interface for custom module discovery.
 */
export interface Discoverer {
  discover(roots: string[]): Array<{ moduleId: string; module: unknown }> | Promise<Array<{ moduleId: string; module: unknown }>>;
}

interface DiscoveredRegistration {
  readonly sourceFile: string;
  readonly module: unknown;
  readonly metadata: Record<string, unknown>;
}

export class Registry extends RuntimeRegistry {
  private readonly _extensionRoots: Array<Record<string, unknown>>;
  private readonly _filesystem: RegistryFilesystem | null;
  private readonly _maxDiscoveryDepth: number;
  private readonly _followDiscoverySymlinks: boolean;
  private readonly _discoveryIgnorePatterns: readonly string[];
  private readonly _idMapPath: string | null;
  private _idMap: Record<string, Record<string, unknown>> = {};
  private _idMapLoaded = false;
  private _customDiscoverer: Discoverer | null = null;

  constructor(options?: NodeRegistryOptions) {
    super({
      registryNamespace: options?.registryNamespace,
      lifecycleCallbacks: options?.lifecycleCallbacks ?? createNodeLifecycleCallbacks(),
    });
    const config = options?.config ?? null;
    this._filesystem = options?.filesystem === undefined ? createRegistryFilesystem() : options.filesystem;
    const extensionsDir = options?.extensionsDir ?? null;
    const extensionsDirs = options?.extensionsDirs ?? null;

    if (extensionsDir !== null && extensionsDirs !== null) {
      throw new InvalidInputError('Cannot specify both extensionsDir and extensionsDirs');
    }

    if (extensionsDir !== null) {
      this._extensionRoots = [{ root: extensionsDir }];
    } else if (extensionsDirs !== null) {
      this._extensionRoots = extensionsDirs.map((item) =>
        typeof item === 'string' ? { root: item } : item,
      );
    } else {
      this._extensionRoots = config === null ? [{ root: './extensions' }] : rootsFromConfig(config);
    }

    this._idMapPath = options?.idMapPath ?? idMapFromConfig(config);
    this._maxDiscoveryDepth = options?.maxDiscoveryDepth ?? (config?.get('extensions.max_depth') as number | undefined) ?? 8;
    this._followDiscoverySymlinks = options?.followDiscoverySymlinks ?? (config?.get('extensions.follow_symlinks') as boolean | undefined) ?? false;
    this._discoveryIgnorePatterns = [...(options?.discoveryIgnorePatterns ?? (config?.get('extensions.ignore_patterns') as string[] | undefined) ?? [])];
  }

  private _requireFilesystem(): RegistryFilesystem {
    const filesystem = this._filesystem;
    if (filesystem === null) {
      throw new Error('Filesystem registry operations require a discovery extension. Register modules programmatically without it.');
    }
    return filesystem;
  }

  /** Lazily load the ID map from disk on first discover(). */
  private async _ensureIdMap(): Promise<void> {
    if (this._idMapLoaded || this._idMapPath === null) return;
    this._idMap = this._requireFilesystem().loadIdMap(this._idMapPath);
    this._idMapLoaded = true;
  }

  setDiscoverer(discoverer: Discoverer): void {
    this._customDiscoverer = discoverer;
  }

  async discover(options?: { reloadFiles?: readonly string[] }): Promise<number> {
    this['_assertOpen']();
    if (this._customDiscoverer !== null) {
      return this._registerCustomDiscovery(await this._customDiscoverer.discover(this._extensionRoots.map((entry) => entry['root'] as string)));
    }
    return this._discoverDefault(new Set(options?.reloadFiles));
  }

  /**
   * Default discovery pipeline (D-32 — 8 canonical stages, mirroring
   * apcore-rust `default_discoverer.rs`):
   *
   *   1. _ensureIdMap            — lazy-load the optional id_map.json
   *   2. _scanRoots              — walk extension roots
   *   3. _applyIdMapOverrides    — rewrite canonical IDs from the map
   *   4. _loadAllMetadata        — load each module's `module.yaml`
   *   5. _resolveAllEntryPoints  — import the JS/TS entry point
   *   6. _validateAll            — run module/custom validators
   *   7. _filterIdConflicts      — batch-drop conflicting / invalid IDs
   *   8. _resolveLoadOrder + _registerInOrder
   *                              — topological sort then register.
   */
  private async _discoverDefault(reloadFiles: ReadonlySet<string>): Promise<number> {
    await this._ensureIdMap();
    const discovered = await this._scanRoots();
    await this._applyIdMapOverrides(discovered);
    this._rejectEphemeralDiscoveries(discovered.map(({ canonicalId }) => canonicalId));

    const rawMetadata = await this._loadAllMetadata(discovered);
    const resolvedModules = await this._resolveAllEntryPoints(discovered, rawMetadata, reloadFiles);
    const validModules = await this._validateAll(resolvedModules);
    const filteredModules = this._filterIdConflicts(validModules);
    const loadOrder = this._resolveLoadOrder(filteredModules);
    return this._registerInOrder(loadOrder, filteredModules);
  }

  private async _scanRoots(): Promise<DiscoveredModule[]> {
    const maxDepth = this._maxDiscoveryDepth;
    const followSymlinks = this._followDiscoverySymlinks;
    const ignorePatterns = this._discoveryIgnorePatterns;

    const hasNamespace = this._extensionRoots.some((r) => 'namespace' in r);
    if (this._extensionRoots.length > 1 || hasNamespace) {
      return this._requireFilesystem().scanMultiRoot(this._extensionRoots, maxDepth, followSymlinks, ignorePatterns);
    }
    return this._requireFilesystem().scanExtensions(
      this._extensionRoots[0]['root'] as string,
      maxDepth,
      followSymlinks,
      ignorePatterns,
    );
  }

  private async _applyIdMapOverrides(discovered: DiscoveredModule[]): Promise<void> {
    if (Object.keys(this._idMap).length === 0) return;

    const { fs: nodeFs, path: nodePath } = this._requireFilesystem();
    const resolvedRoots = this._extensionRoots.map((entry) => {
      const root = entry['root'] as string;
      return nodePath.isAbsolute(root) ? root : nodePath.resolve(root);
    });
    for (const dm of discovered) {
      for (const root of resolvedRoots) {
        try {
          // D-127: `filePath` is a canonical REAL path, so the root it is
          // measured against has to be one too. `resolve()` normalises `..` and
          // makes a path absolute; it does not resolve symlinks — so under a
          // root with a symlinked ancestor (`/var` -> `/private/var` on macOS)
          // the prefix test failed and every override was silently skipped.
          // A silently-skipped override is the worst shape for this surface:
          // the map loads, the discovery succeeds, and the IDs are simply not
          // the ones the operator declared.
          let rootReal: string;
          try {
            rootReal = nodeFs.realpathSync.native(root);
          } catch {
            rootReal = root;
          }
          const relPath = dm.filePath.startsWith(rootReal)
            ? dm.filePath.slice(rootReal.length + 1)
            : null;
          if (relPath && relPath in this._idMap) {
            const rawId = this._idMap[relPath]['id'];
            if (typeof rawId === 'string' && rawId.length > 0) {
              dm.canonicalId = rawId;
            } else {
              console.warn(`[apcore:registry] ID map entry for '${relPath}' has invalid 'id' field (got ${typeof rawId}), skipping override`);
            }
            break;
          }
        } catch (e) {
          console.warn(`[apcore:registry] Failed to apply ID map for ${dm.canonicalId}:`, e);
          continue;
        }
      }
    }
  }

  private async _loadAllMetadata(
    discovered: DiscoveredModule[],
  ): Promise<Map<DiscoveredModule, Record<string, unknown>>> {
    const rawMetadata = new Map<DiscoveredModule, Record<string, unknown>>();
    for (const dm of discovered) {
      rawMetadata.set(dm, dm.metaPath ? this._requireFilesystem().loadMetadata(dm.metaPath) : {});
    }
    return rawMetadata;
  }

  private async _resolveAllEntryPoints(
    discovered: DiscoveredModule[],
    rawMetadata: Map<DiscoveredModule, Record<string, unknown>>,
    reloadFiles: ReadonlySet<string>,
  ): Promise<Array<[string, DiscoveredRegistration]>> {
    const resolvedModules: Array<[string, DiscoveredRegistration]> = [];
    for (const dm of discovered) {
      const metadata = rawMetadata.get(dm) ?? {};
      try {
        const specifier = this._requireFilesystem().entryPointSpecifier(dm.filePath, reloadFiles.has(dm.filePath));
        const module = await resolveEntryPoint(dm.filePath, metadata, specifier);
        resolvedModules.push([dm.canonicalId, { module, metadata, sourceFile: dm.filePath }]);
      } catch (e) {
        console.warn(`[apcore:registry] Failed to resolve entry point for ${dm.canonicalId}:`, e);
      }
    }
    return resolvedModules;
  }

  /** Apply custom candidates through the registration checks. */
  private async _registerCustomDiscovery(customModules: unknown): Promise<number> {
    this['_assertOpen']();

    if (!Array.isArray(customModules)) {
      console.warn(
        `[apcore:registry] Custom discoverer returned non-array (${typeof customModules}); expected Array<{moduleId, module}>. Ignoring.`,
      );
      return 0;
    }

    let count = 0;
    for (const entry of customModules) {
      if (entry === null || typeof entry !== 'object') {
        console.warn(
          `[apcore:registry] Malformed entry from custom discoverer (expected object, got ${entry === null ? 'null' : typeof entry}); skipping.`,
        );
        continue;
      }

      const { moduleId, module: mod } = entry as { moduleId?: unknown; module?: unknown };
      if (typeof moduleId !== 'string' || mod === undefined) {
        console.warn(
          `[apcore:registry] Malformed entry from custom discoverer (missing 'moduleId' string or 'module'); skipping.`,
        );
        continue;
      }

      // Apply custom validator if set
      if (this['_customValidator'] !== null) {
        const errors = await this['_customValidator'].validate(mod);
        if (errors.length > 0) {
          console.warn(
            `[apcore:registry] Custom validator rejected module '${moduleId}': ${errors.join('; ')}`,
          );
          continue;
        }
      }

      // PROTOCOL_SPEC §2.7 ID validation — sync finding A-D-102.
      // Mirrors apcore-python `Registry._discover_custom` which calls
      // `_validate_module_id` before registration. Invalid IDs are skipped
      // with a warning rather than aborting the whole discover run.
      try {
        validateModuleId(moduleId, false);
      } catch (e) {
        console.warn(
          `[apcore:registry] Skipping custom-discovered module with invalid ID '${moduleId}': ${(e as Error).message}`,
        );
        continue;
      }

      // protocol-spec §2.5.1: filesystem /
      // discoverer paths MUST reject `ephemeral.*` IDs. The custom
      // discoverer is functionally a discovery path too, so the same
      // contract applies — ephemeral.* must land via Registry.register().
      if (isEphemeralModuleId(moduleId)) {
        console.warn(
          `[apcore:registry] Skipping custom-discovered module '${moduleId}': ` +
          `'ephemeral.*' is reserved for programmatic registration via ` +
          `Registry.register(). See protocol-spec §2.5.1`,
        );
        continue;
      }

      try {
        this['_assertModuleStructure'](moduleId, mod);
        this['_assertNoIdConflict'](moduleId);
        await this['_registerWithOnLoad'](moduleId, mod, null, null);
        count++;
      } catch (e) {
        console.warn(`[apcore:registry] Failed to register custom-discovered module '${moduleId}':`, e);
      }
    }

    return count;
  }

  /**
   * Reject filesystem-derived IDs that fall in the reserved `ephemeral.*`
   * namespace.
   *
   * Per protocol-spec §2.5.1, `ephemeral.*` is reserved for
   * programmatically-registered modules synthesized at runtime. Any
   * filesystem layout that produces such an ID is a configuration error —
   * either the directory is misnamed or the namespace prefix is being
   * misused. We surface this as an `InvalidInputError` so callers cannot
   * accidentally pollute the registry with filesystem-rooted ephemerals.
   *
   * Mirrors apcore-python `Registry._reject_ephemeral_discoveries`.
   */
  private _rejectEphemeralDiscoveries(
    moduleIds: readonly string[],
  ): void {
    const offenders = moduleIds.filter(isEphemeralModuleId);
    if (offenders.length === 0) return;
    const ids = [...new Set(offenders)].sort();
    throw new InvalidInputError(
      `Filesystem discovery produced module ID(s) in the reserved ` +
      `'ephemeral.*' namespace: ${JSON.stringify(ids)}. The ephemeral.* ` +
      `namespace is reserved for programmatically-registered modules and ` +
      `may only be used via Registry.register(). Rename the offending ` +
      `directory or extension namespace.`,
      undefined,
      ErrorCodes.INVALID_MODULE_ID,
    );
  }

  private async _validateAll(
    resolvedModules: Array<[string, DiscoveredRegistration]>,
  ): Promise<Array<[string, DiscoveredRegistration]>> {
    const validModules: Array<[string, DiscoveredRegistration]> = [];
    for (const entry of resolvedModules) {
      const { module } = entry[1];
      if (this['_customValidator'] !== null) {
        const errors = await this['_customValidator'].validate(module);
        if (errors.length === 0) {
          validModules.push(entry);
        }
      } else if (validateModule(module, { allowStaticSchemas: false }).length === 0) {
        validModules.push(entry);
      }
    }
    return validModules;
  }

  /**
   * Stage 7 (D-32) — batch-drop modules with invalid or conflicting IDs.
   *
   * Mirrors apcore-python `_filter_id_conflicts` and apcore-rust
   * `default_discoverer::filter_id_conflicts`. Two failure modes drop a
   * module here (warn + skip) rather than aborting the whole batch:
   *   - PROTOCOL_SPEC §2.7 ID validation (empty / pattern / length /
   *     reserved-word first segment), and
   *   - Algorithm A03 conflict detection (duplicate against an existing
   *     registration, lowercase collision, reserved-word collision).
   *
   * Soft-severity conflicts (e.g. case-insensitive match against an
   * already-registered ID at `warn` level) are NOT dropped here — the
   * warning is logged and the module flows through to registration so
   * existing behaviour is preserved. Only `error`-severity conflicts and
   * invalid IDs are filtered out.
   *
   * Keep candidates distinct until this stage so repeated IDs cannot erase
   * an earlier module or its metadata before conflict detection.
   */
  private _filterIdConflicts<T>(validModules: Iterable<[string, T]>): Map<string, T> {
    const filtered = new Map<string, T>();
    // Track within-batch IDs (case-insensitive) so two newly-discovered
    // modules whose IDs collide on lowercase don't both slip through.
    const batchLowercase = new Map(this.moduleIds.map((id) => [id.toLowerCase(), id]));
    const batchIds = new Set(this.moduleIds);

    for (const [modId, mod] of validModules) {
      try {
        validateModuleId(modId, false);
      } catch (e) {
        console.warn(
          `[apcore:registry] Skipping discovered module with invalid ID '${modId}': ${(e as Error).message}`,
        );
        continue;
      }

      const conflict = detectIdConflicts(
        modId,
        batchIds,
        RESERVED_WORDS,
        batchLowercase,
      );
      if (conflict !== null) {
        if (conflict.severity === 'error') {
          console.warn(
            `[apcore:registry] Skipping discovered module '${modId}' due to ID conflict: ${conflict.message}`,
          );
          continue;
        }
        // Soft severity — log but keep the module.
        console.warn(`[apcore:registry] ID conflict: ${conflict.message}`);
      }

      filtered.set(modId, mod);
      batchIds.add(modId);
      batchLowercase.set(modId.toLowerCase(), modId);
    }

    return filtered;
  }

  private _resolveLoadOrder(
    validModules: Map<string, DiscoveredRegistration>,
  ): string[] {
    const modulesWithDeps: Array<[string, DependencyInfo[]]> = [];
    const moduleVersions = new Map<string, string>();
    for (const [modId, { module, metadata: meta }] of validModules) {
      const depsRaw = (meta['dependencies'] as Array<Record<string, unknown>>) ?? [];
      modulesWithDeps.push([modId, depsRaw.length > 0 ? parseDependencies(depsRaw) : []]);
      const yamlVersion = meta['version'];
      const codeVersion = (module as { version?: unknown })?.version;
      const resolvedVersion =
        (typeof yamlVersion === 'string' && yamlVersion) ||
        (typeof codeVersion === 'string' && codeVersion) ||
        '1.0.0';
      moduleVersions.set(modId, resolvedVersion);
    }
    // Include already-registered modules so inter-batch version constraints
    // resolve against the live registry too.
    for (const existingId of this.moduleIds) {
      const existingMod = this.get(existingId);
      if (!moduleVersions.has(existingId)) {
        const existingVersion = (existingMod as { version?: unknown })?.version;
        if (typeof existingVersion === 'string') {
          moduleVersions.set(existingId, existingVersion);
        }
      }
    }
    // Core no longer owns the dependency graph; registry boot order follows the
    // discovered batch order. Host discovery in apcore-kit applies graph order.
    void moduleVersions;
    return modulesWithDeps.map(([id]) => id);
  }

  private async _registerInOrder(
    loadOrder: string[],
    validModules: Map<string, DiscoveredRegistration>,
  ): Promise<number> {
    let count = 0;
    for (const moduleId of loadOrder) {
      const candidate = validModules.get(moduleId);
      if (candidate === undefined) continue;
      const { module, metadata, sourceFile } = candidate;
      try {
        const dependencies = parseDependencies((metadata['dependencies'] as Array<Record<string, unknown>>) ?? []);
        const dependencyFailure = () => this._discoveryDependencyError(moduleId, dependencies);
        const error = dependencyFailure();
        if (error) {
          this['_emitModuleLoadFailed'](moduleId, error);
          throw error;
        }
        for (const dep of dependencies) {
          if (dep.optional && validModules.has(dep.moduleId) && !this.has(dep.moduleId)) {
            console.warn(`[apcore:registry] Module '${moduleId}' is loading without optional dependency '${dep.moduleId}'`);
          }
        }
        this['_assertModuleStructure'](moduleId, module);
        this['_assertNoIdConflict'](moduleId);
        await this['_registerWithOnLoad'](moduleId, module, null, metadata, {
          sourceFile,
          beforePublish: () => {
            const failure = dependencyFailure();
            if (failure !== null) throw failure;
          },
        });
        count++;
      } catch (error) {
        console.warn(`[apcore:registry] Failed to load ${moduleId}, skipping:`, error);
      }
    }
    return count;
  }

  private _discoveryDependencyError(moduleId: string, dependencies: DependencyInfo[]): ModuleError | null {
    for (const dependency of dependencies) {
      if (dependency.optional) continue;
      if (!this.has(dependency.moduleId)) {
        return new ModuleLoadError(moduleId, `Required dependency '${dependency.moduleId}' did not load`);
      }
      const version = this.getDefinition(dependency.moduleId)?.version;
      const actual = typeof version === 'string' ? version : '1.0.0';
      if (dependency.version && !matchesVersionHint(actual, dependency.version)) {
        return new DependencyVersionMismatchError(moduleId, dependency.moduleId, dependency.version, actual);
      }
    }
    return null;
  }

  async reload(): Promise<number> {
    return this.discover();
  }

}

/** Optional services used to assemble an APCore instance. */
interface NodeAssemblyConfig {
  get(key: string, fallback?: unknown): unknown;
  getDeclared(key: string): unknown;
  resolvePath(value: string): string;
}

/** `id_map.overrides` resolved against the project root, or `null`. */
function idMapFromConfig(config: NodeAssemblyConfig | null): string | null {
  if (config === null) return null;
  const declared = config.get('id_map.overrides');
  if (typeof declared !== 'string' || declared.trim() === '') return null;
  return config.resolvePath(declared);
}


/**
 * `extensions.roots` if declared, else `extensions.root`, else the default.
 *
 * Both element shapes `$defs/ExtensionsConfig` admits are accepted: a bare path
 * string and an object carrying an explicit `namespace`.
 *
 * **Every entry gets a namespace here**, derived from the last path segment
 * when the entry does not name one — the same value `scanMultiRoot` would
 * derive. Deriving it at this door rather than leaving it to the scanner is
 * what makes a ONE-element `roots` list behave like an n-element one: the scan
 * dispatches on "more than one root or any namespace", so a lone
 * `roots: ['./beta']` would otherwise take the single-root branch and prefix
 * nothing. Nothing in the schema makes a one-element list special, and `roots`
 * versus `root` is the whole distinction between namespaced and
 * backward-compatible mode.
 *
 * A `roots` list that is present but yields no usable entry falls through to
 * the single-root branch rather than scanning nothing: an empty list is a
 * configuration that discovers no modules, and silently discovering none is the
 * failure this whole audit is about.
 */
function lastSegment(p: string): string {
  const trimmed = p.replace(/[\\/]+$/, '');
  const idx = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  return idx === -1 ? trimmed : trimmed.slice(idx + 1);
}

function rootsFromConfig(config: NodeAssemblyConfig): Array<Record<string, unknown>> {
  const declared = config.get('extensions.roots');
  if (Array.isArray(declared)) {
    const entries: Array<Record<string, unknown>> = [];
    for (const item of declared) {
      if (typeof item === 'string' && item.trim() !== '') {
        const root = config.resolvePath(item);
        entries.push({ root, namespace: lastSegment(root) });
      } else if (item !== null && typeof item === 'object') {
        const record = item as Record<string, unknown>;
        if (typeof record['root'] === 'string' && record['root'] !== '') {
          const root = config.resolvePath(record['root']);
          const explicit = record['namespace'];
          entries.push({
            root,
            namespace:
              typeof explicit === 'string' && explicit !== ''
                ? explicit
                : lastSegment(root),
          });
        }
      }
    }
    if (entries.length > 0) return entries;
    if (declared.length > 0) {
      console.warn(
        `[apcore:registry] extensions.roots is declared with ${declared.length} ` +
          `entry/entries and none of them names a root, so it was ignored and ` +
          `extensions.root is used instead. An entry is either a path string or an ` +
          `object with a 'root' key.`,
      );
    }
  }
  const extRoot = config.get('extensions.root');
  const root = typeof extRoot === 'string' && extRoot !== ''
    ? extRoot
    : './extensions';
  return [{ root: config.resolvePath(root) }];
}


export interface APCorePlugin {
  readonly createRegistry?: (config: NodeAssemblyConfig | null, callbacks?: LifecycleCallbacks) => RuntimeRegistry;
  readonly createLifecycleCallbacks?: () => LifecycleCallbacks;
  readonly discoverAcl?: (config: NodeAssemblyConfig) => AclProvider | null;
}

function pluginCapability<K extends keyof APCorePlugin>(
  plugins: readonly APCorePlugin[] | undefined, key: K,
): APCorePlugin[K] {
  const capabilities = (plugins ?? []).map(plugin => plugin[key]).filter(capability => capability !== undefined);
  if (capabilities.length > 1) {
    throw new InvalidInputError(`Multiple APCore plugins provide '${key}'`);
  }
  return capabilities[0];
}

/** @internal Options for the explicit Node assembly during migration. */
export interface LegacyAPCoreOptions {
  /** Optional instance-owned services. A supplied executor or registry takes precedence. */
  plugins?: readonly APCorePlugin[];
  registry?: RuntimeRegistry;
  executor?: Executor;
  config?: NodeAssemblyConfig;
  /**
   * Optional ExecutionPolicy with execution-time governance overrides
   * (apcore#76 RFC pilot). Applied to the auto-created Executor's approval
   * gate. Ignored when the caller supplies their own `executor` — wire the
   * policy on that Executor directly (parity with config-driven ACL discovery).
   */
  policy?: ExecutionPolicy;
  /** Optional candidate ranker for a client-owned executor. */
  capabilitySearchProvider?: CapabilitySearchProvider;
  /** Optional 0.35 Governed Assembly Mode configuration. */
  governed?: boolean;
  authorizer?: Authorizer | null;
  governedApprovalHandler?: GovernedApprovalHandler | null;
  auditSink?: AuditSink | null;
  auditFailurePolicy?: AuditFailurePolicy;
  clock?: Clock | null;
  middlewares?: readonly Middleware[];
}

/** @internal Translate the outgoing Node assembly config into runtime settings. */
export function legacyExecutorSettings(config: { get(key: string): unknown } | null | undefined): ExecutorSettings {
  const mergeDepth = config?.get('stream.max_merge_depth');
  return new ExecutorSettings({
    defaultTimeoutMs: (config?.get('executor.default_timeout') ?? undefined) as number | undefined,
    globalTimeoutMs: (config?.get('executor.global_timeout') ?? undefined) as number | undefined,
    maxCallDepth: (config?.get('executor.max_call_depth') ?? undefined) as number | undefined,
    maxModuleRepeat: (config?.get('executor.max_module_repeat') ?? undefined) as number | undefined,
    maxStreamMergeDepth: typeof mergeDepth === 'number' && Number.isSafeInteger(mergeDepth) && mergeDepth > 0
      ? mergeDepth : undefined,
    auditRedaction: config == null ? null : createRedactionRules({
      sensitiveKeys: (config.get('obs.redaction.sensitive_keys') ?? config.get('observability.redaction.field_patterns')) as string[] | undefined,
      regexPatterns: (config.get('obs.redaction.regex_patterns') ?? config.get('observability.redaction.value_patterns')) as string[] | undefined,
      replacement: (config.get('obs.redaction.replacement') ?? config.get('observability.redaction.replacement')) as string | undefined,
      maxRegexScanLength: config.get('obs.redaction.max_regex_scan_length') as number | undefined,
    }),
  });
}

function assembleExecutor(options?: LegacyAPCoreOptions): Executor {
  const config = options?.config ?? null;
  const prebuiltExecutor = options?.executor;
  const createRegistry = pluginCapability(options?.plugins, 'createRegistry');
  const discoverAcl = pluginCapability(options?.plugins, 'discoverAcl');

  const suppliedRegistry = prebuiltExecutor?.registry ?? options?.registry;
  const callbacks = suppliedRegistry === undefined
    ? pluginCapability(options?.plugins, 'createLifecycleCallbacks')?.()
    : undefined;
  const registry = suppliedRegistry
    ?? createRegistry?.(config, callbacks)
    ?? new Registry({ config, lifecycleCallbacks: callbacks });
  if (prebuiltExecutor !== undefined) return prebuiltExecutor;

  let discoveredAuthorizer: Authorizer | undefined;
  if (config !== null) {
    const aclRoot = config.getDeclared('acl.root');
    if (discoverAcl === undefined && aclRoot != null && aclRoot !== '') {
      throw new InvalidInputError('Configured ACL paths require an ACL discovery plugin or a configured executor');
    }
    const discovered = discoverAcl?.(config);
    if (discovered != null) {
      discoveredAuthorizer = new CallbackAuthorizer(
        async (request) => {
          const args = [
            request.callerId, request.moduleId, request.context,
            { arguments: buildGovernanceProjection(request.inputs) },
          ] as const;
          const decision = discovered.asyncCheckAccess === undefined
            ? discovered.checkAccess(...args)
            : await discovered.asyncCheckAccess(...args);
          return { verdict: decision.access, approvalRequired: decision.approvalRequired };
        },
        (moduleId, _descriptor, context) => {
          const decision = discovered.evaluateVisibility?.(context.callerId, moduleId, context);
          const visible = decision?.visible ?? discovered.checkAccess(context.callerId, moduleId, context).access === 'allow';
          return { visible, accessHint: visible ? 'allowed' : 'denied' };
        },
      );
    }
  }

  return new Executor({
      registry,
      ...(config !== null
        ? { settingsProvider: () => legacyExecutorSettings(config) }
        : { settings: legacyExecutorSettings(config) }),
      // Execution-time governance overrides for the approval gate (apcore#76).
      policy: options?.policy ?? null,
      capabilitySearchProvider: options?.capabilitySearchProvider,
      ...(options?.middlewares ? { middlewares: [...options.middlewares] } : {}),
      authorizer: options?.authorizer === undefined
        ? discoveredAuthorizer ?? new AllowAllAuthorizer()
        : options.authorizer,
      ...(options?.governedApprovalHandler !== undefined
        ? { governedApprovalHandler: options.governedApprovalHandler }
        : {}),
      auditSink: options?.auditSink === undefined ? new NoopAuditSink() : options.auditSink,
      ...(options?.auditFailurePolicy !== undefined
        ? { auditFailurePolicy: options.auditFailurePolicy }
        : {}),
      ...(options?.clock !== undefined ? { clock: options.clock } : {}),
  });
}

/** Assemble the supported Node capabilities for this client. */
export class APCore extends RuntimeAPCore {
  readonly config: LegacyAPCoreOptions['config'] | null;

  constructor(options?: LegacyAPCoreOptions) {
    super(undefined, assembleExecutor(options));
    this.config = options?.config ?? null;
  }

  async discover(): Promise<number> {
    const registry = this.registry;
    if (!(registry instanceof Registry)) throw new InvalidInputError('Node discovery requires the Node test registry');
    return registry.discover();
  }
}
