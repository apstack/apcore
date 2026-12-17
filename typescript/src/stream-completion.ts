import type { AuditStatus, CommitState } from './audit.js';
import {
  awaitExecution,
  deadlineRaceErrorCode,
  type CancelToken,
  ExecutionCancelledError,
} from './cancel.js';
import {
  AuditPostCommitError,
  CallBudgetExceededError,
  ModuleError,
  ModuleTimeoutError,
} from './errors.js';
import { trackExecution } from './execution-lifetime.js';

export type StreamCompletionReason = 'completed' | 'failed' | 'cancelled' | 'timed_out' | 'consumer_closed';

export type StreamStepOutcome =
  | { readonly status: 'passed' }
  | { readonly status: 'failed'; readonly disposition: 'unhandled' | 'ignored' | 'recovered' }
  | { readonly status: 'skipped'; readonly reason: 'not_configured' | 'not_reached' | 'no_match' | 'strategy_skipped' };

type Chunk = Record<string, unknown>;

export interface StreamAuditMetadata {
  readonly executionState?: 'not_executed' | 'unknown' | 'executed';
  readonly executed?: boolean | null;
  readonly auditStatus?: AuditStatus;
  readonly auditId?: string | null;
  readonly attemptId?: string;
  readonly traceId?: string;
  readonly idempotencyKey?: string | null;
  readonly moduleOutcome?: 'ok' | 'error' | 'cancelled' | 'unknown';
  readonly commitState?: CommitState;
  readonly moduleErrorCode?: string | null;
  readonly retryable?: boolean;
}

export interface StreamCompletion {
  readonly reason: StreamCompletionReason;
  /** Detached invocation output at the output-validation boundary. May contain sensitive data. */
  readonly output: Chunk | null;
  readonly outputValidation: StreamStepOutcome;
  readonly middlewareAfter: StreamStepOutcome;
  readonly errorCode: string | null;
  readonly executionState?: 'not_executed' | 'unknown' | 'executed';
  readonly executed?: boolean | null;
  readonly auditStatus?: AuditStatus;
  readonly auditId?: string | null;
  readonly attemptId?: string;
  readonly traceId?: string;
  readonly idempotencyKey?: string | null;
  readonly moduleOutcome?: 'ok' | 'error' | 'cancelled' | 'unknown';
  readonly commitState?: CommitState;
  readonly moduleErrorCode?: string | null;
  readonly retryable?: boolean;
}

export interface StreamExecution {
  readonly chunks: AsyncIterableIterator<Chunk> & { return(): Promise<IteratorResult<Chunk>> };
  /** Drain or close chunks before awaiting this promise. Execution failures are returned as values. */
  readonly completion: Promise<StreamCompletion>;
  /** Stop consumption and signal the producer. Physical cleanup may continue independently. */
  close(): Promise<void>;
}

/** @internal Per-invocation state shared by the producer and public iterator. */
export class StreamCompletionTracker {
  output: Chunk | null = null;
  auditMetadata: StreamAuditMetadata | null = null;
  private governedOutputValidation: StreamStepOutcome = { status: 'skipped', reason: 'not_reached' };
  private governedMiddlewareAfter: StreamStepOutcome = { status: 'skipped', reason: 'not_reached' };

  recordAuditMetadata(meta: StreamAuditMetadata): void {
    this.auditMetadata = { ...meta };
  }

  recordGovernedOutput(output: Chunk, valid: boolean | null): void {
    this.output = output;
    this.governedOutputValidation = valid === null
      ? { status: 'skipped', reason: 'not_configured' }
      : valid ? { status: 'passed' } : { status: 'failed', disposition: 'unhandled' };
  }

  recordGovernedObservers(failed: boolean): void {
    this.governedMiddlewareAfter = failed
      ? { status: 'failed', disposition: 'ignored' }
      : { status: 'passed' };
  }

  result(reason: StreamCompletionReason, errorCode: string | null): StreamCompletion {
    return {
      reason, errorCode, output: this.output,
      outputValidation: { ...this.governedOutputValidation },
      middlewareAfter: { ...this.governedMiddlewareAfter },
      ...(this.auditMetadata ?? {}),
    };
  }
}

function errorCodeOf(error: unknown): string {
  return error instanceof ModuleError ? error.code : 'MODULE_EXECUTE_ERROR';
}

function errorReason(code: string): StreamCompletionReason {
  if (code === 'EXECUTION_CANCELLED') return 'cancelled';
  if (code === 'MODULE_TIMEOUT') return 'timed_out';
  return 'failed';
}

