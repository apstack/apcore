/**
 * Cancellation in an observer occurs after the governed stream settles. It
 * does not change the producer's result (0.35 Core Contracts §2.6).
 *
 * MMD-5 — `scanExtensions` throws `ConfigNotFoundError` when the extensions
 *   root is not a usable directory, where apcore-python and apcore-rust log
 *   and return `[]`. A root that is not a directory is a misconfiguration,
 *   and silently returning zero modules is exactly the fail-open shape
 *   apcore#118 was about.
 */

import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { describe, it, expect, afterAll } from 'vitest';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { Type } from '@sinclair/typebox';
import { Registry } from '../src/registry/registry.js';
import { Executor } from '../src/executor.js';
import type { OutcomeObserver } from '../src/resources.js';
import { ExecutionCancelledError } from '../src/cancel.js';
import { SchemaValidationError, ConfigNotFoundError } from '../src/errors.js';
import { scanExtensions } from './fixtures/legacy-scanner.js';

const STREAMER = {
  inputSchema: Type.Object({}),
  outputSchema: Type.Object({ n: Type.Number() }),
  description: 'streams two chunks',
  annotations: { streaming: true },
  stream: async function* () {
    yield { n: 1 };
    yield { n: 2 };
  },
  execute: () => ({ n: 0 }),
};

class ThrowsInObserver implements OutcomeObserver {
  constructor(private readonly _error: Error) {}
  observe(): void {
    throw this._error;
  }
}

async function drain(gen: AsyncIterable<Record<string, unknown>>): Promise<number> {
  let count = 0;
  for await (const _chunk of gen) count += 1;
  return count;
}

describe('governed stream after observers', () => {
  it('reports an observer cancellation while preserving the completed stream', async () => {
    const registry = new Registry();
    registry.registerInternal('executor.demo.stream', STREAMER);
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    executor.addOutcomeObserver(new ThrowsInObserver(new ExecutionCancelledError()));

    const stream = executor.streamWithCompletion('executor.demo.stream', {});
    await expect(drain(stream.chunks)).resolves.toBe(2);
    expect(await stream.completion).toMatchObject({
      reason: 'completed',
      output: { n: 2 },
      middlewareAfter: { status: 'failed', disposition: 'ignored' },
    });
  });

  it('keeps already delivered chunks when an observer fails', async () => {
    const registry = new Registry();
    registry.registerInternal('executor.demo.stream', STREAMER);
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    executor.addOutcomeObserver(new ThrowsInObserver(new SchemaValidationError('boom', [])));

    // Chunks are already delivered and cannot be recalled, so the post-stream
    // failure is logged rather than raised.
    await expect(drain(executor.stream('executor.demo.stream', {}))).resolves.toBe(2);
  });
});

describe('a non-directory extensions root is a misconfiguration, not zero modules (MMD-5)', () => {
  const tmp = mkdtempSync(join(tmpdir(), 'apcore-mmd5-'));
  afterAll(() => rmSync(tmp, { recursive: true, force: true }));

  it('throws when the root exists but is a FILE', () => {
    const notADir = join(tmp, 'extensions');
    writeFileSync(notADir, 'this is a file, not a directory\n');
    expect(() => scanExtensions(notADir)).toThrow(ConfigNotFoundError);
  });

  it('throws when the root does not exist at all', () => {
    expect(() => scanExtensions(join(tmp, 'absent'))).toThrow(ConfigNotFoundError);
  });
});
