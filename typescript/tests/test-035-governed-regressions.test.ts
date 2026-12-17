import { describe, expect, it, vi } from 'vitest';
import {
  AllowAllAuthorizer,
  CallbackAuthorizer,
  CallBudget,
  CancelToken,
  Context,
  DenyAllAuthorizer,
  Executor,
  FakeClock,
  InMemoryAuditSink,
  type ModuleError,
  PolicyEvaluationError,
  Registry,
  ScopedBorrowGuard,
  ScopedViewClosedError,
  STREAMING_MARKER,
  createAnnotations,
  createApprovalResult,
  createIdentity,
  createInjectKey,
  type AdmissionGuard,
  type AdmissionPermit,
  type AdmissionView,
  type ResourceFactory,
  type RollbackResult,
  type UnitOfWork,
  type UnitOfWorkFactory,
} from '../src/index.js';

const allow = new AllowAllAuthorizer();

function latch(): { promise: Promise<void>; release: () => void } {
  let release!: () => void;
  const promise = new Promise<void>((resolve) => { release = resolve; });
  return { promise, release };
}

function streamingModule(stream: (inputs: Record<string, unknown>, ctx: Context) => AsyncGenerator<Record<string, unknown>>) {
  return {
    [STREAMING_MARKER]: true as const,
    description: 'streaming test module',
    inputSchema: { type: 'object' },
    outputSchema: { type: 'object' },
    async *stream(inputs: Record<string, unknown>, ctx: Context) {
      yield* stream(inputs, ctx);
    },
    execute: () => ({}),
  };
}

function uowFactory(
  beginImpl: () => Promise<UnitOfWork>,
): UnitOfWorkFactory {
  return {
    injectKey: createInjectKey('db'),
    async begin(): Promise<UnitOfWork> {
      return beginImpl();
    },
  };
}

function simpleUow(rollback: () => Promise<RollbackResult>): UnitOfWork {
  return {
    value: {},
    commit: async () => ({ state: 'committed' as const }),
    rollback,
  };
}

describe('governed stream acknowledgement and cancellation', () => {
  it('throws AuditPostCommitError when a consumer breaks out of a fail_closed stream', async () => {
    const registry = new Registry();
    await registry.register(
      'mod.break',
      streamingModule(async function* () {
        yield { a: 1 };
        yield { a: 2 };
      }),
    );
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: { record: (r) => ({ acknowledged: r.phase === 'intent' }) },
    });
    const consume = async (): Promise<void> => {
      for await (const _chunk of executor.stream('mod.break', {})) {
        break;
      }
    };
    await expect(consume()).rejects.toMatchObject({ code: 'AUDIT_POST_COMMIT_FAILED' });
  });

  it.each([
    ['emergency_stop', 'EXECUTION_CANCELLED', 'cancelled'],
    ['budget_exceeded', 'CALL_BUDGET_EXCEEDED', 'failed'],
    ['timeout', 'MODULE_TIMEOUT', 'timed_out'],
  ] as const)(
    'streamWithCompletion preserves %s cancellation reason and code',
    async (reason, expectedCode, expectedReason) => {
      const registry = new Registry();
      await registry.register(
        'mod.cancel',
        streamingModule(async function* () {
          yield { a: 1 };
          await new Promise<never>(() => {});
        }),
      );
      const executor = new Executor({
        registry,
        authorizer: allow,
        auditSink: new InMemoryAuditSink(),
      });
      const parent = new CancelToken();
      const stream = executor.streamWithCompletion(
        'mod.cancel',
        {},
        Context.create(null, null, parent),
      );
      await expect(stream.chunks.next()).resolves.toEqual({ value: { a: 1 }, done: false });
      parent.cancel(reason);
      const nextErr = await stream.chunks.next().catch((err: unknown) => err);
      expect(nextErr).toMatchObject({ code: expectedCode });
      if (reason !== 'budget_exceeded' && reason !== 'timeout') {
        expect((nextErr as ModuleError & { reason?: string }).reason).toBe(reason);
      }
      await expect(stream.completion).resolves.toMatchObject({
        reason: expectedReason,
        errorCode: expectedCode,
      });
    },
  );

  it('streamWithCompletion surfaces AuditPostCommitError over cancellation', async () => {
    const registry = new Registry();
    await registry.register(
      'mod.postcancel',
      streamingModule(async function* () {
        yield { a: 1 };
        await new Promise<never>(() => {});
      }),
    );
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: { record: (r) => ({ acknowledged: r.phase === 'intent' }) },
    });
    const parent = new CancelToken();
    const stream = executor.streamWithCompletion(
      'mod.postcancel',
      {},
      Context.create(null, null, parent),
    );
    await expect(stream.chunks.next()).resolves.toMatchObject({ done: false, value: { a: 1 } });
    parent.cancel('caller_cancelled');
    await expect(stream.completion).resolves.toMatchObject({
      reason: 'failed',
      errorCode: 'AUDIT_POST_COMMIT_FAILED',
      auditStatus: 'post_commit_failed',
    });
  });

  it('runGovernedStream reports unknown execution state and no duration when resource acquisition fails before start', async () => {
    const registry = new Registry();
    await registry.register(
      'mod.resfail',
      streamingModule(async function* () {
        yield { a: 1 };
      }),
    );
    let captured: Context | undefined;
    const authorizer = new CallbackAuthorizer((request) => {
      captured = request.context;
      return { verdict: 'allow' };
    });
    const executor = new Executor({
      registry,
      authorizer,
      auditSink: new InMemoryAuditSink(),
      resourceFactories: [
        {
          injectKey: createInjectKey('res'),
          open: async () => {
            throw new Error('resource unavailable');
          },
        },
      ],
    });
    const stream = executor.streamWithCompletion('mod.resfail', {});
    await expect(stream.chunks.next()).rejects.toMatchObject({
      code: 'RESOURCE_ACQUISITION_FAILED', retryable: false,
    });
    const completion = await stream.completion;
    expect(completion).toMatchObject({
      executionState: 'unknown',
      errorCode: 'RESOURCE_ACQUISITION_FAILED',
    });
    expect(captured?.executionDurationMs).toBeUndefined();
  });

  it('runGovernedStream disposes its derived CancelToken when UnitOfWorkFactory is configured', async () => {
    const registry = new Registry();
    await registry.register('mod.uowstream', streamingModule(async function* () {
      yield { a: 1 };
    }));
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: new InMemoryAuditSink(),
      unitOfWorkFactory: {
        injectKey: createInjectKey('db'),
        async begin() {
          throw new Error('unused');
        },
      },
    });
    const parent = new CancelToken();
    const gen = executor.stream('mod.uowstream', {}, Context.create(null, null, parent));
    await expect(gen.next()).rejects.toMatchObject({ code: 'CONFIG_INVALID' });
    expect((parent as unknown as { _children: Set<unknown> })._children.size).toBe(0);
  });
});

