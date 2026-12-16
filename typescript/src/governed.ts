/**
 * 0.35 Governed Assembly Mode PEP engine (P0-1 & P0-2 normative pipeline).
 * Portable across browsers, edge runtimes, and Node.js (zero node:* imports).
 */

import { Kind, type TSchema } from '@sinclair/typebox';
import {
  APPROVAL_BINDING_FORMAT_V2,
  type ApprovalAuditCoordinator,
  canonicalizeAuthorityScope,
  createApprovalScope,
} from './approval-scope.js';
import {
  type ApprovalBinding,
  type ApprovalHandler,
  createApprovalRequest,
  createApprovalResult,
  stripApprovalToken,
} from './approval.js';
import {
  auditIntentFailure,
  captureAuditDiagnostic,
  captureSettledExecutionState,
  captureSettledFacts,
  claimAuditCapture,
  ensureClaimAuditCapture,
  markAuditIntentFailure,
} from './audit-capture.js';
import {
  type AuditAck,
  type AuditApprovalStatus,
  type AuditFailurePolicy,
  type AuditOutcome,
  type AuditRecord,
  type AuditRecoveryPayload,
  type AuditSink,
  type CommitState,
  type ExecutionState,
  type ModuleOutcome,
  auditRecoveryToDetails,
  safeAuditRuleId,
} from './audit.js';
import type {
  AccessDecision,
  AuthorizationPhase,
  AuthorizationRequest,
  Authorizer,
  DecisionVerdict,
} from './authorizer.js';
import { reserveGovernedBudget } from './call-budget.js';
import {
  CancelToken,
  ExecutionCancelledError,
  awaitContextOperation,
  awaitExecution,
  deadlineRaceErrorCode,
} from './cancel.js';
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
import { finishCall, setGovernedDuration, trackExecution } from './execution-lifetime.js';
import { authorityKeyOf, identityLineage } from './identity.js';
import { RETRYABLE_CANDIDATE_CODES } from './outcome.js';
import {
  type Change,
  DEFAULT_ANNOTATIONS,
  type Module,
  type ModuleAnnotations,
  type PreflightCheckResult,
  type PreflightResult,
  type PreviewResult,
  createPreflightResult,
} from './module.js';
import type { PipelineTrace } from './pipeline.js';
import { snapshotJsonObject } from './policy-evaluation.js';
import { ExecutionPolicy } from './policy.js';
import type { GenerationHandle, GenerationLease, Registry } from './registry/registry.js';
import type { ModuleDescriptor } from './registry/types.js';
import {
  type AdmissionGuard,
  type AdmissionPermit,
  type AdmissionView,
  type CloseReason,
  type OutcomeObserver,
  type PermitOutcomeFacts,
  type ResourceFactory,
  type ResourceLease,
  type ResourceScope,
  type UnitOfWork,
  type UnitOfWorkFactory,
  createReadonlyResourceMap,
} from './resources.js';
import { governanceUnion } from './schema/annotations.js';
import { jsonSchemaToTypeBox, sourceSchemaFor } from './schema/loader-pure.js';
import { declarationOf, validateStandard } from './schema/standard.js';
import { SchemaValidator } from './schema/validator.js';
import type { StreamAuditMetadata } from './stream-completion.js';
import { isStreamingModule } from './streaming.js';
import { guardCallChain } from './utils/call-chain.js';
import { propagateError } from './utils/error-propagation.js';
import { deepMergeChunk } from './utils/chunk-merge.js';
import { normalizeModuleObject } from './utils/module-output.js';
import { sha256Hex } from './utils/sha256.js';
import { uuidV4 } from './utils/uuid.js';

/** Read a module's declared per-module timeout in milliseconds, or null. */
function readModuleTimeoutMs(mod: Record<string, unknown>): number | null {
  // A declared numeric timeout is honoured; a declared NEGATIVE timeout is an
  // invalid input and MUST raise GENERAL_INVALID_INPUT (spec Edge Cases). A
  // non-numeric / absent value is treated as "not declared" -> null.
  const readNumber = (val: unknown): number | null => {
    if (typeof val !== 'number' || !Number.isFinite(val)) return null;
    if (val < 0) {
      throw new InvalidInputError(`Negative timeout: ${val}`);
    }
    return val;
  };

  const readResources = (value: unknown) =>
    value !== null && typeof value === 'object'
      ? readNumber((value as Record<string, unknown>)['timeout'])
      : null;
  const annotations = mod['annotations'] as Record<string, unknown> | null | undefined;
  const extra = annotations?.['extra'] as Record<string, unknown> | null | undefined;
  return (
    readResources(mod['resources']) ??
    readResources(annotations?.['resources']) ??
    readResources(extra?.['resources'])
  );
}

const DIGEST_ENCODING_VERSION = 'apcore-canon-v1';
const MAX_DIAGNOSTICS = 1024;
const AUDIT_SETTLEMENT_BUDGET_MS = 2_000;
const VALID_PHASE1_VERDICTS: ReadonlySet<string> = new Set([
  'allow',
  'allow_conditional',
  'deny',
  'require_approval',
]);
const VALID_PHASE2_VERDICTS: ReadonlySet<string> = new Set(['allow', 'deny', 'require_approval']);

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
  approvalHandler: ApprovalHandler | null;
  policy: ExecutionPolicy | null;
  clock: Clock | null;
  normalizers: readonly InputNormalizer[];
  lastDiagnostic: AuditRecoveryPayload | null;
  diagnostics?: Map<string, AuditRecoveryPayload>;
  slotCommitLocks?: Map<string, Promise<void>>;
  localZeroConfig?: boolean;
  auditDisabled?: boolean;
  admissionGuards?: readonly unknown[];
  resourceFactories?: readonly unknown[];
  unitOfWorkFactory?: unknown;
  outcomeObservers?: readonly unknown[];
  approvalAuditCoordinator?: unknown;
  entryScope?: unknown;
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

function deepFreeze<T>(value: T): T {
  if (value === null || typeof value !== 'object') return value;
  if (Array.isArray(value)) {
    for (const item of value) deepFreeze(item);
  } else {
    for (const key of Object.keys(value as Record<string, unknown>)) {
      deepFreeze((value as Record<string, unknown>)[key]);
    }
  }
  return Object.freeze(value);
}

const SAFE_ERROR_MESSAGES: Readonly<Record<string, string>> = Object.freeze({
  MODULE_EXECUTE_ERROR: 'Module execution failed',
  RESOURCE_ACQUISITION_FAILED: 'Resource acquisition failed',
  TRANSACTION_BEGIN_FAILED: 'Transaction begin failed',
  GENERAL_INTERNAL_ERROR: 'Internal execution error',
  POLICY_EVALUATION_ERROR: 'Policy evaluation error',
});

export function sanitizeErrorMessage(
  errorCode: string | null | undefined,
  rawMessage: string | null | undefined,
): string | null {
  if (rawMessage == null && errorCode == null) return null;
  if (errorCode && Object.prototype.hasOwnProperty.call(SAFE_ERROR_MESSAGES, errorCode)) {
    return SAFE_ERROR_MESSAGES[errorCode]!;
  }
  return rawMessage ?? null;
}

function stripRequiredDeep(schema: unknown): unknown {
  if (schema === null || typeof schema !== 'object') return schema;
  if (Array.isArray(schema)) return schema.map(stripRequiredDeep);
  const obj = schema as Record<string, unknown>;
  const out: Record<string, unknown> = {};
  for (const key of Object.keys(obj)) {
    if (key === 'required') continue;
    if (
      ['properties', '$defs', 'definitions', 'patternProperties'].includes(key) &&
      obj[key] &&
      typeof obj[key] === 'object' &&
      !Array.isArray(obj[key])
    ) {
      out[key] = Object.fromEntries(Object.entries(obj[key] as Record<string, unknown>)
        .map(([name, child]) => [name, stripRequiredDeep(child)]));
    } else if (['allOf', 'anyOf', 'oneOf', 'additionalProperties', 'items', 'prefixItems', 'additionalItems'].includes(key)) {
      out[key] = stripRequiredDeep(obj[key]);
    } else {
      out[key] = obj[key];
    }
  }
  return out;
}

function assertValidWithValidator(
  validator: SchemaValidator,
  schema: TSchema,
  data: Record<string, unknown>,
  label: string,
): Record<string, unknown> {
  const result = validator.validate(data, schema);
  if (!result.valid) {
    throw new SchemaValidationError(
      result.errors.map((e) => e.message).join('; ') || `${label} schema validation failed`,
      result.errors.map(({ path, message, keyword, constraint }) => ({
        path,
        message,
        keyword: keyword ?? constraint ?? 'type',
      })),
      undefined,
      result.errorCode ?? undefined,
    );
  }
  return data;
}

