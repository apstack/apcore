/**
 * ErrorCodeRegistry for custom module error codes with collision detection (Algorithm A17).
 */

import { ErrorCodes, ModuleError } from './errors.js';
import type { ErrorOptions } from './errors.js';

function createImmutableSet(values: readonly string[]): ReadonlySet<string> {
  const backing = new Set(values);
  const view: ReadonlySet<string> = {
    get size() {
      return backing.size;
    },
    has(value: string) {
      return backing.has(value);
    },
    forEach(callbackfn: (value: string, value2: string, set: ReadonlySet<string>) => void, thisArg?: unknown) {
      backing.forEach((v) => callbackfn.call(thisArg, v, v, view));
    },
    entries() {
      return backing.entries();
    },
    keys() {
      return backing.keys();
    },
    values() {
      return backing.values();
    },
    [Symbol.iterator]() {
      return backing[Symbol.iterator]();
    },
  };
  return Object.freeze(view);
}

const INTERNAL_FRAMEWORK_PREFIXES: readonly string[] = Object.freeze([
  'MODULE_',
  'SCHEMA_',
  'ACL_',
  'GENERAL_',
  'CONFIG_',
  'CIRCULAR_',
  'DEPENDENCY_',
  'CALL_',
  'FUNC_',
  'BINDING_',
  'MIDDLEWARE_',
  'APPROVAL_',
  'VERSION_',
  'ERROR_CODE_',
]);

/** Immutable reserved framework error code prefixes. */
export const FRAMEWORK_ERROR_CODE_PREFIXES: ReadonlySet<string> = createImmutableSet(
  INTERNAL_FRAMEWORK_PREFIXES,
);

function collectFrameworkCodes(): ReadonlySet<string> {
  return new Set(Object.values(ErrorCodes));
}

const FRAMEWORK_CODES = collectFrameworkCodes();

export type OfficialLayerId =
  | 'config'
  | 'runtime'
  | 'ops'
  | 'toolkit'
  | 'packs'
  | 'mcp'
  | 'a2a'
  | 'cli';

/** Official ecosystem layers authorized to register pre-reserved error codes. */
export const OFFICIAL_LAYER_IDS: ReadonlySet<OfficialLayerId> = new Set<OfficialLayerId>([
  'config',
  'runtime',
  'ops',
  'toolkit',
  'packs',
  'mcp',
  'a2a',
  'cli',
]);

/** Private authoritative reservation table (never mutated or directly exposed). */
const _OFFICIAL_LAYER_RESERVED_CODES: Readonly<Record<OfficialLayerId, ReadonlySet<string>>> =
  Object.freeze({
    config: createImmutableSet([
      'CONFIG_NOT_FOUND',
      'CONFIG_INVALID',
      'CONFIG_KEY_RESTRICTED',
      'CONFIG_NAMESPACE_DUPLICATE',
      'CONFIG_NAMESPACE_RESERVED',
      'CONFIG_ENV_PREFIX_CONFLICT',
      'CONFIG_MOUNT_ERROR',
      'CONFIG_BIND_ERROR',
      'CONFIG_ENV_MAP_CONFLICT',
      'ACL_RULE_ERROR',
    ]),
    runtime: createImmutableSet([
      'CIRCUIT_OPEN',
      'CIRCUIT_BREAKER_OPEN',
      'TASK_LIMIT_EXCEEDED',
      'TASK_STORE_UNAVAILABLE',
      'REAPER_ALREADY_RUNNING',
    ]),
    ops: createImmutableSet(['SYS_MODULE_REGISTRATION_FAILED', 'SYS_MODULES_DISABLED']),
    toolkit: createImmutableSet([
      'BINDING_INVALID_TARGET',
      'BINDING_MODULE_NOT_FOUND',
      'BINDING_CALLABLE_NOT_FOUND',
      'BINDING_NOT_CALLABLE',
      'BINDING_SCHEMA_MISSING',
      'BINDING_SCHEMA_INFERENCE_FAILED',
      'BINDING_SCHEMA_MODE_CONFLICT',
      'BINDING_STRICT_SCHEMA_INCOMPATIBLE',
      'BINDING_FILE_INVALID',
    ]),
    packs: createImmutableSet([
      'PACK_ARCHIVE_LIMIT_EXCEEDED',
      'PACK_CONSENT_REQUIRED',
      'PACK_CONTENT_INVALID',
      'PACK_DECRYPTION_FAILED',
      'PACK_DECRYPTION_REQUIRED',
      'PACK_DIGEST_MISMATCH',
      'PACK_DOWNLOAD_FAILED',
      'PACK_INCOMPATIBLE_HOST',
      'PACK_INDEX_CORRUPTED',
      'PACK_INVALID_MANIFEST',
      'PACK_KEY_REVOKED',
      'PACK_KEY_UNKNOWN',
      'PACK_LOCK_LOST',
      'PACK_LOCK_TIMEOUT',
      'PACK_MANIFEST_EXPIRED',
      'PACK_NAMESPACE_DENIED',
      'PACK_NOT_FOUND',
      'PACK_REVOKED',
      'PACK_ROLLBACK_DETECTED',
      'PACK_SEQUENCE_CONFLICT',
      'PACK_SIGNATURE_INVALID',
      'PACK_SOURCE_CONFLICT',
      'PACK_STALE_CANDIDATE',
      'PACK_UNSAFE_PATH',
    ]),
    mcp: createImmutableSet([]),
    a2a: createImmutableSet([]),
    cli: createImmutableSet([]),
  });

