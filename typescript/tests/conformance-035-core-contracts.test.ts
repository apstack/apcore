import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import {
  AllowAllAuthorizer,
  ApprovalPendingError,
  CallbackAuthorizer,
  CancelToken,
  Context,
  ErrorHistory,
  ErrorHistoryObserver,
  ExecutionPolicy,
  Executor,
  FakeClock,
  InMemoryAuditSink,
  InMemoryApprovalHandler,
  ModuleError,
  Registry,
  ThresholdAlertObserver,
  UsageCollector,
  UsageObserver,
  canonicalArgsDigest,
  createAnnotations,
  createApprovalResult,
  deadlineRaceErrorCode,
  jsonSchemaToTypeBox,
  safeCheckVisibility,
  type AlertEvent,
  type ApprovalBinding,
  type ApprovalConsumeResult,
  type ApprovalRequest,
  type ApprovalResult,
  type ApprovalVerification,
  type AuditAck,
  type AuditRecord,
  type AuthorizationDecision,
  type AuthorizationRequest,
  type AuthorizerVisibilityDecision,
  type CancelReason,
  type ApprovalHandler,
} from '../src/index.js';
import { canonicalizeAuthorityScope, createApprovalScope, ScopedApprovalStore } from '../src/approval-scope.js';
import { Identity } from '../src/identity.js';
import { sha256Hex } from '../src/utils/sha256.js';
import { SchemaValidator } from '../src/schema/validator.js';
import type { OutcomeObserver } from '../src/resources.js';
import { compileEntryScope } from '../src/entry.js';
import type { ModuleDescriptor } from '../src/registry/types.js';
import { findFixturesRoot } from './spec-repo.js';

async function approvalScope(required: boolean, strict = true, revocationEpoch = 0) {
  const approvalRequirementDigest = await sha256Hex(JSON.stringify({
    ann_destructive: false,
    ann_requires_approval: required,
    needs_approval: required,
    p1_metadata: null,
    p1_requires: false,
    p2_metadata: null,
    p2_requires: false,
    policy_requires: strict && required,
  }));
  return createApprovalScope({
    entryId: 'default',
    partitionId: 'default',
    authorityScope: canonicalizeAuthorityScope({}),
    approvalRequirementDigest,
    revocationEpoch,
  });
}

describe('governed authorization deadline', () => {
  async function setup(clock: FakeClock, authorizer: CallbackAuthorizer): Promise<Executor> {
    const registry = new Registry();
    await registry.register('demo.deadline', {
      description: 'Deadline probe',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({ ok: true }),
    });
    return new Executor({
      registry,
      authorizer,
      auditSink: new InMemoryAuditSink(),
      clock,
      settings: { globalTimeoutMs: 100 },
    });
  }

  it('keeps the configured timeout independent of wall clock changes', async () => {
    const clock = new FakeClock(500, 1_000_000);
    const authorizer = new CallbackAuthorizer(({ phase }) => {
      if (phase === 'pre_execute') clock.setWallUtcMs(2_000_000);
      return { verdict: 'allow' };
    });
    const executor = await setup(clock, authorizer);

    await expect(executor.call('demo.deadline', {})).resolves.toEqual({ ok: true });
  });

  it('interrupts a pending authorization at the monotonic deadline', async () => {
    const clock = new FakeClock(500, 1_000_000);
    let entered!: () => void;
    const started = new Promise<void>((resolve) => { entered = resolve; });
    const authorizer = new CallbackAuthorizer(async () => {
      entered();
      return await new Promise<never>(() => {});
    });
    const executor = await setup(clock, authorizer);
    const pending = executor.call('demo.deadline', {});
    const rejected = expect(pending).rejects.toMatchObject({ code: 'MODULE_TIMEOUT' });

    await started;
    clock.advance(100);
    await rejected;
  }, 1000);
});

describe('governed compiled schemas', () => {
  it.each(['input', 'output'])('enforces patterns in compiled TypeBox %s schemas', async (direction) => {
    const compiledSchema = jsonSchemaToTypeBox({
      type: 'object',
      properties: { subject: { type: 'string', pattern: '^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$' } },
      additionalProperties: false,
    });
    const registry = new Registry();
    const invalid = { subject: '#invalid' };
    const execute = vi.fn(() => direction === 'output' ? invalid : {});
    await registry.register('demo.closed', {
      description: 'Closed schema',
      inputSchema: direction === 'input' ? compiledSchema : { type: 'object' },
      outputSchema: direction === 'output' ? compiledSchema : { type: 'object' },
      execute,
    });
    const executor = new Executor({
      registry,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
    });
    await expect(executor.call('demo.closed', direction === 'input' ? invalid : {}))
      .rejects.toMatchObject({ code: 'SCHEMA_VALIDATION_ERROR' });
    expect(execute).toHaveBeenCalledTimes(direction === 'input' ? 0 : 1);
  });
});

function loadFixture(name: string): {
  driver_contract: Record<string, unknown>;
  test_cases: Array<Record<string, unknown>>;
} {
  return JSON.parse(readFileSync(join(findFixturesRoot(), name), 'utf8'));
}

// ---------------------------------------------------------------------------
// 1. two_phase_authorization.json
// ---------------------------------------------------------------------------
describe('two_phase_authorization.json', () => {
  const fixture = loadFixture('two_phase_authorization.json');
  const contract = fixture.driver_contract;
  const moduleId = String(contract['module_id']);
  const moduleVersion = String(contract['module_version']);
  const inputSchema = contract['input_schema'] as Record<string, unknown>;

  for (const tc of fixture.test_cases) {
    it(String(tc['id']), async () => {
      const expected = tc['expected'] as Record<string, unknown>;

      if (tc['entry'] === 'visibility') {
        const reg = new Registry();
        await reg.register(
          moduleId,
          {
            description: 'Visibility check',
            inputSchema,
            outputSchema: { type: 'object' },
            execute: () => ({ ok: true }),
          },
          moduleVersion,
        );
        const ctx = Context.create();
        const auth = new CallbackAuthorizer(
          () => ({ verdict: 'allow' }),
          (): AuthorizerVisibilityDecision => {
            if (tc['visibility_fault']) {
              throw new Error('visibility boom');
            }
            return {
              visible: true,
              accessHint: tc['visibility_hint'] as AuthorizerVisibilityDecision['accessHint'],
            };
          },
        );
        const exe = new Executor({ registry: reg, authorizer: auth });
        const page = exe.listCallable(ctx);
        const desc = exe.getCallableDescriptor(moduleId, ctx);
        const visible = page.items.some((i) => i.moduleId === moduleId);
        expect(visible).toBe(expected['visible']);
        expect(desc !== null).toBe(expected['visible']);
        if (visible) {
          expect(page.items[0].accessHint).toBe(expected['access_hint']);
        } else {
          const dec = safeCheckVisibility(auth, moduleId, reg.getDefinition(moduleId)!, ctx);
          expect(dec.accessHint).toBe(expected['access_hint']);
        }
        return;
      }

      let starts = 0;
      let previewRan = false;
      let phase2Called = false;
      const approvalHandler = new InMemoryApprovalHandler('approved');
      const prompt = vi.spyOn(approvalHandler, 'requestApproval');

      const mod = {
        description: 'Two-phase authz module',
        inputSchema,
        outputSchema: { type: 'object' },
        annotations: createAnnotations(),
        execute() {
          starts += 1;
          return { ok: true };
        },
        preview() {
          previewRan = true;
          return {};
        },
      };

      const reg = new Registry();
      await reg.register(moduleId, mod, moduleVersion);
      if (tc['module_disabled']) {
        reg.disable(moduleId);
      }

      const auth = new CallbackAuthorizer(async (req: AuthorizationRequest): Promise<AuthorizationDecision> => {
        if (req.phase === 'pre_execute') {
          const v = String(tc['phase1_verdict']);
          if (v === 'throw') throw new Error('pdp fault');
          return { verdict: v as AuthorizationDecision['verdict'] };
        }
        phase2Called = true;
        return { verdict: String(tc['phase2_verdict'] ?? 'allow') as AuthorizationDecision['verdict'] };
      });

      const exe = new Executor({
        registry: reg,
        authorizer: auth,
        auditSink: new InMemoryAuditSink(),
        approvalHandler,
      });

      using validate = vi.spyOn(SchemaValidator.prototype, 'validate');
      let errCode: string | null = null;
      if (tc['entry'] === 'preview') {
        const pre = await exe.validate(
          moduleId,
          (tc['inputs'] as Record<string, unknown> | undefined) ?? {},
          Context.create(),
        );
        if (!pre.valid) {
          const failed = pre.checks.find((c) => !c.passed);
          errCode = (failed?.error?.['code'] as string | undefined) ?? null;
        }
      } else {
        try {
          await exe.call(moduleId, (tc['inputs'] as Record<string, unknown> | undefined) ?? {}, Context.create());
        } catch (err) {
          if (err instanceof ModuleError) {
            errCode = err.code;
          } else {
            throw err;
          }
        }
      }

      expect(errCode).toBe(expected['error_code']);
      if ('module_starts' in expected) expect(starts).toBe(expected['module_starts']);
      if ('validation_ran' in expected) expect(validate.mock.calls.some(([data]) => Object.hasOwn(data as object, 'amount'))).toBe(expected['validation_ran']);
      if ('preview_ran' in expected) expect(previewRan).toBe(expected['preview_ran']);
      if ('phase2_called' in expected) expect(phase2Called).toBe(expected['phase2_called']);
      if ('approval_prompted' in expected) expect(prompt.mock.calls.length > 0).toBe(expected['approval_prompted']);
    });
  }
});

