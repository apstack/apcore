import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { findFixturesRoot } from './spec-repo.js';
import { describe, expect, it, vi } from 'vitest';
import {
  APCore,
  AllowAllAuthorizer,
  ApprovalPendingError,
  CallBudgetExceededError,
  CallbackAuthorizer,
  CancelToken,
  Context,
  ErrorCodeCollisionError,
  ErrorCodeRegistry,
  ErrorCodes,
  ExecutionCancelledError,
  Executor,
  FakeClock,
  InMemoryApprovalHandler,
  InMemoryAuditSink,
  ModuleTimeoutError,
  Registry,
  ScopedApprovalStore,
  canonicalArgsDigest,
  canonicalizeAuthorityScope,
  createAnnotations,
  createApprovalResult,
  createApprovalScope,
  createIdentity,
  createScopedApprovalBinding,
  defineCapability,
  projectSafeOutcomeForModel,
  type ApprovalBinding,
  type ApprovalConsumeResult,
  type ApprovalHandler,
  type ApprovalRequest,
  type ApprovalResult,
  type ApprovalVerification,
  type AuthorizationRequest,
  type StandardSchemaV1,
} from '../src/index.js';
import { awaitContextOperation, awaitExecution } from '../src/cancel.js';
import { compileBoundEntry, compileEntryScope, BoundEntry } from '../src/entry.js';
import { NoopAuditSink as DirectNoopAuditSink } from '../src/audit.js';
import { APCore as FullAPCore } from './fixtures/node-host.js';

const allow = new AllowAllAuthorizer();

describe('0.35 core contract regressions', () => {
  it('defineCapability preserves version, tags, and examples through registration', async () => {
    const def = defineCapability({
      id: 'math.add',
      version: '2.0.0',
      tags: ['math'],
      examples: [{ title: '1+2', inputs: { a: 1 }, output: { sum: 3 } }],
      description: 'Add',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({ sum: 3 }),
    });
    expect(def.version).toBe('2.0.0');
    expect((def.module as unknown as Record<string, unknown>)['version']).toBe('2.0.0');
    expect((def.module as unknown as Record<string, unknown>)['tags']).toEqual(['math']);
    expect((def.module as unknown as Record<string, unknown>)['examples']).toHaveLength(1);

    const app = new APCore();
    await app.register(def);
    const descriptor = app.registry.getDefinition('math.add')!;
    expect(descriptor.version).toBe('2.0.0');
    expect(descriptor.tags).toEqual(['math']);
    expect(descriptor.examples).toHaveLength(1);
    expect(app.listModules({ tags: ['math'] })).toEqual(['math.add']);
  });

  it('rejects a discarding audit sink with CONFIG_INVALID', () => {
    expect(() => new APCore({ auditSink: new DirectNoopAuditSink() })).toThrow(
      expect.objectContaining({ code: 'CONFIG_INVALID' }),
    );
    expect(
      () =>
        new APCore({
          auditSink: { discardsRecords: true, record: () => ({ acknowledged: true }) },
        }),
    ).toThrow(expect.objectContaining({ code: 'CONFIG_INVALID' }));
    expect(() => APCore.local({ auditSink: new DirectNoopAuditSink() })).toThrow(
      expect.objectContaining({ code: 'CONFIG_INVALID' }),
    );
  });

  it('exposes compileBoundEntry and entry authorizers from apcore-js/runtime', async () => {
    const runtime = (await import('../src/runtime.js')) as Record<string, unknown>;
    for (const name of [
      'compileBoundEntry',
      'compileEntryScope',
      'BoundEntry',
      'PublicEntryAuthorizer',
      'ScopedAuthorizer',
    ]) {
      expect(typeof runtime[name], name).toBe('function');
    }
  });

  it('uses GENERAL_INVALID_INPUT in MODEL_SAFE_MESSAGES', () => {
    expect(
      projectSafeOutcomeForModel({
        status: 'failed',
        executionState: 'not_executed',
        retryable: false,
        error: { code: 'GENERAL_INVALID_INPUT', message: 'bad arg' },
      })['error'],
    ).toMatchObject({ code: 'GENERAL_INVALID_INPUT', message: 'Invalid input' });
    expect(
      projectSafeOutcomeForModel({
        status: 'failed',
        executionState: 'not_executed',
        retryable: false,
        error: { code: 'INVALID_MODULE_ID', message: 'bad id' },
      })['error'],
    ).toMatchObject({ message: 'Invalid input' });
  });

  it('registers the six 0.35 framework codes in ErrorCodes and protects them from user collision', () => {
    const codes = [
      'AUDIT_PRE_DISPATCH_FAILED',
      'RESOURCE_ACQUISITION_FAILED',
      'TRANSACTION_BEGIN_FAILED',
      'TRANSACTION_COMMIT_FAILED',
      'TRANSACTION_COMMIT_UNKNOWN',
      'TRANSACTION_ROLLBACK_FAILED',
    ] as const;
    for (const code of codes) {
      expect((ErrorCodes as Record<string, string>)[code]).toBe(code);
      const registry = new ErrorCodeRegistry();
      expect(() => registry.register('user.mod', new Set([code]))).toThrow(ErrorCodeCollisionError);
    }
  });
});