describe('Step 9 deadline recheck and UnitOfWork rollback semantics', () => {
  it.each(['unary', 'stream'] as const)(
    'settles a %s budget denial before opening resources or a unit of work',
    async (mode) => {
      const moduleId = 'mod.budgetdenial';
      const registry = new Registry();
      const dispatch = vi.fn(() => ({}));
      await registry.register(moduleId, mode === 'unary' ? {
        description: 'budget-test module',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        execute: dispatch,
      } : streamingModule(async function* () { yield dispatch(); }));
      const sink = new InMemoryAuditSink();
      const open = vi.fn(() => ({ value: 1, close: () => undefined }));
      const begin = vi.fn(async () => simpleUow(async () => ({ state: 'rolled_back' })));
      const executor = new Executor({
        registry,
        authorizer: allow,
        auditSink: sink,
        resourceFactories: [{ injectKey: createInjectKey('resource'), open }],
        unitOfWorkFactory: mode === 'unary' ? uowFactory(begin) : undefined,
      });
      const budget = new CallBudget({ maxCost: 0, estimatedCosts: { [moduleId]: 1 } });
      const context = Context.create().withBudget(budget);
      if (mode === 'unary') {
        await expect(executor.invoke(moduleId, {}, context)).resolves.toMatchObject({
          executionState: 'not_executed', commitState: 'not_started', auditStatus: 'recorded',
          error: { code: 'CALL_BUDGET_EXCEEDED' },
        });
      } else {
        const stream = executor.streamWithCompletion(moduleId, {}, context);
        await expect(stream.chunks.next()).rejects.toMatchObject({ code: 'CALL_BUDGET_EXCEEDED' });
        await expect(stream.completion).resolves.toMatchObject({
          executionState: 'not_executed', auditStatus: 'recorded', errorCode: 'CALL_BUDGET_EXCEEDED',
        });
      }
      expect(open).not.toHaveBeenCalled();
      expect(begin).not.toHaveBeenCalled();
      expect(dispatch).not.toHaveBeenCalled();
      expect(sink.records.map(({ phase, errorCode }) => ({ phase, errorCode }))).toEqual([
        { phase: 'intent', errorCode: null },
        { phase: 'outcome', errorCode: 'CALL_BUDGET_EXCEEDED' },
      ]);
      expect(budget.snapshot()).toEqual({ callsUsed: 0, callsReserved: 0, costUsed: 0 });
    },
  );

  it.each([false, true])('drains a sealed transaction view before settling (timeout=%s)', async (timeout) => {
    const moduleId = 'mod.borrow';
    const registry = new Registry();
    const clock = new FakeClock(0);
    const guard = new ScopedBorrowGuard();
    const key = createInjectKey<{ borrow(): void }>('db');
    const resourceClosed = vi.fn();
    const commit = vi.fn(async () => ({ state: 'committed' as const }));
    const rollback = vi.fn(async () => ({ state: 'rolled_back' as const }));
    const businessView = { borrow: () => guard.enter() };
    await registry.register(moduleId, {
      description: 'transaction-view module',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: (_inputs: unknown, context: Context) => {
        context.inject(key).borrow();
        return {};
      },
    });
    const audit = new InMemoryAuditSink();
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: audit,
      clock,
      settings: { globalTimeoutMs: 10 },
      resourceFactories: [{
        injectKey: createInjectKey('resource'),
        open: () => ({ value: {}, close: resourceClosed }),
      }],
      unitOfWorkFactory: {
        injectKey: key,
        async begin() { return { value: businessView, borrowGuard: guard, commit, rollback }; },
      },
    });
    const call = executor.invoke(moduleId, {});
    await vi.waitFor(() => expect(guard.isSealed).toBe(true));
    expect(guard.activeBorrows).toBe(1);
    expect(() => businessView.borrow()).toThrow(ScopedViewClosedError);
    expect(commit).not.toHaveBeenCalled();
    expect(rollback).not.toHaveBeenCalled();
    expect(resourceClosed).not.toHaveBeenCalled();
    if (timeout) {
      clock.advance(10);
      await expect(call).resolves.toMatchObject({
        executionState: 'unknown', commitState: 'unknown', error: { code: 'MODULE_TIMEOUT' },
      });
      expect(audit.records.find(({ phase }) => phase === 'outcome')).toMatchObject({
        executionState: 'unknown', errorCode: 'MODULE_TIMEOUT',
      });
      expect(rollback).not.toHaveBeenCalled();
      expect(registry.activeLeases(registry.currentGenerationHandle(moduleId)!)).toBe(1);
    }
    guard.exit();
    if (timeout) {
      await vi.waitFor(() => expect(resourceClosed).toHaveBeenCalledOnce());
      expect(rollback).toHaveBeenCalledOnce();
      expect(commit).not.toHaveBeenCalled();
    } else {
      await expect(call).resolves.toMatchObject({ status: 'succeeded', commitState: 'committed' });
      expect(commit).toHaveBeenCalledOnce();
      expect(rollback).not.toHaveBeenCalled();
    }
  });

  for (const stage of ['open', 'stream', 'begin'] as const) {
    it.each(['timeout', 'cancelled'] as const)(
      `delivers %s while ${stage} is pending and retains ownership through cleanup`,
      async (reason) => {
        const moduleId = 'mod.pending';
        const registry = new Registry();
        const dispatch = vi.fn(() => ({}));
        await registry.register(moduleId, {
          ...streamingModule(async function* () { yield dispatch(); }),
          execute: dispatch,
        });
        const handle = registry.currentGenerationHandle(moduleId)!;
        const clock = new FakeClock(0);
        const token = new CancelToken();
        const context = Context.create(null, null, token);
        const entered = latch();
        const resume = latch();
        const closing = latch();
        const finish = latch();
        const events: string[] = [];
        const releaseCapacity = vi.fn();
        const block = async () => {
          entered.release();
          await resume.promise;
        };
        const executor = new Executor({
          registry,
          authorizer: allow,
          auditSink: new InMemoryAuditSink(),
          clock,
          settings: { globalTimeoutMs: 10 },
          admissionGuards: [{ acquire: () => ({ recordOutcome() {}, releaseCapacity }) }],
          resourceFactories: [
            {
              injectKey: createInjectKey('first'),
              open: () => ({
                value: {},
                async close(r: string) {
                  events.push('first:' + r);
                  closing.release();
                  await finish.promise;
                },
              }),
            },
            {
              injectKey: createInjectKey('second'),
              async open() {
                if (stage !== 'begin') await block();
                return { value: {}, close(r: string) { events.push('second:' + r); } };
              },
            },
          ],
          unitOfWorkFactory: stage === 'begin' ? uowFactory(async () => {
            await block();
            return simpleUow(async () => {
              events.push('rollback');
              return { state: 'rolled_back' };
            });
          }) : undefined,
        });
        const code = reason === 'timeout' ? 'MODULE_TIMEOUT' : 'EXECUTION_CANCELLED';
        const call = async () => {
          if (stage === 'stream') {
            const stream = executor.streamWithCompletion(moduleId, {}, context);
            await expect(stream.chunks.next()).rejects.toMatchObject({ code });
            await expect(stream.completion).resolves.toMatchObject({ executionState: 'unknown', errorCode: code });
          } else {
            await expect(executor.invoke(moduleId, {}, context)).resolves.toMatchObject({
              executionState: 'unknown', retryable: false, recovery: { action: 'reconcile' },
              commitState: stage === 'begin' ? 'unknown' : 'not_applicable', error: { code },
            });
          }
        };
        const result = call();
        await entered.promise;
        if (reason === 'timeout') clock.advance(10);
        else token.cancel('caller_cancelled');
        await result;
        expect(events).toEqual([]);
        expect(registry.activeLeases(handle)).toBe(1);
        expect(releaseCapacity).not.toHaveBeenCalled();
        resume.release();
        await closing.promise;
        expect(events).toEqual([
          ...(stage === 'begin' ? ['rollback'] : []), 'second:' + reason, 'first:' + reason,
        ]);
        expect(registry.activeLeases(handle)).toBe(1);
        expect(releaseCapacity).not.toHaveBeenCalled();
        finish.release();
        await vi.waitFor(() => expect(registry.activeLeases(handle)).toBe(0));
        expect(releaseCapacity).toHaveBeenCalledOnce();
        expect(dispatch).not.toHaveBeenCalled();
      },
    );
  }

  it.each(['invoke', 'stream'])('stops %s between resource acquisitions on timeout', async (mode) => {
    const second = vi.fn();
    const close = vi.fn();
    const registry = new Registry();
    const execute = vi.fn(() => ({ ok: true }));
    await registry.register('mod.r05', {
      description: 'r05',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute,
    });
    const clock = new FakeClock(0);
    const sink = new InMemoryAuditSink();
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: sink,
      clock,
      settings: { globalTimeoutMs: 10 },
      resourceFactories: [
        {
          injectKey: createInjectKey('res'),
          open: async () => {
            clock.advance(20);
            return { value: 1, close };
          },
        },
        { injectKey: createInjectKey('second'), open: second },
      ],
    });
    if (mode === 'stream') {
      const stream = executor.streamWithCompletion('mod.r05', {});
      await expect(stream.chunks.next()).rejects.toMatchObject({ code: 'MODULE_TIMEOUT' });
      expect(await stream.completion).toMatchObject({ executionState: 'unknown' });
    } else {
      expect(await executor.invoke('mod.r05', {})).toMatchObject({
        status: 'timed_out', executionState: 'unknown', retryable: false,
        recovery: { action: 'reconcile' }, error: { code: 'MODULE_TIMEOUT' },
      });
    }
    expect(second).not.toHaveBeenCalled();
    expect(close).toHaveBeenCalledExactlyOnceWith('timeout');
    expect(execute).not.toHaveBeenCalled();
    expect(sink.records.at(-1)).toMatchObject({
      phase: 'outcome',
      errorCode: 'MODULE_TIMEOUT',
      executionState: 'unknown',
    });
  });

  it('reports rolled_back commit state when post-begin cancellation rolls back cleanly', async () => {
    const registry = new Registry();
    const execute = vi.fn(() => ({ ok: true }));
    await registry.register('mod.uowcancel', {
      description: 'uow cancel',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute,
    });
    const token = new CancelToken();
    const sink = new InMemoryAuditSink();
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: sink,
      unitOfWorkFactory: uowFactory(async () => {
        token.cancel('caller_cancelled');
        return simpleUow(async () => ({ state: 'rolled_back' }));
      }),
    });
    const outcome = await executor.invoke('mod.uowcancel', {}, Context.create(null, null, token));
    expect(execute).not.toHaveBeenCalled();
    expect(outcome).toMatchObject({
      status: 'cancelled',
      executionState: 'unknown',
      commitState: 'rolled_back',
      retryable: false,
    });
    expect(sink.records.at(-1)).toMatchObject({
      phase: 'outcome',
      commitState: 'rolled_back',
      executionState: 'unknown',
    });
  });

  it.each(['unknown', 'throws'] as const)(
    'surfaces TRANSACTION_ROLLBACK_FAILED with unknown state when rollback result is %s',
    async (mode) => {
      const registry = new Registry();
      const execute = vi.fn(() => ({ ok: true }));
      await registry.register('mod.uowunknown', {
        description: 'uow unknown',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        execute,
      });
      const token = new CancelToken();
      const sink = new InMemoryAuditSink();
      const executor = new Executor({
        registry,
        authorizer: allow,
        auditSink: sink,
        unitOfWorkFactory: uowFactory(async () => {
          token.cancel('caller_cancelled');
          return simpleUow(async () => {
            if (mode === 'throws') throw new Error('rollback lost');
            return { state: 'unknown' };
          });
        }),
      });
      const outcome = await executor.invoke('mod.uowunknown', {}, Context.create(null, null, token));
      expect(execute).not.toHaveBeenCalled();
      expect(outcome).toMatchObject({
        status: 'failed',
        executionState: 'unknown',
        commitState: 'unknown',
        retryable: false,
        error: { code: 'TRANSACTION_ROLLBACK_FAILED' },
        recovery: { action: 'reconcile' },
      });
      expect(sink.records.at(-1)).toMatchObject({
        phase: 'outcome',
        commitState: 'unknown',
        executionState: 'unknown',
        errorCode: 'TRANSACTION_ROLLBACK_FAILED',
      });
    },
  );
});

