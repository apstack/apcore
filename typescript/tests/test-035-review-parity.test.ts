import { describe, expect, it, vi } from 'vitest';
import {
  AllowAllAuthorizer,
  ExecutionCancelledError,
  Executor,
  InMemoryAuditSink,
  ModuleTimeoutError,
  Registry,
  createInjectKey,
  type ResourceScope,
} from '../src/index.js';

const id = 'demo.parity';
const candidate = () => ({
  description: 'Candidate',
  inputSchema: { type: 'object' },
  outputSchema: { type: 'object' },
  execute: vi.fn(() => ({})),
});

describe('consistent validation at publication', () => {
  it.each(['inputSchema', 'outputSchema'])('rejects malformed %s before custom validation', async (field) => {
    const registry = new Registry();
    const validate = vi.fn(() => []);
    registry.setValidator({ validate });
    const invalid = { ...candidate(), [field]: { type: 'invalid' } };
    const error = expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' });
    expect(() => registry.register(id, invalid)).toThrow(error);
    expect(registry.has(id)).toBe(false);
    const original = candidate();
    await registry.register(id, original);
    const handle = registry.currentGenerationHandle(id);
    expect(() => registry.replace(id, invalid)).toThrow(error);
    await expect(registry.registerVersionSlot(id, invalid, '2.0.0')).rejects.toMatchObject({
      code: 'GENERAL_INVALID_INPUT',
    });
    expect(validate).toHaveBeenCalledOnce();
    expect(registry.currentGenerationHandle(id)).toEqual(handle);
    expect(registry.get(id)).toBe(original);
    expect(registry.admissionsOpen(handle)).toBe(true);
  });

  it('accepts Unicode property escapes on registration and replacement', async () => {
    const registry = new Registry();
    const inputSchema = {
      type: 'object',
      properties: { name: { type: 'string', pattern: String.raw`^\p{L}+$` } },
      patternProperties: { [String.raw`^\p{L}+$`]: true },
    };
    await registry.register(id, { ...candidate(), inputSchema });
    expect(registry.replace(id, { ...candidate(), inputSchema }).generation).toBe(2);
  });

  it('leaves the original generation published on custom validation failure', async () => {
    const registry = new Registry();
    const original = candidate();
    await registry.register(id, original);
    const handle = registry.currentGenerationHandle(id);
    const validate = vi.fn(() => ['rejected']);
    registry.setValidator({ validate });
    expect(() => registry.replace(id, candidate())).toThrow(expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' }));
    await expect(registry.registerVersionSlot(id, candidate(), '2.0.0')).rejects.toMatchObject({
      code: 'GENERAL_INVALID_INPUT',
    });
    expect(validate).toHaveBeenCalledTimes(2);
    expect(registry.currentGenerationHandle(id)).toEqual(handle);
    expect(registry.admissionsOpen(handle)).toBe(true);
    expect(registry.get(id)).toBe(original);
  });

  it('does not publish an asynchronously validated candidate from synchronous replace', async () => {
    const registry = new Registry();
    const original = candidate();
    registry.setValidator({ validate: async () => [] });
    await registry.register(id, original);
    const handle = registry.currentGenerationHandle(id);
    expect(() => registry.replace(id, candidate())).toThrow(expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' }));
    expect(registry.currentGenerationHandle(id)).toEqual(handle);
    expect(registry.admissionsOpen(handle)).toBe(true);
    expect(registry.get(id)).toBe(original);
  });

  it('isolates nested metadata returned from public accessors', async () => {
    const registry = new Registry();
    await registry.register(id, candidate(), null, {
      tags: ['stable'], metadata: { labels: ['stable'] }, annotations: { requires_approval: true },
    });
    const meta = registry.getModuleMetadata(id);
    (meta.tags as string[]).push('changed');
    (meta.metadata as { labels: string[] }).labels.push('changed');
    (meta.annotations as { requiresApproval: boolean }).requiresApproval = false;
    expect(registry.getDefinition(id)).toMatchObject({
      tags: ['stable'], metadata: { labels: ['stable'] }, annotations: { requiresApproval: true },
    });
    expect(registry.getModuleMetadata(id)).toMatchObject({ tags: ['stable'], metadata: { labels: ['stable'] } });
  });
});

describe('resource and transaction acquisition evidence', () => {
  it.each([
    ['open', 'MODULE_TIMEOUT'],
    ['open', 'EXECUTION_CANCELLED'],
    ['begin', 'MODULE_TIMEOUT'],
    ['begin', 'EXECUTION_CANCELLED'],
    ['begin', 'TRANSACTION_BEGIN_FAILED'],
  ] as const)('settles interrupted %s with %s conservatively', async (stage, code) => {
    const registry = new Registry();
    const module = candidate();
    await registry.register(id, module);
    const auditSink = new InMemoryAuditSink();
    const fail = async (scope: ResourceScope): Promise<never> => {
      if (code === 'MODULE_TIMEOUT') throw new ModuleTimeoutError(id, 10);
      if (code === 'EXECUTION_CANCELLED') {
        scope.cancelToken.cancel('caller_cancelled');
        throw new ExecutionCancelledError();
      }
      throw new Error('lost begin acknowledgment');
    };
    const begin = vi.fn(fail);
    const executor = new Executor({
      registry, auditSink, authorizer: new AllowAllAuthorizer(),
      resourceFactories: stage === 'open' ? [{ injectKey: createInjectKey('cache'), open: fail }] : [],
      unitOfWorkFactory: { injectKey: createInjectKey('db'), begin },
    });
    const evidence = { executionState: 'unknown', commitState: stage === 'open' ? 'not_started' : 'unknown' };
    await expect(executor.invoke(id, {})).resolves.toMatchObject({
      ...evidence, error: { code }, recovery: { action: 'reconcile' }, retryable: false,
    });
    expect(auditSink.records.filter(r => r.phase === 'outcome')).toEqual([expect.objectContaining(evidence)]);
    expect(begin).toHaveBeenCalledTimes(stage === 'begin' ? 1 : 0);
    expect(module.execute).not.toHaveBeenCalled();
  });
});
