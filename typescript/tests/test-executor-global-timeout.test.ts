import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { describe, it, expect } from 'vitest';
import { Executor } from '../src/executor.js';
import { Registry } from '../src/registry/registry.js';
import { Context } from '../src/context.js';
import { ModuleTimeoutError } from '../src/errors.js';


const validModuleMetadata = {
  description: 'Test module',
  inputSchema: { type: 'object' },
  outputSchema: { type: 'object' },
};

function makeRegistry(): Registry {
  const reg = new Registry();
  return reg;
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

describe('Executor global timeout', () => {
  // Spec v1.50.0 D-100: the budget lives in the first-class
  // `Context.globalDeadline` field, not in a private `context.data` key, and
  // D-99 puts it on the epoch-SECONDS clock. These assertions used to read
  // `ctx.data['_apcore.executor.global_deadline']` in milliseconds.
  it('sets globalDeadline on root call', async () => {
    const reg = makeRegistry();
    let captured: number | null = null;
    reg.register('test.mod', {
      ...validModuleMetadata,
      id: 'test.mod',
      execute: (_inputs: Record<string, unknown>, ctx: Context) => {
        captured = ctx.globalDeadline;
        return { ok: true };
      },
    });
    const settings = { defaultTimeoutMs: 30000, globalTimeoutMs: 60000, maxCallDepth: 32, maxModuleRepeat: 3 };
    const exec = new Executor({ registry: reg, settings, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    const before = Date.now() / 1000;
    await exec.call('test.mod');
    expect(typeof captured).toBe('number');
    expect(captured as unknown as number).toBeGreaterThanOrEqual(before + 60);
  });

  it('inherits globalDeadline in nested calls', async () => {
    const reg = makeRegistry();
    let outerDeadline: number | undefined;
    let innerDeadline: number | undefined;

    reg.register('outer', {
      ...validModuleMetadata,
      id: 'outer',
      execute: async (_inputs: Record<string, unknown>, ctx: Context) => {
        outerDeadline = ctx.globalDeadline as number;
        // Simulate a nested call by calling inner via executor
        const executor = ctx.executor as Executor;
        return executor.call('inner', {}, ctx);
      },
    });
    reg.register('inner', {
      ...validModuleMetadata,
      id: 'inner',
      execute: (_inputs: Record<string, unknown>, ctx: Context) => {
        innerDeadline = ctx.globalDeadline as number;
        return { ok: true };
      },
    });

    const settings = { defaultTimeoutMs: 30000, globalTimeoutMs: 5000, maxCallDepth: 32, maxModuleRepeat: 3 };
    const exec = new Executor({ registry: reg, settings, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    await exec.call('outer');
    expect(outerDeadline).toBeDefined();
    expect(innerDeadline).toBe(outerDeadline); // Same deadline inherited
  });

  it('throws ModuleTimeoutError when global deadline exceeded', async () => {
    const reg = makeRegistry();
    reg.register('slow', {
      ...validModuleMetadata,
      id: 'slow',
      execute: async () => {
        await sleep(200);
        return { ok: true };
      },
    });

    // globalTimeout=50ms, module takes 200ms
    const settings = { defaultTimeoutMs: 30000, globalTimeoutMs: 50, maxCallDepth: 32, maxModuleRepeat: 3 };
    const exec = new Executor({ registry: reg, settings, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    await expect(exec.call('slow')).rejects.toThrow(ModuleTimeoutError);
  });

  it('does not set deadline when globalTimeout is 0', async () => {
    const reg = makeRegistry();
    let captured: number | null = -1;
    reg.register('test.mod', {
      ...validModuleMetadata,
      id: 'test.mod',
      execute: (_inputs: Record<string, unknown>, ctx: Context) => {
        captured = ctx.globalDeadline;
        return { ok: true };
      },
    });

    const settings = { defaultTimeoutMs: 30000, globalTimeoutMs: 0, maxCallDepth: 32, maxModuleRepeat: 3 };
    const exec = new Executor({ registry: reg, settings, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    await exec.call('test.mod');
    expect(captured).toBeNull();
  });

  it('stream() also sets globalDeadline', async () => {
    const reg = makeRegistry();
    let captured: number | null = null;
    reg.register('test.stream', {
      ...validModuleMetadata,
      id: 'test.stream',
      execute: (_inputs: Record<string, unknown>, ctx: Context) => {
        captured = ctx.globalDeadline;
        return { ok: true };
      },
    });

    const settings = { defaultTimeoutMs: 30000, globalTimeoutMs: 60000, maxCallDepth: 32, maxModuleRepeat: 3 };
    const exec = new Executor({ registry: reg, settings, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    const chunks: Record<string, unknown>[] = [];
    for await (const chunk of exec.stream('test.stream')) {
      chunks.push(chunk);
    }
    expect(typeof captured).toBe('number');
  });
});