describe('independent Step 11 settlement deadline', () => {
  it('times out a hanging outcome audit without a caller deadline', async () => {
    const registry = new Registry();
    const clock = new FakeClock();
    const writingOutcome = latch();
    await registry.register('mod.outcome', {
      description: 'standard module',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({}),
    });
    const executor = new Executor({
      registry, clock, authorizer: allow,
      auditSink: {
        record(entry) {
          if (entry.phase === 'intent') return { acknowledged: true };
          writingOutcome.release();
          return new Promise(() => {});
        },
      },
    });
    const invocation = executor.invoke('mod.outcome', {});
    await writingOutcome.promise;
    clock.advance(2_000);
    await expect(invocation).resolves.toMatchObject({
      executionState: 'executed', auditStatus: 'post_commit_failed',
      error: { code: 'AUDIT_POST_COMMIT_FAILED' }, recovery: { action: 'reconcile' },
    });
  });

  it('shares one settlement budget between writing the pending outcome and confirming it', async () => {
    const registry = new Registry();
    const clock = new FakeClock();
    const confirming = latch();
    const lateConfirmation = latch();
    await registry.register('mod.pending', {
      description: 'approval test module',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      annotations: createAnnotations({ requiresApproval: true }),
      execute: () => ({}),
    });
    const executor = new Executor({
      registry, clock, authorizer: allow,
      auditSink: {
        record() {
          clock.advance(1_500);
          return { acknowledged: true, recordId: 'audit-receipt' };
        },
      },
      approvalHandler: {
        requestApproval: async () => createApprovalResult({ status: 'pending', auditId: 'awaiting' }),
        verifyApproval: async () => ({ valid: false, status: 'rejected' }),
        consumeApproval: async () => ({ consumed: false, status: 'rejected' }),
      },
      approvalAuditCoordinator: {
        async confirmApprovalAudit() {
          confirming.release();
          await lateConfirmation.promise;
          return { confirmed: true };
        },
      },
    });
    const invocation = executor.invoke('mod.pending', {});
    await confirming.promise;
    clock.advance(500);
    const result = await invocation;
    expect(result).toMatchObject({
      status: 'failed', auditStatus: 'recorded', retryable: false,
      error: { code: 'AUDIT_PRE_DISPATCH_FAILED' }, recovery: { action: 'reconcile' },
    });
    expect(result.approval).toBeUndefined();
    lateConfirmation.release();
  });

  it.each([false, true])('returns no invented correlation for an untracked pending result (auditDisabled=%s)', async (auditDisabled) => {
    const registry = new Registry();
    await registry.register('mod.untracked', {
      description: 'approval test module',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      annotations: createAnnotations({ requiresApproval: true }),
      execute: () => ({}),
    });
    const executor = new Executor({
      registry, authorizer: allow, auditDisabled, auditFailurePolicy: 'fail_open',
      auditSink: new InMemoryAuditSink(),
      approvalHandler: {
        requestApproval: async () => createApprovalResult({ status: 'pending' }),
        verifyApproval: async () => ({ valid: false, status: 'rejected' }),
        consumeApproval: async () => ({ consumed: false, status: 'rejected' }),
      },
    });
    await expect(executor.invoke('mod.untracked', {})).resolves.toMatchObject({
      status: 'pending_approval', approval: { status: 'pending', approvalCorrelationId: null },
    });
  });
});