describe('Public entry authorizer / EntryScope', () => {
  const publicSpec = (overrides: Record<string, unknown> = {}) => ({
    mode: 'public' as const,
    entryId: 'public:test',
    audit: 'required' as const,
    sinkPresent: true,
    publicCatalogueState: 'exact_public_readonly' as const,
    publicOpenWorld: false,
    allowedTargets: ['pub.read'],
    ...overrides,
  });

  const publicTargets = JSON.parse(
    readFileSync(join(findFixturesRoot(), 'public_entry_targets.json'), 'utf8'),
  ) as { test_cases: {
    id: string; allowed_targets: string[];
    descriptor_annotations?: { readonly: boolean; open_world: boolean };
    live_open_world?: boolean;
    grant_version?: string;
    expected: { allowed: boolean };
  }[] };

  it.each(publicTargets.test_cases)('$id', async (entryCase) => {
    const registry = new Registry();
    await registry.register('pub.read', {
      description: 'Public read',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      annotations: createAnnotations({ readonly: true, openWorld: entryCase.live_open_world ?? false }),
      execute: () => ({ ok: true }),
    }, undefined, entryCase.descriptor_annotations ? { annotations: entryCase.descriptor_annotations } : undefined);
    const entry = compileBoundEntry(registry, publicSpec({
      allowedTargets: entryCase.allowed_targets,
      openWorldGrants: entryCase.grant_version ? [
        { moduleId: 'pub.read', moduleVersion: entryCase.grant_version, resourceScope: 'read-api' },
      ] : [],
    }), Executor, { auditSink: new InMemoryAuditSink() });
    expect(entry.discover().items.length > 0).toBe(entryCase.expected.allowed);
    const outcome = await entry.invoke('pub.read', {});
    expect(outcome).toMatchObject({ status: entryCase.expected.allowed ? 'succeeded' : 'denied' });
  });

  it('confirms the exact remote scope and registry while the bound entry is open', async () => {
    const registry = new Registry();
    await registry.register('pub.read', {
      description: 'public read',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      annotations: createAnnotations({ readonly: true, openWorld: false }),
      execute: () => ({ ok: true }),
    });
    const bound = compileBoundEntry(registry, publicSpec(), Executor, {
      auditSink: new InMemoryAuditSink(),
    });
    expect(bound.remoteGovernanceReady).toBe(true);
    const targets = bound.scope.allowedTargets!;
    expect([...targets]).toEqual(['pub.read']);
    expect([...targets.entries()]).toEqual([['pub.read', 'pub.read']]);
    expect([...targets.keys()]).toEqual(['pub.read']);
    expect([...targets.values()]).toEqual(['pub.read']);
    targets.forEach((value, key, owner) => {
      expect(value).toBe(key);
      expect(owner).toBe(targets);
    });
    expect('add' in targets).toBe(false);

    const mismatched = new BoundEntry({
      registry: new Registry(),
      executor: bound.executor,
      scope: bound.scope,
    });
    expect(mismatched.remoteGovernanceReady).toBe(false);
    bound.close();
    expect(bound.remoteGovernanceReady).toBe(false);
  });

  it('configures extensions during assembly and preserves separately attached observers', async () => {
    const registry = new Registry();
    const executor = new Executor({ registry });
    const firstObserver = { observe: vi.fn() };
    const additionalObserver = { observe: vi.fn() };
    const normalizer = vi.fn((_id: string, inputs: Record<string, unknown>) => inputs);
    const normalizers = [normalizer];
    executor.configureExecutionExtensions({
      normalizers,
      admissionGuards: [],
      resourceFactories: [],
      unitOfWorkFactory: null,
      outcomeObservers: [firstObserver],
    });
    normalizers.length = 0;
    executor.addOutcomeObserver(additionalObserver);
    executor.configureExecutionExtensions({ outcomeObservers: [] });
    expect(executor.executionExtensions.normalizers).toEqual([normalizer]);
    expect(executor.executionExtensions.outcomeObservers).toEqual([additionalObserver]);

    await executor.validate('demo.missing', {});
    expect(() => executor.configureExecutionExtensions({ normalizers: [] }))
      .toThrow(expect.objectContaining({ code: 'CONFIG_INVALID' }));
  });

  it('enforces OR-merged live annotations instead of metadata overrides', async () => {
    const registry = new Registry();
    const execute = vi.fn(() => ({ ok: true }));
    await registry.register(
      'pub.read',
      {
        description: 'gated live module',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        annotations: createAnnotations({
          readonly: true,
          destructive: true,
          requiresApproval: true,
          openWorld: false,
        }),
        execute,
      },
      undefined,
      {
        annotations: {
          readonly: true,
          destructive: false,
          requires_approval: false,
          open_world: false,
        },
      },
    );
    const sink = new InMemoryAuditSink();
    const bound = compileBoundEntry(registry, publicSpec(), Executor, { auditSink: sink });
    await expect(bound.call('pub.read', {})).rejects.toMatchObject({ code: 'ACL_DENIED' });
    expect(execute).not.toHaveBeenCalled();
  });

  it('checks openWorld grants against the resolved moduleVersion, not the default descriptor', async () => {
    const registry = new Registry();
    const ann = createAnnotations({ readonly: true, openWorld: true });
    await registry.register(
      'pub.versioned',
      {
        description: 'v1',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        annotations: ann,
        execute: () => ({ v: '1.0.0' }),
      },
      '1.0.0',
    );
    await registry.registerVersionSlot(
      'pub.versioned',
      {
        description: 'v2',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        annotations: ann,
        execute: () => ({ v: '2.0.0' }),
      },
      '2.0.0',
    );
    const bound = compileBoundEntry(
      registry,
      publicSpec({
        publicOpenWorld: true,
        publicAllowOpenWorld: true,
        publicResourceScope: 'scope-1',
        allowedTargets: ['pub.versioned'],
        openWorldGrants: [
          { moduleId: 'pub.versioned', moduleVersion: '1.0.0', resourceScope: 'scope-1' },
        ],
      }),
      Executor,
      { auditSink: new InMemoryAuditSink() },
    );
    expect(Reflect.get(bound.scope, 'openWorldGrants')).toBeDefined();
    vi.spyOn(bound.executor, 'listCallable').mockReturnValue({
      items: [{ moduleId: 'pub.versioned', version: '1.0.0' }, { moduleId: 'pub.versioned', version: '2.0.0' }],
    } as ReturnType<typeof bound.executor.listCallable>);
    expect(bound.discover().items).toEqual([{ moduleId: 'pub.versioned', version: '1.0.0' }]);
    await expect(bound.preflight('pub.versioned', {}, undefined, '2.0.0')).resolves.toMatchObject({ valid: false });
    const allowed = bound.streamWithCompletion('pub.versioned', {}, undefined, '1.0.0');
    await expect(allowed.chunks.next()).resolves.toMatchObject({ value: { v: '1.0.0' } });
    await allowed.chunks.next();
    expect((await allowed.completion).reason).toBe('completed');
    const denied = bound.streamWithCompletion('pub.versioned', {}, undefined, '2.0.0');
    await expect(denied.chunks.next()).rejects.toMatchObject({ code: 'ACL_DENIED' });
    expect((await denied.completion).executionState).toBe('not_executed');
    await expect(bound.call('pub.versioned', {}, undefined, '2.0.0')).rejects.toMatchObject({
      code: 'ACL_DENIED',
    });
    await expect(bound.call('pub.versioned', {}, undefined, '1.0.0')).resolves.toEqual({
      v: '1.0.0',
    });
    await bound.close();
    expect(() => bound.streamWithCompletion('pub.versioned')).toThrow(/closed/);
  });

  it('denies destructive modules that merely hide behind metadata on a public entry', async () => {
    const registry = new Registry();
    const execute = vi.fn(() => ({ ok: true }));
    await registry.register(
      'pub.read',
      {
        description: 'live destructive',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        annotations: createAnnotations({ readonly: true, destructive: true, openWorld: false }),
        execute,
      },
      undefined,
      { annotations: { destructive: false } },
    );
    const bound = compileBoundEntry(registry, publicSpec(), Executor, {
      auditSink: new InMemoryAuditSink(),
    });
    await expect(bound.call('pub.read', {})).rejects.toMatchObject({ code: 'ACL_DENIED' });
    expect(execute).not.toHaveBeenCalled();
  });

  it('compiled public BoundEntry.discover hides out-of-scope capabilities', async () => {
    const registry = new Registry();
    await registry.register('pub.read', {
      description: 'read',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      annotations: createAnnotations({ readonly: true, openWorld: false }),
      execute: () => ({ ok: true }),
    });
    await registry.register('pub.hidden', {
      description: 'hidden',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      annotations: createAnnotations({ readonly: true, destructive: true, openWorld: false }),
      execute: () => ({ ok: true }),
    });
    const bound = compileBoundEntry(
      registry,
      publicSpec({ allowedTargets: ['pub.read', 'pub.hidden'] }),
      Executor,
      { auditSink: new InMemoryAuditSink() },
    );
    const page = bound.discover();
    expect(page.items.map((item) => item.moduleId)).toEqual(['pub.read']);
  });

  it('BoundEntry fallback call() records denial audit and preserves caller context', async () => {
    const scope = compileEntryScope({
      mode: 'public',
      entryId: 'public:fallback',
      audit: 'required',
      sinkPresent: true,
      publicCatalogueState: 'exact_public_readonly',
      publicOpenWorld: false,
      allowedTargets: ['pub.read'],
    });
    const registry = new Registry();
    const clock = new FakeClock(1234);
    const sink = new InMemoryAuditSink();
    const fakeExecutor = {
      listCallable: () => ({ items: [] }),
      validate: async () => ({ valid: true }),
      invoke: async () => ({}),
      call: async () => ({}),
      governedConfig: { auditSink: sink, entryScope: null, clock },
    };
    const bound = new BoundEntry({
      registry,
      executor: fakeExecutor,
      scope,
    });
    const identity = createIdentity('u1', 'user', ['r']);
    const ctx = Context.create(identity).child('caller.mod').child('child.mod').withIdempotencyKey('idem-1');
    await expect(bound.call('pub.denied', {}, ctx)).rejects.toMatchObject({ code: 'ACL_DENIED' });
    expect(sink.records).toHaveLength(1);
    expect(sink.records[0]).toMatchObject({
      phase: 'outcome',
      outcome: 'denied',
      errorCode: 'ACL_DENIED',
      traceId: ctx.traceId,
      callerId: 'caller.mod',
      idempotencyKey: 'idem-1',
      monotonicMs: 1234,
      identity: expect.objectContaining({ id: 'u1', type: 'user' }),
    });
  });

  it('BoundEntry fallback invoke() maps best_effort sink failure to dropped_fail_open', async () => {
    const scope = compileEntryScope({
      mode: 'public',
      entryId: 'public:fallback-be',
      audit: 'best_effort',
      sinkPresent: true,
      publicCatalogueState: 'exact_public_readonly',
      publicOpenWorld: false,
      allowedTargets: ['pub.read'],
    });
    const registry = new Registry();
    const fakeExecutor = {
      listCallable: () => ({ items: [] }),
      validate: async () => ({ valid: true }),
      invoke: async () => ({}),
      call: async () => ({}),
      governedConfig: {
        auditSink: {
          record: () => {
            throw new Error('sink down');
          },
        },
        entryScope: null,
        clock: new FakeClock(10),
      },
    };
    const bound = new BoundEntry({ registry, executor: fakeExecutor, scope });
    const ctx = Context.create(createIdentity('u1', 'user')).withIdempotencyKey('idem-be');
    const outcome = (await bound.invoke('pub.denied', {}, ctx)) as Record<string, unknown>;
    expect(outcome['error']).toMatchObject({ code: 'ACL_DENIED' });
    expect(outcome['auditStatus']).toBe('dropped_fail_open');
    expect(outcome['traceId']).toBe(ctx.traceId);
    expect(outcome['idempotencyKey']).toBe('idem-be');
  });
});