/** Immutable public view of Core's static official-layer reservation table. */
export const OFFICIAL_LAYER_RESERVED_CODES: Readonly<Record<OfficialLayerId, ReadonlySet<string>>> =
  _OFFICIAL_LAYER_RESERVED_CODES;

const OFFICIAL_RESERVED_ALL: ReadonlySet<string> = new Set(
  Object.values(_OFFICIAL_LAYER_RESERVED_CODES).flatMap((set) => [...set]),
);

const OFFICIAL_LAYER_AUTHORITY_SEAL = Symbol('apcore.officialLayerAuthoritySeal');
// Module-private WeakMaps enforce non-forgeable, non-copyable, runtime-inaccessible
// capability binding between each ErrorCodeRegistry, its OfficialLayerAuthority, and issued tokens.
const REGISTRY_SECRETS = new WeakMap<ErrorCodeRegistry, symbol>();
const AUTHORITY_SECRETS = new WeakMap<OfficialLayerAuthority, symbol>();
const ISSUED_TOKENS = new WeakMap<
  OfficialLayerToken,
  { readonly secret: symbol; readonly layerId: OfficialLayerId }
>();

export interface OfficialLayerToken {
  readonly layerId: OfficialLayerId;
}

/**
 * Host/bootstrap-only capability minter paired 1:1 with an `ErrorCodeRegistry`.
 *
 * Obtain via `ErrorCodeRegistry.withAuthority()`. Never expose to untrusted module code.
 */
export class OfficialLayerAuthority {
  /** @internal */
  constructor(secret: symbol, seal: symbol) {
    if (seal !== OFFICIAL_LAYER_AUTHORITY_SEAL) {
      throw new Error('OfficialLayerAuthority must be obtained via ErrorCodeRegistry.withAuthority()');
    }
    AUTHORITY_SECRETS.set(this, secret);
  }

  /** Mint a capability token for `layerId` bound exclusively to the paired registry. */
  issue(layerId: OfficialLayerId): OfficialLayerToken {
    if (!OFFICIAL_LAYER_IDS.has(layerId)) {
      throw new Error(`Unknown official layerId: '${String(layerId)}'`);
    }
    const secret = AUTHORITY_SECRETS.get(this);
    if (!secret) {
      throw new Error('Invalid OfficialLayerAuthority');
    }
    const token: OfficialLayerToken = Object.freeze({ layerId });
    ISSUED_TOKENS.set(token, Object.freeze({ secret, layerId }));
    return token;
  }
}

function deepCloneMetadata<T>(value: T): T {
  if (value === null || typeof value !== 'object') {
    return value;
  }
  if (Array.isArray(value)) {
    return value.map((item) => deepCloneMetadata(item)) as unknown as T;
  }
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
    // Use defineProperty so a valid JSON "__proto__" own-property key is preserved without
    // mutating Object.prototype or the target's prototype chain.
    Object.defineProperty(out, k, {
      value: deepCloneMetadata(v),
      enumerable: true,
      writable: true,
      configurable: true,
    });
  }
  return out as T;
}

function deepEqualMetadata(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') {
    return false;
  }
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) {
      if (!deepEqualMetadata(a[i], b[i])) return false;
    }
    return true;
  }
  const recA = a as Record<string, unknown>;
  const recB = b as Record<string, unknown>;
  const keysA = Object.keys(recA).sort();
  const keysB = Object.keys(recB).sort();
  if (keysA.length !== keysB.length) return false;
  for (let i = 0; i < keysA.length; i++) {
    const k = keysA[i]!;
    if (k !== keysB[i] || !deepEqualMetadata(recA[k], recB[k])) return false;
  }
  return true;
}

export class ErrorCodeCollisionError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE: boolean | null = false;

  constructor(code: string, moduleId: string, conflictSource: string, options?: ErrorOptions) {
    super(
      'ERROR_CODE_COLLISION',
      `Error code '${code}' from module '${moduleId}' collides with ${conflictSource}`,
      { errorCode: code, moduleId, conflictSource },
      options?.cause,
      options?.traceId,
      options?.retryable,
      options?.aiGuidance,
      options?.userFixable,
      options?.suggestion,
    );
    this.name = 'ErrorCodeCollisionError';
  }
}

/**
 * Registry for custom module error codes with collision detection.
 *
 * Detects conflicts between module custom error codes and framework/official-layer
 * reserved codes, as well as between modules, and exposes the host/bootstrap-authorized
 * `registerOfficialLayer()` seam for official ecosystem layers.
 */
export class ErrorCodeRegistry {
  private _moduleCodes: Map<string, ReadonlySet<string>> = new Map();
  private _officialLayerCodes: Map<OfficialLayerId, Set<string>> = new Map();
  private _officialRecoveryMetadata: Map<string, Record<string, unknown>> = new Map();
  private _allCodes: Set<string> = new Set(FRAMEWORK_CODES);