describe('pre-admission audit completeness and disabled audit invariants', () => {
  it('emits an outcome audit for a credential-format failure before module lookup', async () => {
    const registry = new Registry();
    await registry.register('mod.cred', {
      description: 'credential',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({}),
    });
    const sink = new InMemoryAuditSink();
    const executor = new Executor({ registry, authorizer: allow, auditSink: sink });
    const outcome = await executor.invoke('mod.cred', { _approval_token: '' });
    expect(outcome.error?.code).toBe('GENERAL_INVALID_INPUT');
    expect(outcome.auditStatus).toBe('recorded');
    expect(outcome.auditId).toBeTruthy();
    expect(sink.records).toHaveLength(1);
    expect(sink.records[0]).toMatchObject({
      phase: 'outcome',
      executionState: 'not_executed',
      errorCode: 'GENERAL_INVALID_INPUT',
    });
  });

  it('emits an outcome audit for deferred Step 6 MODULE_DISABLED under allow_conditional', async () => {
    const registry = new Registry();
    await registry.register('mod.disabled', {
      description: 'disabled',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({}),
    });
    registry.disable('mod.disabled');
    const sink = new InMemoryAuditSink();
    const executor = new Executor({
      registry,
      authorizer: new CallbackAuthorizer((request) =>
        request.phase === 'pre_execute'
          ? { verdict: 'allow_conditional' }
          : { verdict: 'allow' },
      ),
      auditSink: sink,
    });
    const outcome = await executor.invoke('mod.disabled', {});
    expect(outcome.error?.code).toBe('MODULE_DISABLED');
    expect(outcome.auditStatus).toBe('recorded');
    expect(sink.records).toHaveLength(1);
    expect(sink.records[0]).toMatchObject({
      phase: 'outcome',
      errorCode: 'MODULE_DISABLED',
      executionState: 'not_executed',
    });
  });

  it('emits an outcome audit for call-chain depth failures before authorization', async () => {
    const registry = new Registry();
    await registry.register('mod.depth', {
      description: 'depth',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({}),
    });
    const sink = new InMemoryAuditSink();
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: sink,
      maxCallDepth: 1,
    });
    const ctx = new Context('trace-depth', null, ['a', 'b']);
    const outcome = await executor.invoke('mod.depth', {}, ctx);
    expect(outcome.error?.code).toBe('CALL_DEPTH_EXCEEDED');
    expect(outcome.auditStatus).toBe('recorded');
    expect(sink.records).toHaveLength(1);
    expect(sink.records[0]).toMatchObject({
      phase: 'outcome',
      executionState: 'not_executed',
      errorCode: 'CALL_DEPTH_EXCEEDED',
    });
  });

  it('honors auditDisabled centrally for pre-Step-9 denial audits', async () => {
    const registry = new Registry();
    await registry.register('mod.deny', {
      description: 'deny',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({}),
    });
    const sink = new InMemoryAuditSink();
    const executor = new Executor({
      registry,
      authorizer: new DenyAllAuthorizer(),
      auditSink: sink,
      auditDisabled: true,
    });
    await expect(executor.call('mod.deny', {})).rejects.toMatchObject({ code: 'ACL_DENIED' });
    expect(sink.records).toHaveLength(0);
  });

  it('suppresses audit writes during dry-run validate()', async () => {
    const registry = new Registry();
    await registry.register('mod.pf', {
      description: 'preflight',
      inputSchema: { type: 'object', required: ['x'], properties: { x: { type: 'integer' } } },
      outputSchema: { type: 'object' },
      execute: () => ({}),
    });
    const sink = new InMemoryAuditSink();
    const executor = new Executor({ registry, authorizer: allow, auditSink: sink });
    const report = await executor.validate('mod.pf', {});
    expect(report.valid).toBe(false);
    expect(sink.records).toHaveLength(0);
  });

  it('reports commitState not_started before Step 9 when UnitOfWorkFactory is configured', async () => {
    const registry = new Registry();
    await registry.register('mod.precommit', {
      description: 'precommit',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({}),
    });
    const sink = new InMemoryAuditSink();
    const executor = new Executor({
      registry,
      authorizer: new DenyAllAuthorizer(),
      auditSink: sink,
      unitOfWorkFactory: {
        injectKey: createInjectKey('db'),
        async begin() {
          throw new Error('should not begin');
        },
      },
    });
    const outcome = await executor.invoke('mod.precommit', {});
    expect(outcome.error?.code).toBe('ACL_DENIED');
    expect(outcome.commitState).toBe('not_started');
    expect(sink.records.at(-1)?.commitState).toBe('not_started');
  });

  it('denial audits before Step 5 keep the safe field allowlist', async () => {
    const registry = new Registry();
    await registry.register('mod.allowlist', {
      description: 'allowlist',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({}),
    });
    const sink = new InMemoryAuditSink();
    const executor = new Executor({
      registry,
      authorizer: new DenyAllAuthorizer(),
      auditSink: sink,
    });
    await executor.invoke('mod.allowlist', { secret: 'value' });
    const record = sink.records.at(-1)!;
    expect(record).toMatchObject({
      phase: 'outcome',
      outcome: 'denied',
      redactedInputs: null,
      redactedOutput: null,
      canonicalArgsDigest: null,
    });
  });
});

