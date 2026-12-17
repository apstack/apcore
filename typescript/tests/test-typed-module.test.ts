import { APCore as FullAPCore } from './fixtures/node-host.js';
import { AllowAllAuthorizer, CallbackAuthorizer, type AuthorizationRequest } from '../src/authorizer.js';
import { InMemoryAuditSink } from '../src/audit.js';
import { describe, expect, expectTypeOf, it, vi } from 'vitest';
import {
  APCore,
  Executor,
  Registry,
  StandardValidationError,
  type ApprovalRequest,
  type BoundModule,
  type StandardSchemaV1,
} from '../src/index.js';
import { InMemoryApprovalHandler } from '../src/approval.js';
import { Type } from '@sinclair/typebox';
import { inspect } from 'node:util';

const id = 'orders.quote';
const draft = 'https://json-schema.org/draft/2020-12/schema';
const wireInput = {
  $schema: draft,
  type: 'object',
  properties: { units: { type: 'string' } },
  required: ['units'],
  additionalProperties: false,
};
const wireOutput = {
  $schema: draft,
  type: 'object',
  properties: { total: { type: 'number' } },
  required: ['total'],
};

interface RawInput { units: string }
interface ParsedInput { units: number }
interface RawOutput { total: string }
interface ParsedOutput { total: number }

function deferred() {
  let release!: () => void;
  const promise = new Promise<void>(resolve => { release = resolve; });
  return { promise, release };
}

function schemas() {
  const nativeInput = vi.fn(() => Object.defineProperty({ ...wireInput }, '~standard', {
    value: { validate: () => ({ issues: [] }) },
  }));
  const nativeOutput = vi.fn(() => wireOutput);
  const input: StandardSchemaV1<RawInput, ParsedInput> = {
    '~standard': {
      version: 1,
      vendor: 'test-validator',
      async validate(value) {
        const units = Number((value as RawInput).units);
        return units > 0 ? { value: { units } } : { issues: [
          { message: 'Units must be positive', path: [{ key: 'units' }] },
          { message: 'Invalid allocation', path: ['options/~names', 0] },
        ] };
      },
      jsonSchema: {
        input: nativeInput,
        output: () => { throw new Error('An input declaration must use the input schema'); },
      },
    },
  };
  const output: StandardSchemaV1<RawOutput, ParsedOutput> = {
    '~standard': {
      version: 1,
      vendor: 'test-validator',
      async validate(value) {
        const total = Number((value as RawOutput).total);
        return total >= 0 ? { value: { total } } : { issues: [{ message: 'Total must be nonnegative', path: ['total'] }] };
      },
      jsonSchema: {
        input: () => { throw new Error('An output declaration must use the output schema'); },
        output: nativeOutput,
      },
    },
  };
  return { input, output, nativeInput, nativeOutput };
}

