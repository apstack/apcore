import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Kind, Type, TypeRegistry } from '@sinclair/typebox';
import { describe, expect, it, vi } from 'vitest';
import {
  Executor, Identity, Registry, SchemaValidator, jsonSchemaToTypeBox,
  parseArtifactRef, readArtifact, type ArtifactStore,
} from '../src/index.js';
import { findFixturesRoot } from './spec-repo.js';

interface Case {
  id: string;
  schema: Record<string, unknown>;
  data: Record<string, unknown>;
  expected: 'valid' | 'invalid_instance' | 'invalid_schema';
}

const fixture: { test_cases: Case[] } = JSON.parse(
  readFileSync(join(findFixturesRoot(), 'artifact_reference.json'), 'utf-8'),
);
const ref = { id: 'art_1', media_type: 'application/octet-stream', size_bytes: 2 };
const identity = new Identity('alice');
const artifact = { 'x-artifact-ref': true, 'x-max-bytes': 2 };
const objectWith = (property: string, declaration: Record<string, unknown>) => ({
  type: 'object', properties: { [property]: declaration }, required: [property],
});

for (const trial of fixture.test_cases) {
  it(`conformance artifact reference: ${trial.id}`, () => {
    const validator = new SchemaValidator();
    const run = () => validator.validate(trial.data, jsonSchemaToTypeBox(trial.schema));
    if (trial.expected === 'invalid_schema') {
      expect(run).toThrow(expect.objectContaining({ code: 'SCHEMA_PARSE_ERROR' }));
    } else {
      const result = run();
      expect(result.valid).toBe(trial.expected === 'valid');
      if (trial.schema['x-artifact-ref'] && trial.data !== null && typeof trial.data === 'object') {
        if (trial.expected === 'valid') expect(parseArtifactRef(trial.data)).toEqual(trial.data);
        else expect(() => parseArtifactRef(trial.data)).toThrow(expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' }));
      }
    }
  });
}

describe('artifact reference invocation', () => {
  it('validates input before entering the module, validates output and preserves the raw declaration', async () => {
    const registry = new Registry();
    const execute = vi.fn(({ arg }: Record<string, unknown>) => ({ result: arg }));
    await registry.register('test.artifact', {
      description: 'Read an artifact', inputSchema: objectWith('arg', artifact),
      outputSchema: objectWith('result', { 'x-media-types': ['application/octet-stream'], 'x-max-bytes': 1 }),
      execute,
    });
    const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
    await expect(executor.call('test.artifact', { arg: { ...ref, size_bytes: 3 } })).rejects.toMatchObject({ code: 'SCHEMA_VALIDATION_ERROR' });
    expect(execute).not.toHaveBeenCalled();
    await expect(executor.call('test.artifact', { arg: ref })).rejects.toMatchObject({ code: 'SCHEMA_VALIDATION_ERROR' });
    expect(execute).toHaveBeenCalledOnce();
    await expect(executor.call('test.artifact', { arg: { ...ref, size_bytes: 1 } })).resolves.toEqual({ result: { ...ref, size_bytes: 1 } });
    expect(registry.captureOutputDeclaration('test.artifact')?.schema).toEqual(objectWith('result', {
      'x-media-types': ['application/octet-stream'], 'x-max-bytes': 1,
    }));
  });

  it('keeps dynamic data paths out of artifact diagnostics', () => {
    const logger = vi.spyOn(console, 'warn').mockImplementation(() => {});
    try {
      const fields = { type: 'object', additionalProperties: { type: 'string', format: 'uuid' } };
      const tagged = jsonSchemaToTypeBox({ ...fields, properties: { payload: artifact } });
      const validator = new SchemaValidator();
      expect(validator.validate({ payload: ref, 'secret-user-key': 'bad uuid' }, tagged)).toMatchObject({ valid: true, warnLogged: true });
      expect(JSON.stringify(logger.mock.calls)).not.toContain('secret-user-key');
      expect(JSON.stringify(logger.mock.calls)).not.toContain('bad uuid');
      expect(JSON.stringify(validator.validate({ payload: ref, 'secret-user-key': false }, tagged))).not.toContain('secret-user-key');
      logger.mockClear();
      expect(validator.validate({ 'ordinary-key': 'bad uuid' }, jsonSchemaToTypeBox(fields)).valid).toBe(true);
      expect(JSON.stringify(logger.mock.calls)).toContain('ordinary-key');
    } finally {
      logger.mockRestore();
    }
  });

  it('checks references resolved against an explicit source document', () => {
    const source = { $defs: { payload: { 'x-artifact-ref': true } } };
    const schema = jsonSchemaToTypeBox({ $ref: '#/$defs/payload', 'x-max-bytes': 2 }, source);
    const validator = new SchemaValidator();
    expect(validator.validate(ref, schema).valid).toBe(true);
    expect(validator.validate({ ...ref, size_bytes: 3 }, schema).valid).toBe(false);
    expect(validator.validate({ ...ref, media_type: '*/*' }, schema).valid).toBe(false);
    expect(() => jsonSchemaToTypeBox({ $ref: '#/$defs/payload' }, {
      ...source, $schema: 'http://json-schema.org/draft-07/schema#',
    })).toThrow(expect.objectContaining({ code: 'SCHEMA_PARSE_ERROR' }));
  });

  it('requires artifact subdocuments to be composed before conversion', () => {
    const child = jsonSchemaToTypeBox({ $ref: '#/$defs/payload', $defs: { payload: artifact } });
    const validator = new SchemaValidator();
    expect(validator.validate(ref, child).valid).toBe(true);
    expect(() => validator.validate({ payload: { ...ref, media_type: '*/*' } }, Type.Object({
      payload: Type.Optional(child),
    }))).toThrow(expect.objectContaining({ code: 'SCHEMA_PARSE_ERROR' }));
  });

  it('keeps native TypeBox refinements when adding artifact assertions', () => {
    const name = 'TestArtifactRefinement';
    TypeRegistry.Set(name, (_schema, value) => value === 'approved');
    try {
      const schema = Type.Object({
        payload: Type.Object({}, { 'x-artifact-ref': true }),
        custom: Type.Unsafe<string>({ [Kind]: name, type: 'string' }),
      });
      const validator = new SchemaValidator();
      expect(validator.validate({ payload: ref, custom: 'approved' }, schema).valid).toBe(true);
      expect(validator.validate({ payload: ref, custom: 'rejected' }, schema).valid).toBe(false);
    } finally {
      TypeRegistry.Delete(name);
    }
  });

  it('matches native refinements and artifact assertions in the same union branch', async () => {
    const kind = 'TestArtifactUnion';
    TypeRegistry.Set(kind, (_schema, value) => value === 'local');
    try {
      const payload = Type.Union([
        Type.Unsafe({ [Kind]: kind }),
        Type.Object({}, artifact),
      ]);
      const schema = Type.Object({ items: Type.Array(payload) });
      const correct = { items: ['local', ref] };
      const oversized = { items: [{ ...ref, size_bytes: 3 }] };
      const validator = new SchemaValidator();
      expect(validator.validate(correct, schema).valid).toBe(true);
      expect(validator.validate(oversized, schema).valid).toBe(false);
      const registry = new Registry();
      const execute = vi.fn(() => ({ accepted: true }));
      await registry.register('test.union', {
        description: 'Accept local or stored input',
        inputSchema: schema,
        outputSchema: Type.Object({ accepted: Type.Boolean() }),
        execute,
      });
      const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
      await expect(executor.call('test.union', oversized)).rejects.toMatchObject({ code: 'SCHEMA_VALIDATION_ERROR' });
      expect(execute).not.toHaveBeenCalled();
      await expect(executor.call('test.union', correct)).resolves.toEqual({ accepted: true });
    } finally {
      TypeRegistry.Delete(kind);
    }
  });

  it('keeps artifact assertions on recursive native references and in conditional branches', () => {
    const schema = Type.Recursive((self) => Type.Object({
      reference: Type.Optional(Type.Object({}, artifact)),
      next: Type.Optional(self),
    }, {
      if: { required: ['next'] },
      // biome-ignore lint/suspicious/noThenProperty: exercise the JSON Schema conditional keyword.
      then: { properties: { reference: artifact } },
    }), { $id: 'ArtifactChain' });
    const validator = new SchemaValidator();
    expect(validator.validate({ reference: ref, next: { reference: ref, next: {} } }, schema).valid).toBe(true);
    expect(validator.validate({ reference: ref, next: { reference: { ...ref, size_bytes: 3 } } }, schema).valid).toBe(false);
  });

  it('applies the extension in native TypeBox and public validation methods', () => {
    const schema = Type.Object({ payload: Type.Object({}, { 'x-artifact-ref': true }) });
    const validator = new SchemaValidator();
    expect(validator.validateInput({ payload: ref }, schema)).toEqual({ payload: ref });
    expect(() => validator.validateOutput({ payload: { ...ref, url: 'secret-url' } }, schema)).toThrow(
      expect.objectContaining({ code: 'SCHEMA_VALIDATION_ERROR' }),
    );
    expect(JSON.stringify(validator.validate({ payload: { ...ref, id: 'secret ref' } }, schema))).not.toContain('secret ref');
  });
});

describe('artifact store', () => {
  it('passes identity and the exact byte bound and returns a detached byte snapshot', async () => {
    const content = Uint8Array.of(0, 1);
    const read = vi.fn(async () => ({ ref, content }));
    const result = await readArtifact({ read }, ref, identity);
    expect(read).toHaveBeenCalledExactlyOnceWith(ref.id, identity, ref.size_bytes);
    content[0] = 100;
    expect(result).toEqual({ ref, content: Uint8Array.of(0, 1) });
  });

  it('rejects bad reads without opening the store and omits absent or inconsistent bytes', async () => {
    const read = vi.fn<ArtifactStore['read']>();
    const store = { read };
    await expect(readArtifact(store, { ...ref, id: '../bad' }, identity)).rejects.toMatchObject({ code: 'GENERAL_INVALID_INPUT' });
    await expect(readArtifact(store, ref, identity, 1)).resolves.toBeNull();
    await expect(readArtifact(store, ref, identity, -1)).rejects.toMatchObject({ code: 'GENERAL_INVALID_INPUT' });
    await expect(readArtifact(store, ref, new Identity(''))).rejects.toMatchObject({ code: 'GENERAL_INVALID_INPUT' });
    expect(read).not.toHaveBeenCalled();

    const validBytes = Uint8Array.of(0, 1);
    const spoofedBytes = Uint8Array.of(0, 1, 2);
    Object.defineProperty(spoofedBytes, 'byteLength', { value: 2 });
    for (const absent of [null, { ref: { ...ref, id: 'art_2' }, content: validBytes },
      { ref: { ...ref, media_type: 'image/png' }, content: validBytes },
      { ref, content: Uint8Array.of(0) }, { ref, content: Uint8Array.of(0, 1, 2) }, { ref, content: spoofedBytes },
    ]) {
      read.mockResolvedValueOnce(absent);
      await expect(readArtifact(store, ref, identity)).resolves.toBeNull();
    }
    const failure = new Error('store unavailable');
    read.mockRejectedValueOnce(failure);
    await expect(readArtifact(store, ref, identity)).rejects.toBe(failure);
  });
});