describe('AdmissionGuard, ResourceScope, and Step 7 metadata', () => {
  it('passes moduleId (not the message) to PolicyEvaluationError for AdmissionGuard faults', async () => {
    const registry = new Registry();
    await registry.register('mod.guard', {
      description: 'guard',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({}),
    });
    const throwingGuard: AdmissionGuard = {
      acquire(): AdmissionPermit {
        throw new Error('boom');
      },
    };
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: new InMemoryAuditSink(),
      admissionGuards: [throwingGuard],
    });
    const error = await executor.call('mod.guard', {}).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(PolicyEvaluationError);
    expect((error as PolicyEvaluationError).details['moduleId']).toBe('mod.guard');

    const malformedGuard: AdmissionGuard = {
      acquire(): AdmissionPermit {
        return {} as AdmissionPermit;
      },
    };
    const executor2 = new Executor({
      registry,
      authorizer: allow,
      auditSink: new InMemoryAuditSink(),
      admissionGuards: [malformedGuard],
    });
    const error2 = await executor2.call('mod.guard', {}).catch((e: unknown) => e);
    expect(error2).toBeInstanceOf(PolicyEvaluationError);
    expect((error2 as PolicyEvaluationError).details['moduleId']).toBe('mod.guard');
  });

  it('uses identity.attrs.tenant_id for AdmissionView and ResourceScope partition ids', async () => {
    const registry = new Registry();
    await registry.register('mod.tenant', {
      description: 'tenant',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({ ok: true }),
    });
    const seenGuard: string[] = [];
    const seenResource: string[] = [];
    const guard: AdmissionGuard = {
      acquire(view: AdmissionView): AdmissionPermit {
        seenGuard.push(view.partitionId);
        return { recordOutcome() {}, releaseCapacity() {} };
      },
    };
    const factory: ResourceFactory = {
      injectKey: createInjectKey('res'),
      async open(scope) {
        seenResource.push(scope.partitionId);
        return { value: 1, close: async () => {} };
      },
    };
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: new InMemoryAuditSink(),
      admissionGuards: [guard],
      resourceFactories: [factory],
    });
    const ctx = Context.create(createIdentity('u1', 'user', ['r'], { tenant_id: 'tenant-a' }));
    await executor.call('mod.tenant', {}, ctx);
    expect(seenGuard).toEqual(['tenant-a']);
    expect(seenResource).toEqual(['tenant-a']);
  });
});

