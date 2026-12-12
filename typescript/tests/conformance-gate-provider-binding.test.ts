/** Drive provider binding through real calls on the governed executor. */

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

import { InMemoryGovernedApprovalHandler } from '../src/approval.js';
import { NoopAuditSink } from '../src/audit.js';
import { AllowAllAuthorizer, DenyAllAuthorizer } from '../src/authorizer.js';
import { Executor } from '../src/executor.js';
import { Registry } from '../src/registry/registry.js';
import { findFixturesRoot } from './spec-repo.js';

interface Case {
  id: string;
  setup: {
    authorizer: 'allow_all' | 'deny_all' | null;
    requires_approval: boolean;
    approval_decision: 'approved' | 'rejected' | null;
  };
  expected: { call: string; dispatches: number; governance: Record<string, boolean> };
}

const fixture: { test_cases: Case[] } = JSON.parse(
  readFileSync(join(findFixturesRoot(), 'gate_provider_binding.json'), 'utf8'),
);
const moduleId = 'demo.target';

describe('conformance: gate_provider_binding.json', () => {
  it.each(fixture.test_cases)('$id', async ({ setup, expected }) => {
    const registry = new Registry();
    let dispatches = 0;
    await registry.register(moduleId, {
      description: 'Conformance target for explicit provider binding',
      annotations: { requiresApproval: setup.requires_approval },
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute() {
        dispatches++;
        return { ok: true };
      },
    });

    const authorizers = {
      allow_all: () => new AllowAllAuthorizer(),
      deny_all: () => new DenyAllAuthorizer(),
    };
    const executor = new Executor({
      registry,
      authorizer: setup.authorizer === null ? null : authorizers[setup.authorizer](),
      governedApprovalHandler: setup.approval_decision === null
        ? null : new InMemoryGovernedApprovalHandler(setup.approval_decision),
      auditSink: new NoopAuditSink(),
    });

    const call = executor.call(moduleId);
    if (expected.call === 'ok') {
      await expect(call).resolves.toEqual({ ok: true });
    } else {
      await expect(call).rejects.toMatchObject({ code: expected.call });
    }
    expect(dispatches).toBe(expected.dispatches);
    const state = executor.governanceState();
    for (const [field, value] of Object.entries(expected.governance)) {
      const name = field.replace(/_([a-z])/g, (_, letter: string) => letter.toUpperCase());
      expect(state[name as keyof typeof state], field).toBe(value);
    }
  });

  it('keeps authorizers isolated when executors share a registry', async () => {
    const registry = new Registry();
    await registry.register(moduleId, {
      description: 'Shared registry target',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({ ok: true }),
    });
    const auditSink = new NoopAuditSink();
    const denying = new Executor({ registry, auditSink, authorizer: new DenyAllAuthorizer() });
    const allowing = new Executor({ registry, auditSink, authorizer: new AllowAllAuthorizer() });
    await expect(denying.call(moduleId)).rejects.toMatchObject({ code: 'ACL_DENIED' });
    await expect(allowing.call(moduleId)).resolves.toEqual({ ok: true });
    await expect(denying.callWithTrace(moduleId)).rejects.toMatchObject({ code: 'ACL_DENIED' });
  });
});
