/**
 * Cancellation support for apcore module execution.
 *
 * Spec D-18 (apcore v0.22.0): `cancel()` MUST be a real interrupt — not
 * merely a cooperative flag. In TypeScript this is realised by backing
 * `CancelToken` with an `AbortController`. The `signal` is exposed so it
 * can be composed (`AbortSignal.any([...])`) with timeout signals inside
 * `BuiltinExecute`, and so user modules performing standard Web-API I/O
 * (`fetch`, `setTimeout`, Web Streams) participate in real abort. The
 * cooperative `check()` and `isCancelled` accessors remain for modules
 * whose pause points are not Web APIs.
 */

import type { Context } from './context.js';
import { CallBudgetExceededError, ModuleError, ModuleTimeoutError } from './errors.js';
import { drainExecutions, linkExecutionParent, trackExecution } from './execution-lifetime.js';

export type CancelReason =
  | 'caller_cancelled'
  | 'timeout'
  | 'budget_exceeded'
  | 'host_shutdown'
  | 'emergency_stop';

export const CANCEL_REASON_PRECEDENCE: Readonly<Record<CancelReason, number>> = Object.freeze({
  emergency_stop: 5,
  host_shutdown: 4,
  budget_exceeded: 3,
  timeout: 2,
  caller_cancelled: 1,
});

export function deadlineRaceErrorCode(reason: CancelReason | null | undefined): string {
  if (reason === 'budget_exceeded') {
    return 'CALL_BUDGET_EXCEEDED';
  }
  if (reason === 'timeout') {
    return 'MODULE_TIMEOUT';
  }
  return 'EXECUTION_CANCELLED';
}

export class ExecutionCancelledError extends ModuleError {
  // Retryable with a fresh CancelToken (protocol-spec §8.6, D-135): the
  // cancelled token is spent, not the operation.
  static override readonly DEFAULT_RETRYABLE: boolean | null = true;
  readonly reason: CancelReason | null;

  constructor(message: string = 'Execution was cancelled', reason: CancelReason | null = null) {
    super('EXECUTION_CANCELLED', message, reason ? { cancel_reason: reason } : undefined);
    this.name = 'ExecutionCancelledError';
    this.reason = reason;
  }
}

export class CancelToken {
  /**
   * Authoritative cancellation state, mirroring apcore-python's `_cancelled`
   * and apcore-rust's `cancelled` atomic. The `AbortSignal` is a derived
   * *channel*, not the state: a signal can never return to the un-aborted
   * state, so using it as the state made `reset()` unimplementable without
   * swapping the controller — which is exactly the defect fixed below.
   */
  private _cancelled: boolean = false;
  private _reason: CancelReason | null = null;
  private readonly _children = new Set<CancelToken>();

  /**
   * ONE controller for the token's lifetime. It is never replaced, so a
   * consumer that captured `signal` keeps observing this token for as long
   * as it holds the token — the property Python and Rust get for free by
   * resetting their flag in place.
   */
  private readonly _controller: AbortController = new AbortController();
  private readonly _signal: AbortSignal;
  private _disposeParentLink: (() => void) | null = null;

  /** Derive a cancellation scope, including runtimes without AbortSignal.any. */
  constructor(private readonly _parent: CancelToken | null = null) {
    linkExecutionParent(this, _parent);
    if (_parent !== null) {
      _parent._children.add(this);
      if (_parent._cancelled) {
        this._cancelled = true;
        this._reason = _parent._reason;
      }
    }
    if (_parent !== null && typeof AbortSignal.any === 'function') {
      this._signal = AbortSignal.any([this._controller.signal, _parent.signal]);
    } else {
      this._signal = this._controller.signal;
      if (_parent !== null) {
        const onAbort = () => {
          this._controller.abort();
          this.dispose();
        };
        this._disposeParentLink = () => _parent.signal.removeEventListener('abort', onAbort);
        if (_parent.signal.aborted) onAbort();
        else _parent.signal.addEventListener('abort', onAbort, { once: true });
      }
    }
  }

  /** @internal Release a completed execution scope's fallback parent listener. */
  dispose(): void {
    this._disposeParentLink?.();
    this._disposeParentLink = null;
    if (this._parent !== null) {
      this._parent._children.delete(this);
    }
  }

