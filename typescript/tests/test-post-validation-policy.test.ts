import { readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { join } from 'node:path';
import { Kind, Type, TypeRegistry } from '@sinclair/typebox';
import { describe, expect, it, vi } from 'vitest';
import {
  CancelToken,
  Context,
  createAnnotations,
  Executor,
  ModuleError,
  Registry,
  STREAMING_MARKER,
  type ApprovalRequest,
} from '../src/index.js';
import { InMemoryApprovalHandler } from '../src/approval.js';
import { InMemoryAuditSink } from '../src/audit.js';
import { AllowAllAuthorizer, CallbackAuthorizer, type AccessDecision, type AuthorizationRequest } from '../src/authorizer.js';
import type { OutcomeObserver } from '../src/resources.js';
import { findFixturesRoot } from './spec-repo.js';

interface Case {
  id: string;
  entry: 'call' | 'stream' | 'preflight' | 'resume';
  verdict: 'allow' | 'deny' | 'require_approval' | 'throw';
  requires_approval?: boolean;
  rewrite_amount?: number;
  inputs?: Record<string, unknown>;
  retry_inputs?: Record<string, unknown>;
  expected: {
    module_starts: number;
    evaluated_amount: number | null;
    approval_requests: number;
    approved_amount?: number;
    requires_approval?: boolean;
    resume_checks?: number;
    error_code?: string;
  };
}

const fixture = JSON.parse(readFileSync(join(findFixturesRoot(), 'post_validation_policy.json'), 'utf8')) as {
  driver_contract: {
    module_id: string;
    module_version: string;
    input_schema: Record<string, unknown>;
    business_input: Record<string, unknown>;
  };
  test_cases: Case[];
};

const { module_id: moduleId, module_version: version, input_schema: inputSchema, business_input: input } = fixture.driver_contract;

async function makeRegistry(requiresApproval = false) {
  const registry = new Registry();
  const execute = vi.fn(async (args: Record<string, unknown>) => args);
  const stream = vi.fn(async function* (args: Record<string, unknown>) { yield args; });
  const preview = vi.fn(() => null);
  await registry.register(moduleId, {
    [STREAMING_MARKER]: true,
    description: 'Return validated arguments',
    inputSchema,
    outputSchema: inputSchema,
    annotations: createAnnotations({ streaming: true, requiresApproval }),
    execute,
    stream,
    preview,
  }, version);
  return { registry, execute, stream, preview };
}

class RecordingApprovalHandler extends InMemoryApprovalHandler {
  readonly request = vi.fn((request: ApprovalRequest) => super.requestApproval(request));
  readonly verify = vi.fn(super.verifyApproval.bind(this));

  override async requestApproval(request: ApprovalRequest) {
    return this.request(request);
  }

  override async verifyApproval(...args: Parameters<InMemoryApprovalHandler['verifyApproval']>) {
    return this.verify(...args);
  }

  approvePending(): string {
    const credential = this.lastIssuedCredential;
    const binding = this.request.mock.lastCall?.[0].binding;
    if (!credential || !binding) throw new Error('Expected a pending approval with an invocation binding');
    this.issueGrant(credential, binding);
    return credential;
  }
}

function postAuthorizer(evaluate: (request: AuthorizationRequest) => AccessDecision | Promise<AccessDecision>) {
  return new CallbackAuthorizer((request) =>
    request.phase === 'post_validation' ? evaluate(request) : { verdict: 'allow_conditional' });
}

describe('post_validation_policy.json', () => {
  it.each(fixture.test_cases)('$id', async (testCase) => {
    const { registry, execute, stream } = await makeRegistry(testCase.requires_approval);
    const evaluated: AuthorizationRequest[] = [];
    const approval = new RecordingApprovalHandler(testCase.entry === 'resume' ? 'pending' : 'approved');
    const amount = testCase.rewrite_amount;
    const executor = new Executor({
      registry,
      auditSink: new InMemoryAuditSink(),
      approvalHandler: approval,
      auditFailurePolicy: 'fail_open',
      authorizer: postAuthorizer((request) => {
        evaluated.push(request);
        if (testCase.verdict === 'throw') throw new Error('backend-canary');
        return { verdict: testCase.verdict };
      }),
      normalizers: amount === undefined ? [] : [(_id, args) => ({ ...args, amount })],
    });

    let observedError: unknown;
    let requiresApproval = false;
    const args = { ...input, ...testCase.inputs };
    try {
      if (testCase.entry === 'preflight') {
        requiresApproval = (await executor.validate(moduleId, args)).requiresApproval;
      } else if (testCase.entry === 'stream') {
        for await (const _chunk of executor.stream(moduleId, args)) { /* drain */ }
      } else if (testCase.entry === 'resume') {
        await expect(executor.call(moduleId, args)).rejects.toMatchObject({ code: 'APPROVAL_PENDING' });
        await executor.call(moduleId, { ...args, ...testCase.retry_inputs, _approval_token: approval.approvePending() });
      } else {
        await executor.call(moduleId, args);
      }
    } catch (error) {
      observedError = error;
    }

    const expected = testCase.expected;
    expect(execute.mock.calls.length + stream.mock.calls.length).toBe(expected.module_starts);
    const evaluatedAmount = testCase.entry === 'preflight' && amount !== undefined ? amount : expected.evaluated_amount;
    expect(evaluated.at(-1)?.inputs?.amount ?? null).toBe(evaluatedAmount);
    expect(approval.request).toHaveBeenCalledTimes(expected.approval_requests);
    if ('approved_amount' in expected) {
      expect(approval.request.mock.lastCall?.[0].arguments.amount).toBe(expected.approved_amount);
    }
    if ('requires_approval' in expected) expect(requiresApproval).toBe(expected.requires_approval);
    if (expected.resume_checks !== undefined) expect(approval.verify).toHaveBeenCalledTimes(expected.resume_checks);
    if ('error_code' in expected) {
      const code = expected.error_code === 'POLICY_DENIED' ? 'ACL_DENIED' : expected.error_code;
      expect(observedError).toMatchObject({ code });
      expect(JSON.stringify(observedError)).not.toContain('backend-canary');
    } else if (expected.evaluated_amount === null) {
      expect(observedError).toBeInstanceOf(ModuleError);
    } else {
      expect(observedError).toBeUndefined();
    }
    for (const request of evaluated) {
      expect(request.moduleVersion).toBe(version);
      expect(request.inputs).not.toHaveProperty('_approval_token');
      expect(request.canonicalArgsDigest).toMatch(/^[0-9a-f]{64}$/);
    }
    for (const [request] of approval.request.mock.calls) {
      expect(request.moduleVersion).toBe(version);
      expect(request.canonicalArgsDigest).toMatch(/^[0-9a-f]{64}$/);
      expect(request.arguments).not.toHaveProperty('_approval_token');
    }
  });
});

describe('post-validation policy executor integration', () => {

  it('does not expose an ACL-rejected preflight to the evaluator or preview', async () => {
    const { registry, preview } = await makeRegistry();
    const evaluate = vi.fn(() => ({ verdict: 'allow' as const }));
    const executor = new Executor({
      registry,
      auditSink: new InMemoryAuditSink(),
      authorizer: new CallbackAuthorizer(req => req.phase === 'pre_execute' ? { verdict: 'deny' } : evaluate()),
    });
    const report = await executor.validate(moduleId, input);
    expect(report.valid).toBe(false);
    expect(evaluate).not.toHaveBeenCalled();
    expect(preview).not.toHaveBeenCalled();
  });

  it('discloses independently detached validated inputs to preflight and preview', async () => {
    const registry = new Registry();
    const businessArgs = { nested: { amount: 10 } };
    const schema = Type.Object({ nested: Type.Object({ amount: Type.Number() }) });
    const preflight = vi.fn((args: typeof businessArgs) => {
      expect(args.nested.amount).toBe(10);
      args.nested.amount = 30;
      return [];
    });
    const preview = vi.fn((args: typeof businessArgs) => {
      expect(args.nested.amount).toBe(10);
      return null;
    });
    await registry.register(moduleId, {
      description: 'Preview validated inputs', inputSchema: schema, outputSchema: schema,
      execute: (args: typeof businessArgs) => args, preflight, preview,
    });
    const executor = new Executor({
      registry,
      auditSink: new InMemoryAuditSink(),
      authorizer: postAuthorizer(async (request) => {
        expect(request.inputs).toEqual({ nested: { amount: 10 } });
        await Promise.resolve();
        businessArgs.nested.amount = 20;
        return { verdict: 'allow' };
      }),
    });
    const report = await executor.validate(moduleId, businessArgs);
    expect(report.valid).toBe(true);
    expect(report.checks.flatMap(check => check.warnings ?? [])).toEqual([]);
    expect(preflight).toHaveBeenCalledOnce();
    expect(preview).toHaveBeenCalledOnce();
    expect(businessArgs.nested.amount).toBe(20);
  });

  it('gives preflight and preview independently detached caller contexts', async () => {
    const registry = new Registry();
    const preflight = vi.fn((_args: unknown, context: Context) => {
      Reflect.set(context, 'callerId', 'replacement.caller');
      return [];
    });
    const preview = vi.fn((_args: unknown, context: Context) => {
      expect(context.callerId).toBeNull();
      return null;
    });
    await registry.register(moduleId, {
      description: 'Probe preflight binding', inputSchema, outputSchema: inputSchema,
      execute: (args: Record<string, unknown>) => args, preflight, preview,
    });
    const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const report = await executor.validate(moduleId, input);
    expect(report.valid).toBe(true);
    expect(preflight).toHaveBeenCalledOnce();
    expect(preview).toHaveBeenCalledOnce();
    expect(report.checks.flatMap(check => check.warnings ?? [])).toEqual([]);
  });

  it('withholds preview when authorization changes the declared caller', async () => {
    const { registry, preview } = await makeRegistry();
    const executor = new Executor({
      registry,
      auditSink: new InMemoryAuditSink(),
      authorizer: postAuthorizer((request) => {
        Reflect.set(request.context, 'callerId', 'replacement.caller');
        return { verdict: 'allow' };
      }),
    });
    const report = await executor.validate(moduleId, input);
    expect(report.valid).toBe(false);
    expect(report.errors).toContainEqual(expect.objectContaining({ code: 'POLICY_EVALUATION_ERROR' }));
    expect(preview).not.toHaveBeenCalled();
  });

  it('prevents outcome observer from observing or recovering a rejected policy', async () => {
    const { registry, execute, stream } = await makeRegistry();
    const observe = vi.fn();
    const observer: OutcomeObserver = { observe };
    const executor = new Executor({
      registry,
      auditSink: new InMemoryAuditSink(),
      outcomeObservers: [observer],
      authorizer: postAuthorizer(() => ({ verdict: 'deny' })),
    });
    await expect(executor.call(moduleId, input)).rejects.toMatchObject({ code: 'ACL_DENIED' });
    await expect(executor.stream(moduleId, input).next()).rejects.toMatchObject({ code: 'ACL_DENIED' });
    expect(observe).not.toHaveBeenCalled();
    expect(execute).not.toHaveBeenCalled();
    expect(stream).not.toHaveBeenCalled();
  });

  it('dispatches the validated stream input even if the Authorizer modifies its snapshot', async () => {
    const { registry, stream } = await makeRegistry();
    const executor = new Executor({
      registry,
      auditSink: new InMemoryAuditSink(),
      authorizer: postAuthorizer((request) => {
        Reflect.set(request.inputs!, 'amount', 50);
        return { verdict: 'allow' };
      }),
    });
    const iterator = executor.stream(moduleId, input);
    expect((await iterator.next()).value).toEqual(input);
    expect((await iterator.next()).done).toBe(true);
    expect(stream.mock.lastCall?.[0]).toEqual(input);
  });

  it('does not turn caller cancellation into an authorization fault', async () => {
    const { registry, execute } = await makeRegistry();
    const token = new CancelToken();
    const executor = new Executor({
      registry,
      auditSink: new InMemoryAuditSink(),
      authorizer: postAuthorizer(() => {
        token.cancel();
        return { verdict: 'allow' };
      }),
    });
    await expect(executor.call(moduleId, input, Context.create(null, null, token)))
      .rejects.toMatchObject({ code: 'EXECUTION_CANCELLED' });
    expect(execute).not.toHaveBeenCalled();
  });

  it('binds a custom post-validation Authorizer to one executor', async () => {
    const { registry } = await makeRegistry();
    const restricted = new Executor({
      registry,
      auditSink: new InMemoryAuditSink(),
      authorizer: postAuthorizer(() => ({ verdict: 'deny' })),
    });
    const allowed = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    await expect(restricted.call(moduleId, input)).rejects.toMatchObject({ code: 'ACL_DENIED' });
    await expect(allowed.call(moduleId, input)).resolves.toEqual(input);
  });

  it('rejects a supplied resume credential without a governed approval handler', async () => {
    const { registry, execute } = await makeRegistry();
    const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    await expect(executor.call(moduleId, { ...input, _approval_token: 'legacy-token' }))
      .rejects.toMatchObject({ code: 'APPROVAL_DENIED' });
    expect(execute).not.toHaveBeenCalled();
  });

  it('hashes the approved JSON-shaped values with UTF-16 ordering and signed-zero preservation', async () => {
    const registry = new Registry();
    const echo = (args: Record<string, unknown>) => args;
    await registry.register(moduleId, {
      description: 'Return the supplied JSON values', inputSchema: { type: 'object' }, outputSchema: { type: 'object' }, execute: echo,
    });
    const approval = new RecordingApprovalHandler('approved');
    const executor = new Executor({
      registry,
      auditSink: new InMemoryAuditSink(),
      approvalHandler: approval,
      authorizer: postAuthorizer(() => ({ verdict: 'require_approval' })),
    });
    const result = await executor.call(moduleId, { '2': 7, '10': -0, '\u{10400}': 0.25, '\uE000': true });
    const expected = createHash('sha256')
      .update('{"10":f8000000000000000;,"2":i7;,"\u{10400}":f3fd0000000000000;,"\uE000":true}')
      .digest('hex');
    expect(approval.request.mock.lastCall?.[0].canonicalArgsDigest).toBe(expected);
    expect(Object.is(result['10'], -0)).toBe(true);
  });

  it.each([false, true])('binds exactly the TypeBox-validated input when a validator retains a reference (%s)',
    async (mutateAfterValidation) => {
      const kind = 'Test:NormalizePolicyInput';
      let checked: { message: string } | null = null;
      TypeRegistry.Set(kind, (_schema, value) => {
        if (value === null || typeof value !== 'object' || !('message' in value) || typeof value.message !== 'string') return false;
        checked = value as { message: string };
        checked.message = checked.message.trim();
        return true;
      });
      try {
        const registry = new Registry();
        const echo = (args: Record<string, unknown>) => args;
        const schema = Type.Unsafe({ [Kind]: kind, type: 'object' });
        await registry.register(moduleId, {
          description: 'Return the validated inputs', inputSchema: schema,
          outputSchema: Type.Object({ message: Type.String() }), execute: echo,
        });
        const approval = new RecordingApprovalHandler('pending');
        const executor = new Executor({
          registry,
          auditSink: new InMemoryAuditSink(),
          approvalHandler: approval,
          auditFailurePolicy: 'fail_open',
          authorizer: postAuthorizer(async (request) => {
            expect(request.inputs).toEqual({ message: 'hello' });
            await Promise.resolve();
            if (checked && mutateAfterValidation) checked.message = 'changed after validation';
            return { verdict: 'require_approval' };
          }),
        });
        await expect(executor.call(moduleId, { message: '  hello  ' }))
          .rejects.toMatchObject({ code: 'APPROVAL_PENDING' });
        const expected = createHash('sha256').update('{"message":"hello"}').digest('hex');
        expect(approval.request.mock.lastCall?.[0].canonicalArgsDigest).toBe(expected);
        expect(approval.request.mock.lastCall?.[0].arguments).toEqual({ message: 'hello' });
        const credential = approval.approvePending();
        const result = await executor.call(moduleId, { message: 'hello ', _approval_token: credential });
        expect(approval.verify.mock.lastCall?.[1].canonicalArgsDigest).toBe(expected);
        await expect(executor.call(moduleId, { message: 'hello ', _approval_token: credential }))
          .rejects.toMatchObject({ code: 'APPROVAL_DENIED' });
        expect(result).toEqual({ message: 'hello' });
      } finally {
        TypeRegistry.Delete(kind);
      }
    });

  it.each(['call', 'streamWithCompletion'] as const)('bounds post-validation authorization in %s by the invocation deadline', async (entry) => {
    vi.useFakeTimers();
    try {
      const { registry, execute } = await makeRegistry();
      let signal: AbortSignal | undefined;
      let authorizationStarted!: () => void;
      const started = new Promise<void>(resolve => { authorizationStarted = resolve; });
      const executor = new Executor({
        registry,
        auditSink: new InMemoryAuditSink(),
        authorizer: postAuthorizer(async (request) => {
          signal = request.context.cancelToken?.signal;
          authorizationStarted();
          await new Promise<void>(resolve => signal?.addEventListener('abort', () => resolve(), { once: true }));
          return { verdict: 'allow' };
        }),
      });
      const context = Context.create(null, null, null, {}, null, (Date.now() + 25) / 1000);
      const stream = entry === 'streamWithCompletion' ? executor.streamWithCompletion(moduleId, input, context) : null;
      const result = expect(stream ? stream.chunks.next() : executor.call(moduleId, input, context)).rejects.toMatchObject({
        code: 'MODULE_TIMEOUT',
      });
      await started;
      await vi.advanceTimersByTimeAsync(25);
      await result;
      if (stream) await expect(stream.completion).resolves.toMatchObject({ reason: 'timed_out', errorCode: 'MODULE_TIMEOUT' });
      expect(signal?.aborted).toBe(true);
      expect(execute).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });
});
