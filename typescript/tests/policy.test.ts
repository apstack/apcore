/**
 * Tests for the execution-time governance policy (apcore#76 RFC pilot).
 *
 * Covers PolicyRule validation, ExecutionPolicy.fromObject strict parsing,
 * resolve() precedence/specificity semantics, the approval-gate integration
 * (policy overrides, gateDestructive, and fail-closed admission),
 * and its audit records.
 *
 * Ported from apcore-python tests/test_policy.py.
 */

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { findFixturesRoot } from './spec-repo.js';
import { describe, expect, it } from 'vitest';
import { Type } from '@sinclair/typebox';

import { InMemoryApprovalHandler } from '../src/approval.js';
import { InMemoryAuditSink } from '../src/audit.js';
import { AllowAllAuthorizer, DenyAllAuthorizer } from '../src/authorizer.js';
import type { ApprovalRequest, ApprovalResult } from '../src/approval.js';
import { Context } from '../src/context.js';
import { ACLDeniedError, ApprovalDeniedError } from '../src/errors.js';
import { Executor } from '../src/executor.js';
import { createAnnotations } from '../src/module.js';
import type { ModuleAnnotations } from '../src/module.js';
import { ExecutionPolicy, PolicyRule } from '../src/policy.js';
import { Registry } from '../src/registry/registry.js';

// ---------------------------------------------------------------------------
// Test module implementations
// ---------------------------------------------------------------------------

const PermissiveInput = Type.Object({}, { additionalProperties: true });
const PermissiveOutput = Type.Object({}, { additionalProperties: true });

function makeModule(annotations: ModuleAnnotations, description = 'Policy test module'): Record<string, unknown> {
  return {
    inputSchema: PermissiveInput,
    outputSchema: PermissiveOutput,
    annotations,
    description,
    execute: (_inputs: Record<string, unknown>) => ({ status: 'executed' }),
  };
}

/** Handler that records requests and returns a fixed decision. */
class RecordingHandler extends InMemoryApprovalHandler {
  readonly requests: ApprovalRequest[] = [];

  override async requestApproval(request: ApprovalRequest): Promise<ApprovalResult> {
    this.requests.push(request);
    return super.requestApproval(request);
  }
}

function makeExecutor(options: Omit<ConstructorParameters<typeof Executor>[0], 'registry'> = {}): Executor {
  return Executor.fromRegistry(makeRegistry(), {
    authorizer: new AllowAllAuthorizer(),
    auditSink: new InMemoryAuditSink(),
    ...options,
  });
}

function makeRegistry(): Registry {
  const reg = new Registry();
  reg.register('orders.list_orders', makeModule(createAnnotations()));
  reg.register(
    'orders.delete_order',
    makeModule(createAnnotations({ destructive: true }), 'Destructive but ungated'),
  );
  reg.register(
    'admin.reset',
    makeModule(createAnnotations({ requiresApproval: true }), 'Gated operation'),
  );
  return reg;
}

// ---------------------------------------------------------------------------
// PolicyRule validation
// ---------------------------------------------------------------------------

describe('PolicyRule', () => {
  it('accepts a valid rule', () => {
    const rule = new PolicyRule('orders.*', { requiresApproval: true, reason: 'ops sign-off' });
    expect(rule.pattern).toBe('orders.*');
    expect(rule.requiresApproval).toBe(true);
    expect(rule.destructive).toBeNull();
  });

  it('rejects an empty pattern', () => {
    expect(() => new PolicyRule('')).toThrow(/pattern/);
  });

  it('rejects a non-string pattern', () => {
    expect(() => new PolicyRule(null as unknown as string)).toThrow(/pattern/);
  });

  it('rejects a non-boolean override', () => {
    expect(() => new PolicyRule('a.b', { requiresApproval: 'yes' as unknown as boolean })).toThrow(
      /requiresApproval/,
    );
    expect(() => new PolicyRule('a.b', { destructive: 1 as unknown as boolean })).toThrow(
      /destructive/,
    );
  });

  it('rejects a non-string reason', () => {
    expect(() => new PolicyRule('a.b', { reason: 42 as unknown as string })).toThrow(/reason/);
  });
});

// ---------------------------------------------------------------------------
// ExecutionPolicy.fromObject — strict parsing (fail loud on typos)
// ---------------------------------------------------------------------------