describe('streaming internals, pipeline introspection, and executor lifetime', () => {
  it('describePipeline reports the fixed 11-step governed pipeline', () => {
    const executor = new Executor({ registry: new Registry(), authorizer: allow });
    const info = executor.describePipeline();
    expect(info).toEqual({
      name: 'governed',
      stepCount: 11,
      stepNames: [
        'context_creation',
        'module_lookup',
        'pre_execute_authorization',
        'input_normalization',
        'input_validation',
        'post_validation_authorization',
        'approval_verification',
        'dispatch_admission',
        'execute',
        'output_validation',
        'audit_outcome',
      ],
      description: 'Fixed governed execution pipeline',
    });
    expect(executor.listStrategies()).toEqual([info]);
  });

  it('preserves constructor and prototype keys when merging stream chunks', async () => {
    const registry = new Registry();
    await registry.register(
      'mod.merge',
      streamingModule(async function* () {
        yield JSON.parse('{"constructor":{"a":1},"prototype":{"x":1}}') as Record<string, unknown>;
        yield JSON.parse('{"constructor":{"b":2}}') as Record<string, unknown>;
      }),
    );
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: new InMemoryAuditSink(),
    });
    const stream = executor.streamWithCompletion('mod.merge', {});
    const chunks: Record<string, unknown>[] = [];
    for await (const chunk of stream.chunks) chunks.push(chunk);
    const completion = await stream.completion;
    expect(chunks).toHaveLength(2);
    expect(completion.output).toEqual(
      JSON.parse('{"constructor":{"a":1,"b":2},"prototype":{"x":1}}'),
    );
  });

  it('tracks in-flight streams in activeAttempts until the stream ends', async () => {
    const registry = new Registry();
    await registry.register(
      'mod.active',
      streamingModule(async function* () {
        yield { a: 1 };
      }),
    );
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: new InMemoryAuditSink(),
    });
    const gen = executor.stream('mod.active', {});
    await expect(gen.next()).resolves.toEqual({ value: { a: 1 }, done: false });
    expect(executor.activeAttemptsCount).toBe(1);
    let waited = false;
    const wait = executor.waitForActiveAttempts().then(() => {
      waited = true;
    });
    await Promise.resolve();
    expect(waited).toBe(false);
    await gen.return(undefined);
    await wait;
    expect(waited).toBe(true);
    expect(executor.activeAttemptsCount).toBe(0);
  });

  it('records governed stream duration only after execution actually started', async () => {
    const registry = new Registry();
    await registry.register(
      'mod.duration',
      streamingModule(async function* () {
        yield { ok: true };
      }),
    );
    let captured: Context | undefined;
    const executor = new Executor({
      registry,
      authorizer: new CallbackAuthorizer((request) => {
        captured = request.context;
        return { verdict: 'allow' };
      }),
      auditSink: new InMemoryAuditSink(),
    });
    const stream = executor.streamWithCompletion('mod.duration', {});
    for await (const _chunk of stream.chunks) {
      // drain
    }
    await stream.completion;
    expect(captured?.executionDurationMs).toBeTypeOf('number');
  });
});

