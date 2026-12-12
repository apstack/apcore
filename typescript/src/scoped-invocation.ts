import type { Context } from './context.js';
import { ACLDeniedError } from './errors.js';
import { hasScopeCeiling } from './identity.js';

class LegacyScopedIdentityError extends ACLDeniedError {}

/** A scoped identity requires a governed Executor with an explicit Authorizer. */
export function rejectLegacyScopedIdentity(context: Context, moduleId: string): void {
  if (hasScopeCeiling(context.identity)) throw new LegacyScopedIdentityError(context.callerId, moduleId);
}

/** An admission failure is terminal and cannot become recovered output. */
export function isScopedAdmissionError(error: unknown): boolean {
  return error instanceof LegacyScopedIdentityError;
}
