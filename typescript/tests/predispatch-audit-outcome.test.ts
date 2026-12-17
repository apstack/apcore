import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  CallbackAuthorizer, CancelToken, Context, Executor, FakeClock, Registry,
} from '../src/index.js';
import { type AuditRecord, NoopAuditSink } from '../src/audit.js';
import { StaticAllowlistAuthorizer } from '../src/authorizer.js';
import { findFixturesRoot } from './spec-repo.js';

interface Case {
  id: string;
  audit_disabled?: boolean;
  cancel_before?: boolean;
  invalid_module?: boolean;
  intent_ack?: boolean;
  disable_on_intent?: boolean;
  expire_in_authorizer?: boolean;
  deny_rule_id?: string;
  expected: {
    error_code: string; phases: string[]; execution_state: string; audit_id_present: boolean;
    auth_verdict?: string; auth_rule_id?: string | null;
  };
}

const fixture = JSON.parse(
  readFileSync(join(findFixturesRoot(), 'predispatch_audit_outcome.json'), 'utf8'),
) as { test_cases: Case[] };

describe('pre-dispatch audit outcomes', () => {
  it.each(fixture.test_cases)('$id', async (testCase) => {
    const token = new CancelToken();
    const clock = new FakeClock(0);
    const records: AuditRecord[] = [];
    const registry = new Registry();
    await registry.register('demo.predispatch', {
      description: 'Pre-dispatch audit probe',
      inputSchema: { type: 'object' }, outputSchema: { type: 'object' },
      execute: () => { throw new Error('unexpected dispatch'); },
    });
    if (testCase.cancel_before) token.cancel();
    const executor = new Executor({
      registry,
      clock,
      settings: { globalTimeoutMs: 10 },
      auditDisabled: testCase.audit_disabled,
      authorizer: new CallbackAuthorizer((request) => {
        if (testCase.expire_in_authorizer && request.phase === 'pre_execute') clock.advance(10);
        if (testCase.deny_rule_id !== undefined) return { verdict: 'deny', ruleId: testCase.deny_rule_id };
        return { verdict: 'allow' };
      }),
      auditSink: {
        record(record) {
          records.push(record);
          if (record.phase === 'intent' && testCase.disable_on_intent) registry.disable('demo.predispatch');
          if (record.phase === 'outcome' && testCase.disable_on_intent) {
            expect(record.approvalStatus).toBe('not_required');
          }
          if (record.phase === 'intent' && testCase.intent_ack !== undefined) {
            token.cancel();
            return { acknowledged: testCase.intent_ack, recordId: record.auditId };
          }
          return { acknowledged: true, recordId: record.auditId };
        },
      },
    });
    const outcome = await executor.invoke(
      testCase.invalid_module ? '' : 'demo.predispatch', {}, Context.create(null, null, token),
    );
    const expected = testCase.expected;
    expect(outcome.error?.code).toBe(expected.error_code);
    expect(records.map((record) => record.phase)).toEqual(expected.phases);
    if ('auth_verdict' in expected) expect(records.at(-1)?.authVerdict).toBe(expected.auth_verdict);
    if ('auth_rule_id' in expected) expect(records.at(-1)?.authRuleId).toBe(expected.auth_rule_id);
    expect(outcome.executionState).toBe(expected.execution_state);
    expect(typeof outcome.auditId === 'string' && outcome.auditId.startsWith('aud-')).toBe(expected.audit_id_present);
  });
});


it('rejects a direct executor configured with a discarding sink', () => {
  expect(() => new Executor({ registry: new Registry(), auditSink: new NoopAuditSink() }))
    .toThrow(expect.objectContaining({ code: 'CONFIG_INVALID' }));
});

it('retains the explicit caller in discovery and dispatch', async () => {
  const registry = new Registry();
  await registry.register('demo.caller', {
    description: 'Caller frame probe',
    inputSchema: { type: 'object' }, outputSchema: { type: 'object' },
    execute: () => ({ ok: true }),
  });
  const authorizer = new StaticAllowlistAuthorizer([['fixture.host', 'demo.caller']]);
  const executor = new Executor({ registry, authorizer, auditDisabled: true });
  const context = new Context(Context.create().traceId, 'fixture.host');
  expect(executor.listCallable(context).items.map(({ moduleId }) => moduleId)).toContain('demo.caller');
  await expect(executor.call('demo.caller', {}, context)).resolves.toEqual({ ok: true });
});

it('governance state accounts for the default destructive gate', async () => {
  const registry = new Registry();
  await registry.registerInternal('system.control.fixture', {
    description: 'Control policy probe',
    annotations: { destructive: true },
    inputSchema: { type: 'object' }, outputSchema: { type: 'object' }, execute: () => ({}),
  });
  const executor = new Executor({ registry, auditDisabled: true, localZeroConfig: true });
  expect(executor.governanceState().allControlModulesRequireApproval).toBe(true);
  await expect(executor.validate('system.control.fixture', {})).resolves.toMatchObject({ requiresApproval: true });
});