function compileStreamChunkValidator(
  outputSchema: unknown,
): ((chunk: Record<string, unknown>) => void) | null {
  if (!outputSchema || typeof outputSchema !== 'object') return null;
  const partial = stripRequiredDeep(sourceSchemaFor(outputSchema as Record<string, unknown>));
  const validator = new SchemaValidator(false);
  const typeboxSchema = jsonSchemaToTypeBox(partial as Record<string, unknown>);
  return (chunk) => {
    assertValidWithValidator(validator, typeboxSchema, chunk, 'Output');
  };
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

function executionDeadline(
  context: Context,
  clock: Clock,
  timeoutMs: number,
): {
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

function normalizeUnaryOutput(moduleId: string, value: unknown): Record<string, unknown> {
  const output = normalizeModuleObject(value);
  if (output === null) {
    throw new ModuleExecuteError(
      moduleId,
      value == null ? 'Return value cannot be None' : 'Return value must be Map',
    );
  }
  return output;
}

function resolvePartitionId(context: Context): string {
  const attrs = (context.identity?.attrs ?? {}) as Record<string, unknown>;
  for (const field of ['partition_id', 'tenant_id']) {
    const partition = attrs[field];
    if (typeof partition === 'string' && partition.length > 0) return partition;
  }
  return 'default';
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
  const typeboxSchema =
    Kind in schema ? (schema as TSchema) : jsonSchemaToTypeBox(schema as Record<string, unknown>);
  return assertValidWithValidator(validator, typeboxSchema, data, label);
}

function publicApprovalText(
  value: string | null | undefined,
  credential: string | null,
  handler: ApprovalHandler | null,
): string | null {
  if (typeof value !== 'string' || value.length === 0) return null;
  const issued = (handler as { lastIssuedCredential?: unknown } | null)?.lastIssuedCredential;
  const containsCredential = [credential, issued].some(
    (secret) => typeof secret === 'string' && secret.length > 0 && value.includes(secret),
  );
  return containsCredential ? null : value;
}

/** Race a host operation without cancelling its underlying work or retaining a late result. */
async function waitForOperation<T>(
  start: () => Promise<T> | T,
  clock: Clock,
  deadlineMs: number | null,
  token?: CancelToken | null,
): Promise<T | undefined> {
  const interrupted = () =>
    token?.isCancelled || (deadlineMs !== null && clock.monotonicMs() >= deadlineMs);
  if (interrupted()) return undefined;

  const timer = deadlineMs === null ? null : new AbortController();
  let onAbort: (() => void) | undefined;
  const waiters: Array<Promise<T | undefined>> = [];
  try {
    if (token) {
      waiters.push(new Promise<undefined>((resolve) => {
        onAbort = () => resolve(undefined);
        token.signal.addEventListener('abort', onAbort, { once: true });
      }));
    }
    if (deadlineMs !== null) {
      waiters.push(clock.sleepUntilMs(deadlineMs, timer?.signal).then(() => undefined));
    }
    waiters.push(Promise.resolve().then(() => interrupted() ? undefined : start()));
    const result = await Promise.race(waiters);
    return interrupted() ? undefined : result;
  } finally {
    timer?.abort();
    if (onAbort && token) token.signal.removeEventListener('abort', onAbort);
  }
}

async function emitAuditAck(
  sink: AuditSink | null,
  record: AuditRecord,
  context?: Context | null,
  clock?: Clock | null,
  strictDeadline = true,
  settlementDeadlineMs?: number,
): Promise<{ acknowledged: boolean; receipt: string | null }> {
  if (!sink) return { acknowledged: false, receipt: null };
  const auditClock = clock ?? new SystemClock();
  // Terminal audit owns a separate bounded settlement window.
  const boundedByInvocation = record.phase === 'intent' && strictDeadline;
  const deadlineMs = boundedByInvocation
    ? (context?._getGovernedDeadlineMs() ?? null)
    : (settlementDeadlineMs ?? auditClock.monotonicMs() + AUDIT_SETTLEMENT_BUDGET_MS);
  let ack: Awaited<ReturnType<AuditSink['record']>> | undefined;
  try {
    let completed: AuditAck | undefined;
    ack = await waitForOperation(
      () => {
        const result = sink.record(record);
        if (result instanceof Promise) {
          return result.then((acknowledgment) => {
            completed = acknowledgment;
            return acknowledgment;
          });
        }
        completed = result;
        return result;
      },
      auditClock,
      deadlineMs,
      boundedByInvocation ? context?.cancelToken : null,
    );
    // A sink can complete and trigger interruption before the race resumes.
    ack ??= completed;
  } catch {
    // A rejected, late, or malformed ACK cannot establish durability.
  }
  const acknowledged = ack?.acknowledged === true;
  const receipt = acknowledged ? (ack?.recordId ?? record.auditId) : null;
  if (context && record.phase === 'outcome') {
    if (acknowledged) captureSettledExecutionState(context, record.executionState);
    captureSettledFacts(
      context,
      {
        attemptId: record.attemptId,
        auditId: record.auditId,
        executionState: record.executionState,
        moduleOutcome: record.executionState === 'not_executed' ? 'unknown' : 'error',
        commitState: record.commitState ?? null,
        auditStatus: acknowledged ? 'recorded' : 'pre_dispatch_outcome_failed',
        moduleErrorCode: null,
        approvalCorrelationId: record.approvalCorrelationId ?? null,
      },
      true,
    );
  }
  return { acknowledged, receipt };
}

function normalizeAuditRecordForConfig(config: GovernedConfig, record: AuditRecord): AuditRecord {
  if (
    config.unitOfWorkFactory != null &&
    (record.commitState ?? 'not_applicable') === 'not_applicable'
  ) {
    return Object.freeze({ ...record, commitState: 'not_started' as CommitState });
  }
  return record;
}

async function emitGovernedAuditAck(
  config: GovernedConfig,
  record: AuditRecord,
  context?: Context | null,
  clock?: Clock | null,
  strictDeadline = true,
  settlementDeadlineMs?: number,
): Promise<{ acknowledged: boolean; receipt: string | null }> {
  if (config.auditDisabled) return { acknowledged: false, receipt: null };
  return emitAuditAck(
    config.auditSink,
    normalizeAuditRecordForConfig(config, record),
    context,
    clock,
    strictDeadline,
    settlementDeadlineMs,
  );
}

async function emitGovernedAudit(
  config: GovernedConfig,
  record: AuditRecord,
  context?: Context | null,
  clock?: Clock | null,
  strictDeadline = true,
): Promise<boolean> {
  const { acknowledged } = await emitGovernedAuditAck(
    config,
    record,
    context,
    clock,
    strictDeadline,
  );
  return acknowledged;
}

function canonicalizeApprovalMetadata(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(canonicalizeApprovalMetadata);
  if (value !== null && typeof value === 'object') {
    const sorted: Record<string, unknown> = {};
    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      Object.defineProperty(sorted, key, {
        value: canonicalizeApprovalMetadata((value as Record<string, unknown>)[key]),
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }
    return deepFreeze(sorted);
  }
  return value;
}

function normalizeApprovalMetadata(
  moduleId: string,
  value: Record<string, unknown> | null | undefined,
): Record<string, unknown> | null {
  if (value === null || value === undefined) return null;
  try {
    const detached = snapshotJsonObject(value).arguments;
    return deepFreeze(canonicalizeApprovalMetadata(detached) as Record<string, unknown>);
  } catch {
    throw new PolicyEvaluationError(
      moduleId,
      'Authorizer approval metadata must be canonical JSON',
    );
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
      waits.push(
        new Promise<undefined>((resolve) => {
          onAbort = () => resolve(undefined);
          token.signal.addEventListener('abort', onAbort, { once: true });
        }),
      );
    }
    if (deadline !== null)
      waits.push(clock.sleepUntilMs(deadline, timer.signal).then(() => undefined));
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
    approvalMetadata: normalizeApprovalMetadata(request.moduleId, decision.approvalMetadata),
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
  commitState?: CommitState;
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
    authRuleId: safeAuditRuleId(params.authRuleId),
    authPhase: params.authPhase,
    approvalStatus: params.approvalStatus,
    approvalCorrelationId: params.approvalCorrelationId,
    executionState: params.executionState,
    commitState: params.commitState ?? 'not_applicable',
    outcome: params.outcome,
    errorCode: params.errorCode,
    durationMs: params.phase === 'intent' ? 0 : Math.max(0, nowMs - params.startMs),
    monotonicMs: nowMs,
    wallUtcMs: params.clock.wallUtcMs(),
  });
}

function buildDeadlineRaceError(
  moduleId: string,
  context: Context,
  timeoutMs: number,
  retryable = false,
): ModuleError {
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
  err: unknown,
  moduleId: string,
  context: Context,
  timeoutMs: number,
  retryable: boolean,
): Error {
  if (
    context.cancelToken?.isCancelled &&
    (err instanceof ExecutionCancelledError || (err instanceof Error && err.name === 'AbortError'))
  ) {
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

function assertCurrentDeclaration(
  moduleId: string,
  module: unknown,
  declaration?: BoundDeclaration,
): void {
  if (declaration && (declaration.module !== module || !declaration.isCurrent())) {
    throw new ModuleNotFoundError(moduleId);
  }
}

async function admitSteps1To6(params: {
  registry: Registry;
  config: GovernedConfig;
  redactFn: (
    data: Record<string, unknown>,
    schema?: Record<string, unknown> | null,
  ) => Record<string, unknown>;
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
  recordStep?: (name: string) => void;
}): Promise<Steps1To6Result> {
  const {
    registry,
    config,
    redactFn,
    moduleId,
    inputs,
    context,
    versionHint,
    attemptId,
    startMs,
    clock,
  } = params;

  const auditPreAdmissionFailure = async (failure: {
    errorCode: string;
    outcome?: AuditOutcome;
    handle?: GenerationHandle | null;
    moduleVersion?: string | null;
    canonicalDigest?: string | null;
    redactedInputs?: Record<string, unknown> | null;
    authVerdict?: DecisionVerdict | 'not_evaluated';
    authRuleId?: string | null;
    authPhase?: AuthorizationPhase | null;
    approvalStatus?: AuditApprovalStatus;
    approvalCorrelationId?: string | null;
    executionState?: ExecutionState;
    strictDeadline?: boolean;
  }): Promise<void> => {
    await emitGovernedAudit(
      config,
      makeAuditRecord({
        attemptId,
        phase: 'outcome',
        context,
        moduleId,
        handle: failure.handle ?? null,
        moduleVersion: failure.moduleVersion ?? null,
        canonicalDigest: failure.canonicalDigest ?? null,
        redactedInputs: failure.redactedInputs ?? null,
        redactedOutput: null,
        authVerdict: failure.authVerdict ?? 'not_evaluated',
        authRuleId: failure.authRuleId ?? null,
        authPhase: failure.authPhase ?? null,
        approvalStatus: failure.approvalStatus ?? 'not_required',
        approvalCorrelationId: failure.approvalCorrelationId ?? null,
        executionState: failure.executionState ?? 'not_executed',
        outcome: failure.outcome ?? 'error',
        errorCode: failure.errorCode,
        startMs,
        clock,
      }),
      context,
      clock,
      failure.strictDeadline ?? true,
    );
  };

  // Invocation guard: call-chain depth / cycle / frequency check before authorization.
  if (context.callChain.length > 0) {
    try {
      guardCallChain(moduleId, context.callChain, params.maxCallDepth, params.maxModuleRepeat);
    } catch (err) {
      await auditPreAdmissionFailure({
        errorCode: err instanceof ModuleError ? err.code : 'GENERAL_INVALID_INPUT',
      });
      throw err;
    }
  }

  // Step 1: Strip and validate credential format before any downstream step.
  let businessInputs: Record<string, unknown>;
  let credential: string | null;
  try {
    [businessInputs, credential] = extractCredential(inputs);
  } catch (err) {
    await auditPreAdmissionFailure({
      errorCode: err instanceof ModuleError ? err.code : 'GENERAL_INVALID_INPUT',
    });
    throw err;
  }
  if (context.cancelToken?.isCancelled) {
    await emitGovernedAudit(
      config,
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
      false,
    );
    context.cancelToken.check();
  }
  params.recordStep?.('context_creation');

  // Step 2: Atomic coherent (module, descriptor, handle) resolution (do NOT disclose MODULE_DISABLED before auth).
  let resolved: { module: unknown; descriptor: ModuleDescriptor | null; handle: GenerationHandle };
  try {
    resolved = registry.resolveSlotSnapshot(moduleId, versionHint);
    assertCurrentDeclaration(moduleId, resolved.module, params.declaration);
  } catch (err) {
    await emitGovernedAudit(
      config,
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
  params.recordStep?.('module_lookup');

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
    p1Decision =
      config.authorizer === null && config.localZeroConfig
        ? Object.freeze({ verdict: 'allow' as const })
        : await authorizePhase(config.authorizer, p1Req, clock);
  } catch (err) {
    await emitGovernedAudit(
      config,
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
    await emitGovernedAudit(
      config,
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
    await emitGovernedAudit(
      config,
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
  params.recordStep?.('pre_execute_authorization');

  // Step 4: Declared pure input normalization (never sees credential).
  let normalized = businessInputs;
  try {
    for (const normalizer of config.normalizers) {
      normalized = normalizer(moduleId, structuredClone(normalized), context);
    }
    if (
      context.callerId !== initialCallerId ||
      identityProjection(context) !== initialIdentityProj
    ) {
      throw new PolicyEvaluationError(
        moduleId,
        'Admission principal mutated during input normalization',
      );
    }
  } catch (normErr) {
    await auditPreAdmissionFailure({
      errorCode: normErr instanceof ModuleError ? normErr.code : 'MODULE_EXECUTE_ERROR',
      handle,
      moduleVersion,
      authVerdict: p1Decision.verdict,
      authRuleId: p1Decision.ruleId ?? null,
      authPhase: 'pre_execute',
    });
    throw normErr;
  }
  params.recordStep?.('input_normalization');

  // Step 5: Input schema validation & detached immutable InvocationSnapshot.
  const inputSchema = mod['inputSchema'] ?? mod['input_schema'];
  let validated: Record<string, unknown>;
  try {
    validated = validateAgainstSchema(inputSchema, normalized, 'Input');
    const adapter = declarationOf(mod);
    if (adapter !== undefined) {
      const deadline = context._getGovernedDeadlineMs();
      const remainingMs = deadline === null ? 0 : deadline - clock.monotonicMs();
      context.cancelToken?.check();
      if (deadline !== null && remainingMs <= 0) {
        context.cancelToken?.cancel('timeout');
        throw buildDeadlineRaceError(moduleId, context, 0, false);
      }
      const standardValidation = validateStandard(
        adapter.input,
        validated,
        'input',
        adapter.inputSchema,
      );
      if (deadline === null) {
        validated = await awaitExecution(
          standardValidation,
          context.cancelToken,
          moduleId,
          0,
          false,
        );
      } else {
        const timer = new AbortController();
        try {
          validated = await Promise.race([
            awaitExecution(standardValidation, context.cancelToken, moduleId, 0, false),
            clock.sleepUntilMs(deadline, timer.signal).then(() => {
              context.cancelToken?.cancel('timeout');
              throw buildDeadlineRaceError(moduleId, context, Math.max(0, remainingMs), false);
            }),
          ]);
        } finally {
          timer.abort();
        }
      }
      assertCurrentDeclaration(moduleId, mod, params.declaration);
    }
  } catch (valErr) {
    if (!config.auditDisabled) {
      const valCode = valErr instanceof ModuleError ? valErr.code : 'SCHEMA_VALIDATION_ERROR';
      await emitGovernedAudit(
        config,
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
          commitState: config.unitOfWorkFactory != null ? 'not_started' : 'not_applicable',
          outcome: valCode === 'EXECUTION_CANCELLED' ? 'cancelled' : 'error',
          errorCode: valCode,
          startMs,
          clock,
        }),
        context,
        clock,
        true,
      );
    }
    throw valErr;
  }
  let detachedInputs: Record<string, unknown>;
  let digest: string;
  try {
    const canonSnap = snapshotJsonObject(validated);
    detachedInputs = canonSnap.arguments;
    digest = await sha256Hex(canonSnap.canonical.join(''));
  } catch (err) {
    const policyErr = new PolicyEvaluationError(
      moduleId,
      `Canonical digest encoding failed: ${err instanceof Error ? err.message : String(err)}`,
    );
    await auditPreAdmissionFailure({
      errorCode: policyErr.code,
      handle,
      moduleVersion,
      authVerdict: p1Decision.verdict,
      authRuleId: p1Decision.ruleId ?? null,
      authPhase: 'pre_execute',
      strictDeadline: false,
    });
    throw policyErr;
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
  params.recordStep?.('input_validation');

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
    p2Decision =
      config.authorizer === null && config.localZeroConfig
        ? Object.freeze({ verdict: 'allow' as const })
        : await authorizePhase(config.authorizer, p2Req, clock);
    if (
      context.callerId !== snapshot.callerId ||
      identityProjection(context) !== snapshot.identityProjection
    ) {
      throw new PolicyEvaluationError(
        moduleId,
        'Admission principal mutated during post-validation authorization',
      );
    }
  } catch (err) {
    await emitGovernedAudit(
      config,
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
    await emitGovernedAudit(
      config,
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

  try {
    assertCurrentDeclaration(moduleId, mod, params.declaration);
  } catch (declErr) {
    await auditPreAdmissionFailure({
      errorCode: declErr instanceof ModuleError ? declErr.code : 'MODULE_NOT_FOUND',
      handle,
      moduleVersion: snapshot.moduleVersion,
      canonicalDigest: snapshot.canonicalArgsDigest,
      redactedInputs: snapshot.redactedInputs,
      authVerdict: p2Decision.verdict,
      authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
      authPhase: 'post_validation',
      strictDeadline: false,
    });
    throw declErr;
  }

  // Deferred MODULE_DISABLED check after allow_conditional passes Step 6.
  if (!registry.isEnabled(moduleId, handle.versionSlot)) {
    const disabledErr = new ModuleDisabledError(moduleId);
    await auditPreAdmissionFailure({
      errorCode: 'MODULE_DISABLED',
      handle,
      moduleVersion: snapshot.moduleVersion,
      canonicalDigest: snapshot.canonicalArgsDigest,
      redactedInputs: snapshot.redactedInputs,
      authVerdict: p2Decision.verdict,
      authRuleId: p2Decision.ruleId ?? p1Decision.ruleId ?? null,
      authPhase: 'post_validation',
    });
    throw disabledErr;
  }
  params.recordStep?.('post_validation_authorization');

  return {
    mod,
    descriptor: resolved.descriptor,
    mergedAnn,
    handle,
    snapshot,
    p1Decision,
    p2Decision,
    credential,
  };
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
  recordStep?: (name: string) => void;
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

  const entryScope = config.entryScope as
    | { entryId?: string; revocationEpoch?: number; partitionRevocationEpochs?: Readonly<Record<string, number>> }
    | null
    | undefined;
  const entryId = entryScope?.entryId || 'default';
  const ident = context.identity;
  const identAttrs = (ident?.attrs ?? {}) as Record<string, unknown>;
  const partitionId = resolvePartitionId(context);
  const partitionEpochs = entryScope?.partitionRevocationEpochs;
  const revocationEpoch = partitionEpochs && Object.prototype.hasOwnProperty.call(partitionEpochs, partitionId)
    ? partitionEpochs[partitionId]!
    : entryScope?.revocationEpoch ?? 0;
  const rawPermissions = Array.isArray(identAttrs['permissions'])
    ? identAttrs['permissions'].map(String)
    : [];
  const rawScopes = ident?.scopes ?? [];
  const rawChain = identityLineage(ident).reverse().map((actor) => actor.id);
  const authConstraints: Record<string, unknown> = {};
  if (
    ident &&
    typeof (ident as { issuer?: unknown }).issuer === 'string' &&
    (ident as { issuer?: string }).issuer
  ) {
    authConstraints['issuer'] = (ident as { issuer: string }).issuer;
  }
  if (ident?.type) {
    authConstraints['identity_type'] = ident.type;
  }
  const authorityScope = canonicalizeAuthorityScope({
    permissions: rawPermissions,
    roles: ident ? [...ident.roles] : [],
    scopes: rawScopes,
    delegationChain: rawChain,
    constraints: authConstraints,
  });
  const approvalRequirementDigest = await canonicalArgsDigest({
    ann_destructive: Boolean(mergedAnn.destructive),
    ann_requires_approval: Boolean(mergedAnn.requiresApproval),
    needs_approval: needsApproval,
    p1_metadata: p1Decision.approvalMetadata ?? null,
    p1_requires: Boolean(p1Decision.verdict === 'require_approval' || p1Decision.approvalRequired),
    p2_metadata: p2Decision.approvalMetadata ?? null,
    p2_requires: Boolean(p2Decision.verdict === 'require_approval' || p2Decision.approvalRequired),
    policy_requires: policyRequires,
  }, moduleId);
  const approvalScope = createApprovalScope({
    entryId,
    partitionId,
    authorityScope,
    approvalRequirementDigest,
    revocationEpoch,
  });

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
    scope: approvalScope,
    bindingFormatVersion: APPROVAL_BINDING_FORMAT_V2,
  });

  let approvalCorrelationId: string | null = null;
  let approvalStatus: AuditApprovalStatus = 'not_required';

  async function awaitApproval<T>(start: () => Promise<T>): Promise<T> {
    const deadline = context._getGovernedDeadlineMs();
    try {
      if (deadline !== null) {
        if (clock.monotonicMs() >= deadline) {
          context.cancelToken?.cancel('timeout');
          throw buildDeadlineRaceError(moduleId, context, 0);
        }
        const timer = new AbortController();
        try {
          return await Promise.race([
            awaitContextOperation(start, context, moduleId, false),
            clock.sleepUntilMs(deadline, timer.signal).then(() => {
              context.cancelToken?.cancel('timeout');
              throw buildDeadlineRaceError(moduleId, context, 0);
            }),
          ]);
        } finally {
          timer.abort();
        }
      }
      return await awaitContextOperation(start, context, moduleId, false);
    } catch {
      if (deadline !== null && clock.monotonicMs() >= deadline)
        context.cancelToken?.cancel('timeout');
      const interrupted = context.cancelToken?.isCancelled === true;
      const error = interrupted
        ? buildDeadlineRaceError(moduleId, context, 0)
        : new ApprovalDeniedError(
            createApprovalResult({
              status: 'rejected',
              reason: 'Approval provider failed',
            }),
            moduleId,
          );
      await emitGovernedAudit(
        config,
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
      await emitGovernedAudit(
        config,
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
    const ver = await awaitApproval(() =>
      handler.verifyApproval(credential, binding, clock.monotonicMs()),
    );
    approvalCorrelationId = publicApprovalText(
      ver.approvalCorrelationId,
      credential,
      config.approvalHandler,
    );
    if (!ver.valid) {
      await emitGovernedAudit(
        config,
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
          reason:
            publicApprovalText(ver.reason, credential, handler) ??
            'Approval credential could not be verified',
        }),
        moduleId,
      );
    }
    approvalStatus = 'approved';
  } else if (needsApproval) {
    if (!config.approvalHandler) {
      await emitGovernedAudit(
        config,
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
          reason:
            'Approval required in Governed Assembly Mode but no ApprovalHandler is configured',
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
      ...(snapshot.identityProjection !== null
        ? { authorityKey: snapshot.identityProjection }
        : {}),
      attemptId,
      binding,
      auditRequired: !config.auditDisabled && config.auditFailurePolicy === 'fail_closed',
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
      const pendingRecord = makeAuditRecord({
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
        outcome: 'error',
        errorCode: 'APPROVAL_PENDING',
        startMs,
        clock,
      });
      if (!config.auditDisabled) {
        const settlementDeadlineMs = clock.monotonicMs() + AUDIT_SETTLEMENT_BUDGET_MS;
        const { acknowledged: pendingAcked, receipt: pendingReceipt } = await emitGovernedAuditAck(
          config,
          pendingRecord,
          context,
          clock,
          false,
          settlementDeadlineMs,
        );
        if (config.auditFailurePolicy === 'fail_closed') {
          if (!pendingAcked) {
            const recovery: AuditRecoveryPayload = Object.freeze({
              auditId: pendingRecord.auditId,
              attemptId,
              traceId: context.traceId,
              idempotencyKey: context.idempotencyKey,
              executionState: 'not_executed',
              executed: false,
              auditStatus: 'pre_dispatch_outcome_failed' as const,
              moduleOutcome: 'unknown',
              commitState: config.unitOfWorkFactory != null ? 'not_started' : 'not_applicable',
              moduleErrorCode: null,
              retryable: false,
            });
            recordDiagnostic(config, context, recovery);
            throw new ModuleError(
              'AUDIT_PRE_DISPATCH_FAILED',
              'Required pending approval audit write failed; reconcile approval store',
              auditRecoveryToDetails(recovery),
              undefined,
              context.traceId,
              false,
            );
          }
          const coordinator = (config.approvalAuditCoordinator ?? config.approvalHandler) as
            | ApprovalAuditCoordinator
            | undefined;
          let confirmed = false;
          const correlationId = approvalCorrelationId;
          if (correlationId !== null && typeof coordinator?.confirmApprovalAudit === 'function') {
            try {
              const coordRes = await waitForOperation(
                () => coordinator.confirmApprovalAudit(
                  correlationId, attemptId, pendingRecord.auditId, pendingReceipt,
                ),
                clock,
                settlementDeadlineMs,
              );
              confirmed = coordRes?.confirmed === true;
            } catch {
              confirmed = false;
            }
          }
          if (!confirmed) {
            const recovery: AuditRecoveryPayload = Object.freeze({
              auditId: pendingRecord.auditId,
              attemptId,
              traceId: context.traceId,
              idempotencyKey: context.idempotencyKey,
              executionState: 'not_executed',
              executed: false,
              auditStatus: 'recorded' as const,
              moduleOutcome: 'unknown',
              commitState: config.unitOfWorkFactory != null ? 'not_started' : 'not_applicable',
              moduleErrorCode: null,
              retryable: false,
            });
            recordDiagnostic(config, context, recovery);
            throw new ModuleError(
              'AUDIT_PRE_DISPATCH_FAILED',
              'Pending approval audit gate activation unconfirmed; reconcile approval store',
              { ...auditRecoveryToDetails(recovery), activation_pending_reconcile: true },
              undefined,
              context.traceId,
              false,
            );
          }
        }
      }
      // Only the public audit identifier crosses the pending error boundary.
      const safeRes = createApprovalResult({
        status: 'pending',
        auditId: approvalCorrelationId ?? undefined,
      });
      const pendingError = new ApprovalPendingError(safeRes, moduleId);
      if (approvalCorrelationId !== null) {
        pendingError.details['approval_correlation_id'] = approvalCorrelationId;
      }
      throw pendingError;
    } else if (res.status === 'timeout') {
      await emitGovernedAudit(
        config,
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
      throw new ApprovalTimeoutError(
        createApprovalResult({
          status: 'timeout',
          auditId: approvalCorrelationId ?? undefined,
        }),
        moduleId,
      );
    } else {
      await emitGovernedAudit(
        config,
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
      throw new ApprovalDeniedError(
        createApprovalResult({
          status: 'rejected',
          auditId: approvalCorrelationId ?? undefined,
          reason: publicApprovalText(res.reason, res.approvalId, handler),
        }),
        moduleId,
      );
    }
  }

  async function assertAdmissionActive(): Promise<void> {
    const deadline = context._getGovernedDeadlineMs();
    if (deadline !== null && clock.monotonicMs() >= deadline) {
      context.cancelToken?.cancel('timeout');
    }
    if (!context.cancelToken?.isCancelled) return;

    const error = buildDeadlineRaceError(moduleId, context, 0);
    await emitGovernedAudit(
      config,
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
  params.recordStep?.('approval_verification');

  // Step 8.0 (W4): Acquire reversible pure-memory AdmissionGuard permits (EX-01..04, EX-10).
  const acquiredPermits: AdmissionPermit[] = [];
  context._setGovernedPermits(acquiredPermits);
  const guards = (config.admissionGuards ?? []) as readonly AdmissionGuard[];
  if (guards.length > 0) {
    const dl = context._getGovernedDeadlineMs();
    const remMs = dl !== null ? Math.max(0, dl - clock.monotonicMs()) : null;
    const partitionId = resolvePartitionId(context);
    const view: AdmissionView = Object.freeze({
      partitionId,
      moduleId,
      callerId: context.callerId,
      attemptId,
      generation: handle.generation,
      remainingMs: remMs,
    });
    for (const guard of guards) {
      try {
        const permit = guard.acquire(view);
        if (
          !permit ||
          typeof permit.recordOutcome !== 'function' ||
          typeof permit.releaseCapacity !== 'function'
        ) {
          throw new PolicyEvaluationError(moduleId, 'AdmissionGuard returned malformed permit');
        }
        acquiredPermits.push(permit);
      } catch (guardErr) {
        const errObj =
          guardErr instanceof ModuleError
            ? guardErr
            : new PolicyEvaluationError(moduleId, 'AdmissionGuard failed');
        if (!config.auditDisabled) {
          await emitGovernedAudit(
            config,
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
              errorCode: errObj.code,
              startMs,
              clock,
            }),
            context,
            clock,
            false,
          );
        }
        const abortFacts: PermitOutcomeFacts = Object.freeze({
          dispatched: false,
          executionState: 'not_executed',
          moduleOutcome: 'unknown',
          commitState: 'not_applicable',
          auditStatus: config.auditDisabled ? 'disabled' : 'recorded',
          errorCode: errObj.code,
          timedOut: false,
          cancelled: false,
        });
        for (const p of acquiredPermits) {
          try {
            p.recordOutcome(abortFacts);
          } catch {
            /* isolated */
          }
        }
        for (const p of [...acquiredPermits].reverse()) {
          try {
            p.releaseCapacity();
          } catch {
            /* isolated */
          }
        }
        context._setGovernedPermits([]);
        throw errObj;
      }
    }
  }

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

  if (config.auditDisabled) {
    // audit_status=disabled: zero external audit writes
  } else if (config.auditFailurePolicy === 'fail_closed') {
    const acked = await emitGovernedAudit(config, intentRecord, context, clock, true);
    if (!acked) {
      await emitGovernedAudit(
        config,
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
        commitState: config.unitOfWorkFactory != null ? 'not_started' : 'not_applicable',
        moduleErrorCode: null,
        retryable: false,
      });
      recordDiagnostic(config, context, recovery);
      params.observation?.recordAuditMetadata(recovery);
      throw new AuditReservationError(
        'Pre-dispatch audit reservation failed',
        auditRecoveryToDetails(recovery),
      );
    }
    await assertAdmissionActive();
  } else if (config.auditSink !== null) {
    const acked = await emitGovernedAudit(config, intentRecord, context, clock, true);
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

    const rejectRegistryAdmission = async (cause: unknown, reason: string): Promise<never> => {
      const error = cause instanceof ModuleError && (cause instanceof ModuleDisabledError || credential === null)
        ? cause
        : makeStep8Denied(reason);
      error.details['execution_state'] = 'not_executed';
      error.details['executed'] = false;
      error.details['attempt_id'] = attemptId;
      error.details['trace_id'] = context.traceId;
      await emitGovernedAudit(
        config,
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
          approvalStatus: error instanceof ApprovalDeniedError ? 'rejected' : approvalStatus,
          approvalCorrelationId,
          executionState: 'not_executed',
          outcome: 'error',
          errorCode: error.code,
          startMs,
          clock,
        }),
        context,
        clock,
        false,
      );
      throw error;
    };

    // Register Step 8 admission commit under Registry's atomic check WITHOUT acquiring an
    // execution lease (activeLeases stays strictly 0 until consumeApproval succeeds, per §2.5.B).
    let commitGuard: { release: () => void };
    try {
      commitGuard = registry.beginAdmissionCommit(handle, context.cancelToken);
    } catch (cause) {
      return rejectRegistryAdmission(cause, 'Registration disabled, draining, or generation stale');
    }

    try {
      if (credential !== null && config.approvalHandler !== null) {
        let consumed;
        try {
          const consumePromise = config.approvalHandler.consumeApproval(
            credential,
            binding,
            clock.monotonicMs(),
          );
          const racers: Array<
            Promise<{ kind: 'ok'; res: Awaited<typeof consumePromise> } | { kind: 'abort' }>
          > = [consumePromise.then((res) => ({ kind: 'ok' as const, res }))];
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
              racers.push(
                clock
                  .sleepUntilMs(dlMs, deadlineWait?.signal)
                  .then(() => ({ kind: 'abort' as const })),
              );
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
          await emitGovernedAudit(
            config,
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
          await emitGovernedAudit(
            config,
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
                publicApprovalText(
                  consumed?.approvalCorrelationId,
                  credential,
                  config.approvalHandler,
                ) ?? approvalCorrelationId,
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
        const safeCid = publicApprovalText(
          consumed.approvalCorrelationId,
          credential,
          config.approvalHandler,
        );
        if (safeCid != null) {
          approvalCorrelationId = safeCid;
        }
        if (context.cancelToken?.isCancelled) {
          await emitGovernedAudit(
            config,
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
      } catch (cause) {
        return rejectRegistryAdmission(cause, 'Cancelled or slot changed during approval consumption');
      }
    } finally {
      commitGuard.release();
    }
  });
  params.recordStep?.('dispatch_admission');

  return { approvalStatus, approvalCorrelationId, lease };
}

interface GovernedStreamObservation {
  output: Record<string, unknown> | null;
  auditMetadata?: StreamAuditMetadata | null;
  recordGovernedOutput(output: Record<string, unknown>, valid: boolean | null): void;
  recordGovernedObservers(failed: boolean): void;
  recordAuditMetadata(meta: StreamAuditMetadata): void;
}

function abortPermitsNotDispatched(
  context: Context,
  config: GovernedConfig,
  error: unknown,
): void {
  const permits = context._getGovernedPermits();
  context._setGovernedPermits([]);
  if (permits.length === 0) return;
  const errorCode = error instanceof ModuleError ? error.code : null;
  const facts: PermitOutcomeFacts = Object.freeze({
    dispatched: false,
    executionState: 'not_executed',
    moduleOutcome: 'unknown',
    commitState: config.unitOfWorkFactory != null ? 'not_started' : 'not_applicable',
    auditStatus: config.auditDisabled
      ? 'disabled'
      : error instanceof AuditReservationError
        ? 'reservation_failed'
        : 'recorded',
    errorCode,
    timedOut: error instanceof ModuleTimeoutError,
    cancelled: error instanceof ExecutionCancelledError,
  });
  for (const p of permits) {
    try {
      p.recordOutcome(facts);
    } catch {
      /* isolated */
    }
  }
  for (const p of [...permits].reverse()) {
    try {
      p.releaseCapacity();
    } catch {
      /* isolated */
    }
  }
}

function releasePermitsCapacity(permits: readonly AdmissionPermit[]): void {
  for (const p of [...permits].reverse()) {
    try {
      p.releaseCapacity();
    } catch {
      /* isolated */
    }
  }
}

async function closeResourceLeases(
  leases: readonly ResourceLease[],
  reason: CloseReason = 'completed',
): Promise<void> {
  for (const l of [...leases].reverse()) {
    try {
      await l.close(reason);
    } catch {
      // Isolated: close all remaining leases in reverse order.
    }
  }
}

// Track the first potentially side-effecting operation, even if it never returns.
interface Step9Boundary {
  pendingDrain: Promise<void> | null;
  beginStarted: boolean;
  acquire<T extends ResourceLease | UnitOfWork>(
    start: () => T | Promise<T>,
    late: (value: T) => void | Promise<void>,
  ): Promise<T>;
  started: boolean;
  check(): void;
}

function step9Boundary(
  moduleId: string, context: Context, clock: Clock, deadlineMs: number | null, budgetMs: number,
): Step9Boundary {
  return {
    started: false,
    pendingDrain: null,
    beginStarted: false,
    async acquire<T extends ResourceLease | UnitOfWork>(
      start: () => T | Promise<T>,
      late: (value: T) => void | Promise<void>,
    ): Promise<T> {
      let operation: Promise<T> | undefined;
      const result = await waitForOperation(() => {
        this.started = true;
        operation = Promise.resolve(start());
        return operation;
      }, clock, deadlineMs, context.cancelToken);
      if (result !== undefined) return result;
      // Cancellation can coincide with an already resolved acquisition. Prefer
      // normal settlement then, so the caller sees the real rollback result.
      if (operation) {
        const value = await Promise.race([operation, undefined]).catch(() => undefined);
        if (value !== undefined) return value;
        this.pendingDrain = operation.then(late).catch(() => {
          // A late rejection or rollback failure cannot amend a delivered outcome.
        });
      }
      this.check();
      throw buildDeadlineRaceError(moduleId, context, budgetMs);
    },
    check() {
      const token = context.cancelToken;
      if (deadlineMs !== null && clock.monotonicMs() >= deadlineMs) token?.cancel('timeout');
      if (token?.isCancelled) throw buildDeadlineRaceError(moduleId, context, budgetMs);
    },
  };
}

async function openStep9Resources(params: {
  config: GovernedConfig;
  context: Context;
  moduleId: string;
  attemptId: string;
  generation: number;
  deadlineMs: number | null;
  isStream: boolean;
  boundary: Step9Boundary;
}): Promise<{ opened: ResourceLease[]; uow: UnitOfWork | null; initialCommitState: CommitState }> {
  const { config, context, moduleId, attemptId, generation, deadlineMs, isStream } = params;
  const uowFactory = config.unitOfWorkFactory as UnitOfWorkFactory | null | undefined;
  if (isStream && uowFactory != null) {
    throw new ModuleError(
      'CONFIG_INVALID',
      'UnitOfWorkFactory is not permitted on streaming invocations',
      undefined,
      undefined,
      context.traceId,
      false,
    );
  }
  const partitionId = resolvePartitionId(context);
  const scope: ResourceScope = Object.freeze({
    partitionId,
    moduleId,
    callerId: context.callerId,
    attemptId,
    generation,
    deadlineMs,
    cancelToken: context.cancelToken ?? new CancelToken(),
  });
  const factories = (config.resourceFactories ?? []) as readonly ResourceFactory[];
  const opened: ResourceLease[] = [];
  const injected = new Map<string, unknown>();
  const initialCommitState: CommitState = uowFactory != null ? 'not_started' : 'not_applicable';

  let uow: UnitOfWork | null = null;
  let beginningTransaction = false;
  try {
    for (const factory of factories) {
      params.boundary.check();
      const key = factory.injectKey;
      if (injected.has(key.name)) {
        throw new Error(`Duplicate InjectKey registered: '${key.name}'`);
      }
      const deps = factory.dependsOn ?? [];
      for (const dep of deps) {
        if (!injected.has(dep.name)) {
          throw new Error(`Missing dependency InjectKey '${dep.name}' for '${key.name}'`);
        }
      }
      const roMap = createReadonlyResourceMap(injected, deps);
      const rLease = await params.boundary.acquire(
        () => factory.open(scope, roMap),
        (lease) => { opened.push(lease); },
      );
      opened.push(rLease);
      injected.set(key.name, rLease.value);
      params.boundary.check();
    }
    if (uowFactory != null) {
      beginningTransaction = true;
      params.boundary.check();
      const key = uowFactory.injectKey;
      if (injected.has(key.name)) {
        throw new Error(`Duplicate InjectKey for UnitOfWork: '${key.name}'`);
      }
      const deps = uowFactory.dependsOn ?? [];
      for (const dep of deps) {
        if (!injected.has(dep.name)) {
          throw new Error(
            `Missing dependency InjectKey '${dep.name}' for UnitOfWork '${key.name}'`,
          );
        }
      }
      const roMap = createReadonlyResourceMap(injected, deps);
      uow = await params.boundary.acquire(
        () => {
          // Entering begin can have side effects even if no handle ever arrives.
          params.boundary.beginStarted = true;
          return uowFactory.begin(scope, roMap);
        },
        async (transaction) => {
          await sealTransactionView(transaction);
          await transaction.rollback();
        },
      );
      // Bind ONLY the restricted business view (uow.value), never the UnitOfWork controller.
      injected.set(key.name, uow.value);
    }
  } catch (err) {
    const interrupted = err instanceof ExecutionCancelledError || err instanceof CallBudgetExceededError;
    const reason = err instanceof ModuleTimeoutError ? 'timeout' : interrupted ? 'cancelled' : 'acquisition_failed';
    if (params.boundary.pendingDrain) {
      // Earlier acquisitions can still be in use by the interrupted factory.
      params.boundary.pendingDrain = params.boundary.pendingDrain.then(() => closeResourceLeases(opened, reason));
    } else {
      await closeResourceLeases(opened, reason);
    }
    context._setInjectedResources(new Map());
    if (reason !== 'acquisition_failed') throw err;
    throw new ModuleError(
      beginningTransaction ? 'TRANSACTION_BEGIN_FAILED' : 'RESOURCE_ACQUISITION_FAILED',
      beginningTransaction ? 'UnitOfWork begin failed' : 'ResourceFactory acquisition failed',
      undefined,
      err instanceof Error ? err : undefined,
      context.traceId,
      false,
    );
  }

  context._setInjectedResources(injected);
  return { opened, uow, initialCommitState };
}

/** Seal the injected view synchronously; only return a wait for outstanding borrows. */
function sealTransactionView(uow: UnitOfWork | null): Promise<void> | null {
  const guard = uow?.borrowGuard;
  if (!guard) return null;
  const hasActiveBorrows = guard.activeBorrows !== 0;
  const drained = guard.sealAndWait();
  return hasActiveBorrows ? drained : null;
}

async function settleOutcome(params: {
  config: GovernedConfig;
  redactFn: (
    data: Record<string, unknown>,
    schema?: Record<string, unknown> | null,
  ) => Record<string, unknown>;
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
  uow?: UnitOfWork | null;
  executionDeadlineMs?: number | null;
  executionTimeoutMs?: number;
  initialCommitState?: CommitState;
  recordStep?: (name: string) => void;
}): Promise<{ output: Record<string, unknown> | null; error: Error | null }> {
  const {
    config,
    redactFn,
    moduleId,
    handle,
    snapshot,
    p1Decision,
    p2Decision,
    approvalStatus,
    approvalCorrelationId,
    outputSchema,
    context,
    attemptId,
    startMs,
    clock,
  } = params;
  let executionState = params.executionState;
  let moduleOutcome = params.moduleOutcome;
  let validatedOutput = params.moduleOutput;
  let moduleError = params.moduleError;
  let commitState: CommitState = params.initialCommitState ?? 'not_applicable';
  const uow = params.uow ?? null;
  const hasOutputSchema = outputSchema !== null && typeof outputSchema === 'object';

  // Step 10: Output schema validation (preserving executionState='executed' on failure) + snapshot freeze.
  if (moduleError === null && validatedOutput !== null) {
    if (hasOutputSchema) {
      try {
        validatedOutput = validateAgainstSchema(outputSchema, validatedOutput, 'Output');
      } catch (err) {
        moduleError = err instanceof Error ? err : new Error(String(err));
        moduleOutcome = 'error';
        validatedOutput = null;
      }
    }
    if (moduleError === null && validatedOutput !== null) {
      validatedOutput = deepFreeze(deepClone(validatedOutput));
    }
  }
  if (params.stream?.observation && params.moduleOutput !== null) {
    params.stream.observation.recordGovernedOutput(
      deepClone(params.moduleOutput),
      hasOutputSchema ? moduleError === null : null,
    );
  }

  // Step 10.5 (W4): Runtime-owned exclusive commit / rollback AFTER output validation.
  if (uow !== null) {
    if (moduleError === null) {
      const deadline = params.executionDeadlineMs;
      const expired = deadline != null && clock.monotonicMs() >= deadline;
      if (expired) context.cancelToken?.cancel('timeout');
      if (expired || context.cancelToken?.isCancelled) {
        const interruption = buildDeadlineRaceError(moduleId, context, params.executionTimeoutMs ?? 0);
        moduleError = interruption;
        executionState = 'unknown';
        moduleOutcome = interruption instanceof ExecutionCancelledError ? 'cancelled' : 'error';
        validatedOutput = null;
      }
    }
    if (moduleError === null) {
      let cState: 'committed' | 'rolled_back' | 'unknown' = 'unknown';
      try {
        const cRes = await uow.commit();
        cState = cRes?.state ?? 'unknown';
      } catch {
        cState = 'unknown';
      }
      if (cState === 'committed') {
        commitState = 'committed';
      } else if (cState === 'rolled_back') {
        commitState = 'rolled_back';
        executionState = 'executed';
        moduleOutcome = 'ok';
        validatedOutput = null;
        moduleError = new ModuleError(
          'TRANSACTION_COMMIT_FAILED',
          'UnitOfWork commit confirmed rolled back',
          undefined,
          undefined,
          context.traceId,
          false,
        );
      } else {
        commitState = 'unknown';
        executionState = 'unknown';
        moduleOutcome = 'ok';
        validatedOutput = null;
        moduleError = new ModuleError(
          'TRANSACTION_COMMIT_UNKNOWN',
          'UnitOfWork commit acknowledgement lost; reconcile before retrying',
          undefined,
          undefined,
          context.traceId,
          false,
        );
      }
    } else {
      let rbState: 'rolled_back' | 'unknown' = 'unknown';
      try {
        const rbRes = await uow.rollback();
        rbState = rbRes?.state ?? 'unknown';
      } catch {
        rbState = 'unknown';
      }
      if (rbState === 'rolled_back') {
        commitState = 'rolled_back';
      } else {
        commitState = 'unknown';
        executionState = 'unknown';
        validatedOutput = null;
        moduleError = new ModuleError(
          'TRANSACTION_ROLLBACK_FAILED',
          'UnitOfWork rollback confirmation failed; reconcile transaction state',
          undefined,
          undefined,
          context.traceId,
          false,
        );
      }
    }
  }

  const redactedOut =
    validatedOutput !== null && typeof validatedOutput === 'object'
      ? redactFn(validatedOutput, (outputSchema as Record<string, unknown>) ?? null)
      : null;
  params.recordStep?.('output_validation');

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
    commitState,
    outcome: auditOutcome,
    errorCode: errCode,
    startMs,
    clock,
  });
  const executedBool: boolean | null =
    executionState === 'not_executed' ? false : executionState === 'executed' ? true : null;

  let finalError: Error | null = moduleError;
  const intentFailure = auditIntentFailure(context);
  let auditId: string = outcomeRecord.auditId;
  let auditStatus: import('./audit.js').AuditStatus = 'recorded';
  if (config.auditDisabled) {
    auditStatus = 'disabled';
    if (finalError !== null && !(finalError instanceof ModuleError)) {
      finalError = new ModuleExecuteError(moduleId, finalError.message);
    }
  } else {
    const outcomeAcked = await emitGovernedAudit(config, outcomeRecord, context, clock, false);
    auditId = outcomeAcked ? (intentFailure ?? outcomeRecord.auditId) : outcomeRecord.auditId;
    if (!outcomeAcked || intentFailure !== undefined) {
      if (config.auditFailurePolicy === 'fail_closed') {
        if (executionState === 'not_executed') {
          auditStatus = 'pre_dispatch_outcome_failed';
          const recovery: AuditRecoveryPayload = Object.freeze({
            auditId: outcomeRecord.auditId,
            attemptId,
            traceId: context.traceId,
            idempotencyKey: context.idempotencyKey,
            executionState,
            executed: executedBool,
            auditStatus: 'pre_dispatch_outcome_failed' as const,
            moduleOutcome: 'unknown',
            commitState,
            moduleErrorCode: null,
            retryable: false,
          });
          recordDiagnostic(config, context, recovery);
          finalError = new ModuleError(
            'AUDIT_PRE_DISPATCH_FAILED',
            'Required pre-dispatch outcome audit write failed',
            auditRecoveryToDetails(recovery),
            undefined,
            context.traceId,
            false,
          );
        } else {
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
            commitState,
            moduleErrorCode: errCode,
            retryable: false,
          });
          recordDiagnostic(config, context, recovery);
          const postCommitDetails = auditRecoveryToDetails(recovery);
          if (errCode !== null && errCode !== 'AUDIT_POST_COMMIT_FAILED') {
            postCommitDetails['underlying_error_code'] = errCode;
          }
          finalError = new AuditPostCommitError(
            'Post-dispatch audit outcome recording failed',
            postCommitDetails,
          );
        }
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
          commitState,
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
  }

  captureSettledExecutionState(context, executionState);

  if (auditStatus === 'recorded' && moduleOutcome === 'cancelled') {
    captureAuditDiagnostic(
      context,
      Object.freeze({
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
      }),
    );
  }

  captureSettledExecutionState(context, executionState);
  captureSettledFacts(context, {
    attemptId,
    auditId: auditStatus === 'disabled' ? null : auditId,
    executionState,
    moduleOutcome,
    commitState,
    auditStatus,
    moduleErrorCode: moduleOutcome === 'error' ? errCode : null,
    approvalCorrelationId: approvalCorrelationId ?? null,
  });

  if (params.stream?.observation) {
    const effRetryable =
      executionState !== 'not_executed' ||
      (auditStatus !== 'recorded' && auditStatus !== 'disabled') ||
      (commitState !== 'not_applicable' && commitState !== 'not_started') ||
      errCode === null || !RETRYABLE_CANDIDATE_CODES.includes(errCode)
        ? false
        : finalError instanceof ModuleError && typeof finalError.retryable === 'boolean'
          ? finalError.retryable
          : undefined;
    params.stream.observation.recordAuditMetadata({
      executionState,
      executed: executedBool,
      auditStatus,
      auditId: auditStatus === 'disabled' ? null : auditId,
      attemptId,
      traceId: context.traceId,
      idempotencyKey: context.idempotencyKey,
      moduleOutcome,
      commitState,
      moduleErrorCode: errCode,
      ...(effRetryable !== undefined ? { retryable: effRetryable } : {}),
    });
  }

  // Step 11.1b (W4): Record settled outcome facts once on Step 8 AdmissionPermits
  // and notify read-only OutcomeObservers (isolating observer exceptions — EX-08).
  const permits = context._getGovernedPermits();
  if (permits.length > 0) {
    const settledFacts: PermitOutcomeFacts = Object.freeze({
      dispatched: executionState !== 'not_executed',
      executionState,
      moduleOutcome,
      commitState,
      auditStatus,
      errorCode:
        finalError instanceof ModuleError
          ? finalError.code
          : finalError !== null
            ? 'MODULE_EXECUTE_ERROR'
            : null,
      timedOut: moduleError instanceof ModuleTimeoutError,
      cancelled: moduleOutcome === 'cancelled',
    });
    for (const p of permits) {
      try {
        p.recordOutcome(settledFacts);
      } catch {
        /* isolated */
      }
    }
  }
  const observers = (config.outcomeObservers ?? []) as readonly OutcomeObserver[];
  let observerFailed = false;
  if (observers.length > 0) {
    const obsErrCode =
      finalError instanceof ModuleError
        ? finalError.code
        : finalError !== null
          ? 'MODULE_EXECUTE_ERROR'
          : null;
    const rawObsMsg =
      finalError instanceof Error
        ? finalError.message
        : finalError !== null
          ? String(finalError)
          : null;
    const redactedSnap = {
      attemptId,
      traceId: context.traceId,
      moduleId,
      callerId: context.callerId,
      executionState,
      moduleOutcome,
      commitState,
      auditStatus,
      errorCode: obsErrCode,
      errorMessage: sanitizeErrorMessage(obsErrCode, rawObsMsg),
      durationMs: context.executionDurationMs,
      redactedInputs: deepClone(snapshot.redactedInputs),
      redactedOutput: redactedOut === null ? null : deepClone(redactedOut),
    };
    for (const obs of observers) {
      try {
        obs.observe(deepClone(redactedSnap));
      } catch {
        observerFailed = true;
      }
    }
  }

  context.redactedInputs = deepClone(snapshot.redactedInputs);
  context.redactedOutput = redactedOut === null ? null : deepClone(redactedOut);
  if (finalError !== null) {
    const error = propagateError(finalError, moduleId, context);
    params.recordStep?.('audit_outcome');
    return { output: null, error };
  }

  if (params.stream && params.moduleOutput === null) {
    return { output: null, error: null };
  }
  params.stream?.observation?.recordGovernedObservers(observerFailed);
  params.recordStep?.('audit_outcome');
  return { output: validatedOutput, error: null };
}

export async function runGovernedCall(params: {
  registry: Registry;
  config: GovernedConfig;
  redactFn: (
    data: Record<string, unknown>,
    schema?: Record<string, unknown> | null,
  ) => Record<string, unknown>;
  moduleId: string;
  inputs: Record<string, unknown> | null | undefined;
  context: Context;
  versionHint?: string | null;
  defaultTimeoutMs?: number;
  globalTimeoutMs?: number;
  maxCallDepth?: number;
  maxModuleRepeat?: number;
  declaration?: BoundDeclaration;
  trace?: PipelineTrace;
}): Promise<Record<string, unknown>> {
  const { registry, config, redactFn, moduleId, inputs, context, versionHint, trace } = params;
  const clock: Clock = context.clock ?? config.clock ?? new SystemClock();
  const startMs = clock.monotonicMs();
  let lastStepMs = startMs;
  const recordStep = trace
    ? (name: string): void => {
        const nowMs = clock.monotonicMs();
        trace.steps.push({
          name,
          durationMs: Math.max(0, nowMs - lastStepMs),
          result: { action: 'continue' },
          skipped: false,
          decisionPoint: false,
        });
        lastStepMs = nowMs;
      }
    : undefined;
  const attemptId = `att-${uuidV4().replace(/-/g, '').slice(0, 16)}`;

  const derivedToken = new CancelToken(context.cancelToken);
  const execCtx = applyGlobalTimeout(
    context._governedChild(moduleId, derivedToken),
    clock,
    params.globalTimeoutMs ?? 0,
  );
  claimAuditCapture(context, execCtx);
  let budget: ReturnType<typeof reserveGovernedBudget>;
  try {
    budget = reserveGovernedBudget(execCtx, moduleId);
  } catch (budgetErr) {
    if (!config.auditDisabled) {
      await emitGovernedAudit(
        config,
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
    }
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
        recordStep,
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
        recordStep,
      });
    } catch (err) {
      abortPermitsNotDispatched(execCtx, config, err);
      budget?.release();
      throw err;
    }

    const { mod, handle, snapshot, p1Decision, p2Decision } = steps1To6;
    const { approvalStatus, approvalCorrelationId, lease } = steps7And8;
    const step8Permits = [...execCtx._getGovernedPermits()];
    let openedResources: ResourceLease[] = [];
    let uow: UnitOfWork | null = null;
    let initialCommitState: CommitState =
      config.unitOfWorkFactory != null ? 'not_started' : 'not_applicable';
    // 0.35 W1/W2 contract: once dispatched, top-level retryable MUST be false
    // even when annotations.idempotent === true.
    const retryable = false;

    let executionState: ExecutionState = 'not_executed';
    let moduleOutcome: ModuleOutcome = 'unknown';
    let moduleOutput: Record<string, unknown> | null = null;
    let moduleError: Error | null = null;
    let bodySettled = true;
    let bodyCompletion: Promise<void> | null = null;
    let pendingDrain: Promise<unknown> | null = null;
    let finishBudget: (() => void) | null = null;

    try {
      const { deadlineMs, budgetMs } = executionDeadline(execCtx, clock, timeoutMs);
      const boundary = step9Boundary(moduleId, execCtx, clock, deadlineMs, budgetMs);
      try {
        boundary.check();
        // Start the budget before Step 9 can open resources or begin a transaction.
        finishBudget = budget?.commit() ?? null;
        const res = await openStep9Resources({
          config,
          context: execCtx,
          moduleId,
          attemptId,
          generation: handle.generation,
          deadlineMs,
          isStream: false,
          boundary,
        });
        openedResources = res.opened;
        uow = res.uow;
        initialCommitState = res.initialCommitState;
        boundary.check();
      } catch (resErr) {
        budget?.release();
        pendingDrain = boundary.pendingDrain;
        if (boundary.beginStarted && uow === null) initialCommitState = 'unknown';
        const errObj = resErr instanceof Error ? resErr : new Error(String(resErr));
        moduleError = errObj;
        executionState = boundary.started ? 'unknown' : 'not_executed';
        moduleOutcome = errObj instanceof ExecutionCancelledError ? 'cancelled' : 'unknown';
      }

      if (moduleError === null) {
        const execStartMs = clock.monotonicMs();
        // Step 9: Tracked execution boundary — transitions out of not_executed before invocation.
        executionState = 'unknown';
        try {
          const executeFn = mod['execute'] as (
            args: Record<string, unknown>,
            ctx: Context,
          ) => Record<string, unknown> | Promise<Record<string, unknown>>;
          const execPromise = Promise.resolve(
            executeFn.call(mod, deepClone(snapshot.inputs), execCtx),
          );
          bodySettled = false;
          const markBodySettled = (): void => {
            bodySettled = true;
          };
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
              clock
                .sleepUntilMs(deadlineMs, deadlineWait.signal)
                .then(() => ({ kind: 'timeout' as const })),
            ]).finally(() => deadlineWait.abort());
            if (raceResult.kind === 'timeout' && !settled) {
              execCtx.cancelToken?.cancel('timeout');
              throw buildDeadlineRaceError(moduleId, execCtx, budgetMs, retryable);
            }
            if (raceResult.kind === 'ok')
              moduleOutput = normalizeUnaryOutput(moduleId, raceResult.value);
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
          setGovernedDuration(execCtx, Math.max(0, clock.monotonicMs() - execStartMs));
        }
        recordStep?.('execute');
      }
      finishBudget?.();
      finishBudget = null;

      let borrowDrain = sealTransactionView(uow);
      if (borrowDrain !== null && bodySettled) {
        const drained = borrowDrain.then(() => true);
        if (await waitForOperation(() => drained, clock, deadlineMs, derivedToken)) {
          borrowDrain = null;
        } else if (moduleError === null) {
          if (deadlineMs !== null && clock.monotonicMs() >= deadlineMs) derivedToken.cancel('timeout');
          moduleError = buildDeadlineRaceError(moduleId, execCtx, budgetMs, retryable);
          moduleOutcome = moduleError instanceof ExecutionCancelledError ? 'cancelled' : 'error';
          moduleOutput = null;
        }
      }
      if (!bodySettled || borrowDrain !== null) {
        pendingDrain = Promise.all([bodyCompletion, borrowDrain]);
      }
      const deferUow = pendingDrain !== null && uow !== null;
      const settleUow = deferUow ? null : uow;
      const settleInitialCommitState: CommitState = deferUow ? 'unknown' : initialCommitState;

      const settled = await settleOutcome({
        config,
        redactFn,
        moduleId,
        handle,
        snapshot,
        p1Decision,
        p2Decision,
        approvalStatus,
        approvalCorrelationId,
        executionState: deferUow ? 'unknown' : executionState,
        moduleOutcome,
        moduleOutput,
        moduleError,
        outputSchema: mod['outputSchema'] ?? mod['output_schema'],
        context: execCtx,
        attemptId,
        startMs,
        clock,
        uow: settleUow,
        executionDeadlineMs: deadlineMs,
        executionTimeoutMs: budgetMs,
        initialCommitState: settleInitialCommitState,
        recordStep,
      });
      if (settled.error !== null) {
        if (settled.error instanceof ModuleTimeoutError || settled.error instanceof ExecutionCancelledError) {
          moduleError = settled.error;
        }
        throw settled.error;
      }
      if (trace) {
        trace.totalDurationMs = Math.max(0, clock.monotonicMs() - startMs);
        trace.success = true;
      }
      return settled.output!;
    } finally {
      finishBudget?.();
      const closeReason: CloseReason =
        moduleError instanceof ModuleTimeoutError
          ? 'timeout'
          : moduleError instanceof ExecutionCancelledError
            ? 'cancelled'
            : moduleError !== null
              ? 'error'
              : 'completed';
      if (pendingDrain !== null) {
        const uowToRollback = uow;
        const deferred = pendingDrain.then(async () => {
          if (uowToRollback !== null) {
            try {
              await uowToRollback.rollback();
            } catch {
              // isolated
            }
          }
          try {
            await closeResourceLeases(openedResources, closeReason);
          } finally {
            execCtx._setInjectedResources(new Map());
            releasePermitsCapacity(step8Permits);
            lease.release();
          }
        });
        trackExecution(derivedToken, deferred);
      } else {
        try {
          await closeResourceLeases(openedResources, closeReason);
        } finally {
          execCtx._setInjectedResources(new Map());
          releasePermitsCapacity(step8Permits);
          lease.release();
        }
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
  redactFn: (
    data: Record<string, unknown>,
    schema?: Record<string, unknown> | null,
  ) => Record<string, unknown>;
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
    context._governedChild(moduleId, derivedToken),
    clock,
    params.globalTimeoutMs ?? 0,
  );
  const checks: PreflightCheckResult[] = [{ check: 'module_id', passed: true }];
  let preAdmissionGranted = false;

  try {
    const { mod, mergedAnn, snapshot, p1Decision, p2Decision } = await admitSteps1To6({
      registry,
      config: { ...config, auditDisabled: true },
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
        const warnings = await preflightFn.call(
          mod,
          deepClone(snapshot.inputs),
          execCtx._forPreflightHook(),
        );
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
        const previewRes = (await previewFn.call(
          mod,
          deepClone(snapshot.inputs),
          execCtx._forPreflightHook(),
        )) as PreviewResult | null | undefined;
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
  redactFn: (
    data: Record<string, unknown>,
    schema?: Record<string, unknown> | null,
  ) => Record<string, unknown>;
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
  const { registry, config, redactFn, moduleId, inputs, context, versionHint } = params;
  const clock: Clock = context.clock ?? config.clock ?? new SystemClock();
  const startMs = clock.monotonicMs();
  const attemptId = `att-${uuidV4().replace(/-/g, '').slice(0, 16)}`;
  const derivedToken = new CancelToken(context.cancelToken);
  const execCtx = applyGlobalTimeout(
    context._governedChild(moduleId, derivedToken),
    clock,
    params.globalTimeoutMs ?? 0,
  );
  const streamCapture = params.observation
    ? ensureClaimAuditCapture(context, execCtx)
    : claimAuditCapture(context, execCtx);
  // WR-08: Reject UnitOfWorkFactory on streaming invocations BEFORE Step 1-8 side effects.
  if (config.unitOfWorkFactory != null) {
    derivedToken.dispose();
    throw new ModuleError(
      'CONFIG_INVALID',
      'UnitOfWorkFactory is not permitted on streaming invocations',
      undefined,
      undefined,
      execCtx.traceId,
      false,
    );
  }

  let budget: ReturnType<typeof reserveGovernedBudget>;
  try {
    budget = reserveGovernedBudget(execCtx, moduleId);
  } catch (budgetErr) {
    if (!config.auditDisabled) {
      await emitGovernedAudit(
        config,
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
    }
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
      if (params.observation && params.observation.auditMetadata === null) {
        const facts = streamCapture?.settledFacts() ?? null;
        const diag = streamCapture?.diagnostic() ?? null;
        const auditStatus: import('./audit.js').AuditStatus = config.auditDisabled
          ? 'disabled'
          : (facts?.auditStatus ??
            diag?.auditStatus ??
            (config.auditFailurePolicy === 'fail_open'
              ? 'dropped_fail_open'
              : 'pre_dispatch_outcome_failed'));
        const auditId =
          auditStatus === 'disabled' ? null : (facts?.auditId ?? diag?.auditId ?? null);
        params.observation.recordAuditMetadata({
          executionState: facts?.executionState ?? 'not_executed',
          executed: (facts?.executionState ?? 'not_executed') === 'not_executed' ? false : null,
          auditStatus,
          auditId,
          attemptId: facts?.attemptId ?? attemptId,
          traceId: execCtx.traceId,
          idempotencyKey: execCtx.idempotencyKey,
          moduleOutcome: facts?.moduleOutcome ?? 'unknown',
          commitState:
            facts?.commitState ??
            (config.unitOfWorkFactory != null ? 'not_started' : 'not_applicable'),
          moduleErrorCode: facts?.moduleErrorCode ?? null,
          retryable:
            err instanceof ModuleError && typeof err.retryable === 'boolean'
              ? err.retryable
              : false,
        });
      }
      abortPermitsNotDispatched(execCtx, config, err);
      budget?.release();
      throw err;
    }

    const { mod, handle, snapshot, p1Decision, p2Decision } = steps1To6;
    const { approvalStatus, approvalCorrelationId, lease } = steps7And8;
    const step8Permits = [...execCtx._getGovernedPermits()];
    let openedResources: ResourceLease[] = [];

    let executionState: ExecutionState = 'unknown';
    // 0.35 W1/W2 contract: once dispatched, top-level retryable MUST be false
    // even when annotations.idempotent === true.
    const retryable = false;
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
    let moduleStarted = false;

    const { deadlineMs, budgetMs } = executionDeadline(execCtx, clock, timeoutMs);
    try {
      const boundary = step9Boundary(moduleId, execCtx, clock, deadlineMs, budgetMs);
      try {
        boundary.check();
        finishBudget = budget?.commit() ?? null;
        const res = await openStep9Resources({
          config,
          context: execCtx,
          moduleId,
          attemptId,
          generation: handle.generation,
          deadlineMs,
          isStream: true,
          boundary,
        });
        openedResources = res.opened;
        boundary.check();
      } catch (resErr) {
        budget?.release();
        pendingReturnCleanup = boundary.pendingDrain;
        moduleError = resErr instanceof Error ? resErr : new Error(String(resErr));
        executionState = boundary.started ? 'unknown' : 'not_executed';
        moduleOutcome = moduleError instanceof ExecutionCancelledError ? 'cancelled' : 'unknown';
        finishedNormally = true;
      }
      if (moduleError === null) {
        execStartMs = clock.monotonicMs();
        moduleStarted = true;
        const validateStreamChunk = compileStreamChunkValidator(
          mod['outputSchema'] ?? mod['output_schema'],
        );
        try {
          if (isNativeStream) {
            const gen = (
              streamFn as (
                args: Record<string, unknown>,
                ctx: Context,
              ) => AsyncIterable<Record<string, unknown>>
            ).call(mod, deepClone(snapshot.inputs), execCtx);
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
                  pendingNextPromise = nextPromise.then(
                    () => {},
                    () => {},
                  );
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
                const racers: Array<
                  Promise<
                    | { kind: 'ok'; result: IteratorResult<Record<string, unknown>> }
                    | { kind: 'timeout' }
                    | { kind: 'cancelled' }
                  >
                > = [nextRacer, cancelled];
                let raced;
                try {
                  if (deadlineMs !== null) {
                    racers.push(
                      clock
                        .sleepUntilMs(deadlineMs, deadlineWait?.signal)
                        .then(() => ({ kind: 'timeout' as const })),
                    );
                  }
                  raced = await Promise.race(racers);
                } finally {
                  deadlineWait?.abort();
                  derivedToken.signal.removeEventListener('abort', onAbort);
                }
                if (raced.kind !== 'ok' && !gotNext) {
                  nextRacer.catch(() => {});
                  pullTimedOutOrCancelled = true;
                  pendingNextPromise = nextPromise.then(
                    () => {},
                    () => {},
                  );
                  if (raced.kind === 'timeout' && !derivedToken.isCancelled)
                    derivedToken.cancel('timeout');
                  throw buildDeadlineRaceError(moduleId, execCtx, budgetMs, retryable);
                }
                const iterResult =
                  raced.kind === 'ok' ? raced.result : { done: true, value: undefined };
                if (iterResult.done) break;
                const chunk = normalizeModuleObject(iterResult.value);
                derivedToken.check();
                if (chunk === null) {
                  const value = iterResult.value;
                  const type =
                    value === null
                      ? 'null'
                      : Array.isArray(value)
                        ? 'array'
                        : typeof value === 'boolean'
                          ? 'bool'
                          : typeof value;
                  throw new InvalidInputError(
                    `Streaming chunk at index ${chunkIndex} is not a JSON object`,
                    {
                      details: {
                        code: 'STREAM_CHUNK_NOT_OBJECT',
                        chunk_index: chunkIndex,
                        actual_type: type,
                      },
                    },
                  );
                }
                try {
                  validateStreamChunk?.(chunk);
                } catch (valErr) {
                  deepMergeChunk(accumulated, chunk, 0, params.mergeDepthCap);
                  params.observation?.recordGovernedOutput(deepClone(accumulated), false);
                  throw valErr;
                }
                deepMergeChunk(accumulated, chunk, 0, params.mergeDepthCap);
                chunkIndex += 1;
                yield deepClone(chunk);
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
                    moduleError =
                      closeErr instanceof Error ? closeErr : new Error(String(closeErr));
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
            const execPromise = Promise.resolve(
              executeFn.call(mod, deepClone(snapshot.inputs), execCtx),
            );
            if (derivedToken.isCancelled) {
              pendingReturnCleanup = execPromise.then(
                () => {},
                () => {},
              );
              throw buildDeadlineRaceError(moduleId, execCtx, budgetMs, retryable);
            }
            const execution = execPromise.then((value) => ({ kind: 'ok' as const, value }));
            let onAbort!: () => void;
            const cancelled = new Promise<{ kind: 'cancelled' }>((resolve) => {
              onAbort = () => resolve({ kind: 'cancelled' });
              derivedToken.signal.addEventListener('abort', onAbort, { once: true });
            });
            const deadlineWait = deadlineMs === null ? null : new AbortController();
            const racers: Array<
              Promise<
                | { kind: 'ok'; value: Record<string, unknown> }
                | { kind: 'timeout' }
                | { kind: 'cancelled' }
              >
            > = [execution, cancelled];
            let raced;
            try {
              if (deadlineMs !== null) {
                racers.push(
                  clock
                    .sleepUntilMs(deadlineMs, deadlineWait?.signal)
                    .then(() => ({ kind: 'timeout' as const })),
                );
              }
              raced = await Promise.race(racers);
            } finally {
              deadlineWait?.abort();
              derivedToken.signal.removeEventListener('abort', onAbort);
            }
            if (raced.kind !== 'ok') {
              // Keep the generation lease until the original execution settles.
              execution.catch(() => {});
              pendingReturnCleanup = execPromise.then(
                () => {},
                () => {},
              );
              if (raced.kind === 'timeout' && !derivedToken.isCancelled)
                derivedToken.cancel('timeout');
              throw buildDeadlineRaceError(moduleId, execCtx, budgetMs, retryable);
            }
            deepMergeChunk(
              accumulated,
              normalizeUnaryOutput(moduleId, raced.value),
              0,
              params.mergeDepthCap,
            );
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
      if (moduleStarted) {
        setGovernedDuration(execCtx, Math.max(0, clock.monotonicMs() - execStartMs));
      }
      const consumerClosed = !finishedNormally && moduleOutcome === 'unknown';
      if (consumerClosed) {
        if (!derivedToken.isCancelled) derivedToken.cancel('caller_cancelled');
        moduleError = buildDeadlineRaceError(moduleId, execCtx, budgetMs);
        moduleOutcome = moduleError instanceof ExecutionCancelledError ? 'cancelled' : 'error';
        executionState = 'unknown';
      }
      // Settle outcome audit strictly BEFORE stream completion and lease release (with outputSchema validation & redaction!).
      const settled = await settleOutcome({
        config,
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
      settledError = consumerClosed && settled.error instanceof ExecutionCancelledError
        ? null
        : settled.error;
      if (!isNativeStream) fallbackOutput = settled.output;
      const closeReason: CloseReason =
        moduleError instanceof ModuleTimeoutError
          ? 'timeout'
          : moduleError instanceof ExecutionCancelledError
            ? 'cancelled'
            : moduleError !== null
              ? 'error'
              : 'completed';
      if (pendingReturnCleanup !== null) {
        const deferred = pendingReturnCleanup.finally(async () => {
          try {
            await closeResourceLeases(openedResources, closeReason);
          } finally {
            execCtx._setInjectedResources(new Map());
            releasePermitsCapacity(step8Permits);
            lease.release();
          }
        });
        trackExecution(derivedToken, deferred);
      } else {
        try {
          await closeResourceLeases(openedResources, closeReason);
        } finally {
          execCtx._setInjectedResources(new Map());
          releasePermitsCapacity(step8Permits);
          lease.release();
        }
      }
      if (settledError !== null) {
        if (!isNativeStream && params.observation) params.observation.output = null;
        // biome-ignore lint/correctness/noUnsafeFinally: early consumer return() must surface the settled audit failure.
        throw settledError;
      }
    }
    if (fallbackOutput !== null) yield fallbackOutput;
  } finally {
    finishCall(execCtx);
    derivedToken.dispose();
  }
}
