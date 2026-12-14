/**
 * Tests for 0.35 Core decoupling, ErrorCodeRegistry official-layer seam, Observer,
 * Registry.replace, APCore.inMemory, validation conflict fold, and InMemoryRefResolver.
 */

import { describe, expect, it } from 'vitest';
import { Type } from '@sinclair/typebox';
import {
  AllowAllAuthorizer,
  APCore,
  ErrorCodeCollisionError,
  ErrorCodeRegistry,
  ErrorCodes,
  Executor,
  InMemoryAuditSink,
  InMemoryRefResolver,
  InvalidInputError,
  ModuleDisabledError,
  OFFICIAL_LAYER_IDS,
  OFFICIAL_LAYER_RESERVED_CODES,
  Registry,
  SchemaCircularRefError,
  SchemaMaxDepthExceededError,
  SchemaNotFoundError,
  type ObservationEvent,
  type OfficialLayerToken,
} from './fixtures/node-host-exports.js';
import { detectIdConflicts } from '../src/registry/validation.js';

it('leaves concrete ACL loading and rule evaluation to the host package', async () => {
  for (const entry of [
    await import('../src/browser/index.js'),
    await import('./fixtures/node-host-exports.js'),
    await import('./fixtures/node-host.js'),
  ]) {
    expect(entry).not.toHaveProperty('ACL');
    expect(entry).not.toHaveProperty('ACLRuleError');
    expect(entry).toHaveProperty('ACLDeniedError');
    expect(entry).not.toHaveProperty('loadAclFile');
    expect(entry).not.toHaveProperty('discoverAcl');
    expect(entry).not.toHaveProperty('SysModuleRegistrationError');
    expect(entry).not.toHaveProperty('SysModulesDisabledError');
  }
});

function makeEchoMod(suffix = '') {
  return {
    description: `Echo${suffix}`,
    inputSchema: Type.Object({ x: Type.String() }),
    outputSchema: Type.Object({ y: Type.String() }),
    execute(inputs: Record<string, unknown>) {
      return { y: `${String(inputs['x'])}${suffix}` };
    },
  };
}