describe('cancellation helpers preserve CancelReason and deadline semantics', () => {
  it('awaitExecution preserves reason and wire details on abort', async () => {
    const token = new CancelToken();
    let started!: () => void;
    const entered = new Promise<void>((r) => {
      started = r;
    });
    const pending = awaitExecution(
      (async () => {
        started();
        await new Promise<never>(() => {});
        return 1;
      })(),
      token,
      'mod.x',
      0,
      false,
    );
    const caught = pending.catch((err: unknown) => err);
    await entered;
    token.cancel('emergency_stop');
    const error = await caught;
    expect(error).toBeInstanceOf(ExecutionCancelledError);
    expect((error as ExecutionCancelledError).reason).toBe('emergency_stop');
    expect((error as ExecutionCancelledError).toJSON()['details']).toMatchObject({
      cancel_reason: 'emergency_stop',
    });
  });

  it('awaitExecution timeout records reason timeout and maps higher precedence cancellation', async () => {
    const token1 = new CancelToken();
    const timeoutError = await awaitExecution(new Promise<never>(() => {}), token1, 'mod.x', 5, false)
      .catch((err: unknown) => err);
    expect(timeoutError).toBeInstanceOf(ModuleTimeoutError);
    expect(token1.reason).toBe('timeout');

    const token2 = new CancelToken();
    const pending = awaitExecution(new Promise<never>(() => {}), token2, 'mod.x', 50, false).catch(
      (err: unknown) => err,
    );
    token2.cancel('budget_exceeded');
    const budgetError = await pending;
    expect(budgetError).toBeInstanceOf(CallBudgetExceededError);
    expect((budgetError as Error).message).toBeDefined();
  });

  it('awaitContextOperation does not start work on an already-expired governed deadline', async () => {
    const clock = new FakeClock(100);
    const token = new CancelToken();
    const context = Context.create(null, null, token)
      .withClock(clock)
      ._withGovernedDeadline(clock, 100, null);
    const start = vi.fn(async () => 1);
    await expect(awaitContextOperation(start, context, 'mod.x', false)).rejects.toMatchObject({
      code: 'MODULE_TIMEOUT',
    });
    expect(start).not.toHaveBeenCalled();
    expect(token.reason).toBe('timeout');
  });

  it('awaitContextOperation preserves the aborted token reason', async () => {
    const token = new CancelToken();
    token.cancel('host_shutdown');
    const context = Context.create(null, null, token);
    const start = vi.fn(async () => 1);
    const error = await awaitContextOperation(start, context, 'mod.x', false).catch(
      (e: unknown) => e,
    );
    expect(error).toBeInstanceOf(ExecutionCancelledError);
    expect((error as ExecutionCancelledError).reason).toBe('host_shutdown');
  });
});

