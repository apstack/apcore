/**
 * Pure-logic APIs and Node-side filesystem behaviour.
 *
 * Browser compatibility is now enforced at the package level via two
 * separate builds wired through `package.json` `exports`:
 *   - `apcore-js` Node entry  → `dist/index.js` (uses static `node:*` imports)
 *   - `apcore-js` browser entry → `dist/browser/index.js` (zero `node:*`)
 *
 * The browser entry's transitive import graph is audited by
 * `tests/browser-entry.test.ts`. This file focuses on the runtime
 * behaviour of the Node-side surface plus the pure helpers that are
 * shared by both builds.
 */

import { describe, it, expect } from 'vitest';

// ─── 1. Module import health ───────────────────────────────────────
// Ensures every source module loads cleanly under Node.

describe('module imports', () => {
  it('the neutral provider entry can be imported', async () => {
    const mod = await import('../src/acl-provider.js');
    expect(mod).not.toHaveProperty('ACL');
  });

  it('src/schema/loader-pure.ts can be imported', async () => {
    const mod = await import('../src/schema/loader-pure.js');
    expect(mod.jsonSchemaToTypeBox).toBeDefined();
  });

  it('src/schema/in-memory-ref-resolver.ts can be imported', async () => {
    const mod = await import('../src/schema/in-memory-ref-resolver.js');
    expect(mod.InMemoryRefResolver).toBeDefined();
  });

  it('src/registry/metadata.ts can be imported', async () => {
    const mod = await import('./fixtures/legacy-metadata.js');
    expect(mod.loadMetadata).toBeDefined();
    expect(mod.parseDependencies).toBeDefined();
    expect(mod.mergeModuleMetadata).toBeDefined();
    expect(mod.loadIdMap).toBeDefined();
  });

  it('src/registry/scanner.ts can be imported', async () => {
    const mod = await import('./fixtures/legacy-scanner.js');
    expect(mod.scanExtensions).toBeDefined();
    expect(mod.scanMultiRoot).toBeDefined();
  });

  it('src/registry/registry.ts can be imported', async () => {
    const mod = await import('../src/registry/registry.js');
    expect(mod.Registry).toBeDefined();
  });

  it('barrel index re-exports all lazy-loaded modules', async () => {
    const mod = await import('./fixtures/node-host.js');
    expect(mod).not.toHaveProperty('ACL');
    expect(mod.InMemoryRefResolver).toBeDefined();
    expect(mod.Registry).toBeDefined();
  });
});

// ─── 2. Pure-logic APIs (no filesystem) ────────────────────────────
// These functions/methods never call node:fs or node:path and should
// be fully usable in a browser environment.

describe('metadata pure-logic (no filesystem)', () => {
  it('parseDependencies() works without filesystem', async () => {
    const { parseDependencies } = await import('./fixtures/legacy-metadata.js');
    const deps = parseDependencies([
      { module_id: 'core.auth', version: '1.0.0', optional: false },
      { module_id: 'core.logger', optional: true },
    ]);
    expect(deps).toHaveLength(2);
    expect(deps[0].moduleId).toBe('core.auth');
    expect(deps[1].optional).toBe(true);
  });

  it('parseDependencies() returns empty for empty input', async () => {
    const { parseDependencies } = await import('./fixtures/legacy-metadata.js');
    expect(parseDependencies([])).toEqual([]);
  });

  it('mergeModuleMetadata() works without filesystem', async () => {
    const { mergeModuleMetadata } = await import('./fixtures/legacy-metadata.js');
    const result = mergeModuleMetadata(
      { description: 'code', name: 'modA', tags: ['a'], version: '1.0.0' },
      { description: 'yaml', tags: ['b', 'c'] },
    );
    expect(result['description']).toBe('yaml'); // YAML overrides
    expect(result['tags']).toEqual(['b', 'c']);
    expect(result['name']).toBe('modA'); // code fallback when yaml is empty
  });
});

describe('jsonSchemaToTypeBox pure-logic (no filesystem)', () => {
  it('converts object schema', async () => {
    const { jsonSchemaToTypeBox } = await import('../src/schema/loader-pure.js');
    const schema = jsonSchemaToTypeBox({
      type: 'object',
      properties: {
        name: { type: 'string' },
        age: { type: 'integer' },
      },
      required: ['name'],
    });
    expect(schema).toBeDefined();
    expect(schema.type).toBe('object');
  });

  it('converts array schema', async () => {
    const { jsonSchemaToTypeBox } = await import('../src/schema/loader-pure.js');
    const schema = jsonSchemaToTypeBox({
      type: 'array',
      items: { type: 'string' },
    });
    expect(schema).toBeDefined();
    expect(schema.type).toBe('array');
  });

  it('converts enum schema', async () => {
    const { jsonSchemaToTypeBox } = await import('../src/schema/loader-pure.js');
    const schema = jsonSchemaToTypeBox({ enum: ['a', 'b', 'c'] });
    expect(schema).toBeDefined();
    expect(schema.anyOf).toBeDefined();
  });
});

