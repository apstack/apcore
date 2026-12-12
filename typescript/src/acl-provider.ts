import type { Context } from './context.js';

export interface AccessDecision {
  /** Authorization — unchanged semantics from today's boolean. */
  readonly access: 'allow' | 'deny';
  /** Whether **this call** must be put to a human before it runs (§6.1.6). */
  readonly approvalRequired: boolean;
  /** Index of the rule that decided, or `null` when none matched. */
  readonly matchedRuleIndex: number | null;
  /** Which branch of §6.3 produced the decision. */
  readonly reason: string;
}

/** Authorization proved for discovery without evaluating invocation arguments. */
export interface VisibilityDecision {
  readonly visible: boolean;
  readonly approvalRequired: boolean;
  readonly approvalConditional: boolean;
}

export interface AccessCheckOptions {
  /**
   * The §6.1.8 governance projection of the call's arguments — key set and
   * JSON types, never a value. Read by the built-in `arguments` condition
   * (§6.1.7). The pipeline computes it at Step 3 and passes it here at Step 4.
   */
  readonly arguments?: GovernanceProjection | null;
}

export interface AclProvider {
  checkAccess(
    callerId: string | null,
    targetId: string,
    context?: Context | null,
    options?: AccessCheckOptions | null,
  ): AccessDecision;
  asyncCheckAccess?(
    callerId: string | null,
    targetId: string,
    context?: Context | null,
    options?: AccessCheckOptions | null,
  ): Promise<AccessDecision>;
  evaluateVisibility?(
    callerId: string | null,
    targetId: string,
    context?: Context | null,
  ): VisibilityDecision;
  asyncCheck?(callerId: string | null, targetId: string, context?: Context | null): Promise<boolean>;
  check?(callerId: string | null, targetId: string, context?: Context | null): boolean;
}

export interface GovernanceProjection {
  /** The argument key set, in the order the arguments object presented them. */
  readonly keys: readonly string[];
  /** Each key's JSON type name — never its value. */
  readonly types: Readonly<Record<string, string>>;
}

/**
 * `_approval_token` is a protocol-level key (PROTOCOL_SPEC §7.4), not caller
 * input, so it is excluded from the projection for the same reason §7.9.6
 * rule 5 strips it before policy resolution: a retry carrying the token must
 * present the same argument shape to governance as the original call did.
 */
const APPROVAL_TOKEN_KEY = '_approval_token';

/** JSON type name for a projected argument — mirrors `aclTypeName` in acl.ts. */
function jsonTypeName(value: unknown): string {
  if (value === null) return 'null';
  if (Array.isArray(value)) return 'array';
  return typeof value;
}

/**
 * Build the §6.1.8 governance projection of a call's arguments.
 *
 * Computed during module lookup (Step 3) and handed to the ACL check
 * (Step 4); the ordering is normative in §6.1.8 rule 1 rather than an
 * implementation detail that happens to hold.
 */
export function buildGovernanceProjection(
  args: Record<string, unknown> | null | undefined,
): GovernanceProjection {
  const keys: string[] = [];
  const types: Record<string, string> = {};
  for (const [key, value] of Object.entries(args ?? {})) {
    if (key === APPROVAL_TOKEN_KEY) continue;
    keys.push(key);
    types[key] = jsonTypeName(value);
  }
  return Object.freeze({ keys: Object.freeze(keys), types: Object.freeze(types) });
}
