import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Type } from '@sinclair/typebox';
import { jsonSchemaToTypeBox } from '../src/schema/loader-pure.js';
import { describe, expect, it, vi } from 'vitest';
import { APCore as GovernedAPCore } from '../src/client.js';
import { InMemoryAuditSink, type AuditRecord } from '../src/audit.js';
import { AllowAllAuthorizer, CallbackAuthorizer } from '../src/authorizer.js';
import { APCore } from './fixtures/node-host.js';
import { CancelToken, ExecutionCancelledError } from '../src/cancel.js';
import { TestConfig as Config } from './fixtures/settings-input.js';
import { Context } from '../src/context.js';
import { ModuleError, ModuleExecuteError } from '../src/errors.js';
import { Executor } from '../src/executor.js';
import { ExecutorSettings } from '../src/executor-settings.js';
import type { OutcomeObserver } from '../src/resources.js';
import { Registry } from '../src/registry/registry.js';
import type { StreamCompletionReason, StreamStepOutcome } from '../src/stream-completion.js';
import { findFixturesRoot } from './spec-repo.js';

const moduleId = 'test.completion';
const moduleDefinition = {
  description: 'Completion test module',
  inputSchema: Type.Object({}),
  outputSchema: Type.Object({ nested: Type.Object({ a: Type.Number() }) }),
  execute: () => ({ nested: { a: 1 } }),
};

async function collect(chunks: AsyncIterable<Record<string, unknown>>) {
  const output: Record<string, unknown>[] = [];
  for await (const chunk of chunks) output.push(chunk);
  return output;
}

describe('governed stream completion', () => {
  it('captures one settings snapshot per stream and picks up changes on the next invocation', async () => {
    const registry = new Registry();
    let maxStreamMergeDepth = 1;
    const settingsProvider = vi.fn(() => new ExecutorSettings({ maxStreamMergeDepth }));
    const executor = new Executor({
      registry,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      settingsProvider,
    });
    await registry.register(moduleId, {
      ...moduleDefinition,
      outputSchema: Type.Object({ outer: Type.Object({ nested: Type.Object({ a: Type.Optional(Type.Number()), b: Type.Number() }) }) }),
      async *stream() {
        yield { outer: { nested: { a: 1 } } };
        yield { outer: { nested: { b: 2 } } };
      },
    });

    const first = executor.streamWithCompletion(moduleId);
    await expect(first.chunks.next()).resolves.toMatchObject({ value: { outer: { nested: { a: 1 } } } });
    maxStreamMergeDepth = 32;
    await collect(first.chunks);
    expect((await first.completion).output).toEqual({ outer: { nested: { b: 2 } } });
    expect(settingsProvider).toHaveBeenCalledTimes(1);

    const second = executor.streamWithCompletion(moduleId);
    await collect(second.chunks);
    expect((await second.completion).output).toEqual({ outer: { nested: { a: 1, b: 2 } } });
    expect(settingsProvider).toHaveBeenCalledTimes(2);
  });

  it('reports the validation and observer results after the outcome audit', async () => {
    const audit = new InMemoryAuditSink();
    const client = GovernedAPCore.inMemory({ authorizer: new AllowAllAuthorizer(), auditSink: audit });
    const observe = vi.fn(() => {
      expect(audit.records.map((record) => record.phase)).toEqual(['intent', 'outcome']);
      throw new Error('observer failure');
    });
    client.addOutcomeObserver({ observe });
    await client.register(moduleId, {
      ...moduleDefinition,
      async *stream() { yield { nested: { a: 1 } }; },
    });
    const execution = client.streamWithCompletion(moduleId);
    expect(await collect(execution.chunks)).toEqual([{ nested: { a: 1 } }]);
    expect(observe).toHaveBeenCalledOnce();
    expect(await execution.completion).toMatchObject({
      reason: 'completed', output: { nested: { a: 1 } }, auditStatus: 'recorded',
      outputValidation: { status: 'passed' },
      middlewareAfter: { status: 'failed', disposition: 'ignored' },
    });
  });

  it('keeps the native validation boundary and emitted chunks on invalid output', async () => {
    const audit = new InMemoryAuditSink();
    const client = GovernedAPCore.inMemory({ authorizer: new AllowAllAuthorizer(), auditSink: audit });
    const observe = vi.fn();
    client.addOutcomeObserver({ observe });
    await client.register(moduleId, {
      ...moduleDefinition,
      async *stream() { yield { nested: { a: 'bad' } }; },
    });
    const execution = client.streamWithCompletion(moduleId);
    await expect(execution.chunks.next()).rejects.toMatchObject({ code: 'SCHEMA_VALIDATION_ERROR' });
    expect(observe).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      moduleOutcome: 'error', errorCode: 'SCHEMA_VALIDATION_ERROR', redactedOutput: null,
    }));
    expect(audit.records.at(-1)?.errorCode).toBe('SCHEMA_VALIDATION_ERROR');
    expect(await execution.completion).toMatchObject({
      reason: 'failed', output: { nested: { a: 'bad' } }, auditStatus: 'recorded',
      outputValidation: { status: 'failed', disposition: 'unhandled' },
      middlewareAfter: { status: 'skipped', reason: 'not_reached' },
    });
  });

  it.each(['validation', 'audit'] as const)('withholds fallback output when %s fails', async (failure) => {
    class Audit extends InMemoryAuditSink {
      override async record(record: AuditRecord) {
        const ack = await super.record(record);
        return failure === 'audit' && record.phase === 'outcome' ? { acknowledged: false } : ack;
      }
    }
    const client = GovernedAPCore.inMemory({ authorizer: new AllowAllAuthorizer(), auditSink: new Audit() });
    await client.register(moduleId, {
      ...moduleDefinition,
      execute: () => ({ nested: { a: failure === 'validation' ? 'bad' : 1 } }),
    });
    const errorCode = failure === 'validation' ? 'SCHEMA_VALIDATION_ERROR' : 'AUDIT_POST_COMMIT_FAILED';
    const execution = client.streamWithCompletion(moduleId);
    await expect(execution.chunks.next()).rejects.toMatchObject({ code: errorCode });
    expect(await execution.completion).toMatchObject({
      reason: 'failed', output: null, errorCode,
      outputValidation: failure === 'validation'
        ? { status: 'failed', disposition: 'unhandled' } : { status: 'passed' },
      middlewareAfter: { status: 'skipped', reason: 'not_reached' },
    });
  });
});