describe('APCore.define', () => {
  it.each(['input', 'output'] as const)('retains a thrown %s validator cause for local diagnostics', async (direction) => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const { input, output } = schemas();
    const sensitiveValue = 'private-validator-payload';
    const cause = new TypeError(sensitiveValue);
    if (direction === 'input') vi.spyOn(input['~standard'], 'validate').mockImplementation(() => { throw cause; });
    else vi.spyOn(output['~standard'], 'validate').mockRejectedValue(cause);
    const module = await client.define({ id, description: 'Quote an order', input, output,
      execute: ({ units }) => ({ total: String(units) }) });

    const failure = module.invoke({ units: '2' });
    await expect(failure).rejects.toMatchObject({
      code: 'SCHEMA_VALIDATION_ERROR',
      userFixable: false,
      validatorCause: cause,
    });
    const error: unknown = await failure.catch((failure: unknown) => failure);
    const json = JSON.parse(JSON.stringify(error));
    expect(json.cause).toBeUndefined();
    expect(json.user_fixable).toBe(false);
    expect(json.ai_guidance).toContain('validator failed with an internal error');
    expect(json.ai_guidance).not.toContain('ask the user for valid input');
    expect(json.details.errors).toEqual([{ path: '', message: 'Standard Schema validator failed', keyword: 'standardSchema' }]);
    expect(JSON.stringify(error)).not.toContain(sensitiveValue);
    expect(inspect(error)).not.toContain(sensitiveValue);
    if (direction === 'input') {
      const report = await module.validate({ units: '2' });
      expect(report).toMatchObject({
        valid: false,
        errors: [expect.objectContaining({
          code: 'SCHEMA_VALIDATION_ERROR',
          user_fixable: false,
          ai_guidance: expect.stringContaining('inspect the module'),
        })],
      });
      expect(JSON.stringify(report)).not.toContain(sensitiveValue);
    }
  });

  it('infers the types on both sides of validation and registers canonical schemas for both entry points', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const { input, output, nativeInput, nativeOutput } = schemas();
    const module = await client.define({ id, description: 'Quote an order', readonly: true, input, output, execute(args) {
      expectTypeOf(args).toEqualTypeOf<ParsedInput>();
      return { total: String(args.units * 2) };
    } });
    expectTypeOf(module).toEqualTypeOf<BoundModule<RawInput, ParsedOutput>>();
    expectTypeOf(module.invoke).parameter(0).not.toEqualTypeOf<ParsedInput>();
    expect(module.id).toBe(id);
    expect(nativeInput).toHaveBeenCalledExactlyOnceWith({ target: 'draft-2020-12' });
    expect(nativeOutput).toHaveBeenCalledExactlyOnceWith({ target: 'draft-2020-12' });
    await expect(module.invoke({ units: '2.5' })).resolves.toEqual({ total: 5 });
    await expect(client.call(id, { units: '2.5' })).resolves.toEqual({ total: 5 });
    await expect(client.stream(id, { units: '2.5' }).next()).resolves.toMatchObject({ value: { total: 5 } });
    expect(client.getCallableDefinition(id)).toMatchObject({ inputSchema: wireInput, outputSchema: wireOutput });
    expect(client.registry.getDefinition(id)).toMatchObject({ annotations: { readonly: true } });
  });

  it('awaits registration and uses an explicit schema in place of native conversion', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const { input, output, nativeInput, nativeOutput } = schemas();
    let finish!: (errors: string[]) => void;
    client.registry.setValidator({ validate: () => new Promise(resolve => { finish = resolve; }) });
    const typedInput = { '~standard': { ...input['~standard'], jsonSchema: undefined } };
    const handle = client.define({
      id, description: 'Quote an order', input: typedInput, output, inputSchema: wireInput, outputSchema: wireOutput,
      execute: ({ units }) => ({ total: String(units) }),
    });
    expect(client.registry.get(id)).toBeNull();
    finish([]);
    await expect(handle).resolves.toMatchObject({ id });
    expect(client.registry.get(id)).not.toBeNull();
    expect(nativeInput).not.toHaveBeenCalled();
    expect(nativeOutput).not.toHaveBeenCalled();
  });

  it('rejects a stale handle while leaving ordinary calls and preflight on the replacement', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const { input, output } = schemas();
    const original = await client.define({ id, description: 'Quote an order', input, output,
      execute: ({ units }) => ({ total: String(units) }) });
    expect(client.registry.unregister(id)).toBe(true);
    const replacement = vi.fn(() => ({ total: 'different result type' }));
    const preflight = vi.fn(() => []);
    await client.register(id, {
      description: 'Replacement quote', inputSchema: wireInput,
      outputSchema: Type.Object({ total: Type.String() }), execute: replacement, preflight,
    });

    await expect(original.invoke({ units: '2' })).rejects.toMatchObject({ code: 'MODULE_NOT_FOUND' });
    expect(await original.validate({ units: '2' })).toMatchObject({
      valid: false, errors: [expect.objectContaining({ code: 'MODULE_NOT_FOUND' })],
    });
    expect(replacement).not.toHaveBeenCalled();
    expect(preflight).not.toHaveBeenCalled();
    await expect(client.call(id, { units: '2' })).resolves.toEqual({ total: 'different result type' });
    expect((await client.validate(id, { units: '2' })).valid).toBe(true);
    expect(preflight).toHaveBeenCalledOnce();
  });

  it.each(['pre_execute', 'post_validation'] as const)('rejects replacement while authorization waits in %s', async phase => {
    const authorizationEntered = deferred();
    const authorizationReleased = deferred();
    let paused = false;
    const authorizer = new CallbackAuthorizer(async (request) => {
      if (!paused && request.phase === phase) {
        paused = true;
        authorizationEntered.release();
        await authorizationReleased.promise;
      }
      return { verdict: 'allow' };
    });
    const client = new APCore({ authorizer, auditSink: new InMemoryAuditSink() });
    const { input, output } = schemas();
    const execute = vi.fn(({ units }: ParsedInput) => ({ total: String(units) }));
    const original = await client.define({ id, description: 'Quote an order', input, output, execute });
    const replacement = vi.fn(() => ({ total: 'different result type' }));

    const obsolete = original.invoke({ units: '2' });
    try {
      await authorizationEntered.promise;
      expect(client.registry.unregister(id)).toBe(true);
      await client.register(id, {
        description: 'Replacement quote', inputSchema: wireInput,
        outputSchema: Type.Object({ total: Type.String() }), execute: replacement,
      });
    } finally {
      authorizationReleased.release();
    }
    await expect(obsolete).rejects.toMatchObject({ code: 'MODULE_NOT_FOUND' });
    expect(execute).not.toHaveBeenCalled();
    expect(replacement).not.toHaveBeenCalled();
    await expect(client.call(id, { units: '2' })).resolves.toEqual({ total: 'different result type' });
  });

  it('keeps a completed validation from certifying an unregistered generation', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const { input, output } = schemas();
    const schema = input['~standard'];
    const validationStarted = deferred();
    const validationReleased = deferred();
    const slowInput = { '~standard': { ...schema, async validate(value: unknown) {
      validationStarted.release();
      await validationReleased.promise;
      return schema.validate(value);
    } } };
    const execute = vi.fn(({ units }: ParsedInput) => ({ total: String(units) }));
    const original = await client.define({ id, description: 'Quote an order', input: slowInput, output, execute });
    const originalRegistration = client.registry.get(id);

    const preflight = original.validate({ units: '2' });
    try {
      await validationStarted.promise;
      expect(client.registry.unregister(id)).toBe(true);
      await client.register(id, originalRegistration);
    } finally {
      validationReleased.release();
    }

    await expect(preflight).resolves.toMatchObject({ valid: false, errors: [expect.objectContaining({ code: 'MODULE_NOT_FOUND' })] });
    await expect(original.invoke({ units: '2' })).rejects.toMatchObject({ code: 'MODULE_NOT_FOUND' });
    expect(execute).not.toHaveBeenCalled();
    await expect(client.call(id, { units: '2' })).resolves.toEqual({ total: 2 });
  });

  it('rejects declarations without compatible validation and export contracts', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const { input, output } = schemas();
    const options = { id, description: 'Quote an order', input, output, execute: () => ({ total: '0' }) };
    const validationOnly = { '~standard': { ...input['~standard'], jsonSchema: undefined } };
    await expect(client.define({ ...options, input: validationOnly })).rejects.toThrow('Supply inputSchema explicitly');
    await expect(client.define({ ...options, inputSchema: { $schema: 'http://json-schema.org/draft-07/schema#' } }))
      .rejects.toThrow('must use Draft 2020-12');
    const wrongVersion = { '~standard': { ...input['~standard'], version: 2 } } as unknown as typeof input;
    await expect(client.define({ ...options, input: wrongVersion })).rejects.toThrow('must implement Standard Schema v1');
    await expect(client.define({ ...options, execute: null as unknown as typeof options.execute }))
      .rejects.toThrow('requires an execute function');
    expect(client.registry.get(id)).toBeNull();
  });

  it('exposes safe Standard Schema issues and retains vendor diagnostics locally', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const { input, output } = schemas();
    const execute = vi.fn(() => ({ total: '-1' }));
    const module = await client.define({
      id, description: 'Quote an order', input, output, execute,
      inputSchema: { ...wireInput, allOf: [{ properties: { units: { minLength: 1 } } }] },
      outputSchema: { ...wireOutput, allOf: [{ properties: { total: { minimum: 0 } } }] },
    });
    const errors = [
      { path: '/units', message: 'Value does not satisfy the Standard Schema validator', keyword: 'standardSchema' },
      { path: '', message: 'Value does not satisfy the Standard Schema validator', keyword: 'standardSchema' },
    ];
    const preflight = await module.validate({ units: '0' });
    expect(preflight.valid).toBe(false);
    expect(preflight.errors).toContainEqual(expect.objectContaining({ code: 'SCHEMA_VALIDATION_ERROR', details: { errors } }));
    const failure = await module.invoke({ units: '0' }).catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(StandardValidationError);
    if (!(failure instanceof StandardValidationError)) throw new Error('Expected Standard Schema error');
    expect(failure.name).toBe('StandardValidationError');
    expect(failure.userFixable).toBe(true);
    expect(failure.validatorIssues?.[1]).toEqual({ path: ['options/~names', 0], message: 'Invalid allocation' });
    expect(failure.toJSON()).toMatchObject({ code: 'SCHEMA_VALIDATION_ERROR', details: { errors } });
    for (const diagnostic of [preflight, failure.toJSON(), inspect(failure)]) {
      expect(JSON.stringify(diagnostic)).not.toMatch(/Units must be positive|options|Invalid allocation/);
    }
    await expect(client.call(id, { units: 1 })).rejects.toMatchObject({ code: 'SCHEMA_VALIDATION_ERROR' });
    expect(execute).not.toHaveBeenCalled();
    await expect(module.invoke({ units: '1' })).rejects.toMatchObject({
      code: 'SCHEMA_VALIDATION_ERROR',
      userFixable: false,
      aiGuidance: expect.stringContaining('module output'),
      details: { errors: [{ path: '/total', message: 'Value does not satisfy the Standard Schema validator' }] },
    });
  });

  it('uses detached normalized input for final evaluation, approval and execution', async () => {
    const registry = new Registry();
    const approved: unknown[] = [];
    const evaluate = vi.fn((request: AuthorizationRequest) => {
      const args = request.inputs!;
      const units = args['units'];
      Reflect.set(args, 'units', 100);
      return { verdict: units === 6 ? 'require_approval' : 'deny' } as const;
    });
    class RecordingApproval extends InMemoryApprovalHandler {
      override async requestApproval(request: ApprovalRequest) {
        approved.push(request.arguments['units']);
        Reflect.set(request.arguments, 'units', 200);
        return super.requestApproval(request);
      }
    }
    const executor = new Executor({
      registry,
      authorizer: new CallbackAuthorizer((request) =>
        request.phase === 'post_validation' ? evaluate(request) : { verdict: 'allow_conditional' }),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new RecordingApproval('approved'),
      normalizers: [(_name, args) => ({ units: String(Number(args['units']) * 2) })],
    });
    const client = new FullAPCore({ registry, executor });
    const { input, output } = schemas();
    const execute = vi.fn(({ units }: ParsedInput) => ({ total: String(units) }));
    const module = await client.define({ id, description: 'Quote an order', input, output, execute });
    await expect(module.invoke({ units: '3' })).resolves.toEqual({ total: 6 });
    expect(evaluate).toHaveBeenCalledOnce();
    expect(approved).toEqual([6]);
    expect(execute).toHaveBeenCalledExactlyOnceWith({ units: 6 }, expect.anything());
    await expect(module.invoke({ units: '4' })).rejects.toMatchObject({ code: 'ACL_DENIED' });
    expect(approved).toHaveLength(1);
    expect(execute).toHaveBeenCalledOnce();
  });

  it('checks Standard Schema after normalization and before declared approval and dispatch', async () => {
    const registry = new Registry();
    const observations: unknown[] = [];
    class RecordingApproval extends InMemoryApprovalHandler {
      override async requestApproval(request: ApprovalRequest) {
        observations.push(['approval', request.arguments['units']]);
        return super.requestApproval(request);
      }
    }
    const executor = new Executor({
      registry,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new RecordingApproval('approved'),
      normalizers: [(_name, args) => {
        observations.push(['normalize', args['units']]);
        return { units: '4' };
      }],
    });
    const client = new FullAPCore({ registry, executor });
    const { input, output } = schemas();
    const module = await client.define({
      id, description: 'Quote an order', input, output, annotations: { requiresApproval: true },
      execute: ({ units }) => {
        observations.push(['execute', units]);
        return { total: String(units) };
      },
    });
    await expect(module.invoke({ units: '2' })).resolves.toEqual({ total: 4 });
    expect(observations).toEqual([['normalize', '2'], ['approval', 4], ['execute', 4]]);
  });

  it('rejects a strategy bypass and rejects non-wire results', async () => {
    const registry = new Registry();
    const oldOptions = { registry, strategy: 'minimal' };
    expect(() => new Executor(oldOptions)).toThrow(expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' }));
    const { input } = schemas();
    const execute = vi.fn(() => ({ total: '1' }));

    const normalClient = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const invalidOutput: StandardSchemaV1<RawOutput, { time: Date }> = {
      '~standard': { version: 1, vendor: 'test-validator', validate: () => ({ value: { time: new Date() } }) },
    };
    const nonWire = await normalClient.define({
      id, description: 'Quote an order', input, output: invalidOutput, outputSchema: wireOutput, execute,
    });
    await expect(nonWire.invoke({ units: '1' })).rejects.toMatchObject({
      code: 'SCHEMA_VALIDATION_ERROR',
      userFixable: false,
      aiGuidance: expect.stringContaining('module output'),
    });
  });
});


it('previews a typed handle through governed validation without dispatch', async () => {
  const client = APCore.inMemory({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
  const { input, output } = schemas();
  const execute = vi.fn(() => ({ total: '2' }));
  const preview = vi.fn(() => ({ changes: [] }));
  const bound = await client.define({ id, description: 'Quote', input, output, inputSchema: wireInput,
    outputSchema: wireOutput, execute, preview });
  await expect(bound.preview({ units: '2' })).resolves.toEqual({ changes: [] });
  expect(preview).toHaveBeenCalledOnce();
  expect(execute).not.toHaveBeenCalled();
});
