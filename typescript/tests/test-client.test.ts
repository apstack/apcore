import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { testAccessProvider } from './access-provider.js';
/**
 * Unit tests for APCore client class.
 */

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it, expect, vi } from 'vitest';
import { Type } from '@sinclair/typebox';

import { InMemoryApprovalHandler } from '../src/approval.js';
import { APCore } from './fixtures/node-host.js';
import { TestConfig as Config } from './fixtures/settings-input.js';
import { FunctionModule } from '../src/decorator.js';
import { Executor } from '../src/executor.js';
import { ACLDeniedError, InvalidInputError, ModuleNotFoundError } from '../src/errors.js';
import { EventEmitter, type ApCoreEvent } from './legacy-events/emitter.js';
import type { OutcomeObserver } from '../src/resources.js';
import { ExecutionPolicy, PolicyRule } from '../src/policy.js';
import { Registry } from './fixtures/node-host.js';
import type { Context } from '../src/context.js';

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const AddInputSchema = Type.Object({ a: Type.Number(), b: Type.Number() });
const AddOutputSchema = Type.Object({ result: Type.Number() });

function registerAdd(client: APCore, id = 'math.add'): FunctionModule {
  return client.module({
    id,
    inputSchema: AddInputSchema,
    outputSchema: AddOutputSchema,
    description: 'Add two numbers',
    execute: (inputs) => ({ result: (inputs.a as number) + (inputs.b as number) }),
  });
}

class TrackingObserver implements OutcomeObserver {
  observed = false;
  lastOutcome: Record<string, unknown> | null = null;

  observe(redactedOutcome: unknown): void {
    this.observed = true;
    this.lastOutcome = redactedOutcome as Record<string, unknown>;
  }
}

// ---------------------------------------------------------------------------
// Construction tests
// ---------------------------------------------------------------------------

describe('APCore construction', () => {
  it('creates default Registry and Executor', () => {
    const client = new APCore();
    expect(client.registry).toBeInstanceOf(Registry);
    expect(client.executor).toBeInstanceOf(Executor);
    expect(client.config).toBeNull();
  });

  it('accepts a custom Registry', () => {
    const registry = new Registry();
    const client = new APCore({ registry });
    expect(client.registry).toBe(registry);
  });

  it('accepts a custom Executor', () => {
    const registry = new Registry();
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const client = new APCore({ registry, executor });
    expect(client.executor).toBe(executor);
  });

  it('passes config through to auto-created Executor', () => {
    const config = new Config({ extensions: { root: '/tmp' } });
    const client = new APCore({ config });
    expect(client.config).toBe(config);
  });

});

// ---------------------------------------------------------------------------
// Module registration tests
// ---------------------------------------------------------------------------

describe('APCore.module()', () => {
  it('returns a FunctionModule', () => {
    const client = new APCore();
    const fm = registerAdd(client);
    expect(fm).toBeInstanceOf(FunctionModule);
  });

  it('registers the module in the registry', () => {
    const client = new APCore();
    registerAdd(client);
    expect(client.registry.has('math.add')).toBe(true);
  });

  it('exposes completion of asynchronous registration on the returned module', async () => {
    const client = new APCore();
    let finish!: () => void;
    const validation = new Promise<string[]>((resolve) => { finish = () => resolve([]); });
    client.registry.setValidator({ validate: () => validation });

    const fm = registerAdd(client);
    expect(fm).toBeInstanceOf(FunctionModule);
    expect(client.registry.has('math.add')).toBe(false);
    finish();

    await expect(fm.registration).resolves.toBeUndefined();
    expect(await client.call('math.add', { a: 1, b: 2 })).toEqual({ result: 3 });
  });

  it('keeps asynchronous registration errors observable when awaited later', async () => {
    const client = new APCore();
    let finish!: () => void;
    const validation = new Promise<string[]>((resolve) => { finish = () => resolve(['rejected']); });
    client.registry.setValidator({ validate: () => validation });

    const fm = registerAdd(client);
    expect(fm.registration).toBeInstanceOf(Promise);
    finish();
    await new Promise<void>((resolve) => setImmediate(resolve));

    await expect(fm.registration).rejects.toBeInstanceOf(InvalidInputError);
    expect(client.registry.has('math.add')).toBe(false);
  });

  it('still throws synchronous registration errors from the factory', () => {
    const client = new APCore();
    client.registry.setValidator({ validate: () => ['rejected'] });

    expect(() => registerAdd(client)).toThrow(InvalidInputError);
  });

  it('sets description and metadata', () => {
    const client = new APCore();
    const fm = client.module({
      id: 'math.add',
      inputSchema: AddInputSchema,
      outputSchema: AddOutputSchema,
      description: 'Add two numbers',
      tags: ['math'],
      version: '2.0.0',
      execute: (inputs) => ({ result: (inputs.a as number) + (inputs.b as number) }),
    });
    expect(fm.description).toBe('Add two numbers');
    expect(fm.tags).toEqual(['math']);
    expect(fm.version).toBe('2.0.0');
  });
});