describe('streamWithCompletion', () => {
  it.each(['stream', 'streamWithCompletion'] as const)('records one outcome after draining %s', async (method) => {
    const audit = new InMemoryAuditSink();
    const client = GovernedAPCore.inMemory({ authorizer: new AllowAllAuthorizer(), auditSink: audit });
    await client.register(moduleId, {
      ...moduleDefinition,
      async *stream() { yield { nested: { a: 1 } }; },
    });
    const observedPhases = vi.fn();
    client.addOutcomeObserver({
      observe() {
        observedPhases(audit.records.map(record => record.phase));
      },
    });

    const chunks = method === 'stream' ? client.stream(moduleId) : client.streamWithCompletion(moduleId).chunks;
    await expect(chunks.next()).resolves.toEqual({ value: { nested: { a: 1 } }, done: false });
    expect(audit.records.map(record => record.phase)).toEqual(['intent']);
    expect(observedPhases).not.toHaveBeenCalled();
    await expect(chunks.next()).resolves.toMatchObject({ done: true });
    expect(observedPhases).toHaveBeenCalledExactlyOnceWith(['intent', 'outcome']);
  });

  it('preserves the invocation trace across admission, stream dispatch and completion', async () => {
    const context = Context.create();
    const audit = new InMemoryAuditSink();
    const phases: string[] = [];
    const authorizer = new CallbackAuthorizer(request => {
      phases.push(request.phase);
      expect(request.context.traceId).toBe(context.traceId);
      return { verdict: 'allow' };
    });
    const client = GovernedAPCore.inMemory({ authorizer, auditSink: audit });
    await client.register(moduleId, {
      ...moduleDefinition,
      async *stream(_inputs: Chunk, invocation: Context) {
        expect(invocation.traceId).toBe(context.traceId);
        yield { nested: { a: 1 } };
      },
    });

    const stream = client.streamWithCompletion(moduleId, {}, context);
    await expect(stream.chunks.next()).resolves.toEqual({ value: { nested: { a: 1 } }, done: false });
    expect(phases).toEqual(['pre_execute', 'post_validation']);
    expect(audit.records.map(({ phase, traceId }) => [phase, traceId])).toEqual([
      ['intent', context.traceId],
    ]);
    await expect(stream.chunks.next()).resolves.toMatchObject({ done: true });
    expect(audit.records.map(({ phase, traceId }) => [phase, traceId])).toEqual([
      ['intent', context.traceId], ['outcome', context.traceId],
    ]);
    await expect(stream.completion).resolves.toMatchObject({
      traceId: context.traceId, reason: 'completed',
      outputValidation: { status: 'passed' }, middlewareAfter: { status: 'passed' },
    });
  });

  it.each([null, undefined])('rejects an empty execute result (%s) without reporting successful validation', async (output) => {
    const client = new APCore();
    await client.register(moduleId, { ...moduleDefinition, execute: () => output });
    await expect(client.call(moduleId)).rejects.toMatchObject({ code: 'MODULE_EXECUTE_ERROR' });
    const execution = client.streamWithCompletion(moduleId);
    await expect(collect(execution.chunks)).rejects.toMatchObject({ code: 'MODULE_EXECUTE_ERROR' });
    await expect(execution.completion).resolves.toMatchObject({
      reason: 'failed', errorCode: 'MODULE_EXECUTE_ERROR',
    });
  });

  it('runs the unary fallback once and captures the snapshot before mutating after middleware', async () => {
    const client = new APCore();
    const execute = vi.fn(moduleDefinition.execute);
    await client.register(moduleId, { ...moduleDefinition, execute });
    client.addOutcomeObserver({
      observe(redactedOutcome: unknown) {
        const snap = redactedOutcome as { redactedOutput: { nested: { a: number } } };
        snap.redactedOutput.nested.a = 2;
      },
    });

    const stream = client.streamWithCompletion(moduleId);
    expect(execute).not.toHaveBeenCalled();
    expect(await collect(stream.chunks)).toEqual([{ nested: { a: 1 } }]);
    expect(await stream.completion).toMatchObject({
      reason: 'completed', output: { nested: { a: 1 } }, errorCode: null,
      outputValidation: { status: 'passed' }, middlewareAfter: { status: 'passed' },
    });
    expect(execute).toHaveBeenCalledOnce();
  });

  it('keeps the chunk and reports an ordinary native after failure', async () => {
    const client = new APCore();
    await client.register(moduleId, {
      ...moduleDefinition,
      async *stream() { yield { nested: { a: 9 } }; },
    });
    client.addOutcomeObserver({ observe: () => { throw new ModuleExecuteError(moduleId, 'after failure'); } });

    const stream = client.streamWithCompletion(moduleId);
    expect(await collect(stream.chunks)).toEqual([{ nested: { a: 9 } }]);
    expect(await stream.completion).toMatchObject({
      reason: 'completed', output: { nested: { a: 9 } }, errorCode: null,
      outputValidation: { status: 'passed' }, middlewareAfter: { status: 'failed', disposition: 'ignored' },
    });
  });

  it('closes before first consumption without starting the module or cancelling the external owner', async () => {
    const registry = new Registry();
    const execute = vi.fn(moduleDefinition.execute);
    await registry.register(moduleId, { ...moduleDefinition, execute });
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const parent = new CancelToken();
    const stream = executor.streamWithCompletion(moduleId, {}, Context.create(null, null, parent));

    await stream.close();
    expect(await stream.chunks.next()).toMatchObject({ done: true });
    expect(await stream.completion).toEqual({
      reason: 'consumer_closed', output: null, errorCode: null,
      outputValidation: { status: 'skipped', reason: 'not_reached' },
      middlewareAfter: { status: 'skipped', reason: 'not_reached' },
    });
    expect(execute).not.toHaveBeenCalled();
    expect(parent.isCancelled).toBe(false);
  });

  it('validates the final merged output after emitting partial chunks', async () => {
    const client = new APCore();
    await client.register(moduleId, {
      ...moduleDefinition,
      outputSchema: Type.Object({ nested: Type.Object({ a: Type.Number(), b: Type.Number() }) }),
      async *stream() {
        yield { nested: { a: 1 } };
        yield { nested: { b: 2 } };
      },
    });

    const stream = client.streamWithCompletion(moduleId);
    expect(await collect(stream.chunks)).toEqual([{ nested: { a: 1 } }, { nested: { b: 2 } }]);
    expect(await stream.completion).toMatchObject({
      output: { nested: { a: 1, b: 2 } }, outputValidation: { status: 'passed' },
    });
    await stream.close();
    expect((await stream.completion).reason).toBe('completed');
  });

  it('reports an unacknowledged outcome audit after native output validation', async () => {
    const client = GovernedAPCore.inMemory({
      authorizer: new AllowAllAuthorizer(),
      auditSink: { record: entry => ({ acknowledged: entry.phase === 'intent' }) },
    });
    await client.register(moduleId, {
      ...moduleDefinition,
      async *stream() { yield { nested: { a: 1 } }; },
    });
    const stream = client.streamWithCompletion(moduleId);
    await expect(stream.chunks.next()).resolves.toEqual({ done: false, value: { nested: { a: 1 } } });
    await expect(stream.chunks.next()).rejects.toMatchObject({ code: 'AUDIT_POST_COMMIT_FAILED' });
    expect(await stream.completion).toMatchObject({
      reason: 'failed', auditStatus: 'post_commit_failed', errorCode: 'AUDIT_POST_COMMIT_FAILED',
      outputValidation: { status: 'passed' },
      middlewareAfter: { status: 'skipped', reason: 'not_reached' },
    });
  });

  it('reports an unacknowledged outcome audit when a consumer closes after a chunk', async () => {
    const client = GovernedAPCore.inMemory({
      authorizer: new AllowAllAuthorizer(),
      auditSink: { record: entry => ({ acknowledged: entry.phase === 'intent' }) },
    });
    await client.register(moduleId, {
      ...moduleDefinition,
      async *stream() { yield { nested: { a: 1 } }; },
    });
    const stream = client.streamWithCompletion(moduleId);
    await expect(stream.chunks.next()).resolves.toMatchObject({ done: false });
    await expect(stream.close()).rejects.toMatchObject({ code: 'AUDIT_POST_COMMIT_FAILED' });
    await expect(stream.completion).resolves.toMatchObject({
      reason: 'failed', auditStatus: 'post_commit_failed', errorCode: 'AUDIT_POST_COMMIT_FAILED',
      retryable: false,
    });
  });

  it('does not start validation or produce output when the audit reservation fails', async () => {
    const client = GovernedAPCore.inMemory({
      authorizer: new AllowAllAuthorizer(),
      auditSink: { record: () => ({ acknowledged: false }) },
    });
    const producer = vi.fn(async function* () { yield { nested: { a: 1 } }; });
    await client.register(moduleId, {
      ...moduleDefinition,
      stream: producer,
    });

    const stream = client.streamWithCompletion(moduleId);
    await expect(stream.chunks.next()).rejects.toMatchObject({ code: 'AUDIT_RESERVATION_FAILED' });
    expect(producer).not.toHaveBeenCalled();
    expect(await stream.completion).toMatchObject({
      reason: 'failed', output: null, auditStatus: 'reservation_failed',
      outputValidation: { status: 'skipped', reason: 'not_reached' },
    });
  });

  it.each(['native', 'fallback'] as const)('preserves %s completion when the observer cancels its context', async (mode) => {
    const client = new APCore();
    await client.register(moduleId, mode === 'fallback' ? moduleDefinition : {
      ...moduleDefinition,
      async *stream() { yield { nested: { a: 1 } }; },
    });
    const parent = new CancelToken();
    client.addOutcomeObserver({
      observe() {
        // Read-only observer cannot cancel the stream's already-settled outcome.
      },
    });
    const stream = client.streamWithCompletion(moduleId, {}, Context.create(null, null, parent));
    await expect(collect(stream.chunks)).resolves.toEqual([{ nested: { a: 1 } }]);
    expect(await stream.completion).toMatchObject({
      reason: 'completed', errorCode: null, output: { nested: { a: 1 } },
    });
    expect(parent.isCancelled).toBe(false);
  });

  it.each(['native', 'fallback'] as const)('isolates an observer exception during %s completion', async (mode) => {
    const parent = new CancelToken();
    const client = new APCore({ config: new Config({ executor: { global_timeout: 100 } }) });
    await client.register(moduleId, mode === 'fallback' ? moduleDefinition : {
      ...moduleDefinition,
      async *stream() { yield { nested: { a: 1 } }; },
    });
    client.addOutcomeObserver({ observe: () => { throw new Error('observer error'); } });
    const execution = client.streamWithCompletion(moduleId, {}, Context.create(null, null, parent));
    expect(await collect(execution.chunks)).toEqual([{ nested: { a: 1 } }]);
    expect(await execution.completion).toMatchObject({
      reason: 'completed',
      output: { nested: { a: 1 } },
      outputValidation: { status: 'passed' },
      middlewareAfter: { status: 'failed', disposition: 'ignored' },
    });
    expect(parent.signal.aborted).toBe(false);
  });

  it('settles close before a pending producer pull or its cleanup has returned', async () => {
    let entered!: () => void;
    let release!: () => void;
    const started = new Promise<void>((resolve) => { entered = resolve; });
    const blocked = new Promise<void>((resolve) => { release = resolve; });
    const cleanedUp = vi.fn();
    const registry = new Registry();
    const parent = new CancelToken();
    let producerSignal: AbortSignal | undefined;
    await registry.register(moduleId, {
      ...moduleDefinition,
      async *stream(_inputs: Record<string, unknown>, context: Context) {
        producerSignal = context.signal;
        try {
          entered();
          await blocked;
          yield { nested: { a: 1 } };
        } finally {
          cleanedUp();
        }
      },
    });
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const stream = executor.streamWithCompletion(moduleId, {}, Context.create(null, null, parent));
    const pending = stream.chunks.next();
    try {
      await started;
      await stream.close();
      expect(await stream.completion).toMatchObject({ reason: 'consumer_closed', output: null });
      expect(await pending).toMatchObject({ done: true });
      expect(producerSignal?.aborted).toBe(true);
      expect(parent.isCancelled).toBe(false);
      expect(cleanedUp).not.toHaveBeenCalled();
      expect(registry.refCount.get(moduleId)).toBe(1);
    } finally {
      release();
      await parent.drain();
    }
    expect(cleanedUp).toHaveBeenCalledOnce();
    expect(registry.refCount.has(moduleId)).toBe(false);
  });
});