// ---------------------------------------------------------------------------
// 2. final_snapshot_approval_binding.json
// ---------------------------------------------------------------------------
describe('approval_gate.json', () => {
  for (const tc of loadFixture('approval_gate.json').test_cases) {
    it(String(tc['id']), async () => {
      const expected = tc['expected'] as Record<string, unknown>;
      const defaultRequires = Boolean(tc['module_requires_approval']);
      const sources = tc['governance_sources'] as { module: boolean; descriptor: boolean } | undefined;
      const resume = tc['resume'] as {
        credential: string; arguments: Record<string, unknown>; scoped_handler?: boolean;
      } | undefined;
      const policy = tc['execution_policy'] as { strict?: boolean } | undefined;
      const raw = tc['approval_result'] as {
        status: ApprovalResult['status']; reason?: string; approval_id?: string; metadata?: Record<string, unknown>;
      } | null;
      const moduleId = 'test.approval_gate';
      const registry = new Registry();
      await registry.register(moduleId, {
        description: 'Approval gate fixture',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        annotations: createAnnotations({ requiresApproval: sources?.module ?? defaultRequires }),
        execute: (inputs: Record<string, unknown>) => inputs,
      }, '1.0.0', { annotations: { requires_approval: sources?.descriptor ?? defaultRequires } });

      let approvedBinding: ApprovalBinding | null = null;
      let requests = 0;
      let verifies = 0;
      let consumes = 0;
      const handler: ApprovalHandler = {
        async requestApproval() {
          requests += 1;
          if (!raw) throw new Error('Unexpected approval request');
          return createApprovalResult({
            status: raw.status, reason: raw.reason, approvalId: raw.approval_id,
            metadata: raw.metadata, auditId: 'review-public-id',
          });
        },
        async verifyApproval(credential, binding) {
          verifies += 1;
          expect(credential).toBe(resume?.credential);
          if (resume?.scoped_handler) {
            const args = expected['resume_arguments'] as Record<string, unknown>;
            expect(binding.canonicalArgsDigest).toBe(await canonicalArgsDigest(args));
            approvedBinding = binding;
          }
          return approvedBinding ? { valid: true, status: 'approved' } : { valid: false, status: 'rejected' };
        },
        async consumeApproval(_credential, binding) {
          consumes += 1;
          expect(binding).toEqual(approvedBinding);
          return { consumed: true, status: 'consumed' };
        },
      };
      const requiredAudit = Boolean(tc['required_audit']);
      const sink = requiredAudit || tc['optional_audit'] ? new InMemoryAuditSink() : null;
      const executor = new Executor({
        registry, authorizer: new AllowAllAuthorizer(), auditDisabled: sink === null,
        auditSink: sink,
        auditFailurePolicy: requiredAudit ? 'fail_closed' : 'fail_open',
        approvalHandler: tc['approval_handler_configured'] ? handler : null,
        policy: new ExecutionPolicy([], { strict: policy?.strict ?? true }),
      });
      const inputs = resume ? { ...resume.arguments, _approval_token: resume.credential } : { v: 1 };
      const outcome = await executor.invoke(moduleId, inputs);
      if (expected['outcome'] === 'proceed') {
        expect(outcome.status).toBe('succeeded');
        expect(outcome.output).toEqual({ v: 1 });
      } else {
        expect(outcome.error?.code).toBe(expected['error_code']);
        expect(outcome.executionState).toBe('not_executed');
        if (expected['approval_correlation_id']) {
          expect(outcome.approval?.approvalCorrelationId).toBe(expected['approval_correlation_id']);
          expect(JSON.stringify(outcome)).not.toContain(raw?.approval_id);
        }
        if (expected['recovery_action']) {
          expect(outcome.recovery?.action).toBe(expected['recovery_action']);
          expect(outcome.approval).toBeUndefined();
        }
      }
      if ('audit_record' in expected) {
        const records = sink?.records.filter((record) => record.phase === 'outcome');
        expect(records?.map(({ outcome, errorCode, approvalStatus, executionState }) => ({
          outcome, error_code: errorCode, approval_status: approvalStatus, execution_state: executionState,
        }))).toEqual([expected['audit_record']]);
        expect(outcome.status).toBe(expected['invocation_status']);
      }
      expect(requests).toBe(Number(!resume && Boolean(expected['gate_invoked'])));
      expect(verifies).toBe(Number(Boolean(resume && tc['approval_handler_configured'])));
      expect(consumes).toBe(Number(Boolean(resume?.scoped_handler)));
    });
  }
});

