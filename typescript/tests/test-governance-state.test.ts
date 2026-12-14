import { describe, expect, it, vi } from 'vitest';
import { InMemoryApprovalHandler } from '../src/approval.js';
import { InMemoryAuditSink } from '../src/audit.js';
import { AllowAllAuthorizer, DenyAllAuthorizer } from '../src/authorizer.js';
import { Executor } from '../src/executor.js';
import { ExecutionPolicy } from '../src/policy.js';
import { Registry } from '../src/registry/registry.js';

const controlModule = 'system.control.fixture';

function register(registry: Registry, id: string, requiresApproval = false): void {
  registry.registerInternal(id, {
    description: 'Test system module',
    annotations: { requiresApproval },
    inputSchema: { type: 'object' },
    outputSchema: { type: 'object' },
    execute: () => ({}),
  });
}

describe('governanceState', () => {
  it('reports configured authorization and distinguishes explicit local trust from remote readiness', () => {
    const registry = new Registry();
    register(registry, controlModule);
    const local = new Executor({ registry, authorizer: new AllowAllAuthorizer() });
    const protectedExecutor = new Executor({ registry, authorizer: new DenyAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    for (const executor of [local, protectedExecutor]) {
      expect(executor.governanceState()).toMatchObject({
        aclConfigured: true, builtinAclGateWired: true, unprotectedControlSurface: false,
      });
    }
    expect(new Executor({ registry }).remoteGovernanceReady).toBe(false);
    expect(local.remoteGovernanceReady).toBe(false);
    expect(protectedExecutor.remoteGovernanceReady).toBe(true);
  });

  it('reports that an approval handler covers only control modules requiring approval', () => {
    const registry = new Registry();
    register(registry, controlModule, true);
    const handler = new InMemoryApprovalHandler('rejected');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const executor = new Executor({ registry, approvalHandler: handler });
    expect(executor.governanceState()).toMatchObject({
      approvalHandlerConfigured: true,
      builtinApprovalGateWired: true,
      allControlModulesRequireApproval: true,
      unprotectedControlSurface: false,
    });
    register(registry, 'system.control.review', false);
    expect(executor.governanceState()).toMatchObject({
      approvalHandlerConfigured: true,
      builtinApprovalGateWired: true,
      allControlModulesRequireApproval: false,
      unprotectedControlSurface: true,
    });
    expect(requestApproval).not.toHaveBeenCalled();
  });

  it('reports a control module without declared approval regardless of old strict settings', () => {
    const registry = new Registry();
    register(registry, controlModule);
    const policy = new ExecutionPolicy([], { strict: false });
    const state = new Executor({ registry, policy }).governanceState();
    expect(state.policyStrict).toBe(true);
    expect(state.allControlModulesRequireApproval).toBe(false);
    expect(state.unprotectedControlSurface).toBe(true);
  });

  it('reads live registrations without calling configured providers', () => {
    const registry = new Registry();
    const authorizer = new DenyAllAuthorizer();
    const authorize = vi.spyOn(authorizer, 'authorize');
    const executor = new Executor({ registry, authorizer });
    const before = executor.governanceState();
    expect(executor.governanceState()).toEqual(before);
    register(registry, controlModule, true);
    const after = executor.governanceState();
    expect(before.controlModulesRegistered).toBe(false);
    expect(after.controlModulesRegistered).toBe(true);
    expect(executor.governanceState()).toEqual(after);
    expect(authorize).not.toHaveBeenCalled();
  });

  it('returns boolean observations without exposing configured providers', () => {
    const state = new Executor({ registry: new Registry() }).governanceState();
    for (const [field, value] of Object.entries(state)) {
      expect(typeof value, field).toBe('boolean');
    }
  });
});
