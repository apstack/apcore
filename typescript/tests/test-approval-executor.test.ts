import { AllowAllAuthorizer as LocalTestAuthorizer, CallbackAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink } from '../src/audit.js';
import { ExecutionPolicy } from '../src/policy.js';
/**
 * Approval request and consumption through Governed Assembly.
 */

import { describe, expect, it, vi } from 'vitest';
import { Type } from '@sinclair/typebox';
import {
  InMemoryGovernedApprovalHandler,
  createApprovalResult,
} from '../src/approval.js';
import type { ApprovalResult } from '../src/approval.js';
import { Context } from '../src/context.js';
import { FunctionModule } from '../src/decorator.js';
import {
  ApprovalDeniedError,
  ApprovalPendingError,
  ApprovalTimeoutError,
} from '../src/errors.js';
import { Executor } from '../src/executor.js';
import { Registry } from '../src/registry/registry.js';

// ---------------------------------------------------------------------------
// Test module implementations
// ---------------------------------------------------------------------------

const PermissiveInput = Type.Object({}, { additionalProperties: true });
const PermissiveOutput = Type.Object({}, { additionalProperties: true });

function createApprovalRequiredModule(): FunctionModule {
  return new FunctionModule({
    moduleId: 'test.approval_required',
    inputSchema: PermissiveInput,
    outputSchema: PermissiveOutput,
    description: 'Destructive operation',
    tags: ['admin'],
    annotations: {
      readonly: false,
      destructive: true,
      idempotent: false,
      requiresApproval: true,
      openWorld: true,
      streaming: false,
      cacheable: false,
      cacheTtl: 0,
      cacheKeyFields: null,
      paginated: false,
      paginationStyle: 'cursor' as const, extra: {},
    },
    execute: (inputs) => ({ status: 'executed' }),
  });
}

function createApprovalRequiredDictModule(): FunctionModule {
  return new FunctionModule({
    moduleId: 'test.approval_dict',
    inputSchema: PermissiveInput,
    outputSchema: PermissiveOutput,
    description: 'Dict-annotated module',
    tags: ['admin'],
    annotations: {
      readonly: false,
      destructive: true,
      idempotent: false,
      requiresApproval: true,
      openWorld: true,
      streaming: false,
      cacheable: false,
      cacheTtl: 0,
      cacheKeyFields: null,
      paginated: false,
      paginationStyle: 'cursor' as const, extra: {},
    },
    execute: (inputs) => ({ status: 'executed' }),
  });
}

function createNoApprovalModule(): FunctionModule {
  return new FunctionModule({
    moduleId: 'test.no_approval',
    inputSchema: PermissiveInput,
    outputSchema: PermissiveOutput,
    description: 'No approval needed',
    annotations: {
      readonly: false,
      destructive: false,
      idempotent: false,
      requiresApproval: false,
      openWorld: true,
      streaming: false,
      cacheable: false,
      cacheTtl: 0,
      cacheKeyFields: null,
      paginated: false,
      paginationStyle: 'cursor' as const, extra: {},
    },
    execute: (inputs) => ({ status: 'executed' }),
  });
}

function createNoAnnotationsModule(): FunctionModule {
  return new FunctionModule({
    moduleId: 'test.no_annotations',
    inputSchema: PermissiveInput,
    outputSchema: PermissiveOutput,
    description: 'No annotations',
    execute: (inputs) => ({ status: 'executed' }),
  });
}

function createAsyncApprovalModule(): FunctionModule {
  return new FunctionModule({
    moduleId: 'test.async_approval',
    inputSchema: PermissiveInput,
    outputSchema: PermissiveOutput,
    description: 'Async module requiring approval',
    annotations: {
      readonly: false,
      destructive: false,
      idempotent: false,
      requiresApproval: true,
      openWorld: true,
      streaming: false,
      cacheable: false,
      cacheTtl: 0,
      cacheKeyFields: null,
      paginated: false,
      paginationStyle: 'cursor' as const, extra: {},
    },
    execute: async (inputs) => ({ status: 'async_executed' }),
  });
}