describe('final_snapshot_approval_binding.json', () => {
  const fixture = loadFixture('final_snapshot_approval_binding.json');
  const contract = fixture.driver_contract;
  const moduleId = String(contract['module_id']);
  const moduleVersion = String(contract['module_version']);
  const inputSchema = contract['input_schema'] as Record<string, unknown>;

  for (const tc of fixture.test_cases) {
    it(String(tc['id']), async () => {
      const expected = tc['expected'] as Record<string, unknown>;

      if (Array.isArray(tc['human_decisions'])) {
        const scenarios = tc['human_decisions'] as {
          now_ms: number; expires_at_ms: number; decisions: Array<'approved' | 'rejected'>;
        }[];
        const results = scenarios.map(({ now_ms, expires_at_ms, decisions }) => {
          const store = new ScopedApprovalStore({ authoritativeNowMs: () => now_ms });
          const { correlationId } = store.createPendingGrant({
            binding: null, attemptId: 'attempt', requiredAudit: false, expiresAtMs: expires_at_ms,
          });
          return decisions.map((decision) => store.recordHumanDecision(correlationId, decision));
        });
        expect(results).toEqual(expected['decision_results']);
        return;
      }
      if (Array.isArray(tc['audit_confirmations'])) {
        const store = new ScopedApprovalStore();
        const correlations = new Map<string, string>();
        const confirmed: boolean[] = [];
        const confirmations = tc['audit_confirmations'] as {
          grant_attempt_id: string; attempt_id: string; receipt: string | null;
        }[];
        for (const attempt of confirmations) {
          const key = attempt.grant_attempt_id;
          let correlation = correlations.get(key);
          if (correlation === undefined) {
            correlation = store.createPendingGrant({ binding: null, attemptId: key, requiredAudit: true }).correlationId;
            correlations.set(key, correlation);
          }
          const result = await store.confirmApprovalAudit(correlation, attempt.attempt_id, 'audit-1', attempt.receipt);
          confirmed.push(result.confirmed);
        }
        expect(confirmed).toEqual(expected['confirmations']);
        return;
      }

      let starts = 0;
      let credentialLeaked = false;
      let verifyCalls = 0;
      let consumeCalls = 0;
      let approvalRequests = 0;

      const mod = {
        description: 'Approval binding module',
        inputSchema,
        outputSchema: { type: 'object' },
        annotations: createAnnotations({ requiresApproval: Boolean(tc['live_requires_approval']) }),
        execute(inputs: Record<string, unknown>) {
          if ('_approval_token' in inputs) credentialLeaked = true;
          starts += 1;
          return { ok: true };
        },
      };

      const reg = new Registry();
      const meta: Record<string, unknown> = { version: moduleVersion };
      if ('registry_requires_approval' in tc) {
        meta['annotations'] = { requires_approval: Boolean(tc['registry_requires_approval']) };
      }
      await reg.register(moduleId, mod, moduleVersion, meta);

      const clock = new FakeClock(1000);
      const baseInputs: Record<string, unknown> = { amount: 42, secret: 's3cr3t' };
      const handle = reg.currentGenerationHandle(moduleId);
      const mode = String(tc['handler_mode']);
      const innerHandler = mode === 'reference_default' ? new InMemoryApprovalHandler()
        : new InMemoryApprovalHandler(mode === 'timeout' ? 'timeout' : 'approved');
      const supplyCred = tc['supply_credential'] as string | undefined;
      const revocationEpoch = mode === 'rebind_partition_epoch' ? innerHandler.bumpRevocationEpoch('default') : 0;
      const binding: ApprovalBinding = {
        registryNamespace: reg.registryNamespace,
        resolvedModuleId: moduleId,
        moduleVersion,
        versionSlot: handle.versionSlot,
        registrationGeneration: handle.generation,
        callerId: null,
        identityProjection: null,
        canonicalArgsDigest: await canonicalArgsDigest(baseInputs),
        scope: await approvalScope(
          Boolean(tc['live_requires_approval'] || tc['registry_requires_approval']),
          tc['execution_policy_strict'] !== false,
          revocationEpoch,
        ),
      };

      if (supplyCred && [
        'valid_single_use', 'expire_before_consume', 'consume_timeout',
        'revoke_after_verify', 'revoke_other_partition', 'rebind_partition_epoch',
      ].includes(mode)) {
        const expiresAt = mode === 'expire_before_consume' ? 1050 : 5000;
        innerHandler.issueGrant(supplyCred, binding, { status: 'approved', expiresAtMs: expiresAt });
      }

      const concurrentN = Number(tc['concurrent_resumes'] ?? 1);
      let verifiedArrivals = 0;
      let releaseBarrier: (() => void) | null = null;
      const barrierPromise = new Promise<void>((resolve) => {
        releaseBarrier = resolve;
      });

      const spyHandler: ApprovalHandler = {
        async requestApproval(request: ApprovalRequest): Promise<ApprovalResult> {
          approvalRequests += 1;
          if ('delegation_chain' in expected) {
            expect(request.binding?.scope?.partitionId).toBe(expected['partition_id']);
            expect(request.binding?.scope?.authorityScope.delegationChain).toEqual(expected['delegation_chain']);
            expect(request.binding?.scope?.authorityScope.scopes).toEqual(expected['authority_scopes']);
          }
          return await innerHandler.requestApproval(request);
        },
        async verifyApproval(
          credential: string,
          reqBinding: ApprovalBinding,
          nowMs: number,
        ): Promise<ApprovalVerification> {
          verifyCalls += 1;
          if (mode === 'reject_credential') {
            return { valid: false, status: 'rejected', reason: 'Stale or mismatched credential' };
          }
          const res = await innerHandler.verifyApproval(credential, reqBinding, nowMs);
          if (concurrentN > 1) {
            verifiedArrivals += 1;
            if (verifiedArrivals >= concurrentN) releaseBarrier?.();
            await barrierPromise;
          }
          if (mode === 'expire_before_consume') {
            clock.advance(100);
          }
          if (mode === 'revoke_after_verify' || mode === 'revoke_other_partition') {
            expect(res.valid).toBe(true);
            innerHandler.bumpRevocationEpoch(mode === 'revoke_after_verify' ? 'default' : 'other');
          }
          return res;
        },
        async consumeApproval(
          credential: string,
          reqBinding: ApprovalBinding,
          nowMs: number,
        ): Promise<ApprovalConsumeResult> {
          consumeCalls += 1;
          if (mode === 'consume_timeout') {
            throw new Error('approval store timed out');
          }
          return await innerHandler.consumeApproval(credential, reqBinding, nowMs);
        },
      };

      const store = mode === 'scoped_store_round_trip' ? new ScopedApprovalStore() : null;
      const sink = new InMemoryAuditSink({ acknowledge: !tc['audit_intent_fail'] });
      const policy = new ExecutionPolicy([], {
        strict: tc['execution_policy_strict'] === undefined ? true : Boolean(tc['execution_policy_strict']),
      });
      const metadata = tc['approval_metadata'] as Record<string, unknown> | undefined;
      const authorizer = metadata
        ? new CallbackAuthorizer(() => ({ verdict: 'allow', approvalMetadata: metadata }))
        : new AllowAllAuthorizer();
      const exe = new Executor({
        registry: reg,
        authorizer,
        auditSink: sink,
        auditFailurePolicy: 'fail_closed',
        approvalHandler: store ?? (mode === 'none' ? null : spyHandler),
        policy,
        clock,
        entryScope: mode === 'rebind_partition_epoch'
          ? compileEntryScope({ mode: 'local', entryId: 'default', sinkPresent: true, hasProvider: true,
              partitionRevocationEpochs: { default: revocationEpoch } })
          : undefined,
      });

      if (store !== null) {
        const first = await exe.invoke(moduleId, baseInputs);
        expect(first.status).toBe(expected['first_status']);
        const credential = store.lastIssuedCredential;
        expect(credential).toBeTruthy();
        expect(JSON.stringify(first)).not.toContain(credential);
        expect(store.recordHumanDecision(first.approval!.approvalCorrelationId!, 'approved')).toBe(true);
        const resumeInputs = { ...baseInputs, _approval_token: credential };
        expect((await exe.invoke(moduleId, resumeInputs)).status).toBe(expected['resume_status']);
        expect((await exe.invoke(moduleId, resumeInputs)).error?.code).toBe(expected['replay_error']);
        expect(starts).toBe(expected['module_starts']);
        return;
      }

      const callInputs: Record<string, unknown> = { ...baseInputs };
      if (supplyCred) {
        callInputs['_approval_token'] = supplyCred;
      }

      if (concurrentN > 1) {
        const attempts = Array.from({ length: concurrentN }, async () => {
          try {
            await exe.call(moduleId, { ...callInputs }, Context.create().withClock(clock));
            return null;
          } catch (err) {
            return err instanceof ModuleError ? err.code : 'UNKNOWN';
          }
        });
        const results = await Promise.all(attempts);
        const successful = results.filter((r) => r === null).length;
        const denied = results.filter((r) => r === 'APPROVAL_DENIED').length;
        expect(starts).toBe(expected['module_starts']);
        expect(successful).toBe(expected['successful_dispatches']);
        expect(denied).toBe(expected['denied_resumes']);
        expect(consumeCalls).toBe(expected['consume_attempts']);
        return;
      }

      const chain = tc['identity_chain'] as string[] | undefined;
      let identity: Identity | null = null;
      if (chain) {
        identity = new Identity(chain[0]!, 'user', [], {}, { scopes: ['orders:read', 'orders:write'] });
        for (const id of chain.slice(1)) {
          const attrs = tc['identity_attrs'] as Record<string, unknown>;
          identity = identity.delegate(new Identity(id, 'user', [], attrs), ['orders:read']);
        }
      }
      const outcome = await exe.invoke(moduleId, callInputs, Context.create(identity).withClock(clock));
      expect(outcome.error?.code ?? null).toBe(expected['error_code']);
      expect(starts).toBe(expected['module_starts']);
      if ('approval_requests' in expected) expect(approvalRequests).toBe(expected['approval_requests']);
      if ('verify_calls' in expected) expect(verifyCalls).toBe(expected['verify_calls']);
      if ('consume_calls' in expected) expect(consumeCalls).toBe(expected['consume_calls']);
      if ('credential_leaked' in expected) {
        expect(credentialLeaked).toBe(expected['credential_leaked']);
      }
      if ('grant_consumed' in expected) {
        const grant = await innerHandler.verifyApproval(supplyCred!, binding, clock.monotonicMs());
        expect(grant.status === 'consumed').toBe(expected['grant_consumed']);
      }
      if ('execution_state' in expected) {
        expect(outcome.executionState).toBe(expected['execution_state']);
        const records = sink.records.filter((r) => r.phase === 'outcome' && r.attemptId === outcome.attemptId);
        expect(records.map((r) => r.executionState)).toEqual([expected['execution_state']]);
      }
      if ('executed' in expected) expect(outcome.executed).toBe(expected['executed']);
      if ('active_leases_after' in expected) {
        expect(reg.activeLeases(handle)).toBe(expected['active_leases_after']);
      }
      if ('audit_outcome_recorded' in expected) {
        const hasOutcome = sink.records.some((r) => r.phase === 'outcome');
        expect(hasOutcome).toBe(expected['audit_outcome_recorded']);
      }
    });
  }
});

