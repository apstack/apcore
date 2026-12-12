import { AllowAllAuthorizer as LocalTestAuthorizer, DenyAllAuthorizer } from '../../src/authorizer.js';
import { InMemoryAuditSink, NoopAuditSink as LocalTestAuditSink } from '../../src/audit.js';
/**
 * Comprehensive lifecycle integration tests verifying the complete execution pipeline
 * with ALL features enabled simultaneously.
 */

import { describe, it, expect, vi } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Context, createIdentity } from '../../src/context.js';
import { Executor } from '../../src/executor.js';
import { FunctionModule } from '../../src/decorator.js';
import { Registry } from '../../src/registry/registry.js';


import { InMemoryGovernedApprovalHandler } from '../../src/approval.js';
import { Middleware } from '../../src/middleware/base.js';
import {
  ACLDeniedError,
  ApprovalDeniedError,
  SchemaValidationError,
} from '../../src/errors.js';

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const PermissiveInput = Type.Object({}, { additionalProperties: true });
const PermissiveOutput = Type.Object({}, { additionalProperties: true });

class RecordingMiddleware extends Middleware {
  beforeCalls: string[] = [];
  afterCalls: string[] = [];
  errorCalls: string[] = [];
  order: string[] = [];

  override before(
    moduleId: string,
    _inputs: Record<string, unknown>,
    _context: Context,
  ): Record<string, unknown> | null {
    this.beforeCalls.push(moduleId);
    this.order.push(`before:${moduleId}`);
    return null;
  }

  override after(
    moduleId: string,
    _inputs: Record<string, unknown>,
    _output: Record<string, unknown>,
    _context: Context,
  ): Record<string, unknown> | null {
    this.afterCalls.push(moduleId);
    this.order.push(`after:${moduleId}`);
    return null;
  }

  override onError(
    moduleId: string,
    _inputs: Record<string, unknown>,
    _error: Error,
    _context: Context,
  ): Record<string, unknown> | null {
    this.errorCalls.push(moduleId);
    this.order.push(`onError:${moduleId}`);
    return null;
  }
}

// ---------------------------------------------------------------------------
// Test 1: full pipeline with all gates enabled
// ---------------------------------------------------------------------------

