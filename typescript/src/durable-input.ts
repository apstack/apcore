/** Prepare a fresh governed call from a host-owned input request. */
import { ErrorCodes, InvalidInputError, ModuleError } from './errors.js';
import { isTrustedIdentity, type Identity } from './identity.js';
import { snapshotJsonObject, type PolicyEvaluationRequest } from './policy-evaluation.js';

const REQUEST_ID = /^[a-f0-9]{32}$/;
const RECORD_FIELDS = ['request_id', 'expires_at_ms', 'module_id', 'module_version', 'caller_id', 'owner', 'arguments'];
const OWNER_FIELDS = ['issuer', 'type', 'id'];
const RESERVED_ARGUMENTS = ['input_request_id', 'answer', '_approval_token'];

/** A request for additional input, persisted by the host before reporting it. */
export class InputRequiredError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE = false;

  constructor(requestId: string, expiresAtMs: number) {
    if (!validRequestId(requestId) || !validClock(expiresAtMs) || expiresAtMs === 0) {
      throw new InvalidInputError('Invalid input request metadata');
    }
    super(ErrorCodes.INPUT_REQUIRED, 'Additional input is required',
      Object.freeze({ request_id: requestId, expires_at_ms: expiresAtMs }));
    this.name = 'InputRequiredError';
  }
}

/** A detached argument snapshot and its final post-validation policy guard. */
export interface InputResume {
  readonly moduleId: string;
  /** Each access returns a separate copy for a fresh invocation. */
  readonly arguments: Record<string, unknown>;
  matches(request: PolicyEvaluationRequest, nowMs: number): boolean;
}

function validRequestId(value: unknown): value is string {
  return typeof value === 'string' && value.length === 32 && REQUEST_ID.test(value);
}

function validClock(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function hasText(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function hasExactly(record: Record<string, unknown>, keys: readonly string[]): boolean {
  return Object.keys(record).length === keys.length && keys.every((key) => Object.hasOwn(record, key));
}

function matchesOwner(identity: Identity | null, owner: Record<string, unknown>): boolean {
  return isTrustedIdentity(identity) && identity.onBehalfOf === undefined &&
    identity.issuer === owner['issuer'] && identity.type === owner['type'] && identity.id === owner['id'];
}

function unavailable(): ModuleError {
  return new ModuleError(ErrorCodes.INPUT_RESUME_UNAVAILABLE, 'The input request is unavailable',
    undefined, undefined, undefined, false);
}

function parseRecord(value: unknown) {
  let record: Record<string, unknown>;
  try {
    record = snapshotJsonObject(value).arguments;
  } catch {
    throw unavailable();
  }
  const {
    request_id: requestId, expires_at_ms: expiresAtMs, module_id: moduleId,
    module_version: moduleVersion, caller_id: callerId, owner, arguments: businessArgs,
  } = record;
  if (!hasExactly(record, RECORD_FIELDS) || !validRequestId(requestId) || !validClock(expiresAtMs) || expiresAtMs === 0 ||
    !hasText(moduleId) || !hasText(moduleVersion) || (callerId !== null && !hasText(callerId)) ||
    !isRecord(owner) || !hasExactly(owner, OWNER_FIELDS) || !OWNER_FIELDS.every((key) => hasText(owner[key])) ||
    !isRecord(businessArgs) || RESERVED_ARGUMENTS.some((key) => Object.hasOwn(businessArgs, key))) {
    throw unavailable();
  }
  return { requestId, expiresAtMs, moduleId, moduleVersion, callerId, owner, businessArgs };
}

/** Bind a submitted answer to current authentication and a fresh Core invocation. */
export function prepareInputResume(
  record: unknown,
  answer: unknown,
  identity: Identity | null,
  callerId: string | null,
  nowMs: number,
): InputResume {
  if (!validClock(nowMs)) throw new InvalidInputError('Invalid input resume clock');
  let submittedAnswer: unknown;
  try {
    submittedAnswer = snapshotJsonObject({ answer }).arguments['answer'];
  } catch {
    throw new InvalidInputError('The submitted answer is not a canonical JSON value');
  }
  const { requestId, expiresAtMs, moduleId, moduleVersion, callerId: expectedCaller, owner, businessArgs } = parseRecord(record);
  if (nowMs >= expiresAtMs || callerId !== expectedCaller || !matchesOwner(identity, owner)) throw unavailable();

  const snapshot = snapshotJsonObject({ ...businessArgs, input_request_id: requestId, answer: submittedAnswer });
  const canonical = snapshot.canonical.join('');
  const argumentsSnapshot = snapshot.arguments;
  const resume: InputResume = {
    moduleId,
    get arguments() { return structuredClone(argumentsSnapshot); },
    matches(request: PolicyEvaluationRequest, nowMs: number): boolean {
      if (!validClock(nowMs) || nowMs >= expiresAtMs) return false;
      try {
        return request.moduleId === moduleId && request.moduleVersion === moduleVersion &&
          request.callerId === expectedCaller && matchesOwner(request.identity, owner) && !request.signal.aborted &&
          snapshotJsonObject(request.arguments).canonical.join('') === canonical;
      } catch {
        return false;
      }
    },
  };
  Object.defineProperty(resume, 'arguments', { enumerable: false });
  return Object.freeze(resume);
}