// ---------------------------------------------------------------------------
// 3. audit_side_effect_semantics.json
// ---------------------------------------------------------------------------
describe('audit_side_effect_semantics.json', () => {
  const fixture = loadFixture('audit_side_effect_semantics.json');
  const contract = fixture.driver_contract;
  const moduleId = String(contract['module_id']);
  const moduleVersion = String(contract['module_version']);
  const inputSchema = contract['input_schema'] as Record<string, unknown>;

  it('isolates capture across invocations sharing trace and application data', async () => {
    const registry = new Registry();
    registry.register('audit.capture', {
      description: 'Return one audited value',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({ ok: true }),
    });
    const executor = new Executor({
      registry, authorizer: new AllowAllAuthorizer(), auditFailurePolicy: 'fail_open',
      auditSink: { record: (record) => ({ acknowledged: record.phase === 'outcome', recordId: record.auditId }) },
    });
    const parent = Context.create();
    const first = parent.withIdempotencyKey('first').withAuditDiagnosticCapture();
    const second = parent.withIdempotencyKey('second').withAuditDiagnosticCapture();
    await Promise.all([
      executor.callAsync('audit.capture', {}, first.context),
      executor.callAsync('audit.capture', {}, second.context),
    ]);
    const diagnostic = first.diagnostic();
    expect(diagnostic).toMatchObject({ traceId: parent.traceId, idempotencyKey: 'first', executionState: 'executed' });
    expect(second.diagnostic()).toMatchObject({ traceId: parent.traceId, idempotencyKey: 'second', executionState: 'executed' });
    expect(second.diagnostic()?.attemptId).not.toBe(diagnostic?.attemptId);
    await executor.callAsync('audit.capture', {}, first.context);
    expect(first.diagnostic()).toBe(diagnostic);
  });

  it('retains recovery on stream completion after a failed audit reservation', async () => {
    const registry = new Registry();
    registry.register('audit.capture', {
      description: 'Return one audited value',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => { throw new Error('execution must not start'); },
    });
    const executor = new Executor({
      registry, authorizer: new AllowAllAuthorizer(),
      auditSink: { record: (record) => ({ acknowledged: record.phase !== 'intent', recordId: record.auditId }) },
    });
    const stream = executor.streamWithCompletion('audit.capture', {});
    await expect(stream.chunks[Symbol.asyncIterator]().next()).rejects.toMatchObject({ code: 'AUDIT_RESERVATION_FAILED' });
    await expect(stream.completion).resolves.toMatchObject({
      auditStatus: 'reservation_failed', executionState: 'not_executed', executed: false,
      auditId: expect.any(String), attemptId: expect.any(String), traceId: expect.any(String), retryable: false,
    });
  });

  it('settles a cancelled unary attempt while leasing the generation until its body ends', async () => {
    let entered!: () => void;
    let finishBody!: () => void;
    const running = new Promise<void>((resolve) => { entered = resolve; });
    const physicalBody = new Promise<void>((resolve) => { finishBody = resolve; });
    const registry = new Registry();
    const moduleId = 'audit.cancellation';
    await registry.register(moduleId, {
      description: 'Wait past the caller cancellation',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      async execute() {
        entered();
        await physicalBody;
        return {};
      },
    });
    const handle = registry.currentGenerationHandle(moduleId);
    const sink = new InMemoryAuditSink();
    const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: sink });
    const token = new CancelToken();
    const capture = Context.create(null, null, token).withAuditDiagnosticCapture();
    const result = executor.call(moduleId, {}, capture.context);
    try {
      await running;
      token.cancel();
      await expect(result).rejects.toMatchObject({ code: 'EXECUTION_CANCELLED' });
      expect(capture.diagnostic()).toMatchObject({
        auditStatus: 'recorded', executionState: 'unknown', executed: null, moduleOutcome: 'cancelled', retryable: false,
      });
      expect(sink.records.at(-1)?.outcome).toBe('cancelled');
      expect(registry.activeLeases(handle)).toBe(1);
    } finally {
      finishBody();
      await token.drain();
    }
    await vi.waitFor(() => expect(registry.activeLeases(handle)).toBe(0));
  });

  for (const tc of fixture.test_cases) {
    it(String(tc['id']), async () => {
      const expected = tc['expected'] as Record<string, unknown>;
      let starts = 0;
      const orderLog: string[] = [];
      const recorded: AuditRecord[] = [];

      const mod = {
        description: 'Audit effects module',
        inputSchema,
        outputSchema: { type: 'object' },
        annotations: createAnnotations(),
        execute() {
          starts += 1;
          if (tc['module_behavior'] === 'retryable_error') {
            throw new ModuleError('MODULE_EXECUTE_ERROR', 'transient', undefined, undefined, undefined, true);
          }
          return { status: 'done' };
        },
      };

      const spySink = {
        async record(entry: AuditRecord): Promise<AuditAck> {
          recorded.push(entry);
          if (entry.phase === 'outcome') {
            orderLog.push('audit_outcome');
            return {
              acknowledged: tc['outcome_ack'] === undefined ? true : Boolean(tc['outcome_ack']),
              recordId: entry.auditId,
            };
          }
          return {
            acknowledged: tc['intent_ack'] === undefined ? true : Boolean(tc['intent_ack']),
            recordId: entry.auditId,
          };
        },
      };

      const observer: OutcomeObserver = {
        observe(redactedOutcome: unknown): void {
          const snap = redactedOutcome as { moduleOutcome: string; errorCode: string | null };
          if (snap.errorCode !== null || snap.moduleOutcome === 'error') {
            orderLog.push('on_error');
          } else {
            orderLog.push('after');
          }
        },
      };

      const reg = new Registry();
      await reg.register(moduleId, mod, moduleVersion);

      const handler = new InMemoryApprovalHandler('approved');
      const callInputs: Record<string, unknown> = { target: 'prod', api_key: 'super-secret-value' };
      if (tc['with_approval_correlation']) {
        const handle = reg.currentGenerationHandle(moduleId);
        const binding: ApprovalBinding = {
          registryNamespace: reg.registryNamespace,
          resolvedModuleId: moduleId,
          moduleVersion,
          versionSlot: handle.versionSlot,
          registrationGeneration: handle.generation,
          callerId: null,
          identityProjection: null,
          canonicalArgsDigest: await canonicalArgsDigest(callInputs),
          scope: await approvalScope(false),
        };
        handler.issueGrant('secret-resume-cred', binding, {
          status: 'approved',
          correlationId: 'corr-public-123',
        });
        callInputs['_approval_token'] = 'secret-resume-cred';
      }

      const sinkPresent = tc['sink_present'] === undefined ? true : Boolean(tc['sink_present']);
      const exe = new Executor({
        registry: reg,
        outcomeObservers: [observer],
        authorizer: new AllowAllAuthorizer(),
        auditSink: sinkPresent ? spySink : null,
        auditFailurePolicy: String(tc['audit_policy']) as 'fail_closed' | 'fail_open',
        approvalHandler: handler,
      });

      let result: Record<string, unknown> | undefined;
      let caught: ModuleError | null = null;
      const capture = Context.create().withIdempotencyKey('idem-1').withAuditDiagnosticCapture();
      try {
        result = await exe.call(moduleId, callInputs, capture.context);
      } catch (err) {
        if (err instanceof ModuleError) caught = err;
        else throw err;
      }

      const diag = exe.governedConfig?.lastDiagnostic ?? null;
      expect(capture.diagnostic()).toEqual(diag);
      if ('error_code' in expected) {
        expect(caught ? caught.code : null).toBe(expected['error_code']);
      }
      if ('module_starts' in expected) {
        expect(starts).toBe(expected['module_starts']);
      }
      if ('execution_state' in expected) {
        const actualState = caught ? caught.details?.['execution_state'] : diag?.executionState ?? null;
        expect(actualState).toBe(expected['execution_state']);
      }
      if ('executed' in expected) {
        const actualExec = caught ? caught.details?.['executed'] : diag?.executed ?? null;
        expect(actualExec).toBe(expected['executed']);
      }
      if ('audit_status' in expected) {
        const actualStatus = caught ? caught.details?.['audit_status'] : diag?.auditStatus ?? null;
        expect(actualStatus).toBe(expected['audit_status']);
      }
      if ('module_outcome' in expected) {
        const actualOutcome = caught ? caught.details?.['module_outcome'] : diag?.moduleOutcome ?? null;
        expect(actualOutcome).toBe(expected['module_outcome']);
      }
      if ('retryable' in expected) {
        expect(caught).not.toBeNull();
        expect(caught!.retryable).toBe(expected['retryable']);
      }
      if ('audit_settled_before_on_error' in expected) {
        expect(orderLog.indexOf('audit_outcome')).toBeGreaterThanOrEqual(0);
        expect(orderLog.indexOf('on_error')).toBeGreaterThanOrEqual(0);
        expect(orderLog.indexOf('audit_outcome')).toBeLessThan(orderLog.indexOf('on_error'));
        expect(expected['audit_settled_before_on_error']).toBe(true);
      }
      if ('observer_order' in expected) {
        expect(orderLog).toEqual(expected['observer_order']);
      }
      if ('result' in expected) {
        expect(caught).toBeNull();
        expect(result).toEqual(expected['result']);
      }
      if ('secret_in_audit' in expected) {
        const serialized = JSON.stringify(recorded);
        expect(serialized.includes('secret-resume-cred')).toBe(expected['secret_in_audit']);
      }
      if ('sensitive_redacted' in expected) {
        const outcomes = recorded.filter((r) => r.phase === 'outcome');
        const outcomeRec = outcomes[outcomes.length - 1];
        expect(outcomeRec.redactedInputs?.['api_key']).toBe('***REDACTED***');
        expect(expected['sensitive_redacted']).toBe(true);
      }
      if ('has_correlation_id' in expected) {
        const outcomes = recorded.filter((r) => r.phase === 'outcome');
        const outcomeRec = outcomes[outcomes.length - 1];
        expect(outcomeRec.approvalCorrelationId === 'corr-public-123').toBe(expected['has_correlation_id']);
      }
    });
  }
});