describe('APCore.register()', () => {
  it('registers a class-based module', async () => {
    const client = new APCore();

    const addModule = {
      inputSchema: AddInputSchema,
      outputSchema: AddOutputSchema,
      description: 'Add two numbers',
      async execute(inputs: Record<string, unknown>) {
        return { result: (inputs.a as number) + (inputs.b as number) };
      },
    };

    client.register('math.add', addModule);
    expect(client.registry.has('math.add')).toBe(true);

    const result = await client.call('math.add', { a: 10, b: 5 });
    expect(result).toEqual({ result: 15 });
  });

  it('returns a promise that settles only after an async onLoad has completed', async () => {
    const client = new APCore();
    let loaded = false;
    const mod = {
      inputSchema: AddInputSchema,
      outputSchema: AddOutputSchema,
      description: 'Add two numbers',
      async onLoad() {
        await new Promise((r) => setTimeout(r, 5));
        loaded = true;
      },
      execute(inputs: Record<string, unknown>) {
        return { result: (inputs.a as number) + (inputs.b as number) };
      },
    };

    const pending = client.register('math.add', mod);
    expect(pending).toBeInstanceOf(Promise);
    await pending;

    expect(loaded).toBe(true);
    expect(client.registry.has('math.add')).toBe(true);
    expect(await client.call('math.add', { a: 1, b: 2 })).toEqual({ result: 3 });
  });

  it('surfaces an async onLoad rejection to the caller', async () => {
    const client = new APCore();
    const mod = {
      inputSchema: AddInputSchema,
      outputSchema: AddOutputSchema,
      description: 'Add two numbers',
      async onLoad() {
        throw new Error('load boom');
      },
      execute: () => ({ result: 0 }),
    };

    await expect(client.register('math.add', mod)).rejects.toThrow('load boom');
    expect(client.registry.has('math.add')).toBe(false);
  });
});

// ---------------------------------------------------------------------------
// Call tests
// ---------------------------------------------------------------------------

describe('APCore.call()', () => {
  it('executes a module and returns the result', async () => {
    const client = new APCore();
    registerAdd(client);

    const result = await client.call('math.add', { a: 10, b: 5 });
    expect(result).toEqual({ result: 15 });
  });

  it('throws ModuleNotFoundError for unknown module', async () => {
    const client = new APCore();
    await expect(client.call('nonexistent.module', { a: 1 })).rejects.toThrow(ModuleNotFoundError);
  });
});

// ---------------------------------------------------------------------------
// Middleware tests
// ---------------------------------------------------------------------------

describe('APCore.addOutcomeObserver()', () => {
  it('returns self for chaining', () => {
    const client = new APCore();
    const obs = new TrackingObserver();
    const result = client.addOutcomeObserver(obs);
    expect(result).toBe(client);
  });

  it('supports chaining multiple observers', () => {
    const client = new APCore();
    const obs1 = new TrackingObserver();
    const obs2 = new TrackingObserver();
    const result = client.addOutcomeObserver(obs1).addOutcomeObserver(obs2);
    expect(result).toBe(client);
  });

  it('fires the outcome observer during call', async () => {
    const client = new APCore();
    const obs = new TrackingObserver();
    client.addOutcomeObserver(obs);
    registerAdd(client);

    await client.call('math.add', { a: 1, b: 2 });
    expect(obs.observed).toBe(true);
    expect(obs.lastOutcome?.['redactedOutput']).toEqual({ result: 3 });
  });
});

// ---------------------------------------------------------------------------
// Discover tests
// ---------------------------------------------------------------------------