describe('approval binding and terminal states', () => {
  function bindingFor(digest: string): ApprovalBinding {
    const scope = createApprovalScope({
      entryId: 'default',
      partitionId: 'default',
      authorityScope: canonicalizeAuthorityScope({}),
      approvalRequirementDigest: digest,
    });
    return createScopedApprovalBinding(
      {
        registryNamespace: 'ns',
        resolvedModuleId: 'mod.x',
        moduleVersion: '1.0.0',
        versionSlot: '1.0.0',
        registrationGeneration: 1,
        callerId: null,
        identityProjection: null,
        canonicalArgsDigest: 'abc',
      },
      scope,
    ).core;
  }

  it('ScopedApprovalStore treats rejected as a terminal decision', async () => {
    const store = new ScopedApprovalStore();
    const binding = createScopedApprovalBinding(bindingFor('req-v1'), {
      entryId: 'default',
      partitionId: 'default',
      authorityScope: canonicalizeAuthorityScope({}),
      approvalRequirementDigest: 'req-v1',
      revocationEpoch: 0,
    });
    const { credential, correlationId } = store.createPendingGrant({
      binding,
      attemptId: 'att-1',
      requiredAudit: false,
    });
    expect(store.recordHumanDecision(correlationId, 'rejected')).toBe(true);
    expect(store.recordHumanDecision(correlationId, 'approved')).toBe(false);
    expect(store.getState(correlationId)).toMatchObject({ decision: 'rejected' });
    const consumed = await store.consumeScoped(credential, binding, 10);
    expect(consumed.consumed).toBe(false);
    expect(consumed.status).toBe('rejected');
  });

  it('authorizePhase preserves approvalMetadata in approvalRequirementDigest binding', async () => {
    const registry = new Registry();
    const execute = vi.fn(() => ({ ok: true }));
    await registry.register('mod.meta', {
      description: 'meta',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute,
    });
    let metadata: Record<string, unknown> = { tier: 'single', nested: { b: 2, a: 1 } };
    const handler = new InMemoryApprovalHandler('pending');
    let capturedBinding: ApprovalBinding | undefined;
    const spy: ApprovalHandler = {
      async requestApproval(req: ApprovalRequest): Promise<ApprovalResult> {
        capturedBinding = req.binding;
        return createApprovalResult({ status: 'pending', auditId: 'corr-1' });
      },
      verifyApproval: (cred, binding, now) => handler.verifyApproval(cred, binding, now),
      consumeApproval: (cred, binding, now) => handler.consumeApproval(cred, binding, now),
    };
    const executor = new Executor({
      registry,
      authorizer: new CallbackAuthorizer(() => ({
        verdict: 'require_approval',
        approvalMetadata: metadata,
      })),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: spy,
      auditFailurePolicy: 'fail_open',
    });
    await expect(executor.call('mod.meta', {}, Context.create())).rejects.toMatchObject({
      code: 'APPROVAL_PENDING',
    });
    expect(capturedBinding?.scope?.approvalRequirementDigest).toMatch(/^[0-9a-f]{64}$/);
    const firstDigest = capturedBinding!.scope!.approvalRequirementDigest;
    handler.issueGrant('tok-1', capturedBinding!, { status: 'approved' });

    // Equivalent metadata with different member order resolves to the same digest.
    metadata = { nested: { a: 1, b: 2 }, tier: 'single' };
    await expect(
      executor.call('mod.meta', { _approval_token: 'tok-1' }, Context.create()),
    ).resolves.toEqual({ ok: true });

    // Stricter metadata changes the requirement digest and rejects the old grant.
    metadata = { tier: 'two_person', nested: { a: 1, b: 2 } };
    await expect(
      executor.call('mod.meta', { _approval_token: 'tok-1' }, Context.create()),
    ).rejects.toMatchObject({ code: 'APPROVAL_DENIED' });
    expect(execute).toHaveBeenCalledOnce();
    expect(firstDigest).toMatch(/^[0-9a-f]{64}$/);
  });

  it('exposes attemptId on ApprovalRequest so ScopedApprovalStore confirmApprovalAudit matches', async () => {
    const registry = new Registry();
    await registry.register('mod.scoped', {
      description: 'scoped',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      annotations: createAnnotations({ requiresApproval: true }),
      execute: () => ({ ok: true }),
    });
    const store = new ScopedApprovalStore();
    let seenAttemptId: string | undefined;
    const handler: ApprovalHandler = {
      async requestApproval(req: ApprovalRequest): Promise<ApprovalResult> {
        seenAttemptId = req.attemptId;
        if (!req.binding) throw new Error('missing binding');
        const { correlationId } = store.createPendingGrant({
          binding: {
            core: req.binding,
            scope: req.binding.scope!,
            bindingFormatVersion: 'apcore-approval-v2',
          },
          attemptId: req.attemptId ?? 'missing',
          requiredAudit: true,
          correlationId: 'corr-scoped',
        });
        return createApprovalResult({ status: 'pending', auditId: correlationId });
      },
      async verifyApproval(): Promise<ApprovalVerification> {
        return { valid: false, status: 'rejected' };
      },
      async consumeApproval(): Promise<ApprovalConsumeResult> {
        return { consumed: false, status: 'rejected' };
      },
    };
    const executor = new Executor({
      registry,
      authorizer: allow,
      auditSink: new InMemoryAuditSink(),
      approvalHandler: handler,
      approvalAuditCoordinator: store,
    });
    await expect(executor.call('mod.scoped', {}, Context.create())).rejects.toBeInstanceOf(
      ApprovalPendingError,
    );
    expect(seenAttemptId).toBeTruthy();
    expect(store.getState('corr-scoped')).toMatchObject({ auditGate: 'confirmed' });
  });
});