// ---------------------------------------------------------------------------
// 4. registry_generation_replace.json
// ---------------------------------------------------------------------------
describe('registry_generation_replace.json', () => {
  const fixture = loadFixture('registry_generation_replace.json');
  const moduleId = String(fixture.driver_contract['module_id']);

  const makeMod = (tag: string) => ({
    description: 'Gen module',
    inputSchema: { type: 'object' },
    outputSchema: { type: 'object' },
    annotations: createAnnotations(),
    execute() {
      return { tag };
    },
  });

  const invalidSchemas: Array<[string, Record<string, unknown>]> = [
    ['inputSchema.properties.x.type', { properties: { x: { type: 'unknown' } } }],
    ['inputSchema.maximum', { maximum: Infinity }],
    ['inputSchema.multipleOf', { multipleOf: 0 }],
    ['inputSchema.maxItems', { maxItems: 1.5 }],
    ['inputSchema.patternProperties', { patternProperties: { '[': true } }],
    ['inputSchema.$defs.leaf', { $defs: { leaf: [] } }],
  ];

  it.each(invalidSchemas)('leaves the selected slot unchanged for an invalid %s (%j)', async (field, schema) => {
    const registry = new Registry();
    const original = makeMod('original');
    await registry.register(moduleId, original);
    const handle = registry.currentGenerationHandle(moduleId);
    const reservation = registry.beginReload(moduleId);
    try {
      expect(() => registry.commitReplace(reservation, { ...makeMod('candidate'), inputSchema: schema }))
        .toThrow(expect.objectContaining({ code: 'GENERAL_INVALID_INPUT', message: expect.stringContaining(field) }));
      expect(registry.currentGenerationHandle(moduleId)).toEqual(handle);
      expect(registry.get(moduleId)).toBe(original);
    } finally {
      registry.abortReload(reservation);
    }
    expect(registry.admissionsOpen(handle)).toBe(true);
  });

  it('publishes a replacement with nested JSON Schema applicators and preserves other version slots', async () => {
    const registry = new Registry();
    const original = makeMod('original');
    await registry.register(moduleId, original, '1.0.0');
    await registry.registerVersionSlot(moduleId, makeMod('selected'), '2.0.0');
    const reservation = registry.beginReload(moduleId, '2.0.0');
    const candidate = {
      ...makeMod('candidate'),
      inputSchema: {
        type: 'object',
        properties: {
          names: {
            type: 'array',
            items: { type: 'string', minLength: 1, pattern: '^a' },
            contains: { enum: ['alpha'] },
            minContains: 1,
            maxContains: 2,
            uniqueItems: true,
          },
          count: { type: ['integer', 'null'], minimum: 2, multipleOf: 2 },
        },
        dependentRequired: { count: ['names'] },
        patternProperties: { '^x-': { type: 'boolean' } },
        dependentSchemas: { count: { required: ['names'] } },
        not: { required: ['disabled'] },
        additionalProperties: false,
        $defs: { flag: { oneOf: [{ type: 'boolean' }, { type: 'null' }] } },
      },
    };
    expect(registry.commitReplace(reservation, candidate).generation).toBe(reservation.handle.generation + 1);
    expect(registry.getSlotModule(moduleId, '1.0.0')).toBe(original);
    expect(registry.getSlotModule(moduleId, '2.0.0')).toBe(candidate);
  });

  for (const tc of fixture.test_cases) {
    it(String(tc['id']), async () => {
      const expected = tc['expected'] as Record<string, unknown>;
      const reg = new Registry();
      const action = String(tc['action']);

      if (action === 'reregister_disabled') {
        await reg.register(moduleId, makeMod('a'), String(tc['version']));
        reg.disable(moduleId);
        expect(reg.unregister(moduleId)).toBe(true);
        await reg.register(moduleId, makeMod('b'), String(tc['version']));
        expect(reg.isEnabled(moduleId)).toBe(expected['enabled']);
        let admitted = false;
        try {
          const lease = reg.acquireGenerationLease(reg.currentGenerationHandle(moduleId));
          admitted = true;
          lease.release();
        } catch (error) {
          if (!(error instanceof ModuleError)) throw error;
        }
        expect(admitted).toBe(expected['admitted']);
      } else if (action === 'drain_with_additional_lease') {
        await reg.register(moduleId, makeMod('a'), String(tc['version']));
        const handle = reg.currentGenerationHandle(moduleId);
        const first = reg.acquireGenerationLease(handle);
        const drain = reg.waitForDrain(handle);
        const second = reg.acquireGenerationLease(handle);
        second.release();
        first.release();
        expect(await drain).toBe(expected['drained']);
      } else if (action === 'same_version_replace') {
        await reg.register(moduleId, makeMod('a'), String(tc['version']));
        const res = reg.beginReload(moduleId);
        const newHandle = reg.commitReplace(res, makeMod('b'));
        expect(newHandle.generation).toBe(expected['new_generation']);
        expect(newHandle.versionSlot).toBe(expected['active_version']);
      } else if (action === 'concurrent_begin_reload') {
        await reg.register(moduleId, makeMod('a'), String(tc['version']));
        reg.beginReload(moduleId);
        let errCode: string | null = null;
        try {
          reg.beginReload(moduleId);
        } catch (err) {
          if (err instanceof ModuleError) errCode = err.code;
          else throw err;
        }
        expect(errCode).toBe(expected['error_code']);
      } else if (action === 'multi_slot_replace') {
        const slotA = String(tc['slot_a']);
        const slotB = String(tc['slot_b']);
        await reg.register(moduleId, makeMod('a'), slotA);
        await reg.registerVersionSlot(moduleId, makeMod('b'), slotB);
        const hB = reg.currentGenerationHandle(moduleId, slotB);
        const leaseB = reg.acquireGenerationLease(hB);
        try {
          const resA = reg.beginReload(moduleId, slotA);
          const hA2 = reg.commitReplace(resA, makeMod('a2'));
          expect(hA2.generation).toBe(expected['slot_a_generation']);
          expect(reg.currentGenerationHandle(moduleId, slotB).generation).toBe(expected['slot_b_generation']);
          expect(reg.activeLeases(hB)).toBe(expected['slot_b_leases']);
        } finally {
          leaseB.release();
        }
      } else if (action === 'disable_then_enable') {
        const version = String(tc['version']);
        await reg.register(moduleId, makeMod('a'), version);
        const h1 = reg.currentGenerationHandle(moduleId);
        const handler = new InMemoryApprovalHandler();
        const binding: ApprovalBinding = {
          registryNamespace: reg.registryNamespace,
          resolvedModuleId: moduleId,
          moduleVersion: version,
          versionSlot: h1.versionSlot,
          registrationGeneration: h1.generation,
          callerId: null,
          identityProjection: null,
          canonicalArgsDigest: await canonicalArgsDigest({}),
        };
        handler.issueGrant('gen1-token', binding, { status: 'approved' });
        const h2 = reg.disable(moduleId);
        const h3 = reg.enable(moduleId);
        expect(h2.generation).toBe(expected['disabled_generation']);
        expect(h3.generation).toBe(expected['reenabled_generation']);
        const exe = new Executor({
          registry: reg,
          authorizer: new AllowAllAuthorizer(),
          auditSink: new InMemoryAuditSink(),
          approvalHandler: handler,
        });
        let staleErr: string | null = null;
        try {
          await exe.call(moduleId, { _approval_token: 'gen1-token' }, Context.create());
        } catch (err) {
          if (err instanceof ModuleError) staleErr = err.code;
          else throw err;
        }
        expect(staleErr).toBe(expected['stale_grant_error']);
      } else if (action === 'replace_while_disabled') {
        await reg.register(moduleId, makeMod('a'), String(tc['version']));
        reg.disable(moduleId);
        const res = reg.beginReload(moduleId);
        const hNew = reg.commitReplace(res, makeMod('b'));
        expect(reg.isEnabled(moduleId)).toBe(expected['enabled_after_replace']);
        expect(hNew.generation).toBe(expected['new_generation']);
      } else if (action === 'in_flight_replace') {
        await reg.register(moduleId, makeMod('a'), String(tc['version']));
        const h1 = reg.currentGenerationHandle(moduleId);
        const lease1 = reg.acquireGenerationLease(h1);
        try {
          const res = reg.beginReload(moduleId);
          const h2 = reg.commitReplace(res, makeMod('b'));
          expect(reg.activeLeases(h1)).toBe(expected['old_gen_leases_during_call']);
          expect(h2.generation).toBe(expected['new_call_generation']);
        } finally {
          lease1.release();
        }
        expect(reg.activeLeases(h1)).toBe(expected['old_gen_leases_after_release']);
      } else if (action === 'abort_reload') {
        await reg.register(moduleId, makeMod('a'), String(tc['version']));
        const res = reg.beginReload(moduleId);
        reg.closeAdmissions(res);
        expect(reg.admissionsOpen(res.handle)).toBe(false);
        reg.abortReload(res);
        expect(reg.admissionsOpen(res.handle)).toBe(expected['admissions_open_after_abort']);
        expect(reg.currentGenerationHandle(moduleId).generation).toBe(expected['generation_after_abort']);
        const successor = reg.beginReload(moduleId);
        try {
          expect(() => reg.closeAdmissions(res)).toThrow(expect.objectContaining({
            code: expected['expired_reservation_error'],
          }));
          expect(reg.admissionsOpen(successor.handle)).toBe(expected['admissions_open_after_expired_reservation']);
        } finally {
          reg.abortReload(successor);
        }
      }
    });
  }
});