type Chunk = Record<string, unknown>;
interface CompletionCase {
  id: string;
  input: {
    mode: 'native' | 'fallback';
    validation: 'pass' | 'invalid' | 'removed' | 'no_match' | 'ignored' | 'recovered';
    after: 'pass' | 'mutate' | 'fail' | 'cancel' | 'block';
    action: 'drain' | 'fail_after_first' | 'recover_after_first' | 'close_before_first' |
      'close_after_first' | 'cancel_after_first' | 'timeout_after_first' |
      'timeout_during_after' | 'cancel_during_after';
    chunks: Chunk[];
    max_merge_depth?: number;
    retryable_error?: boolean;
    output_schema?: Record<string, unknown>;
  };
  expected: {
    reason: StreamCompletionReason;
    output: Chunk | null;
    output_validation: StreamStepOutcome;
    middleware_after: StreamStepOutcome;
    error_code: string | null;
    retryable?: boolean;
    commit_state?: string;
    execution_state?: string;
    audit_status?: string;
    execution_count: number;
    chunks: Chunk[];
  };
  governed_expected?: Partial<CompletionCase['expected']>;
}

const fixture = JSON.parse(
  readFileSync(join(findFixturesRoot(), 'stream_completion.json'), 'utf8'),
) as { test_cases: CompletionCase[] };

