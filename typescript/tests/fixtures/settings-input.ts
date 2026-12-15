import { isAbsolute, resolve, sep } from 'node:path';

/** In-memory host inputs for exercise of the internal Node assembly and registry. */
export class TestConfig {
  readonly projectRoot = process.cwd();
  private readonly values: Record<string, unknown>;

  constructor(values: Record<string, unknown> = {}) {
    this.values = structuredClone(values);
  }

  get(key: string, fallback?: unknown): unknown {
    let current: unknown = this.values;
    for (const part of key.split('.')) {
      if (current == null || typeof current !== 'object' || !Object.hasOwn(current, part)) return fallback;
      current = (current as Record<string, unknown>)[part];
    }
    return current;
  }

  getDeclared(key: string): unknown {
    return this.get(key);
  }

  set(key: string, value: unknown): void {
    const parts = key.split('.');
    let current = this.values;
    for (const part of parts.slice(0, -1)) {
      if (current[part] == null || typeof current[part] !== 'object') current[part] = {};
      current = current[part] as Record<string, unknown>;
    }
    current[parts.at(-1)!] = value;
  }

  resolvePath(path: string): string {
    if (isAbsolute(path)) return path;
    if (path.split('/').includes('..') || path.endsWith('/.') || path.endsWith('/')) {
      return `${this.projectRoot}${sep}${path}`;
    }
    return resolve(this.projectRoot, path);
  }
}
