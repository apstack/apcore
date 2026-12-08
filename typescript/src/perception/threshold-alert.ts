/**
 * Pure-memory ThresholdAlertMiddleware with hysteresis and callback hook (0.35 Core Contracts §2.7).
 * Portable, zero EventEmitter/MetricsCollector dependencies.
 */

import { type Clock, SystemClock } from '../clock.js';
import type { Context } from '../context.js';
import { Middleware } from '../middleware/index.js';

export interface AlertThreshold {
  readonly errorRateThreshold?: number | null;
  readonly clearThreshold?: number | null;
  readonly latencyMsThreshold?: number | null;
  readonly minSamples?: number;
  readonly hysteresisRatio?: number;
}

export interface AlertEvent {
  readonly moduleId: string;
  readonly metric: 'error_rate' | 'latency_ms';
  readonly value: number;
  readonly threshold: number;
  readonly state: 'firing' | 'recovered';
  readonly monotonicMs: number;
}

export class ThresholdAlertMiddleware extends Middleware {
  private readonly _errorRateThreshold: number | null;
  private readonly _clearThreshold: number | null;
  private readonly _latencyMsThreshold: number | null;
  private readonly _minSamples: number;
  private readonly _hysteresisRatio: number;
  private readonly _windowSize: number;
  private readonly _maxModules: number;
  private readonly _clock: Clock;
  private readonly _onAlert: ((event: AlertEvent) => void) | null;
  private readonly _samples = new Map<string, Array<{ isError: boolean; durationMs: number }>>();
  private readonly _firing = new Set<string>();
  private readonly _starts = new WeakMap<Context, number>();

  constructor(options: {
    threshold?: AlertThreshold;
    onAlert?: ((event: AlertEvent) => void) | null;
    windowSize?: number;
    maxModules?: number;
    clock?: Clock;
  } = {}) {
    super();
    const t = options.threshold ?? {};
    this._errorRateThreshold = t.errorRateThreshold ?? null;
    this._clearThreshold = t.clearThreshold ?? null;
    this._latencyMsThreshold = t.latencyMsThreshold ?? null;
    this._minSamples = t.minSamples ?? 1;
    this._hysteresisRatio = t.hysteresisRatio ?? 0.8;
    this._windowSize = options.windowSize ?? 100;
    this._maxModules = Math.max(1, options.maxModules ?? 10_000);
    this._clock = options.clock ?? new SystemClock();
    this._onAlert = options.onAlert ?? null;
  }

  recordOutcome(moduleId: string, options: { isError?: boolean; durationMs?: number } = {}): void {
    const nowMs = this._clock.monotonicMs();
    let bucket = this._samples.get(moduleId);
    if (!bucket) {
      while (this._samples.size >= this._maxModules) {
        const oldest = this._samples.keys().next().value;
        if (oldest === undefined) break;
        this._samples.delete(oldest);
        this._firing.delete(`${oldest}:error_rate`);
        this._firing.delete(`${oldest}:latency_ms`);
      }
      bucket = [];
      this._samples.set(moduleId, bucket);
    }
    bucket.push({ isError: options.isError ?? false, durationMs: options.durationMs ?? 0 });
    while (bucket.length > this._windowSize) {
      bucket.shift();
    }
    if (bucket.length < this._minSamples) return;

    const events: AlertEvent[] = [];
    if (this._errorRateThreshold !== null) {
      const errors = bucket.reduce((acc, s) => acc + (s.isError ? 1 : 0), 0);
      const rate = errors / bucket.length;
      const key = `${moduleId}:error_rate`;
      const recovery = this._clearThreshold ?? this._errorRateThreshold * this._hysteresisRatio;
      if (!this._firing.has(key) && rate >= this._errorRateThreshold) {
        this._firing.add(key);
        events.push(
          Object.freeze({
            moduleId,
            metric: 'error_rate' as const,
            value: rate,
            threshold: this._errorRateThreshold,
            state: 'firing' as const,
            monotonicMs: nowMs,
          }),
        );
      } else if (this._firing.has(key) && rate <= recovery) {
        this._firing.delete(key);
        events.push(
          Object.freeze({
            moduleId,
            metric: 'error_rate' as const,
            value: rate,
            threshold: this._errorRateThreshold,
            state: 'recovered' as const,
            monotonicMs: nowMs,
          }),
        );
      }
    }

    if (this._latencyMsThreshold !== null) {
      const avg = bucket.reduce((acc, s) => acc + s.durationMs, 0) / bucket.length;
      const key = `${moduleId}:latency_ms`;
      const recovery = this._latencyMsThreshold * this._hysteresisRatio;
      if (!this._firing.has(key) && avg >= this._latencyMsThreshold) {
        this._firing.add(key);
        events.push(
          Object.freeze({
            moduleId,
            metric: 'latency_ms' as const,
            value: avg,
            threshold: this._latencyMsThreshold,
            state: 'firing' as const,
            monotonicMs: nowMs,
          }),
        );
      } else if (this._firing.has(key) && avg <= recovery) {
        this._firing.delete(key);
        events.push(
          Object.freeze({
            moduleId,
            metric: 'latency_ms' as const,
            value: avg,
            threshold: this._latencyMsThreshold,
            state: 'recovered' as const,
            monotonicMs: nowMs,
          }),
        );
      }
    }

    if (this._onAlert) {
      for (const ev of events) {
        this._onAlert(ev);
      }
    }
  }

  override before(
    _moduleId: string,
    _inputs: Record<string, unknown>,
    context: Context,
  ): undefined {
    this._starts.set(context, this._clock.monotonicMs());
    return undefined;
  }

  private _popDuration(context: Context): number {
    const govDur = context.data['_apcore.governed.duration_ms'];
    if (typeof govDur === 'number' && Number.isFinite(govDur)) {
      return Math.max(0, govDur);
    }
    const start = this._starts.get(context);
    this._starts.delete(context);
    return start === undefined ? 0 : Math.max(0, this._clock.monotonicMs() - start);
  }

  override after(
    moduleId: string,
    _inputs: Record<string, unknown>,
    _output: Record<string, unknown>,
    context: Context,
  ): undefined {
    const durationMs = this._popDuration(context);
    this.recordOutcome(moduleId, { isError: false, durationMs });
    return undefined;
  }

  override onError(
    moduleId: string,
    _inputs: Record<string, unknown>,
    _error: Error,
    context: Context,
  ): undefined {
    const durationMs = this._popDuration(context);
    this.recordOutcome(moduleId, { isError: true, durationMs });
    return undefined;
  }
}
