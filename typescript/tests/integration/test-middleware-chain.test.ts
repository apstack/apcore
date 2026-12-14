import { AllowAllAuthorizer as LocalTestAuthorizer } from '../../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../../src/audit.js';
import { describe, it, expect } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Executor } from '../../src/executor.js';
import { FunctionModule } from '../../src/decorator.js';
import { Registry } from '../../src/registry/registry.js';
import type { OutcomeObserver } from '../../src/resources.js';

function createEchoModule(): FunctionModule {
  return new FunctionModule({
    execute: (inputs) => ({ value: inputs['x'] ?? 'default' }),
    moduleId: 'echo',
    inputSchema: Type.Object({ x: Type.Optional(Type.String()) }),
    outputSchema: Type.Object({ value: Type.String() }),
    description: 'Echo module',
  });
}

describe('Extension Chain (Normalizers & OutcomeObservers)', () => {
  it('runs normalizers in order and outcome observers in order', async () => {
    const registry = new Registry();
    registry.register('echo', createEchoModule());

    const order: string[] = [];
    const obs1: OutcomeObserver = { observe: () => { order.push('obs-1'); } };
    const obs2: OutcomeObserver = { observe: () => { order.push('obs-2'); } };

    const executor = new Executor({
      registry,
      outcomeObservers: [obs1, obs2],
      authorizer: new LocalTestAuthorizer(),
      auditSink: new LocalTestAuditSink(),
      normalizers: [
        (_moduleId, inputs) => { order.push('normalize-1'); return inputs; },
        (_moduleId, inputs) => { order.push('normalize-2'); return inputs; },
      ],
    });
    await executor.call('echo', { x: 'test' });

    expect(order).toEqual(['normalize-1', 'normalize-2', 'obs-1', 'obs-2']);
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

  it('outcome observer receives detached output after the result settles', async () => {
    const registry = new Registry();
    registry.register('echo', createEchoModule());

    const seen: Record<string, unknown>[] = [];
    const obs: OutcomeObserver = {
      observe(redactedOutcome: unknown) {
        const snap = redactedOutcome as { redactedOutput: Record<string, unknown> };
        seen.push({ ...snap.redactedOutput });
        snap.redactedOutput['value'] = 'mutated';
      },
    };

    const executor = new Executor({ registry, outcomeObservers: [obs], authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const result = await executor.call('echo', { x: 'hello' });
    expect(result['value']).toBe('hello');
    expect(seen).toEqual([{ value: 'hello' }]);
  });

  it('addOutcomeObserver / removeOutcomeObserver at runtime', async () => {
    const registry = new Registry();
    registry.register('echo', createEchoModule());

    const calls: string[] = [];
    const obs: OutcomeObserver = { observe: () => { calls.push('tracked'); } };

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    executor.addOutcomeObserver(obs);

    await executor.call('echo', { x: 'a' });
    expect(calls).toEqual(['tracked']);

    expect(executor.removeOutcomeObserver(obs)).toBe(true);
    await executor.call('echo', { x: 'b' });
    expect(calls).toEqual(['tracked']); // Still just 1 call
  });
});
