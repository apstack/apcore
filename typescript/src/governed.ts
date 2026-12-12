/**
 * 0.35 Governed Assembly Mode PEP engine (P0-1 & P0-2 normative pipeline).
 * Portable across browsers, edge runtimes, and Node.js (zero node:* imports).
 */

import { Kind, type TSchema } from '@sinclair/typebox';
import { finishCall, setGovernedDuration, trackExecution } from './execution-lifetime.js';
import { auditIntentFailure, captureAuditDiagnostic, captureSettledExecutionState, claimAuditCapture, markAuditIntentFailure } from './audit-capture.js';
import {
  type ApprovalBinding,
  createApprovalRequest,
  createApprovalResult,
  type GovernedApprovalHandler,
  stripApprovalToken,
} from './approval.js';
import {
  type AuditAck,
  type AuditApprovalStatus,
  type AuditFailurePolicy,
  type AuditOutcome,
  type AuditRecord,
  type AuditRecoveryPayload,
  auditRecoveryToDetails,
  type AuditSink,
  type ExecutionState,
  type ModuleOutcome,
} from './audit.js';
import type {
  AccessDecision,
  AuthorizationPhase,
  AuthorizationRequest,
  Authorizer,
  DecisionVerdict,
} from './authorizer.js';
import { readModuleTimeoutMs } from './builtin-steps.js';
import { awaitContextOperation, awaitExecution, CancelToken, deadlineRaceErrorCode, ExecutionCancelledError } from './cancel.js';
import { reserveGovernedBudget } from './call-budget.js';
import { type Clock, SystemClock } from './clock.js';
import type { Context } from './context.js';
import type { BoundDeclaration } from './declaration-invocation.js';
import {
  ACLDeniedError,
  ApprovalDeniedError,
  ApprovalPendingError,
  ApprovalTimeoutError,
  AuditPostCommitError,
  AuditReservationError,
  CallBudgetExceededError,
  InvalidInputError,
  ModuleDisabledError,
  ModuleError,
  ModuleExecuteError,
  ModuleNotFoundError,
  ModuleTimeoutError,
  PolicyEvaluationError,
  SchemaValidationError,
} from './errors.js';
import { authorityKeyOf } from './identity.js';
import type { MiddlewareManager } from './middleware/index.js';
import {
  type Change,
  createPreflightResult,
  DEFAULT_ANNOTATIONS,
  type Module,
  type ModuleAnnotations,
  type PreflightCheckResult,
  type PreflightResult,
  type PreviewResult,
} from './module.js';
import { ExecutionPolicy } from './policy.js';
import { snapshotJsonObject } from './policy-evaluation.js';
import type { GenerationHandle, GenerationLease, Registry } from './registry/registry.js';
import type { ModuleDescriptor } from './registry/types.js';
import { governanceUnion } from './schema/annotations.js';
import { jsonSchemaToTypeBox } from './schema/loader-pure.js';
import { declarationOf, validateStandard } from './schema/standard.js';
import { SchemaValidator } from './schema/validator.js';
import { isStreamingModule } from './streaming.js';
import { normalizeModuleObject } from './utils/module-output.js';
import type { StreamAuditMetadata } from './stream-completion.js';
import { guardCallChain } from './utils/call-chain.js';
import { propagateError } from './utils/error-propagation.js';
import { sha256Hex } from './utils/sha256.js';
import { uuidV4 } from './utils/uuid.js';

const DIGEST_ENCODING_VERSION = 'apcore-canon-v1';
const MAX_DIAGNOSTICS = 1024;
const VALID_PHASE1_VERDICTS: ReadonlySet<string> = new Set([
  'allow',
  'allow_conditional',
  'deny',
  'require_approval',
]);
const VALID_PHASE2_VERDICTS: ReadonlySet<string> = new Set([
  'allow',
  'deny',
  'require_approval',
]);

export type InputNormalizer = (
  moduleId: string,
  inputs: Record<string, unknown>,
  context: Context,
) => Record<string, unknown>;

export interface InvocationSnapshot {
  readonly registryNamespace: string;
  readonly resolvedModuleId: string;
  readonly moduleVersion: string;
  readonly versionSlot: string;
  readonly registrationGeneration: number;
  readonly callerId: string | null;
  readonly identityProjection: string | null;
  readonly inputs: Record<string, unknown>;
  readonly canonicalArgsDigest: string;
  readonly redactedInputs: Record<string, unknown>;
  readonly digestEncodingVersion: string;
}

export interface GovernedConfig {
  authorizer: Authorizer | null;
  auditSink: AuditSink | null;
  auditFailurePolicy: AuditFailurePolicy;
  approvalHandler: GovernedApprovalHandler | null;
  policy: ExecutionPolicy | null;
  clock: Clock | null;
  normalizers: readonly InputNormalizer[];
  lastDiagnostic: AuditRecoveryPayload | null;
  diagnostics?: Map<string, AuditRecoveryPayload>;
  slotCommitLocks?: Map<string, Promise<void>>;
}

function recordDiagnostic(
  config: GovernedConfig,
  context: Context,
  payload: AuditRecoveryPayload,
): void {
  captureAuditDiagnostic(context, payload);
  config.lastDiagnostic = payload;
  if (!config.diagnostics) {
    config.diagnostics = new Map();
  }
  config.diagnostics.set(payload.attemptId, payload);
  while (config.diagnostics.size > MAX_DIAGNOSTICS) {
    const oldest = config.diagnostics.keys().next().value;
    if (oldest === undefined) break;
    config.diagnostics.delete(oldest);
  }
  let diags = context.data['_apcore.audit_diagnostics'];
  if (diags === null || typeof diags !== 'object' || Array.isArray(diags)) {
    diags = {};
    context.data['_apcore.audit_diagnostics'] = diags;
  }
  (diags as Record<string, unknown>)[payload.attemptId] = payload;
}

async function withSlotLock<T>(
  config: GovernedConfig,
  slotKey: string,
  fn: () => Promise<T>,
): Promise<T> {
  if (!config.slotCommitLocks) {
    config.slotCommitLocks = new Map();
  }
  const previous = config.slotCommitLocks.get(slotKey) ?? Promise.resolve();
  let release!: () => void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const tail = previous.then(() => gate);
  config.slotCommitLocks.set(slotKey, tail);
  await previous;
  try {
    return await fn();
  } finally {
    release();
    if (config.slotCommitLocks.get(slotKey) === tail) {
      config.slotCommitLocks.delete(slotKey);
    }
  }
}

export async function canonicalArgsDigest(
  inputs: Record<string, unknown>,
  moduleId = '<canonical>',
): Promise<string> {
  try {
    const snap = snapshotJsonObject(inputs);
    return await sha256Hex(snap.canonical.join(''));
  } catch (err) {
    throw new PolicyEvaluationError(
      moduleId,
      `Canonical digest encoding failed: ${err instanceof Error ? err.message : String(err)}`,
    );
  }
}

function deepClone<T>(value: T): T {
  if (typeof structuredClone === 'function') {
    try {
      return structuredClone(value);
    } catch {
      // Fallback for plain JSON objects
    }
  }
  return JSON.parse(JSON.stringify(value)) as T;
}

function identityProjection(context: Context): string | null {
  const ident = context.identity;
  if (!ident) return null;
  const authKey = authorityKeyOf(ident);
  // Canonical JSON array encoding prevents colon-delimiter collision between distinct identity tuples.
  return JSON.stringify([ident.type, ident.id, authKey]);
}

function monotonicDeadlineMs(deadlineEpochS: number, clock: Clock): number {
  const targetMs = Math.trunc(deadlineEpochS * 1000);
  const wall = clock.wallUtcMs();
  if (wall !== null) {
    return clock.monotonicMs() + (targetMs - wall);
  }
  return targetMs;
}

function applyGlobalTimeout(context: Context, clock: Clock, timeoutMs: number): Context {
  const inherited = context._getGovernedDeadlineMs();
  if (inherited !== null) return context;
  if (context.globalDeadline !== null) {
    const deadline = monotonicDeadlineMs(context.globalDeadline, clock);
    return context._withGovernedDeadline(clock, deadline, context.globalDeadline);
  }
  if (timeoutMs <= 0) return context._withGovernedDeadline(clock, null, null);
  const now = clock.monotonicMs();
  const epochNow = clock.wallUtcMs() ?? now;
  return context._withGovernedDeadline(clock, now + timeoutMs, (epochNow + timeoutMs) / 1000);
}

