/**
 * Cross-language sync regressions for governance policy, registry ordering and
 * the strategy presets.
 *
 * W3 — `ExecutionPolicy.fromObject` must reject a non-boolean
 *      `gate_destructive` / `strict` instead of coercing with JS truthiness.
 * W4 — `Registry.register` must validate module structure BEFORE duplicate
 *      detection (registry-system.md "Side Effects (ordered)" steps 2 and 3).
 * W5 — the discovery register pass must reserve the ID in the in-flight set
 *      while an async `onLoad` runs, so a concurrent `register()` of the same
 *      ID is rejected instead of silently overwriting.
 * W9 — the `minimal` preset must receive the per-instance `ToggleState`.
 */

import { describe, it, expect } from 'vitest';
import { ExecutionPolicy } from '../src/policy.js';
import { Registry } from '../src/registry/registry.js';
import {
  DuplicateModuleIdError,
  ModuleDisabledError,
  StreamingInterfaceError,
} from '../src/errors.js';
import { MiddlewareManager } from '../src/middleware/manager.js';
import { Context } from '../src/context.js';
import { PipelineEngine } from '../src/pipeline.js';
import { buildMinimalStrategy } from '../src/builtin-steps.js';

// ---------------------------------------------------------------------------
// W3 — strict boolean parsing for governance switches
// ---------------------------------------------------------------------------

describe('W3: ExecutionPolicy.fromObject rejects non-boolean governance switches', () => {
  it('accepts real booleans', () => {
    const policy = ExecutionPolicy.fromObject({ gate_destructive: true, strict: false });
    expect(policy.gateDestructive).toBe(true);
    expect(policy.strict).toBe(false);
  });

  it('defaults both switches to true when absent', () => {
    const policy = ExecutionPolicy.fromObject({});
    expect(policy.gateDestructive).toBe(true);
    expect(policy.strict).toBe(true);
  });

  it('rejects an empty array for gate_destructive (JS truthiness would say true)', () => {
    expect(() => ExecutionPolicy.fromObject({ gate_destructive: [] })).toThrow(
      /gate_destructive/,
    );
  });

  it('rejects the string "false" for gate_destructive', () => {
    expect(() => ExecutionPolicy.fromObject({ gate_destructive: 'false' })).toThrow(
      /gate_destructive/,
    );
  });

  it('rejects a non-boolean strict', () => {
    expect(() => ExecutionPolicy.fromObject({ strict: 'yes' })).toThrow(/strict/);
  });

  it('accepts an explicit null as "unset"', () => {
    const policy = ExecutionPolicy.fromObject({ gate_destructive: null, strict: null });
    expect(policy.gateDestructive).toBe(true);
    expect(policy.strict).toBe(true);
  });
});


const validModuleMetadata = {
  description: 'Test module',
  inputSchema: { type: 'object' },
  outputSchema: { type: 'object' },
};

// ---------------------------------------------------------------------------
// W4 — structure validation precedes duplicate detection
// ---------------------------------------------------------------------------

describe('W4: register() validates module structure before duplicate detection', () => {
  it('raises StreamingInterfaceError, not DuplicateModuleIdError, for a broken re-registration', async () => {
    const registry = new Registry();
    await registry.register('svc.stream', { ...validModuleMetadata, execute: async () => ({}) });

    const broken = {
      ...validModuleMetadata,
      execute: async () => ({}),
      annotations: { streaming: true },
      // no stream() and no STREAMING_MARKER — the structure is invalid
    };

    expect(() => registry.register('svc.stream', broken)).toThrow(StreamingInterfaceError);
  });

  it('still raises DuplicateModuleIdError for a structurally valid duplicate', async () => {
    const registry = new Registry();
    await registry.register('svc.plain', { ...validModuleMetadata, execute: async () => ({}) });
    expect(() => registry.register('svc.plain', { ...validModuleMetadata, execute: async () => ({}) })).toThrow(
      DuplicateModuleIdError,
    );
  });
});

// ---------------------------------------------------------------------------
// W5 — in-flight reservation on the discovery register pass
// ---------------------------------------------------------------------------

describe('W5: registration reserves the ID while onLoad runs', () => {
  it('rejects a concurrent register() of the same ID during an async onLoad', async () => {
    const registry = new Registry();

    let releaseOnLoad!: () => void;
    const gate = new Promise<void>((r) => {
      releaseOnLoad = r;
    });

    const discovered = {
      ...validModuleMetadata,
      execute: async () => ({ from: 'discovered' }),
      onLoad: async () => {
        await gate;
      },
    };

    const pass = registry.register('svc.raced', discovered);

    // Let the onLoad start and suspend.
    await Promise.resolve();
    await Promise.resolve();

    // The module must not be visible yet …
    expect(registry.has('svc.raced')).toBe(false);
    // … and a concurrent registration of the same ID must be rejected.
    expect(() => registry.register('svc.raced', { ...validModuleMetadata, execute: async () => ({ from: 'racer' }) })).toThrow(
      DuplicateModuleIdError,
    );

    releaseOnLoad();
    await pass;

    expect(registry.has('svc.raced')).toBe(true);
    const mod = registry.get('svc.raced') as { execute: () => Promise<{ from: string }> };
    expect(await mod.execute()).toEqual({ from: 'discovered' });
  });

  it('releases the reservation when onLoad fails', async () => {
    const registry = new Registry();
    const failing = {
      ...validModuleMetadata,
      execute: async () => ({}),
      onLoad: async () => {
        throw new Error('boom');
      },
    };
    await expect(registry.register('svc.failed', failing)).rejects.toThrow('boom');

    expect(registry.has('svc.failed')).toBe(false);
    // The slot must be free again for a later registration.
    await registry.register('svc.failed', { ...validModuleMetadata, execute: async () => ({}) });
    expect(registry.has('svc.failed')).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// W9 — Registry state in the minimal preset
// ---------------------------------------------------------------------------

function minimalStrategy(registry: Registry) {
  return buildMinimalStrategy({
    registry,
    settings: null,
    middlewareManager: new MiddlewareManager(),
    acl: null,
    approvalHandler: null,
  });
}

function runMinimal(registry: Registry, moduleId: string) {
  return new PipelineEngine().run(minimalStrategy(registry), { moduleId, inputs: {}, context: Context.create() });
}

describe('W9: buildMinimalStrategy honors Registry state', () => {
  it('blocks a module disabled in the Registry', async () => {
    const registry = new Registry();
    await registry.register('svc.toggled', { ...validModuleMetadata, execute: async () => ({ ok: true }) });

    registry.disable('svc.toggled');

    await expect(runMinimal(registry, 'svc.toggled')).rejects.toMatchObject({ cause: expect.any(ModuleDisabledError) });
  });

  it('isolates the enabled state of independent Registries', async () => {
    const first = new Registry();
    const second = new Registry();
    const module = { ...validModuleMetadata, execute: async () => ({ ok: true }) };
    await first.register('svc.isolated', module);
    await second.register('svc.isolated', module);
    first.disable('svc.isolated');

    await expect(runMinimal(first, 'svc.isolated')).rejects.toMatchObject({ cause: expect.any(ModuleDisabledError) });
    const [output] = await runMinimal(second, 'svc.isolated');
    expect(output).toEqual({ ok: true });
  });

  it('includes the Registry lookup in the minimal preset factory', () => {
    const registry = new Registry();
    const strategy = minimalStrategy(registry);
    expect(strategy.stepNames()).toContain('module_lookup');
  });
});
