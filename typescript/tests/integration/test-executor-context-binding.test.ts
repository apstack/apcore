import { AllowAllAuthorizer as LocalTestAuthorizer } from '../../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../../src/audit.js';
import { describe, expect, it } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Context } from '../../src/context.js';
import { FunctionModule } from '../../src/decorator.js';
import { ContextBindingError } from '../../src/errors.js';
import { Executor } from '../../src/executor.js';
import { Registry } from '../../src/registry/registry.js';

describe('Executor context binding', () => {
  it('auto-binds executor on first call() (Issue #66)', async () => {
    const registry = new Registry();
    let observed: unknown = null;
    registry.register('test.observe', new FunctionModule({
      execute: (_inputs, context) => {
        observed = context.executor;
        return { ok: true };
      },
      moduleId: 'test.observe',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ ok: Type.Boolean() }),
      description: 'Captures executor from context',
    }));

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const ctx = Context.create();
    expect(ctx.executor).toBeNull();

    await executor.call('test.observe', {}, ctx);
    // Module saw the auto-bound executor on its child context.
    expect(observed).toBe(executor);
  });

  it('rebind on the same executor is idempotent (Issue #66)', async () => {
    const registry = new Registry();
    registry.register('test.noop', new FunctionModule({
      execute: () => ({ ok: true }),
      moduleId: 'test.noop',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ ok: Type.Boolean() }),
      description: 'noop',
    }));

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const ctx = Context.create();

    // Three calls on the same Context + Executor MUST NOT raise.
    await executor.call('test.noop', {}, ctx);
    await executor.call('test.noop', {}, ctx);
    await executor.call('test.noop', {}, ctx);
  });

  it('cross-executor rebind raises ContextBindingError (Issue #66)', () => {
    const executorA = new Executor({ registry: new Registry(), authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const executorB = new Executor({ registry: new Registry(), authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    // Manually bind to A using the internal helper, then try B.
    const ctx = Context.create()._withExecutor(executorA);
    expect(() => ctx._withExecutor(executorB)).toThrow(ContextBindingError);
  });
});
