/**
 * Unit tests for approval data types, error classes, and built-in handlers.
 */

import { describe, expect, it } from 'vitest';
import {
  InMemoryApprovalHandler,
  createApprovalRequest,
  createApprovalResult,
} from '../src/approval.js';
import type { ApprovalBinding, ApprovalHandler, ApprovalRequest, ApprovalResult } from '../src/approval.js';
import { canonicalizeAuthorityScope, createApprovalScope } from '../src/approval-scope.js';
import { Context } from '../src/context.js';
import {
  ApprovalDeniedError,
  ApprovalError,
  ApprovalPendingError,
  ApprovalTimeoutError,
  ErrorCodes,
} from '../src/errors.js';
import type { ModuleAnnotations } from '../src/module.js';

// ---------------------------------------------------------------------------
// ApprovalRequest
// ---------------------------------------------------------------------------

describe('ApprovalRequest', () => {
  it('carries all fields', () => {
    const ctx = Context.create();
    const ann: ModuleAnnotations = {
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
      paginationStyle: 'cursor', extra: {},
    };
    const req = createApprovalRequest({
      moduleId: 'test.module',
      callerId: 'test.caller',
      action: 'test.module',
      arguments: { key: 'value' },
      context: ctx,
      annotations: ann,
      description: 'Test module',
      tags: ['admin'],
    });
    expect(req.moduleId).toBe('test.module');
    expect(req.callerId).toBe('test.caller');
    expect(req.action).toBe('test.module');
    expect(req.arguments).toEqual({ key: 'value' });
    expect(req.context).toBe(ctx);
    expect(req.annotations).toBe(ann);
    expect(req.description).toBe('Test module');
    expect(req.tags).toEqual(['admin']);
  });

  it('has correct defaults', () => {
    const ctx = Context.create();
    const ann: ModuleAnnotations = {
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
      paginationStyle: 'cursor', extra: {},
    };
    const req = createApprovalRequest({
      moduleId: 'm',
      arguments: {},
      context: ctx,
      annotations: ann,
    });
    expect(req.description).toBeNull();
    expect(req.tags).toEqual([]);
    // D-03: an omitted callerId defaults to null (a top-level call) and an
    // omitted action defaults to moduleId, the populating rule BuiltinApprovalGate
    // uses (`action = module_id`) — so a caller predating both fields still
    // gets the right value rather than an empty one.
    expect(req.callerId).toBeNull();
    expect(req.action).toBe('m');
  });

  it('is frozen', () => {
    const ctx = Context.create();
    const ann: ModuleAnnotations = {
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
      paginationStyle: 'cursor', extra: {},
    };
    const req = createApprovalRequest({
      moduleId: 'm',
      arguments: {},
      context: ctx,
      annotations: ann,
    });
    expect(() => {
      (req as unknown as Record<string, unknown>)['moduleId'] = 'other';
    }).toThrow();
  });
});

// ---------------------------------------------------------------------------
// ApprovalResult
// ---------------------------------------------------------------------------

describe('ApprovalResult', () => {
  it('creates approved result', () => {
    const result = createApprovalResult({ status: 'approved', approvedBy: 'admin' });
    expect(result.status).toBe('approved');
    expect(result.approvedBy).toBe('admin');
    expect(result.reason).toBeNull();
    expect(result.approvalId).toBeNull();
    expect(result.metadata).toBeNull();
  });

  it('creates rejected result with reason', () => {
    const result = createApprovalResult({ status: 'rejected', reason: 'Not authorized' });
    expect(result.status).toBe('rejected');
    expect(result.reason).toBe('Not authorized');
  });

  it('creates pending result with id', () => {
    const result = createApprovalResult({ status: 'pending', approvalId: 'tok-123' });
    expect(result.status).toBe('pending');
    expect(result.approvalId).toBe('tok-123');
  });

  it('is frozen', () => {
    const result = createApprovalResult({ status: 'approved' });
    expect(() => {
      (result as unknown as Record<string, unknown>)['status'] = 'rejected';
    }).toThrow();
  });
});

// ---------------------------------------------------------------------------
// Error classes
// ---------------------------------------------------------------------------

