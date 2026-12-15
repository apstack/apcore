/**
 * Regression tests for D-20 cancellation bypass (A-D-003 / A-D-004) and
 * D-19 versionHint forwarding through callWithTrace (A-D-005).
 *
 * D-20 requires a cancelled invocation to bypass the on_error observers.
 */

import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink, InMemoryAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { describe, expect, it, vi } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Executor } from '../src/executor.js';
import { Registry } from '../src/registry/registry.js';
import type { OutcomeObserver } from '../src/resources.js';
import { ExecutionCancelledError } from '../src/cancel.js';

class NonSuppressingObserver implements OutcomeObserver {
  readonly outcomes: Array<Record<string, unknown>> = [];
  observe(redactedOutcome: unknown): void {
    this.outcomes.push(redactedOutcome as Record<string, unknown>);
  }
}

function makeCancellingRegistry(id: string): Registry {
  const reg = new Registry();
  reg.register(id, {
    id,
    description: 'cancels mid-pipeline',
    inputSchema: Type.Object({}),
    outputSchema: Type.Object({}),
    execute: () => {
      throw new ExecutionCancelledError('cancelled mid-pipeline');
    },
  });
  return reg;
}

describe('D-20 cancellation propagates without suppression (A-D-003 call)', () => {
  it('propagates ExecutionCancelledError while read-only observer sees cancelled outcome', async () => {
    const reg = makeCancellingRegistry('test.cancel');
    const obs = new NonSuppressingObserver();
    const exec = new Executor({ registry: reg, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    exec.addOutcomeObserver(obs);

    await expect(exec.call('test.cancel', {})).rejects.toBeInstanceOf(ExecutionCancelledError);
    expect(obs.outcomes).toHaveLength(1);
    expect(obs.outcomes[0]).toMatchObject({ moduleOutcome: 'cancelled', errorCode: 'EXECUTION_CANCELLED' });
  });
});

describe('D-20 cancellation propagates without suppression (A-D-004 stream)', () => {
  it('propagates ExecutionCancelledError when unary fallback cancels', async () => {
    const reg = makeCancellingRegistry('test.cancel.stream');
    const obs = new NonSuppressingObserver();
    const exec = new Executor({ registry: reg, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    exec.addOutcomeObserver(obs);

    await expect(async () => {
      // eslint-disable-next-line @typescript-eslint/no-unused-vars
      for await (const _ of exec.stream('test.cancel.stream', {})) {
        // drain
      }
    }).rejects.toBeInstanceOf(ExecutionCancelledError);
    expect(obs.outcomes).toHaveLength(1);
    expect(obs.outcomes[0]).toMatchObject({ moduleOutcome: 'cancelled', errorCode: 'EXECUTION_CANCELLED' });
  });
});

describe('D-20 cancellation propagates without suppression (callWithTrace)', () => {
  it('propagates ExecutionCancelledError when traced module cancels', async () => {
    const reg = makeCancellingRegistry('test.cancel.trace');
    const obs = new NonSuppressingObserver();
    const exec = new Executor({ registry: reg, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    exec.addOutcomeObserver(obs);

    await expect(exec.callWithTrace('test.cancel.trace', {})).rejects.toBeInstanceOf(
      ExecutionCancelledError,
    );
    expect(obs.outcomes).toHaveLength(1);
    expect(obs.outcomes[0]).toMatchObject({ moduleOutcome: 'cancelled', errorCode: 'EXECUTION_CANCELLED' });
  });
});

describe('governed executor version selection (A-D-005)', () => {
  it('rejects unavailable version hints in call and stream', async () => {
    const registry = new Registry();
    const execute = vi.fn(() => ({}));
    await registry.register('module.versioned', {
      description: 'Fixture module',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({}),
      execute,
    });
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    await expect(executor.call('module.versioned', {}, null, '2.0.0'))
      .rejects.toMatchObject({ code: 'MODULE_NOT_FOUND' });
    const stream = executor.stream('module.versioned', {}, null, '3.0.0');
    await expect(stream.next()).rejects.toMatchObject({ code: 'MODULE_NOT_FOUND' });
    expect(execute).not.toHaveBeenCalled();
  });
  it('uses and audits the exact selected registration during a traced call', async () => {
    const registry = new Registry();
    const moduleId = 'module.versioned';
    const registration = (version: string) => ({
      description: 'Fixture module',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ version: Type.String() }),
      execute: () => ({ version }),
    });
    await registry.register(moduleId, registration('1.0.0'), '1.0.0');
    await registry.registerVersionSlot(moduleId, registration('2.0.0'), '2.0.0');
    const auditSink = new InMemoryAuditSink();
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink });

    const [output, trace] = await executor.callWithTrace(moduleId, {}, null, undefined, '2.0.0');
    expect(output).toEqual({ version: '2.0.0' });
    expect(trace.success).toBe(true);
    expect(auditSink.records.map(({ phase, moduleVersion }) => [phase, moduleVersion])).toEqual([
      ['intent', '2.0.0'], ['outcome', '2.0.0'],
    ]);
  });
});