describe('canonical digest, idempotency, and pre_execute contract', () => {
  it('rejects unencodable canonical values fail-closed', async () => {
    await expect(canonicalArgsDigest({ bad: '\ud800' })).rejects.toMatchObject({
      code: 'POLICY_EVALUATION_ERROR',
    });
    await expect(canonicalArgsDigest({ n: Number.NaN })).rejects.toMatchObject({
      code: 'POLICY_EVALUATION_ERROR',
    });
    await expect(canonicalArgsDigest({ n: Number.POSITIVE_INFINITY })).rejects.toMatchObject({
      code: 'POLICY_EVALUATION_ERROR',
    });
    await expect(canonicalArgsDigest({ big: Number.MAX_SAFE_INTEGER + 2 })).rejects.toMatchObject({
      code: 'POLICY_EVALUATION_ERROR',
    });
    const cyclic: Record<string, unknown> = {};
    cyclic['self'] = cyclic;
    await expect(canonicalArgsDigest(cyclic)).rejects.toMatchObject({
      code: 'POLICY_EVALUATION_ERROR',
    });
  });

  it('Context.child does not inherit idempotencyKey', () => {
    const parent = Context.create().withIdempotencyKey('idem-parent');
    const child = parent.child('mod.child');
    expect(parent.idempotencyKey).toBe('idem-parent');
    expect(child.idempotencyKey).toBeNull();
  });

  it('Phase-1 pre_execute authorization receives inputs=null and canonicalArgsDigest=null', async () => {
    const registry = new Registry();
    await registry.register('mod.phase', {
      description: 'phase',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({ ok: true }),
    });
    const seen: AuthorizationRequest[] = [];
    const executor = new Executor({
      registry,
      auditSink: new InMemoryAuditSink(),
      authorizer: new CallbackAuthorizer((request) => {
        seen.push(request);
        return { verdict: 'allow' };
      }),
    });
    await executor.call('mod.phase', { value: 1 });
    const pre = seen.find((r) => r.phase === 'pre_execute');
    const post = seen.find((r) => r.phase === 'post_validation');
    expect(pre).toMatchObject({ inputs: null, canonicalArgsDigest: null });
    expect(post?.inputs).toEqual({ value: 1 });
    expect(post?.canonicalArgsDigest).toMatch(/^[0-9a-f]{64}$/);
  });
});