describe('ApprovalErrors', () => {
  it('creates ApprovalDeniedError with correct code and message', () => {
    const result = createApprovalResult({ status: 'rejected', reason: 'Policy violation' });
    const err = new ApprovalDeniedError(result, 'test.mod');
    expect(err.code).toBe('APPROVAL_DENIED');
    expect(err.message).toContain('test.mod');
    expect(err.message).toContain('Policy violation');
    expect(err.result).toBe(result);
    expect(err.moduleId).toBe('test.mod');
    expect(err).toBeInstanceOf(ApprovalError);
  });

  it('creates ApprovalTimeoutError', () => {
    const result = createApprovalResult({ status: 'timeout' });
    const err = new ApprovalTimeoutError(result, 'test.mod');
    expect(err.code).toBe('APPROVAL_TIMEOUT');
    expect(err.message).toContain('test.mod');
    expect(err.result).toBe(result);
  });

  it('creates ApprovalPendingError with approvalId', () => {
    const result = createApprovalResult({ status: 'pending', approvalId: 'abc-123' });
    const err = new ApprovalPendingError(result, 'test.mod');
    expect(err.code).toBe('APPROVAL_PENDING');
    expect(err.approvalId).toBe('abc-123');
    expect(err.result).toBe(result);
  });

  it('has correct error codes', () => {
    expect(ErrorCodes.APPROVAL_DENIED).toBe('APPROVAL_DENIED');
    expect(ErrorCodes.APPROVAL_TIMEOUT).toBe('APPROVAL_TIMEOUT');
    expect(ErrorCodes.APPROVAL_PENDING).toBe('APPROVAL_PENDING');
  });

  it('inherits from ModuleError via ApprovalError', () => {
    const result = createApprovalResult({ status: 'rejected' });
    const err = new ApprovalDeniedError(result);
    expect(err).toBeInstanceOf(ApprovalError);
    expect(err.timestamp).toBeDefined();
    expect(err.code).toBeDefined();
  });

  it('reason property returns result reason', () => {
    const result = createApprovalResult({ status: 'rejected', reason: 'Policy violation' });
    const err = new ApprovalDeniedError(result, 'test.mod');
    expect(err.reason).toBe('Policy violation');
  });

  it('reason property returns null when no reason', () => {
    const result = createApprovalResult({ status: 'timeout' });
    const err = new ApprovalTimeoutError(result, 'test.mod');
    expect(err.reason).toBeNull();
  });

  it('reason property works on pending error', () => {
    const result = createApprovalResult({ status: 'pending', reason: 'Awaiting manager', approvalId: 'tok-1' });
    const err = new ApprovalPendingError(result, 'test.mod');
    expect(err.reason).toBe('Awaiting manager');
  });
});

// ---------------------------------------------------------------------------
// Built-in handlers
// ---------------------------------------------------------------------------

describe('InMemoryApprovalHandler', () => {
  const sampleBinding: ApprovalBinding = {
    registryNamespace: 'default',
    resolvedModuleId: 'test.mod',
    moduleVersion: '1.0.0',
    versionSlot: 'default',
    registrationGeneration: 1,
    callerId: null,
    identityProjection: null,
    canonicalArgsDigest: 'abc123',
    scope: createApprovalScope({
      entryId: 'default',
      partitionId: 'default',
      authorityScope: canonicalizeAuthorityScope({}),
      approvalRequirementDigest: 'test-policy',
    }),
  };

  it('rejects by default on requestApproval', async () => {
    const handler = new InMemoryApprovalHandler();
    const ctx = Context.create();
    const request = createApprovalRequest({
      moduleId: 'test.mod',
      arguments: {},
      context: ctx,
      annotations: { readonly: false, destructive: false, idempotent: false, requiresApproval: true, openWorld: true, streaming: false, cacheable: false, cacheTtl: 0, cacheKeyFields: null, paginated: false, paginationStyle: 'cursor' as const, extra: {} },
    });
    const result = await handler.requestApproval(request);
    expect(result.status).toBe('rejected');
    expect(result.reason).toContain('rejected');
  });

  it('approves when configured with approved default decision', async () => {
    const handler = new InMemoryApprovalHandler('approved');
    const ctx = Context.create();
    const request = createApprovalRequest({
      moduleId: 'test.mod',
      arguments: {},
      context: ctx,
      annotations: { readonly: false, destructive: false, idempotent: false, requiresApproval: true, openWorld: true, streaming: false, cacheable: false, cacheTtl: 0, cacheKeyFields: null, paginated: false, paginationStyle: 'cursor' as const, extra: {} },
    });
    const result = await handler.requestApproval(request);
    expect(result.status).toBe('approved');
    expect(result.approvedBy).toBe('in-memory');
  });

  it('issues, verifies, and consumes single-use grants', async () => {
    const handler = new InMemoryApprovalHandler('rejected');
    handler.issueGrant('cred-1', sampleBinding, { status: 'approved', expiresAtMs: 5000 });

    const verified = await handler.verifyApproval('cred-1', sampleBinding, 1000);
    expect(verified.valid).toBe(true);
    expect(verified.status).toBe('approved');

    const consumed = await handler.consumeApproval('cred-1', sampleBinding, 1000);
    expect(consumed.consumed).toBe(true);
    expect(consumed.status).toBe('consumed');

    const replay = await handler.consumeApproval('cred-1', sampleBinding, 1000);
    expect(replay.consumed).toBe(false);
    expect(replay.status).toBe('already_consumed');
  });

  it('rejects unknown, expired, or mismatched grants', async () => {
    const handler = new InMemoryApprovalHandler('rejected');
    expect((await handler.verifyApproval('missing', sampleBinding, 1000)).valid).toBe(false);

    handler.issueGrant('cred-exp', sampleBinding, { status: 'approved', expiresAtMs: 1000 });
    expect((await handler.verifyApproval('cred-exp', sampleBinding, 1000)).status).toBe('expired');

    handler.issueGrant('cred-ok', sampleBinding, { status: 'approved' });
    const otherBinding = { ...sampleBinding, resolvedModuleId: 'other.mod' };
    expect((await handler.verifyApproval('cred-ok', otherBinding, 1000)).valid).toBe(false);
  });

  it('satisfies unified 3-method ApprovalHandler interface', () => {
    const handler: ApprovalHandler = new InMemoryApprovalHandler();
    expect(typeof handler.requestApproval).toBe('function');
    expect(typeof handler.verifyApproval).toBe('function');
    expect(typeof handler.consumeApproval).toBe('function');
  });
});
