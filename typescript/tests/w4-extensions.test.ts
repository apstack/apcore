/**
 * APCore 0.35 W4 conformance tests: Step 7 deadlines & audit gate, Step 8 AdmissionGuard,
 * Step 9 ResourceFactory / UnitOfWork / typed InjectKey, and Step 11 OutcomeObserver.
 */

import { describe, expect, it } from 'vitest';
import { Type } from '@sinclair/typebox';
import {
  ApprovalPendingError,
  Context,
  createApprovalResult,
  createIdentity,
  createInjectKey,
  Executor,
  FakeClock,
  InMemoryAuditSink,
  ModuleError,
  ModuleTimeoutError,
  Registry,
  SchemaValidationError,
  type AdmissionGuard,
  type AdmissionPermit,
  type AdmissionView,
  type ApprovalAuditCoordinator,
  type ApprovalBinding,
  type ApprovalConsumeResult,
  type ApprovalRequest,
  type ApprovalResult,
  type ApprovalVerification,
  type AuditAck,
  type AuditRecord,
  type AuditSink,
  type Authorizer,
  type CommitResult,
  type ApprovalHandler,
  type OutcomeObserver,
  type PermitOutcomeFacts,
  type ReadonlyResourceMap,
  type ResourceFactory,
  type ResourceLease,
  type ResourceScope,
  type RollbackResult,
  type UnitOfWork,
  type UnitOfWorkFactory,
} from '../src/index.js';

const allowAuthorizer: Authorizer = {
  async authorize() {
    return { verdict: 'allow' as const, ruleId: 'test-allow' };
  },
  checkVisibility() {
    return { visible: true, accessHint: 'allowed' as const };
  },
};

function makeCtx(clock?: FakeClock): Context {
  const id = createIdentity('u1', 'user', ['admin'], { partition_id: 'p1' });
  const ctx = Context.create(id);
  return clock ? ctx.withClock(clock) : ctx;
}

const inputSchema = Type.Object({ x: Type.Integer() });
const outputSchema = Type.Object({ y: Type.Integer() });

function makeModule(
  fn: (inputs: Record<string, unknown>, ctx: Context) => Promise<Record<string, unknown>>,
  annotations?: Record<string, unknown>,
) {
  return {
    description: 'test module',
    inputSchema,
    outputSchema,
    annotations,
    execute: fn,
  };
}

