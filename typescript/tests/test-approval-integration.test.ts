import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../src/audit.js';
/**
 * Integration tests for the approval system through the full executor pipeline.
 */

import { describe, expect, it, vi } from 'vitest';
import { Type } from '@sinclair/typebox';
import {
  createApprovalResult,
  InMemoryApprovalHandler,
} from '../src/approval.js';
import type { ApprovalRequest } from '../src/approval.js';
import { InMemoryAuditSink } from '../src/audit.js';
import { AllowAllAuthorizer, DenyAllAuthorizer } from '../src/authorizer.js';
import { Context, createIdentity } from '../src/context.js';
import { FunctionModule } from '../src/decorator.js';
import {
  ACLDeniedError,
  ApprovalDeniedError,
  ApprovalPendingError,
} from '../src/errors.js';
import { Executor } from '../src/executor.js';
import { canonicalArgsDigest } from '../src/governed.js';
import type { OutcomeObserver } from '../src/resources.js';
import { Registry } from '../src/registry/registry.js';
import { STREAMING_MARKER } from '../src/streaming.js';

// ---------------------------------------------------------------------------
// Module implementations
// ---------------------------------------------------------------------------

const PermissiveInput = Type.Object({}, { additionalProperties: true });
const PermissiveOutput = Type.Object({}, { additionalProperties: true });

function createDestructiveModule(): FunctionModule {
  return new FunctionModule({
    moduleId: 'admin.delete_user',
    inputSchema: PermissiveInput,
    outputSchema: PermissiveOutput,
    description: 'Delete user data',
    tags: ['admin', 'destructive'],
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
    execute: (inputs) => ({ deleted: true, user_id: inputs['user_id'] }),
  });
}

