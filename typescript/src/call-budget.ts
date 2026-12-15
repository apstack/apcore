import { CallBudgetExceededError, InvalidInputError, ModuleError } from './errors.js';
import type { Context } from './context.js';

export interface CallBudgetOptions {
  readonly maxCalls?: number;
  readonly maxCost?: number;
  readonly estimatedCosts?: Readonly<Record<string, number>>;
}

export interface CallBudgetSnapshot {
  readonly callsUsed: number;
  readonly callsReserved: number;
  readonly costUsed: number;
}

interface Ledger {
  readonly maxCalls: number;
  readonly maxCost: bigint | null;
  readonly estimates: ReadonlyMap<string, bigint>;
  callsUsed: number;
  callsReserved: number;
  costUsed: bigint;
}

const MAX_SAFE_COST = BigInt(Number.MAX_SAFE_INTEGER);
const ledgers = new WeakMap<CallBudget, Ledger>();

function amount(value: number, label: string): number {
  if (!Number.isSafeInteger(value) || value < 0) {
    throw new InvalidInputError(`${label} must be a non-negative safe integer`);
  }
  return value;
}

/** In-process shared limits for all invocations in a call tree. */
export class CallBudget {
  constructor(options: CallBudgetOptions = {}) {
    const estimates = new Map(Object.entries(options.estimatedCosts ?? {}).map(([id, estimate]) =>
      [id, BigInt(amount(estimate, `Estimated cost for '${id}'`))] as const));
    ledgers.set(this, {
      maxCalls: options.maxCalls === undefined ? Number.MAX_SAFE_INTEGER : amount(options.maxCalls, 'Maximum calls'),
      maxCost: options.maxCost === undefined ? null : BigInt(amount(options.maxCost, 'Maximum cost')),
      estimates, callsUsed: 0, callsReserved: 0, costUsed: 0n,
    });
  }

  /** Report usage. An overrun beyond the numeric range is clamped in this view. */
  snapshot(): CallBudgetSnapshot {
    const { callsUsed, callsReserved, costUsed } = ledgers.get(this)!;
    return Object.freeze({ callsUsed, callsReserved, costUsed: Number(costUsed > MAX_SAFE_COST ? MAX_SAFE_COST : costUsed) });
  }
}

class BudgetPipelineError extends ModuleError {
  static override readonly DEFAULT_RETRYABLE = false;

  constructor() {
    super('PIPELINE_CONFIGURATION_ERROR', 'A budgeted call requires an active reservation before dispatch');
  }
}

interface Attempt {
  readonly ledger: Ledger;
  readonly estimate: bigint;
  state: 'reserved' | 'running' | 'settled' | 'released';
  removeCancelListener?: () => void;
  actualRecorded?: boolean;
}

const budgets = new WeakMap<Context<unknown>, CallBudget>();
const scopes = new WeakMap<Context<unknown>, Attempt>();

/** @internal Set a budget on a derived context. */
export function attachBudget(context: Context<unknown>, budget: CallBudget | null): void {
  if (budget !== null && !ledgers.has(budget)) throw new InvalidInputError('Budget must be a CallBudget');
  if (budget === null) budgets.delete(context);
  else budgets.set(context, budget);
  scopes.delete(context);
}

/** @internal Copy the budget to a runtime derivation, sharing settlement only within the same invocation. */
export function inheritBudget(source: Context<unknown>, target: Context<unknown>, inheritSettlement: boolean): void {
  const budget = budgets.get(source);
  if (budget) budgets.set(target, budget);
  const attempt = inheritSettlement ? scopes.get(source) : undefined;
  if (attempt) scopes.set(target, attempt);
}

function releaseReservation(attempt: Attempt): void {
  if (attempt.state !== 'reserved') return;
  attempt.ledger.callsReserved--;
  attempt.state = 'released';
  attempt.removeCancelListener?.();
}

/** @internal Replace an active attempt's estimate with actual cost once. */
export function recordBudgetCost(context: Context<unknown>, actual: number): void {
  if (!budgets.has(context)) return;
  const attempt = scopes.get(context);
  if (attempt?.state !== 'running' || attempt.actualRecorded) {
    throw new InvalidInputError('Cost can be reported once during an active budgeted execution');
  }
  const settled = BigInt(amount(actual, 'Actual cost'));
  attempt.actualRecorded = true;
  const { ledger } = attempt;
  ledger.costUsed += settled - attempt.estimate;
  if (ledger.maxCost !== null && ledger.costUsed > ledger.maxCost) {
    throw new CallBudgetExceededError('cost');
  }
}

/** @internal Budget control failures cannot be recovered into successful outputs. */
export function isBudgetControlError(error: unknown): boolean {
  return error instanceof CallBudgetExceededError || error instanceof BudgetPipelineError;
}

/** @internal Direct reserve/commit/release handle for Governed Assembly Mode. */
export interface GovernedBudgetHandle {
  commit(): () => void;
  release(): void;
}

/** @internal Reserve a call budget slot directly on a derived governed Context. */
export function reserveGovernedBudget(
  context: Context<unknown>,
  moduleId: string,
): GovernedBudgetHandle | null {
  const budget = budgets.get(context);
  if (!budget) return null;
  const ledger = ledgers.get(budget)!;
  if (ledger.callsUsed + ledger.callsReserved >= ledger.maxCalls) {
    throw new CallBudgetExceededError('calls');
  }
  ledger.callsReserved++;
  const attempt: Attempt = {
    ledger,
    estimate: ledger.estimates.get(moduleId) ?? 0n,
    state: 'reserved',
  };
  const signal = context.signal;
  const release = (): void => releaseReservation(attempt);
  const removeCancelListener = (): void => signal.removeEventListener('abort', release);
  signal.addEventListener('abort', release, { once: true });
  attempt.removeCancelListener = removeCancelListener;
  if (signal.aborted) release();
  return {
    commit(): () => void {
      if (attempt.state !== 'reserved') {
        throw new BudgetPipelineError();
      }
      const cost = ledger.costUsed + attempt.estimate;
      if (ledger.maxCost !== null && cost > ledger.maxCost) {
        releaseReservation(attempt);
        throw new CallBudgetExceededError('cost');
      }
      ledger.callsReserved--;
      ledger.callsUsed++;
      ledger.costUsed = cost;
      removeCancelListener();
      attempt.state = 'running';
      scopes.set(context, attempt);
      return () => {
        attempt.state = 'settled';
        scopes.delete(context);
      };
    },
    release,
  };
}
