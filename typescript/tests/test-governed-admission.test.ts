import { describe, expect, it, vi } from 'vitest';
import {
  AllowAllAuthorizer,
  CallbackAuthorizer,
  CancelToken,
  Context,
  Executor,
  FakeClock,
  InMemoryAuditSink,
  InMemoryGovernedApprovalHandler,
  ModuleError,
  Registry,
  STREAMING_MARKER,
  createAnnotations,
  createApprovalResult,
  type ApprovalConsumeResult,
  type AuditRecord,
} from '../src/index.js';

const moduleId = 'test.admission';

type Options = Omit<ConstructorParameters<typeof Executor>[0], 'registry'>;

function deferred<T = void>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

async function runtime(
  execute: () => unknown,
  options: Options = {},
  declaration: Record<string, unknown> = {},
) {
  const registry = new Registry();
  await registry.register(moduleId, {
    description: 'Observe governed admission and dispatch',
    inputSchema: { type: 'object' },
    outputSchema: { type: 'object' },
    execute,
    ...declaration,
  });
  const audit = new InMemoryAuditSink();
  const executor = new Executor({
    registry, auditSink: audit, authorizer: new AllowAllAuthorizer(), ...options,
  });
  return { executor, registry, audit, handle: registry.currentGenerationHandle(moduleId) };
}

describe('governed authorization and audit admission', () => {
  it('rejects a caller change during normalization before revealing validated inputs', async () => {
    const execute = vi.fn(() => ({ ok: true }));
    const authorize = vi.fn(() => ({ verdict: 'allow_conditional' as const }));
    const { executor } = await runtime(execute, {
      authorizer: new CallbackAuthorizer(authorize),
      normalizers: [(_id, inputs, context) => {
        Reflect.set(context, 'callerId', 'unexpected.caller');
        return inputs;
      }],
    });

    await expect(executor.call(moduleId, { canary: 'private-argument' }))
      .rejects.toMatchObject({ code: 'POLICY_EVALUATION_ERROR' });
    expect(authorize).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      phase: 'pre_execute', inputs: null,
    }));
    expect(execute).not.toHaveBeenCalled();
  });

  it('rechecks the caller after intent acknowledgement and before any grant is consumed', async () => {
    const intent = deferred();
    const acknowledge = deferred();
    const audit: AuditRecord[] = [];
    let scopedContext: Context | undefined;
    const authorizer = new CallbackAuthorizer(request => {
      scopedContext = request.context;
      return { verdict: 'allow', ruleId: 'bound-caller' };
    });
    const handler = new InMemoryGovernedApprovalHandler('approved');
    vi.spyOn(handler, 'verifyApproval').mockResolvedValue({ valid: true, status: 'approved' });
    const consume = vi.spyOn(handler, 'consumeApproval');
    const execute = vi.fn(() => ({ ok: true }));
    const { executor, registry, handle } = await runtime(execute, {
      authorizer,
      governedApprovalHandler: handler,
      auditSink: { async record(record) {
        audit.push(record);
        if (record.phase === 'intent') {
          intent.resolve();
          await acknowledge.promise;
        }
        return { acknowledged: true };
      } },
    });
    const result = expect(executor.call(moduleId, { _approval_token: 'approved' }))
      .rejects.toMatchObject({ code: 'POLICY_EVALUATION_ERROR' });
    try {
      await intent.promise;
      expect(scopedContext).toBeDefined();
      Reflect.set(scopedContext!, 'callerId', 'unexpected.caller');
    } finally {
      acknowledge.resolve();
    }
    await result;
    expect(audit[0]).toMatchObject({ phase: 'intent', callerId: null, authRuleId: 'bound-caller' });
    expect(consume).not.toHaveBeenCalled();
    expect(execute).not.toHaveBeenCalled();
    expect(registry.activeLeases(handle)).toBe(0);
  });

  it.each([
    { interrupt: 'deadline', code: 'MODULE_TIMEOUT', outcome: 'error' },
    { interrupt: 'cancellation', code: 'EXECUTION_CANCELLED', outcome: 'cancelled' },
  ])('settles a blocked intent reservation after $interrupt without dispatch', async ({ interrupt, code, outcome }) => {
    const clock = new FakeClock(1000, 10_000);
    const started = deferred();
    const acknowledge = deferred();
    const token = new CancelToken();
    const events: AuditRecord[] = [];
    const execute = vi.fn(() => ({ ok: true }));
    const { executor, registry, handle } = await runtime(execute, {
      clock, settings: { globalTimeoutMs: 50 },
      auditSink: { async record(record) {
        events.push(record);
        if (record.phase === 'intent') {
          started.resolve();
          await acknowledge.promise;
        }
        return { acknowledged: true };
      } },
    });
    const result = expect(executor.call(moduleId, {}, Context.create(null, null, token)))
      .rejects.toMatchObject({ code });
    try {
      await started.promise;
      if (interrupt === 'deadline') clock.advance(50);
      else token.cancel('host_shutdown');
      await result;
      expect(events).toEqual([
        expect.objectContaining({ phase: 'intent', executionState: 'not_executed' }),
        expect.objectContaining({ phase: 'outcome', executionState: 'not_executed', errorCode: code, outcome }),
      ]);
      expect(events[0].attemptId).toBe(events[1].attemptId);
      expect(registry.activeLeases(handle)).toBe(0);
      expect(execute).not.toHaveBeenCalled();
    } finally {
      acknowledge.resolve();
      await token.drain();
    }
  });

  it('preserves the execution failure and recovery metadata if a fail-open outcome cannot be recorded', async () => {
    const execute = vi.fn(() => { throw new Error('Service failed'); });
    const capture = Context.create().withIdempotencyKey('known-call').withAuditDiagnosticCapture();
    const { executor } = await runtime(execute, {
      auditFailurePolicy: 'fail_open',
      auditSink: { record: record => ({ acknowledged: record.phase === 'intent' }) },
    });
    await expect(executor.call(moduleId, {}, capture.context)).rejects.toMatchObject({
      code: 'MODULE_EXECUTE_ERROR', retryable: false, details: {
        audit_status: 'dropped_fail_open', execution_state: 'executed', idempotency_key: 'known-call',
        module_outcome: 'error', module_error_code: 'MODULE_EXECUTE_ERROR',
      },
    });
    expect(execute).toHaveBeenCalledOnce();
    expect(capture.diagnostic()).toMatchObject({ executionState: 'executed', auditStatus: 'dropped_fail_open' });
  });
});