function createFixtureClient(input: CompletionCase['input'], onBlock: () => void) {
  const client = GovernedAPCore.inMemory({
    settings: { maxStreamMergeDepth: input.max_merge_depth },
    authorizer: new AllowAllAuthorizer(),
    auditSink: new InMemoryAuditSink(),
  });
  const observer: OutcomeObserver = {
    observe(redactedOutcome: unknown): void {
      const snap = redactedOutcome as { moduleOutcome: string; redactedOutput: Chunk | null };
      if (snap.moduleOutcome !== 'ok') return;
      if (input.after === 'mutate' && snap.redactedOutput) snap.redactedOutput.value = 2;
      if (input.after === 'fail') throw new ModuleExecuteError(moduleId, 'after failure');
      if (input.after === 'cancel') throw new ExecutionCancelledError();
      if (input.after === 'block') {
        onBlock();
        throw new ExecutionCancelledError();
      }
    },
  };
  client.addOutcomeObserver(observer);
  return client;
}

describe('conformance: governed stream_completion', () => {
  it.each(fixture.test_cases)('$id', async ({ input, expected: legacyExpected, governed_expected }) => {
    const expected = { ...legacyExpected, ...governed_expected };
    const timed = input.action === 'timeout_after_first' || input.action === 'timeout_during_after';
    if (timed) vi.useFakeTimers();
    const parent = new CancelToken();
    let afterEntered!: () => void;
    const afterStarted = new Promise<void>((resolve) => { afterEntered = resolve; });
    let firstChunkSeen!: () => void;
    const firstChunk = new Promise<void>((resolve) => { firstChunkSeen = resolve; });
    let release!: () => void;
    const blocked = new Promise<void>((resolve) => { release = resolve; });
    try {
      const client = createFixtureClient(input, () => { afterEntered(); });
      let executionCount = 0;
      const chunks = input.chunks.map((chunk) => structuredClone(chunk));
      const execute = (): Chunk => { executionCount++; return chunks[0]; };
      const module = {
        ...moduleDefinition,
        execute,
        outputSchema: input.output_schema === undefined
          ? input.validation === 'pass' ? Type.Object({}) : Type.Object({ value: Type.Integer() })
          : jsonSchemaToTypeBox(input.output_schema),
      };
      await client.register(moduleId, input.mode === 'fallback' ? module : {
        ...module,
        async *stream() {
          executionCount++;
          yield* chunks;
          if (input.action === 'timeout_after_first') await blocked;
          if (input.action === 'fail_after_first' || input.action === 'recover_after_first') {
            throw new ModuleExecuteError(moduleId, 'stream failure', { retryable: input.retryable_error });
          }
        },
      });
      const context = Context.create(null, null, parent, undefined, null, timed ? (Date.now() + 100) / 1000 : null);
      const stream = client.streamWithCompletion(moduleId, {}, context);
      const actualChunks: Chunk[] = [];
      if (input.action === 'close_before_first') await stream.close();
      const consume = (async () => {
        try {
          for await (const chunk of stream.chunks) {
            actualChunks.push(chunk);
            if (actualChunks.length === 1) firstChunkSeen();
            if (input.action === 'close_after_first') break;
            if (input.action === 'cancel_after_first') parent.cancel();
          }
        } catch (error) {
          if (!(error instanceof ModuleError)) throw error;
          expect(error.code).toBe(expected.error_code);
        }
      })();
      if (input.action === 'timeout_after_first') await firstChunk;
      if (input.action === 'timeout_after_first' && timed) await vi.advanceTimersByTimeAsync(100);
      await consume;
      if (input.after === 'block') await afterStarted;

      const completion = await stream.completion;
      expect(completion.reason).toEqual(expected.reason);
      expect(completion.output).toEqual(expected.output);
      expect(completion.outputValidation).toEqual(expected.output_validation);
      expect(completion.middlewareAfter).toEqual(expected.middleware_after);
      expect(completion.errorCode).toEqual(expected.error_code);
      if ('commit_state' in expected) expect(completion.commitState).toBe(expected.commit_state);
      if ('retryable' in expected) {
        expect(completion.retryable).toBe(expected.retryable);
        expect(completion.executionState).toBe(expected.execution_state);
        expect(completion.auditStatus).toBe(expected.audit_status);
      }
      expect(executionCount).toEqual(expected.execution_count);
      expect(actualChunks).toEqual(expected.chunks);
    } finally {
      release();
      await parent.drain();
      if (timed) vi.useRealTimers();
    }
  });
});