function createSafeModule(): FunctionModule {
  return new FunctionModule({
    moduleId: 'data.read',
    inputSchema: PermissiveInput,
    outputSchema: PermissiveOutput,
    description: 'Read data',
    annotations: {
      readonly: true,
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
    execute: () => ({ data: 'safe' }),
  });
}

class RecordingObserver implements OutcomeObserver {
  observed: Array<{ moduleId: string; moduleOutcome: string; errorCode: string | null }> = [];

  observe(redactedOutcome: unknown): void {
    const ev = redactedOutcome as { moduleId: string; moduleOutcome: string; errorCode: string | null };
    this.observed.push({ moduleId: ev.moduleId, moduleOutcome: ev.moduleOutcome, errorCode: ev.errorCode });
  }
}

async function createTestRegistry(): Promise<Registry> {
  const reg = new Registry();
  await reg.register('admin.delete_user', createDestructiveModule());
  await reg.register('data.read', createSafeModule());
  return reg;
}

function governedExecutor(
  registry: Registry,
  approvalHandler: InMemoryApprovalHandler,
  options: Pick<NonNullable<ConstructorParameters<typeof Executor>[0]>, 'authorizer' | 'outcomeObservers'> = {},
): Executor {
  return new Executor({
    registry,
    authorizer: new AllowAllAuthorizer(),
    auditSink: new InMemoryAuditSink(),
    approvalHandler,
    auditFailurePolicy: 'fail_open',
    ...options,
  });
}

// ---------------------------------------------------------------------------
// ACL + Approval interaction
// ---------------------------------------------------------------------------

describe('Governed authorization and approval', () => {
  it('authorization denies before requesting approval', async () => {
    const registry = await createTestRegistry();
    const handler = new InMemoryApprovalHandler('approved');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const executor = governedExecutor(registry, handler, { authorizer: new DenyAllAuthorizer() });

    await expect(executor.call('admin.delete_user', { user_id: '123' })).rejects.toThrow(ACLDeniedError);
    expect(requestApproval).not.toHaveBeenCalled();
  });

  it('permits authorized calls only when approval is granted', async () => {
    const registry = await createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryApprovalHandler('rejected'));
    await expect(executor.call('admin.delete_user', { user_id: '123' })).rejects.toThrow(ApprovalDeniedError);
  });

  it('dispatches after authorization and approval succeed', async () => {
    const registry = await createTestRegistry();
    const executor = governedExecutor(registry, new InMemoryApprovalHandler('approved'));
    const result = await executor.call('admin.delete_user', { user_id: '123' });
    expect(result['deleted']).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// Approval + Middleware interaction
// ---------------------------------------------------------------------------

describe('ApprovalWithOutcomeObserver', () => {
  it('runs the outcome observer after approval succeeds', async () => {
    const registry = await createTestRegistry();
    const obs = new RecordingObserver();
    const handler = new InMemoryApprovalHandler('approved');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const observe = vi.spyOn(obs, 'observe');
    const executor = governedExecutor(registry, handler, { outcomeObservers: [obs] });
    const result = await executor.call('admin.delete_user', { user_id: '123' });
    expect(result['deleted']).toBe(true);
    expect(obs.observed.map((o) => o.moduleId)).toContain('admin.delete_user');
    expect(requestApproval).toHaveBeenCalledBefore(observe);
  });

  it('outcome observer not reached when approval denied before dispatch', async () => {
    const registry = await createTestRegistry();
    const obs = new RecordingObserver();
    const executor = governedExecutor(registry, new InMemoryApprovalHandler('rejected'), { outcomeObservers: [obs] });
    await expect(executor.call('admin.delete_user', { user_id: '123' })).rejects.toThrow(ApprovalDeniedError);
    expect(obs.observed).toHaveLength(0);
  });

  it('safe module with observer and handler still works normally', async () => {
    const registry = await createTestRegistry();
    const obs = new RecordingObserver();
    const handler = new InMemoryApprovalHandler('rejected');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const executor = governedExecutor(registry, handler, { outcomeObservers: [obs] });
    const result = await executor.call('data.read');
    expect(result['data']).toBe('safe');
    expect(obs.observed.map((o) => o.moduleId)).toContain('data.read');
    expect(requestApproval).not.toHaveBeenCalled();
  });
});

// ---------------------------------------------------------------------------
// Callback with identity
// ---------------------------------------------------------------------------

describe('ApprovalCallback', () => {
  it('callback receives identity from context', async () => {
    const registry = await createTestRegistry();
    const handler = new InMemoryApprovalHandler('approved');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const executor = governedExecutor(registry, handler);
    const identity = createIdentity('user-42', 'user', ['admin']);
    const ctx = Context.create(identity);

    await executor.call('admin.delete_user', { user_id: '123' }, ctx);

    expect(requestApproval).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      context: expect.objectContaining({
        identity: expect.objectContaining({ id: 'user-42', roles: ['admin'] }),
      }),
      binding: expect.objectContaining({ resolvedModuleId: 'admin.delete_user' }),
    }));
  });

  it('callback can make conditional decisions', async () => {
    const registry = await createTestRegistry();
    const handler = new InMemoryApprovalHandler();
    vi.spyOn(handler, 'requestApproval').mockImplementation(async (request: ApprovalRequest) => {
      if (request.context.identity && request.context.identity.roles.includes('admin')) {
        return createApprovalResult({ status: 'approved', approvedBy: 'policy' });
      }
      return createApprovalResult({ status: 'rejected', reason: 'Admin role required' });
    });
    const executor = governedExecutor(registry, handler);

    // Admin user → approved
    const adminCtx = Context.create(createIdentity('admin-1', 'user', ['admin']));
    const result = await executor.call('admin.delete_user', { user_id: '123' }, adminCtx);
    expect(result['deleted']).toBe(true);

    // Regular user → denied
    const userCtx = Context.create(createIdentity('user-1', 'user', ['viewer']));
    try {
      await executor.call('admin.delete_user', { user_id: '123' }, userCtx);
      expect.unreachable('Should have thrown');
    } catch (e) {
      expect(e).toBeInstanceOf(ApprovalDeniedError);
      expect((e as ApprovalDeniedError).message).toContain('Admin role required');
    }
  });
});

// ---------------------------------------------------------------------------
// Phase B flow
// ---------------------------------------------------------------------------

describe('ApprovalPhaseB', () => {
  it('validates the resume request through the scoped handler', async () => {
    const registry = await createTestRegistry();
    const handler = new InMemoryApprovalHandler('pending');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const verifyApproval = vi.spyOn(handler, 'verifyApproval');
    const consumeApproval = vi.spyOn(handler, 'consumeApproval');
    const executor = governedExecutor(registry, handler);
    const context = Context.create(createIdentity('operator', 'user'));
    await expect(executor.call('admin.delete_user', { user_id: '123' }, context)).rejects.toBeInstanceOf(ApprovalPendingError);
    expect(requestApproval).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      moduleId: 'admin.delete_user',
      context: expect.objectContaining({ identity: expect.objectContaining({ id: 'operator' }) }),
      arguments: { user_id: '123' },
    }));
    const binding = requestApproval.mock.calls[0][0].binding!;
    const credential = handler.lastIssuedCredential!;
    expect(credential).toEqual(expect.any(String));
    handler.issueGrant(credential, binding);

    const result = await executor.call('admin.delete_user', {
      user_id: '123',
      _approval_token: credential,
    }, context);
    expect(result['deleted']).toBe(true);
    expect(verifyApproval).toHaveBeenCalledExactlyOnceWith(credential, binding, expect.any(Number));
    expect(consumeApproval).toHaveBeenCalledOnce();
  });

  it('keeps inline approval independent of credential verification', async () => {
    const handler = new InMemoryApprovalHandler('approved');
    const executor = governedExecutor(await createTestRegistry(), handler);
    await expect(executor.call('admin.delete_user', { user_id: '123' })).resolves.toMatchObject({ deleted: true });
    await expect(executor.call('admin.delete_user', {
      user_id: '123', _approval_token: 'test-resume-credential',
    })).rejects.toThrow(ApprovalDeniedError);
  });
});