function executionDeadline(context: Context, clock: Clock, timeoutMs: number): {
  deadlineMs: number | null;
  budgetMs: number;
} {
  const globalDeadline = context._getGovernedDeadlineMs();
  const now = clock.monotonicMs();
  const moduleDeadline = timeoutMs > 0 ? now + timeoutMs : null;
  if (globalDeadline !== null && (moduleDeadline === null || globalDeadline < moduleDeadline)) {
    return { deadlineMs: globalDeadline, budgetMs: Math.max(0, globalDeadline - now) };
  }
  return { deadlineMs: moduleDeadline, budgetMs: timeoutMs };
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function normalizeUnaryOutput(moduleId: string, value: unknown): Record<string, unknown> {
  const output = normalizeModuleObject(value);
  if (output === null) {
    throw new ModuleExecuteError(moduleId, value == null ? 'Return value cannot be None' : 'Return value must be Map');
  }
  return output;
}

const FORBIDDEN_MERGE_KEYS = new Set(['__proto__', 'constructor', 'prototype']);

function deepMergeChunk(
  target: Record<string, unknown>,
  chunk: Record<string, unknown>,
  depth = 0,
  maxDepth = 32,
): void {
  for (const key of Object.keys(chunk)) {
    if (FORBIDDEN_MERGE_KEYS.has(key)) continue;
    const val = chunk[key];
    const hasOwn = Object.prototype.hasOwnProperty.call(target, key);
    const existing = hasOwn ? target[key] : undefined;
    if (depth < maxDepth && isPlainRecord(existing) && isPlainRecord(val)) {
      deepMergeChunk(existing, val, depth + 1, maxDepth);
    } else {
      Object.defineProperty(target, key, {
        value: deepClone(val),
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }
  }
}

function identityDict(context: Context): Record<string, unknown> | null {
  const ident = context.identity;
  if (!ident) return null;
  return {
    id: ident.id,
    type: ident.type,
    roles: [...ident.roles],
  };
}

function extractCredential(
  rawInputs: Record<string, unknown> | null | undefined,
): [Record<string, unknown>, string | null] {
  if (!rawInputs) return [{}, null];
  let credential: string | null = null;
  if (Object.hasOwn(rawInputs, '_approval_token')) {
    const rawCred = rawInputs['_approval_token'];
    if (typeof rawCred !== 'string' || rawCred.length === 0) {
      throw new InvalidInputError('_approval_token must be a non-empty string when supplied');
    }
    credential = rawCred;
  }
  // Preserve raw property values (without lossy JSON round-trip) so Step 5 snapshotJsonObject catches unsupported values.
  const cleaned = stripApprovalToken(rawInputs);
  return [cleaned, credential];
}

function validateAgainstSchema(
  schema: unknown,
  data: Record<string, unknown>,
  label: string,
): Record<string, unknown> {
  if (!schema || typeof schema !== 'object') {
    return data;
  }
  const validator = new SchemaValidator(false);
  const typeboxSchema = Kind in schema
    ? schema as TSchema
    : jsonSchemaToTypeBox(schema as Record<string, unknown>);
  const result = validator.validate(data, typeboxSchema);
  if (!result.valid) {
    throw new SchemaValidationError(
      result.errors.map((e) => e.message).join('; ') || `${label} schema validation failed`,
      result.errors.map(({ path, message, keyword, constraint }) => ({ path, message, keyword: keyword ?? constraint ?? 'type' })),
      undefined,
      result.errorCode ?? undefined,
    );
  }
  return data;
}

function publicApprovalText(
  value: string | null | undefined,
  credential: string | null,
  handler: GovernedApprovalHandler | null,
): string | null {
  if (typeof value !== 'string' || value.length === 0) return null;
  const issued = (handler as { lastIssuedCredential?: unknown } | null)?.lastIssuedCredential;
  const containsCredential = [credential, issued].some(
    secret => typeof secret === 'string' && secret.length > 0 && value.includes(secret),
  );
  return containsCredential ? null : value;
}

async function emitAudit(
  sink: AuditSink | null,
  record: AuditRecord,
  context?: Context | null,
  clock?: Clock | null,
  strictDeadline = true,
): Promise<boolean> {
  if (!sink) return false;
  let dlMs: number | null = null;
  const rawDl = context?._getGovernedDeadlineMs() ?? null;
  if (clock && rawDl !== null) {
    const now = clock.monotonicMs();
    if (strictDeadline) {
      if (now >= rawDl) return false;
      dlMs = rawDl;
    } else if (rawDl > now) {
      dlMs = rawDl;
    } else {
      dlMs = now + 5000;
    }
  }
  try {
    const recPromise = Promise.resolve(sink.record(record));
    const racers: Array<Promise<{ kind: 'ok'; res: AuditAck } | { kind: 'abort' }>> = [
      recPromise.then((res) => ({ kind: 'ok' as const, res })),
    ];
    let onAbort: (() => void) | null = null;
    if (strictDeadline && context?.cancelToken) {
      if (context.cancelToken.isCancelled) {
        void racers[0]!.catch(() => {});
        return false;
      }
      racers.push(
        new Promise<{ kind: 'abort' }>((resolve) => {
          onAbort = () => resolve({ kind: 'abort' });
          context.cancelToken!.signal.addEventListener('abort', onAbort, { once: true });
        }),
      );
    }
    const deadlineWait = dlMs === null ? null : new AbortController();
    let ack: AuditAck | null;
    try {
      if (dlMs !== null && clock) {
        racers.push(clock.sleepUntilMs(dlMs, deadlineWait?.signal).then(() => ({ kind: 'abort' as const })));
      }
      const raced = racers.length > 1 ? await Promise.race(racers) : await racers[0]!;
      if (raced.kind === 'abort') return false;
      ack = raced.res;
    } finally {
      deadlineWait?.abort();
      if (onAbort !== null && context?.cancelToken) {
        context.cancelToken.signal.removeEventListener('abort', onAbort);
      }
    }
    const acknowledged = ack !== null && typeof ack === 'object' && ack.acknowledged === true;
    if (acknowledged && context && record.phase === 'outcome') {
      captureSettledExecutionState(context, record.executionState);
    }
    return acknowledged;
  } catch {
    return false;
  }
}

async function authorizePhase(
  authorizer: Authorizer | null,
  request: AuthorizationRequest,
  clock: Clock,
): Promise<AccessDecision> {
  if (!authorizer) {
    return Object.freeze({
      verdict: 'deny' as const,
      reason: 'No Authorizer configured (fail-closed)',
    });
  }
  const context = request.context;
  const token = context.cancelToken;
  const deadline = context._getGovernedDeadlineMs();
  const timeoutMs = deadline === null ? 0 : Math.max(0, deadline - clock.monotonicMs());
  const checkInterruption = (): void => {
    if (deadline !== null && clock.monotonicMs() >= deadline) {
      token?.cancel('timeout');
      throw buildDeadlineRaceError(request.moduleId, context, timeoutMs);
    }
    if (token?.isCancelled) throw buildDeadlineRaceError(request.moduleId, context, timeoutMs);
  };
  checkInterruption();
  const timer = new AbortController();
  let onAbort: (() => void) | undefined;
  let decision: AccessDecision | undefined;
  try {
    const waits: Array<Promise<AccessDecision | undefined>> = [
      Promise.resolve().then(() => {
        checkInterruption();
        return authorizer.authorize(request);
      }),
    ];
    if (token) {
      waits.push(new Promise<undefined>((resolve) => {
        onAbort = () => resolve(undefined);
        token.signal.addEventListener('abort', onAbort, { once: true });
      }));
    }
    if (deadline !== null) waits.push(clock.sleepUntilMs(deadline, timer.signal).then(() => undefined));
    decision = await Promise.race(waits);
  } catch {
    checkInterruption();
    throw new PolicyEvaluationError(request.moduleId);
  } finally {
    timer.abort();
    if (onAbort) token?.signal.removeEventListener('abort', onAbort);
  }
  checkInterruption();
  const validSet = request.phase === 'pre_execute' ? VALID_PHASE1_VERDICTS : VALID_PHASE2_VERDICTS;
  if (!decision || typeof decision !== 'object' || !validSet.has(decision.verdict)) {
    throw new PolicyEvaluationError(
      request.moduleId,
      `Authorizer returned an invalid ${request.phase} verdict`,
    );
  }
  // Return an immutable snapshot so later phases cannot mutate an earlier verdict or approvalRequired flag.
  return Object.freeze({
    verdict: decision.verdict,
    ruleId: decision.ruleId,
    reason: decision.reason,
    approvalRequired: Boolean(decision.approvalRequired),
  });
}

function makeAuditRecord(params: {
  attemptId: string;
  phase: 'intent' | 'outcome';
  context: Context;
  moduleId: string;
  handle: GenerationHandle | null;
  moduleVersion: string | null;
  canonicalDigest: string | null;
  redactedInputs: Record<string, unknown> | null;
  redactedOutput: Record<string, unknown> | null;
  authVerdict: DecisionVerdict | 'not_evaluated';
  authRuleId: string | null;
  authPhase: AuthorizationPhase | null;
  approvalStatus: AuditApprovalStatus;
  approvalCorrelationId: string | null;
  executionState: ExecutionState;
  outcome: AuditOutcome;
  errorCode: string | null;
  startMs: number;
  clock: Clock;
}): AuditRecord {
  const nowMs = params.clock.monotonicMs();
  return Object.freeze({
    auditId: `aud-${uuidV4().replace(/-/g, '').slice(0, 16)}`,
    attemptId: params.attemptId,
    phase: params.phase,
    traceId: params.context.traceId,
    moduleId: params.moduleId,
    moduleVersion: params.moduleVersion,
    versionSlot: params.handle?.versionSlot ?? null,
    registrationGeneration: params.handle?.generation ?? null,
    callerId: params.context.callerId,
    identity: identityDict(params.context),
    idempotencyKey: params.context.idempotencyKey,
    canonicalArgsDigest: params.canonicalDigest,
    redactedInputs: params.redactedInputs,
    redactedOutput: params.redactedOutput,
    authVerdict: params.authVerdict,
    authRuleId: params.authRuleId,
    authPhase: params.authPhase,
    approvalStatus: params.approvalStatus,
    approvalCorrelationId: params.approvalCorrelationId,
    executionState: params.executionState,
    outcome: params.outcome,
    errorCode: params.errorCode,
    durationMs: Math.max(0, nowMs - params.startMs),
    monotonicMs: nowMs,
    wallUtcMs: params.clock.wallUtcMs(),
  });
}

function buildDeadlineRaceError(moduleId: string, context: Context, timeoutMs: number, retryable = false): ModuleError {
  const reason = context.cancelToken?.reason ?? null;
  const code = deadlineRaceErrorCode(reason);
  if (code === 'CALL_BUDGET_EXCEEDED') {
    return new CallBudgetExceededError('calls');
  }
  if (code === 'MODULE_TIMEOUT') {
    return new ModuleTimeoutError(moduleId, timeoutMs, { retryable });
  }
  return new ExecutionCancelledError('Execution was cancelled', reason);
}

function normalizeExecutionError(
  err: unknown, moduleId: string, context: Context, timeoutMs: number, retryable: boolean,
): Error {
  if (context.cancelToken?.isCancelled && (
    err instanceof ExecutionCancelledError || (err instanceof Error && err.name === 'AbortError')
  )) {
    return buildDeadlineRaceError(moduleId, context, timeoutMs, retryable);
  }
  return err instanceof Error ? err : new Error(String(err));
}

interface Steps1To6Result {
  mod: Record<string, unknown>;
  descriptor: ModuleDescriptor | null;
  mergedAnn: ModuleAnnotations;
  handle: GenerationHandle;
  snapshot: InvocationSnapshot;
  p1Decision: AccessDecision;
  p2Decision: AccessDecision;
  credential: string | null;
}

function assertCurrentDeclaration(moduleId: string, module: unknown, declaration?: BoundDeclaration): void {
  if (declaration && (declaration.module !== module || !declaration.isCurrent())) {
    throw new ModuleNotFoundError(moduleId);
  }
}

async function admitSteps1To6(params: {
  registry: Registry;
  config: GovernedConfig;
  redactFn: (data: Record<string, unknown>, schema?: Record<string, unknown> | null) => Record<string, unknown>;
  moduleId: string;
  inputs: Record<string, unknown> | null | undefined;
  context: Context;
  versionHint?: string | null;
  attemptId: string;
  startMs: number;
  clock: Clock;
  maxCallDepth?: number;
  maxModuleRepeat?: number;
  declaration?: BoundDeclaration;
  onPreAdmission?: (decision: AccessDecision) => void;
}): Promise<Steps1To6Result> {
  const { registry, config, redactFn, moduleId, inputs, context, versionHint, attemptId, startMs, clock } = params;

  // Invocation guard: call-chain depth / cycle / frequency check before authorization.
  if (context.callChain.length > 0) {
    guardCallChain(moduleId, context.callChain, params.maxCallDepth, params.maxModuleRepeat);
  }

  // Step 1: Strip and validate credential format before any downstream step.
  const [businessInputs, credential] = extractCredential(inputs);
  if (context.cancelToken?.isCancelled) {
    await emitAudit(
      config.auditSink,
      makeAuditRecord({
        attemptId,
        phase: 'outcome',
        context,
        moduleId,
        handle: null,
        moduleVersion: null,
        canonicalDigest: null,
        redactedInputs: null,
        redactedOutput: null,
        authVerdict: 'not_evaluated',
        authRuleId: null,
        authPhase: null,
        approvalStatus: 'not_required',
        approvalCorrelationId: null,
        executionState: 'not_executed',
        outcome: 'cancelled',
        errorCode: 'EXECUTION_CANCELLED',
        startMs,
        clock,
      }),
      context,
      clock,
      true,
    );
    context.cancelToken.check();
  }

  // Step 2: Atomic coherent (module, descriptor, handle) resolution (do NOT disclose MODULE_DISABLED before auth).
  let resolved: { module: unknown; descriptor: ModuleDescriptor | null; handle: GenerationHandle };
  try {
    resolved = registry.resolveSlotSnapshot(moduleId, versionHint);
    assertCurrentDeclaration(moduleId, resolved.module, params.declaration);
  } catch (err) {
    await emitAudit(
      config.auditSink,
      makeAuditRecord({
        attemptId,
        phase: 'outcome',
        context,
        moduleId,
        handle: null,
        moduleVersion: null,
        canonicalDigest: null,
        redactedInputs: null,
        redactedOutput: null,
        authVerdict: 'not_evaluated',
        authRuleId: null,
        authPhase: null,
        approvalStatus: 'not_required',
        approvalCorrelationId: null,
        executionState: 'not_executed',
        outcome: 'error',
        errorCode: err instanceof ModuleError ? err.code : 'MODULE_NOT_FOUND',
        startMs,
        clock,
      }),
      context,
      clock,
      true,
    );
    throw err;
  }
  const mod = resolved.module as Record<string, unknown>;
  const handle = resolved.handle;
  const moduleVersion = handle.versionSlot;
  const liveAnn = (mod['annotations'] as ModuleAnnotations | null | undefined) ?? null;
  const declaredAnn = resolved.descriptor?.annotations ?? null;
  const mergedAnn: ModuleAnnotations = governanceUnion(liveAnn, declaredAnn) ?? DEFAULT_ANNOTATIONS;

  // Capture admission principal frame BEFORE Step 3 so normalizers cannot mutate principal between phases.
  const initialCallerId = context.callerId;
  const initialIdentityProj = identityProjection(context);

  // Step 3: Pre-Admission Authorization (phase="pre_execute", inputs=null).
  const p1Req: AuthorizationRequest = Object.freeze({
    moduleId,
    moduleVersion,
    annotations: mergedAnn,
    context,
    phase: 'pre_execute' as const,
    inputs: null,
    canonicalArgsDigest: null,
    callerId: context.callerId,
  });
  let p1Decision: AccessDecision;
  try {
    p1Decision = await authorizePhase(config.authorizer, p1Req, clock);
  } catch (err) {
    await emitAudit(
      config.auditSink,
      makeAuditRecord({
        attemptId,
        phase: 'outcome',
        context,
        moduleId,
        handle,
        moduleVersion,
        canonicalDigest: null,
        redactedInputs: null,
        redactedOutput: null,
        authVerdict: 'not_evaluated',
        authRuleId: null,
        authPhase: 'pre_execute',
        approvalStatus: 'not_required',
        approvalCorrelationId: null,
        executionState: 'not_executed',
        outcome: 'error',
        errorCode: err instanceof ModuleError ? err.code : 'POLICY_EVALUATION_ERROR',
        startMs,
        clock,
      }),
      context,
      clock,
      true,
    );
    throw err;
  }
  if (p1Decision.verdict === 'deny') {
    // Safe pre-admission allowlist: redactedInputs=null, canonicalArgsDigest=null.
    await emitAudit(
      config.auditSink,
      makeAuditRecord({
        attemptId,
        phase: 'outcome',
        context,
        moduleId,
        handle,
        moduleVersion,
        canonicalDigest: null,
        redactedInputs: null,
        redactedOutput: null,
        authVerdict: 'deny',
        authRuleId: p1Decision.ruleId ?? null,
        authPhase: 'pre_execute',
        approvalStatus: 'not_required',
        approvalCorrelationId: null,
        executionState: 'not_executed',
        outcome: 'denied',
        errorCode: 'ACL_DENIED',
        startMs,
        clock,
      }),
      context,
      clock,
      true,
    );
    throw new ACLDeniedError(context.callerId, moduleId);
  }

  // Mask MODULE_DISABLED until Step 6 when Phase 1 returned allow_conditional.
  const isDisabled = !registry.isEnabled(moduleId, handle.versionSlot);
  if (isDisabled && p1Decision.verdict !== 'allow_conditional') {
    await emitAudit(
      config.auditSink,
      makeAuditRecord({
        attemptId,
        phase: 'outcome',
        context,
        moduleId,
        handle,
        moduleVersion,
        canonicalDigest: null,
        redactedInputs: null,
        redactedOutput: null,
        authVerdict: p1Decision.verdict,
        authRuleId: p1Decision.ruleId ?? null,
        authPhase: 'pre_execute',
        approvalStatus: 'not_required',
        approvalCorrelationId: null,
        executionState: 'not_executed',
        outcome: 'error',
        errorCode: 'MODULE_DISABLED',
        startMs,
        clock,
      }),
      context,
      clock,
      true,
    );
    throw new ModuleDisabledError(moduleId);
  }

  params.onPreAdmission?.(p1Decision);

  // Step 4: Declared pure input normalization (never sees credential).
  let normalized = businessInputs;
  for (const normalizer of config.normalizers) {
    normalized = normalizer(moduleId, normalized, context);
  }
  if (context.callerId !== initialCallerId || identityProjection(context) !== initialIdentityProj) {
    throw new PolicyEvaluationError(moduleId, 'Admission principal mutated during input normalization');
  }

  // Step 5: Input schema validation & detached immutable InvocationSnapshot.
  const inputSchema = mod['inputSchema'] ?? mod['input_schema'];
  let validated = validateAgainstSchema(inputSchema, normalized, 'Input');
  const adapter = declarationOf(mod);
  if (adapter !== undefined) {
    const deadline = context._getGovernedDeadlineMs();
    const remainingMs = deadline === null ? 0 : deadline - clock.monotonicMs();
    context.cancelToken?.check();
    if (deadline !== null && remainingMs <= 0) throw new ModuleTimeoutError(moduleId, 0);
    validated = await awaitExecution(
      validateStandard(adapter.input, validated, 'input', adapter.inputSchema),
      context.cancelToken,
      moduleId,
      remainingMs,
      false,
    );
    assertCurrentDeclaration(moduleId, mod, params.declaration);
  }
  let detachedInputs: Record<string, unknown>;
  let digest: string;
  try {
    const canonSnap = snapshotJsonObject(validated);
    detachedInputs = canonSnap.arguments;
    digest = await sha256Hex(canonSnap.canonical.join(''));
  } catch (err) {
    throw new PolicyEvaluationError(
      moduleId,
      `Canonical digest encoding failed: ${err instanceof Error ? err.message : String(err)}`,
    );
  }
  const redactedIn = redactFn(detachedInputs, (inputSchema as Record<string, unknown>) ?? null);
  const snapshot: InvocationSnapshot = Object.freeze({
    registryNamespace: registry.registryNamespace,
    resolvedModuleId: moduleId,
    moduleVersion,
    versionSlot: handle.versionSlot,
    registrationGeneration: handle.generation,
    callerId: context.callerId,
    identityProjection: identityProjection(context),
    inputs: detachedInputs,
    canonicalArgsDigest: digest,
    redactedInputs: redactedIn,
    digestEncodingVersion: DIGEST_ENCODING_VERSION,
  });

  // Step 6: Post-Validation Authorization (rejects allow_conditional with PolicyEvaluationError BEFORE MODULE_DISABLED).
  const p2Req: AuthorizationRequest = Object.freeze({
    moduleId,
    moduleVersion,
    annotations: mergedAnn,
    context,
    phase: 'post_validation' as const,
    inputs: deepClone(snapshot.inputs),
    canonicalArgsDigest: snapshot.canonicalArgsDigest,
    callerId: context.callerId,
  });
  let p2Decision: AccessDecision;
  try {
    p2Decision = await authorizePhase(config.authorizer, p2Req, clock);
    if (context.callerId !== snapshot.callerId || identityProjection(context) !== snapshot.identityProjection) {
      throw new PolicyEvaluationError(moduleId, 'Admission principal mutated during post-validation authorization');
    }
  } catch (err) {
    await emitAudit(
      config.auditSink,
      makeAuditRecord({
        attemptId,
        phase: 'outcome',
        context,
        moduleId,
        handle,
        moduleVersion: snapshot.moduleVersion,
        canonicalDigest: snapshot.canonicalArgsDigest,
        redactedInputs: snapshot.redactedInputs,
        redactedOutput: null,
        authVerdict: 'not_evaluated',
        authRuleId: p1Decision.ruleId ?? null,
        authPhase: 'post_validation',
        approvalStatus: 'not_required',
        approvalCorrelationId: null,
        executionState: 'not_executed',
        outcome: 'error',
        errorCode: err instanceof ModuleError ? err.code : 'POLICY_EVALUATION_ERROR',
        startMs,
        clock,
      }),
      context,
      clock,
      false,
    );
    throw err;
  }
  if (p2Decision.verdict === 'deny') {
    await emitAudit(
      config.auditSink,
      makeAuditRecord({
        attemptId,
        phase: 'outcome',
        context,
        moduleId,
        handle,
        moduleVersion: snapshot.moduleVersion,
        canonicalDigest: snapshot.canonicalArgsDigest,
        redactedInputs: snapshot.redactedInputs,
        redactedOutput: null,
        authVerdict: 'deny',
        authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
        authPhase: 'post_validation',
        approvalStatus: 'not_required',
        approvalCorrelationId: null,
        executionState: 'not_executed',
        outcome: 'denied',
        errorCode: 'ACL_DENIED',
        startMs,
        clock,
      }),
      context,
      clock,
      true,
    );
    throw new ACLDeniedError(context.callerId, moduleId);
  }

  assertCurrentDeclaration(moduleId, mod, params.declaration);

  // Deferred MODULE_DISABLED check after allow_conditional passes Step 6.
  if (!registry.isEnabled(moduleId, handle.versionSlot)) {
    throw new ModuleDisabledError(moduleId);
  }

  return { mod, descriptor: resolved.descriptor, mergedAnn, handle, snapshot, p1Decision, p2Decision, credential };
}

interface Steps7And8Result {
  approvalStatus: AuditApprovalStatus;
  approvalCorrelationId: string | null;
  lease: GenerationLease;
}

async function admitSteps7And8(params: {
  registry: Registry;
  config: GovernedConfig;
  moduleId: string;
  descriptor: ModuleDescriptor | null;
  mergedAnn: ModuleAnnotations;
  handle: GenerationHandle;
  snapshot: InvocationSnapshot;
  p1Decision: AccessDecision;
  p2Decision: AccessDecision;
  credential: string | null;
  context: Context;
  attemptId: string;
  startMs: number;
  clock: Clock;
  observation?: GovernedStreamObservation;
}): Promise<Steps7And8Result> {
  const {
    registry,
    config,
    moduleId,
    descriptor,
    mergedAnn,
    handle,
    snapshot,
    p1Decision,
    p2Decision,
    credential,
    context,
    attemptId,
    startMs,
    clock,
  } = params;

  // Step 7: Merged Approval Gate & Read-Only Credential Verification (PROTOCOL_SPEC §7.9.2: gateDestructive defaults true).
  const effectivePolicy = config.policy ?? new ExecutionPolicy();
  const polRes = effectivePolicy.resolve(moduleId, mergedAnn, {
    arguments: deepClone(snapshot.inputs),
    context,
  });
  const policyRequires = Boolean(polRes.needsApproval);
  const needsApproval = Boolean(
    mergedAnn.requiresApproval ||
      policyRequires ||
      p1Decision.verdict === 'require_approval' ||
      p1Decision.approvalRequired ||
      p2Decision.verdict === 'require_approval' ||
      p2Decision.approvalRequired,
  );

  const binding: ApprovalBinding = Object.freeze({
    registryNamespace: snapshot.registryNamespace,
    resolvedModuleId: snapshot.resolvedModuleId,
    moduleVersion: snapshot.moduleVersion,
    versionSlot: snapshot.versionSlot,
    registrationGeneration: snapshot.registrationGeneration,
    callerId: snapshot.callerId,
    identityProjection: snapshot.identityProjection,
    canonicalArgsDigest: snapshot.canonicalArgsDigest,
    digestEncodingVersion: snapshot.digestEncodingVersion,
  });

  let approvalCorrelationId: string | null = null;
  let approvalStatus: AuditApprovalStatus = 'not_required';

  async function awaitApproval<T>(start: () => Promise<T>): Promise<T> {
    try {
      return await awaitContextOperation(start, context, moduleId, false);
    } catch {
      const deadline = context._getGovernedDeadlineMs();
      if (deadline !== null && clock.monotonicMs() >= deadline) context.cancelToken?.cancel('timeout');
      const interrupted = context.cancelToken?.isCancelled === true;
      const error = interrupted
        ? buildDeadlineRaceError(moduleId, context, 0)
        : new ApprovalDeniedError(createApprovalResult({
          status: 'rejected', reason: 'Approval provider failed',
        }), moduleId);
      await emitAudit(
        config.auditSink,
        makeAuditRecord({
          attemptId,
          phase: 'outcome',
          context,
          moduleId,
          handle,
          moduleVersion: snapshot.moduleVersion,
          canonicalDigest: snapshot.canonicalArgsDigest,
          redactedInputs: snapshot.redactedInputs,
          redactedOutput: null,
          authVerdict: p2Decision.verdict,
          authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
          authPhase: 'post_validation',
          approvalStatus: interrupted ? approvalStatus : 'rejected',
          approvalCorrelationId,
          executionState: 'not_executed',
          outcome: error instanceof ExecutionCancelledError ? 'cancelled' : 'error',
          errorCode: error.code,
          startMs,
          clock,
        }),
        context,
        clock,
        false,
      );
      throw error;
    }
  }

  if (credential !== null) {
    const handler = config.approvalHandler;
    if (!handler) {
      await emitAudit(
        config.auditSink,
        makeAuditRecord({
          attemptId,
          phase: 'outcome',
          context,
          moduleId,
          handle,
          moduleVersion: snapshot.moduleVersion,
          canonicalDigest: snapshot.canonicalArgsDigest,
          redactedInputs: snapshot.redactedInputs,
          redactedOutput: null,
          authVerdict: p2Decision.verdict,
          authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
          authPhase: 'post_validation',
          approvalStatus: 'rejected',
          approvalCorrelationId: null,
          executionState: 'not_executed',
          outcome: 'error',
          errorCode: 'APPROVAL_DENIED',
          startMs,
          clock,
        }),
        context,
        clock,
        true,
      );
      throw new ApprovalDeniedError(
        createApprovalResult({
          status: 'rejected',
          reason: 'Resume credential supplied but no GovernedApprovalHandler is configured',
        }),
        moduleId,
      );
    }
    const ver = await awaitApproval(() => handler.verifyApproval(credential, binding, clock.monotonicMs()));
    approvalCorrelationId = publicApprovalText(ver.approvalCorrelationId, credential, config.approvalHandler);
    if (!ver.valid) {
      await emitAudit(
        config.auditSink,
        makeAuditRecord({
          attemptId,
          phase: 'outcome',
          context,
          moduleId,
          handle,
          moduleVersion: snapshot.moduleVersion,
          canonicalDigest: snapshot.canonicalArgsDigest,
          redactedInputs: snapshot.redactedInputs,
          redactedOutput: null,
          authVerdict: p2Decision.verdict,
          authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
          authPhase: 'post_validation',
          approvalStatus: 'rejected',
          approvalCorrelationId,
          executionState: 'not_executed',
          outcome: 'error',
          errorCode: 'APPROVAL_DENIED',
          startMs,
          clock,
        }),
        context,
        clock,
        true,
      );
      throw new ApprovalDeniedError(
        createApprovalResult({
          status: 'rejected',
          reason: publicApprovalText(ver.reason, credential, handler) ?? 'Approval credential could not be verified',
        }),
        moduleId,
      );
    }
    approvalStatus = 'approved';
  } else if (needsApproval) {
    if (!config.approvalHandler) {
      await emitAudit(
        config.auditSink,
        makeAuditRecord({
          attemptId,
          phase: 'outcome',
          context,
          moduleId,
          handle,
          moduleVersion: snapshot.moduleVersion,
          canonicalDigest: snapshot.canonicalArgsDigest,
          redactedInputs: snapshot.redactedInputs,
          redactedOutput: null,
          authVerdict: p2Decision.verdict,
          authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
          authPhase: 'post_validation',
          approvalStatus: 'rejected',
          approvalCorrelationId: null,
          executionState: 'not_executed',
          outcome: 'error',
          errorCode: 'APPROVAL_DENIED',
          startMs,
          clock,
        }),
        context,
        clock,
        true,
      );
      throw new ApprovalDeniedError(
        createApprovalResult({
          status: 'rejected',
          reason: 'Approval required in Governed Assembly Mode but no ApprovalHandler is configured',
        }),
        moduleId,
      );
    }
    const req = createApprovalRequest({
      moduleId,
      arguments: deepClone(snapshot.redactedInputs),
      context,
      annotations: { ...mergedAnn, requiresApproval: true },
      description: descriptor?.description,
      tags: descriptor?.tags,
      callerId: context.callerId,
      action: moduleId,
      moduleVersion: snapshot.moduleVersion,
      canonicalArgsDigest: snapshot.canonicalArgsDigest,
      ...(snapshot.identityProjection !== null ? { authorityKey: snapshot.identityProjection } : {}),
      binding,
    });
    const handler = config.approvalHandler;
    const res = await awaitApproval(() => handler.requestApproval(req));
    approvalCorrelationId = publicApprovalText(
      res.auditId,
      res.approvalId ?? credential,
      config.approvalHandler,
    );
    if (res.status === 'approved') {
      approvalStatus = 'approved';
    } else if (res.status === 'pending') {
      await emitAudit(
        config.auditSink,
        makeAuditRecord({
          attemptId,
          phase: 'outcome',
          context,
          moduleId,
          handle,
          moduleVersion: snapshot.moduleVersion,
          canonicalDigest: snapshot.canonicalArgsDigest,
          redactedInputs: snapshot.redactedInputs,
          redactedOutput: null,
          authVerdict: p2Decision.verdict,
          authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
          authPhase: 'post_validation',
          approvalStatus: 'pending',
          approvalCorrelationId,
          executionState: 'not_executed',
          outcome: 'approval_pending',
          errorCode: 'APPROVAL_PENDING',
          startMs,
          clock,
        }),
        context,
        clock,
        false,
      );
      // Only the public audit identifier crosses the pending error boundary.
      const safeRes = createApprovalResult({
        status: 'pending',
        auditId: approvalCorrelationId ?? undefined,
      });
      throw new ApprovalPendingError(safeRes, moduleId);
    } else if (res.status === 'timeout') {
      await emitAudit(
        config.auditSink,
        makeAuditRecord({
          attemptId,
          phase: 'outcome',
          context,
          moduleId,
          handle,
          moduleVersion: snapshot.moduleVersion,
          canonicalDigest: snapshot.canonicalArgsDigest,
          redactedInputs: snapshot.redactedInputs,
          redactedOutput: null,
          authVerdict: p2Decision.verdict,
          authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
          authPhase: 'post_validation',
          approvalStatus: 'timeout',
          approvalCorrelationId,
          executionState: 'not_executed',
          outcome: 'error',
          errorCode: 'APPROVAL_TIMEOUT',
          startMs,
          clock,
        }),
        context,
        clock,
        false,
      );
      throw new ApprovalTimeoutError(createApprovalResult({
        status: 'timeout',
        auditId: approvalCorrelationId ?? undefined,
      }), moduleId);
    } else {
      await emitAudit(
        config.auditSink,
        makeAuditRecord({
          attemptId,
          phase: 'outcome',
          context,
          moduleId,
          handle,
          moduleVersion: snapshot.moduleVersion,
          canonicalDigest: snapshot.canonicalArgsDigest,
          redactedInputs: snapshot.redactedInputs,
          redactedOutput: null,
          authVerdict: p2Decision.verdict,
          authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
          authPhase: 'post_validation',
          approvalStatus: 'rejected',
          approvalCorrelationId,
          executionState: 'not_executed',
          outcome: 'error',
          errorCode: 'APPROVAL_DENIED',
          startMs,
          clock,
        }),
        context,
        clock,
        false,
      );
      throw new ApprovalDeniedError(createApprovalResult({
        status: 'rejected',
        auditId: approvalCorrelationId ?? undefined,
        reason: publicApprovalText(res.reason, res.approvalId, handler),
      }), moduleId);
    }
  }

  async function assertAdmissionActive(): Promise<void> {
    const deadline = context._getGovernedDeadlineMs();
    if (deadline !== null && clock.monotonicMs() >= deadline) {
      context.cancelToken?.cancel('timeout');
    }
    if (!context.cancelToken?.isCancelled) return;

    const error = buildDeadlineRaceError(moduleId, context, 0);
    await emitAudit(
      config.auditSink,
      makeAuditRecord({
        attemptId,
        phase: 'outcome',
        context,
        moduleId,
        handle,
        moduleVersion: snapshot.moduleVersion,
        canonicalDigest: snapshot.canonicalArgsDigest,
        redactedInputs: snapshot.redactedInputs,
        redactedOutput: null,
        authVerdict: p2Decision.verdict,
        authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
        authPhase: 'post_validation',
        approvalStatus,
        approvalCorrelationId,
        executionState: 'not_executed',
        outcome: error instanceof ExecutionCancelledError ? 'cancelled' : 'error',
        errorCode: error.code,
        startMs,
        clock,
      }),
      context,
      clock,
      false,
    );
    throw error;
  }

  await assertAdmissionActive();

  // Step 8: Pre-Dispatch Audit Reservation & Serialized Atomic Admission Commit.
  const intentRecord = makeAuditRecord({
    attemptId,
    phase: 'intent',
    context,
    moduleId,
    handle,
    moduleVersion: snapshot.moduleVersion,
    canonicalDigest: snapshot.canonicalArgsDigest,
    redactedInputs: snapshot.redactedInputs,
    redactedOutput: null,
    authVerdict: p2Decision.verdict,
    authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
    authPhase: 'post_validation',
    approvalStatus,
    approvalCorrelationId,
    executionState: 'not_executed',
    outcome: 'unknown',
    errorCode: null,
    startMs,
    clock,
  });

  if (config.auditFailurePolicy === 'fail_closed') {
    const acked = await emitAudit(config.auditSink, intentRecord, context, clock, true);
    await assertAdmissionActive();
    if (!acked) {
      await emitAudit(
        config.auditSink,
        makeAuditRecord({
          attemptId,
          phase: 'outcome',
          context,
          moduleId,
          handle,
          moduleVersion: snapshot.moduleVersion,
          canonicalDigest: snapshot.canonicalArgsDigest,
          redactedInputs: snapshot.redactedInputs,
          redactedOutput: null,
          authVerdict: p2Decision.verdict,
          authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
          authPhase: 'post_validation',
          approvalStatus,
          approvalCorrelationId,
          executionState: 'not_executed',
          outcome: 'error',
          errorCode: 'AUDIT_RESERVATION_FAILED',
          startMs,
          clock,
        }),
        context,
        clock,
        true,
      );
      const recovery: AuditRecoveryPayload = Object.freeze({
        auditId: intentRecord.auditId,
        attemptId,
        traceId: context.traceId,
        idempotencyKey: context.idempotencyKey,
        executionState: 'not_executed',
        executed: false,
        auditStatus: 'reservation_failed',
        moduleOutcome: 'unknown',
        moduleErrorCode: null,
        retryable: false,
      });
      recordDiagnostic(config, context, recovery);
      params.observation?.recordAuditMetadata(recovery);
      throw new AuditReservationError('Pre-dispatch audit reservation failed', auditRecoveryToDetails(recovery));
    }
  } else if (config.auditSink !== null) {
    const acked = await emitAudit(config.auditSink, intentRecord, context, clock, true);
    await assertAdmissionActive();
    if (!acked) {
      markAuditIntentFailure(context, intentRecord.auditId);
      recordDiagnostic(
        config,
        context,
        Object.freeze({
          auditId: intentRecord.auditId,
          attemptId,
          traceId: context.traceId,
          idempotencyKey: context.idempotencyKey,
          executionState: 'not_executed' as const,
          executed: false,
          auditStatus: 'dropped_fail_open' as const,
          moduleOutcome: 'unknown' as const,
          retryable: false,
        }),
      );
    }
  }

  // Serialize admission commit + consumeApproval + lease acquisition per slot.
  const slotKey = `${handle.moduleId}:${handle.versionSlot}`;
  const lease = await withSlotLock(config, slotKey, async () => {
    await assertAdmissionActive();

    if (
      context.callerId !== snapshot.callerId ||
      identityProjection(context) !== snapshot.identityProjection
    ) {
      throw new PolicyEvaluationError(moduleId, 'Admission context mutated before Step 8 commit');
    }

    const makeStep8Denied = (reason: string): ApprovalDeniedError => {
      const err = new ApprovalDeniedError(
        createApprovalResult({ status: 'rejected', reason }),
        moduleId,
      );
      err.details['execution_state'] = 'not_executed';
      err.details['executed'] = false;
      err.details['attempt_id'] = attemptId;
      err.details['trace_id'] = context.traceId;
      return err;
    };

    // Register Step 8 admission commit under Registry's atomic check WITHOUT acquiring an
    // execution lease (activeLeases stays strictly 0 until consumeApproval succeeds, per §2.5.B).
    let commitGuard: { release: () => void };
    try {
      commitGuard = registry.beginAdmissionCommit(handle, context.cancelToken);
    } catch {
      await emitAudit(
        config.auditSink,
        makeAuditRecord({
          attemptId,
          phase: 'outcome',
          context,
          moduleId,
          handle,
          moduleVersion: snapshot.moduleVersion,
          canonicalDigest: snapshot.canonicalArgsDigest,
          redactedInputs: snapshot.redactedInputs,
          redactedOutput: null,
          authVerdict: p2Decision.verdict,
          authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
          authPhase: 'post_validation',
          approvalStatus: 'rejected',
          approvalCorrelationId,
          executionState: 'not_executed',
          outcome: 'error',
          errorCode: 'APPROVAL_DENIED',
          startMs,
          clock,
        }),
        context,
        clock,
        false,
      );
      throw makeStep8Denied('Registration disabled, draining, or generation stale');
    }

    try {
      if (credential !== null && config.approvalHandler !== null) {
        let consumed;
        try {
          const consumePromise = config.approvalHandler.consumeApproval(credential, binding, clock.monotonicMs());
          const racers: Array<Promise<{ kind: 'ok'; res: Awaited<typeof consumePromise> } | { kind: 'abort' }>> = [
            consumePromise.then((res) => ({ kind: 'ok' as const, res })),
          ];
          const dlMs = context._getGovernedDeadlineMs();
          if (dlMs !== null && clock.monotonicMs() >= dlMs) {
            void racers[0]!.catch(() => {});
            throw new Error('deadline expired before approval consumption');
          }
          let onAbort: (() => void) | null = null;
          if (context.cancelToken !== null) {
            if (context.cancelToken.isCancelled) {
              void racers[0]!.catch(() => {});
              throw new Error('cancelled before approval consumption');
            }
            racers.push(
              new Promise<{ kind: 'abort' }>((resolve) => {
                onAbort = () => resolve({ kind: 'abort' });
                context.cancelToken!.signal.addEventListener('abort', onAbort, { once: true });
              }),
            );
          }
          const deadlineWait = dlMs === null ? null : new AbortController();
          try {
            if (dlMs !== null) {
              racers.push(clock.sleepUntilMs(dlMs, deadlineWait?.signal).then(() => ({ kind: 'abort' as const })));
            }
            const raced = racers.length > 1 ? await Promise.race(racers) : await racers[0]!;
            if (raced.kind === 'abort') {
              throw new Error('cancelled or deadline expired during approval consumption');
            }
            consumed = raced.res;
          } finally {
            deadlineWait?.abort();
            if (onAbort !== null && context.cancelToken !== null) {
              context.cancelToken.signal.removeEventListener('abort', onAbort);
            }
          }
        } catch {
          await emitAudit(
            config.auditSink,
            makeAuditRecord({
              attemptId,
              phase: 'outcome',
              context,
              moduleId,
              handle,
              moduleVersion: snapshot.moduleVersion,
              canonicalDigest: snapshot.canonicalArgsDigest,
              redactedInputs: snapshot.redactedInputs,
              redactedOutput: null,
              authVerdict: p2Decision.verdict,
              authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
              authPhase: 'post_validation',
              approvalStatus: 'rejected',
              approvalCorrelationId,
              executionState: 'not_executed',
              outcome: 'error',
              errorCode: 'APPROVAL_DENIED',
              startMs,
              clock,
            }),
            context,
            clock,
            false,
          );
          // Fixed safe reason: never interpolate raw exception text that might contain a bearer credential.
          throw makeStep8Denied('Approval consumption failed or timed out');
        }
        if (!consumed || consumed.consumed !== true) {
          await emitAudit(
            config.auditSink,
            makeAuditRecord({
              attemptId,
              phase: 'outcome',
              context,
              moduleId,
              handle,
              moduleVersion: snapshot.moduleVersion,
              canonicalDigest: snapshot.canonicalArgsDigest,
              redactedInputs: snapshot.redactedInputs,
              redactedOutput: null,
              authVerdict: p2Decision.verdict,
              authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
              authPhase: 'post_validation',
              approvalStatus: 'rejected',
              approvalCorrelationId:
                publicApprovalText(consumed?.approvalCorrelationId, credential, config.approvalHandler) ??
                approvalCorrelationId,
              executionState: 'not_executed',
              outcome: 'error',
              errorCode: 'APPROVAL_DENIED',
              startMs,
              clock,
            }),
            context,
            clock,
            false,
          );
          throw makeStep8Denied(
            publicApprovalText(consumed?.reason, credential, config.approvalHandler) ??
              'Approval consumption was not confirmed',
          );
        }
        const safeCid = publicApprovalText(consumed.approvalCorrelationId, credential, config.approvalHandler);
        if (safeCid != null) {
          approvalCorrelationId = safeCid;
        }
        if (context.cancelToken?.isCancelled) {
          await emitAudit(
            config.auditSink,
            makeAuditRecord({
              attemptId,
              phase: 'outcome',
              context,
              moduleId,
              handle,
              moduleVersion: snapshot.moduleVersion,
              canonicalDigest: snapshot.canonicalArgsDigest,
              redactedInputs: snapshot.redactedInputs,
              redactedOutput: null,
              authVerdict: p2Decision.verdict,
              authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
              authPhase: 'post_validation',
              approvalStatus: 'rejected',
              approvalCorrelationId,
              executionState: 'not_executed',
              outcome: 'cancelled',
              errorCode: 'APPROVAL_DENIED',
              startMs,
              clock,
            }),
            context,
            clock,
            false,
          );
          throw makeStep8Denied('Cancelled or slot changed during approval consumption');
        }
      }

      // Promote to execution GenerationLease ONLY AFTER consumption succeeded (§2.5.B).
      try {
        return registry.acquireGenerationLease(handle, context.cancelToken);
      } catch {
        await emitAudit(
          config.auditSink,
          makeAuditRecord({
            attemptId,
            phase: 'outcome',
            context,
            moduleId,
            handle,
            moduleVersion: snapshot.moduleVersion,
            canonicalDigest: snapshot.canonicalArgsDigest,
            redactedInputs: snapshot.redactedInputs,
            redactedOutput: null,
            authVerdict: p2Decision.verdict,
            authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
            authPhase: 'post_validation',
            approvalStatus: 'rejected',
            approvalCorrelationId,
            executionState: 'not_executed',
            outcome: 'error',
            errorCode: 'APPROVAL_DENIED',
            startMs,
            clock,
          }),
          context,
          clock,
          false,
        );
        throw makeStep8Denied('Cancelled or slot changed during approval consumption');
      }
    } finally {
      commitGuard.release();
    }
  });

  return { approvalStatus, approvalCorrelationId, lease };
}

interface GovernedStreamObservation {
  output: Record<string, unknown> | null;
  recordGovernedOutput(output: Record<string, unknown>, valid: boolean | null): void;
  recordGovernedObservers(failed: boolean): void;
  recordAuditMetadata(meta: StreamAuditMetadata): void;
}

async function awaitStreamObserver(
  hook: Promise<unknown>, context: Context, clock: Clock, moduleId: string,
): Promise<void> {
  // Once audit is settled, a deadline or parent cancellation can interrupt
  // the observer without cancelling the settled invocation itself.
  const token = new CancelToken(context.cancelToken);
  const deadline = context._getGovernedDeadlineMs();
  const deadlineWait = new AbortController();
  if (deadline !== null) {
    void clock.sleepUntilMs(deadline, deadlineWait.signal)
      .then(() => token.cancel('timeout'), () => {});
  }
  try {
    await awaitExecution(hook, token, moduleId, 0, false);
    if (deadline !== null && clock.monotonicMs() >= deadline) {
      token.cancel('timeout');
    }
    token.check();
  } finally {
    deadlineWait.abort();
    token.dispose();
  }
}

async function settleOutcome(params: {
  config: GovernedConfig;
  middlewareManager: MiddlewareManager;
  redactFn: (data: Record<string, unknown>, schema?: Record<string, unknown> | null) => Record<string, unknown>;
  moduleId: string;
  handle: GenerationHandle;
  snapshot: InvocationSnapshot;
  p1Decision: AccessDecision;
  p2Decision: AccessDecision;
  approvalStatus: AuditApprovalStatus;
  approvalCorrelationId: string | null;
  executionState: ExecutionState;
  moduleOutcome: ModuleOutcome;
  moduleOutput: Record<string, unknown> | null;
  moduleError: Error | null;
  outputSchema: unknown;
  context: Context;
  attemptId: string;
  startMs: number;
  clock: Clock;
  stream?: { observation?: GovernedStreamObservation };
}): Promise<{ output: Record<string, unknown> | null; error: Error | null }> {
  const {
    config,
    middlewareManager,
    redactFn,
    moduleId,
    handle,
    snapshot,
    p1Decision,
    p2Decision,
    approvalStatus,
    approvalCorrelationId,
    executionState,
    outputSchema,
    context,
    attemptId,
    startMs,
    clock,
  } = params;
  let moduleOutcome = params.moduleOutcome;
  let validatedOutput = params.moduleOutput;
  let moduleError = params.moduleError;
  const hasOutputSchema = outputSchema !== null && typeof outputSchema === 'object';

  // Step 10: Output schema validation (preserving executionState='executed' on failure) + redaction.
  if (moduleError === null && validatedOutput !== null && hasOutputSchema) {
    try {
      validatedOutput = validateAgainstSchema(outputSchema, validatedOutput, 'Output');
    } catch (err) {
      moduleError = err instanceof Error ? err : new Error(String(err));
      moduleOutcome = 'error';
      validatedOutput = null;
    }
  }
  if (params.stream?.observation && params.moduleOutput !== null) {
    params.stream.observation.recordGovernedOutput(
      deepClone(params.moduleOutput), hasOutputSchema ? moduleError === null : null,
    );
  }

  const redactedOut =
    validatedOutput !== null && typeof validatedOutput === 'object'
      ? redactFn(validatedOutput, (outputSchema as Record<string, unknown>) ?? null)
      : null;

  // Step 11.1: Finalize outcome audit FIRST (strictly before onError / after observers).
  const errCode =
    moduleError instanceof ModuleError
      ? moduleError.code
      : moduleError !== null
        ? 'MODULE_EXECUTE_ERROR'
        : null;
  const auditOutcome: AuditOutcome =
    moduleOutcome === 'ok' ? 'ok' : moduleOutcome === 'cancelled' ? 'cancelled' : 'error';

  const outcomeRecord = makeAuditRecord({
    attemptId,
    phase: 'outcome',
    context,
    moduleId,
    handle,
    moduleVersion: snapshot.moduleVersion,
    canonicalDigest: snapshot.canonicalArgsDigest,
    redactedInputs: snapshot.redactedInputs,
    redactedOutput: redactedOut,
    authVerdict: p2Decision.verdict,
    authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
    authPhase: 'post_validation',
    approvalStatus,
    approvalCorrelationId,
    executionState,
    outcome: auditOutcome,
    errorCode: errCode,
    startMs,
    clock,
  });
  const outcomeAcked = await emitAudit(config.auditSink, outcomeRecord, context, clock, false);
  const executedBool: boolean | null =
    executionState === 'not_executed' ? false : executionState === 'executed' ? true : null;

  let finalError: Error | null = moduleError;
  const intentFailure = auditIntentFailure(context);
  const auditId = outcomeAcked ? intentFailure ?? outcomeRecord.auditId : outcomeRecord.auditId;
  let auditStatus: 'recorded' | 'reservation_failed' | 'post_commit_failed' | 'dropped_fail_open' = 'recorded';
  if (!outcomeAcked || intentFailure !== undefined) {
    if (config.auditFailurePolicy === 'fail_closed') {
      auditStatus = 'post_commit_failed';
      const recovery: AuditRecoveryPayload = Object.freeze({
        auditId: outcomeRecord.auditId,
        attemptId,
        traceId: context.traceId,
        idempotencyKey: context.idempotencyKey,
        executionState,
        executed: executedBool,
        auditStatus: 'post_commit_failed' as const,
        moduleOutcome,
        moduleErrorCode: errCode,
        retryable: false,
      });
      recordDiagnostic(config, context, recovery);
      finalError = new AuditPostCommitError(
        'Post-dispatch audit outcome recording failed',
        auditRecoveryToDetails(recovery),
      );
    } else {
      auditStatus = 'dropped_fail_open';
      const recovery: AuditRecoveryPayload = Object.freeze({
        auditId,
        attemptId,
        traceId: context.traceId,
        idempotencyKey: context.idempotencyKey,
        executionState,
        executed: executedBool,
        auditStatus: 'dropped_fail_open' as const,
        moduleOutcome,
        moduleErrorCode: errCode,
        retryable: false,
      });
      recordDiagnostic(config, context, recovery);
      if (finalError !== null) {
        const recoveryDetails = auditRecoveryToDetails(recovery);
        if (finalError instanceof ModuleError) {
          finalError = new ModuleError(
            finalError.code,
            finalError.message,
            { ...(finalError.details ?? {}), ...recoveryDetails },
            finalError.cause,
            finalError.traceId,
            executionState !== 'not_executed' ? false : finalError.retryable,
            finalError.aiGuidance,
            finalError.userFixable,
            finalError.suggestion,
          );
        } else {
          const wrapped = new ModuleExecuteError(moduleId, finalError.message, {
            retryable: false,
          });
          Object.assign(wrapped.details ?? {}, recoveryDetails);
          finalError = wrapped;
        }
      }
    }
  } else if (finalError !== null && !(finalError instanceof ModuleError)) {
    finalError = new ModuleExecuteError(moduleId, finalError.message);
  }

  captureSettledExecutionState(context, executionState);

  if (auditStatus === 'recorded' && moduleOutcome === 'cancelled') {
    captureAuditDiagnostic(context, Object.freeze({
      auditId,
      attemptId,
      traceId: context.traceId,
      idempotencyKey: context.idempotencyKey,
      executionState,
      executed: executedBool,
      auditStatus: 'recorded',
      moduleOutcome,
      moduleErrorCode: errCode,
      retryable: false,
    }));
  }

  if (params.stream?.observation) {
    const effRetryable =
      auditStatus !== 'recorded' && executionState !== 'not_executed'
        ? false
        : finalError instanceof ModuleError && typeof finalError.retryable === 'boolean'
          ? finalError.retryable
          : undefined;
    params.stream.observation.recordAuditMetadata({
      executionState,
      executed: executedBool,
      auditStatus,
      auditId,
      attemptId,
      traceId: context.traceId,
      idempotencyKey: context.idempotencyKey,
      moduleOutcome,
      moduleErrorCode: errCode,
      ...(effRetryable !== undefined ? { retryable: effRetryable } : {}),
    });
  }

  // Step 11.2: Observer-only middleware after / onError (strictly AFTER audit settles, redacted inputs/output only).
  context.redactedInputs = deepClone(snapshot.redactedInputs);
  context.redactedOutput = redactedOut === null ? null : deepClone(redactedOut);
  const activeMws = middlewareManager.snapshot();
  const awaitObserver = (hook: unknown) => params.stream
    ? awaitStreamObserver(Promise.resolve(hook), context, clock, moduleId)
    : hook;
  if (finalError !== null) {
    const error = propagateError(finalError, moduleId, context);
    if (moduleOutcome === 'cancelled') {
      return { output: null, error };
    }
    for (const mw of [...activeMws].reverse()) {
      try {
        await awaitObserver(mw.onError(moduleId, deepClone(snapshot.redactedInputs), error, context));
      } catch {
        // Observer middleware errors never mask the settled error.
      }
    }
    return { output: null, error };
  }

  if (params.stream && params.moduleOutput === null) {
    return { output: null, error: null };
  }
  let observerFailed = false;
  for (const mw of [...activeMws].reverse()) {
    try {
      await awaitObserver(mw.after(
        moduleId,
        deepClone(snapshot.redactedInputs),
        redactedOut !== null ? deepClone(redactedOut) : {},
        context,
      ));
    } catch {
      // Observer middleware errors never mask the settled output.
      observerFailed = true;
    }
  }
  params.stream?.observation?.recordGovernedObservers(observerFailed);
  return { output: validatedOutput, error: null };
}

export async function runGovernedCall(params: {
  registry: Registry;
  config: GovernedConfig;
  middlewareManager: MiddlewareManager;
  redactFn: (data: Record<string, unknown>, schema?: Record<string, unknown> | null) => Record<string, unknown>;
  moduleId: string;
  inputs: Record<string, unknown> | null | undefined;
  context: Context;
  versionHint?: string | null;
  defaultTimeoutMs?: number;
  globalTimeoutMs?: number;
  maxCallDepth?: number;
  maxModuleRepeat?: number;
  declaration?: BoundDeclaration;
}): Promise<Record<string, unknown>> {
  const { registry, config, middlewareManager, redactFn, moduleId, inputs, context, versionHint } = params;
  const clock: Clock = context.clock ?? config.clock ?? new SystemClock();
  const startMs = clock.monotonicMs();
  const attemptId = `att-${uuidV4().replace(/-/g, '').slice(0, 16)}`;

  const derivedToken = new CancelToken(context.cancelToken);
  const execCtx = applyGlobalTimeout(
    context.child(moduleId, derivedToken).withIdempotencyKey(context.idempotencyKey),
    clock,
    params.globalTimeoutMs ?? 0,
  );
  claimAuditCapture(context, execCtx);
  let budget: ReturnType<typeof reserveGovernedBudget>;
  try {
    budget = reserveGovernedBudget(execCtx, moduleId);
  } catch (budgetErr) {
    await emitAudit(
      config.auditSink,
      makeAuditRecord({
        attemptId,
        phase: 'outcome',
        context: execCtx,
        moduleId,
        handle: null,
        moduleVersion: null,
        canonicalDigest: null,
        redactedInputs: null,
        redactedOutput: null,
        authVerdict: 'not_evaluated',
        authRuleId: null,
        authPhase: null,
        approvalStatus: 'not_required',
        approvalCorrelationId: null,
        executionState: 'not_executed',
        outcome: 'error',
        errorCode: budgetErr instanceof ModuleError ? budgetErr.code : 'CALL_BUDGET_EXCEEDED',
        startMs,
        clock,
      }),
      execCtx,
      clock,
      false,
    );
    derivedToken.dispose();
    throw budgetErr;
  }

  try {
    let steps1To6: Steps1To6Result;
    let steps7And8: Steps7And8Result;
    let timeoutMs: number;
    try {
      steps1To6 = await admitSteps1To6({
        registry,
        config,
        redactFn,
        moduleId,
        inputs,
        context: execCtx,
        versionHint,
        attemptId,
        startMs,
        clock,
        maxCallDepth: params.maxCallDepth,
        maxModuleRepeat: params.maxModuleRepeat,
        declaration: params.declaration,
      });
      timeoutMs = readModuleTimeoutMs(steps1To6.mod) ?? params.defaultTimeoutMs ?? 0;
      steps7And8 = await admitSteps7And8({
        registry,
        config,
        moduleId,
        descriptor: steps1To6.descriptor,
        mergedAnn: steps1To6.mergedAnn,
        handle: steps1To6.handle,
        snapshot: steps1To6.snapshot,
        p1Decision: steps1To6.p1Decision,
        p2Decision: steps1To6.p2Decision,
        credential: steps1To6.credential,
        context: execCtx,
        attemptId,
        startMs,
        clock,
      });
    } catch (err) {
      budget?.release();
      throw err;
    }

    const { mod, handle, snapshot, p1Decision, p2Decision } = steps1To6;
    const { approvalStatus, approvalCorrelationId, lease } = steps7And8;
    const retryable = steps1To6.mergedAnn.idempotent === true;

    let executionState: ExecutionState = 'not_executed';
    let moduleOutcome: ModuleOutcome = 'unknown';
    let moduleOutput: Record<string, unknown> | null = null;
    let moduleError: Error | null = null;
    let bodySettled = true;
    let bodyCompletion: Promise<void> | null = null;

    try {
      // Check already-expired deadline BEFORE dispatch so expired calls never execute.
      const { deadlineMs, budgetMs } = executionDeadline(execCtx, clock, timeoutMs);
      if (deadlineMs !== null && clock.monotonicMs() >= deadlineMs) {
        budget?.release();
        execCtx.cancelToken?.cancel('timeout');
        const dlErr = buildDeadlineRaceError(moduleId, execCtx, budgetMs);
        const settled = await settleOutcome({
          config,
          middlewareManager,
          redactFn,
          moduleId,
          handle,
          snapshot,
          p1Decision,
          p2Decision,
          approvalStatus,
          approvalCorrelationId,
          executionState: 'not_executed',
          moduleOutcome: dlErr instanceof ExecutionCancelledError ? 'cancelled' : 'error',
          moduleOutput: null,
          moduleError: dlErr,
          outputSchema: null,
          context: execCtx,
          attemptId,
          startMs,
          clock,
        });
        throw settled.error ?? dlErr;
      }

      const finishBudget = budget ? budget.commit() : null;
      const execStartMs = clock.monotonicMs();
      // Step 9: Tracked execution boundary — transitions out of not_executed before invocation.
      executionState = 'unknown';
      try {
        const executeFn = mod['execute'] as (
          args: Record<string, unknown>,
          ctx: Context,
        ) => Record<string, unknown> | Promise<Record<string, unknown>>;
        const execPromise = Promise.resolve(executeFn.call(mod, deepClone(snapshot.inputs), execCtx));
        bodySettled = false;
        const markBodySettled = (): void => { bodySettled = true; };
        bodyCompletion = execPromise.then(markBodySettled, markBodySettled);
        const completion = awaitExecution(execPromise, derivedToken, moduleId, 0, false);

        if (deadlineMs !== null) {
          let settled = false;
          const deadlineWait = new AbortController();
          const raceResult = await Promise.race([
            completion.then((val) => {
              settled = true;
              return { kind: 'ok' as const, value: val };
            }),
            clock.sleepUntilMs(deadlineMs, deadlineWait.signal).then(() => ({ kind: 'timeout' as const })),
          ]).finally(() => deadlineWait.abort());
          if (raceResult.kind === 'timeout' && !settled) {
            execCtx.cancelToken?.cancel('timeout');
            throw buildDeadlineRaceError(moduleId, execCtx, budgetMs, retryable);
          }
          if (raceResult.kind === 'ok') moduleOutput = normalizeUnaryOutput(moduleId, raceResult.value);
        } else {
          moduleOutput = normalizeUnaryOutput(moduleId, await completion);
        }
        executionState = 'executed';
        moduleOutcome = 'ok';
      } catch (err) {
        moduleError = normalizeExecutionError(err, moduleId, execCtx, budgetMs, retryable);
        if (moduleError instanceof ExecutionCancelledError) {
          executionState = 'unknown';
          moduleOutcome = 'cancelled';
        } else if (moduleError instanceof ModuleTimeoutError) {
          executionState = 'unknown';
          moduleOutcome = 'error';
        } else {
          executionState = 'executed';
          moduleOutcome = 'error';
        }
      } finally {
        finishBudget?.();
        setGovernedDuration(execCtx, Math.max(0, clock.monotonicMs() - execStartMs));
      }

      const settled = await settleOutcome({
        config,
        middlewareManager,
        redactFn,
        moduleId,
        handle,
        snapshot,
        p1Decision,
        p2Decision,
        approvalStatus,
        approvalCorrelationId,
        executionState,
        moduleOutcome,
        moduleOutput,
        moduleError,
        outputSchema: mod['outputSchema'] ?? mod['output_schema'],
        context: execCtx,
        attemptId,
        startMs,
        clock,
      });
      if (settled.error !== null) {
        throw settled.error;
      }
      return settled.output!;
    } finally {
      if (!bodySettled && bodyCompletion !== null) {
        trackExecution(derivedToken, bodyCompletion);
        void bodyCompletion.then(() => lease.release());
      } else {
        lease.release();
      }
    }
  } finally {
    finishCall(execCtx);
    derivedToken.dispose();
  }
}

export async function runGovernedPreflight(params: {
  registry: Registry;
  config: GovernedConfig;
  redactFn: (data: Record<string, unknown>, schema?: Record<string, unknown> | null) => Record<string, unknown>;
  moduleId: string;
  inputs: Record<string, unknown> | null | undefined;
  context: Context;
  versionHint?: string | null;
  globalTimeoutMs?: number;
  maxCallDepth?: number;
  maxModuleRepeat?: number;
  declaration?: BoundDeclaration;
}): Promise<PreflightResult> {
  const { registry, config, redactFn, moduleId, inputs, context, versionHint } = params;
  const clock: Clock = context.clock ?? config.clock ?? new SystemClock();
  const startMs = clock.monotonicMs();
  const attemptId = `att-${uuidV4().replace(/-/g, '').slice(0, 16)}`;
  const derivedToken = new CancelToken(context.cancelToken);
  const execCtx = applyGlobalTimeout(
    context.child(moduleId, derivedToken).withIdempotencyKey(context.idempotencyKey),
    clock,
    params.globalTimeoutMs ?? 0,
  );
  const checks: PreflightCheckResult[] = [{ check: 'module_id', passed: true }];
  let preAdmissionGranted = false;

  try {
    const { mod, mergedAnn, snapshot, p1Decision, p2Decision } = await admitSteps1To6({
      registry,
      config,
      redactFn,
      moduleId,
      inputs,
      context: execCtx,
      versionHint,
      attemptId,
      startMs,
      clock,
      maxCallDepth: params.maxCallDepth,
      maxModuleRepeat: params.maxModuleRepeat,
      declaration: params.declaration,
      onPreAdmission: (decision) => {
        preAdmissionGranted = decision.verdict !== 'allow_conditional';
      },
    });
    checks.push(
      { check: 'module_lookup', passed: true },
      { check: 'acl', passed: true },
      { check: 'schema', passed: true },
    );

    const effectivePolicy = config.policy ?? new ExecutionPolicy();
    const policyReq = Boolean(
      effectivePolicy.resolve(moduleId, mergedAnn, {
        arguments: deepClone(snapshot.inputs),
        context: execCtx,
      }).needsApproval,
    );
    const requiresApproval = Boolean(
      mergedAnn.requiresApproval ||
        policyReq ||
        p1Decision.verdict === 'require_approval' ||
        p1Decision.approvalRequired ||
        p2Decision.verdict === 'require_approval' ||
        p2Decision.approvalRequired,
    );

    const preflightFn = mod['preflight'];
    if (typeof preflightFn === 'function') {
      try {
        const warnings = await preflightFn.call(mod, deepClone(snapshot.inputs), execCtx._forPreflightHook());
        checks.push({
          check: 'module_preflight',
          passed: true,
          ...(Array.isArray(warnings) && warnings.length > 0 ? { warnings } : {}),
        });
      } catch (exc) {
        const name = exc instanceof Error ? exc.constructor.name : 'Error';
        const msg = exc instanceof Error ? exc.message : String(exc);
        checks.push({
          check: 'module_preflight',
          passed: true,
          warnings: [`preflight() raised ${name}: ${msg}`],
        });
      }
    }

    let predictedChanges: Change[] = [];
    const previewFn = mod['preview'];
    if (typeof previewFn === 'function') {
      try {
        const previewRes = (await previewFn.call(mod, deepClone(snapshot.inputs), execCtx._forPreflightHook())) as
          | PreviewResult
          | null
          | undefined;
        if (previewRes != null) {
          predictedChanges = Array.isArray(previewRes.changes) ? previewRes.changes : [];
          checks.push({ check: 'module_preview', passed: true });
        }
      } catch (exc) {
        const name = exc instanceof Error ? exc.constructor.name : 'Error';
        const msg = exc instanceof Error ? exc.message : String(exc);
        checks.push({
          check: 'module_preview',
          passed: true,
          warnings: [`preview() raised ${name}: ${msg}`],
        });
      }
    }

    assertCurrentDeclaration(moduleId, mod, params.declaration);
    return createPreflightResult(checks, requiresApproval, predictedChanges);
  } catch (err) {
    if (err instanceof ModuleError) {
      if (err instanceof SchemaValidationError && preAdmissionGranted) {
        checks.push({ check: 'module_lookup', passed: true }, { check: 'acl', passed: true });
      }
      const checkName =
        err.code === 'ACL_DENIED' || err.code === 'POLICY_EVALUATION_ERROR'
          ? 'acl'
          : err.code === 'MODULE_NOT_FOUND' || err.code === 'MODULE_DISABLED'
            ? 'module_lookup'
            : 'schema';
      checks.push({ check: checkName, passed: false, error: err.toJSON() });
      return createPreflightResult(checks);
    }
    throw err;
  } finally {
    derivedToken.dispose();
  }
}

export async function* runGovernedStream(params: {
  registry: Registry;
  config: GovernedConfig;
  middlewareManager: MiddlewareManager;
  redactFn: (data: Record<string, unknown>, schema?: Record<string, unknown> | null) => Record<string, unknown>;
  moduleId: string;
  inputs: Record<string, unknown> | null | undefined;
  context: Context;
  versionHint?: string | null;
  defaultTimeoutMs?: number;
  globalTimeoutMs?: number;
  maxCallDepth?: number;
  maxModuleRepeat?: number;
  mergeDepthCap?: number;
  observation?: GovernedStreamObservation;
}): AsyncGenerator<Record<string, unknown>> {
  const { registry, config, middlewareManager, redactFn, moduleId, inputs, context, versionHint } = params;
  const clock: Clock = context.clock ?? config.clock ?? new SystemClock();
  const startMs = clock.monotonicMs();
  const attemptId = `att-${uuidV4().replace(/-/g, '').slice(0, 16)}`;
  const derivedToken = new CancelToken(context.cancelToken);
  const execCtx = applyGlobalTimeout(
    context.child(moduleId, derivedToken).withIdempotencyKey(context.idempotencyKey),
    clock,
    params.globalTimeoutMs ?? 0,
  );
  claimAuditCapture(context, execCtx);
  let budget: ReturnType<typeof reserveGovernedBudget>;
  try {
    budget = reserveGovernedBudget(execCtx, moduleId);
  } catch (budgetErr) {
    await emitAudit(
      config.auditSink,
      makeAuditRecord({
        attemptId,
        phase: 'outcome',
        context: execCtx,
        moduleId,
        handle: null,
        moduleVersion: null,
        canonicalDigest: null,
        redactedInputs: null,
        redactedOutput: null,
        authVerdict: 'not_evaluated',
        authRuleId: null,
        authPhase: null,
        approvalStatus: 'not_required',
        approvalCorrelationId: null,
        executionState: 'not_executed',
        outcome: 'error',
        errorCode: budgetErr instanceof ModuleError ? budgetErr.code : 'CALL_BUDGET_EXCEEDED',
        startMs,
        clock,
      }),
      execCtx,
      clock,
      false,
    );
    derivedToken.dispose();
    throw budgetErr;
  }

  try {
    let steps1To6: Steps1To6Result;
    let steps7And8: Steps7And8Result;
    let timeoutMs: number;
    try {
      steps1To6 = await admitSteps1To6({
        registry,
        config,
        redactFn,
        moduleId,
        inputs,
        context: execCtx,
        versionHint,
        attemptId,
        startMs,
        clock,
        maxCallDepth: params.maxCallDepth,
        maxModuleRepeat: params.maxModuleRepeat,
      });
      timeoutMs = readModuleTimeoutMs(steps1To6.mod) ?? params.defaultTimeoutMs ?? 0;
      steps7And8 = await admitSteps7And8({
        registry,
        config,
        moduleId,
        descriptor: steps1To6.descriptor,
        mergedAnn: steps1To6.mergedAnn,
        handle: steps1To6.handle,
        snapshot: steps1To6.snapshot,
        p1Decision: steps1To6.p1Decision,
        p2Decision: steps1To6.p2Decision,
        credential: steps1To6.credential,
        context: execCtx,
        attemptId,
        startMs,
        clock,
        observation: params.observation,
      });
    } catch (err) {
      budget?.release();
      throw err;
    }

    const { mod, handle, snapshot, p1Decision, p2Decision } = steps1To6;
    const { approvalStatus, approvalCorrelationId, lease } = steps7And8;

    let executionState: ExecutionState = 'unknown';
    const retryable = steps1To6.mergedAnn.idempotent === true;
    let moduleOutcome: ModuleOutcome = 'unknown';
    let moduleError: Error | null = null;
    const accumulated: Record<string, unknown> = {};
    const streamFn = mod['stream'];
    const isNativeStream = isStreamingModule(mod as unknown as Module);
    let fallbackOutput: Record<string, unknown> | null = null;
    let settledError: Error | null = null;
    let finishedNormally = false;
    let finishBudget: (() => void) | null = null;
    let pendingReturnCleanup: Promise<unknown> | null = null;
    let execStartMs = clock.monotonicMs();

    try {
      const { deadlineMs, budgetMs } = executionDeadline(execCtx, clock, timeoutMs);
      if (deadlineMs !== null && clock.monotonicMs() >= deadlineMs) {
        budget?.release();
        execCtx.cancelToken?.cancel('timeout');
        const dlErr = buildDeadlineRaceError(moduleId, execCtx, budgetMs);
        moduleError = dlErr;
        executionState = 'not_executed';
        moduleOutcome = dlErr instanceof ExecutionCancelledError ? 'cancelled' : 'error';
        finishedNormally = true;
      } else {
        finishBudget = budget ? budget.commit() : null;
        execStartMs = clock.monotonicMs();
        try {
          if (isNativeStream) {
            const gen = (streamFn as (
              args: Record<string, unknown>,
              ctx: Context,
            ) => AsyncIterable<Record<string, unknown>>).call(mod, deepClone(snapshot.inputs), execCtx);
            const iter = gen[Symbol.asyncIterator]();
            let chunkIndex = 0;
            let pullTimedOutOrCancelled = false;
            let pendingNextPromise: Promise<unknown> | null = null;
            try {
              while (true) {
                const deadlineExpired = deadlineMs !== null && clock.monotonicMs() >= deadlineMs;
                if (deadlineExpired || derivedToken.isCancelled) {
                  pullTimedOutOrCancelled = true;
                  if (deadlineExpired) derivedToken.cancel('timeout');
                  throw buildDeadlineRaceError(moduleId, execCtx, budgetMs, retryable);
                }
                const nextPromise = iter.next();
                if (derivedToken.isCancelled) {
                  pullTimedOutOrCancelled = true;
                  pendingNextPromise = nextPromise.then(() => {}, () => {});
                  throw buildDeadlineRaceError(moduleId, execCtx, budgetMs, retryable);
                }
                let gotNext = false;
                const nextRacer = nextPromise.then((result) => {
                  gotNext = true;
                  return { kind: 'ok' as const, result };
                });
                let onAbort!: () => void;
                const cancelled = new Promise<{ kind: 'cancelled' }>((resolve) => {
                  onAbort = () => resolve({ kind: 'cancelled' });
                  derivedToken.signal.addEventListener('abort', onAbort, { once: true });
                });
                const deadlineWait = deadlineMs === null ? null : new AbortController();
                const racers: Array<Promise<
                  | { kind: 'ok'; result: IteratorResult<Record<string, unknown>> }
                  | { kind: 'timeout' }
                  | { kind: 'cancelled' }
                >> = [nextRacer, cancelled];
                let raced;
                try {
                  if (deadlineMs !== null) {
                    racers.push(clock.sleepUntilMs(deadlineMs, deadlineWait?.signal).then(() => ({ kind: 'timeout' as const })));
                  }
                  raced = await Promise.race(racers);
                } finally {
                  deadlineWait?.abort();
                  derivedToken.signal.removeEventListener('abort', onAbort);
                }
                if (raced.kind !== 'ok' && !gotNext) {
                  nextRacer.catch(() => {});
                  pullTimedOutOrCancelled = true;
                  pendingNextPromise = nextPromise.then(() => {}, () => {});
                  if (raced.kind === 'timeout' && !derivedToken.isCancelled) derivedToken.cancel('timeout');
                  throw buildDeadlineRaceError(moduleId, execCtx, budgetMs, retryable);
                }
                const iterResult = raced.kind === 'ok' ? raced.result : { done: true, value: undefined };
                if (iterResult.done) break;
                const chunk = normalizeModuleObject(iterResult.value);
                derivedToken.check();
                if (chunk === null) {
                  const value = iterResult.value;
                  const type = value === null ? 'null' : Array.isArray(value) ? 'array' :
                    typeof value === 'boolean' ? 'bool' : typeof value;
                  throw new InvalidInputError(
                    `Streaming chunk at index ${chunkIndex} is not a JSON object`,
                    { details: { code: 'STREAM_CHUNK_NOT_OBJECT', chunk_index: chunkIndex, actual_type: type } },
                  );
                }
                deepMergeChunk(accumulated, chunk, 0, params.mergeDepthCap);
                chunkIndex += 1;
                yield chunk;
              }
            } finally {
              const teardownWaiters: Array<Promise<unknown>> = [];
              if (pendingNextPromise !== null) {
                teardownWaiters.push(pendingNextPromise);
              }
              if (typeof iter.return === 'function') {
                try {
                  const retPromise = Promise.resolve(iter.return());
                  if (pullTimedOutOrCancelled) {
                    teardownWaiters.push(
                      retPromise.then(
                        () => {},
                        () => {},
                      ),
                    );
                  } else {
                    await retPromise;
                  }
                } catch (closeErr) {
                  if (moduleError === null) {
                    moduleError = closeErr instanceof Error ? closeErr : new Error(String(closeErr));
                    executionState = 'executed';
                    moduleOutcome = 'error';
                  }
                }
              }
              if (teardownWaiters.length > 0) {
                let allSettled = false;
                const combined = Promise.all(teardownWaiters).then(() => {
                  allSettled = true;
                });
                await Promise.resolve();
                if (!allSettled) {
                  // Keep the generation lease pinned until BOTH pending next() and return() settle.
                  pendingReturnCleanup = combined;
                }
              }
            }
          } else {
            const executeFn = mod['execute'] as (
              args: Record<string, unknown>,
              ctx: Context,
            ) => Record<string, unknown> | Promise<Record<string, unknown>>;
            const execPromise = Promise.resolve(executeFn.call(mod, deepClone(snapshot.inputs), execCtx));
            if (derivedToken.isCancelled) {
              pendingReturnCleanup = execPromise.then(() => {}, () => {});
              throw buildDeadlineRaceError(moduleId, execCtx, budgetMs, retryable);
            }
            const execution = execPromise.then((value) => ({ kind: 'ok' as const, value }));
            let onAbort!: () => void;
            const cancelled = new Promise<{ kind: 'cancelled' }>((resolve) => {
              onAbort = () => resolve({ kind: 'cancelled' });
              derivedToken.signal.addEventListener('abort', onAbort, { once: true });
            });
            const deadlineWait = deadlineMs === null ? null : new AbortController();
            const racers: Array<Promise<
              | { kind: 'ok'; value: Record<string, unknown> }
              | { kind: 'timeout' }
              | { kind: 'cancelled' }
            >> = [execution, cancelled];
            let raced;
            try {
              if (deadlineMs !== null) {
                racers.push(clock.sleepUntilMs(deadlineMs, deadlineWait?.signal).then(() => ({ kind: 'timeout' as const })));
              }
              raced = await Promise.race(racers);
            } finally {
              deadlineWait?.abort();
              derivedToken.signal.removeEventListener('abort', onAbort);
            }
            if (raced.kind !== 'ok') {
              // Keep the generation lease until the original execution settles.
              execution.catch(() => {});
              pendingReturnCleanup = execPromise.then(() => {}, () => {});
              if (raced.kind === 'timeout' && !derivedToken.isCancelled) derivedToken.cancel('timeout');
              throw buildDeadlineRaceError(moduleId, execCtx, budgetMs, retryable);
            }
            deepMergeChunk(accumulated, normalizeUnaryOutput(moduleId, raced.value), 0, params.mergeDepthCap);
          }
          if (moduleError !== null) throw moduleError;
          executionState = 'executed';
          moduleOutcome = 'ok';
          finishedNormally = true;
        } catch (err) {
          finishedNormally = true;
          moduleError = normalizeExecutionError(err, moduleId, execCtx, budgetMs, retryable);
          if (moduleError instanceof ExecutionCancelledError) {
            executionState = 'unknown';
            moduleOutcome = 'cancelled';
          } else if (moduleError instanceof ModuleTimeoutError) {
            executionState = 'unknown';
            moduleOutcome = 'error';
          } else {
            executionState = 'executed';
            moduleOutcome = 'error';
          }
        }
      }
    } finally {
      finishBudget?.();
      setGovernedDuration(execCtx, Math.max(0, clock.monotonicMs() - execStartMs));
      if (!finishedNormally && moduleOutcome === 'unknown') {
        moduleOutcome = 'cancelled';
        executionState = 'unknown';
      }
      // Settle outcome audit strictly BEFORE stream completion and lease release (with outputSchema validation & redaction!).
      const settled = await settleOutcome({
        config,
        middlewareManager,
        redactFn,
        moduleId,
        handle,
        snapshot,
        p1Decision,
        p2Decision,
        approvalStatus,
        approvalCorrelationId,
        executionState,
        moduleOutcome,
        moduleOutput: moduleError === null && moduleOutcome === 'ok' ? accumulated : null,
        moduleError,
        outputSchema: mod['outputSchema'] ?? mod['output_schema'],
        context: execCtx,
        attemptId,
        startMs,
        clock,
        stream: { observation: params.observation },
      });
      settledError = settled.error;
      if (!isNativeStream) fallbackOutput = settled.output;
      if (pendingReturnCleanup !== null) {
        trackExecution(derivedToken, pendingReturnCleanup);
        void pendingReturnCleanup.finally(() => {
          lease.release();
        });
      } else {
        lease.release();
      }
    }
    if (settledError !== null) {
      if (!isNativeStream && params.observation) params.observation.output = null;
      throw settledError;
    }
    if (fallbackOutput !== null) yield fallbackOutput;
  } finally {
    finishCall(execCtx);
    derivedToken.dispose();
  }
}
