import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Type } from '@sinclair/typebox';
import { describe, expect, it, vi } from 'vitest';
import { InMemoryAuditSink } from '../src/audit.js';
import { AllowAllAuthorizer } from '../src/authorizer.js';
import { ExecutionCancelledError } from '../src/cancel.js';
import { ModuleExecuteError, SchemaValidationError } from '../src/errors.js';
import { Executor } from '../src/executor.js';
import type { OutcomeObserver } from '../src/resources.js';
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
    registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink(), ...options,
  });
}

describe('Governed stream output validation and observation', () => {
  it('runs synchronous OutcomeObserver after audit outcome is recorded', async () => {
    const auditSink = new InMemoryAuditSink();
    const executor = await makeExecutor([{ value: 1 }], { auditSink });
    let auditPhaseAtObserve: string | undefined;
    executor.addOutcomeObserver({
      observe() {
        auditPhaseAtObserve = auditSink.records.at(-1)?.phase;
      },
    });
    const stream = executor.streamWithCompletion(moduleId, {});
    await expect(stream.chunks.next()).resolves.toEqual({ done: false, value: { value: 1 } });
    await expect(stream.chunks.next()).resolves.toMatchObject({ done: true });
    await expect(stream.completion).resolves.toMatchObject({
      reason: 'completed', errorCode: null,
    });
    expect(auditPhaseAtObserve).toBe('outcome');
    expect(auditSink.records.at(-1)).toMatchObject({ phase: 'outcome', outcome: 'ok' });
  });

  it.each(fixture.test_cases)('keeps the audited outcome after observer error $input.after_error_code', async ({ input, expected }) => {
    const failingObserver: OutcomeObserver = {
      observe(): never {
        if (input.after_error_code === 'EXECUTION_CANCELLED') throw new ExecutionCancelledError();
        throw new ModuleExecuteError(moduleId, 'after failed');
      },
    };
    const auditSink = new InMemoryAuditSink();
    const executor = await makeExecutor(input.chunks, { auditSink, outcomeObservers: [failingObserver] });
    const stream = executor.streamWithCompletion(moduleId);
    const chunks: Chunk[] = [];
    for await (const chunk of stream.chunks) chunks.push(chunk);
    expect(chunks).toEqual(expected.chunks);
    await expect(stream.completion).resolves.toMatchObject({
      reason: 'completed', errorCode: expected.error_code, middlewareAfter: expected.middleware_after,
    });
    expect(expected.on_error_calls).toBe(0);
    expect(auditSink.records.at(-1)).toMatchObject({ phase: 'outcome', outcome: 'ok', errorCode: null });
  });

  it('audits invalid accumulated output and reports it on the terminal pull and completion', async () => {
    const auditSink = new InMemoryAuditSink();
    const executor = await makeExecutor([{ value: 'not-an-int' }], { auditSink });
    const stream = executor.streamWithCompletion(moduleId);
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
