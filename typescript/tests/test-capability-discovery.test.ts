import { AllowAllAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink } from '../src/audit.js';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import {
  APCore, Context, ExecutionPolicy, Executor, Registry, createAnnotations, createIdentity,
  type CapabilitySearchOptions,
} from '../src/index.js';
import { testAccessProvider } from './access-provider.js';
import { findFixturesRoot } from './spec-repo.js';

interface DiscoveryCase {
  id: string;
  input: {
    roles?: string[];
    caller_id?: string;
    policy_evaluator?: boolean;
    options?: { include_approval_required?: boolean; query?: string; tags?: string[]; prefix?: string };
  };
  expected: {
    items: Array<{ module_id: string; access_hint: string }>;
    definitions?: string[];
    audit_entries: number;
  };
}

const fixture = JSON.parse(readFileSync(join(findFixturesRoot(), 'capability_discovery.json'), 'utf8')) as {
  driver_contract: {
    modules: Array<{
      module_id: string; description: string; tags?: string[]; readonly?: boolean;
      discoverable?: boolean; requires_approval?: boolean;
    }>;
  };
  test_cases: DiscoveryCase[];
};

const inputSchema = {
  type: 'object', properties: { message: { type: 'string' } }, required: ['message'],
};
const outputSchema = { type: 'object' };

async function fixtureRegistry(): Promise<{ registry: Registry; execute: ReturnType<typeof vi.fn> }> {
  const registry = new Registry();
  const execute = vi.fn(async () => ({}));
  for (const module of fixture.driver_contract.modules) {
    await registry.register(module.module_id, {
      inputSchema, outputSchema, description: module.description,
      tags: module.tags ?? [],
      annotations: createAnnotations({
        discoverable: module.discoverable ?? true,
        readonly: module.readonly ?? false,
        requiresApproval: module.requires_approval ?? false,
      }),
      execute,
    }, '1.0.0');
  }
  return { registry, execute };
}

function requester(roles: string[] = [], id = 'reader', attrs = {}): Context {
  return Context.create(createIdentity(id, 'user', roles, attrs));
}

describe('capability_discovery.json', () => {
  it.each(fixture.test_cases)('$id', async ({ id, input, expected }) => {
    const { registry, execute } = await fixtureRegistry();
    const audit = vi.fn();
    const evaluate = vi.fn(async () => ({ decision: 'allow' as const }));
    const echoVisible = ![
      'unauthorized_role_omits_both_levels', 'possible_deny_prevents_disclosure',
      'argument_only_grant_has_no_authorized_fallback', 'module_requires_approval',
    ].includes(id);
    const reviewVisible = ['module_requires_approval', 'hide_definite_approval_from_summaries',
      'lexical_tag_filter_only_changes_summary'].includes(id);
    const acl = {
      checkAccess: audit,
      evaluateVisibility(caller: string | null, target: string, frame?: Context | null) {
        const visible = target === 'demo.echo' ? echoVisible
          && (id !== 'prospective_nested_context_depth' ||
            (caller === 'worker.reader' && frame?.callChain.length === 2))
          && (id !== 'authenticated_role_grant' || frame?.identity?.roles.includes('reader') === true)
          : target === 'demo.review' ? reviewVisible : target === 'demo.hidden';
        return {
          visible, approvalRequired: false,
          approvalConditional: id === 'possible_approval_does_not_prevent_proven_visibility',
        };
      },
    };
    const executor = new Executor({
      registry, acl, policyEvaluator: input.policy_evaluator ? { evaluate } : undefined,
    });
    const base = requester(input.roles);
    const context = input.caller_id ? base.child(input.caller_id) : base;
    const options: CapabilitySearchOptions = {
      ...input.options, includeApprovalRequired: input.options?.include_approval_required,
    };
    const page = executor.listCallable(context, options);
    expect(page.items.map(({ moduleId, accessHint }) => ({
      module_id: moduleId, access_hint: accessHint,
    }))).toEqual(expected.items);
    for (const summary of page.items) {
      expect(summary).not.toHaveProperty('inputSchema');
      expect(summary).not.toHaveProperty('outputSchema');
    }
    const definitions = executor.getCallableDefinitions([
      'demo.hidden', 'demo.echo', 'demo.review', 'demo.unknown', 'demo.echo',
    ], context);
    expect(definitions.map(row => row.moduleId)).toEqual(
      expected.definitions ?? expected.items.map(row => row.module_id).sort(),
    );
    for (const definition of definitions) {
      expect(definition).toMatchObject({ version: '1.0.0', inputSchema, outputSchema });
    }
    expect(audit).toHaveBeenCalledTimes(expected.audit_entries);
    expect(execute).not.toHaveBeenCalled();
    expect(evaluate).not.toHaveBeenCalled();
  });
});