describe('governed credential lifecycle', () => {
  it.each(['pending', 'rejected', 'timeout'] as const)('never publishes a bearer embedded in a %s approval response', async (status) => {
    const credential = 'private-approval-canary';
    const handler = new InMemoryGovernedApprovalHandler(status);
    vi.spyOn(handler, 'requestApproval').mockResolvedValue(createApprovalResult({
      status, approvalId: credential, auditId: `correlation-${credential}`, reason: `Provider response: ${credential}`,
      metadata: { continuation: credential },
    }));
    const execute = vi.fn(() => ({ ok: true }));
    const { executor, audit } = await runtime(execute, { governedApprovalHandler: handler }, {
      annotations: createAnnotations({ requiresApproval: true }),
    });
    const error = await executor.call(moduleId).catch((failure: unknown) => failure);
    expect(error).toMatchObject({ code: {
      pending: 'APPROVAL_PENDING', rejected: 'APPROVAL_DENIED', timeout: 'APPROVAL_TIMEOUT',
    }[status] });
    expect(JSON.stringify(error)).not.toContain(credential);
    expect(JSON.stringify((error as { result: unknown }).result)).not.toContain(credential);
    expect(audit.records).toEqual([
      expect.objectContaining({ phase: 'outcome', approvalCorrelationId: null, approvalStatus: status }),
    ]);
    expect(execute).not.toHaveBeenCalled();
  });

  it.each(['verify', 'consume'] as const)('never publishes the supplied bearer in a failed %s result', async operation => {
    const credential = 'private-resume-canary';
    const handler = new InMemoryGovernedApprovalHandler('approved');
    const verify = vi.spyOn(handler, 'verifyApproval').mockResolvedValue(operation === 'verify'
      ? { valid: false, status: 'rejected', reason: credential, approvalCorrelationId: credential }
      : { valid: true, status: 'approved', approvalCorrelationId: credential });
    const consume = vi.spyOn(handler, 'consumeApproval').mockResolvedValue({
      consumed: false, status: 'rejected', reason: credential, approvalCorrelationId: credential,
    });
    const execute = vi.fn(() => ({ ok: true }));
    const { executor, registry, handle, audit } = await runtime(execute, { governedApprovalHandler: handler });
    const error = await executor.call(moduleId, { _approval_token: credential }).catch((failure: unknown) => failure);
    expect(error).toMatchObject({ code: 'APPROVAL_DENIED' });
    expect(JSON.stringify(error)).not.toContain(credential);
    expect(JSON.stringify(audit.records)).not.toContain(credential);
    expect(audit.records.at(-1)).toMatchObject({
      phase: 'outcome', errorCode: 'APPROVAL_DENIED', executionState: 'not_executed', approvalCorrelationId: null,
    });
    expect(verify).toHaveBeenCalledOnce();
    expect(consume).toHaveBeenCalledTimes(operation === 'consume' ? 1 : 0);
    expect(registry.activeLeases(handle)).toBe(0);
    expect(execute).not.toHaveBeenCalled();
  });

  it('fails closed without exposing an exception from credential verification', async () => {
    const credential = 'provider-private-approval-text';
    const handler = new InMemoryGovernedApprovalHandler('approved');
    vi.spyOn(handler, 'verifyApproval').mockRejectedValue(new Error(credential));
    const execute = vi.fn(() => ({ ok: true }));
    const { executor, audit } = await runtime(execute, { governedApprovalHandler: handler });
    const error = await executor.call(moduleId, { _approval_token: credential }).catch((failure: unknown) => failure);
    expect(error).toMatchObject({ code: 'APPROVAL_DENIED' });
    expect(JSON.stringify(error)).not.toContain(credential);
    expect(audit.records).toEqual([
      expect.objectContaining({
        phase: 'outcome', approvalStatus: 'rejected', executionState: 'not_executed', errorCode: 'APPROVAL_DENIED',
      }),
    ]);
    expect(execute).not.toHaveBeenCalled();
  });

  it.each([
    { interrupt: 'deadline', code: 'MODULE_TIMEOUT', outcome: 'error' },
    { interrupt: 'shutdown', code: 'EXECUTION_CANCELLED', outcome: 'cancelled' },
  ])('interrupts an outstanding approval request on $interrupt', async ({ interrupt, code, outcome }) => {
    const clock = new FakeClock(1000, 10_000);
    const token = new CancelToken();
    const started = deferred();
    const complete = deferred<Awaited<ReturnType<InMemoryGovernedApprovalHandler['requestApproval']>>>();
    const handler = new InMemoryGovernedApprovalHandler('approved');
    vi.spyOn(handler, 'requestApproval').mockImplementation(() => {
      started.resolve();
      return complete.promise;
    });
    const execute = vi.fn(() => ({ ok: true }));
    const { executor, audit } = await runtime(execute, {
      clock, settings: { globalTimeoutMs: 50 }, governedApprovalHandler: handler,
    }, { annotations: createAnnotations({ requiresApproval: true }) });
    const result = expect(executor.call(moduleId, {}, Context.create(null, null, token)))
      .rejects.toMatchObject({
        code,
        ...(interrupt === 'shutdown' && { reason: 'host_shutdown' }),
      });
    try {
      await started.promise;
      if (interrupt === 'deadline') clock.advance(50);
      else token.cancel('host_shutdown');
      await result;
      expect(audit.records).toEqual([
        expect.objectContaining({ phase: 'outcome', executionState: 'not_executed', errorCode: code, outcome }),
      ]);
      expect(execute).not.toHaveBeenCalled();
    } finally {
      complete.resolve(createApprovalResult({ status: 'approved' }));
      await token.drain();
    }
  });

  it('keeps an interrupted approval consumption outside the dispatch boundary', async () => {
    const clock = new FakeClock(1000, 10_000);
    const token = new CancelToken();
    const consuming = deferred();
    const completeConsume = deferred<ApprovalConsumeResult>();
    const handler = new InMemoryGovernedApprovalHandler('approved');
    vi.spyOn(handler, 'verifyApproval').mockResolvedValue({ valid: true, status: 'approved' });
    vi.spyOn(handler, 'consumeApproval').mockImplementation(() => {
      consuming.resolve();
      return completeConsume.promise;
    });
    const execute = vi.fn(() => ({ ok: true }));
    const { executor, audit, registry, handle } = await runtime(execute, {
      clock, settings: { globalTimeoutMs: 50 }, governedApprovalHandler: handler,
    });
    const result = expect(executor.call(moduleId, { _approval_token: 'granted' }, Context.create(null, null, token)))
      .rejects.toMatchObject({ code: 'APPROVAL_DENIED', details: { executed: false } });
    try {
      await consuming.promise;
      clock.advance(50);
      await result;
      expect(registry.activeLeases(handle)).toBe(0);
      expect(audit.records.map(record => [record.phase, record.executionState])).toEqual([
        ['intent', 'not_executed'], ['outcome', 'not_executed'],
      ]);
    } finally {
      completeConsume.resolve({ consumed: true, status: 'consumed' });
    }
    await token.drain();
    expect(execute).not.toHaveBeenCalled();
  });

  it('never consumes a second credential whose call is cancelled while waiting for the slot', async () => {
    const firstConsume = deferred<ApprovalConsumeResult>();
    const consuming = deferred();
    const secondIntent = deferred();
    const records: AuditRecord[] = [];
    const handler = new InMemoryGovernedApprovalHandler('approved');
    vi.spyOn(handler, 'verifyApproval').mockResolvedValue({ valid: true, status: 'approved' });
    const consume = vi.spyOn(handler, 'consumeApproval').mockImplementation(() => {
      consuming.resolve();
      return firstConsume.promise;
    });
    const execute = vi.fn(() => ({ ok: true }));
    const { executor, registry, handle } = await runtime(execute, {
      governedApprovalHandler: handler,
      auditSink: { record(record) {
        records.push(record);
        if (record.phase === 'intent' && record.idempotencyKey === 'second') secondIntent.resolve();
        return { acknowledged: true };
      } },
    });
    const first = executor.call(moduleId, { _approval_token: 'first' });
    await consuming.promise;
    const token = new CancelToken();
    const second = expect(executor.call(
      moduleId, { _approval_token: 'second' }, Context.create(null, null, token).withIdempotencyKey('second'),
    )).rejects.toMatchObject({ code: 'EXECUTION_CANCELLED' });
    try {
      await secondIntent.promise;
      token.cancel();
      expect(execute).not.toHaveBeenCalled();
    } finally {
      firstConsume.resolve({ consumed: true, status: 'consumed' });
    }
    await second;
    await expect(first).resolves.toEqual({ ok: true });
    expect(consume).toHaveBeenCalledExactlyOnceWith('first', expect.anything(), expect.any(Number));
    expect(execute).toHaveBeenCalledOnce();
    expect(records.find(record => record.phase === 'outcome' && record.idempotencyKey === 'second'))
      .toMatchObject({ executionState: 'not_executed', outcome: 'cancelled' });
    expect(registry.activeLeases(handle)).toBe(0);
  });
});

