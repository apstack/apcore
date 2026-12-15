import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Type } from '@sinclair/typebox';
import { describe, expect, it, vi } from 'vitest';
import { InMemoryAuditSink, NoopAuditSink } from '../src/audit.js';
import { AllowAllAuthorizer } from '../src/authorizer.js';
import { CancelToken, ExecutionCancelledError } from '../src/cancel.js';
import { Context } from '../src/context.js';
import { ModuleExecuteError, SchemaValidationError } from '../src/errors.js';
import { Executor } from '../src/executor.js';
import { Middleware } from '../src/middleware/base.js';
import { Registry } from '../src/registry/registry.js';
import { STREAMING_MARKER } from '../src/streaming.js';
import { findFixturesRoot } from './spec-repo.js';

type Chunk = Record<string, unknown>;
const moduleId = 'test.stream';

interface PostProcessingCase {
  id: string;
  input: { chunks: Chunk[]; after_error_code: string };
  expected: {
    chunks: Chunk[];
    error_code: string | null;
    on_error_calls: number;
    middleware_after: { status: 'failed'; disposition: 'ignored' };
  };
}

const fixture = JSON.parse(
  readFileSync(join(findFixturesRoot(), 'stream_post_processing.json'), 'utf8'),
) as { test_cases: PostProcessingCase[] };

async function makeExecutor(
  chunks: Chunk[],
  options: Omit<ConstructorParameters<typeof Executor>[0], 'registry'> = {},
) {
  const registry = new Registry();
  await registry.register(moduleId, {
    [STREAMING_MARKER]: true,
    inputSchema: Type.Object({}),
    outputSchema: Type.Object({ value: Type.Integer() }),
    description: 'Stream with validated accumulated output',
    execute: () => ({ value: 0 }),
    async *stream() { yield* chunks; },
  });
  return new Executor({
    registry, authorizer: new AllowAllAuthorizer(), auditSink: new NoopAuditSink(), ...options,
  });
}

describe('Governed stream output validation and observation', () => {
  it.each(['deadline', 'cancellation'])('a %s interrupts an outcome observer after audit', async (interrupt) => {
    vi.useFakeTimers();
    const parent = new CancelToken();
    let release!: () => void;
    const blocked = new Promise<void>(resolve => { release = resolve; });
    let enter!: () => void;
    const entered = new Promise<void>(resolve => { enter = resolve; });
    try {
      const auditSink = new InMemoryAuditSink();
      const executor = await makeExecutor([{ value: 1 }], { auditSink });
      let observerFinished = false;
      class BlockedAfter extends Middleware {
        override async after(): Promise<null> {
          enter();
          await blocked;
          observerFinished = true;
          return null;
        }
      }
      executor.use(new BlockedAfter());
      const deadline = (Date.now() + 100) / 1000;
      const stream = executor.streamWithCompletion(moduleId, {}, Context.create(null, null, parent, {}, null, deadline));
      await expect(stream.chunks.next()).resolves.toEqual({ done: false, value: { value: 1 } });
      const terminal = stream.chunks.next();
      await entered;
      expect(auditSink.records.at(-1)).toMatchObject({ phase: 'outcome', outcome: 'ok' });
      if (interrupt === 'cancellation') parent.cancel();
      await vi.advanceTimersByTimeAsync(interrupt === 'deadline' ? 100 : 0);

      await expect(terminal).resolves.toMatchObject({ done: true });
      await expect(stream.completion).resolves.toMatchObject({
        reason: 'completed', errorCode: null, middlewareAfter: { status: 'failed', disposition: 'ignored' },
      });
      expect(observerFinished).toBe(false);
      expect(parent.signal.aborted).toBe(interrupt === 'cancellation');
      expect(auditSink.records.at(-1)).toMatchObject({ phase: 'outcome', outcome: 'ok' });
    } finally {
      release();
      await parent.drain();
      vi.useRealTimers();
    }
  });

  it.each(fixture.test_cases)('keeps the audited outcome after observer error $input.after_error_code', async ({ input, expected }) => {
    const onError = vi.fn(() => null);
    class FailingAfter extends Middleware {
      override after(): never {
        if (input.after_error_code === 'EXECUTION_CANCELLED') throw new ExecutionCancelledError();
        throw new ModuleExecuteError(moduleId, 'after failed');
      }
      override onError = onError;
    }
    const auditSink = new InMemoryAuditSink();
    const executor = await makeExecutor(input.chunks, { auditSink, middlewares: [new FailingAfter()] });
    const stream = executor.streamWithCompletion(moduleId);
    const chunks: Chunk[] = [];
    for await (const chunk of stream.chunks) chunks.push(chunk);
    expect(chunks).toEqual(expected.chunks);
    await expect(stream.completion).resolves.toMatchObject({
      reason: 'completed', errorCode: expected.error_code, middlewareAfter: expected.middleware_after,
    });
    expect(onError).toHaveBeenCalledTimes(expected.on_error_calls);
    expect(auditSink.records.at(-1)).toMatchObject({ phase: 'outcome', outcome: 'ok', errorCode: null });
  });

  it('audits invalid accumulated output and reports it on the terminal pull and completion', async () => {
    const auditSink = new InMemoryAuditSink();
    const executor = await makeExecutor([{ value: 'not-an-int' }], { auditSink });
    const stream = executor.streamWithCompletion(moduleId);
    await expect(stream.chunks.next()).resolves.toEqual({ done: false, value: { value: 'not-an-int' } });
    await expect(stream.chunks.next()).rejects.toBeInstanceOf(SchemaValidationError);
    expect(auditSink.records.at(-1)).toMatchObject({
      phase: 'outcome', outcome: 'error', errorCode: 'SCHEMA_VALIDATION_ERROR', executionState: 'executed',
    });
    await expect(stream.completion).resolves.toMatchObject({
      reason: 'failed',
      errorCode: 'SCHEMA_VALIDATION_ERROR',
      outputValidation: { status: 'failed', disposition: 'unhandled' },
    });
  });
});
