import { InvalidInputError } from './errors.js';
import type { RedactionRules } from './utils/redaction-rules.js';
import { DEFAULT_MAX_CALL_DEPTH, DEFAULT_MAX_MODULE_REPEAT } from './utils/call-chain.js';

export const DEFAULT_TIMEOUT_MS = 30_000;
export const DEFAULT_GLOBAL_TIMEOUT_MS = 60_000;
export const DEFAULT_STREAM_MERGE_DEPTH = 32;

/** Values applied to a single execution or stream, supplied by the host. */
export class ExecutorSettings {
  readonly defaultTimeoutMs: number;
  readonly globalTimeoutMs: number;
  readonly maxStreamMergeDepth: number;
  readonly maxCallDepth: number;
  readonly maxModuleRepeat: number;
  readonly auditRedaction: RedactionRules | null;

  constructor(options: Partial<ExecutorSettings> = {}) {
    this.defaultTimeoutMs = validLimit('defaultTimeoutMs', options.defaultTimeoutMs, DEFAULT_TIMEOUT_MS, 0);
    this.globalTimeoutMs = validLimit('globalTimeoutMs', options.globalTimeoutMs, DEFAULT_GLOBAL_TIMEOUT_MS, 0);
    this.maxStreamMergeDepth = validLimit('maxStreamMergeDepth', options.maxStreamMergeDepth, DEFAULT_STREAM_MERGE_DEPTH, 1);
    this.maxCallDepth = validLimit('maxCallDepth', options.maxCallDepth, DEFAULT_MAX_CALL_DEPTH, 1);
    this.maxModuleRepeat = validLimit('maxModuleRepeat', options.maxModuleRepeat, DEFAULT_MAX_MODULE_REPEAT, 1);
    this.auditRedaction = options.auditRedaction ?? null;
    Object.freeze(this);
  }
}

function validLimit(key: string, value: number | undefined, fallback: number, minimum: 0 | 1): number {
  if (value === undefined) return fallback;
  if (!Number.isSafeInteger(value) || value < minimum) {
    throw new InvalidInputError(`${key} must be ${minimum === 0 ? 'a non-negative' : 'a positive'} integer`);
  }
  return value;
}