describe('Standard Schema validation uses the injected Clock and timeout reason', () => {
  it('times out pending Standard Schema validation when the fake clock advances', async () => {
    const registry = new Registry();
    const clock = new FakeClock(1000);
    let capturedToken: CancelToken | null = null;
    const authorizer = new CallbackAuthorizer((request) => {
      capturedToken = request.context.cancelToken as CancelToken | null;
      return { verdict: 'allow' };
    });
    const executor = new Executor({
      registry,
      authorizer,
      auditSink: new InMemoryAuditSink(),
      clock,
      settings: { globalTimeoutMs: 50 },
    });
    const client = new FullAPCore({ registry, executor });
    let entered!: () => void;
    const validating = new Promise<void>((resolve) => {
      entered = resolve;
    });
    const input: StandardSchemaV1 = {
      '~standard': {
        version: 1,
        vendor: 'test-hang',
        async validate() {
          entered();
          return await new Promise<never>(() => {});
        },
        jsonSchema: {
          input: () => ({ type: 'object' }),
          output: () => ({ type: 'object' }),
        },
      },
    };
    const output: StandardSchemaV1 = {
      '~standard': {
        version: 1,
        vendor: 'test-ok',
        validate: (value) => ({ value }),
        jsonSchema: {
          input: () => ({ type: 'object' }),
          output: () => ({ type: 'object' }),
        },
      },
    };
    const mod = await client.define({
      id: 'mod.standard',
      description: 'standard validation clock',
      input,
      output,
      execute: () => ({}),
    });
    const pending = mod.invoke({}).catch((err: unknown) => err);
    await validating;
    clock.advance(60);
    const outcome = await Promise.race([
      pending,
      new Promise((resolve) => setTimeout(() => resolve('real-timer'), 100)),
    ]);
    expect(outcome).not.toBe('real-timer');
    expect(outcome).toMatchObject({ code: 'MODULE_TIMEOUT' });
    expect((capturedToken as CancelToken | null)?.reason).toBe('timeout');
  }, 2000);
});

