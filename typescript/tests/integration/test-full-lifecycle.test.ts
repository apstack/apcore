import { AllowAllAuthorizer as LocalTestAuthorizer, DenyAllAuthorizer } from '../../src/authorizer.js';
import { InMemoryAuditSink, InMemoryAuditSink as LocalTestAuditSink } from '../../src/audit.js';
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


import { InMemoryApprovalHandler } from '../../src/approval.js';
import type { OutcomeObserver } from '../../src/resources.js';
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

class RecordingObserver implements OutcomeObserver {
  okCalls: string[] = [];
  errorCalls: string[] = [];

  observe(redactedOutcome: unknown): void {
    const ev = redactedOutcome as { moduleId: string; moduleOutcome: string; errorCode: string | null };
    if (ev.errorCode !== null || ev.moduleOutcome === 'error') {
      this.errorCalls.push(ev.moduleId);
    } else {
      this.okCalls.push(ev.moduleId);
    }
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

    const handler = new InMemoryApprovalHandler('approved');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const auditSink = new InMemoryAuditSink();
    const recordAudit = vi.spyOn(auditSink, 'record');
    const obs = new RecordingObserver();
    const observe = vi.spyOn(obs, 'observe');

    const executor = new Executor({
      registry,
      authorizer: new LocalTestAuthorizer(),
      approvalHandler: handler,
      auditSink,
      outcomeObservers: [obs],
      normalizers: [(_moduleId, inputs) => ({ ...inputs, name: String(inputs['name']).trim() })],
    });

    const result = await executor.call('admin.action', { name: ' test_op ' });
    expect(requestApproval).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      arguments: { name: 'test_op' },
    }));
    expect(auditSink.records.map(record => record.phase)).toEqual(['intent', 'outcome']);
    expect(requestApproval).toHaveBeenCalledBefore(recordAudit);
    expect(recordAudit.mock.invocationCallOrder.at(-1)).toBeLessThan(observe.mock.invocationCallOrder[0]);
    expect(obs.okCalls).toContain('admin.action');
    expect(obs.errorCalls).toHaveLength(0);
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

    const handler = new InMemoryApprovalHandler('approved');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const obs = new RecordingObserver();

    const executor = new Executor({
      registry,
      authorizer: new DenyAllAuthorizer(),
      approvalHandler: handler,
      auditSink: new LocalTestAuditSink(),
      outcomeObservers: [obs],
    });

    await expect(executor.call('admin.action', {})).rejects.toThrow(ACLDeniedError);
    expect(requestApproval).not.toHaveBeenCalled();
    expect(obs.okCalls).toHaveLength(0);
    expect(obs.errorCalls).toHaveLength(0);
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

    const obs = new RecordingObserver();

    const executor = new Executor({
      registry,
      authorizer: new LocalTestAuthorizer(),
      approvalHandler: new InMemoryApprovalHandler('rejected'),
      auditSink: new LocalTestAuditSink(),
      outcomeObservers: [obs],
    });

    await expect(executor.call('admin.action', {})).rejects.toThrow(ApprovalDeniedError);
    expect(obs.okCalls).toHaveLength(0);
    expect(obs.errorCalls).toHaveLength(0);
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

    const obs = new RecordingObserver();
    const executor = new Executor({ registry, outcomeObservers: [obs], authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });

    await expect(executor.call('mod.a', {})).rejects.toThrow('boom from B');

    expect(obs.errorCalls).toContain('mod.a');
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
      approvalHandler: new InMemoryApprovalHandler('approved'),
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