describe('APCore.discover()', () => {
  it('delegates to registry.discover()', async () => {
    const client = new APCore();
    // Without a valid extensions config, discover() should throw ConfigNotFoundError
    await expect(client.discover()).rejects.toThrow('extensions');
  });
});

// ---------------------------------------------------------------------------
// ListModules tests
// ---------------------------------------------------------------------------

describe('APCore.listModules()', () => {
  it('returns empty array when no modules registered', () => {
    const client = new APCore();
    expect(client.listModules()).toEqual([]);
  });

  it('returns sorted module IDs', () => {
    const client = new APCore();
    registerAdd(client, 'math.add');

    client.module({
      id: 'greet.hello',
      inputSchema: Type.Object({ name: Type.String() }),
      outputSchema: Type.Object({ message: Type.String() }),
      execute: (inputs) => ({ message: `Hello, ${inputs.name}` }),
    });

    expect(client.listModules()).toEqual(['greet.hello', 'math.add']);
  });

  it('filters by prefix', () => {
    const client = new APCore();
    registerAdd(client, 'math.add');

    client.module({
      id: 'greet.hello',
      inputSchema: Type.Object({ name: Type.String() }),
      outputSchema: Type.Object({ message: Type.String() }),
      execute: (inputs) => ({ message: `Hello, ${inputs.name}` }),
    });

    expect(client.listModules({ prefix: 'math' })).toEqual(['math.add']);
  });

  it('filters by tags', () => {
    const client = new APCore();

    client.module({
      id: 'math.add',
      inputSchema: AddInputSchema,
      outputSchema: AddOutputSchema,
      tags: ['math', 'core'],
      execute: (inputs) => ({ result: (inputs.a as number) + (inputs.b as number) }),
    });

    client.module({
      id: 'greet.hello',
      inputSchema: Type.Object({ name: Type.String() }),
      outputSchema: Type.Object({ message: Type.String() }),
      tags: ['greet'],
      execute: (inputs) => ({ message: `Hello, ${inputs.name}` }),
    });

    expect(client.listModules({ tags: ['math'] })).toEqual(['math.add']);
  });
});

// ---------------------------------------------------------------------------
// Stream tests
// ---------------------------------------------------------------------------

describe('APCore.stream()', () => {
  it('yields chunks from a streaming module', async () => {
    const client = new APCore();
    registerAdd(client);

    const chunks: Record<string, unknown>[] = [];
    for await (const chunk of client.stream('math.add', { a: 3, b: 4 })) {
      chunks.push(chunk);
    }
    // FunctionModule does not implement stream(), so executor falls back to single-chunk
    expect(chunks).toHaveLength(1);
    expect(chunks[0]).toEqual({ result: 7 });
  });

  it('throws ModuleNotFoundError for unknown module', async () => {
    const client = new APCore();
    const gen = client.stream('nonexistent.module', { a: 1 });
    await expect(gen.next()).rejects.toThrow(ModuleNotFoundError);
  });
});

// ---------------------------------------------------------------------------
// Validate tests
// ---------------------------------------------------------------------------