  constructor() {
    REGISTRY_SECRETS.set(this, Symbol('apcore.errorCodeRegistrySecret'));
  }

  /** Construct an `ErrorCodeRegistry` paired with its host-only `OfficialLayerAuthority`. */
  static withAuthority(): { registry: ErrorCodeRegistry; authority: OfficialLayerAuthority } {
    const registry = new ErrorCodeRegistry();
    const secret = REGISTRY_SECRETS.get(registry)!;
    const authority = new OfficialLayerAuthority(secret, OFFICIAL_LAYER_AUTHORITY_SEAL);
    return { registry, authority };
  }

  get allCodes(): ReadonlySet<string> {
    return new Set(this._allCodes);
  }

  getRecoveryMetadata(code: string): Record<string, unknown> | null {
    const meta = this._officialRecoveryMetadata.get(code);
    return meta ? deepCloneMetadata(meta) : null;
  }

  registerOfficialLayer(
    token: OfficialLayerToken,
    layerId: OfficialLayerId,
    codes: Iterable<string>,
    recoveryMetadata?: Readonly<Record<string, Readonly<Record<string, unknown>>>>,
  ): void {
    const codeList = [...codes];
    const firstCode = codeList[0] ?? String(layerId);
    const registrySecret = REGISTRY_SECRETS.get(this);
    const issued =
      token != null && typeof token === 'object' ? ISSUED_TOKENS.get(token) : undefined;
    if (
      registrySecret === undefined ||
      issued === undefined ||
      issued.secret !== registrySecret ||
      issued.layerId !== layerId
    ) {
      throw new ErrorCodeCollisionError(firstCode, `official:${String(layerId)}`, 'unauthorized official layer token');
    }
    if (!OFFICIAL_LAYER_IDS.has(layerId)) {
      throw new ErrorCodeCollisionError(firstCode, `official:${String(layerId)}`, 'unknown official layer');
    }
    const allowed = _OFFICIAL_LAYER_RESERVED_CODES[layerId];
    const metaMap = recoveryMetadata ?? {};

    for (const code of codeList) {
      if (!allowed.has(code)) {
        throw new ErrorCodeCollisionError(
          code,
          `official:${layerId}`,
          `not reserved for official layer '${layerId}'`,
        );
      }
      for (const [otherLayer, otherCodes] of this._officialLayerCodes) {
        if (otherLayer !== layerId && otherCodes.has(code)) {
          throw new ErrorCodeCollisionError(code, `official:${layerId}`, `official:${otherLayer}`);
        }
      }
      const existingMeta = this._officialRecoveryMetadata.get(code);
      const incomingMeta = metaMap[code] ?? {};
      if (existingMeta !== undefined && !deepEqualMetadata(existingMeta, incomingMeta)) {
        throw new ErrorCodeCollisionError(
          code,
          `official:${layerId}`,
          `conflicting recovery metadata in official:${layerId}`,
        );
      }
    }

    let layerSet = this._officialLayerCodes.get(layerId);
    if (!layerSet) {
      layerSet = new Set<string>();
      this._officialLayerCodes.set(layerId, layerSet);
    }
    for (const code of codeList) {
      layerSet.add(code);
      this._allCodes.add(code);
      this._officialRecoveryMetadata.set(
        code,
        deepCloneMetadata((metaMap[code] ?? {}) as Record<string, unknown>),
      );
    }
  }

  register(moduleId: string, codes: Set<string>): void {
    for (const code of codes) {
      // Check collision with framework or official-layer reserved codes
      if (FRAMEWORK_CODES.has(code) || OFFICIAL_RESERVED_ALL.has(code)) {
        throw new ErrorCodeCollisionError(code, moduleId, 'framework');
      }
      // Check collision with other modules
      if (this._allCodes.has(code)) {
        const owner = this._findOwner(code);
        if (owner !== moduleId) {
          throw new ErrorCodeCollisionError(code, moduleId, owner ?? 'unknown');
        }
      }
    }

    // Check prefix reservation (reads private immutable INTERNAL_FRAMEWORK_PREFIXES)
    for (const code of codes) {
      for (const prefix of INTERNAL_FRAMEWORK_PREFIXES) {
        if (code.startsWith(prefix)) {
          throw new ErrorCodeCollisionError(code, moduleId, `reserved prefix '${prefix}'`);
        }
      }
    }

    this.unregister(moduleId);
    if (codes.size === 0) return;
    this._moduleCodes.set(moduleId, new Set(codes));
    for (const code of codes) {
      this._allCodes.add(code);
    }
  }

  unregister(moduleId: string): void {
    const codes = this._moduleCodes.get(moduleId);
    if (codes) {
      for (const code of codes) {
        this._allCodes.delete(code);
      }
      this._moduleCodes.delete(moduleId);
    }
  }

  private _findOwner(code: string): string | null {
    for (const [mid, codes] of this._moduleCodes) {
      if (codes.has(code)) return mid;
    }
    return null;
  }
}
