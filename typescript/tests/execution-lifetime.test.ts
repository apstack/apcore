import { describe, expect, it, vi } from 'vitest';
import { CancelToken, Context } from '../src/core.js';
import {
  addCallCleanup,
  copyObservationState,
  drainExecutions,
  finishCall,
  governedDuration,
  linkExecutionParent,
  setGovernedDuration,
  startMiddlewareTiming,
  takeMiddlewareTiming,
  trackExecution,
} from '../src/execution-lifetime.js';

describe('invocation execution lifetime', () => {
  it('drains descendant promises before cleanup, even when execution rejects', async () => {
    const parent = new CancelToken();
    const child = new CancelToken();
    const context = Context.create(null, null, parent);
    linkExecutionParent(child, parent);

    let reject!: (error: Error) => void;
    const execution = new Promise<void>((_, rejectExecution) => { reject = rejectExecution; });
    trackExecution(child, execution);

    const cancelled = vi.fn();
    const cleanup = vi.fn();
    const remove = addCallCleanup(parent, cancelled);
    remove();
    addCallCleanup(parent, () => { throw new Error('cleanup failed'); });
    addCallCleanup(parent, cleanup);

    finishCall(context);
    await Promise.resolve();
    expect(cleanup).not.toHaveBeenCalled();

    reject(new Error('execution failed'));
    await drainExecutions(parent);
    await drainExecutions(child);
    expect(cleanup).toHaveBeenCalledOnce();
    expect(cancelled).not.toHaveBeenCalled();
  });

  it('shares observations with derived contexts and clears timings when the call finishes', () => {
    const parent = Context.create();
    const derived = Context.create();
    const observer = {};

    expect(governedDuration(derived)).toBeUndefined();
    startMiddlewareTiming(parent, observer, 20);
    setGovernedDuration(parent, 40);
    copyObservationState(parent, derived);
    expect(governedDuration(derived)).toBe(40);
    expect(takeMiddlewareTiming(derived, observer)).toBe(20);
    expect(takeMiddlewareTiming(parent, observer)).toBeUndefined();

    startMiddlewareTiming(derived, observer, 25);
    finishCall(parent);
    expect(takeMiddlewareTiming(derived, observer)).toBeUndefined();
  });
});