/** @internal Adapt one lazy generator to a closeable chunk stream and completion receipt. */
export function createStreamExecution(
  source: AsyncGenerator<Chunk>,
  token: CancelToken,
  moduleId: string,
  tracker: StreamCompletionTracker,
): StreamExecution {
  let resolve!: (receipt: StreamCompletion) => void;
  const completion = new Promise<StreamCompletion>((publish) => { resolve = publish; });
  let settled = false;
  let closed = false;
  let started = false;
  let interruption: Error | undefined;
  let cleanupError: Error | undefined;
  let cleanupPromise: Promise<void> | null = null;
  const end = { done: true, value: undefined } as const;

  function settle(reason: StreamCompletionReason, errorCode: string | null = null): void {
    if (settled) return;
    settled = true;
    token.signal.removeEventListener('abort', onCancelled);
    token.dispose();
    resolve(tracker.result(errorCode === null ? reason : errorReason(errorCode), errorCode));
  }

  function cancellationError(): Error {
    const reason = token.reason;
    const code = deadlineRaceErrorCode(reason);
    if (code === 'CALL_BUDGET_EXCEEDED') return new CallBudgetExceededError('calls');
    if (code === 'MODULE_TIMEOUT') return new ModuleTimeoutError(moduleId, 0);
    return new ExecutionCancelledError('Execution was cancelled', reason);
  }

  function postCommitErrorFrom(error: unknown): AuditPostCommitError | null {
    if (error instanceof AuditPostCommitError) return error;
    if (tracker.auditMetadata?.auditStatus === 'post_commit_failed') {
      return new AuditPostCommitError('Post-dispatch audit outcome recording failed', {
        audit_status: 'post_commit_failed',
        audit_id: tracker.auditMetadata.auditId ?? null,
        attempt_id: tracker.auditMetadata.attemptId ?? null,
      });
    }
    return null;
  }

  function onCancelled(): void {
    // An outcome already recorded by the producer is authoritative. At that
    // point cancellation can interrupt only the observers.
    if (settled || tracker.auditMetadata !== null) return;
    const error = cancellationError();
    interruption = error;
    token.signal.removeEventListener('abort', onCancelled);
    token.cancel();
    const cleanup = Promise.resolve().then(() => source.return(undefined));
    trackExecution(token, cleanup);
    cleanupPromise = cleanup.then(
      () => undefined,
      (cleanupFailure: unknown) => {
        const postCommit = postCommitErrorFrom(cleanupFailure);
        if (postCommit !== null) cleanupError = postCommit;
      },
    );
    void cleanupPromise.finally(() => {
      const terminal = cleanupError ?? interruption ?? error;
      settle('failed', errorCodeOf(terminal));
    });
  }

  async function close(): Promise<void> {
    if (settled) return;
    closed = true;
    // The producer records any outcome before close publishes completion.
    token.signal.removeEventListener('abort', onCancelled);
    token.cancel();
    try {
      await source.return(undefined);
    } catch (error) {
      const postCommit = postCommitErrorFrom(error);
      if (postCommit !== null) {
        settle('failed', errorCodeOf(postCommit));
        throw postCommit;
      }
    }
    settle('consumer_closed');
  }

  const chunks: StreamExecution['chunks'] = {
    [Symbol.asyncIterator]() { return this; },
    async next() {
      if (settled) return end;
      try {
        if (interruption) {
          if (cleanupPromise !== null) await cleanupPromise;
          throw cleanupError ?? interruption;
        }
        if (!started) {
          started = true;
          if (token.signal.aborted) onCancelled();
          else token.signal.addEventListener('abort', onCancelled, { once: true });
          if (interruption) {
            if (cleanupPromise !== null) await cleanupPromise;
            throw cleanupError ?? interruption;
          }
        }
        const pull = source.next();
        let result: IteratorResult<Chunk>;
        try {
          result = await awaitExecution(pull, token, moduleId, 0, false);
        } catch (error) {
          if (tracker.auditMetadata === null || !(error instanceof ExecutionCancelledError)) {
            throw error;
          }
          // After audit, the producer applies cancellation to observer work.
          // It still returns the settled business outcome.
          result = await pull;
        }
        if (closed) return end;
        if (interruption) {
          if (cleanupPromise !== null) await cleanupPromise;
          throw cleanupError ?? interruption;
        }
        if (result.done) settle('completed');
        return result;
      } catch (error) {
        if (closed) return end;
        if (interruption && cleanupPromise !== null) await cleanupPromise;
        const terminalError = cleanupError ?? interruption ?? error;
        settle('failed', errorCodeOf(terminalError));
        throw terminalError;
      }
    },
    async return() {
      await close();
      return end;
    },
  };
  return { chunks, completion, close };
}