describe('ExecutionPolicy.fromObject', () => {
  it('parses a full document', () => {
    const policy = ExecutionPolicy.fromObject({
      gate_destructive: true,
      strict: true,
      rules: [
        { pattern: 'orders.delete_*', requires_approval: true, reason: 'sign-off' },
        { pattern: 'reports.*', destructive: false },
      ],
    });
    expect(policy.gateDestructive).toBe(true);
    expect(policy.strict).toBe(true);
    expect(policy.rules).toHaveLength(2);
    expect(policy.rules[0].pattern).toBe('orders.delete_*');
  });

  it('parses an empty document', () => {
    const policy = ExecutionPolicy.fromObject({});
    expect(policy.rules).toHaveLength(0);
    expect(policy.gateDestructive).toBe(true);
    expect(policy.strict).toBe(true);
  });

  it('rejects a non-mapping', () => {
    expect(() => ExecutionPolicy.fromObject(['not', 'a', 'dict'])).toThrow(/mapping/);
  });

  it('rejects an unknown policy key', () => {
    expect(() => ExecutionPolicy.fromObject({ gate_destructiv: true })).toThrow(/gate_destructiv/);
  });

  it('rejects rules that are not a list', () => {
    expect(() => ExecutionPolicy.fromObject({ rules: { pattern: 'a.b' } })).toThrow(/list/);
  });

  it('rejects a rule that is not a mapping', () => {
    expect(() => ExecutionPolicy.fromObject({ rules: ['a.b'] })).toThrow(/rule #0/);
  });

  it('rejects an unknown rule key', () => {
    expect(() =>
      ExecutionPolicy.fromObject({ rules: [{ pattern: 'a.b', require_approval: true }] }),
    ).toThrow(/require_approval/);
  });

  it('rejects a rule missing pattern', () => {
    expect(() => ExecutionPolicy.fromObject({ rules: [{ requires_approval: true }] })).toThrow(
      /pattern/,
    );
  });

  it('rejects a non-PolicyRule in the constructor', () => {
    expect(() => new ExecutionPolicy([{ pattern: 'a.b' } as unknown as PolicyRule])).toThrow(
      /PolicyRule/,
    );
  });
});

// ---------------------------------------------------------------------------
// ExecutionPolicy.resolve — precedence and specificity
// ---------------------------------------------------------------------------

describe('ExecutionPolicy.resolve', () => {
  it('passes annotations through when there are no rules', () => {
    const policy = new ExecutionPolicy();
    const decision = policy.resolve(
      'a.b',
      createAnnotations({ requiresApproval: true, destructive: true }),
    );
    expect(decision).toEqual({
      moduleId: 'a.b',
      requiresApproval: true,
      destructive: true,
      needsApproval: true,
      rule: null,
      overridden: false,
    });
  });

  it('supports dict annotations', () => {
    const decision = new ExecutionPolicy().resolve('a.b', { requires_approval: true });
    expect(decision.requiresApproval).toBe(true);
    expect(decision.needsApproval).toBe(true);
  });

  it('supports null annotations', () => {
    const decision = new ExecutionPolicy().resolve('a.b', null);
    expect(decision.needsApproval).toBe(false);
  });

  it('forces approval via a rule', () => {
    const policy = new ExecutionPolicy([
      new PolicyRule('orders.delete_*', { requiresApproval: true }),
    ]);
    const decision = policy.resolve('orders.delete_order', createAnnotations());
    expect(decision.requiresApproval).toBe(true);
    expect(decision.needsApproval).toBe(true);
    expect(decision.overridden).toBe(true);
    expect(decision.rule?.pattern).toBe('orders.delete_*');
  });

  it('exempts approval via a rule', () => {
    const policy = new ExecutionPolicy([new PolicyRule('batch.*', { requiresApproval: false })]);
    const decision = policy.resolve('batch.cleanup', createAnnotations({ requiresApproval: true }));
    expect(decision.requiresApproval).toBe(false);
    expect(decision.needsApproval).toBe(false);
    expect(decision.overridden).toBe(true);
  });

  it('does not override with null fields', () => {
    const policy = new ExecutionPolicy([new PolicyRule('a.*', { destructive: true })]);
    const decision = policy.resolve('a.b', createAnnotations({ requiresApproval: true }));
    expect(decision.requiresApproval).toBe(true); // untouched
    expect(decision.destructive).toBe(true); // overridden
    expect(decision.overridden).toBe(true);
  });

  it('ignores an unmatched rule', () => {
    const policy = new ExecutionPolicy([new PolicyRule('other.*', { requiresApproval: true })]);
    const decision = policy.resolve('a.b', createAnnotations());
    expect(decision.rule).toBeNull();
    expect(decision.needsApproval).toBe(false);
    expect(decision.overridden).toBe(false);
  });

  it('lets the most specific rule win', () => {
    const policy = new ExecutionPolicy([
      new PolicyRule('*', { requiresApproval: true }),
      new PolicyRule('orders.list_orders', { requiresApproval: false }),
    ]);
    expect(policy.resolve('orders.list_orders', createAnnotations()).needsApproval).toBe(false);
    expect(policy.resolve('orders.delete_order', createAnnotations()).needsApproval).toBe(true);
  });

  it('breaks a specificity tie toward the more restrictive rule', () => {
    const policy = new ExecutionPolicy([
      new PolicyRule('orders.*', { requiresApproval: false }),
      new PolicyRule('orders.*', { requiresApproval: true }),
    ]);
    expect(policy.resolve('orders.delete_order', createAnnotations()).needsApproval).toBe(true);
  });

  it('gates destructive modules when gateDestructive is set', () => {
    const policy = new ExecutionPolicy(null, { gateDestructive: true });
    const decision = policy.resolve(
      'orders.delete_order',
      createAnnotations({ destructive: true }),
    );
    expect(decision.requiresApproval).toBe(false);
    expect(decision.needsApproval).toBe(true);
  });

  it('gates destructive via a rule override + gateDestructive', () => {
    const policy = new ExecutionPolicy([new PolicyRule('orders.delete_*', { destructive: true })], {
      gateDestructive: true,
    });
    const decision = policy.resolve('orders.delete_order', createAnnotations());
    expect(decision.destructive).toBe(true);
    expect(decision.needsApproval).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// Approval gate integration (Executor end-to-end)
// ---------------------------------------------------------------------------

describe('Approval gate with policy', () => {
  it('policy forces approval — handler is consulted', async () => {
    const handler = new RecordingHandler('approved');
    const policy = new ExecutionPolicy([
      new PolicyRule('orders.delete_*', { requiresApproval: true, reason: 'sign-off' }),
    ]);
    const executor = makeExecutor({ approvalHandler: handler, policy });
    const result = await executor.call('orders.delete_order');
    expect(result['status']).toBe('executed');
    expect(handler.requests).toHaveLength(1);
    expect(handler.requests[0].moduleId).toBe('orders.delete_order');
  });

  it('policy forces approval — deny blocks', async () => {
    const policy = new ExecutionPolicy([
      new PolicyRule('orders.delete_*', { requiresApproval: true }),
    ]);
    const executor = makeExecutor({
      approvalHandler: new RecordingHandler('rejected'),
      policy,
    });
    await expect(executor.call('orders.delete_order')).rejects.toThrow(ApprovalDeniedError);
  });

  it('policy cannot waive a declared approval requirement', async () => {
    const handler = new RecordingHandler('rejected');
    const policy = new ExecutionPolicy([
      new PolicyRule('admin.reset', { requiresApproval: false }),
    ]);
    const executor = makeExecutor({ approvalHandler: handler, policy });
    await expect(executor.call('admin.reset')).rejects.toThrow(ApprovalDeniedError);
    expect(handler.requests).toHaveLength(1);
  });

  it('strict policy fails closed without a handler', async () => {
    const policy = new ExecutionPolicy(null, { strict: true });
    const executor = makeExecutor({ policy });
    await expect(executor.call('admin.reset')).rejects.toThrow(ApprovalDeniedError);
  });

  it('strict policy without gated modules still executes', async () => {
    const policy = new ExecutionPolicy(null, { strict: true });
    const executor = makeExecutor({ policy });
    const result = await executor.call('orders.list_orders');
    expect(result['status']).toBe('executed');
  });

  it('fails closed when strict is false and approval is required', async () => {
    const executor = makeExecutor({ policy: new ExecutionPolicy([], { strict: false }) });
    await expect(executor.call('admin.reset')).rejects.toThrow(ApprovalDeniedError);
  });

  it('allows a destructive module when policy disables implicit destructive gating', async () => {
    const handler = new RecordingHandler('rejected');
    const executor = makeExecutor({
      approvalHandler: handler,
      policy: new ExecutionPolicy([], { gateDestructive: false }),
    });
    await expect(executor.call('orders.delete_order')).resolves.toEqual({ status: 'executed' });
    expect(handler.requests).toHaveLength(0);
  });

  it('gateDestructive covers a destructive module', async () => {
    const handler = new RecordingHandler('approved');
    const policy = new ExecutionPolicy(null, { gateDestructive: true });
    const executor = makeExecutor({ approvalHandler: handler, policy });
    const result = await executor.call('orders.delete_order');
    expect(result['status']).toBe('executed');
    expect(handler.requests).toHaveLength(1);
  });

  it('set policy at runtime', async () => {
    const executor = makeExecutor({
      approvalHandler: new RecordingHandler('rejected'),
      policy: new ExecutionPolicy([], { gateDestructive: false }),
    });
    expect((await executor.call('orders.delete_order'))['status']).toBe('executed');

    executor.setPolicy(
      new ExecutionPolicy([new PolicyRule('orders.delete_*', { requiresApproval: true })]),
    );
    await expect(executor.call('orders.delete_order')).rejects.toThrow(ApprovalDeniedError);

    executor.setPolicy(null);
    await expect(executor.call('orders.delete_order')).rejects.toThrow(ApprovalDeniedError);
  });

  it('policy-gated request upholds the annotations contract', async () => {
    const handler = new RecordingHandler('approved');
    const policy = new ExecutionPolicy([
      new PolicyRule('orders.delete_*', { requiresApproval: true }),
    ]);
    const executor = makeExecutor({ approvalHandler: handler, policy });
    await executor.call('orders.delete_order');
    expect(handler.requests).toHaveLength(1);
    const annotations = handler.requests[0].annotations;
    expect(annotations.requiresApproval).toBe(true); // effective, not the raw false
    expect(annotations.destructive).toBe(true); // module's own value untouched
  });

  it('gateDestructive request upholds the annotations contract', async () => {
    const handler = new RecordingHandler('approved');
    const executor = makeExecutor({
      approvalHandler: handler,
      policy: new ExecutionPolicy(null, { gateDestructive: true }),
    });
    await executor.call('orders.delete_order');
    expect(handler.requests).toHaveLength(1);
    expect(handler.requests[0].annotations.requiresApproval).toBe(true);
    expect(handler.requests[0].annotations.destructive).toBe(true);
  });

  it('policy destructive override requires approval without rewriting the module annotation', async () => {
    const handler = new RecordingHandler('approved');
    const policy = new ExecutionPolicy([new PolicyRule('admin.reset', { destructive: true })]);
    const executor = makeExecutor({ approvalHandler: handler, policy });
    await executor.call('admin.reset');
    expect(handler.requests).toHaveLength(1);
    expect(handler.requests[0].annotations.requiresApproval).toBe(true);
    expect(handler.requests[0].annotations.destructive).toBe(false);
  });

  it('fromRegistry accepts a policy', async () => {
    const policy = new ExecutionPolicy([new PolicyRule('orders.list_orders', { requiresApproval: true })]);
    const handler = new RecordingHandler('rejected');
    const executor = Executor.fromRegistry(makeRegistry(), {
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: handler,
      policy,
    });
    await expect(executor.call('orders.list_orders')).rejects.toThrow(ApprovalDeniedError);
    expect(handler.requests).toHaveLength(1);
  });
});

describe('Governance audit', () => {
  it('records approval before and after dispatch', async () => {
    const auditSink = new InMemoryAuditSink();
    const executor = makeExecutor({ auditSink, approvalHandler: new RecordingHandler('approved') });
    await executor.call('admin.reset');
    expect(auditSink.records).toEqual([
      expect.objectContaining({ phase: 'intent', moduleId: 'admin.reset', approvalStatus: 'approved' }),
      expect.objectContaining({
        phase: 'outcome', moduleId: 'admin.reset', approvalStatus: 'approved', outcome: 'ok',
        traceId: auditSink.records[0].traceId, approvalCorrelationId: expect.any(String),
      }),
    ]);
  });

  it.each(['rejected', 'missing'] as const)('records a %s approval before failing closed', async (mode) => {
    const auditSink = new InMemoryAuditSink();
    const executor = makeExecutor({
      auditSink,
      ...(mode === 'rejected' && { approvalHandler: new RecordingHandler('rejected') }),
    });
    await expect(executor.call('admin.reset')).rejects.toThrow(ApprovalDeniedError);
    expect(auditSink.records).toEqual([expect.objectContaining({
      phase: 'outcome', approvalStatus: 'rejected', errorCode: 'APPROVAL_DENIED', executionState: 'not_executed',
    })]);
  });

  it('records approval only when required by policy', async () => {
    const auditSink = new InMemoryAuditSink();
    const executor = makeExecutor({
      auditSink,
      approvalHandler: new RecordingHandler('approved'),
      policy: new ExecutionPolicy([new PolicyRule('orders.delete_*', { requiresApproval: true })], { gateDestructive: false }),
    });
    await executor.call('orders.list_orders');
    await executor.call('orders.delete_order');
    expect(auditSink.records.filter((record) => record.phase === 'outcome')).toEqual([
      expect.objectContaining({ moduleId: 'orders.list_orders', approvalStatus: 'not_required', approvalCorrelationId: null }),
      expect.objectContaining({ moduleId: 'orders.delete_order', approvalStatus: 'approved', approvalCorrelationId: expect.any(String) }),
    ]);
  });

  it('records an authorization denial without reserving dispatch', async () => {
    const auditSink = new InMemoryAuditSink();
    const executor = makeExecutor({ auditSink, authorizer: new DenyAllAuthorizer() });
    await expect(executor.call('orders.list_orders')).rejects.toThrow(ACLDeniedError);
    expect(auditSink.records).toEqual([expect.objectContaining({
      phase: 'outcome', authPhase: 'pre_execute', authVerdict: 'deny', moduleId: 'orders.list_orders',
      traceId: expect.any(String), outcome: 'denied', executionState: 'not_executed', errorCode: 'ACL_DENIED',
    })]);
  });
});

describe('validate() with policy', () => {
  it('reports policy-forced approval', async () => {
    const policy = new ExecutionPolicy([
      new PolicyRule('orders.delete_*', { requiresApproval: true }),
    ]);
    const executor = makeExecutor({ policy });
    const preflight = await executor.validate('orders.delete_order', {});
    expect(preflight.requiresApproval).toBe(true);
  });

  it('reports gateDestructive', async () => {
    const executor = makeExecutor({
      policy: new ExecutionPolicy(null, { gateDestructive: true }),
    });
    const preflight = await executor.validate('orders.delete_order', {});
    expect(preflight.requiresApproval).toBe(true);
  });

  it('reports the module approval requirement when policy does not require approval', async () => {
    const policy = new ExecutionPolicy([
      new PolicyRule('admin.reset', { requiresApproval: false }),
    ]);
    const executor = makeExecutor({ policy });
    const preflight = await executor.validate('admin.reset', {});
    expect(preflight.requiresApproval).toBe(true);
  });

  it('is unchanged without a policy', async () => {
    const executor = makeExecutor();
    expect((await executor.validate('admin.reset', {})).requiresApproval).toBe(true);
    expect((await executor.validate('orders.list_orders', {})).requiresApproval).toBe(false);
  });
});


describe('execution policy flags conformance', () => {
  const fixture = JSON.parse(readFileSync(join(findFixturesRoot(), 'execution_policy_flags.json'), 'utf8')) as {
    test_cases: {
      id: string;
      input: { gate_destructive?: boolean; strict?: boolean };
      expected: { rejected?: boolean; gate_destructive?: boolean; strict?: boolean };
    }[];
  };

  it.each(fixture.test_cases)('$id', ({ input, expected }) => {
    for (const load of [
      () => ExecutionPolicy.fromObject(input),
      () => new ExecutionPolicy(null, { gateDestructive: input.gate_destructive, strict: input.strict }),
    ]) {
      if (expected.rejected) expect(load).toThrow();
      else {
        const policy = load();
        expect(policy.gateDestructive).toBe(expected.gate_destructive);
        expect(policy.strict).toBe(expected.strict);
      }
    }
  });
});