function createSnakeCaseAnnotationsModule(): Record<string, unknown> {
  return {
    moduleId: 'test.snake_case_approval',
    inputSchema: PermissiveInput,
    outputSchema: PermissiveOutput,
    description: 'Snake-case annotated module',
    tags: ['admin'],
    annotations: {
      readonly: false,
      destructive: true,
      idempotent: false,
      requires_approval: true,
      open_world: true,
      streaming: false,
    },
    execute: (_inputs: Record<string, unknown>) => ({ status: 'executed' }),
  };
}

function createTestRegistry(): Registry {
  const reg = new Registry();
  reg.register('test.approval_required', createApprovalRequiredModule());
  reg.register('test.approval_dict', createApprovalRequiredDictModule());
  reg.register('test.no_approval', createNoApprovalModule());
  reg.register('test.no_annotations', createNoAnnotationsModule());
  reg.register('test.async_approval', createAsyncApprovalModule());
  reg.register('test.snake_case_approval', createSnakeCaseAnnotationsModule());
  return reg;
}

function governedExecutor(
  registry: Registry,
  governedApprovalHandler?: InMemoryGovernedApprovalHandler,
  auditSink = new InMemoryAuditSink(),
): Executor {
  return new Executor({
    registry,
    authorizer: new LocalTestAuthorizer(),
    auditSink,
    governedApprovalHandler,
    policy: new ExecutionPolicy([], { strict: false }),
  });
}

// ---------------------------------------------------------------------------
// call() tests
// ---------------------------------------------------------------------------

