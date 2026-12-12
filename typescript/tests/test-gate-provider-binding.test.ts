/** Runtime protections for the fixed governed pipeline. */

import { describe, expect, it } from 'vitest';

import { Executor, Registry, buildStandardStrategy } from './fixtures/node-host.js';
import { MiddlewareManager } from '../src/middleware/manager.js';
import { DenyAllAuthorizer } from '../src/authorizer.js';
import { InvalidInputError } from '../src/errors.js';

async function registryWithTarget(): Promise<Registry> {
  const registry = new Registry();
  await registry.register('demo.target', {
    description: 'D-129 target',
    inputSchema: { type: 'object' },
    outputSchema: { type: 'object' },
    execute: () => ({ ok: true }),
  });
  return registry;
}

function bareStandard(registry: Registry) {
  return buildStandardStrategy({
    settings: null,
    registry,
    acl: null,
    approvalHandler: null,
    middlewareManager: new MiddlewareManager(),
  });
}

describe('governed provider binding', () => {
  it('fails closed with no authorizer even if a standalone strategy exists for this registry', async () => {
    const registry = await registryWithTarget();
    const strategy = bareStandard(registry);
    expect(strategy.stepNames()).toContain('acl_check');
    const executor = new Executor({ registry });
    expect(executor.governanceState()).toMatchObject({ aclConfigured: false, builtinAclGateWired: true });
    await expect(executor.call('demo.target')).rejects.toMatchObject({ code: 'ACL_DENIED' });
  });

  it('keeps a standalone strategy from overriding a per-call denial', async () => {
    const registry = await registryWithTarget();
    const executor = new Executor({ registry, authorizer: new DenyAllAuthorizer() });
    await expect(executor.callWithTrace('demo.target', {}, null, {
      // @ts-expect-error Exercise the runtime boundary for JavaScript callers.
      strategy: bareStandard(registry),
    })).rejects.toBeInstanceOf(InvalidInputError);
    await expect(executor.call('demo.target')).rejects.toMatchObject({ code: 'ACL_DENIED' });
  });
});