describe('capability discovery lifecycle and identity', () => {
  it('reports approval only when the active gate enforces it', async () => {
    const { registry } = await fixtureRegistry();
    const policy = new ExecutionPolicy(null, { strict: false });
    const executor = new Executor({ registry, policy });
    const context = requester();

    expect(executor.listCallable(context).items.map(item => item.accessHint)).toEqual(['allowed', 'allowed']);
    await expect(executor.call('demo.review', { message: 'test' }, context)).resolves.toEqual({});

    const evaluate = vi.fn(async () => ({ decision: 'allow' as const }));
    executor.setPolicyEvaluator({ evaluate });
    expect(executor.listCallable(context).items.map(item => item.accessHint)).toEqual([
      'conditional', 'requires_approval',
    ]);
    expect(evaluate).not.toHaveBeenCalled();

    const withoutGate = new Executor({ registry });
    withoutGate.currentStrategy.remove('approval_gate');
    expect(withoutGate.listCallable(context).items.map(item => item.accessHint)).toEqual(['allowed', 'allowed']);
  });

  it('withholds discovery when the active strategy has no built-in ACL gate', async () => {
    const { registry } = await fixtureRegistry();
    const executor = new Executor({ registry, strategy: 'minimal' });
    expect(executor.listCallable(requester()).items).toEqual([]);
    expect(executor.getCallableDefinition('demo.echo', requester())).toBeNull();
  });

  it.each(['context_creation', 'module_lookup'] as const)(
    'withholds discovery when configured %s does not apply to the target', async step => {
      const { registry, execute } = await fixtureRegistry();
      const context = requester().child('agent.reader');
      const visible = (caller: string | null, target: string, frame?: Context | null) =>
        caller === 'agent.reader' && target === 'demo.echo' && frame?.callChain.length === 2;
      const acl = {
        checkAccess: (caller: string | null, target: string, frame?: Context | null) =>
          testAccessProvider(visible(caller, target, frame) ? 'allow' : 'deny').checkAccess(caller, target, frame),
        evaluateVisibility: (caller: string | null, target: string, frame?: Context | null) => ({
          visible: visible(caller, target, frame),
          approvalRequired: false,
          approvalConditional: false,
        }),
      };
      const executorFor = (pattern: string): Executor => {
        const executor = new Executor({ registry, acl });
        const configuredStep = executor.currentStrategy.steps.find((entry) => entry.name === step)!;
        Object.assign(configuredStep, { matchModules: [pattern] });
        return executor;
      };
      const skipped = executorFor('other.*');

      await expect(skipped.call('demo.echo', { message: 'test' }, context)).rejects.toThrow();
      expect(execute).not.toHaveBeenCalled();
      expect(skipped.listCallable(context).items).toEqual([]);
      expect(skipped.getCallableDefinitions(['demo.echo'], context)).toEqual([]);

      const matching = executorFor('demo.*');
      expect(matching.listCallable(context).items.map(item => item.moduleId)).toEqual(['demo.echo']);
      await expect(matching.call('demo.echo', { message: 'test' }, context)).resolves.toEqual({});
    },
  );

  it('scopes a continuation to principal, attrs, roles, parent frame, executor and filters', async () => {
    const { registry } = await fixtureRegistry();
    const client = new APCore({ registry, authorizer: new AllowAllAuthorizer() });
    const context = requester(['reader'], 'user', { team: 'east' });
    const page = client.listCallable(context, { query: ' message ', limit: 1 });
    expect(page.items.map(item => item.moduleId)).toEqual(['demo.echo']);
    const options = { query: 'message', limit: 1, cursor: page.nextCursor! };
    expect(options.cursor).toEqual(expect.any(String));
    expect(client.listCallable(context, options).items.map(item => item.moduleId)).toEqual(['demo.review']);
    const badContexts = [
      requester(['reader'], 'another', { team: 'east' }),
      requester(['reader'], 'user', { team: 'west' }),
      requester(['writer'], 'user', { team: 'east' }),
      context.child('other.parent'),
    ];
    for (const invalid of badContexts) {
      expect(() => client.listCallable(invalid, options)).toThrow(/cursor/i);
    }
    expect(() => client.listCallable(context, { ...options, prefix: 'demo.' })).toThrow(/cursor/i);
    expect(() => new APCore({ registry, authorizer: new AllowAllAuthorizer() }).listCallable(context, options)).toThrow(/cursor/i);
  });

  it('rejects a continuation at its expiry boundary', async () => {
    const { registry } = await fixtureRegistry();
    const executor = new Executor({ registry });
    const context = requester();
    const now = vi.spyOn(Date, 'now').mockReturnValue(1_000);
    try {
      const { nextCursor } = executor.listCallable(context, { limit: 1 });
      expect(nextCursor).toEqual(expect.any(String));
      now.mockReturnValue(301_000 - 1);
      expect(executor.listCallable(context, { limit: 1, cursor: nextCursor }).items.map(item => item.moduleId))
        .toEqual(['demo.review']);
      now.mockReturnValue(301_000);
      expect(() => executor.listCallable(context, { limit: 1, cursor: nextCursor }))
        .toThrow(/expired capability cursor/i);
    } finally {
      now.mockRestore();
    }
  });

  it.each([
    [{ query: 42 }, /query and prefix must be strings/i],
    [{ tags: 'message' }, /tags must be a list/i],
    [{ limit: 101 }, /limit must be an integer/i],
    [{ includeApprovalRequired: 'false' }, /filters must be booleans/i],
    [{ readonly: null }, /filters must be booleans/i],
  ])('rejects invalid discovery options %j', async (options, error) => {
    const { registry } = await fixtureRegistry();
    const executor = new Executor({ registry });
    expect(() => executor.listCallable(null, options as CapabilitySearchOptions)).toThrow(error);
  });

  it('lists read-only capabilities and rejects malformed definition and cursor requests', async () => {
    const { registry } = await fixtureRegistry();
    const executor = new Executor({ registry });
    expect(executor.listCallable(null, { readonly: true }).items.map(item => item.moduleId)).toEqual(['demo.echo']);
    expect(() => executor.getCallableDefinitions(['demo.echo', 5] as unknown as string[]))
      .toThrow(/module IDs must be a list of strings/i);
    expect(() => executor.listCallable(null, { cursor: 'not-issued' })).toThrow(/cursor/i);

    const page = executor.listCallable(null, { limit: 1 });
    expect(executor.listCallable(null, { cursor: page.nextCursor, limit: 1 }).items.map(item => item.moduleId))
      .toEqual(['demo.review']);
    const nonCanonicalIdentity = requester([], 'reader', { groups: new Set(['test']) });
    expect(() => executor.listCallable(nonCanonicalIdentity, { limit: 1 })).toThrow(/cursor/i);
  });

  it('rejects a capability provider that returns a non-list', async () => {
    const { registry } = await fixtureRegistry();
    const executor = new Executor({ registry, capabilitySearchProvider: { search: () => 'demo.echo' as never } });
    expect(() => executor.listCallable()).toThrow(/search must return a list of module IDs/i);
  });

  it('filters revoked, inactive and unknown candidates on every request and returns detached definitions', async () => {
    const { registry } = await fixtureRegistry();
    const search = vi.fn(() => ['demo.hidden', 'demo.echo', 'demo.review', 'demo.unknown', 'demo.echo']);
    const acl = testAccessProvider('allow');
    const executor = new Executor({ registry, acl, capabilitySearchProvider: { search } });
    const first = executor.listCallable(requester(), { limit: 1 });
    expect(first.items.map(item => item.moduleId)).toEqual(['demo.echo']);
    expect(search).toHaveBeenCalledTimes(1);
    expect(search).toHaveBeenCalledWith(undefined, ['demo.echo', 'demo.review']);
    expect(executor.getCallableDefinition('demo.echo', requester(), '2.0.0')).toBeNull();
    expect(executor.getCallableDefinition('demo.echo', requester(), '^1.0.0')?.version).toBe('1.0.0');
    const current = executor.getCallableDefinition('demo.echo', requester(), '1.0.0');
    expect(current?.inputSchema).toEqual(inputSchema);
    delete current!.inputSchema['properties'];
    expect(executor.getCallableDefinition('demo.echo', requester())?.inputSchema).toEqual(inputSchema);
    registry.disable('demo.review');
    expect(executor.listCallable(requester(), { limit: 1, cursor: first.nextCursor! }).items).toEqual([]);
    expect(executor.getCallableDefinition('demo.review', requester())).toBeNull();
  });

  it.each([
    { prefix: 'demo.echo' },
    { tags: ['review'] },
    { readonly: true },
    { includeApprovalRequired: false },
  ] as CapabilitySearchOptions[])('applies structured filters before ranking: %j', async (options) => {
    const { registry } = await fixtureRegistry();
    const search = vi.fn(() => ['demo.echo', 'demo.review']);
    const executor = new Executor({ registry, capabilitySearchProvider: { search } });
    const expected = options.tags ? 'demo.review' : 'demo.echo';
    const page = executor.listCallable(requester(), { ...options, query: ' Semantic Query ' });
    expect(search).toHaveBeenCalledExactlyOnceWith('semantic query', [expected]);
    expect(page.items.map(({ moduleId }) => moduleId)).toEqual([expected]);
  });

  it('does not invoke the access check while filtering candidate visibility', async () => {
    const { registry } = await fixtureRegistry();
    const checkAccess = vi.fn(testAccessProvider('allow').checkAccess);
    const evaluateVisibility = vi.fn(testAccessProvider('deny').evaluateVisibility!);
    const executor = new Executor({ registry, acl: { checkAccess, evaluateVisibility } });
    expect(executor.listCallable(requester()).items).toEqual([]);
    expect(executor.getCallableDefinition('demo.echo', requester())).toBeNull();
    expect(evaluateVisibility).toHaveBeenCalled();
    expect(checkAccess).not.toHaveBeenCalled();
  });
});
