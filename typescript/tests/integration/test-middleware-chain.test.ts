import { AllowAllAuthorizer as LocalTestAuthorizer } from '../../src/authorizer.js';
import { NoopAuditSink as LocalTestAuditSink } from '../../src/audit.js';
import { describe, it, expect } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Context } from '../../src/context.js';
import { Executor } from '../../src/executor.js';
import { FunctionModule } from '../../src/decorator.js';
import { Registry } from '../../src/registry/registry.js';
import { Middleware } from '../../src/middleware/base.js';
import { BeforeMiddleware, AfterMiddleware } from '../../src/middleware/adapters.js';

function createEchoModule(): FunctionModule {
  return new FunctionModule({
    execute: (inputs) => ({ value: inputs['x'] ?? 'default' }),
    moduleId: 'echo',
    inputSchema: Type.Object({ x: Type.Optional(Type.String()) }),
    outputSchema: Type.Object({ value: Type.String() }),
    description: 'Echo module',
  });
}

describe('Middleware Chain', () => {
  it('runs normalizers in order and observers in reverse', async () => {
    const registry = new Registry();
    registry.register('echo', createEchoModule());

    const order: string[] = [];

    class MW1 extends Middleware {
      override before() { order.push('before-1'); return null; }
      override after() { order.push('after-1'); return null; }
    }
    class MW2 extends Middleware {
      override before() { order.push('before-2'); return null; }
      override after() { order.push('after-2'); return null; }
    }

    const executor = new Executor({
      registry,
      middlewares: [new MW1(), new MW2()],
      authorizer: new LocalTestAuthorizer(),
      auditSink: new LocalTestAuditSink(),
      normalizers: [
        (_moduleId, inputs) => { order.push('normalize-1'); return inputs; },
        (_moduleId, inputs) => { order.push('normalize-2'); return inputs; },
      ],
    });
    await executor.call('echo', { x: 'test' });

    expect(order).toEqual(['normalize-1', 'normalize-2', 'after-2', 'after-1']);
  });

  it('input normalizers can transform inputs before schema validation', async () => {
    const registry = new Registry();
    registry.register('echo', createEchoModule());

    const executor = new Executor({
      registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink(),
      normalizers: [(_moduleId, inputs) => ({ x: String(inputs['x']) })],
    });
    const result = await executor.call('echo', { x: 42 });
    expect(result['value']).toBe('42');
  });

  it('after middleware receives detached output after the result settles', async () => {
    const registry = new Registry();
    registry.register('echo', createEchoModule());

    const seen: Record<string, unknown>[] = [];
    class Transform extends Middleware {
      override after(
        _moduleId: string,
        _inputs: Record<string, unknown>,
        output: Record<string, unknown>,
      ): Record<string, unknown> {
        seen.push({ ...output });
        output['value'] = 'mutated';
        return { value: 'replaced' };
      }
    }

    const executor = new Executor({ registry, middlewares: [new Transform()], authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const result = await executor.call('echo', { x: 'hello' });
    expect(result['value']).toBe('hello');
    expect(seen).toEqual([{ value: 'hello' }]);
  });

  it('invokes the after adapter as an observer', async () => {
    const registry = new Registry();
    registry.register('echo', createEchoModule());

    const calls: string[] = [];
    const beforeMw = new BeforeMiddleware((_moduleId, _inputs, _ctx) => {
      calls.push('before-adapter');
      return null;
    });
    const afterMw = new AfterMiddleware((_moduleId, _inputs, _output, _ctx) => {
      calls.push('after-adapter');
      return null;
    });

    const executor = new Executor({ registry, middlewares: [beforeMw, afterMw], authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    await executor.call('echo', { x: 'test' });

    expect(calls).toEqual(['after-adapter']);
  });

  it('use/remove middleware at runtime', async () => {
    const registry = new Registry();
    registry.register('echo', createEchoModule());

    const calls: string[] = [];
    class Tracker extends Middleware {
      override after() { calls.push('tracked'); return null; }
    }

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const mw = new Tracker();
    executor.use(mw);

    await executor.call('echo', { x: 'a' });
    expect(calls).toEqual(['tracked']);

    executor.remove(mw);
    await executor.call('echo', { x: 'b' });
    expect(calls).toEqual(['tracked']); // Still just 1 call
  });
});
