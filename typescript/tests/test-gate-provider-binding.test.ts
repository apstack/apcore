/** Runtime protections for the fixed governed pipeline. */

import { describe, expect, it } from 'vitest';

import { Executor, Registry } from './fixtures/node-host.js';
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

describe('governed provider binding', () => {
  it('fails closed with no authorizer in the fixed governed pipeline', async () => {
    const registry = await registryWithTarget();
    const executor = new Executor({ registry });
    expect(executor.governanceState()).toMatchObject({ aclConfigured: false, builtinAclGateWired: true });
    await expect(executor.call('demo.target')).rejects.toMatchObject({ code: 'ACL_DENIED' });
  });

  it('rejects any per-call strategy override against a denied authorizer', async () => {
    const registry = await registryWithTarget();
    const executor = new Executor({ registry, authorizer: new DenyAllAuthorizer() });
    await expect(executor.callWithTrace('demo.target', {}, null, {
      // @ts-expect-error Exercise the runtime boundary for JavaScript callers.
      strategy: { name: 'custom', steps: [] },
    })).rejects.toBeInstanceOf(InvalidInputError);
    await expect(executor.call('demo.target')).rejects.toMatchObject({ code: 'ACL_DENIED' });
  });
});
