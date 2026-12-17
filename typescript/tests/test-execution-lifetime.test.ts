import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { describe, expect, it } from 'vitest';
import { Type } from '@sinclair/typebox';
import { CancelToken } from '../src/cancel.js';
import { Context } from '../src/context.js';
import { Executor } from '../src/executor.js';
import { Registry } from '../src/registry/registry.js';

function deferred(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  return { promise: new Promise<void>((complete) => { resolve = complete; }), resolve: () => resolve() };
}
const turn = (): Promise<void> => new Promise((resolve) => setImmediate(resolve));

function cancellationFixture() {
  const started = deferred();
  const cleanup = deferred();
  const state = { cleaned: false };
  const registry = new Registry();
  registry.register('test.cleanup', {
    description: 'Cooperative execution with delayed finalization',
    inputSchema: Type.Object({}), outputSchema: Type.Object({}),
    async execute(_inputs: Record<string, unknown>, context: Context): Promise<Record<string, unknown>> {
      started.resolve();
      try {
        await new Promise<void>((resolve) => {
          if (context.signal.aborted) resolve();
          else context.signal.addEventListener('abort', () => { resolve(); }, { once: true });
        });
      } finally {
        await cleanup.promise;
        state.cleaned = true;
      }
      return {};
    },
  });
  return { executor: Executor.fromRegistry(registry, { authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() }), started, cleanup, state };
}

describe('execution lifetime after prompt cancellation', () => {
  it('drains actual child execution from its root token after executor rejection', async () => {
    const fixture = cancellationFixture();
    const token = new CancelToken();
    const context = Context.create(null, null, token, {});
    const call = fixture.executor.call('test.cleanup', {}, context);
    const rejected = expect(call).rejects.toMatchObject({ code: 'EXECUTION_CANCELLED' });
    await fixture.started.promise;
    token.cancel();
    await rejected;
    expect(fixture.state.cleaned).toBe(false);
    let drained = false;
    const draining = token.drain().then(() => { drained = true; });
    try {
      await turn();
      expect(drained).toBe(false);
    } finally { fixture.cleanup.resolve(); await draining; }
    expect(fixture.state.cleaned).toBe(true);
  });

  it('drains a timed-out child without delaying the executor deadline', async () => {
    const fixture = cancellationFixture();
    const token = new CancelToken();
    const context = Context.create(null, null, token, {}, null, Date.now() / 1000 + 0.2);
    const call = fixture.executor.call('test.cleanup', {}, context);
    const rejected = expect(call).rejects.toMatchObject({ code: 'MODULE_TIMEOUT' });
    await fixture.started.promise;
    await rejected;
    expect(fixture.state.cleaned).toBe(false);
    const draining = token.drain();
    fixture.cleanup.resolve();
    await draining;
    expect(fixture.state.cleaned).toBe(true);
  });

  it('drains an unused cancellation scope immediately', async () => {
    await expect(new CancelToken().drain()).resolves.toBeUndefined();
  });

});
