import { AllowAllAuthorizer as LocalTestAuthorizer } from '../../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../../src/audit.js';
import { legacyExecutorSettings } from '../fixtures/node-host.js';
import { describe, it, expect } from 'vitest';
import { v4 as uuidv4 } from 'uuid';
import { Type } from '@sinclair/typebox';
import { Executor } from '../../src/executor.js';
import { FunctionModule } from '../../src/decorator.js';
import { Registry } from '../../src/registry/registry.js';
import { Context, createIdentity } from '../../src/context.js';
import { TestConfig as Config } from '../fixtures/settings-input.js';
import {
  CallDepthExceededError,
  CallFrequencyExceededError,
  CircularCallError,
} from '../../src/errors.js';

function makeModule(id: string, fn?: (inputs: Record<string, unknown>, ctx: Context) => Record<string, unknown> | Promise<Record<string, unknown>>): FunctionModule {
  return new FunctionModule({
    execute: fn ?? (() => ({ value: 'ok' })),
    moduleId: id,
    inputSchema: Type.Object({}),
    outputSchema: Type.Object({ value: Type.String() }),
    description: `Module ${id}`,
  });
}

describe('Safety Checks', () => {
  it('call depth exceeded', async () => {
    const registry = new Registry();
    registry.register('mod.recursive', new FunctionModule({
      execute: async (inputs: Record<string, unknown>, context: Context) => {
        const depth = inputs['depth'] as number;
        if (depth > 0) {
          const exec = context.executor as Executor;
          return await exec.call('mod.recursive', { depth: depth - 1 }, context);
        }
        return { depth: 0 };
      },
      moduleId: 'mod.recursive',
      inputSchema: Type.Object({ depth: Type.Number() }),
      outputSchema: Type.Object({ depth: Type.Number() }),
      description: 'Recursive module',
    }));

    const config = new Config({ executor: { max_call_depth: 3 } });
    const executor = new Executor({ registry, settings: legacyExecutorSettings(config), authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    await expect(executor.call('mod.recursive', { depth: 10 })).rejects.toThrow(CallDepthExceededError);
  });

  it('circular call detection', async () => {
    const registry = new Registry();

    registry.register('mod.a', new FunctionModule({
      execute: async (_inputs: Record<string, unknown>, context: Context) => {
        const exec = context.executor as Executor;
        return await exec.call('mod.b', {}, context);
      },
      moduleId: 'mod.a',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ value: Type.String() }),
      description: 'Module A',
    }));

    registry.register('mod.b', new FunctionModule({
      execute: async (_inputs: Record<string, unknown>, context: Context) => {
        const exec = context.executor as Executor;
        return await exec.call('mod.a', {}, context);
      },
      moduleId: 'mod.b',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ value: Type.String() }),
      description: 'Module B',
    }));

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    await expect(executor.call('mod.a', {})).rejects.toThrow(CircularCallError);
  });

  it('call frequency exceeded', async () => {
    const registry = new Registry();
    registry.register('mod.freq', new FunctionModule({
      execute: async (inputs: Record<string, unknown>, context: Context) => {
        const count = inputs['count'] as number;
        if (count > 0) {
          const exec = context.executor as Executor;
          return await exec.call('mod.freq', { count: count - 1 }, context);
        }
        return { count: 0 };
      },
      moduleId: 'mod.freq',
      inputSchema: Type.Object({ count: Type.Number() }),
      outputSchema: Type.Object({ count: Type.Number() }),
      description: 'Frequent module',
    }));

    const config = new Config({ executor: { max_module_repeat: 2 } });
    const executor = new Executor({ registry, settings: legacyExecutorSettings(config), authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    await expect(executor.call('mod.freq', { count: 5 })).rejects.toThrow(CallFrequencyExceededError);
  });
});