describe('ApprovalGate call()', () => {
  it('denies required approval when no handler is configured', async () => {
    const registry = createTestRegistry();
    await expect(governedExecutor(registry).call('test.approval_required')).rejects.toThrow(ApprovalDeniedError);
  });

  it('skips gate when module does not require approval', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('rejected'));
    const result = await executor.call('test.no_approval');
    expect(result['status']).toBe('executed');
  });

  it('skips gate when module has no annotations', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('rejected'));
    const result = await executor.call('test.no_annotations');
    expect(result['status']).toBe('executed');
  });

  it('proceeds when approved', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('approved'));
    const result = await executor.call('test.approval_required');
    expect(result['status']).toBe('executed');
  });

  it('raises ApprovalDeniedError when rejected', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('rejected'));
    await expect(executor.call('test.approval_required')).rejects.toThrow(ApprovalDeniedError);
    try {
      await executor.call('test.approval_required');
    } catch (e) {
      expect((e as ApprovalDeniedError).code).toBe('APPROVAL_DENIED');
      expect(((e as ApprovalDeniedError).result as ApprovalResult).status).toBe('rejected');
    }
  });

  it('raises ApprovalTimeoutError on timeout', async () => {
    const registry = createTestRegistry();
    const handler = new InMemoryGovernedApprovalHandler('timeout');
    const executor = governedExecutor(registry, handler);
    await expect(executor.call('test.approval_required')).rejects.toThrow(ApprovalTimeoutError);
    try {
      await executor.call('test.approval_required');
    } catch (e) {
      expect((e as ApprovalTimeoutError).code).toBe('APPROVAL_TIMEOUT');
    }
  });

  it('raises ApprovalPendingError with the public correlation ID', async () => {
    const registry = createTestRegistry();
    const handler = new InMemoryGovernedApprovalHandler('pending');
    const executor = governedExecutor(registry, handler);
    try {
      await executor.call('test.approval_required');
      expect.unreachable('Should have thrown');
    } catch (e) {
      expect(e).toBeInstanceOf(ApprovalPendingError);
      expect(e).toMatchObject({
        approvalId: null,
        result: expect.objectContaining({ auditId: expect.any(String) }),
      });
    }
  });

  it('triggers gate for dict-form annotations', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('rejected'));
    await expect(executor.call('test.approval_dict')).rejects.toThrow(ApprovalDeniedError);
  });

  it('allows execution for dict-form annotations when approved', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('approved'));
    const result = await executor.call('test.approval_dict');
    expect(result['status']).toBe('executed');
  });

  it('triggers gate for snake_case requires_approval annotations', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('rejected'));
    await expect(executor.call('test.snake_case_approval')).rejects.toThrow(ApprovalDeniedError);
  });

  it('allows execution for snake_case annotations when approved', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('approved'));
    const result = await executor.call('test.snake_case_approval');
    expect(result['status']).toBe('executed');
  });

  it('binds handler selection to the executor assembly', async () => {
    const registry = createTestRegistry();
    const unconfigured = governedExecutor(registry);
    expect(unconfigured).not.toHaveProperty('setApprovalHandler');

    const configured = governedExecutor(registry, new InMemoryGovernedApprovalHandler('approved'));
    await expect(configured.call('test.approval_required')).resolves.toMatchObject({ status: 'executed' });
    await expect(unconfigured.call('test.approval_required')).rejects.toThrow(ApprovalDeniedError);
  });

  it('carries correct context in ApprovalRequest', async () => {
    const registry = createTestRegistry();
    const handler = new InMemoryGovernedApprovalHandler('approved');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const executor = governedExecutor(registry, handler);
    await executor.call('test.approval_required', { key: 'val' });

    expect(requestApproval).toHaveBeenCalledOnce();
    const req = requestApproval.mock.calls[0][0];
    expect(req.moduleId).toBe('test.approval_required');
    expect(req.arguments).toEqual({ key: 'val' });
    expect(req.annotations.requiresApproval).toBe(true);
    expect(req.annotations.destructive).toBe(true);
    expect(req.description).toBe('Destructive operation');
    expect(req.tags).toEqual(['admin']);
    expect(req.context.traceId).toBeDefined();
    // D-03 (spec v2026-05): a top-level call (no supplied Context, hence no
    // caller module) carries a null callerId — never the "@external"
    // sentinel ACL evaluation substitutes internally — and action always
    // equals the invoked module's id.
    expect(req.callerId).toBeNull();
    expect(req.action).toBe('test.approval_required');
  });

  it('reports the effective approval requirement when it comes from authorization', async () => {
    const registry = createTestRegistry();
    const handler = new InMemoryGovernedApprovalHandler('approved');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const executor = new Executor({
      registry,
      authorizer: new CallbackAuthorizer(request => ({
        verdict: 'allow', approvalRequired: request.phase === 'post_validation',
      })),
      auditSink: new InMemoryAuditSink(),
      governedApprovalHandler: handler,
    });

    await expect(executor.call('test.no_approval')).resolves.toEqual({ status: 'executed' });
    expect(requestApproval).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      annotations: expect.objectContaining({ requiresApproval: true }),
    }));
    expect(registry.getDefinition('test.no_approval')?.annotations?.requiresApproval).toBe(false);
  });

  it('D-03: carries the calling module as callerId on a nested call', async () => {
    const registry = createTestRegistry();
    const handler = new InMemoryGovernedApprovalHandler('approved');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const executor = governedExecutor(registry, handler);

    // A Context whose call chain already names 'test.caller' — Context.child()
    // makes the LAST entry of the supplied context's call chain the new
    // child's callerId, so this simulates 'test.caller' invoking
    // 'test.approval_required' rather than a top-level call.
    const callerCtx = Context.create().child('test.caller');
    await executor.call('test.approval_required', { key: 'val' }, callerCtx);

    expect(requestApproval).toHaveBeenCalledOnce();
    const req = requestApproval.mock.calls[0][0];
    expect(req.callerId).toBe('test.caller');
    expect(req.action).toBe('test.approval_required');
  });

  it.each(['call', 'callAsync'] as const)('%s verifies only the business arguments and leaves caller inputs intact', async (entryPoint) => {
    const registry = createTestRegistry();
    const moduleId = 'test.approval_required';
    const handler = new InMemoryGovernedApprovalHandler('pending');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const verifyApproval = vi.spyOn(handler, 'verifyApproval');
    const executor = governedExecutor(registry, handler);

    const argumentsOnly = { data: 'value' };
    await expect(executor[entryPoint](moduleId, argumentsOnly)).rejects.toThrow(ApprovalPendingError);
    const request = requestApproval.mock.calls[0][0];
    expect(request.arguments).toEqual(argumentsOnly);
    const credential = handler.lastIssuedCredential!;
    const binding = request.binding!;
    handler.issueGrant(credential, binding);

    const inputs = { ...argumentsOnly, _approval_token: credential };
    const result = await executor[entryPoint](moduleId, inputs);
    expect(result['status']).toBe('executed');
    expect(verifyApproval).toHaveBeenCalledExactlyOnceWith(credential, binding, expect.any(Number));
    expect(inputs).toEqual({ ...argumentsOnly, _approval_token: credential });
  });

  it('treats unknown status as denied', async () => {
    const registry = createTestRegistry();
    const handler = new InMemoryGovernedApprovalHandler('approved');
    vi.spyOn(handler, 'requestApproval').mockResolvedValue(
      createApprovalResult({ status: 'unknown_value' as 'approved' }),
    );
    const executor = governedExecutor(registry, handler);
    await expect(executor.call('test.approval_required')).rejects.toThrow(ApprovalDeniedError);
  });

  it('fails closed without exposing a request handler exception', async () => {
    const registry = createTestRegistry();
    const handler = new InMemoryGovernedApprovalHandler('approved');
    vi.spyOn(handler, 'requestApproval').mockRejectedValue(new Error('handler crashed'));
    const executor = governedExecutor(registry, handler);
    const failure = await executor.call('test.approval_required').catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(ApprovalDeniedError);
    expect(JSON.stringify(failure)).not.toContain('handler crashed');
  });
});