it('records deliberate consumer close as cancellation and closes resources accordingly', async () => {
  const registry = new Registry();
  const audit = new InMemoryAuditSink();
  const close = vi.fn();
  let observedCancellation = false;
  const { createInjectKey } = await import('../src/resources.js');
  await registry.register(moduleId, {
    ...moduleDefinition,
    async *stream(_inputs: unknown, context: Context) {
      try {
        yield { nested: { a: 1 } };
        yield { nested: { a: 2 } };
      } finally {
        observedCancellation = context.cancelToken?.isCancelled ?? false;
      }
    },
  });
  const executor = new Executor({
    registry, authorizer: new AllowAllAuthorizer(), auditSink: audit,
    resourceFactories: [{ injectKey: createInjectKey('stream-resource'), open: () => ({ value: {}, close }) }],
  });
  const receipt = executor.streamWithCompletion(moduleId, {});
  await expect(receipt.chunks.next()).resolves.toMatchObject({ done: false });
  await receipt.close();
  expect(await receipt.completion).toMatchObject({
    reason: 'consumer_closed', moduleOutcome: 'cancelled', moduleErrorCode: 'EXECUTION_CANCELLED',
  });
  expect(observedCancellation).toBe(true);
  expect(audit.records.at(-1)).toMatchObject({ outcome: 'cancelled', errorCode: 'EXECUTION_CANCELLED' });
  expect(close).toHaveBeenCalledWith('cancelled');
});