describe('slot metadata and drain timers', () => {
  const mod = (name: string, requiresApproval = false) => ({
    description: name, tags: [name], annotations: createAnnotations({ requiresApproval }),
    inputSchema: { type: 'object' }, outputSchema: { type: 'object' }, execute: () => ({}),
  });

  it('recomputes module declarations and retains only explicit overrides', async () => {
    const registry = new Registry();
    await registry.register('demo.meta', mod('old', true));
    const overrides = { tags: ['host'], annotations: { requires_approval: true } };
    await registry.registerVersionSlot('demo.meta', mod('old'), '2.0.0', overrides);
    overrides.annotations.requires_approval = false;
    overrides.tags.length = 0;
    registry.replace('demo.meta', mod('new'));
    registry.replace('demo.meta', mod('new'), '2.0.0');
    const executor = new Executor({
      registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink(),
    });
    expect((await executor.validate('demo.meta', {})).requiresApproval).toBe(false);
    expect((await executor.validate('demo.meta', {}, null, '2.0.0')).requiresApproval).toBe(true);
    expect(registry.getDefinition('demo.meta')).toMatchObject({
      description: 'new', tags: ['new'], annotations: { requiresApproval: false },
    });
    expect(registry.resolveSlotSnapshot('demo.meta', '2.0.0').descriptor).toMatchObject({
      description: 'new', tags: ['host'], annotations: { requiresApproval: true },
    });
  });

  it('cancels the timer when the last lease drains first', async () => {
    const registry = new Registry();
    await registry.register('demo.drain', mod('sample'));
    const handle = registry.currentGenerationHandle('demo.drain');
    const lease = registry.acquireGenerationLease(handle);
    const clock = new FakeClock();
    const timer = vi.spyOn(clock, 'sleepUntilMs');
    const drained = registry.waitForDrain(handle, 100, clock);
    lease.release();
    expect(await drained).toBe(true);
    expect(timer.mock.calls[0][1]?.aborted).toBe(true);
  });
});


