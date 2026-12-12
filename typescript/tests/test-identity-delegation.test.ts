import { describe, expect, it, vi } from 'vitest';
import { Context, createAnnotations, createIdentity, Executor, Registry, STREAMING_MARKER } from '../src/index.js';
import { testAccessProvider } from './access-provider.js';

const moduleId = 'delegation.target';

function actorContext(subject = 'alice', scopes: readonly string[] = ['read']): Context {
  const root = createIdentity(subject, 'user', ['reviewer'], { tenant: { name: 'example' } }, { scopes: ['read', 'write'] });
  return Context.create(root.delegate(createIdentity('worker', 'agent', ['automation']), scopes));
}

async function setup() {
  const registry = new Registry();
  const execute = vi.fn(() => ({ done: true }));
  const stream = vi.fn(async function* () { yield { done: true }; });
  const preview = vi.fn(() => null);
  for (const id of [moduleId, 'delegation.other']) {
    await registry.register(id, {
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      description: 'Task',
      annotations: createAnnotations({ streaming: true, discoverable: true }),
      [STREAMING_MARKER]: true,
      execute, stream, preview,
    });
  }
  return { registry, execute, stream, preview };
}

async function collect(chunks: AsyncGenerator<Record<string, unknown>>): Promise<Record<string, unknown>[]> {
  const results: Record<string, unknown>[] = [];
  for await (const chunk of chunks) results.push(chunk);
  return results;
}

describe('scoped identity delegation', () => {
  it('keeps legacy, empty, and delegated authority distinct across context restoration', () => {
    const legacy = createIdentity('alice');
    const root = createIdentity('alice', 'user', ['reviewer'], {}, { scopes: ['write', 'read'], issuer: 'issuer' });
    const actor = createIdentity('worker', 'agent', ['automation'], {}, { issuer: 'issuer' });
    const leaf = root.delegate(actor, ['read']);
    const empty = root.delegate(actor, []);

    expect(legacy.authorityKey()).toBeNull();
    expect(actor.authorityKey()).toBeNull();
    expect(actor.ownerKey()).toBeNull();
    expect(leaf.rootSubject).toBe(root);
    expect(leaf.delegationDepth).toBe(1);
    expect(empty.ownerKey()).toBe(leaf.ownerKey());
    expect(empty.authorityKey()).not.toBe(leaf.authorityKey());
    expect(Object.isFrozen(leaf.scopes)).toBe(true);
    expect(Context.fromJSON(Context.create(leaf).toJSON()).identity?.authorityKey()).toBe(leaf.authorityKey());
    expect(Context.create(legacy).toJSON().identity).not.toHaveProperty('scopes');
    expect(() => root.delegate(actor, ['admin'])).toThrow(
      expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' }),
    );
    expect(() => root.delegate(leaf, ['read'])).toThrow();
    const restricted = createIdentity('worker', 'agent', [], {}, { scopes: [] });
    expect(() => root.delegate(restricted, ['read'])).toThrow(
      expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' }),
    );
    expect(() => root.delegate(actor, ['not\u00a0a.scope'])).toThrow();
    expect(() => legacy.delegate(actor, [])).toThrow();

    const wire = Context.create(leaf).toJSON();
    expect(() => Context.fromJSON({ ...wire, identity: { ...(wire.identity as object), scopes: ['admin'] } })).toThrow();
    let nested = leaf;
    for (let depth = 2; depth <= 8; depth++) nested = nested.delegate(actor, ['read']);
    expect(nested.delegationDepth).toBe(8);
    expect(() => nested.delegate(actor, ['read'])).toThrow();
    const cycle: Record<string, unknown> = { id: 'cycle', type: 'agent', scopes: ['read'] };
    cycle.on_behalf_of = cycle;
    expect(() => Context.fromJSON({ identity: cycle })).toThrow();
  });

  it('requires governed assembly for scoped calls and discovery', async () => {
    const { registry, execute, preview, stream } = await setup();
    const context = actorContext();
    const legacy = new Executor({ registry, acl: testAccessProvider('allow') });
    expect(legacy.listCallable(context).items).toEqual([]);
    expect(legacy.getCallableDefinition(moduleId, context)).toBeNull();
    const preflight = await legacy.validate(moduleId, {}, context);
    expect(preflight.valid).toBe(false);
    await expect(legacy.call(moduleId, {}, context)).rejects.toMatchObject({ code: 'ACL_DENIED' });
    await expect(collect(legacy.stream(moduleId, {}, context))).rejects.toMatchObject({ code: 'ACL_DENIED' });
    expect(execute).not.toHaveBeenCalled();
    expect(preview).not.toHaveBeenCalled();
    expect(stream).not.toHaveBeenCalled();
  });
});