describe('governed stream teardown', () => {
  it('reports a timeout without yielding fallback data and leases the unary body until it settles', async () => {
    const clock = new FakeClock(1000, 10_000);
    const started = deferred();
    const cleanup = deferred();
    const token = new CancelToken();
    const { executor, audit, registry, handle } = await runtime(async () => {
      started.resolve();
      await cleanup.promise;
      return { ok: true };
    }, { clock, settings: { globalTimeoutMs: 50 } });
    const stream = executor.streamWithCompletion(moduleId, {}, Context.create(null, null, token));
    const result = expect(stream.chunks.next()).rejects.toMatchObject({ code: 'MODULE_TIMEOUT' });
    try {
      await started.promise;
      clock.advance(50);
      await result;
      expect(registry.activeLeases(handle)).toBe(1);
      expect(audit.records.at(-1)).toMatchObject({ phase: 'outcome', executionState: 'unknown' });
      await expect(stream.completion).resolves.toMatchObject({ reason: 'timed_out', output: null });
    } finally {
      cleanup.resolve();
      await token.drain();
    }
    await vi.waitFor(() => expect(registry.activeLeases(handle)).toBe(0));
  });

  it('audits an iterator close failure after delivering the final native chunk', async () => {
    const execute = vi.fn(() => ({ ok: true }));
    const close = vi.fn(async () => { throw new Error('Producer close failed'); });
    const { executor, audit } = await runtime(execute, {}, {
      [STREAMING_MARKER]: true,
      stream() {
        let delivered = false;
        return {
          [Symbol.asyncIterator]() { return this; },
          async next() {
            if (delivered) return { done: true };
            delivered = true;
            return { done: false, value: { ok: true } };
          },
          return: close,
        };
      },
    });
    const stream = executor.streamWithCompletion(moduleId);
    await expect(stream.chunks.next()).resolves.toEqual({ done: false, value: { ok: true } });
    await expect(stream.chunks.next()).rejects.toBeInstanceOf(ModuleError);
    expect(close).toHaveBeenCalledOnce();
    expect(execute).not.toHaveBeenCalled();
    expect(audit.records.at(-1)).toMatchObject({
      phase: 'outcome', executionState: 'executed', outcome: 'error', errorCode: 'MODULE_EXECUTE_ERROR',
    });
    await expect(stream.completion).resolves.toMatchObject({ reason: 'failed', errorCode: 'MODULE_EXECUTE_ERROR' });
  });
});