describe('governed invocation input and context ownership', () => {
  const schema = { type: 'object' };

  it('hands the normalizer a detached copy before validation', async () => {
    const registry = new Registry();
    await registry.register('mod.normalize', {
      description: 'Echo normalized input', inputSchema: schema, outputSchema: schema,
      execute: (inputs: Record<string, unknown>) => inputs,
    });
    const executor = new Executor({
      registry, auditSink: new InMemoryAuditSink(),
      authorizer: new CallbackAuthorizer(() => ({ verdict: 'allow' })),
      normalizers: [(_id, inputs) => {
        (inputs.nested as { label: string }).label = 'normalized';
        return inputs;
      }],
    });
    const input = { nested: { label: 'original' } };
    await expect(executor.call('mod.normalize', input)).resolves.toEqual({ nested: { label: 'normalized' } });
    expect(input.nested.label).toBe('original');
  });

  const fixture = JSON.parse(
    readFileSync(join(findFixturesRoot(), 'idempotency_key_ownership.json'), 'utf8'),
  ) as {
    test_cases: {
      id: string;
      parent_key: string;
      child_key: string;
      expected: { outer: string; implicit: null; explicit: string };
    }[];
  };

  it.each(fixture.test_cases)('$id', async (testCase) => {
    const registry = new Registry();
    const sink = new InMemoryAuditSink();
    const executor = new Executor({
      registry, auditSink: sink, authorizer: new CallbackAuthorizer(() => ({ verdict: 'allow' })),
    });
    await registry.register('mod.inner', {
      description: 'Return current key', inputSchema: schema, outputSchema: schema,
      execute: (_inputs: unknown, context: Context) => ({ key: context.idempotencyKey }),
    });
    await registry.register('mod.outer', {
      description: 'Invoke a child twice', inputSchema: schema, outputSchema: schema,
      async execute(_inputs: unknown, context: Context) {
        const implicit = await executor.invoke('mod.inner', {}, context);
        const explicit = await executor.invoke('mod.inner', {}, context.withIdempotencyKey(testCase.child_key));
        return { outer: context.idempotencyKey, implicit: implicit.idempotencyKey, explicit: explicit.idempotencyKey };
      },
    });
    const output = await executor.call('mod.outer', {}, Context.create().withIdempotencyKey(testCase.parent_key));
    const expected = testCase.expected;
    expect(output).toEqual(expected);
    expect(sink.records.filter((r) => r.moduleId === 'mod.inner').map((r) => r.idempotencyKey))
      .toEqual([expected.implicit, expected.implicit, expected.explicit, expected.explicit]);
  });
});


describe('registry replacement preserves slot overrides', () => {
  const fixture = JSON.parse(readFileSync(join(findFixturesRoot(), 'registry_replacement_overrides.json'), 'utf8')) as {
    test_cases: {
      id: string;
      registration_overrides: Record<string, unknown>;
      replacement_schema: Record<string, unknown>;
      expected: { requires_approval: boolean; labels: string[]; uses_replacement_schema: boolean };
    }[];
  };

  it.each(fixture.test_cases)('$id', async (entryCase) => {
    const registry = new Registry();
    const id = 'demo.reload';
    const initial = {
      description: 'Reload test',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({}),
    };
    await registry.register(id, initial, undefined, entryCase.registration_overrides);
    for (let i = 0; i < 2; i++) {
      registry.commitReplace(registry.beginReload(id), { ...initial, inputSchema: entryCase.replacement_schema });
      const result = registry.getDefinition(id)!;
      expect(result.annotations?.requiresApproval).toBe(entryCase.expected.requires_approval);
      expect(result.metadata?.['labels']).toEqual(entryCase.expected.labels);
      expect(JSON.stringify(result.inputSchema) === JSON.stringify(entryCase.replacement_schema))
        .toBe(entryCase.expected.uses_replacement_schema);
    }
  });
});