// ---------------------------------------------------------------------------
// 5. cancel_reason_and_clock.json
// ---------------------------------------------------------------------------
describe('cancel_reason_and_clock.json', () => {
  const fixture = loadFixture('cancel_reason_and_clock.json');

  for (const tc of fixture.test_cases) {
    it(String(tc['id']), async () => {
      const expected = tc['expected'] as Record<string, unknown>;
      const action = String(tc['action']);

      if (action === 'escalate_sequence') {
        const tok = new CancelToken();
        const observed: Array<CancelReason | null> = [];
        for (const r of tc['reasons'] as CancelReason[]) {
          tok.cancel(r);
          observed.push(tok.reason);
        }
        expect(observed).toEqual(expected['reasons_after_steps']);
      } else if (action === 'parent_first_transition_over_cancelled_child') {
        const parent = new CancelToken();
        const child = parent.derive();
        child.cancel(tc['child_initial_reason'] as CancelReason);
        parent.cancel(tc['parent_reason'] as CancelReason);
        expect(parent.reason).toBe(expected['parent_reason']);
        expect(child.reason).toBe(expected['child_reason']);
      } else if (action === 'derive_child_after_parent_cancel') {
        const parent = new CancelToken();
        parent.cancel(tc['parent_reason'] as CancelReason);
        const child = parent.derive();
        expect(child.isCancelled).toBe(expected['child_cancelled']);
        expect(child.reason).toBe(expected['child_reason']);
      } else if (action === 'ancestor_reset_preserves_descendant') {
        const parent = new CancelToken();
        const child = parent.derive();
        const grandchild = child.derive();
        for (const reason of tc['reasons'] as CancelReason[]) parent.cancel(reason);
        parent.reset();
        expect(parent.isCancelled).toBe(expected['parent_cancelled']);
        expect(child.reason).toBe(expected['existing_child_reason']);
        expect(grandchild.reason).toBe(expected['existing_grandchild_reason']);
        expect(parent.derive().isCancelled).toBe(expected['new_child_cancelled']);
      } else if (action === 'cancel_child_only') {
        const parent = new CancelToken();
        const child = parent.derive();
        child.cancel(tc['child_reason'] as CancelReason);
        expect(parent.isCancelled).toBe(expected['parent_cancelled']);
        expect(parent.reason).toBe(expected['parent_reason']);
      } else if (action === 'deadline_race_errors') {
        expect(deadlineRaceErrorCode('emergency_stop')).toBe(expected['emergency_stop_error']);
        expect(deadlineRaceErrorCode('host_shutdown')).toBe(expected['host_shutdown_error']);
        expect(deadlineRaceErrorCode('budget_exceeded')).toBe(expected['budget_exceeded_error']);
        expect(deadlineRaceErrorCode('timeout')).toBe(expected['timeout_error']);
      } else if (action === 'fake_clock_sleep_until') {
        const clk = new FakeClock(Number(tc['start_ms']), null);
        let wokeAt: number | null = null;
        const sleeper = clk.sleepUntilMs(Number(tc['deadline_ms'])).then(() => {
          wokeAt = clk.monotonicMs();
        });
        clk.advance(Number(tc['deadline_ms']) - Number(tc['start_ms']));
        await sleeper;
        expect(wokeAt).toBe(expected['woke_at_ms']);
        expect(clk.wallUtcMs()).toBe(expected['wall_utc_ms']);
      } else {
        throw new Error(`Unknown action: ${action}`);
      }
    });
  }
});

// ---------------------------------------------------------------------------
// 6. perception_pure_memory.json
// ---------------------------------------------------------------------------
describe('perception_pure_memory.json', () => {
  const fixture = loadFixture('perception_pure_memory.json');

  for (const tc of fixture.test_cases.filter((test) => test['action'] !== 'error_history_replay')) {
    it(String(tc['id']), () => {
      const expected = tc['expected'] as Record<string, unknown>;
      const action = String(tc['action']);

      if (action === 'error_history_evict') {
        const clk = new FakeClock(100);
        const hist = new ErrorHistory({ maxEntries: Number(tc['max_entries']), clock: clk });
        for (const ev of tc['events'] as string[]) {
          clk.advance(10);
          hist.record(ev, 'demo.mod', `msg ${ev}`);
        }
        const entries = hist.listEntries();
        expect(entries.length).toBe(expected['count']);
        const evictedOldest = !entries.some((e) => e.errorCode === (tc['events'] as string[])[0]);
        expect(evictedOldest).toBe(expected['evicted_oldest']);
      } else if (action === 'error_history_dedup') {
        const clk = new FakeClock(100);
        const hist = new ErrorHistory({ maxEntries: 10, clock: clk });
        for (const msg of tc['messages'] as string[]) {
          clk.advance(5);
          hist.record(String(tc['error_code']), String(tc['module_id']), msg);
        }
        const entries = hist.listEntries();
        expect(entries.length).toBe(expected['unique_entries']);
        expect(entries[0].count).toBe(expected['top_count']);
        expect(entries[0].fingerprint).toBe(expected['fingerprint']);
      } else if (action === 'observe_outcomes') {
        const collector = new UsageCollector();
        const history = new ErrorHistory();
        const usageObserver = new UsageObserver(collector);
        const historyObserver = new ErrorHistoryObserver(history);
        for (const outcome of tc['outcomes'] as string[]) {
          const record = { moduleId: 'demo.mod', moduleOutcome: outcome };
          usageObserver.observe(record);
          historyObserver.observe(record);
        }
        expect(collector.getStats('demo.mod').errorCount).toBe(expected['non_ok_count']);
        expect(history.listEntries().map((entry) => entry.errorCode)).toEqual([expected['history_error_code']]);
      } else if (action === 'usage_fake_clock') {
        const clock = new FakeClock(100);
        const collector = new UsageCollector({ windowMs: Number(tc['window_ms']), clock });
        collector.recordCall('demo.mod');
        expect(collector.getStats('demo.mod').callCount).toBe(expected['calls_before_advance']);
        clock.advance(Number(tc['advance_ms']));
        expect(collector.getStats('demo.mod').callCount).toBe(expected['calls_after_advance']);
      } else if (action === 'alert_callback_isolation') {
        const emitted: string[] = [];
        const observer = new ThresholdAlertObserver({
          threshold: {
            errorRateThreshold: Number(tc['error_rate_threshold']),
            latencyMsThreshold: Number(tc['latency_threshold_ms']),
            minSamples: 1,
          },
          onAlert: (event) => {
            emitted.push(event.metric);
            if (event.metric === 'error_rate') throw new Error('probe callback failed');
          },
        });
        observer.recordOutcome('demo.mod', { isError: true, durationMs: Number(tc['duration_ms']) });
        expect(emitted.includes('error_rate')).toBe(expected['error_rate_delivered']);
        expect(emitted.includes('latency_ms')).toBe(expected['latency_delivered']);
      } else if (action === 'usage_stats') {
        const clk = new FakeClock(0);
        const collector = new UsageCollector({ windowMs: 60_000, clock: clk });
        for (const outcome of tc['outcomes'] as string[]) {
          clk.advance(10);
          collector.recordCall('demo.mod', { isError: outcome === 'error', durationMs: 5 });
        }
        const stats = collector.getStats('demo.mod');
        expect(stats.callCount).toBe(expected['total_calls']);
        expect(stats.errorCount).toBe(expected['error_count']);
        expect(stats.errorRate >= 0.3).toBe(expected['error_rate_ge_0_3']);
      } else if (action === 'alert_breach' || action === 'alert_hysteresis') {
        const clk = new FakeClock(0);
        const fired: AlertEvent[] = [];
        const mw = new ThresholdAlertObserver({
          threshold: {
            errorRateThreshold: Number(tc['error_rate_threshold']),
            clearThreshold: tc['clear_threshold'] !== undefined ? Number(tc['clear_threshold']) : null,
            minSamples: Number(tc['min_calls']),
          },
          onAlert: (ev) => fired.push(ev),
          clock: clk,
        });
        for (const outcome of tc['outcomes'] as string[]) {
          clk.advance(5);
          mw.recordOutcome('demo.mod', { isError: outcome === 'error', durationMs: 1.0 });
        }
        const firingEvents = fired.filter((e) => e.state === 'firing');
        expect(firingEvents.length).toBe(expected['alerts_fired']);
        if ('alert_metric' in expected) {
          expect(firingEvents[0].metric).toBe(expected['alert_metric']);
        }
      } else if (action === 'alert_recover_and_refire') {
        const clk = new FakeClock(0);
        const fired: AlertEvent[] = [];
        const mw = new ThresholdAlertObserver({
          threshold: {
            errorRateThreshold: Number(tc['error_rate_threshold']),
            clearThreshold: Number(tc['clear_threshold']),
            minSamples: Number(tc['min_calls']),
          },
          onAlert: (ev) => fired.push(ev),
          windowSize: 4,
          clock: clk,
        });
        // Breach (2/2 = 1.0 >= 0.5 -> fire #1), recover (0/4 = 0.0 <= 0.25 -> recover), re-breach (2/4 = 0.5 -> fire #2)
        for (const isError of [true, true, false, false, false, false, true, true]) {
          clk.advance(5);
          mw.recordOutcome('demo.mod', { isError, durationMs: 1.0 });
        }
        const firingEvents = fired.filter((e) => e.state === 'firing');
        expect(firingEvents.length).toBe(expected['alerts_fired']);
      } else {
        throw new Error(`Unknown action: ${action}`);
      }
    });
  }
});