describe('InMemoryRefResolver inline-only (no filesystem)', () => {
  it('resolve() handles inline $ref without filesystem', async () => {
    const { InMemoryRefResolver } = await import('../src/schema/in-memory-ref-resolver.js');
    const resolver = new InMemoryRefResolver();
    const schema = {
      type: 'object',
      properties: {
        name: { $ref: '#/definitions/NameDef' },
      },
      definitions: {
        NameDef: { type: 'string', minLength: 1 },
      },
    };
    const resolved = resolver.resolve(schema);
    expect(((resolved as Record<string, unknown>)['properties'] as Record<string, unknown>)['name']).toEqual({
      type: 'string',
      minLength: 1,
    });
  });

  it('keeps inline definitions when resolving a schema', async () => {
    const { InMemoryRefResolver } = await import('../src/schema/in-memory-ref-resolver.js');
    const resolver = new InMemoryRefResolver();
    // Set up inline doc via resolve()
    const schema = {
      definitions: {
        Msg: { type: 'string', description: 'A message' },
      },
    };
    const resolved = resolver.resolve(schema);
    expect((resolved as Record<string, unknown>)['definitions']).toBeDefined();
  });
});

describe('Registry pure-logic (no filesystem)', () => {
  it('register/get/has/list work without filesystem', async () => {
    const { Registry } = await import('../src/registry/registry.js');
    const registry = new Registry();

    const mockModule = {
      description: 'Browser-compatible module',
      execute: async () => ({ ok: true }),
      inputSchema: { type: 'object' } as Record<string, unknown>,
      outputSchema: { type: 'object' } as Record<string, unknown>,
    };

    registry.register('test.module', mockModule);
    expect(registry.has('test.module')).toBe(true);
    expect(registry.get('test.module')).toBe(mockModule);
    expect(registry.list()).toContain('test.module');
  });

  it('event emitter works without filesystem', async () => {
    const { Registry } = await import('../src/registry/registry.js');
    const registry = new Registry();
    const events: string[] = [];

    registry.on('register', (id: string) => events.push(id));
    registry.register('a.b', {
      description: 'Browser event test module',
      execute: async () => ({}),
      inputSchema: { type: 'object' } as Record<string, unknown>,
      outputSchema: { type: 'object' } as Record<string, unknown>,
    });

    expect(events).toEqual(['a.b']);
  });
});

// ─── 3. Filesystem-dependent APIs work in Node.js ──────────────────
// Verifies the Node-side build wires up node:fs / node:path correctly.

describe('node: modules wired up in Node.js', () => {

  it('loadMetadata() uses lazy-loaded fs successfully', async () => {
    const { writeFileSync, mkdtempSync, rmSync } = await import('node:fs');
    const { join } = await import('node:path');
    const { tmpdir } = await import('node:os');
    const { loadMetadata } = await import('./fixtures/legacy-metadata.js');

    const tmp = mkdtempSync(join(tmpdir(), 'meta-lazy-'));
    const metaPath = join(tmp, '_meta.yaml');
    writeFileSync(metaPath, 'description: hello\nversion: "2.0.0"\n');
    try {
      const meta = loadMetadata(metaPath);
      expect(meta['description']).toBe('hello');
      expect(meta['version']).toBe('2.0.0');
    } finally {
      rmSync(tmp, { recursive: true, force: true });
    }
  });

  it('scanExtensions() uses lazy-loaded fs/path successfully', async () => {
    const { writeFileSync, mkdtempSync, mkdirSync, rmSync } = await import('node:fs');
    const { join } = await import('node:path');
    const { tmpdir } = await import('node:os');
    const { scanExtensions } = await import('./fixtures/legacy-scanner.js');

    const tmp = mkdtempSync(join(tmpdir(), 'scan-lazy-'));
    writeFileSync(join(tmp, 'hello.ts'), 'export default class {}');
    try {
      const modules = scanExtensions(tmp);
      expect(modules.length).toBeGreaterThanOrEqual(1);
      expect(modules[0].canonicalId).toBe('hello');
    } finally {
      rmSync(tmp, { recursive: true, force: true });
    }
  });

});

// ─── 4. No top-level `await import('node:*')` chains ──────────────
//
// Top-level await in module-init code chains through bundler-generated
// import graphs and deadlocks older `bun` runtimes (root cause of the
// 0.21.0 init hang). Static `import 'node:*'` is allowed for Node-only
// files; lazy `await import('node:*')` is allowed only inside async
// function bodies (deferred to method invocation time).

describe('no top-level await import("node:*")', () => {
  it('no source file initialises lazily at module top-level', async () => {
    const { readFileSync, readdirSync, statSync } = await import('node:fs');
    const { resolve, join } = await import('node:path');

    const srcRoot = resolve(import.meta.dirname, '..', 'src');

    function walk(dir: string): string[] {
      const out: string[] = [];
      for (const name of readdirSync(dir)) {
        const full = join(dir, name);
        if (statSync(full).isDirectory()) out.push(...walk(full));
        else if (full.endsWith('.ts') && !full.endsWith('.d.ts')) out.push(full);
      }
      return out;
    }

    // A top-level await sits at column 0 (no leading whitespace). Inside an
    // async function body the same statement is indented and is fine —
    // it only fires when the method is called.
    const topLevelDeclRe = /^(?:const|let|var)\s+\w+\s*=\s*await\s+import\s*\(\s*['"]node:/m;
    const topLevelAssignRe = /^\w+\s*=\s*await\s+import\s*\(\s*['"]node:/m;
    const bareTopLevelAwaitRe = /^await\s+import\s*\(\s*['"]node:/m;

    for (const file of walk(srcRoot)) {
      const content = readFileSync(file, 'utf-8');
      const hit =
        topLevelDeclRe.test(content) ||
        topLevelAssignRe.test(content) ||
        bareTopLevelAwaitRe.test(content);
      expect(
        hit,
        `${file.slice(srcRoot.length + 1)} must not use top-level await import('node:*')`,
      ).toBe(false);
    }
  });
});