describe('APCore.validate()', () => {
  it('returns valid PreflightResult for correct inputs', async () => {
    const client = new APCore();
    registerAdd(client);

    const result = await client.validate('math.add', { a: 1, b: 2 });
    expect(result.valid).toBe(true);
    expect(result.errors).toEqual([]);
    expect(result.requiresApproval).toBe(false);
    expect(result.checks.length).toBeGreaterThan(0);
  });

  it('returns invalid PreflightResult for bad inputs', async () => {
    const client = new APCore();
    registerAdd(client);

    const result = await client.validate('math.add', { a: 'not_a_number' });
    expect(result.valid).toBe(false);
    expect(result.errors.length).toBeGreaterThan(0);
  });

  it('returns invalid PreflightResult for unknown module', async () => {
    const client = new APCore();
    const result = await client.validate('nonexistent.module', {});
    expect(result.valid).toBe(false);
    expect(result.errors.some((e: Record<string, unknown>) => e['code'] === 'MODULE_NOT_FOUND')).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// Describe tests
// ---------------------------------------------------------------------------

describe('APCore.describe()', () => {
  it('returns description string for a registered module', () => {
    const client = new APCore();
    registerAdd(client);

    const desc = client.describe('math.add');
    expect(typeof desc).toBe('string');
    expect(desc).toContain('math.add');
  });

  it('throws ModuleNotFoundError for unknown module', () => {
    const client = new APCore();
    expect(() => client.describe('nonexistent.module')).toThrow(ModuleNotFoundError);
  });
});

// ---------------------------------------------------------------------------
// useBefore / useAfter / remove tests
// ---------------------------------------------------------------------------

describe('APCore normalizers', () => {
  it('applies supplied normalizers before execution', async () => {
    const { APCore: CoreClient } = await import('../src/client.js');
    const client = new CoreClient({
      authorizer: new LocalTestAuthorizer(),
      auditSink: new LocalTestAuditSink(),
      normalizers: [(_moduleId, inputs) => ({ ...inputs, b: Number(inputs.b) + 4 })],
    });
    client.module({
      id: 'math.add',
      inputSchema: AddInputSchema,
      outputSchema: AddOutputSchema,
      description: 'Add two numbers',
      execute: ({ a, b }) => ({ result: Number(a) + Number(b) }),
    });
    await expect(client.call('math.add', { a: 1, b: 2 })).resolves.toEqual({ result: 7 });
  });
});

describe('APCore outcome observer registration', () => {
  it('invokes multiple registered observers in registration order', async () => {
    const client = new APCore();
    registerAdd(client);
    const seen: string[] = [];
    client.addOutcomeObserver({ observe: () => { seen.push('first'); } });
    client.addOutcomeObserver({ observe: () => { seen.push('second'); } });

    await client.call('math.add', { a: 1, b: 2 });
    expect(seen).toEqual(['first', 'second']);
  });

  it('isolates exceptions thrown by an outcome observer', async () => {
    const client = new APCore();
    registerAdd(client);
    const seen: string[] = [];
    client.addOutcomeObserver({ observe: () => { throw new Error('observer boom'); } });
    client.addOutcomeObserver({ observe: () => { seen.push('survived'); } });

    const out = await client.call('math.add', { a: 5, b: 3 });
    expect(out).toEqual({ result: 8 });
    expect(seen).toEqual(['survived']);
  });

  it('captures redacted output in observer', async () => {
    const client = new APCore();
    registerAdd(client);

    let capturedOutput: Record<string, unknown> | null = null;
    client.addOutcomeObserver({
      observe: (ev) => {
        capturedOutput = (ev as Record<string, unknown>)['redactedOutput'] as Record<string, unknown>;
      },
    });

    await client.call('math.add', { a: 5, b: 3 });
    expect(capturedOutput).toEqual({ result: 8 });
  });
});

describe('APCore.removeOutcomeObserver()', () => {
  it('returns true when observer is found and removed', () => {
    const client = new APCore();
    const obs = new TrackingObserver();
    client.addOutcomeObserver(obs);
    expect(client.removeOutcomeObserver(obs)).toBe(true);
  });

  it('returns false when observer was not registered', () => {
    const client = new APCore();
    const obs = new TrackingObserver();
    expect(client.removeOutcomeObserver(obs)).toBe(false);
  });

  it('observer no longer fires after removal', async () => {
    const client = new APCore();
    const obs = new TrackingObserver();
    client.addOutcomeObserver(obs);
    registerAdd(client);

    client.removeOutcomeObserver(obs);
    await client.call('math.add', { a: 1, b: 2 });
    expect(obs.observed).toBe(false);
  });
});

// ---------------------------------------------------------------------------
// callAsync tests
// ---------------------------------------------------------------------------

describe('APCore.callAsync()', () => {
  it('executes a module and returns the result (alias for call)', async () => {
    const client = new APCore();
    registerAdd(client);

    const result = await client.callAsync('math.add', { a: 3, b: 7 });
    expect(result).toEqual({ result: 10 });
  });
});

// ---------------------------------------------------------------------------
// Events on/off tests
// ---------------------------------------------------------------------------

describe('APCore exports', () => {
  it('is exported from index', async () => {
    const mod = await import('./fixtures/node-host.js');
    expect(mod.APCore).toBeDefined();
    expect(typeof mod.APCore).toBe('function');
  });
});

it('does not expose configurable pipeline steps on governed entry points', () => {
  const client = new APCore();
  expect('addStepMiddleware' in client).toBe(false);
  expect('addStepMiddleware' in client.executor).toBe(false);
});