describe('0.35 Core Decoupling (TypeScript)', () => {
  it('requires a configured authorizer on a directly constructed executor', async () => {
    const registry = new Registry();
    await registry.register('demo.echo', makeEchoMod());
    const executor = new Executor({ registry, auditSink: new InMemoryAuditSink() });

    expect(executor.governanceState().governedAssembly).toBe(true);
    await expect(executor.call('demo.echo', { x: 'hello' })).rejects.toMatchObject({ code: 'ACL_DENIED' });
  });

  describe('ErrorCodeRegistry official-layer seam', () => {
    it('blocks official-layer exact codes before layer init', () => {
      const reg = new ErrorCodeRegistry();
      expect(ErrorCodes.CONFIG_KEY_RESTRICTED).toBe('CONFIG_KEY_RESTRICTED');
      for (const code of [
        'PACK_SIGNATURE_INVALID',
        'PACK_ROLLBACK_DETECTED',
        'CIRCUIT_OPEN',
        'TASK_STORE_UNAVAILABLE',
        'SYS_MODULES_DISABLED',
      ]) {
        expect(() => reg.register('app.mod', new Set([code]))).toThrow(ErrorCodeCollisionError);
      }
    });

    it('rejects forged, foreign, or mismatched tokens and enforces immutable reservation table', () => {
      const { registry: reg, authority: auth } = ErrorCodeRegistry.withAuthority();
      const { authority: otherAuth } = ErrorCodeRegistry.withAuthority();

      const forged = { layerId: 'packs' } as unknown as OfficialLayerToken;
      expect(() => reg.registerOfficialLayer(forged, 'packs', ['PACK_SIGNATURE_INVALID'])).toThrow(
        ErrorCodeCollisionError,
      );

      // Foreign authority token and shallow-copied token are rejected
      const foreignTok = otherAuth.issue('packs');
      expect(() => reg.registerOfficialLayer(foreignTok, 'packs', ['PACK_SIGNATURE_INVALID'])).toThrow(
        ErrorCodeCollisionError,
      );
      const validPacks = auth.issue('packs');
      const copiedTok = { ...validPacks } as OfficialLayerToken;
      expect(() => reg.registerOfficialLayer(copiedTok, 'packs', ['PACK_SIGNATURE_INVALID'])).toThrow(
        ErrorCodeCollisionError,
      );

      // Valid JSON "__proto__" own-property key survives cloning and idempotent re-registration
      const protoMeta = JSON.parse('{"PACK_LOCK_LOST":{"__proto__":{"keep":1}}}') as Record<
        string,
        Record<string, unknown>
      >;
      reg.registerOfficialLayer(validPacks, 'packs', ['PACK_LOCK_LOST'], protoMeta);
      reg.registerOfficialLayer(
        validPacks,
        'packs',
        ['PACK_LOCK_LOST'],
        JSON.parse('{"PACK_LOCK_LOST":{"__proto__":{"keep":1}}}') as Record<string, Record<string, unknown>>,
      );

      // Reservation sets are immutable (no mutating methods / frozen)
      expect(() => (OFFICIAL_LAYER_RESERVED_CODES.packs as unknown as Set<string>).add('FAKE')).toThrow(TypeError);

      const wrongLayer = auth.issue('ops');
      expect(() => reg.registerOfficialLayer(wrongLayer, 'packs', ['PACK_SIGNATURE_INVALID'])).toThrow(
        ErrorCodeCollisionError,
      );

      const packsTok = auth.issue('packs');
      expect(() => reg.registerOfficialLayer(packsTok, 'packs', ['PACK_UNLISTED_CODE'])).toThrow(
        ErrorCodeCollisionError,
      );

      const meta = {
        PACK_SIGNATURE_INVALID: { retryable: false, userFixable: false, nested: { tags: ['a', 'b'] } },
      };
      reg.registerOfficialLayer(packsTok, 'packs', ['PACK_SIGNATURE_INVALID'], meta);
      // Caller mutation does not corrupt stored metadata
      meta.PACK_SIGNATURE_INVALID.nested.tags.push('mutated');
      // Structurally identical nested metadata succeeds idempotently
      reg.registerOfficialLayer(packsTok, 'packs', ['PACK_SIGNATURE_INVALID'], {
        PACK_SIGNATURE_INVALID: { retryable: false, userFixable: false, nested: { tags: ['a', 'b'] } },
      });
      expect(reg.allCodes.has('PACK_SIGNATURE_INVALID')).toBe(true);
      const snap = reg.getRecoveryMetadata('PACK_SIGNATURE_INVALID');
      expect(snap).toEqual({
        retryable: false,
        userFixable: false,
        nested: { tags: ['a', 'b'] },
      });
      ((snap!['nested'] as Record<string, unknown>)['tags'] as string[]).push('caller');
      expect(reg.getRecoveryMetadata('PACK_SIGNATURE_INVALID')).toEqual({
        retryable: false,
        userFixable: false,
        nested: { tags: ['a', 'b'] },
      });

      // Conflicting metadata fails closed
      expect(() =>
        reg.registerOfficialLayer(packsTok, 'packs', ['PACK_SIGNATURE_INVALID'], {
          PACK_SIGNATURE_INVALID: { retryable: true },
        }),
      ).toThrow(ErrorCodeCollisionError);

      // Public registration still blocked after official layer loads
      expect(() => reg.register('app.mod', new Set(['PACK_SIGNATURE_INVALID']))).toThrow(
        ErrorCodeCollisionError,
      );
      expect(OFFICIAL_LAYER_IDS.has('packs')).toBe(true);
      expect(OFFICIAL_LAYER_RESERVED_CODES.packs.has('PACK_SIGNATURE_INVALID')).toBe(true);
    });
  });

  describe('Observer, Registry.replace, and APCore.inMemory', () => {
    it('constructs the default APCore with governed in-memory execution', async () => {
      const client = new APCore({
        authorizer: new AllowAllAuthorizer(),
        auditSink: new InMemoryAuditSink(),
      });
      client.register('sample.echo', makeEchoMod());

      expect(client.isInMemory).toBe(true);
      expect(client.executor.isGoverned).toBe(true);
      await expect(client.call('sample.echo', { x: 'demo' })).resolves.toEqual({ y: 'demo' });
      expect(() => new APCore({ governed: false } as unknown as Parameters<typeof APCore['inMemory']>[0])).toThrow(InvalidInputError);
      expect(new APCore({ executor: new Executor({ registry: new Registry() }) }).executor.isGoverned).toBe(true);
    });

    it('keeps dependency metadata with the resolved version slot', async () => {
      const registry = new Registry();
      await registry.register('demo.echo', makeEchoMod());
      await registry.registerVersionSlot('demo.echo', makeEchoMod(), '2.0.0', {
        dependencies: [{ module_id: 'demo.support', version: '^1.0.0' }],
      });
      expect(registry.resolveSlotSnapshot('demo.echo', '2.0.0').descriptor?.dependencies)
        .toEqual([{ moduleId: 'demo.support', version: '^1.0.0', optional: false }]);
    });

    it('emits Registry observer events and atomically replaces slots', async () => {
      const reg = new Registry();
      const events: ObservationEvent[] = [];
      reg.addObserver((e) => events.push(e));

      await reg.register('demo.echo', makeEchoMod('-v1'));
      const h1 = reg.currentGenerationHandle('demo.echo');
      const h2 = reg.replace('demo.echo', makeEchoMod('-v2'));
      expect(h2.generation).toBe(h1.generation + 1);

      expect(() =>
        reg.replace('demo.echo', {
          description: 'Bad',
          inputSchema: { type: 'invalid_type' },
          outputSchema: { type: 'object' },
          execute: () => ({}),
        }),
      ).toThrow();
      expect(reg.currentGenerationHandle('demo.echo').generation).toBe(h2.generation);

      reg.disable('demo.echo');
      reg.enable('demo.echo');

      const types = events.map((e) => e.eventType);
      expect(types).toContain('registry.register');
      expect(types).toContain('registry.replaced');
      expect(types).toContain('registry.disabled');
      expect(types).toContain('registry.enabled');
    });

    it('keeps system module features out of the client façade', () => {
      const client = APCore.inMemory();
      for (const name of ['events', 'on', 'off', 'enable', 'disable', 'sysModulesErrors', 'toggleState', 'metricsCollector']) {
        expect(name in client, name).toBe(false);
      }
    });

    it('reads enabled state from the Registry in the governed pipeline', async () => {
      const registry = new Registry();
      const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
      await registry.register('demo.echo', makeEchoMod('!'));
      registry.disable('demo.echo');
      await expect(executor.call('demo.echo', { x: 'hi' })).rejects.toThrow(ModuleDisabledError);
      registry.enable('demo.echo');
      await expect(executor.call('demo.echo', { x: 'hi' })).resolves.toEqual({ y: 'hi!' });
    });

    it('runs pure-memory APCore.inMemory with Executor observers and Registry state', async () => {
      const sink = new InMemoryAuditSink();
      const client = APCore.inMemory({
        authorizer: new AllowAllAuthorizer(),
        auditSink: sink,
      });
      expect(client).not.toHaveProperty('config');

      const execEvents: ObservationEvent[] = [];
      client.executor.addObserver((e) => execEvents.push(e));
      await client.register('demo.echo', makeEchoMod('!'));

      expect(await client.call('demo.echo', { x: 'hi' })).toEqual({ y: 'hi!' });
      expect(execEvents.some((e) => e.eventType === 'executor.call_completed' && e.moduleId === 'demo.echo')).toBe(
        true,
      );

      client.registry.disable('demo.echo');
      await expect(client.call('demo.echo', { x: 'hi' })).rejects.toThrow(ModuleDisabledError);
      expect(execEvents.some((e) => e.eventType === 'executor.call_failed' && e.moduleId === 'demo.echo')).toBe(
        true,
      );

      client.registry.enable('demo.echo');
      expect(await client.call('demo.echo', { x: 'ok' })).toEqual({ y: 'ok!' });
      expect(client.isInMemory).toBe(true);

      // Reject incompatible settings on an already assembled executor.
      expect(() => APCore.inMemory({ governed: false } as unknown as Parameters<typeof APCore['inMemory']>[0])).toThrow(InvalidInputError);
      const govExec = new Executor({ registry: new Registry(), auditFailurePolicy: 'fail_open' });
      expect(() => APCore.inMemory({ executor: govExec, auditFailurePolicy: 'fail_closed' })).toThrow(
        InvalidInputError,
      );
    });
  });

  describe('Validation conflict fold and InMemoryRefResolver', () => {
    it('detectIdConflicts lives in validation', () => {
      const dup = detectIdConflicts('a.b', new Set(['a.b']), new Set(['system']));
      expect(dup).toMatchObject({ type: 'duplicate_id', severity: 'error' });
      const res = detectIdConflicts('system.foo', new Set(), new Set(['system']));
      expect(res).toMatchObject({ type: 'reserved_word', severity: 'error' });
    });

    it('resolves local and cross-document $ref in memory and enforces cycle/depth limits', () => {
      const resolver = new InMemoryRefResolver(
        {
          'common.json': {
            $defs: {
              Email: { type: 'string', format: 'email' },
              LoopA: { $ref: 'common.json#/$defs/LoopB' },
              LoopB: { $ref: 'common.json#/$defs/LoopA' },
            },
          },
        },
        { maxDepth: 4 },
      );

      const resolved = resolver.resolve({
        type: 'object',
        properties: {
          email: { $ref: 'common.json#/$defs/Email' },
          local: { $ref: '#/$defs/Tag' },
        },
        $defs: { Tag: { type: 'string' } },
      }) as Record<string, unknown>;
      expect((resolved['properties'] as Record<string, unknown>)['email']).toEqual({
        type: 'string',
        format: 'email',
      });
      expect((resolved['properties'] as Record<string, unknown>)['local']).toEqual({ type: 'string' });

      expect(() => resolver.resolve({ $ref: 'common.json#/$defs/LoopA' })).toThrow(SchemaCircularRefError);
      expect(() => resolver.resolve({ $ref: 'missing.json#/$defs/X' })).toThrow(SchemaNotFoundError);

      const deepResolver = new InMemoryRefResolver(
        {
          d: {
            $defs: {
              a: { $ref: 'd#/$defs/b' },
              b: { $ref: 'd#/$defs/c' },
              c: { $ref: 'd#/$defs/d' },
              d: { type: 'string' },
            },
          },
        },
        { maxDepth: 2 },
      );
      expect(() => deepResolver.resolve({ $ref: 'd#/$defs/a' })).toThrow(SchemaMaxDepthExceededError);

      // Cross-document same local pointer MUST NOT trigger false cycle detection
      const crossDoc = new InMemoryRefResolver({
        'doc1.json': {
          $defs: {
            Item: { type: 'object', properties: { next: { $ref: 'doc2.json#/$defs/Item' } } },
          },
        },
        'doc2.json': {
          $defs: {
            Item: { $ref: '#/$defs/Leaf' },
            Leaf: { type: 'string' },
          },
        },
      });
      expect(crossDoc.resolve({ $ref: 'doc1.json#/$defs/Item' })).toEqual({
        type: 'object',
        properties: { next: { type: 'string' } },
      });

      // Root $ref resolving to boolean schema false MUST return false directly,
      // and boolean `true` with sibling assertions preserves siblings per Draft 2020-12.
      expect(crossDoc.resolve({ $defs: { Never: false }, $ref: '#/$defs/Never' })).toBe(false);
      expect(crossDoc.resolve({ $defs: { Any: true }, $ref: '#/$defs/Any', type: 'string' })).toEqual({
        $defs: { Any: true },
        type: 'string',
      });
      expect(crossDoc.resolve({ $defs: { Never: false }, $ref: '#/$defs/Never', type: 'string' })).toBe(false);

      // Colliding sibling assertions MUST NOT overwrite referenced assertions (Draft 2020-12 §8.2.3.1)
      expect(
        crossDoc.resolve({ $defs: { Min10: { minimum: 10 } }, $ref: '#/$defs/Min10', minimum: 0 }),
      ).toEqual({
        $defs: { Min10: { minimum: 10 } },
        allOf: [{ minimum: 10 }, { minimum: 0 }],
      });

      // Draft 2020-12 §11: unevaluatedProperties / unevaluatedItems and annotations remain adjacent to allOf
      expect(
        crossDoc.resolve({
          $defs: { HasA: { type: 'object', properties: { a: { type: 'integer' } } } },
          $ref: '#/$defs/HasA',
          title: 'Example',
          unevaluatedProperties: false,
        }),
      ).toEqual({
        $defs: { HasA: { type: 'object', properties: { a: { type: 'integer' } } } },
        title: 'Example',
        allOf: [{ type: 'object', properties: { a: { type: 'integer' } } }],
        unevaluatedProperties: false,
      });
      expect(
        crossDoc.resolve({
          $defs: { Tuple1: { type: 'array', prefixItems: [{ type: 'integer' }] } },
          $ref: '#/$defs/Tuple1',
          unevaluatedItems: false,
        }),
      ).toEqual({
        $defs: { Tuple1: { type: 'array', prefixItems: [{ type: 'integer' }] } },
        allOf: [{ type: 'array', prefixItems: [{ type: 'integer' }] }],
        unevaluatedItems: false,
      });

      // External recursive schema cannot silently rebind `#` to caller's root
      const extRec = new InMemoryRefResolver({
        'tree.json': {
          $defs: {
            Node: { type: 'object', properties: { child: { $ref: '#/$defs/Node' } } },
          },
        },
      });
      expect(() => extRec.resolve({ $ref: 'tree.json#/$defs/Node' })).toThrow(SchemaCircularRefError);
    });
  });
});
