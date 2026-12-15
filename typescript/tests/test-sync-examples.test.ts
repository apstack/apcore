/** Cross-language sync regressions for in-memory examples. */
import { describe, it, expect } from 'vitest';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { DEFAULT_ANNOTATIONS } from '../src/module.js';

const REPO_ROOT = resolve(fileURLToPath(new URL('.', import.meta.url)), '..');

describe('C7: example modules build total ModuleAnnotations', () => {
  it('get-user.ts exposes every required annotation field', async () => {
    const mod = (await import(join(REPO_ROOT, 'examples', 'modules', 'get-user.ts'))) as {
      getUserModule: { annotations: Record<string, unknown> | null };
    };
    const ann = mod.getUserModule.annotations;
    expect(ann).not.toBeNull();
    for (const key of Object.keys(DEFAULT_ANNOTATIONS)) {
      expect(ann).toHaveProperty(key);
    }
    expect(ann!['readonly']).toBe(true);
  });

  it('send-email.ts exposes every required annotation field', async () => {
    const mod = (await import(join(REPO_ROOT, 'examples', 'modules', 'send-email.ts'))) as {
      sendEmailModule: { annotations: Record<string, unknown> | null };
    };
    const ann = mod.sendEmailModule.annotations;
    expect(ann).not.toBeNull();
    for (const key of Object.keys(DEFAULT_ANNOTATIONS)) {
      expect(ann).toHaveProperty(key);
    }
    expect(ann!['destructive']).toBe(true);
  });

  it('send-email.ts marks its apiKey input as x-sensitive so redaction fires', async () => {
    const mod = (await import(join(REPO_ROOT, 'examples', 'modules', 'send-email.ts'))) as {
      sendEmailModule: { inputSchema: Record<string, unknown> };
    };
    const props = mod.sendEmailModule.inputSchema['properties'] as Record<
      string,
      Record<string, unknown>
    >;
    expect(props['apiKey']['x-sensitive']).toBe(true);
  });
});