describe('W4 Core extensions (TS)', () => {
  it('IV-07: requestApproval obeys global timeout deadline without dispatching', async () => {
    const clock = new FakeClock(1000);
    let dispatched = 0;
    let enteredResolve!: () => void;
    const entered = new Promise<void>((r) => { enteredResolve = r; });

    const hangingApproval: ApprovalHandler = {
      async requestApproval(_req: ApprovalRequest): Promise<ApprovalResult> {
        enteredResolve();
        return await new Promise<ApprovalResult>(() => {});
      },
      async verifyApproval(_cred: string, _b: ApprovalBinding, _now: number): Promise<ApprovalVerification> {
        return { valid: true, status: 'approved' };
      },
      async consumeApproval(_cred: string, _b: ApprovalBinding, _now: number): Promise<ApprovalConsumeResult> {
        return { consumed: true, status: 'consumed' };
      },
    };

    const reg = new Registry();
    reg.register('mod.a', makeModule(async (inputs) => {
      dispatched += 1;
      return { y: Number(inputs['x']) };
    }, { requires_approval: true }));

    const sink = new InMemoryAuditSink();
    const ex = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: sink,
      approvalHandler: hangingApproval,
      clock,
      settings: { globalTimeoutMs: 50 },
    });

    const p = ex.callAsync('mod.a', { x: 1 }, makeCtx(clock));
    await entered;
    clock.advance(60);
    await expect(p).rejects.toBeInstanceOf(ModuleTimeoutError);
    expect(dispatched).toBe(0);
    expect(sink.records.some((r) => r.phase === 'outcome' && r.executionState === 'not_executed')).toBe(true);
  });

  it('IV-23/IV-24: required pending approval fails closed when audit or coordinator fails', async () => {
    const reg = new Registry();
    reg.register('mod.p', makeModule(async (inputs) => ({ y: Number(inputs['x']) }), { requires_approval: true }));

    const pendingHandler: ApprovalHandler = {
      async requestApproval(): Promise<ApprovalResult> {
        return createApprovalResult({ status: 'pending', auditId: 'apr-corr-1' });
      },
      async verifyApproval(): Promise<ApprovalVerification> {
        return { valid: true, status: 'approved' };
      },
      async consumeApproval(): Promise<ApprovalConsumeResult> {
        return { consumed: true, status: 'consumed' };
      },
    };

    const failingSink: AuditSink = {
      async record(_rec: AuditRecord): Promise<AuditAck> {
        throw new Error('audit offline');
      },
    };

    const coordCalls: string[] = [];
    const makeCoord = (ok: boolean): ApprovalAuditCoordinator => ({
      async confirmApprovalAudit(corrId: string) {
        coordCalls.push(corrId);
        return { confirmed: ok, gateState: ok ? 'confirmed' : 'failed' };
      },
    });

    // Case A: audit sink fails -> AUDIT_PRE_DISPATCH_FAILED, coordinator not called
    const exA = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: failingSink,
      auditFailurePolicy: 'fail_closed',
      approvalHandler: pendingHandler,
      approvalAuditCoordinator: makeCoord(true),
    });
    await expect(exA.callAsync('mod.p', { x: 1 }, makeCtx())).rejects.toMatchObject({
      code: 'AUDIT_PRE_DISPATCH_FAILED',
    });
    expect(coordCalls).toHaveLength(0);

    // Case B: audit succeeds, coordinator rejects -> AUDIT_PRE_DISPATCH_FAILED + activation_pending_reconcile
    const exB = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: new InMemoryAuditSink(),
      auditFailurePolicy: 'fail_closed',
      approvalHandler: pendingHandler,
      approvalAuditCoordinator: makeCoord(false),
    });
    try {
      await exB.callAsync('mod.p', { x: 1 }, makeCtx());
      expect.fail('expected AUDIT_PRE_DISPATCH_FAILED');
    } catch (err) {
      expect(err).toBeInstanceOf(ModuleError);
      expect((err as ModuleError).code).toBe('AUDIT_PRE_DISPATCH_FAILED');
      expect((err as ModuleError).details?.['activation_pending_reconcile']).toBe(true);
    }
    expect(coordCalls).toHaveLength(1);

    // Case C: audit + coordinator succeed -> ApprovalPendingError
    const exC = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: new InMemoryAuditSink(),
      auditFailurePolicy: 'fail_closed',
      approvalHandler: pendingHandler,
      approvalAuditCoordinator: makeCoord(true),
    });
    await expect(exC.callAsync('mod.p', { x: 1 }, makeCtx())).rejects.toBeInstanceOf(ApprovalPendingError);
    expect(coordCalls).toHaveLength(2);
  });

  it('EX-03/EX-10: AdmissionGuard abort and reverse permit release on guard reject or intent fail', async () => {
    const events: string[] = [];
    const makePassGuard = (name: string): AdmissionGuard => ({
      acquire(view: AdmissionView): AdmissionPermit {
        events.push(`acquire:${name}:${view.partitionId}:${view.moduleId}`);
        return {
          recordOutcome(facts: PermitOutcomeFacts) {
            events.push(`record:${name}:dispatched=${facts.dispatched}:${facts.errorCode}`);
          },
          releaseCapacity() {
            events.push(`release:${name}`);
          },
        };
      },
    });
    const rejectGuard: AdmissionGuard = {
      acquire(): AdmissionPermit {
        events.push('acquire:reject');
        throw new ModuleError('CIRCUIT_OPEN', 'breaker open', undefined, undefined, undefined, true);
      },
    };

    let dispatched = 0;
    const reg = new Registry();
    reg.register('mod.g', makeModule(async (inputs) => {
      dispatched += 1;
      return { y: Number(inputs['x']) };
    }));

    const ex = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: new InMemoryAuditSink(),
      admissionGuards: [makePassGuard('g1'), rejectGuard],
    });
    await expect(ex.callAsync('mod.g', { x: 1 }, makeCtx())).rejects.toMatchObject({ code: 'CIRCUIT_OPEN' });
    expect(dispatched).toBe(0);
    expect(events).toEqual([
      'acquire:g1:p1:mod.g',
      'acquire:reject',
      'record:g1:dispatched=false:CIRCUIT_OPEN',
      'release:g1',
    ]);

    events.length = 0;
    const failingSink: AuditSink = {
      async record(): Promise<AuditAck> {
        throw new Error('disk full');
      },
    };
    const ex2 = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: failingSink,
      auditFailurePolicy: 'fail_closed',
      admissionGuards: [makePassGuard('g1'), makePassGuard('g2')],
    });
    await expect(ex2.callAsync('mod.g', { x: 1 }, makeCtx())).rejects.toMatchObject({ code: 'AUDIT_RESERVATION_FAILED' });
    expect(dispatched).toBe(0);
    expect(events).toEqual([
      'acquire:g1:p1:mod.g',
      'acquire:g2:p1:mod.g',
      'record:g1:dispatched=false:AUDIT_RESERVATION_FAILED',
      'record:g2:dispatched=false:AUDIT_RESERVATION_FAILED',
      'release:g2',
      'release:g1',
    ]);
  });

  it('EX-09: dispatched timeout holds permit capacity until producer exits', async () => {
    const clock = new FakeClock(1000);
    const events: string[] = [];
    let enteredResolve!: () => void;
    const entered = new Promise<void>((r) => { enteredResolve = r; });
    let gateResolve!: () => void;
    const gate = new Promise<void>((r) => { gateResolve = r; });

    const probeGuard: AdmissionGuard = {
      acquire(): AdmissionPermit {
        events.push('acquire');
        return {
          recordOutcome(facts: PermitOutcomeFacts) {
            events.push(`record:timedOut=${facts.timedOut}:state=${facts.executionState}`);
          },
          releaseCapacity() {
            events.push('release');
          },
        };
      },
    };

    const reg = new Registry();
    reg.register('mod.slow', makeModule(async () => {
      enteredResolve();
      await gate;
      events.push('producer_exited');
      return { y: 1 };
    }));

    const ex = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: new InMemoryAuditSink(),
      admissionGuards: [probeGuard],
      clock,
      settings: { defaultTimeoutMs: 50 },
    });

    const p = ex.callAsync('mod.slow', { x: 1 }, makeCtx(clock));
    await entered;
    clock.advance(60);
    await expect(p).rejects.toMatchObject({ code: 'MODULE_TIMEOUT', retryable: false });
    expect(events).toContain('record:timedOut=true:state=unknown');
    expect(events).not.toContain('release');

    gateResolve();
    await new Promise((r) => setTimeout(r, 10));
    expect(events.indexOf('producer_exited')).toBeGreaterThan(-1);
    expect(events.indexOf('producer_exited')).toBeLessThan(events.indexOf('release'));
  });

  it('WR-01..WR-08 & EX-08: ResourceFactory, UnitOfWork validate-before-commit, observer isolation, stream rejects UoW', async () => {
    const lifecycle: string[] = [];
    const cacheKey = createInjectKey<{ env: string }>('cache');
    const dbKey = createInjectKey<{ rows: string[]; insert(item: string): void }>('db');

    const cacheFactory: ResourceFactory<{ env: string }> = {
      injectKey: cacheKey,
      dependsOn: [],
      async open(_scope: ResourceScope, _resources: ReadonlyResourceMap): Promise<ResourceLease<{ env: string }>> {
        lifecycle.push('open:cache');
        return {
          value: { env: 'test' },
          async close() {
            lifecycle.push('close:cache');
          },
        };
      },
    };

    const makeUowFactory = (
      commitMode: 'committed' | 'rolled_back' | 'unknown' = 'committed',
      failBegin = false,
    ): UnitOfWorkFactory<{ rows: string[]; insert(item: string): void }> => ({
      injectKey: dbKey,
      dependsOn: [cacheKey],
      async begin(_scope: ResourceScope, resources: ReadonlyResourceMap): Promise<UnitOfWork<{ rows: string[]; insert(item: string): void }>> {
        expect(resources.has(cacheKey)).toBe(true);
        lifecycle.push('uow:begin');
        if (failBegin) throw new Error('pool exhausted');
        const rows: string[] = [];
        return {
          value: { rows, insert(item: string) { rows.push(item); } },
          async commit(): Promise<CommitResult> {
            lifecycle.push('uow:commit');
            return { state: commitMode };
          },
          async rollback(): Promise<RollbackResult> {
            lifecycle.push('uow:rollback');
            return { state: 'rolled_back' };
          },
        };
      },
    });

    const observed: Array<Record<string, unknown>> = [];
    const faultyObserver: OutcomeObserver = {
      observe(snap: unknown) {
        observed.push(snap as Record<string, unknown>);
        throw new Error('observer boom');
      },
    };

    const reg = new Registry();
    reg.register('mod.tx', makeModule(async (inputs, ctx) => {
      const cache = ctx.inject(cacheKey);
      const db = ctx.inject(dbKey) as Record<string, unknown>;
      expect('commit' in db).toBe(false);
      expect('rollback' in db).toBe(false);
      (db['insert'] as (s: string) => void)(cache.env);
      lifecycle.push('execute');
      return { y: Number(inputs['x']) + 1 };
    }));
    reg.register('mod.badout', makeModule(async () => {
      lifecycle.push('execute');
      return { wrong: 'shape' };
    }));

    const ex = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: new InMemoryAuditSink(),
      resourceFactories: [cacheFactory],
      unitOfWorkFactory: makeUowFactory('committed'),
      outcomeObservers: [faultyObserver],
    });

    // 1. Happy path
    const out = await ex.callAsync('mod.tx', { x: 4 }, makeCtx());
    expect(out).toEqual({ y: 5 });
    expect(lifecycle).toEqual(['open:cache', 'uow:begin', 'execute', 'uow:commit', 'close:cache']);
    expect(observed[observed.length - 1]?.['commitState']).toBe('committed');

    // 2. Output validation failure -> rollback BEFORE commit
    lifecycle.length = 0;
    await expect(ex.callAsync('mod.badout', { x: 1 }, makeCtx())).rejects.toBeInstanceOf(SchemaValidationError);
    expect(lifecycle).toEqual(['open:cache', 'uow:begin', 'execute', 'uow:rollback', 'close:cache']);
    expect(observed[observed.length - 1]?.['commitState']).toBe('rolled_back');

    // 3. Commit unknown -> TRANSACTION_COMMIT_UNKNOWN, retryable=false
    lifecycle.length = 0;
    const exUnk = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: new InMemoryAuditSink(),
      resourceFactories: [cacheFactory],
      unitOfWorkFactory: makeUowFactory('unknown'),
      outcomeObservers: [faultyObserver],
    });
    await expect(exUnk.callAsync('mod.tx', { x: 1 }, makeCtx())).rejects.toMatchObject({
      code: 'TRANSACTION_COMMIT_UNKNOWN',
      retryable: false,
    });
    expect(observed[observed.length - 1]?.['commitState']).toBe('unknown');

    // 4. Begin failure -> TRANSACTION_BEGIN_FAILED, cache closed
    lifecycle.length = 0;
    const exBeg = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: new InMemoryAuditSink(),
      resourceFactories: [cacheFactory],
      unitOfWorkFactory: makeUowFactory('committed', true),
    });
    await expect(exBeg.callAsync('mod.tx', { x: 1 }, makeCtx())).rejects.toMatchObject({
      code: 'TRANSACTION_BEGIN_FAILED',
    });
    expect(lifecycle).toEqual(['open:cache', 'uow:begin', 'close:cache']);

    // 5. WR-08: stream rejects UnitOfWorkFactory with CONFIG_INVALID
    await expect(async () => {
      for await (const _chunk of ex.stream('mod.tx', { x: 1 }, makeCtx())) {
        // never reached
      }
    }).rejects.toMatchObject({ code: 'CONFIG_INVALID' });
  });

  it('W5 IV-19: callAsyncWithTrace records all 11 real Clock-timed steps', async () => {
    const clock = new FakeClock(5000);
    const reg = new Registry();
    reg.register('mod.trace', makeModule(async (inputs) => {
      clock.advance(25);
      return { y: Number(inputs['x']) * 2 };
    }));
    const ex = new Executor({
      registry: reg,
      authorizer: allowAuthorizer,
      auditSink: new InMemoryAuditSink(),
      clock,
    });
    const [out, trace] = await ex.callWithTrace('mod.trace', { x: 3 }, makeCtx(clock));
    expect(out).toEqual({ y: 6 });
    expect(trace.success).toBe(true);
    expect(trace.steps.map((s) => s.name)).toEqual([
      'context_creation',
      'module_lookup',
      'pre_execute_authorization',
      'input_normalization',
      'input_validation',
      'post_validation_authorization',
      'approval_verification',
      'dispatch_admission',
      'execute',
      'output_validation',
      'audit_outcome',
    ]);
    const execStep = trace.steps.find((s) => s.name === 'execute');
    expect(execStep?.durationMs).toBe(25);
    expect(trace.totalDurationMs).toBe(25);
  });
});
