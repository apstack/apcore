/**
 * Pure-memory windowed UsageCollector and observer middleware (0.35 Core Contracts §2.7).
 * Portable, zero exporter/Prometheus/storage dependencies.
 */

import { type Clock, SystemClock } from '../clock.js';
import type { OutcomeObserver } from '../resources.js';

export interface ModuleUsageStats {
  readonly moduleId: string;
  readonly callCount: number;
  readonly errorCount: number;
  readonly totalDurationMs: number;
  readonly avgDurationMs: number;
  readonly errorRate: number;
}

interface UsageSample {
  readonly timestampMs: number;
  readonly isError: boolean;
  readonly durationMs: number;
}

export class UsageCollector {
  private readonly _windowMs: number;
  private readonly _maxSamplesPerModule: number;
  private readonly _maxModules: number;
  private readonly _clock: Clock;
  private readonly _samples = new Map<string, UsageSample[]>();

  constructor(
    options: {
      windowMs?: number;
      maxSamplesPerModule?: number;
      maxModules?: number;
      clock?: Clock;
    } = {},
  ) {
    const windowMs = options.windowMs ?? 60_000;
    if (windowMs <= 0) {
      throw new RangeError('windowMs must be positive');
    }
    this._windowMs = windowMs;
    this._maxSamplesPerModule = Math.max(1, options.maxSamplesPerModule ?? 10_000);
    this._maxModules = Math.max(1, options.maxModules ?? 10_000);
    this._clock = options.clock ?? new SystemClock();
  }

  private _prune(moduleId: string, nowMs: number): UsageSample[] {
    const bucket = this._samples.get(moduleId);
    if (!bucket) return [];
    const cutoff = nowMs - this._windowMs;
    while (bucket.length > 0 && bucket[0].timestampMs < cutoff) {
      bucket.shift();
    }
    if (bucket.length === 0) {
      this._samples.delete(moduleId);
      return [];
    }
    return bucket;
  }

  recordCall(moduleId: string, options: { isError?: boolean; durationMs?: number } = {}): void {
    const nowMs = this._clock.monotonicMs();
    let bucket = this._samples.get(moduleId);
    if (!bucket) {
      while (this._samples.size >= this._maxModules) {
        const oldest = this._samples.keys().next().value;
        if (oldest === undefined) break;
        this._samples.delete(oldest);
      }
      bucket = [];
      this._samples.set(moduleId, bucket);
    }
    bucket.push({
      timestampMs: nowMs,
      isError: options.isError ?? false,
      durationMs: options.durationMs ?? 0,
    });
    while (bucket.length > this._maxSamplesPerModule) {
      bucket.shift();
    }
    this._prune(moduleId, nowMs);
  }

  getStats(moduleId: string): ModuleUsageStats {
    const nowMs = this._clock.monotonicMs();
    const bucket = this._prune(moduleId, nowMs);
    const total = bucket.length;
    if (total === 0) {
      return Object.freeze({
        moduleId,
        callCount: 0,
        errorCount: 0,
        totalDurationMs: 0,
        avgDurationMs: 0,
        errorRate: 0,
      });
    }
    let errors = 0;
    let totalDur = 0;
    for (const s of bucket) {
      if (s.isError) errors += 1;
      totalDur += s.durationMs;
    }
    return Object.freeze({
      moduleId,
      callCount: total,
      errorCount: errors,
      totalDurationMs: totalDur,
      avgDurationMs: totalDur / total,
      errorRate: errors / total,
    });
  }

  getAllStats(): Record<string, ModuleUsageStats> {
    const out: Record<string, ModuleUsageStats> = {};
    for (const moduleId of [...this._samples.keys()]) {
      const stats = this.getStats(moduleId);
      if (stats.callCount > 0) {
        out[moduleId] = stats;
      }
    }
    return out;
  }

  clear(): void {
    this._samples.clear();
  }
}

export class UsageObserver implements OutcomeObserver {
  private readonly _collector: UsageCollector;

  constructor(collector: UsageCollector) {
    this._collector = collector;
  }

  observe(redactedOutcome: unknown): void {
    if (!redactedOutcome || typeof redactedOutcome !== 'object') return;
    const snap = redactedOutcome as Record<string, unknown>;
    const moduleId = typeof snap['moduleId'] === 'string' ? snap['moduleId'] : '';
    if (!moduleId) return;
    const isError = snap['moduleOutcome'] !== 'ok' || (snap['errorCode'] !== null && snap['errorCode'] !== undefined);
    const durationMs = typeof snap['durationMs'] === 'number' && Number.isFinite(snap['durationMs']) ? Math.max(0, snap['durationMs']) : 0;
    this._collector.recordCall(moduleId, { isError, durationMs });
  }
}