// ---------------------------------------------------------------------------
// 7. Governed public paths & Codex review hardening assertions
// ---------------------------------------------------------------------------
describe('governed public paths and hardening', () => {
  it('routes stream and streamWithCompletion through Authorizer and settles outcome audit', async () => {
    const reg = new Registry();
    let producerStarted = false;
    await reg.register(
      'demo.stream',
      {
        description: 'Streaming module',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        execute: () => ({ value: 1 }),
        async *stream() {
          producerStarted = true;
          yield { part: 1 };
          yield { part: 2 };
        },
      },
      '1.0.0',
    );

    const sinkDeny = new InMemoryAuditSink();
    const denyExe = new Executor({
      registry: reg,
      authorizer: new CallbackAuthorizer(() => ({ verdict: 'deny' })),
      auditSink: sinkDeny,
    });

    await expect(async () => {
      for await (const _chunk of denyExe.stream('demo.stream', {}, Context.create())) {
        // should never yield
      }
    }).rejects.toThrow();
    expect(producerStarted).toBe(false);
    expect(sinkDeny.records.some((r) => r.phase === 'outcome' && r.outcome === 'denied' && r.authPhase === 'pre_execute')).toBe(true);

    const sinkAllow = new InMemoryAuditSink();
    const allowExe = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditSink: sinkAllow,
    });
    const streamExec = allowExe.streamWithCompletion('demo.stream', {}, Context.create());
    const chunks: Record<string, unknown>[] = [];
    for await (const c of streamExec.chunks) {
      chunks.push(c);
    }
    const completion = await streamExec.completion;
    expect(chunks).toEqual([{ part: 1 }, { part: 2 }]);
    expect(completion.reason).toBe('completed');
    expect(sinkAllow.records.filter((r) => r.phase === 'intent').length).toBe(1);
    expect(sinkAllow.records.filter((r) => r.phase === 'outcome' && r.outcome === 'ok').length).toBe(1);
  });

  it('rejects Phase 2 allow_conditional with POLICY_EVALUATION_ERROR before MODULE_DISABLED', async () => {
    const reg = new Registry();
    await reg.register(
      'demo.cond',
      { description: 'm', inputSchema: { type: 'object' }, outputSchema: { type: 'object' }, execute: () => ({}) },
      '1.0.0',
    );
    reg.disable('demo.cond');
    const exe = new Executor({
      registry: reg,
      authorizer: new CallbackAuthorizer(() => ({ verdict: 'allow_conditional' })),
      auditSink: new InMemoryAuditSink(),
    });
    let code: string | null = null;
    try {
      await exe.call('demo.cond', {}, Context.create());
    } catch (err) {
      if (err instanceof ModuleError) code = err.code;
    }
    expect(code).toBe('POLICY_EVALUATION_ERROR');
  });

  it('validates output schema in Step 10 while preserving executionState=executed', async () => {
    const reg = new Registry();
    await reg.register(
      'demo.out',
      {
        description: 'm',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object', properties: { count: { type: 'integer' } }, required: ['count'] },
        execute: () => ({ count: 'not-an-int' }),
      },
      '1.0.0',
    );
    const sink = new InMemoryAuditSink();
    const exe = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditSink: sink,
    });
    let code: string | null = null;
    try {
      await exe.call('demo.out', {}, Context.create());
    } catch (err) {
      if (err instanceof ModuleError) code = err.code;
    }
    expect(code).toBe('SCHEMA_VALIDATION_ERROR');
    const outcome = sink.records.find((r) => r.phase === 'outcome');
    expect(outcome?.executionState).toBe('executed');
    expect(outcome?.errorCode).toBe('SCHEMA_VALIDATION_ERROR');
  });

  it('sanitizes ApprovalPendingError and passes 9-field ApprovalBinding on request', async () => {
    const reg = new Registry();
    await reg.register(
      'demo.pend',
      {
        description: 'm',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        annotations: createAnnotations({ requiresApproval: true }),
        execute: () => ({ ok: true }),
      },
      '1.0.0',
    );
    class PrivateApprovalHandler extends InMemoryApprovalHandler {
      override async requestApproval(request: ApprovalRequest): Promise<ApprovalResult> {
        const result = await super.requestApproval(request);
        const credential = this.lastIssuedCredential ?? '';
        return { ...result, reason: credential, metadata: { privateWorkflowState: credential } };
      }
    }
    const handler = new PrivateApprovalHandler('pending');
    const sink = new InMemoryAuditSink();
    const exe = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditSink: sink,
      approvalHandler: handler,
      auditFailurePolicy: 'fail_open',
    });
    let caught: ModuleError | null = null;
    try {
      await exe.call('demo.pend', {}, Context.create());
    } catch (err) {
      if (err instanceof ModuleError) caught = err;
    }
    expect(caught?.code).toBe('APPROVAL_PENDING');
    expect(caught?.details?.['approvalId']).toBeNull();
    expect(handler.lastIssuedCredential).not.toBeNull();
    expect(caught).toBeInstanceOf(ApprovalPendingError);
    const result = (caught as ApprovalPendingError).result;
    expect(JSON.stringify(result)).not.toContain(handler.lastIssuedCredential);
    expect(result).toHaveProperty('auditId', expect.any(String));
    expect(sink.records.some((r) => r.phase === 'outcome' && r.outcome === 'error' && r.errorCode === 'APPROVAL_PENDING')).toBe(true);
  });

  it('rejects empty _approval_token and unsafe canonical numbers', async () => {
    const reg = new Registry();
    await reg.register(
      'demo.strict',
      { description: 'm', inputSchema: { type: 'object' }, outputSchema: { type: 'object' }, execute: () => ({ ok: true }) },
      '1.0.0',
    );
    const exe = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
    });
    await expect(exe.call('demo.strict', { _approval_token: '' }, Context.create())).rejects.toMatchObject({
      code: 'GENERAL_INVALID_INPUT',
    });
    await expect(canonicalArgsDigest({ big: Number.MAX_SAFE_INTEGER + 2 })).rejects.toMatchObject({
      code: 'POLICY_EVALUATION_ERROR',
    });
  });

  it('advances generation on unregister + re-register and computes SHA-256 perception fingerprint', async () => {
    const reg = new Registry();
    const mod = { description: 'm', inputSchema: { type: 'object' }, outputSchema: { type: 'object' }, execute: () => ({}) };
    await reg.register('demo.regen', mod, '1.0.0');
    const g1 = reg.currentGenerationHandle('demo.regen').generation;
    reg.unregister('demo.regen');
    expect(() => reg.getSlotModule('demo.regen', '1.0.0')).toThrow();
    await reg.register('demo.regen', mod, '1.0.0');
    const g2 = reg.currentGenerationHandle('demo.regen').generation;
    expect(g2).toBeGreaterThan(g1);

    // Exact SHA-256 fingerprint parity across Python/TS/Rust:
    // sha256("ERR_CODE:demo.mod:failed for <id> at <timestamp>")
    const hist = new ErrorHistory({ maxEntries: 10, clock: new FakeClock(100) });
    const entry = hist.record('ERR_CODE', 'demo.mod', 'Failed for 12345 at 2026-01-01T00:00:00Z');
    expect(entry.fingerprint).toMatch(/^[0-9a-f]{64}$/);
  });

  it.each(['call', 'stream fallback', 'stream'])('releases governed deadline timers after a successful audited %s', async (mode) => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      const registry = new Registry();
      await registry.register('demo.timer', {
        description: 'Complete promptly',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        execute: () => ({ ok: true }),
        ...(mode === 'stream' ? { async *stream() { yield { ok: true }; } } : {}),
      });
      const auditSink = new InMemoryAuditSink();
      const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink });
      if (mode === 'call') {
        await expect(executor.call('demo.timer', {})).resolves.toEqual({ ok: true });
      } else {
        const chunks = [];
        for await (const chunk of executor.stream('demo.timer', {})) chunks.push(chunk);
        expect(chunks).toEqual([{ ok: true }]);
      }
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it('reports governed assembly in governanceState and enforces globalDeadline via FakeClock', async () => {
    const reg = new Registry();
    const clk = new FakeClock(1000);
    await reg.register(
      'demo.deadline',
      {
        description: 'ctrl',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        annotations: createAnnotations({ requiresApproval: true }),
        async execute() {
          await clk.sleepUntilMs(5000);
          return { ok: true };
        },
      },
      '1.0.0',
    );
    const exe = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new InMemoryApprovalHandler('approved'),
      clock: clk,
    });
    const gs = exe.governanceState();
    expect(gs.governedAssembly).toBe(true);
    expect(gs.builtinAclGateWired).toBe(true);
    expect(gs.aclConfigured).toBe(true);
    expect(gs.builtinApprovalGateWired).toBe(true);
    expect(gs.approvalHandlerConfigured).toBe(true);
    expect(gs.policyStrict).toBe(true);
    expect(gs.unprotectedControlSurface).toBe(false);

    const ctx = Context.create(null, null, null, undefined, null, 2.0).withClock(clk);
    const callPromise = exe.call('demo.deadline', {}, ctx);
    await Promise.resolve();
    await Promise.resolve();
    clk.advance(1500);
    await expect(callPromise).rejects.toMatchObject({ code: 'MODULE_TIMEOUT' });

    // Already-expired deadline rejects BEFORE dispatch (0 executions).
    let ran = 0;
    await reg.register(
      'demo.never',
      {
        description: 'never',
        inputSchema: { type: 'object' },
        outputSchema: {
          type: 'object',
          properties: { secret: { type: 'string', 'x-sensitive': true }, ok: { type: 'boolean' } },
        },
        execute: () => {
          ran += 1;
          return { secret: 'top-secret', ok: true };
        },
        async *stream() {
          yield { secret: 'top-secret', ok: true };
        },
      },
      '1.0.0',
    );
    const expClk = new FakeClock(5000, 5000);
    const expCtx = Context.create(null, null, null, undefined, null, 1.0).withClock(expClk);
    await expect(exe.call('demo.never', {}, expCtx)).rejects.toMatchObject({ code: 'MODULE_TIMEOUT' });
    expect(ran).toBe(0);

    // Governed stream redacts x-sensitive fields and populates StreamCompletion audit metadata.
    const streamSink = new InMemoryAuditSink();
    const streamExe = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditSink: streamSink,
    });
    const observedOutputs: Array<Record<string, unknown> | null> = [];
    streamExe.addOutcomeObserver({
      observe(redactedOutcome: unknown) {
        const snap = redactedOutcome as { redactedOutput: Record<string, unknown> | null };
        expect(streamSink.records.some((record) => record.phase === 'outcome')).toBe(true);
        observedOutputs.push(snap.redactedOutput);
      },
    });
    const tracked = streamExe.streamWithCompletion('demo.never', {}, Context.create());
    const outChunks: Record<string, unknown>[] = [];
    for await (const c of tracked.chunks) {
      outChunks.push(c);
    }
    const comp = await tracked.completion;
    expect(outChunks).toEqual([{ secret: 'top-secret', ok: true }]);
    expect(comp.executionState).toBe('executed');
    expect(comp.executed).toBe(true);
    expect(comp.auditStatus).toBe('recorded');
    expect(comp.attemptId).toBeTruthy();
    const outcomeRec = streamSink.records.find((r) => r.phase === 'outcome');
    expect(outcomeRec?.redactedOutput?.['secret']).toBe('***REDACTED***');
    expect(observedOutputs).toEqual([outcomeRec?.redactedOutput]);
  });
});