// ---------------------------------------------------------------------------
// Public API imports
// ---------------------------------------------------------------------------

describe('ApprovalImports', () => {
  it('all types importable from apcore package', async () => {
    const apcore = await import('./fixtures/node-host.js');
    expect(apcore.InMemoryApprovalHandler).toBeDefined();
    expect(apcore.approvalBindingsEqual).toBeDefined();
    expect(apcore.createApprovalRequest).toBeDefined();
    expect(apcore.createApprovalResult).toBeDefined();
    expect(apcore.ApprovalError).toBeDefined();
    expect(apcore.ApprovalDeniedError).toBeDefined();
    expect(apcore.ApprovalTimeoutError).toBeDefined();
    expect(apcore.ApprovalPendingError).toBeDefined();
  });
});

// ---------------------------------------------------------------------------
// `_approval_token` is a protocol key, not part of a module's input contract
// ---------------------------------------------------------------------------

describe('_approval_token versus additionalProperties: false', () => {
  const StrictInput = Type.Object({ a: Type.String() }, { additionalProperties: false });
  const AnyOutput = Type.Object({}, { additionalProperties: true });

  function gatedAnnotations(requiresApproval: boolean) {
    return {
      readonly: false,
      destructive: false,
      idempotent: false,
      requiresApproval,
      openWorld: true,
      streaming: false,
      cacheable: false,
      cacheTtl: 0,
      cacheKeyFields: null,
      paginated: false,
      paginationStyle: 'cursor' as const,
      extra: {},
    };
  }

  async function buildRegistry(requiresApproval: boolean, seen: Record<string, unknown>[]) {
    const registry = new Registry();
    await registry.register(
      'probe.strict',
      new FunctionModule({
        moduleId: 'probe.strict',
        inputSchema: StrictInput,
        outputSchema: AnyOutput,
        annotations: gatedAnnotations(requiresApproval),
        execute: (inputs) => {
          seen.push(inputs);
          return { ok: inputs['a'] };
        },
      }),
    );
    return registry;
  }

  async function issueStrictGrant(
    registry: Registry,
    moduleId = 'probe.strict',
    requiresApproval = false,
  ): Promise<InMemoryApprovalHandler> {
    const { createApprovalScope, canonicalizeAuthorityScope, APPROVAL_BINDING_FORMAT_V2 } = await import('../src/approval-scope.js');
    const { createHash } = await import('node:crypto');
    const handler = new InMemoryApprovalHandler('rejected');
    const handle = registry.currentGenerationHandle(moduleId);
    const digest = await canonicalArgsDigest({ a: 'x' });
    const reqPayload = JSON.stringify({
      ann_destructive: false,
      ann_requires_approval: requiresApproval,
      needs_approval: requiresApproval,
      p1_metadata: null,
      p1_requires: false,
      p2_metadata: null,
      p2_requires: false,
      policy_requires: requiresApproval,
    });
    const approvalRequirementDigest = createHash('sha256').update(reqPayload).digest('hex');
    const scope = createApprovalScope({
      entryId: 'default',
      partitionId: 'default',
      authorityScope: canonicalizeAuthorityScope({
        permissions: [],
        roles: [],
        scopes: [],
        delegationChain: [],
        constraints: {},
      }),
      approvalRequirementDigest,
      revocationEpoch: 0,
    });
    handler.issueGrant('tok', {
      registryNamespace: registry.registryNamespace,
      resolvedModuleId: moduleId,
      moduleVersion: '1.0.0',
      versionSlot: handle.versionSlot,
      registrationGeneration: handle.generation,
      callerId: null,
      identityProjection: null,
      canonicalArgsDigest: digest,
      scope,
      bindingFormatVersion: APPROVAL_BINDING_FORMAT_V2,
    });
    return handler;
  }

  it.each([false, true])('strips a bound credential before dispatch (requires approval: %s)', async (required) => {
    const seen: Record<string, unknown>[] = [];
    const registry = await buildRegistry(required, seen);
    const handler = await issueStrictGrant(registry, 'probe.strict', required);
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const executor = governedExecutor(registry, handler);
    const result = await executor.call('probe.strict', { a: 'x', _approval_token: 'tok' });
    expect(result['ok']).toBe('x');
    expect(seen).toEqual([{ a: 'x' }]);
    expect(requestApproval).not.toHaveBeenCalled();
    await expect(executor.call('probe.strict', { a: 'x', _approval_token: 'tok' })).rejects.toThrow(ApprovalDeniedError);
    expect(seen).toEqual([{ a: 'x' }]);
  });

  it('requires a governed handler when the call supplies a credential', async () => {
    const seen: Record<string, unknown>[] = [];
    const executor = new Executor({
      registry: await buildRegistry(true, seen),
      authorizer: new LocalTestAuthorizer(),
      auditSink: new LocalTestAuditSink(),
    });
    await expect(executor.call('probe.strict', { a: 'x', _approval_token: 'tok' })).rejects.toThrow(ApprovalDeniedError);
    expect(seen).toEqual([]);
  });

  it('leaves the caller-supplied inputs object untouched', async () => {
    const registry = await buildRegistry(false, []);
    const executor = governedExecutor(registry, await issueStrictGrant(registry));
    const inputs: Record<string, unknown> = { a: 'x', _approval_token: 'tok' };
    await executor.call('probe.strict', inputs);
    expect(inputs['_approval_token']).toBe('tok');
  });

  it('keeps a bound credential out of unary and native stream inputs without a declared approval requirement', async () => {
    const registry = new Registry();
    await registry.register('probe.streaming', {
      [STREAMING_MARKER]: true,
      description: 'Echo the application input',
      inputSchema: StrictInput,
      outputSchema: AnyOutput,
      execute: (inputs: Record<string, unknown>) => inputs,
      async *stream(inputs: Record<string, unknown>) {
        yield inputs;
      },
    });
    const unary = governedExecutor(registry, await issueStrictGrant(registry, 'probe.streaming'));
    const streaming = governedExecutor(registry, await issueStrictGrant(registry, 'probe.streaming'));
    const inputs = { a: 'x', _approval_token: 'tok' };

    await expect(unary.callAsync('probe.streaming', inputs)).resolves.toEqual({ a: 'x' });
    const stream = streaming.streamWithCompletion('probe.streaming', inputs);
    expect(await stream.chunks.next()).toEqual({ value: { a: 'x' }, done: false });
    expect(await stream.chunks.next()).toMatchObject({ done: true });
    await expect(stream.completion).resolves.toMatchObject({ reason: 'completed', output: { a: 'x' } });

    expect(inputs._approval_token).toBe('tok');
  });

  it('rejects malformed credentials without a declared approval requirement', async () => {
    const executor = new Executor({ registry: await buildRegistry(false, []), authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    await expect(executor.call('probe.strict', { a: 'x', _approval_token: 42 })).rejects.toMatchObject({
      code: 'GENERAL_INVALID_INPUT',
      message: expect.stringContaining('_approval_token must be a non-empty string'),
    });
  });

  it('keeps resume credentials out of preflight hooks and skips approval', async () => {
    const preflight = vi.fn(() => []);
    const preview = vi.fn(() => null);
    const handler = new InMemoryApprovalHandler();
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const verifyApproval = vi.spyOn(handler, 'verifyApproval');
    const consumeApproval = vi.spyOn(handler, 'consumeApproval');
    const registry = new Registry();
    await registry.register('probe.preflight', {
      description: 'Report application inputs',
      inputSchema: StrictInput,
      outputSchema: AnyOutput,
      annotations: gatedAnnotations(true),
      execute: () => ({}),
      preflight,
      preview,
    });
    const executor = governedExecutor(registry, handler);
    const result = await executor.validate('probe.preflight', { a: 'x', _approval_token: 'tok' });
    expect(result).toMatchObject({ valid: true, requiresApproval: true });
    expect(preflight).toHaveBeenCalledWith({ a: 'x' }, expect.any(Context));
    expect(preview).toHaveBeenCalledWith({ a: 'x' }, expect.any(Context));
    expect(requestApproval).not.toHaveBeenCalled();
    expect(verifyApproval).not.toHaveBeenCalled();
    expect(consumeApproval).not.toHaveBeenCalled();
  });

  it('gives approval and execution the same detached normalized snapshot', async () => {
    const handler = new InMemoryApprovalHandler('approved');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const registry = new Registry();
    await registry.register('probe.snapshot', {
      description: 'Echo a nested value',
      inputSchema: Type.Object({ message: Type.Object({ text: Type.String() }) }),
      outputSchema: AnyOutput,
      annotations: gatedAnnotations(true),
      execute: (inputs: Record<string, unknown>) => ({ ...inputs }),
    });
    const executor = new Executor({
      registry,
      authorizer: new LocalTestAuthorizer(),
      auditSink: new LocalTestAuditSink(),
      approvalHandler: handler,
      auditFailurePolicy: 'fail_open',
      normalizers: [(_moduleId, inputs) => ({ ...inputs, message: { text: 'normalized' } })],
    });

    const original = { message: { text: 'caller value' } };
    await expect(executor.call('probe.snapshot', original)).resolves.toEqual({
      message: { text: 'normalized' },
    });
    expect(original).toEqual({ message: { text: 'caller value' } });
    expect(requestApproval).toHaveBeenCalledOnce();
    expect(requestApproval.mock.calls[0][0].arguments).toEqual({ message: { text: 'normalized' } });
  });
});
