import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { describe, it, expect, vi } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Executor } from '../src/executor.js';
import { FunctionModule } from '../src/decorator.js';
import { Registry } from '../src/registry/registry.js';
import type { OutcomeObserver } from '../src/resources.js';
import { CancelToken, ExecutionCancelledError } from '../src/cancel.js';
import { Context } from '../src/context.js';
import { InvalidInputError, ModuleNotFoundError, ModuleTimeoutError, SchemaValidationError } from '../src/errors.js';

function createSimpleModule(id: string): FunctionModule {
  return new FunctionModule({
    execute: (inputs) => ({ greeting: `Hello, ${inputs['name'] ?? 'world'}!` }),
    moduleId: id,
    inputSchema: Type.Object({ name: Type.Optional(Type.String()) }),
    outputSchema: Type.Object({ greeting: Type.String() }),
    description: 'Greet module',
  });
}

/**
 * Creates a module with a stream() async generator that yields chunks.
 */
function createStreamingModule(id: string): FunctionModule & { stream: (inputs: Record<string, unknown>) => AsyncGenerator<Record<string, unknown>> } {
  const mod = new FunctionModule({
    execute: (inputs) => ({ greeting: `Hello, ${inputs['name'] ?? 'world'}!` }),
    moduleId: id,
    inputSchema: Type.Object({ name: Type.Optional(Type.String()) }),
    outputSchema: Type.Object({ greeting: Type.String() }),
    description: 'Streaming greet module',
  });

  // Attach a stream method to the module
  const streamingMod = mod as FunctionModule & { stream: (inputs: Record<string, unknown>) => AsyncGenerator<Record<string, unknown>> };
  streamingMod.stream = async function* (inputs: Record<string, unknown>): AsyncGenerator<Record<string, unknown>> {
    const name = (inputs['name'] as string) ?? 'world';
    yield { greeting: `Hello, ` };
    yield { greeting: `${name}` };
    yield { greeting: `!` };
  };

  return streamingMod;
}

async function collectChunks(gen: AsyncGenerator<Record<string, unknown>>): Promise<Record<string, unknown>[]> {
  const chunks: Record<string, unknown>[] = [];
  for await (const chunk of gen) {
    chunks.push(chunk);
  }
  return chunks;
}

