/**
 * `callWithTrace` shares the governed error and observer contract of `call`.
 */

import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink, NoopAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { describe, expect, it, vi } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Executor } from '../src/executor.js';
import { Registry } from '../src/registry/registry.js';
import { Context } from '../src/context.js';
import { Middleware } from '../src/middleware/base.js';

class RecoveringMiddleware extends Middleware {
  override onError(
    _moduleId: string,
    _inputs: Record<string, unknown>,
    _error: Error,
    _context: Context,
  ): Record<string, unknown> | null {
    return { recovered: true, fallback: 'value' };
  }
}

describe('callWithTrace D-19 — runs on_error middleware (A-D-EXEC-004)', () => {
  it('reports the settled error with trace context to the middleware observer', async () => {
    const reg = new Registry();
    reg.register('test.failing', {
      id: 'test.failing',
      description: 'always fails',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({}),
      execute: () => {
        throw new Error('boom');
      },
    });

    const auditSink = new InMemoryAuditSink();
    const exec = new Executor({ registry: reg, authorizer: new LocalTestAuthorizer(), auditSink });
    const middleware = new RecoveringMiddleware();
    const observer = vi.spyOn(middleware, 'onError');
    exec.use(middleware);
    const context = Context.create();

    const error = { code: 'MODULE_EXECUTE_ERROR', traceId: context.traceId };
    await expect(exec.callWithTrace('test.failing', {}, context)).rejects.toMatchObject(error);
    expect(observer).toHaveBeenCalledExactlyOnceWith(
      'test.failing', {}, expect.objectContaining(error), expect.any(Context),
    );
    expect(auditSink.records.at(-1)).toMatchObject({
      phase: 'outcome', errorCode: error.code, traceId: context.traceId,
    });
  });

  it('rethrows when no middleware is configured', async () => {
    const reg = new Registry();
    reg.register('test.failing2', {
      id: 'test.failing2',
      description: 'always fails',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({}),
      execute: () => {
        throw new Error('still broken');
      },
    });

    const exec = new Executor({ registry: reg, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    await expect(exec.callWithTrace('test.failing2', {})).rejects.toThrow('still broken');
  });
});
