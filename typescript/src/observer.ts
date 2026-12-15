/**
 * Dependency-free Core observation callback seam (0.35 Core Decoupling).
 *
 * Portable across browsers, edge runtimes, and Node.js (zero node:* imports,
 * zero EventEmitter dependency).
 */

export interface ObservationEvent {
  readonly eventType: string;
  readonly moduleId: string | null;
  readonly payload: Readonly<Record<string, unknown>>;
  readonly monotonicMs: number;
  readonly severity?: string;
}

export type Observer = (event: ObservationEvent) => void;

function monotonicNowMs(): number {
  if (typeof performance !== 'undefined' && typeof performance.now === 'function') {
    return Math.floor(performance.now());
  }
  return Date.now();
}

export function createObservationEvent(
  eventType: string,
  moduleId: string | null = null,
  payload: Record<string, unknown> = {},
  monotonicMs: number = monotonicNowMs(),
  severity?: string,
): ObservationEvent {
  return Object.freeze({
    eventType,
    moduleId,
    payload: Object.freeze({ ...payload }),
    monotonicMs,
    ...(severity === undefined ? {} : { severity }),
  });
}

/**
 * Fail-safe collection of synchronous Core observers.
 * Snapshots active listeners before notification and isolates observer errors.
 */
export class ObserverRegistry {
  private readonly _observers: Observer[] = [];

  add(observer: Observer): void {
    if (typeof observer !== 'function') {
      throw new TypeError('Observer must be a function');
    }
    if (!this._observers.includes(observer)) {
      this._observers.push(observer);
    }
  }

  remove(observer: Observer): boolean {
    const idx = this._observers.indexOf(observer);
    if (idx === -1) return false;
    this._observers.splice(idx, 1);
    return true;
  }

  clear(): void {
    this._observers.length = 0;
  }

  count(): number {
    return this._observers.length;
  }

  notify(event: ObservationEvent): void {
    const snapshot = [...this._observers];
    for (const observer of snapshot) {
      try {
        observer(event);
      } catch {
        // Observer errors never disrupt Core execution or registry transitions.
      }
    }
  }
}
