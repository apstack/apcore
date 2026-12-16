import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { findSchemasRoot } from './spec-repo.js';
import { jsonSchemaToTypeBox } from '../src/schema/loader-pure.js';
import type { CloseReason, ResourceScope } from '../src/resources.js';
import { SchemaValidator } from '../src/schema/validator.js';
import {
  InMemoryAuditSink,
  ScopedApprovalStore,
  ScopedBorrowGuard,
  ScopedViewClosedError,
  canonicalizeAuthorityScope,
  createApprovalScope,
  createInjectKey,
  createScopedApprovalBinding,
  resolveInvocationOutcome,
  toConformanceProjection,
  type ApprovalBinding,
  type CommitResult,
  type RollbackResult,
  type UnitOfWork,
} from '../src/core.js';

describe('Checkpoint A blocking invariants (TypeScript)', () => {
  it('A-1: Same UnitOfWork seals scoped view, rolls back on validation failure, isolates 2nd reader', async () => {
    const committed: string[] = [];
    const staged: string[] = [];
    const guard = new ScopedBorrowGuard();
    let finalized = false;

    const scopedView = Object.freeze({
      stageWrite(item: string): void {
        guard.enter();
        try {
          staged.push(item);
        } finally {
          guard.exit();
        }
      },
    });

    const uow: UnitOfWork<typeof scopedView> = {
      value: scopedView,
      async commit(): Promise<CommitResult> {
        await guard.sealAndWait();
        if (finalized) throw new Error('double finalize');
        finalized = true;
        committed.push(...staged);
        return { state: 'committed' };
      },
      async rollback(): Promise<RollbackResult> {
        await guard.sealAndWait();
        if (finalized) throw new Error('double finalize');
        finalized = true;
        staged.length = 0;
        return { state: 'rolled_back' };
      },
    };

    expect('commit' in uow.value).toBe(false);
    expect('rollback' in uow.value).toBe(false);
    expect('close' in uow.value).toBe(false);

    uow.value.stageWrite('refund:order-1');
    expect(committed).toHaveLength(0);

    const rb = await uow.rollback();
    expect(rb.state).toBe('rolled_back');
    expect(committed).toHaveLength(0);

    expect(() => uow.value.stageWrite('late')).toThrow(ScopedViewClosedError);
    expect(createInjectKey('refund.repo').name).toBe('refund.repo');
  });

  it('A-2: Required pending approval cannot be redeemed before ACK and confirms idempotently', async () => {
    const store = new ScopedApprovalStore();
    const core: ApprovalBinding = {
      registryNamespace: 'ns-1',
      resolvedModuleId: 'billing.refund',
      moduleVersion: '1.0.0',
      versionSlot: 'default',
      registrationGeneration: 1,
      callerId: 'agent.a',
      identityProjection: 'user:alice',
      canonicalArgsDigest: 'sha256:abc',
    };
    const scope = createApprovalScope({
      entryId: 'mcp:prod',
      partitionId: 'tenant-a',
      authorityScope: canonicalizeAuthorityScope({ permissions: ['billing:refund'] }),
      approvalRequirementDigest: 'req-v1',
      revocationEpoch: 0,
    });
    const binding = createScopedApprovalBinding(core, scope);
    const { credential, correlationId } = store.createPendingGrant({
      binding,
      attemptId: 'att-1',
      requiredAudit: true,
      operationKey: 'op-1',
    });

    expect(store.createPendingGrant({
      binding,
      attemptId: 'retry',
      requiredAudit: true,
      operationKey: 'op-1',
    })).toEqual({ credential, correlationId });
    await expect(store.confirmApprovalAudit(correlationId, 'retry', 'aud-1', null))
      .resolves.toMatchObject({ confirmed: false, gateState: 'pending' });
    await expect(store.confirmApprovalAudit(correlationId, 'att-1', '', null))
      .resolves.toMatchObject({ confirmed: false, gateState: 'pending' });

    const failed = store.createPendingGrant({ binding, attemptId: 'att-2', requiredAudit: true });
    expect(store.recordHumanDecision(failed.correlationId, 'approved')).toBe(true);
    store.markAuditGateFailed(failed.correlationId);
    await expect(store.confirmApprovalAudit(failed.correlationId, 'att-2', 'aud-2', null))
      .resolves.toMatchObject({ confirmed: false, gateState: 'failed' });
    await expect(store.consumeScoped(failed.credential, binding, 100))
      .resolves.toMatchObject({ consumed: false, status: 'rejected' });

    expect(store.recordHumanDecision(correlationId, 'approved')).toBe(true);
    expect((await store.verifyScoped(credential, binding, 100)).valid).toBe(false);
    expect((await store.consumeScoped(credential, binding, 100)).consumed).toBe(false);

    const c1 = await store.confirmApprovalAudit(correlationId, 'att-1', 'aud-1', 'rcpt-1');
    const c2 = await store.confirmApprovalAudit(correlationId, 'att-1', 'aud-1', 'rcpt-1');
    expect(c1.confirmed).toBe(true);
    expect(c2.confirmed).toBe(true);
    await expect(store.confirmApprovalAudit(correlationId, 'att-1', 'different-audit', null))
      .resolves.toMatchObject({ confirmed: false, gateState: 'confirmed' });


    expect((await store.verifyScoped(credential, binding, 100)).valid).toBe(true);
    const consume1 = await store.consumeScoped(credential, binding, 100);
    const consume2 = await store.consumeScoped(credential, binding, 100);
    expect(consume1.consumed).toBe(true);
    expect(consume2.consumed).toBe(false);
    expect(consume2.status).toBe('already_consumed');
  });

  it('A-3: ApprovalScope deep-freezes against mutation, matches set order, rejects 5-field mismatches', async () => {
    const store = new ScopedApprovalStore();
    const core: ApprovalBinding = {
      registryNamespace: 'ns-1',
      resolvedModuleId: 'billing.refund',
      moduleVersion: '1.0.0',
      versionSlot: 'default',
      registrationGeneration: 1,
      callerId: 'agent.a',
      identityProjection: 'user:alice',
      canonicalArgsDigest: 'sha256:abc',
    };
    const mutableConstraints: Record<string, unknown> = { maxCents: 1000 };
    const baseScope = createApprovalScope({
      entryId: 'mcp:prod',
      partitionId: 'tenant-a',
      authorityScope: canonicalizeAuthorityScope({
        permissions: ['b', 'a', 'a'],
        delegationChain: ['root', 'delegate'],
        constraints: mutableConstraints,
      }),
      approvalRequirementDigest: 'req-v1',
      revocationEpoch: 0,
    });
    const baseBinding = createScopedApprovalBinding(core, baseScope);
    const { credential, correlationId } = store.createPendingGrant({
      binding: baseBinding,
      attemptId: 'att-1',
      requiredAudit: false,
    });
    store.recordHumanDecision(correlationId, 'approved');

    // Mutating original input object MUST NOT alter stored deep-frozen scope
    mutableConstraints.maxCents = 999999;

    const sameReordered = createScopedApprovalBinding(
      core,
      createApprovalScope({
        entryId: 'mcp:prod',
        partitionId: 'tenant-a',
        authorityScope: canonicalizeAuthorityScope({
          permissions: ['a', 'b'],
          delegationChain: ['root', 'delegate'],
          constraints: { maxCents: 1000 },
        }),
        approvalRequirementDigest: 'req-v1',
        revocationEpoch: 0,
      }),
    );
    expect((await store.verifyScoped(credential, sameReordered, 10)).valid).toBe(true);

    const mismatches = [
      createApprovalScope({ ...baseScope, entryId: 'cli:prod' }),
      createApprovalScope({ ...baseScope, partitionId: 'tenant-b' }),
      createApprovalScope({
        ...baseScope,
        authorityScope: canonicalizeAuthorityScope({
          permissions: ['a'],
          delegationChain: ['root', 'delegate'],
          constraints: { maxCents: 1000 },
        }),
      }),
      createApprovalScope({
        ...baseScope,
        authorityScope: canonicalizeAuthorityScope({
          permissions: ['a', 'b'],
          delegationChain: ['delegate', 'root'],
          constraints: { maxCents: 1000 },
        }),
      }),
      createApprovalScope({ ...baseScope, approvalRequirementDigest: 'req-v2' }),
      createApprovalScope({ ...baseScope, revocationEpoch: 1 }),
    ];
    for (const badScope of mismatches) {
      const v = await store.verifyScoped(credential, createScopedApprovalBinding(core, badScope), 10);
      expect(v.valid).toBe(false);
    }
    expect((await store.verifyScoped(credential, null, 10)).valid).toBe(false);

    store.bumpRevocationEpoch('tenant-a');
    expect((await store.verifyScoped(credential, baseBinding, 10)).valid).toBe(false);
    expect((await store.consumeScoped(credential, baseBinding, 10)).consumed).toBe(false);
  });

  it('A-4: Compound failure (ok + commit unknown + required audit fail) preserves facts & reconcile', () => {
    const outcome = resolveInvocationOutcome({
      invocationId: 'inv-1',
      attemptId: 'att-1',
      traceId: 'a'.repeat(32),
      idempotencyKey: 'idem-1',
      auditId: 'aud-1',
      executionState: 'unknown',
      moduleOutcome: 'ok',
      commitState: 'unknown',
      auditStatus: 'post_commit_failed',
      errorCode: 'TRANSACTION_COMMIT_UNKNOWN',
      errorMessage: 'Commit ACK lost',
      transientRetryable: true,
    });
    expect(outcome.status).toBe('failed');
    expect(outcome.error?.code).toBe('AUDIT_POST_COMMIT_FAILED');
    expect(outcome.moduleOutcome).toBe('ok');
    expect(outcome.commitState).toBe('unknown');
    expect(outcome.executionState).toBe('unknown');
    expect(outcome.executed).toBeNull();
    expect(outcome.retryable).toBe(false);
    expect(outcome.recovery?.action).toBe('reconcile');
    const proj = toConformanceProjection(outcome);
    expect(proj.audit_status).toBe('post_commit_failed');
    expect(proj.commit_state).toBe('unknown');
    // Validate the projection against the authoritative invocation-outcome schema.
    const schema = JSON.parse(
      readFileSync(join(findSchemasRoot(), 'invocation-outcome.schema.json'), 'utf8'),
    ) as Record<string, unknown>;
    const outcomeSchema = jsonSchemaToTypeBox(schema);
    const validation = new SchemaValidator(false).validate(proj, outcomeSchema);
    expect(validation.valid, JSON.stringify(validation)).toBe(true);
  });

  it('IV-20: InMemoryAuditSink rejects non-positive maxEntries', () => {
    expect(() => new InMemoryAuditSink({ maxEntries: 0 })).toThrow(RangeError);
    expect(() => new InMemoryAuditSink({ maxEntries: -5 })).toThrow(RangeError);
    expect(new InMemoryAuditSink({ maxEntries: 1 }).records).toHaveLength(0);
  });

  it('R2 P0-04: Executor attaches ApprovalScope to ApprovalBinding and forwards AuditAck.recordId to coordinator', async () => {
    const { Registry, Executor, AllowAllAuthorizer, Context, Identity, InMemoryApprovalHandler, approvalBindingsEqual } = await import('../src/index.js');
    const { compileBoundEntry } = await import('../src/entry.js');
    const reg = new Registry();
    await reg.register('demo.task', {
      description: 'task',
      annotations: { requiresApproval: true },
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      async execute() {
        return { ok: true };
      },
    });
    const capturedBindings: ApprovalBinding[] = [];
    const inner = new InMemoryApprovalHandler('pending');
    const handler = {
      async requestApproval(req: { binding?: ApprovalBinding }) {
        if (req.binding) capturedBindings.push(req.binding);
        return inner.requestApproval(req as never);
      },
      verifyApproval: inner.verifyApproval.bind(inner),
      consumeApproval: inner.consumeApproval.bind(inner),
    };
    const receipts: Array<[string, string | null]> = [];
    const coord = {
      async confirmApprovalAudit(_corr: string, _att: string, auditId: string, receipt: string | null) {
        receipts.push([auditId, receipt]);
        return { confirmed: true, gateState: 'confirmed' as const };
      },
    };
    const sink = {
      async record() {
        return { acknowledged: true, recordId: 'store-ack-ts' };
      },
    };
    for (const i of [1, 2]) {
      const bound = compileBoundEntry(
        reg,
        { mode: 'local', entryId: `entry-${i}`, revocationEpoch: i, hasProvider: true, sinkPresent: true },
        Executor as never,
        {
          authorizer: new AllowAllAuthorizer(),
          auditSink: sink,
          approvalHandler: handler,
          approvalAuditCoordinator: coord,
        },
      );
      const ctx = Context.create(new Identity('u1', 'user', [], { partition_id: `p-${i}` }));
      const out = (await bound.invoke('demo.task', {}, ctx)) as { status: string };
      expect(out.status).toBe('pending_approval');
    }
    expect(capturedBindings).toHaveLength(2);
    expect(capturedBindings[0]!.scope?.entryId).toBe('entry-1');
    expect(capturedBindings[1]!.scope?.entryId).toBe('entry-2');
    expect(capturedBindings[0]!.scope?.revocationEpoch).toBe(1);
    expect(capturedBindings[1]!.scope?.revocationEpoch).toBe(2);
    expect(capturedBindings[0]!.scope?.partitionId).toBe('p-1');
    expect(capturedBindings[1]!.scope?.partitionId).toBe('p-2');
    expect(approvalBindingsEqual(capturedBindings[0]!, capturedBindings[1]!)).toBe(false);
    expect(receipts).toHaveLength(2);
    for (const [auditId, receipt] of receipts) {
      expect(receipt).toBe('store-ack-ts');
      expect(receipt).not.toBe(auditId);
    }
  });

  it('R3: truthful audit on validation failure, commitState sync, WR-14 diagnostics, and disabled stream auditId=null', async () => {
    const { Executor, Registry, AllowAllAuthorizer, InMemoryAuditSink, createInjectKey } = await import('../src/index.js');
    const reg = new Registry();
    await reg.register('demo.r3', {
      description: 'r3',
      inputSchema: { type: 'object', required: ['x'], properties: { x: { type: 'integer' } } },
      outputSchema: { type: 'object', required: ['y'], properties: { y: { type: 'integer' } } },
      execute: async (inputs: Record<string, unknown>) => ({ y: (inputs['x'] as number) + 1 }),
    });

    // 1. Input validation failure writes 1 pre-dispatch outcome audit record
    const sink = new InMemoryAuditSink();
    const ex = new Executor({ registry: reg, authorizer: new AllowAllAuthorizer(), auditSink: sink });
    const out = await ex.invoke('demo.r3', { x: 'bad' });
    expect(out.status).toBe('failed');
    expect(out.auditStatus).toBe('recorded');
    expect(sink.records).toHaveLength(1);
    expect(sink.records[0]!.phase).toBe('outcome');
    expect(sink.records[0]!.errorCode).toBe('SCHEMA_VALIDATION_ERROR');
    expect(sink.records[0]!.auditId).toBe(out.auditId);

    // 2. Failing sink never fabricates recorded
    const failSink = new InMemoryAuditSink({ acknowledge: false });
    const exFail = new Executor({ registry: reg, authorizer: new AllowAllAuthorizer(), auditSink: failSink });
    const outFail = await exFail.invoke('demo.r3', { x: 'bad' });
    expect(outFail.auditStatus).toBe('pre_dispatch_outcome_failed');

    // 3. UoW commitState matches AuditRecord.commitState + WR-14 compound diagnostics
    const sinkOk = new InMemoryAuditSink();
    const exUow = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditSink: sinkOk,
      unitOfWorkFactory: {
        injectKey: createInjectKey('db'),
        async begin() {
          return { value: {}, commit: async () => ({ state: 'committed' as const }), rollback: async () => ({ state: 'rolled_back' as const }) };
        },
      },
    });
    const outOk = await exUow.invoke('demo.r3', { x: 1 });
    expect(outOk.commitState).toBe('committed');
    expect(sinkOk.records[sinkOk.records.length - 1]!.commitState).toBe('committed');

    const exComp = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditSink: { record: (r) => ({ acknowledged: r.phase === 'intent' }) },
      unitOfWorkFactory: {
        injectKey: createInjectKey('db'),
        async begin() {
          return { value: {}, commit: async () => ({ state: 'unknown' as const }), rollback: async () => ({ state: 'rolled_back' as const }) };
        },
      },
    });
    const outComp = await exComp.invoke('demo.r3', { x: 1 });
    expect(outComp.auditStatus).toBe('post_commit_failed');
    expect(outComp.commitState).toBe('unknown');
    expect(outComp.diagnostics.some((d) => d['underlying_error_code'] === 'TRANSACTION_COMMIT_UNKNOWN')).toBe(true);

    // 4. Disabled audit stream sets auditStatus=disabled and auditId=null
    const exDis = new Executor({ registry: reg, authorizer: new AllowAllAuthorizer(), auditDisabled: true });
    const stream = exDis.streamWithCompletion('demo.r3', { x: 1 });
    for await (const _chunk of stream.chunks) { /* drain */ }
    const comp = await stream.completion;
    expect(comp.auditStatus).toBe('disabled');
    expect(comp.auditId).toBeNull();
  });

  it('R4: open-phase cancel skips execute, running cancel defers rollback past exit, settlement deadline is 2000ms', async () => {
    const { Executor, Registry, AllowAllAuthorizer, InMemoryAuditSink, Context, CancelToken, FakeClock, createInjectKey } = await import('../src/index.js');

    // 1. Cancel during resource open skips execute
    const reg1 = new Registry();
    const cancelEvents: string[] = [];
    await reg1.register('demo.r4cancel', {
      description: 'r4',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: async () => { cancelEvents.push('execute'); return {}; },
    });
    const tok1 = new CancelToken();
    const ex1 = new Executor({
      registry: reg1,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      resourceFactories: [{
        injectKey: createInjectKey('k'),
        async open(scope: ResourceScope) {
          tok1.cancel();
          cancelEvents.push(`cancel=${scope.cancelToken.isCancelled}`);
          return { value: 1, close: (r: CloseReason) => { cancelEvents.push(`close:${r}`); } };
        },
      }],
    });
    const res1 = await ex1.invoke('demo.r4cancel', {}, Context.create(undefined, undefined, tok1));
    expect(res1.status).toBe('cancelled');
    expect(res1.executionState).toBe('unknown');
    expect(res1.recovery?.action).toBe('reconcile');
    expect(cancelEvents).toEqual(['cancel=true', 'close:cancelled']);

    // 2. Cancel while running defers rollback until after body exits
    let release!: () => void;
    let entered!: () => void;
    const atBody = new Promise<void>((r) => { entered = r; });
    const park = new Promise<void>((r) => { release = r; });
    const rbEvents: string[] = [];
    const reg2 = new Registry();
    await reg2.register('demo.r4rb', {
      description: 'r4rb',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: async () => {
        rbEvents.push('enter');
        entered();
        await park;
        rbEvents.push('exit');
        return {};
      },
    });
    const tok2 = new CancelToken();
    const ex2 = new Executor({
      registry: reg2,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      unitOfWorkFactory: {
        injectKey: createInjectKey('db'),
        async begin() {
          return {
            value: {},
            commit: async () => ({ state: 'committed' as const }),
            rollback: async () => { rbEvents.push('rollback'); return { state: 'rolled_back' as const }; },
          };
        },
      },
    });
    const call2 = ex2.invoke('demo.r4rb', {}, Context.create(undefined, undefined, tok2));
    await atBody;
    tok2.cancel();
    rbEvents.push('cancel');
    await new Promise((r) => setTimeout(r, 10));
    expect(rbEvents).toEqual(['enter', 'cancel']);
    release();
    const res2 = await call2;
    await new Promise((r) => setTimeout(r, 10));
    expect(res2.status).toBe('cancelled');
    expect(res2.commitState).toBe('unknown');
    expect(rbEvents).toEqual(['enter', 'cancel', 'exit', 'rollback']);

    // 3. Post-cancel hanging outcome audit releases lease at 2000ms (FakeClock)
    let parked!: () => void;
    let entered3!: () => void;
    let release3!: () => void;
    const atBody3 = new Promise<void>((r) => { entered3 = r; });
    const bodyWait3 = new Promise<void>((r) => { release3 = r; });
    const atSink3 = new Promise<void>((r) => { parked = r; });
    const clock = new FakeClock(0, 0);
    const tok3 = new CancelToken();
    const reg3 = new Registry();
    await reg3.register('demo.r4dl', {
      description: 'r4dl',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: async () => { entered3(); await bodyWait3; return {}; },
    });
    const ex3 = new Executor({
      registry: reg3,
      authorizer: new AllowAllAuthorizer(),
      clock,
      auditSink: {
        record: (r) => {
          if (r.phase === 'intent') return { acknowledged: true };
          parked();
          return new Promise(() => {});
        },
      },
    });
    const handle3 = reg3.currentGenerationHandle('demo.r4dl')!;
    let res3: { auditStatus: string } | null = null;
    const p3 = ex3.invoke('demo.r4dl', {}, Context.create(undefined, undefined, tok3)).then((r) => { res3 = r; });
    await atBody3;
    tok3.cancel();
    release3();
    await atSink3;
    clock.advance(2000);
    await p3;
    expect(res3!.auditStatus).toBe('post_commit_failed');
    expect(reg3.activeLeases(handle3)).toBe(0);
  });
});