describe('Full Lifecycle Integration', () => {
  it('full pipeline with all gates enabled', async () => {
    const registry = new Registry();
    registry.register('admin.action', new FunctionModule({
      execute: (inputs) => ({ result: `executed:${inputs['name']}` }),
      moduleId: 'admin.action',
      inputSchema: PermissiveInput,
      outputSchema: PermissiveOutput,
      description: 'Admin action requiring approval',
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
    }));

    const handler = new InMemoryGovernedApprovalHandler('approved');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const auditSink = new InMemoryAuditSink();
    const recordAudit = vi.spyOn(auditSink, 'record');
    const mw = new RecordingMiddleware();
    const observe = vi.spyOn(mw, 'after');

    const executor = new Executor({
      registry,
      authorizer: new LocalTestAuthorizer(),
      governedApprovalHandler: handler,
      auditSink,
      middlewares: [mw],
      normalizers: [(_moduleId, inputs) => ({ ...inputs, name: String(inputs['name']).trim() })],
    });

    const result = await executor.call('admin.action', { name: ' test_op ' });
    expect(requestApproval).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      arguments: { name: 'test_op' },
    }));
    expect(auditSink.records.map(record => record.phase)).toEqual(['intent', 'outcome']);
    expect(requestApproval).toHaveBeenCalledBefore(recordAudit);
    expect(recordAudit.mock.invocationCallOrder.at(-1)).toBeLessThan(observe.mock.invocationCallOrder[0]);
    expect(mw.beforeCalls).toHaveLength(0);
    expect(mw.afterCalls).toContain('admin.action');
    expect(mw.errorCalls).toHaveLength(0);
    expect(result['result']).toBe('executed:test_op');
  });

  // ---------------------------------------------------------------------------
  // Test 2: ACL denies before approval fires
  // ---------------------------------------------------------------------------

  it('ACL denies before approval fires', async () => {
    const registry = new Registry();
    registry.register('admin.action', new FunctionModule({
      execute: () => ({ done: true }),
      moduleId: 'admin.action',
      inputSchema: PermissiveInput,
      outputSchema: PermissiveOutput,
      description: 'Admin action',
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
    }));

    const handler = new InMemoryGovernedApprovalHandler('approved');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const mw = new RecordingMiddleware();

    const executor = new Executor({
      registry,
      authorizer: new DenyAllAuthorizer(),
      governedApprovalHandler: handler,
      auditSink: new LocalTestAuditSink(),
      middlewares: [mw],
    });

    await expect(executor.call('admin.action', {})).rejects.toThrow(ACLDeniedError);
    expect(requestApproval).not.toHaveBeenCalled();
    expect(mw.beforeCalls).toHaveLength(0);
    expect(mw.afterCalls).toHaveLength(0);
  });

  // ---------------------------------------------------------------------------
  // Test 3: approval denied before middleware fires
  // ---------------------------------------------------------------------------

  it('approval denied before middleware fires', async () => {
    const registry = new Registry();
    registry.register('admin.action', new FunctionModule({
      execute: () => ({ done: true }),
      moduleId: 'admin.action',
      inputSchema: PermissiveInput,
      outputSchema: PermissiveOutput,
      description: 'Admin action',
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
    }));

    const mw = new RecordingMiddleware();

    const executor = new Executor({
      registry,
      authorizer: new LocalTestAuthorizer(),
      governedApprovalHandler: new InMemoryGovernedApprovalHandler('rejected'),
      auditSink: new LocalTestAuditSink(),
      middlewares: [mw],
    });

    await expect(executor.call('admin.action', {})).rejects.toThrow(ApprovalDeniedError);
    expect(mw.beforeCalls).toHaveLength(0);
    expect(mw.afterCalls).toHaveLength(0);
  });

  // ---------------------------------------------------------------------------
  // Test 4: nested module call full lifecycle
  // ---------------------------------------------------------------------------

  it('nested module call full lifecycle', async () => {
    const registry = new Registry();

    registry.register('mod.b', new FunctionModule({
      execute: (inputs) => ({ answer: (inputs['x'] as number) + 1 }),
      moduleId: 'mod.b',
      inputSchema: Type.Object({ x: Type.Number() }),
      outputSchema: Type.Object({ answer: Type.Number() }),
      description: 'Module B',
    }));

    registry.register('mod.a', new FunctionModule({
      execute: async (_inputs: Record<string, unknown>, context: Context) => {
        const exec = context.executor as Executor;
        const bResult = await exec.call('mod.b', { x: 10 }, context);
        return { combined: bResult['answer'] };
      },
      moduleId: 'mod.a',
      inputSchema: PermissiveInput,
      outputSchema: PermissiveOutput,
      description: 'Module A calls B',
    }));

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const ctx = Context.create(createIdentity('user1'));

    const result = await executor.call('mod.a', {}, ctx);
    expect(result['combined']).toBe(11);

    // The context child() preserves traceId and builds callChain.
    // We cannot inspect internal ctx from outside easily, but result
    // proves both modules ran.
  });

  // ---------------------------------------------------------------------------
  // Test 5: context.data shared between nested calls
  // ---------------------------------------------------------------------------

  it('context.data shared between nested calls', async () => {
    const registry = new Registry();

    registry.register('mod.b', new FunctionModule({
      execute: (_inputs: Record<string, unknown>, context: Context) => {
        // Read the value set by module A
        return { received: context.data['sharedKey'] as string };
      },
      moduleId: 'mod.b',
      inputSchema: PermissiveInput,
      outputSchema: PermissiveOutput,
      description: 'Module B reads shared data',
    }));

    registry.register('mod.a', new FunctionModule({
      execute: async (_inputs: Record<string, unknown>, context: Context) => {
        context.data['sharedKey'] = 'hello_from_a';
        const exec = context.executor as Executor;
        const bResult = await exec.call('mod.b', {}, context);
        return { fromB: bResult['received'] };
      },
      moduleId: 'mod.a',
      inputSchema: PermissiveInput,
      outputSchema: PermissiveOutput,
      description: 'Module A sets shared data',
    }));

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    const ctx = Context.create(createIdentity('user1'));

    const result = await executor.call('mod.a', {}, ctx);
    expect(result['fromB']).toBe('hello_from_a');
  });

  // ---------------------------------------------------------------------------
  // Test 6: error in nested call propagates correctly
  // ---------------------------------------------------------------------------

  it('error in nested call propagates correctly', async () => {
    const registry = new Registry();

    registry.register('mod.b', new FunctionModule({
      execute: () => {
        throw new Error('boom from B');
      },
      moduleId: 'mod.b',
      inputSchema: PermissiveInput,
      outputSchema: PermissiveOutput,
      description: 'Module B throws',
    }));

    registry.register('mod.a', new FunctionModule({
      execute: async (_inputs: Record<string, unknown>, context: Context) => {
        const exec = context.executor as Executor;
        return await exec.call('mod.b', {}, context);
      },
      moduleId: 'mod.a',
      inputSchema: PermissiveInput,
      outputSchema: PermissiveOutput,
      description: 'Module A calls B',
    }));

    const mw = new RecordingMiddleware();
    const executor = new Executor({ registry, middlewares: [mw], authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    await expect(executor.call('mod.a', {})).rejects.toThrow('boom from B');

    // onError should fire for mod.a since middleware was active during its execution
    // mod.b's error propagates up through mod.a
    expect(mw.errorCalls).toContain('mod.a');
  });

  // ---------------------------------------------------------------------------
  // Test 7: schema validation in full pipeline
  // ---------------------------------------------------------------------------

  it('schema validation in full pipeline', async () => {
    const registry = new Registry();
    registry.register('strict.mod', new FunctionModule({
      execute: (inputs) => ({ echo: inputs['name'] }),
      moduleId: 'strict.mod',
      inputSchema: Type.Object({
        name: Type.String(),
        age: Type.Number(),
      }),
      outputSchema: Type.Object({ echo: Type.String() }),
      description: 'Strict schema module',
    }));

    const executor = new Executor({
      registry,
      authorizer: new LocalTestAuthorizer(),
      auditSink: new LocalTestAuditSink(),
      governedApprovalHandler: new InMemoryGovernedApprovalHandler('approved'),
    });

    // Missing required field 'age', wrong type for 'name'
    await expect(
      executor.call('strict.mod', { name: 123 }),
    ).rejects.toThrow(SchemaValidationError);
  });

  // ---------------------------------------------------------------------------
  // Test 8: safe hot-reload lifecycle
  // ---------------------------------------------------------------------------

  it('safe hot-reload lifecycle', async () => {
    const registry = new Registry();

    let resolveExecution: (() => void) | null = null;
    const executionStarted = new Promise<void>((resolve) => {
      registry.register('mod.slow', new FunctionModule({
        execute: async () => {
          resolve(); // Signal that execution started
          // Wait until test allows completion
          await new Promise<void>((r) => { resolveExecution = r; });
          return { status: 'completed' };
        },
        moduleId: 'mod.slow',
        inputSchema: PermissiveInput,
        outputSchema: PermissiveOutput,
        description: 'Slow module',
      }));
    });

    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    // Acquire the module to simulate in-flight execution
    registry.acquire('mod.slow');

    // Start a call in the background
    const callPromise = executor.call('mod.slow', {});

    // Wait for execution to actually start
    await executionStarted;

    // Begin safe unregister while call is in-flight
    const unregisterPromise = registry.safeUnregister('mod.slow', 5000);

    // Module should be draining now
    expect(registry.isDraining('mod.slow')).toBe(true);

    // Release the acquired reference (simulating in-flight completion)
    registry.release('mod.slow');

    // Let the execution complete
    resolveExecution!();

    // Wait for both the call and unregister to complete
    const result = await callPromise;
    expect(result['status']).toBe('completed');

    const cleanDrain = await unregisterPromise;
    expect(cleanDrain).toBe(true);

    // Module should be unregistered now
    expect(registry.has('mod.slow')).toBe(false);
  });
});
