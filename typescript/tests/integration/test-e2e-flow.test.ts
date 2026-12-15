import { AllowAllAuthorizer as LocalTestAuthorizer, DenyAllAuthorizer } from '../../src/authorizer.js';
import { NoopAuditSink as LocalTestAuditSink } from '../../src/audit.js';
import { describe, it, expect } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Context, createIdentity } from '../../src/context.js';
import { Executor } from '../../src/executor.js';
import { FunctionModule } from '../../src/decorator.js';
import { Registry } from '../../src/registry/registry.js';

import { Middleware } from '../../src/middleware/base.js';

describe('E2E Flow', () => {
  it('full pipeline: register and execute', async () => {
    const registry = new Registry();
    const greet = new FunctionModule({
      execute: (inputs) => ({ greeting: `Hello, ${inputs['name']}!` }),
      moduleId: 'example.greet',
      inputSchema: Type.Object({ name: Type.String() }),
      outputSchema: Type.Object({ greeting: Type.String() }),
      description: 'Greet a user',
    });
    registry.register('example.greet', greet);

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    const result = await executor.call('example.greet', { name: 'World' });
    expect(result['greeting']).toBe('Hello, World!');
  });

  it('ACL deny blocks execution', async () => {
    const registry = new Registry();
    registry.register('secret', new FunctionModule({
      execute: () => ({ data: 'classified' }),
      moduleId: 'secret',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ data: Type.String() }),
      description: 'Secret module',
    }));

    const executor = new Executor({
      registry, authorizer: new DenyAllAuthorizer(), auditSink: new LocalTestAuditSink(),
    });
    await expect(executor.call('secret')).rejects.toMatchObject({ code: 'ACL_DENIED' });
  });

  it('multiple module calls with context chaining', async () => {
    const registry = new Registry();
    const modA = new FunctionModule({
      execute: (inputs) => ({ value: (inputs['x'] as number) * 2 }),
      moduleId: 'math.double',
      inputSchema: Type.Object({ x: Type.Number() }),
      outputSchema: Type.Object({ value: Type.Number() }),
      description: 'Double a number',
    });
    const modB = new FunctionModule({
      execute: (inputs) => ({ value: (inputs['x'] as number) + 10 }),
      moduleId: 'math.add_ten',
      inputSchema: Type.Object({ x: Type.Number() }),
      outputSchema: Type.Object({ value: Type.Number() }),
      description: 'Add ten',
    });
    registry.register('math.double', modA);
    registry.register('math.add_ten', modB);

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const ctx = Context.create(createIdentity('test_user'));

    const r1 = await executor.call('math.double', { x: 5 }, ctx);
    expect(r1['value']).toBe(10);

    const r2 = await executor.call('math.add_ten', { x: r1['value'] as number }, ctx);
    expect(r2['value']).toBe(20);
  });

  it('middleware observes the output without transforming it', async () => {
    const registry = new Registry();
    registry.register('echo', new FunctionModule({
      execute: (inputs) => ({ echo: inputs['msg'] }),
      moduleId: 'echo',
      inputSchema: Type.Object({ msg: Type.String() }),
      outputSchema: Type.Object({ echo: Type.String() }),
      description: 'Echo back',
    }));

    const observed: Record<string, unknown>[] = [];
    class UppercaseMiddleware extends Middleware {
      override after(
        _moduleId: string,
        _inputs: Record<string, unknown>,
        output: Record<string, unknown>,
      ): Record<string, unknown> {
        observed.push({ ...output });
        return { echo: (output['echo'] as string).toUpperCase() };
      }
    }

    const executor = new Executor({ registry, middlewares: [new UppercaseMiddleware()], authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const result = await executor.call('echo', { msg: 'hello' });
    expect(result['echo']).toBe('hello');
    expect(observed).toEqual([{ echo: 'hello' }]);
  });
});
