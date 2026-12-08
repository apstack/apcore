/**
 * Injectable monotonic and wall-clock time abstraction (0.35 Core Contracts §2.6).
 * Portable across browsers, edge runtimes, and Node.js (zero node:* imports).
 */

export interface Clock {
  /** Monotonically non-decreasing clock in integer milliseconds. */
  monotonicMs(): number;
  /** Optional wall-clock UTC timestamp in integer milliseconds (audit metadata only). */
  wallUtcMs(): number | null;
  /** Suspend until monotonicMs() >= deadlineMs. */
  sleepUntilMs(deadlineMs: number): Promise<void>;
}

export class SystemClock implements Clock {
  monotonicMs(): number {
    if (typeof performance !== 'undefined' && typeof performance.now === 'function') {
      return Math.floor(performance.now());
    }
    return Date.now();
  }

  wallUtcMs(): number | null {
    return Date.now();
  }

  async sleepUntilMs(deadlineMs: number): Promise<void> {
    const remaining = deadlineMs - this.monotonicMs();
    if (remaining <= 0) return;
    await new Promise<void>((resolve) => setTimeout(resolve, remaining));
  }
}

export class FakeClock implements Clock {
  private _monotonicMs: number;
  private _wallUtcMs: number | null;
  private _waiters: Array<{ deadlineMs: number; resolve: () => void }> = [];

  constructor(initialMonotonicMs = 0, initialWallUtcMs: number | null = null) {
    this._monotonicMs = Math.trunc(initialMonotonicMs);
    this._wallUtcMs = initialWallUtcMs === null ? null : Math.trunc(initialWallUtcMs);
  }

  monotonicMs(): number {
    return this._monotonicMs;
  }

  wallUtcMs(): number | null {
    return this._wallUtcMs;
  }

  advance(deltaMs: number): number {
    if (deltaMs < 0) {
      throw new RangeError('FakeClock.advance requires non-negative deltaMs');
    }
    const delta = Math.trunc(deltaMs);
    this._monotonicMs += delta;
    if (this._wallUtcMs !== null) {
      this._wallUtcMs += delta;
    }
    this._wakeDue();
    return this._monotonicMs;
  }

  setWallUtcMs(value: number | null): void {
    this._wallUtcMs = value === null ? null : Math.trunc(value);
  }

  sleepUntilMs(deadlineMs: number): Promise<void> {
    if (this._monotonicMs >= deadlineMs) {
      return Promise.resolve();
    }
    return new Promise<void>((resolve) => {
      this._waiters.push({ deadlineMs, resolve });
    });
  }

  private _wakeDue(): void {
    const remaining: Array<{ deadlineMs: number; resolve: () => void }> = [];
    const due: Array<() => void> = [];
    for (const w of this._waiters) {
      if (this._monotonicMs >= w.deadlineMs) {
        due.push(w.resolve);
      } else {
        remaining.push(w);
      }
    }
    this._waiters = remaining;
    for (const r of due) r();
  }
}
