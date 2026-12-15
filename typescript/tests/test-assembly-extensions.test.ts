import { testAccessProvider } from './access-provider.js';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, expect, it, vi } from 'vitest';

import { APCore as CoreAPCore, Registry as CoreRegistry } from '../src/core.js';
import { APCore as FullAPCore } from './fixtures/node-host.js';
import { TestConfig as Config } from './fixtures/settings-input.js';
import { createNodeLifecyclePlugin } from './fixtures/node-lifecycle.js';
import type { LifecycleOperation } from '../src/lifecycle.js';
import { uuidV4 } from '../src/utils/uuid.js';

const moduleSource = `export default {
  description: 'Return a sample greeting',
  inputSchema: { type: 'object' },
  outputSchema: { type: 'object' },
  execute: () => ({ message: 'hello' }),
};`;

describe('instance-scoped assembly extensions', () => {
  it('requires an ACL discovery plugin only for an explicitly configured ACL path', () => {
    expect(() => new FullAPCore({ config: new Config() })).not.toThrow();
    expect(() => new FullAPCore({ config: new Config({ acl: { root: 'acl' } }) })).toThrow(/ACL discovery plugin/);
  });

  it('installs the configured provider only on an executor built by the client', async () => {
    const config = new Config({ acl: { root: 'host-policy' } });
    const plugins = [{ discoverAcl: () => testAccessProvider('deny') }];
    const client = new FullAPCore({ config, plugins });
    const prebuilt = new FullAPCore().executor;
    const injected = new FullAPCore({ executor: prebuilt, config, plugins });
    expect(injected.executor).toBe(prebuilt);
    const module = {
      description: 'Return a sample result',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({ ok: true }),
    };
    await client.register('greeting.hello', module);
    await injected.register('greeting.hello', module);
    await expect(client.call('greeting.hello', {})).rejects.toMatchObject({ code: 'ACL_DENIED' });
    await expect(injected.call('greeting.hello', {})).resolves.toEqual({ ok: true });
  });
  it('rejects waiting on the same shutdown after an async callback suspends', async () => {
    const lifecycle = createNodeLifecyclePlugin();
    const first = new FullAPCore({ plugins: [lifecycle] });
    const second = new FullAPCore({ plugins: [lifecycle] });
    expect(first.registry.lifecycleCallbacks).not.toBe(second.registry.lifecycleCallbacks);
    let shutdown: LifecycleOperation;
    let inside: unknown;
    await first.register('letter.send', {
      description: 'Return a sample result',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({}),
      async onUnload(): Promise<void> {
        await Promise.resolve();
        inside = await shutdown.wait(100).catch(error => error);
      },
    });
    shutdown = first.startShutdown();
    await expect(shutdown.wait(500)).resolves.toMatchObject({ status: 'completed' });
    expect(inside).toMatchObject({ message: 'A lifecycle callback cannot wait for its own operation' });
  });

  it('keeps an in-memory core isolated alongside the full profile', async () => {
    const root = await mkdtemp(join(tmpdir(), 'apcore-runtime-profiles-'));
    try {
      await writeFile(join(root, 'greeter.js'), moduleSource);
      const config = new Config({ extensions: { root } });
      const full = new FullAPCore({ config });
      const slim = new CoreAPCore();
      expect(slim.registry).toBeInstanceOf(CoreRegistry);
      await expect(full.discover()).resolves.toBe(1);
      expect(slim.executor.governanceState().aclConfigured).toBe(false);
      await expect(full.call('greeter', {})).resolves.toEqual({ message: 'hello' });
      expect(slim).not.toHaveProperty('discover');
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  it('generates an RFC 9562 UUID with Web Crypto entropy before randomUUID support', () => {
    vi.stubGlobal('crypto', {
      getRandomValues: (bytes: Uint8Array) => bytes.fill(0x56),
    });
    try {
      expect(uuidV4()).toBe('56565656-5656-4656-9656-565656565656');
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
