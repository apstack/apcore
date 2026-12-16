import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { describe, it, expect, beforeEach } from 'vitest';
import { ModuleDisabledError } from '../src/errors.js';
import { Registry } from '../src/registry/registry.js';
import { Executor } from '../src/executor.js';

describe('ToggleGate enforcement via Executor.call', () => {
  let reg: Registry;
  let executor: Executor;

  beforeEach(() => {
    reg = new Registry();
    reg.registerInternal('test.toggled', { execute: () => ({ ok: true }) });
    executor = new Executor({ registry: reg, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
  });

  it('throws ModuleDisabledError when a disabled module is called via the standard strategy', async () => {
    reg.disable('test.toggled');
    await expect(executor.call('test.toggled', {})).rejects.toBeInstanceOf(ModuleDisabledError);
  });

  it('calls succeed when module is enabled', async () => {
    await expect(executor.call('test.toggled', {})).resolves.toMatchObject({ ok: true });
  });

  it('calls succeed after a module is re-enabled', async () => {
    reg.disable('test.toggled');
    reg.enable('test.toggled');
    await expect(executor.call('test.toggled', {})).resolves.toMatchObject({ ok: true });
  });
});