  /** One-shot guard for the reset-after-cancel notice below. */
  private _resetAfterCancelWarned: boolean = false;

  /**
   * The underlying `AbortSignal`. Modules using Web APIs (`fetch`,
   * `setTimeout` via `AbortSignal.timeout`, Web Streams) should attach
   * this signal to participate in real abort (D-18).
   *
   * Stable for the life of the token: the same `AbortSignal` instance is
   * returned before and after {@link reset}.
   */
  get signal(): AbortSignal {
    return this._signal;
  }

  /** The parent's signal, which can still cancel recovery after this token's own deadline expires. */
  get parentSignal(): AbortSignal | undefined {
    return this._parent?.signal;
  }

  get isCancelled(): boolean {
    return this._cancelled || (this._parent?.isCancelled ?? false);
  }

  get reason(): CancelReason | null {
    const parentReason = this._parent?.reason ?? null;
    if (this._reason === null) return parentReason;
    if (parentReason === null) return this._reason;
    return CANCEL_REASON_PRECEDENCE[parentReason] > CANCEL_REASON_PRECEDENCE[this._reason]
      ? parentReason
      : this._reason;
  }

  derive(): CancelToken {
    return new CancelToken(this);
  }

  private _applyReason(reason: CancelReason): void {
    this._cancelled = true;
    if (
      this._reason === null ||
      CANCEL_REASON_PRECEDENCE[reason] > CANCEL_REASON_PRECEDENCE[this._reason]
    ) {
      this._reason = reason;
    }
    if (!this._controller.signal.aborted) {
      this._controller.abort();
    }
    for (const child of [...this._children]) {
      child._applyReason(this._reason);
    }
  }

  cancel(reason: CancelReason = 'caller_cancelled'): void {
    this._applyReason(reason);
  }

  /**
   * Wait for owned module bodies and their asynchronous finalizers to settle.
   * Cancellation remains prompt; lifecycle owners call drain after stopping new
   * work. Do not await this from inside an execution owned by the same token.
   * A body that ignores cancellation can keep drain pending indefinitely.
   */
  async drain(): Promise<void> {
    await drainExecutions(this);
  }

  check(): void {
    if (this.isCancelled) {
      throw new ExecutionCancelledError('Execution was cancelled', this.reason);
    }
  }

  /**
   * Spec `docs/features/cancellation.md` "Contract: CancelToken.raise_if_cancelled"
   * names this method (idiomatic TS casing: `raiseIfCancelled`). Identical
   * behavior to {@link check} — this is the canonical spec name, `check()` is
   * kept as-is (not deprecated) since it is already used internally
   * (`src/governed.ts`) and may be used by external callers.
   */
  raiseIfCancelled(): void {
    this.check();
  }

  /**
   * Reset the token for reuse, clearing the cancellation flag in place —
   * the same semantics as apcore-python `CancelToken.reset` and apcore-rust
   * `CancelToken::reset`.
   *
   * The controller is deliberately NOT replaced. Installing a fresh one
   * detached every consumer holding the pre-reset `signal`: a module that
   * had composed `ctx.cancelToken.signal` into an in-flight `fetch` saw
   * `aborted === false` forever after, so a `reset()` followed by a
   * `cancel()` let that I/O run to completion while `isCancelled` reported
   * true. `signal` is the D-18 real-abort channel that
   * `apcore/docs/features/async-tasks.md` makes normative for TypeScript
   * specifically, so silently detaching it was a real-abort failure, not a
   * cosmetic difference — and one invisible to cooperative checkers.
   *
   * The cost of keeping one controller is the half of peer parity that the
   * Web platform does not offer: **an `AbortSignal` cannot be un-aborted**.
   * After a cancel, the signal channel stays aborted for good. Cooperative
   * state ({@link isCancelled}, {@link check}, {@link raiseIfCancelled})
   * resets exactly as the peers do; signal-based consumers must construct a
   * new `CancelToken` rather than reuse a cancelled one, and are told so
   * once per token. Failing closed this way can only cancel work early —
   * the previous behaviour failed open and could not cancel it at all.
   */
  reset(): void {
    this._cancelled = false;
    this._reason = null;
    if (this._controller.signal.aborted && !this._resetAfterCancelWarned) {
      this._resetAfterCancelWarned = true;
      console.warn(
        '[apcore:cancel] CancelToken.reset() cleared the cancellation flag, but ' +
          'its AbortSignal stays aborted — an AbortSignal cannot be un-aborted. ' +
          'Cooperative checks (isCancelled / check() / raiseIfCancelled()) observe ' +
          'the reset; anything composing `signal` does not, and will abort ' +
          'immediately. Construct a new CancelToken instead of reusing a cancelled ' +
          'one for signal-based work.',
      );
    }
  }
}