it('reports only dispatch time to observers and zero duration on intent', async () => {
  const registry = new Registry();
  const clock = new FakeClock();
  const observe = vi.fn();
  const sink = new InMemoryAuditSink();
  await registry.register('demo.timing', {
    description: 'timing', inputSchema: { type: 'object' }, outputSchema: { type: 'object' },
    execute() { clock.advance(20); return {}; },
  });
  const executor = new Executor({
    registry, clock, auditSink: sink, outcomeObservers: [{ observe }],
    authorizer: new CallbackAuthorizer(() => { clock.advance(5); return { verdict: 'allow' }; }),
  });
  await executor.call('demo.timing', {});
  expect(sink.records.map((record) => record.durationMs)).toEqual([0, 30]);
  expect(observe).toHaveBeenCalledWith(expect.objectContaining({ durationMs: 20 }));
});

it('rejects a replacement whose metadata getter changes the generation', async () => {
  const registry = new Registry();
  const id = 'mod.reentrant';
  const original = streamingModule(async function* () { yield {}; });
  await registry.register(id, original);
  const reservation = registry.beginReload(id);
  expect(() => registry.commitReplace(reservation, {
    ...original,
    get tags() {
      registry.disable(id);
      registry.enable(id);
      return [];
    },
  })).toThrowError(expect.objectContaining({ code: 'MODULE_RELOAD_CONFLICT' }));
  expect(registry.currentGenerationHandle(id)?.generation).toBe(reservation.handle.generation + 2);
  expect(registry.get(id)).toBe(original);
});


it('rolls back when the execution deadline expires after the module returns and before commit', async () => {
  const registry = new Registry();
  const clock = new FakeClock(0);
  let returned = false;
  const commit = vi.fn(async () => ({ state: 'committed' as const }));
  const rollback = vi.fn(async () => ({ state: 'rolled_back' as const }));
  await registry.register('mod.commit_deadline', {
    description: 'Advance time on output schema access after execution',
    inputSchema: { type: 'object' },
    get outputSchema() {
      if (returned) clock.advance(10);
      return { type: 'object' };
    },
    execute: () => { returned = true; return {}; },
  });
  const executor = new Executor({
    registry, clock, authorizer: allow, auditSink: new InMemoryAuditSink(),
    settings: { globalTimeoutMs: 10 },
    unitOfWorkFactory: {
      injectKey: createInjectKey('deadline-db'),
      begin: async () => ({ value: {}, commit, rollback }),
    },
  });
  await expect(executor.invoke('mod.commit_deadline', {})).resolves.toMatchObject({
    commitState: 'rolled_back', error: { code: 'MODULE_TIMEOUT' },
  });
  expect(commit).not.toHaveBeenCalled();
  expect(rollback).toHaveBeenCalledOnce();
});
