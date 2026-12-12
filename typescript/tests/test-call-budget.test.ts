import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { NoopAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { AllowAllAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink, type AuditRecord } from '../src/audit.js';
import { Type } from '@sinclair/typebox';
import { describe, expect, it, vi } from 'vitest';
import {
  APCore, CallBudget, CancelToken, Context, Executor, InMemoryGovernedApprovalHandler, Registry,
  STREAMING_MARKER, createAnnotations, createApprovalResult,
} from '../src/index.js';

const id = 'budget.run';
const emptySchema = Type.Object({});

function deferred() {
  let release!: () => void;
  const promise = new Promise<void>(resolve => { release = resolve; });
  return { promise, release };
}

function definition(execute: (_inputs: unknown, context: Context) => unknown) {
  return { description: 'Run a budgeted module', inputSchema: emptySchema, outputSchema: emptySchema, execute };
}

describe('CallBudget', () => {
  it('settles actual cost once, copies estimates, and keeps capabilities out of wire contexts', async () => {
    const estimatedCosts = { [id]: 4 };
    const budget = new CallBudget({ maxCalls: 2, maxCost: 6, estimatedCosts });
    estimatedCosts[id] = 9;
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const root = Context.create();
    const context = root.withBudget(budget);
    root.recordCost(1);
    expect(() => context.recordCost(1)).toThrow(expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' }));
    expect(context.child(id).toJSON().data).toEqual({});
    expect(context.toJSON()).toEqual(root.toJSON());

    const execute = vi.fn((_inputs: unknown, invocation: Context) => {
      expect(budget.snapshot()).toEqual({ callsUsed: 1, callsReserved: 0, costUsed: 4 });
      invocation.recordCost(0);
      expect(() => invocation.recordCost(1)).toThrow(expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' }));
      return {};
    });
    await client.register(id, definition(execute));
    expect((await client.validate(id, {}, context)).valid).toBe(true);
    expect(budget.snapshot()).toEqual({ callsUsed: 0, callsReserved: 0, costUsed: 0 });
    await expect(client.call(id, {}, context)).resolves.toEqual({});
    expect(budget.snapshot()).toEqual({ callsUsed: 1, callsReserved: 0, costUsed: 0 });
    expect(execute).toHaveBeenCalledOnce();
  });

  it('keeps concurrent call reservations and releases pending approval without spending', async () => {
    const registry = new Registry();
    const handlerEntered = deferred();
    const answer = deferred();
    const governedApprovalHandler = new InMemoryGovernedApprovalHandler();
    vi.spyOn(governedApprovalHandler, 'requestApproval').mockImplementation(async () => {
      handlerEntered.release();
      await answer.promise;
      return createApprovalResult({ status: 'pending', auditId: 'wait' });
    });
    const executor = new Executor({
      registry, governedApprovalHandler, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink(),
    });
    const execute = vi.fn(() => ({}));
    await registry.register(id, { ...definition(execute), annotations: createAnnotations({ requiresApproval: true }) });
    const budget = new CallBudget({ maxCalls: 1 });
    const context = Context.create().withBudget(budget);
    const pending = executor.call(id, {}, context);
    await handlerEntered.promise;
    try {
      expect(budget.snapshot()).toEqual({ callsUsed: 0, callsReserved: 1, costUsed: 0 });
      await expect(executor.call(id, {}, context.child('budget.parent'))).rejects.toMatchObject({
        code: 'CALL_BUDGET_EXCEEDED', retryable: false, details: { dimension: 'calls' },
      });
    } finally {
      answer.release();
    }
    await expect(pending).rejects.toMatchObject({ code: 'APPROVAL_PENDING' });
    expect(budget.snapshot()).toEqual({ callsUsed: 0, callsReserved: 0, costUsed: 0 });
    expect(execute).not.toHaveBeenCalled();
  });

  it('charges a failed business attempt and a separately submitted retry with tracing', async () => {
    const registry = new Registry();
    const execute = vi.fn().mockImplementationOnce(() => { throw new Error('retry'); }).mockReturnValue({});
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    await registry.register(id, definition(execute));
    const budget = new CallBudget({ maxCalls: 2, maxCost: 6, estimatedCosts: { [id]: 3 } });
    const context = Context.create().withBudget(budget);
    await expect(executor.callWithTrace(id, {}, context)).rejects.toMatchObject({ code: 'MODULE_EXECUTE_ERROR' });
    expect(budget.snapshot()).toEqual({ callsUsed: 1, callsReserved: 0, costUsed: 3 });
    const [output, trace] = await executor.callWithTrace(id, {}, context);
    expect(output).toEqual({});
    expect(trace.success).toBe(true);
    expect(budget.snapshot()).toEqual({ callsUsed: 2, callsReserved: 0, costUsed: 6 });
  });

  it('rejects estimates above the remaining limit and keeps reported overrun charged', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const execute = vi.fn((_inputs: unknown, context: Context) => {
      context.recordCost(7);
      return {};
    });
    await client.register(id, definition(execute));
    const estimatedCosts = { [id]: 3 };
    const low = new CallBudget({ maxCost: 2, estimatedCosts });
    await expect(client.call(id, {}, Context.create().withBudget(low))).rejects.toMatchObject({
      code: 'CALL_BUDGET_EXCEEDED', details: { dimension: 'cost' },
    });
    expect(low.snapshot()).toEqual({ callsUsed: 0, callsReserved: 0, costUsed: 0 });
    expect(execute).not.toHaveBeenCalled();
    const high = new CallBudget({ maxCost: 6, estimatedCosts });
    await expect(client.call(id, {}, Context.create().withBudget(high))).rejects.toMatchObject({
      code: 'CALL_BUDGET_EXCEEDED', details: { dimension: 'cost' },
    });
    expect(high.snapshot()).toEqual({ callsUsed: 1, callsReserved: 0, costUsed: 7 });
  });

  it.each([{ maxCalls: 0 }, { maxCost: 0 }])('does not apply budget limits during preflight (%o)', async (limits) => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const execute = vi.fn(() => ({}));
    await client.register(id, definition(execute));
    const budget = new CallBudget({ ...limits, estimatedCosts: { [id]: 1 } });
    const context = Context.create().withBudget(budget);
    const initial = budget.snapshot();
    expect((await client.validate(id, {}, context)).valid).toBe(true);
    expect(budget.snapshot()).toEqual(initial);
    expect(execute).not.toHaveBeenCalled();
  });

  it('preserves the handler result after a handled cost overrun and retains the charge', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const execute = vi.fn((_inputs: unknown, context: Context) => {
      expect(() => context.recordCost(2)).toThrow(expect.objectContaining({
        code: 'CALL_BUDGET_EXCEEDED', details: { dimension: 'cost' },
      }));
      return {};
    });
    await client.register(id, definition(execute));
    const budget = new CallBudget({ maxCost: 1 });
    const context = Context.create().withBudget(budget);
    await expect(client.call(id, {}, context)).resolves.toEqual({});
    await expect(client.call(id, {}, context)).rejects.toMatchObject({
      code: 'CALL_BUDGET_EXCEEDED', details: { dimension: 'cost' },
    });
    expect(budget.snapshot()).toEqual({ callsUsed: 1, callsReserved: 0, costUsed: 2 });
    expect(execute).toHaveBeenCalledOnce();
  });

  it('continues a stream after its producer handles a reported cost overrun', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const stream = vi.fn(async function* (_inputs: unknown, context: Context) {
      expect(() => context.recordCost(2)).toThrow(expect.objectContaining({ code: 'CALL_BUDGET_EXCEEDED' }));
      yield { done: true };
    });
    await client.register(id, { ...definition(() => ({})), stream, [STREAMING_MARKER]: true,
      annotations: createAnnotations({ streaming: true }) });
    const budget = new CallBudget({ maxCost: 1 });
    const context = Context.create().withBudget(budget);
    const running = client.streamWithCompletion(id, {}, context);
    await expect(running.chunks.next()).resolves.toMatchObject({ value: { done: true }, done: false });
    await expect(running.chunks.next()).resolves.toMatchObject({ done: true });
    await expect(running.completion).resolves.toMatchObject({ reason: 'completed' });
    expect(budget.snapshot()).toEqual({ callsUsed: 1, callsReserved: 0, costUsed: 2 });
    expect(stream).toHaveBeenCalledOnce();
  });

  it('charges a stream only when its registered producer starts and supports actual settlement', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const stream = vi.fn(async function* (_inputs: unknown, context: Context) {
      context.recordCost(2);
      yield { done: true };
    });
    await client.register(id, { ...definition(() => ({})), stream, [STREAMING_MARKER]: true,
      annotations: createAnnotations({ streaming: true }) });
    const budget = new CallBudget({ maxCalls: 1, maxCost: 6, estimatedCosts: { [id]: 3 } });
    const context = Context.create().withBudget(budget);
    const abandoned = client.streamWithCompletion(id, {}, context);
    await abandoned.close();
    expect(budget.snapshot()).toEqual({ callsUsed: 0, callsReserved: 0, costUsed: 0 });
    const running = client.streamWithCompletion(id, {}, context);
    expect(budget.snapshot()).toEqual({ callsUsed: 0, callsReserved: 0, costUsed: 0 });
    await expect(running.chunks.next()).resolves.toMatchObject({ value: { done: true }, done: false });
    await expect(running.chunks.next()).resolves.toMatchObject({ done: true });
    await expect(running.completion).resolves.toMatchObject({ reason: 'completed' });
    expect(budget.snapshot()).toEqual({ callsUsed: 1, callsReserved: 0, costUsed: 2 });
    expect(stream).toHaveBeenCalledOnce();
  });

  it('releases reservations when cancelled while waiting for approval before dispatch', async () => {
    const registry = new Registry();
    const execute = vi.fn(() => ({}));
    await registry.register(id, {
      ...definition(execute),
      annotations: createAnnotations({ requiresApproval: true }),
    });
    const approvalRequested = deferred();
    const release = deferred();
    const governedApprovalHandler = new InMemoryGovernedApprovalHandler('approved');
    const original = governedApprovalHandler.requestApproval.bind(governedApprovalHandler);
    vi.spyOn(governedApprovalHandler, 'requestApproval').mockImplementation(async request => {
      approvalRequested.release();
      await release.promise;
      return original(request);
    });
    const auditSink = new InMemoryAuditSink();
    const executor = new Executor({
      registry, governedApprovalHandler, authorizer: new LocalTestAuthorizer(), auditSink,
    });
    const token = new CancelToken();
    const budget = new CallBudget({ maxCalls: 1 });
    const invocation = executor.call(id, {}, Context.create(null, null, token).withBudget(budget));
    await approvalRequested.promise;
    try {
      expect(budget.snapshot()).toEqual({ callsUsed: 0, callsReserved: 1, costUsed: 0 });
      token.cancel();
      expect(budget.snapshot()).toEqual({ callsUsed: 0, callsReserved: 0, costUsed: 0 });
      await expect(invocation).rejects.toMatchObject({ code: 'EXECUTION_CANCELLED' });
    } finally {
      release.release();
    }
    expect(budget.snapshot()).toEqual({ callsUsed: 0, callsReserved: 0, costUsed: 0 });
    expect(execute).not.toHaveBeenCalled();
    expect(auditSink.records).toEqual([expect.objectContaining({
      phase: 'outcome', outcome: 'cancelled', executionState: 'not_executed',
    })]);
  });

  it('releases reserved calls when audit cannot acknowledge dispatch', async () => {
    const registry = new Registry();
    const execute = vi.fn(() => ({}));
    await registry.register(id, definition(execute));
    const executor = new Executor({
      registry,
      authorizer: new LocalTestAuthorizer(),
      auditSink: { record: (entry: AuditRecord) => ({ acknowledged: entry.phase !== 'intent' }) },
    });
    const budget = new CallBudget({ maxCalls: 1 });
    const context = Context.create().withBudget(budget);
    await expect(executor.call(id, {}, context)).rejects.toMatchObject({ code: 'AUDIT_RESERVATION_FAILED' });
    const stream = executor.streamWithCompletion(id, {}, context);
    await expect(stream.chunks.next()).rejects.toMatchObject({ code: 'AUDIT_RESERVATION_FAILED' });
    await expect(stream.completion).resolves.toMatchObject({ reason: 'failed' });
    expect(execute).not.toHaveBeenCalled();
    expect(budget.snapshot()).toEqual({ callsUsed: 0, callsReserved: 0, costUsed: 0 });
  });

});