function cancellationErrorFor(
  moduleId: string,
  token: CancelToken | null,
  timeoutMs: number,
  retryable: boolean,
  defaultTimeout: boolean,
): Error {
  const reason = token?.reason ?? (defaultTimeout ? 'timeout' : null);
  const code = deadlineRaceErrorCode(reason);
  if (code === 'CALL_BUDGET_EXCEEDED') return new CallBudgetExceededError('calls');
  if (code === 'MODULE_TIMEOUT') return new ModuleTimeoutError(moduleId, timeoutMs, { retryable });
  return new ExecutionCancelledError('Execution was cancelled', reason);
}

/** @internal Wait for an operation while keeping its physical lifetime registered. */
export async function awaitExecution<T>(
  execution: Promise<T>,
  token: CancelToken | null,
  moduleId: string,
  timeoutMs: number,
  retryable: boolean,
): Promise<T> {
  if (token) trackExecution(token, execution);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let timedOut = false;
  let onAbort: (() => void) | undefined;
  const interruption = new Promise<never>((_, reject) => {
    onAbort = (): void => {
      if (!timedOut) reject(cancellationErrorFor(moduleId, token, timeoutMs, retryable, false));
    };
    token?.signal.addEventListener('abort', onAbort, { once: true });
    if (token?.isCancelled || token?.signal.aborted) onAbort();
    if (timeoutMs > 0)
      timer = setTimeout(() => {
        // Publish cancellation before returning the deadline's own error.
        timedOut = true;
        token?.cancel('timeout');
        reject(cancellationErrorFor(moduleId, token, timeoutMs, retryable, true));
      }, timeoutMs);
  });
  try {
    const output = await Promise.race([execution, interruption]);
    if (timedOut) throw cancellationErrorFor(moduleId, token, timeoutMs, retryable, true);
    return output;
  } catch (error) {
    if (timedOut) throw cancellationErrorFor(moduleId, token, timeoutMs, retryable, true);
    throw error;
  } finally {
    if (timer !== undefined) clearTimeout(timer);
    if (onAbort) token?.signal.removeEventListener('abort', onAbort);
  }
}

/** @internal Wait within a context's cancellation scope and global deadline. */
export async function awaitContextOperation<T>(
  start: () => Promise<T>,
  context: Context<unknown>,
  moduleId: string,
  retryable: boolean,
): Promise<T> {
  const token = context.cancelToken;
  const clock = context.clock;
  const governedDeadline = context._getGovernedDeadlineMs();
  const deadline = context.globalDeadline;
  const hasGovernedDeadline = governedDeadline !== null && clock !== null;
  const hasDeadline = hasGovernedDeadline || deadline !== null;
  const checkInterruption = (): number => {
    if (context.signal.aborted) {
      throw cancellationErrorFor(moduleId, token, 0, retryable, false);
    }
    const remainingMs = hasGovernedDeadline
      ? governedDeadline - clock.monotonicMs()
      : deadline === null
        ? 0
        : deadline * 1000 - Date.now();
    if (hasDeadline && remainingMs <= 0) {
      token?.cancel('timeout');
      throw cancellationErrorFor(moduleId, token, Math.max(0, remainingMs), retryable, true);
    }
    return Math.ceil(remainingMs);
  };

  const timeoutMs = checkInterruption();
  if (hasGovernedDeadline) {
    const timer = new AbortController();
    try {
      const result = await Promise.race([
        awaitExecution(start(), token, moduleId, 0, retryable),
        clock.sleepUntilMs(governedDeadline, timer.signal).then(() => {
          token?.cancel('timeout');
          throw cancellationErrorFor(moduleId, token, timeoutMs, retryable, true);
        }),
      ]);
      checkInterruption();
      return result;
    } finally {
      timer.abort();
    }
  }
  const result = await awaitExecution(start(), token, moduleId, timeoutMs, retryable);
  checkInterruption();
  return result;
}