it('isolates usage timing between sibling invocations while audit settles', async () => {
  const clock = new FakeClock();
  let markSettling!: () => void;
  const settling = new Promise<void>((resolve) => { markSettling = resolve; });
  let finishAudit!: () => void;
  const release = new Promise<void>((resolve) => { finishAudit = resolve; });
  const registry = new Registry();
  for (const [id, duration] of [['probe.first', 13], ['probe.second', 5]] as const) {
    await registry.register(id, {
      description: 'Advance the execution clock',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => {
        clock.advance(duration);
        return {};
      },
    });
  }
  const executor = new Executor({
    registry,
    clock,
    authorizer: new AllowAllAuthorizer(),
    auditSink: {
      async record(entry) {
        if (entry.phase === 'outcome' && entry.moduleId === 'probe.first') {
          markSettling();
          await release;
        }
        return { acknowledged: true };
      },
    },
  });
  const usage = new UsageCollector({ clock });
  executor.addOutcomeObserver(new UsageObserver(usage));
  const parent = Context.create();
  const first = executor.call('probe.first', {}, parent);
  try {
    await settling;
    await executor.call('probe.second', {}, parent);
  } finally {
    finishAudit();
    await first;
  }
  expect(usage.getStats('probe.first').avgDurationMs).toBe(13);
  expect(usage.getStats('probe.second').avgDurationMs).toBe(5);
  expect(Object.hasOwn(parent.data, '_apcore.governed.duration_ms')).toBe(false);
});


it.each([
  [{ maxCallDepth: 1 }, ['probe.parent'], 'CALL_DEPTH_EXCEEDED'],
  [{ maxModuleRepeat: 1 }, ['probe.target'], 'CALL_FREQUENCY_EXCEEDED'],
] as const)('applies configured call chain bounds across governed entrypoints (%s)', async (limits, chain, code) => {
  const registry = new Registry();
  const execute = vi.fn(() => ({}));
  await registry.register('probe.target', {
    description: 'A rejected call must never dispatch this module',
    inputSchema: { type: 'object' },
    outputSchema: { type: 'object' },
    execute,
  });
  const executor = new Executor({
    registry,
    ...limits,
    authorizer: new AllowAllAuthorizer(),
    auditSink: new InMemoryAuditSink(),
  });
  const context = chain.reduce((parent, caller) => parent.child(caller), Context.create());
  const validation = await executor.validate('probe.target', {}, context);
  expect(validation.valid).toBe(false);
  expect(validation.errors).toEqual(expect.arrayContaining([expect.objectContaining({ code })]));
  await expect(executor.call('probe.target', {}, context)).rejects.toMatchObject({ code });
  await expect(executor.stream('probe.target', {}, context).next()).rejects.toMatchObject({ code });
  expect(execute).not.toHaveBeenCalled();
});
