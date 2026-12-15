/**
 * Typed Step 4/8/9/11 extension contracts (APCore 0.35).
 * Replaces arbitrary onion-model Middleware and never exposes ExecutionWrapper,
 * Next, or CheckedHandle. Runtime exclusively owns Step 9 business dispatch.
 */

import type { AuditStatus, CommitState, ExecutionState, ModuleOutcome } from './audit.js';
import type { CancelToken } from './cancel.js';

export type CloseReason = 'completed' | 'error' | 'cancelled' | 'timeout' | 'acquisition_failed';
export type CommitResultState = 'committed' | 'rolled_back' | 'unknown';
export type RollbackResultState = 'rolled_back' | 'unknown';

export interface AdmissionView {
  readonly partitionId: string;
  readonly moduleId: string;
  readonly callerId: string | null;
  readonly attemptId: string;
  readonly generation: number;
  readonly remainingMs: number | null;
}

export interface PermitOutcomeFacts {
  readonly dispatched: boolean;
  readonly executionState: ExecutionState;
  readonly moduleOutcome: ModuleOutcome;
  readonly commitState: CommitState;
  readonly auditStatus: AuditStatus;
  readonly errorCode: string | null;
  readonly timedOut: boolean;
  readonly cancelled: boolean;
}

export interface AdmissionPermit {
  recordOutcome(facts: PermitOutcomeFacts): void;
  releaseCapacity(): void;
}

export interface AdmissionGuard {
  acquire(view: AdmissionView): AdmissionPermit;
}

export interface Normalizer {
  normalize(moduleId: string, detachedInputs: Record<string, unknown>): Record<string, unknown>;
}

export interface OutcomeObserver {
  observe(redactedOutcome: unknown): void;
}

export interface InjectKey<T = unknown> {
  readonly name: string;
  readonly __phantom?: T;
}

export function createInjectKey<T>(name: string): InjectKey<T> {
  if (!name || typeof name !== 'string') {
    throw new Error('InjectKey name must be a non-empty string');
  }
  return Object.freeze({ name }) as InjectKey<T>;
}

export interface ResourceScope {
  readonly partitionId: string;
  readonly moduleId: string;
  readonly callerId: string | null;
  readonly attemptId: string;
  readonly generation: number;
  readonly deadlineMs: number | null;
  readonly cancelToken: CancelToken;
}

export interface ReadonlyResourceMap {
  get<T>(key: InjectKey<T>): T | undefined;
  has(key: InjectKey<unknown>): boolean;
}

export interface ResourceLease<T = unknown> {
  readonly value: T;
  close(reason: CloseReason): Promise<void> | void;
}

export interface ResourceFactory<T = unknown> {
  readonly injectKey: InjectKey<T>;
  readonly dependsOn?: readonly InjectKey<unknown>[];
  open(scope: ResourceScope, resources: ReadonlyResourceMap): Promise<ResourceLease<T>> | ResourceLease<T>;
}

export interface CommitResult {
  readonly state: CommitResultState;
  readonly diagnostic?: string | null;
}

export interface RollbackResult {
  readonly state: RollbackResultState;
  readonly diagnostic?: string | null;
}

export interface UnitOfWork<T = unknown> {
  readonly value: T;
  /** Supply the guard used by a business view that supports scoped borrowing. */
  readonly borrowGuard?: ScopedBorrowGuard;
  commit(): Promise<CommitResult>;
  rollback(): Promise<RollbackResult>;
}

export interface UnitOfWorkFactory<T = unknown> {
  readonly injectKey: InjectKey<T>;
  readonly dependsOn?: readonly InjectKey<unknown>[];
  begin(scope: ResourceScope, resources: ReadonlyResourceMap): Promise<UnitOfWork<T>>;
}

export class ScopedViewClosedError extends Error {
  constructor(message = 'Scoped business view is sealed/closed and cannot be accessed') {
    super(message);
    this.name = 'ScopedViewClosedError';
  }
}

export class ScopedBorrowGuard {
  private _sealed = false;
  private _active = 0;
  private _waiters: Array<() => void> = [];

  get isSealed(): boolean {
    return this._sealed;
  }

  get activeBorrows(): number {
    return this._active;
  }

  enter(): void {
    if (this._sealed) {
      throw new ScopedViewClosedError();
    }
    this._active += 1;
  }

  exit(): void {
    if (this._active > 0) {
      this._active -= 1;
      if (this._active === 0 && this._waiters.length > 0) {
        const toWake = this._waiters.splice(0, this._waiters.length);
        for (const resolve of toWake) resolve();
      }
    }
  }

  async sealAndWait(): Promise<void> {
    this._sealed = true;
    if (this._active === 0) return;
    await new Promise<void>((resolve) => {
      this._waiters.push(resolve);
    });
  }
}

export function createReadonlyResourceMap(
  entries: Map<string, unknown>,
  allowedDeps: readonly InjectKey<unknown>[],
): ReadonlyResourceMap {
  const allowed = new Set(allowedDeps.map((k) => k.name));
  return Object.freeze({
    get<T>(key: InjectKey<T>): T | undefined {
      if (!allowed.has(key.name)) return undefined;
      return entries.get(key.name) as T | undefined;
    },
    has(key: InjectKey<unknown>): boolean {
      return allowed.has(key.name) && entries.has(key.name);
    },
  });
}