describe('Executor.stream()', () => {
  it.each(['deadline', 'cancellation'] as const)(
    'returns a %s while waiting for a chunk and retains the producer lease until close',
    async (interrupt) => {
      vi.useFakeTimers();
      try {
        let release!: () => void;
        let entered!: () => void;
        const nextStarted = new Promise<void>((resolve) => { entered = resolve; });
        const held = new Promise<void>((resolve) => { release = resolve; });
        const closed = vi.fn();
        const registry = new Registry();
        const parent = new CancelToken();
        let producerSignal: AbortSignal | undefined;
        await registry.register('held.stream', {
          description: 'Streaming test module',
          inputSchema: Type.Object({}),
          outputSchema: Type.Object({ result: Type.Number() }),
          execute: () => ({ result: 1 }),
          async *stream(_inputs: Record<string, unknown>, context: Context) {
            producerSignal = context.signal;
            try {
              entered();
              await held;
              yield { result: 1 };
            } finally {
              closed();
            }
          },
        });
        const context = Context.create(
          null, null, parent, undefined, null, (Date.now() + (interrupt === 'deadline' ? 10 : 1000)) / 1000,
        );
        const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
        const settled = vi.fn();
        const iterator = executor.stream('held.stream', {}, context);
        const result = iterator.next();
        void result.then(settled, settled);
        try {
          await nextStarted;
          if (interrupt === 'cancellation') parent.cancel();
          await vi.advanceTimersByTimeAsync(interrupt === 'deadline' ? 10 : 0);
          expect(settled).toHaveBeenCalledExactlyOnceWith(expect.any(
            interrupt === 'deadline' ? ModuleTimeoutError : ExecutionCancelledError,
          ));
          expect(producerSignal?.aborted).toBe(true);
          expect(closed).not.toHaveBeenCalled();
          expect(registry.refCount.get('held.stream')).toBe(1);
        } finally {
          release();
          await result.catch(() => undefined);
          await iterator.return(undefined);
          await parent.drain();
        }
        expect(closed).toHaveBeenCalledOnce();
        expect(registry.refCount.has('held.stream')).toBe(false);
      } finally {
        vi.useRealTimers();
      }
    },
  );

  it('uses execute for a nonstreaming module with an unrelated stream method', async () => {
    const registry = new Registry();
    const mod = Object.assign(createSimpleModule('greet'), { stream: vi.fn(() => 'descriptor') });
    registry.register('greet', mod);
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    await expect(collectChunks(executor.stream('greet', { name: 'Alice' }))).resolves.toEqual([
      { greeting: 'Hello, Alice!' },
    ]);
    expect(mod.stream).not.toHaveBeenCalled();
  });

  it('keeps accumulated output independent of previously delivered chunks', async () => {
    const registry = new Registry();
    registry.register('test.accumulate', {
      description: 'Emit nested stream chunks',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ nested: Type.Any() }),
      execute: () => ({}),
      async *stream() {
        yield { nested: { first: true } };
        yield { nested: { second: true } };
      },
    });
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const chunks = await collectChunks(executor.stream('test.accumulate'));

    expect(chunks).toEqual([{ nested: { first: true } }, { nested: { second: true } }]);
  });

  it('falls back to single chunk when module has no stream()', async () => {
    const registry = new Registry();
    const mod = createSimpleModule('greet');
    registry.register('greet', mod);

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const chunks = await collectChunks(executor.stream('greet', { name: 'Alice' }));

    expect(chunks).toHaveLength(1);
    expect(chunks[0]['greeting']).toBe('Hello, Alice!');
  });

  it('yields multiple chunks from streaming module', async () => {
    const registry = new Registry();
    const mod = createStreamingModule('greet');
    registry.register('greet', mod);

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const chunks = await collectChunks(executor.stream('greet', { name: 'Bob' }));

    expect(chunks.length).toBeGreaterThan(1);
    expect(chunks[0]['greeting']).toBe('Hello, ');
    expect(chunks[1]['greeting']).toBe('Bob');
    expect(chunks[2]['greeting']).toBe('!');
  });

  it('throws ModuleNotFoundError for unknown module', async () => {
    const registry = new Registry();
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    const chunks: Record<string, unknown>[] = [];
    await expect(async () => {
      for await (const chunk of executor.stream('nonexistent')) {
        chunks.push(chunk);
      }
    }).rejects.toThrow(ModuleNotFoundError);
  });

  it.each(['native', 'fallback'] as const)('normalizes %s input before execution and observes its settled output', async (mode) => {
    const registry = new Registry();
    const mod = mode === 'native' ? createStreamingModule('echo') : createSimpleModule('echo');
    await registry.register('echo', mod);

    const calls: string[] = [];
    const executor = new Executor({
      registry,
      authorizer: new LocalTestAuthorizer(),
      auditSink: new LocalTestAuditSink(),
      normalizers: [(_moduleId, inputs) => {
        calls.push('normalize');
        return { ...inputs, name: 'Normalized' };
      }],
    });
    const observe = vi.fn(() => {
      calls.push('after');
    });
    executor.addOutcomeObserver({ observe });

    const chunks = await collectChunks(executor.stream('echo', { name: 'Test' }));
    expect(chunks).toEqual(mode === 'native'
      ? [{ greeting: 'Hello, ' }, { greeting: 'Normalized' }, { greeting: '!' }]
      : [{ greeting: 'Hello, Normalized!' }]);
    expect(calls).toEqual(['normalize', 'after']);
    expect(observe).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      moduleId: 'echo',
      redactedInputs: { name: 'Normalized' },
      redactedOutput: { greeting: mode === 'native' ? '!' : 'Hello, Normalized!' },
    }));
  });

  it('preserves an execution error when an outcome observer sees the failure', async () => {
    const registry = new Registry();
    const failMod = new FunctionModule({
      execute: () => { throw new Error('stream-boom'); },
      moduleId: 'fail',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({}),
      description: 'Failing module',
    });
    await registry.register('fail', failMod);

    const observe = vi.fn();
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    executor.addOutcomeObserver({ observe });
    const stream = executor.streamWithCompletion('fail');
    await expect(stream.chunks.next()).rejects.toThrow('stream-boom');
    await expect(stream.completion).resolves.toMatchObject({
      reason: 'failed', output: null, errorCode: 'MODULE_EXECUTE_ERROR',
    });
    expect(observe).toHaveBeenCalledOnce();
  });

  it('accumulates chunks via shallow merge for outcome observers', async () => {
    const registry = new Registry();
    const mod = {
      description: 'multi-key streaming module',
      inputSchema: Type.Object({ prefix: Type.String() }),
      outputSchema: Type.Object({ a: Type.Optional(Type.String()), b: Type.Optional(Type.String()) }),
      execute: async (inputs: Record<string, unknown>) => ({ a: `${inputs['prefix']}_a`, b: `${inputs['prefix']}_b` }),
      async *stream(inputs: Record<string, unknown>) {
        yield { a: `${inputs['prefix']}_a` };
        yield { b: `${inputs['prefix']}_b` };
      },
    };
    registry.register('multi', mod);

    let afterOutput: Record<string, unknown> | null = null;
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    executor.addOutcomeObserver({
      observe(redactedOutcome: unknown) {
        const snap = redactedOutcome as { redactedOutput: Record<string, unknown> };
        afterOutput = { ...snap.redactedOutput };
      },
    });

    const chunks: Record<string, unknown>[] = [];
    for await (const chunk of executor.stream('multi', { prefix: 'test' })) {
      chunks.push(chunk);
    }

    expect(chunks).toHaveLength(2);
    expect(chunks[0]).toEqual({ a: 'test_a' });
    expect(chunks[1]).toEqual({ b: 'test_b' });
    // Outcome observer should receive the MERGED result
    expect(afterOutput).toEqual({ a: 'test_a', b: 'test_b' });
  });

  it('reports an ignored observer failure while continuing to subsequent observers', async () => {
    const registry = new Registry();
    const mod = createStreamingModule('stream_after_fail');
    await registry.register('stream_after_fail', mod);

    const secondObserve = vi.fn();
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    executor.addOutcomeObserver({ observe: () => { throw new Error('post-stream after boom'); } });
    const obs2: OutcomeObserver = { observe: secondObserve };
    executor.addOutcomeObserver(obs2);

    const stream = executor.streamWithCompletion('stream_after_fail', { name: 'Test' });
    const chunks: Record<string, unknown>[] = [];
    for await (const chunk of stream.chunks) chunks.push(chunk);
    expect(chunks).toEqual([{ greeting: 'Hello, ' }, { greeting: 'Test' }, { greeting: '!' }]);
    await expect(stream.completion).resolves.toMatchObject({
      reason: 'completed',
      errorCode: null,
      middlewareAfter: { status: 'failed', disposition: 'ignored' },
    });
    expect(secondObserve).toHaveBeenCalledOnce();
  });

  it('validates output schema on accumulated streaming result', async () => {
    const registry = new Registry();
    const mod = new FunctionModule({
      execute: () => ({ greeting: 'fallback' }),
      moduleId: 'validated',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ greeting: Type.String() }),
      description: 'Validated module',
    });

    // Attach a stream that produces valid accumulated output
    const streamingMod = mod as FunctionModule & { stream: (inputs: Record<string, unknown>) => AsyncGenerator<Record<string, unknown>> };
    streamingMod.stream = async function* (): AsyncGenerator<Record<string, unknown>> {
      yield { greeting: 'chunk1' };
      yield { greeting: 'chunk2' };
    };

    registry.register('validated', streamingMod);

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    // The last chunk is used as the accumulated output for validation
    const chunks = await collectChunks(executor.stream('validated'));
    expect(chunks).toHaveLength(2);
  });

  it('D-99/D-100: enforces global_deadline between chunks from Context.globalDeadline', async () => {
    // Spec v1.50.0 D-100: the budget is the first-class
    // `Context.globalDeadline` field; D-99 puts it on the epoch-SECONDS
    // clock. This case previously pre-populated the private
    // `context.data[CTX_GLOBAL_DEADLINE]` slot in milliseconds — a slot
    // `data`'s shared-by-reference lifetime made unusable as a per-call
    // budget, and a clock a spec-following caller could not write to.
    const registry = new Registry();
    const mod = {
      description: 'slow streaming module',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ chunk: Type.Optional(Type.Number()) }),
      execute: () => ({ chunk: 0 }),
      async *stream(): AsyncGenerator<Record<string, unknown>> {
        for (let i = 0; i < 5; i++) {
          yield { chunk: i };
          // Sleep long enough between chunks to push past the deadline.
          await new Promise((resolve) => setTimeout(resolve, 30));
        }
      },
    };
    registry.register('slow.stream', mod);

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    vi.useFakeTimers();
    try {
      // The inherited deadline is expressed in epoch seconds.
      const ctx = Context.create(null, null, null, undefined, null, (Date.now() + 10) / 1000);
      const stream = executor.stream('slow.stream', {}, ctx);
      await expect(stream.next()).resolves.toEqual({ value: { chunk: 0 }, done: false });

      const next = expect(stream.next()).rejects.toBeInstanceOf(ModuleTimeoutError);
      await vi.advanceTimersByTimeAsync(10);
      await next;
      await vi.advanceTimersByTimeAsync(30);
    } finally {
      vi.useRealTimers();
    }
  });

  it('reports a SchemaValidationError at the terminal pull when accumulated output is invalid', async () => {
    const registry = new Registry();
    const streamingMod = new FunctionModule({
      execute: () => ({ count: 1 }),
      moduleId: 'phase3.fail',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ count: Type.Number() }),
      description: 'Streaming module with invalid accumulated output',
    }) as FunctionModule & { stream: () => AsyncGenerator<Record<string, unknown>> };

    streamingMod.stream = async function* () {
      yield { count: 'not-a-number' }; // violates outputSchema
    };

    registry.register('phase3.fail', streamingMod);
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    const stream = executor.stream('phase3.fail');
    await expect(stream.next()).rejects.toBeInstanceOf(SchemaValidationError);
  });

  it('D10-001: rejects a non-object (string) stream chunk before delivery with STREAM_CHUNK_NOT_OBJECT', async () => {
    // Cross-SDK parity with apcore-rust deep_merge_chunks_checked / D-58:
    // a chunk that is not a plain JSON object MUST be rejected BEFORE it is
    // yielded. The bad chunk MUST NOT reach the consumer.
    const registry = new Registry();
    const mod = {
      description: 'module streaming a bad string chunk',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ a: Type.Optional(Type.Number()) }),
      execute: () => ({ a: 1 }),
      async *stream(): AsyncGenerator<Record<string, unknown>> {
        yield { a: 1 };
        yield 'not an object' as unknown as Record<string, unknown>;
      },
    };
    registry.register('bad.string.stream', mod);

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const collected: Record<string, unknown>[] = [];
    let caught: unknown = null;
    try {
      for await (const chunk of executor.stream('bad.string.stream')) {
        collected.push(chunk);
      }
    } catch (e) {
      caught = e;
    }

    // The bad string chunk MUST NOT have been delivered.
    expect(collected).toEqual([{ a: 1 }]);
    expect(collected).not.toContain('not an object');

    expect(caught).toBeInstanceOf(InvalidInputError);
    const err = caught as InvalidInputError;
    expect(err.code).toBe('GENERAL_INVALID_INPUT');
    expect(err.details['code']).toBe('STREAM_CHUNK_NOT_OBJECT');
    expect(err.details['actual_type']).toBe('string');
    expect(err.details['chunk_index']).toBe(1);
  });

  it('D10-001: rejects a non-object (array) stream chunk with actual_type "array"', async () => {
    const registry = new Registry();
    const mod = {
      description: 'module streaming a bad array chunk',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ a: Type.Optional(Type.Number()) }),
      execute: () => ({ a: 1 }),
      async *stream(): AsyncGenerator<Record<string, unknown>> {
        yield { a: 1 };
        yield [1, 2, 3] as unknown as Record<string, unknown>;
      },
    };
    registry.register('bad.array.stream', mod);

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const collected: Record<string, unknown>[] = [];
    let caught: unknown = null;
    try {
      for await (const chunk of executor.stream('bad.array.stream')) {
        collected.push(chunk);
      }
    } catch (e) {
      caught = e;
    }

    expect(collected).toEqual([{ a: 1 }]);
    expect(caught).toBeInstanceOf(InvalidInputError);
    const err = caught as InvalidInputError;
    expect(err.code).toBe('GENERAL_INVALID_INPUT');
    expect(err.details['code']).toBe('STREAM_CHUNK_NOT_OBJECT');
    expect(err.details['actual_type']).toBe('array');
    expect(err.details['chunk_index']).toBe(1);
  });

  it('D10-001: all-object stream is delivered and accumulated unchanged', async () => {
    const registry = new Registry();
    let afterOutput: Record<string, unknown> | null = null;
    const mod = {
      description: 'all-object streaming module',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ a: Type.Optional(Type.Number()), b: Type.Optional(Type.Number()) }),
      execute: () => ({ a: 1, b: 2 }),
      async *stream(): AsyncGenerator<Record<string, unknown>> {
        yield { a: 1 };
        yield { b: 2 };
      },
    };
    registry.register('all.object.stream', mod);

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    executor.addOutcomeObserver({
      observe(redactedOutcome: unknown) {
        const snap = redactedOutcome as { redactedOutput: Record<string, unknown> };
        afterOutput = { ...snap.redactedOutput };
      },
    });

    const chunks = await collectChunks(executor.stream('all.object.stream'));
    expect(chunks).toEqual([{ a: 1 }, { b: 2 }]);
    expect(afterOutput).toEqual({ a: 1, b: 2 });
  });
});
