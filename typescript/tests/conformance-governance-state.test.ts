/** Assert the shared governed state and startup report through the public executor. */

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it, vi } from 'vitest';

import { InMemoryGovernedApprovalHandler } from '../src/approval.js';
import { NoopAuditSink } from '../src/audit.js';
import { AllowAllAuthorizer, DenyAllAuthorizer } from '../src/authorizer.js';
import { Executor } from '../src/executor.js';
import { ExecutionPolicy } from '../src/policy.js';
import { Registry } from '../src/registry/registry.js';
import { findFixturesRoot } from './spec-repo.js';

function fixture(name: string): string {
  return readFileSync(join(findFixturesRoot(), name), 'utf8');
}

const stateFixture: {
  test_cases: {
    id: string;
    setup: {
      control_modules: { module_id: string; requires_approval: boolean }[];
      read_modules: boolean;
      authorizer_attached: boolean;
      approval_handler_attached: boolean;
    };
    expected: Record<string, boolean>;
  }[];
} = JSON.parse(fixture('governance_state.json'));

const startupFixture: {
  modules: { module_id: string; live_approval: boolean; declared_approval: boolean; discoverable: boolean }[];
  test_cases: {
    id: string;
    policy: Record<string, unknown>;
    expected: {
      ungated_modules: string[];
      approval_required: Record<string, boolean>;
      calls: Record<string, string>;
      dispatched_modules: string[];
    };
  }[];
} = JSON.parse(fixture('approval_startup_report.json'));

describe('conformance: governance_state.json', () => {
  it.each(stateFixture.test_cases)('$id', async ({ setup, expected }) => {
    const registry = new Registry();
    const execute = vi.fn(() => ({}));
    const modules = [...setup.control_modules];
    if (setup.read_modules) modules.push({ module_id: 'system.health.summary', requires_approval: false });
    for (const entry of modules) {
      await registry.registerInternal(entry.module_id, {
        description: 'Conformance control module',
        annotations: { requiresApproval: entry.requires_approval },
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        execute,
      });
    }
    const handler = new InMemoryGovernedApprovalHandler('rejected');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const executor = new Executor({
      registry,
      authorizer: setup.authorizer_attached ? new DenyAllAuthorizer() : null,
      governedApprovalHandler: setup.approval_handler_attached ? handler : null,
      auditSink: new NoopAuditSink(),
    });

    const state = executor.governanceState();
    for (const [field, value] of Object.entries(expected)) {
      const name = field.replace(/_([a-z])/g, (_, letter: string) => letter.toUpperCase());
      expect(state[name as keyof typeof state], field).toBe(value);
    }
    expect(executor.governanceState()).toEqual(state);
    expect(requestApproval).not.toHaveBeenCalled();
    expect(execute).not.toHaveBeenCalled();
  });
});

describe('conformance: approval_startup_report.json', () => {
  it.each(startupFixture.test_cases)('$id', async ({ policy, expected }) => {
    const registry = new Registry();
    const dispatched: string[] = [];
    for (const entry of startupFixture.modules) {
      await registry.register(entry.module_id, {
        description: 'Conformance approval module',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        annotations: { requiresApproval: entry.live_approval },
        execute() {
          dispatched.push(entry.module_id);
          return {};
        },
      }, null, {
        annotations: { requires_approval: entry.declared_approval, discoverable: entry.discoverable },
      });
    }
    const executor = new Executor({
      registry,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new NoopAuditSink(),
      policy: ExecutionPolicy.fromObject(policy),
    });

    expect(executor.ungatedApprovalModules()).toEqual(expected.ungated_modules);
    for (const [id, required] of Object.entries(expected.approval_required)) {
      await expect(executor.validate(id)).resolves.toMatchObject({ valid: true, requiresApproval: required });
    }
    for (const [id, outcome] of Object.entries(expected.calls)) {
      const call = executor.call(id);
      if (outcome === 'ok') await expect(call).resolves.toEqual({});
      else await expect(call).rejects.toMatchObject({ code: outcome });
    }
    expect(dispatched).toEqual(expected.dispatched_modules);
  });
});
