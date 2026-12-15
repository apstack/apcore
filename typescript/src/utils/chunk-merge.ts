import { DEFAULT_STREAM_MERGE_DEPTH } from '../executor-settings.js';

export function isMergeRecord(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== 'object') return false;
  const proto = Object.getPrototypeOf(value);
  return proto === null || proto === Object.prototype;
}

export function copyChunkValue(value: unknown, active = new Map<object, unknown>()): unknown {
  if (!Array.isArray(value) && !isMergeRecord(value)) return value;
  if (active.has(value)) return active.get(value);
  const copy: Record<string, unknown> | unknown[] = Array.isArray(value)
    ? new Array(value.length)
    : {};
  active.set(value, copy);
  for (const [key, item] of Object.entries(value)) {
    Object.defineProperty(copy, key, {
      value: copyChunkValue(item, active),
      writable: true,
      enumerable: true,
      configurable: true,
    });
  }
  active.delete(value);
  return copy;
}

export function deepMergeChunk(
  base: Record<string, unknown>,
  overlay: Record<string, unknown>,
  depth = 0,
  maxDepth: number = DEFAULT_STREAM_MERGE_DEPTH,
): void {
  for (const [key, value] of Object.entries(overlay)) {
    if (
      depth < maxDepth &&
      Object.hasOwn(base, key) &&
      isMergeRecord(base[key]) &&
      isMergeRecord(value)
    ) {
      deepMergeChunk(base[key] as Record<string, unknown>, value, depth + 1, maxDepth);
    } else {
      // At the depth cap, replace rather than recurse. Define own data keys
      // directly so JSON properties cannot invoke inherited setters.
      Object.defineProperty(base, key, {
        value: copyChunkValue(value),
        writable: true,
        enumerable: true,
        configurable: true,
      });
    }
  }
}