// ---------------------------------------------------------------------------
// callAsync() tests
// ---------------------------------------------------------------------------

describe('ApprovalGate callAsync()', () => {
  it('denies required approval when no handler is configured', async () => {
    const registry = createTestRegistry();
    await expect(governedExecutor(registry).callAsync('test.approval_required')).rejects.toThrow(ApprovalDeniedError);
  });

  it('proceeds when approved', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('approved'));
    const result = await executor.callAsync('test.approval_required');
    expect(result['status']).toBe('executed');
  });

  it('raises ApprovalDeniedError when rejected', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('rejected'));
    await expect(executor.callAsync('test.approval_required')).rejects.toThrow(ApprovalDeniedError);
  });

  it('works with async module when approved', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('approved'));
    const result = await executor.callAsync('test.async_approval');
    expect(result['status']).toBe('async_executed');
  });

  it('works with async module when denied', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('rejected'));
    await expect(executor.callAsync('test.async_approval')).rejects.toThrow(ApprovalDeniedError);
  });

  it('handles dict annotations in async path', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('rejected'));
    await expect(executor.callAsync('test.approval_dict')).rejects.toThrow(ApprovalDeniedError);
  });
});

// ---------------------------------------------------------------------------
// stream() tests
// ---------------------------------------------------------------------------

describe('ApprovalGate stream()', () => {
  it('allows streaming when approved', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('approved'));
    const chunks: Record<string, unknown>[] = [];
    for await (const chunk of executor.stream('test.approval_required')) {
      chunks.push(chunk);
    }
    expect(chunks).toHaveLength(1);
    expect(chunks[0]['status']).toBe('executed');
  });

  it('raises ApprovalDeniedError in stream when rejected', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('rejected'));
    await expect(async () => {
      for await (const _ of executor.stream('test.approval_required')) {
        // should not reach here
      }
    }).rejects.toThrow(ApprovalDeniedError);
  });

  it('skips gate when module does not require approval', async () => {
    const registry = createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryGovernedApprovalHandler('rejected'));
    const chunks: Record<string, unknown>[] = [];
    for await (const chunk of executor.stream('test.no_approval')) {
      chunks.push(chunk);
    }
    expect(chunks).toHaveLength(1);
    expect(chunks[0]['status']).toBe('executed');
  });
});

// ---------------------------------------------------------------------------
// Audit event tests
// ---------------------------------------------------------------------------

describe('Governed approval audit', () => {
  it('reports a pending decision without disclosing the resumption credential', async () => {
    const registry = createTestRegistry();
    const handler = new InMemoryGovernedApprovalHandler('pending');
    const audit = new InMemoryAuditSink();
    const executor = governedExecutor(registry, handler, audit);
    await expect(executor.call('test.approval_required')).rejects.toThrow(ApprovalPendingError);
    expect(audit.records).toEqual([expect.objectContaining({
      phase: 'outcome',
      approvalStatus: 'pending',
      approvalCorrelationId: expect.any(String),
    })]);
    const credential = handler.lastIssuedCredential!;
    expect(credential).toEqual(expect.any(String));
    expect(JSON.stringify(audit.records)).not.toContain(credential);
  });
});
