import { describe, expect, it } from 'vitest';
import { Type } from '@sinclair/typebox';
import * as core from '../src/index.js';
import * as perception from '../src/perception/index.js';
import {
  APCore,
  Executor,
  ModuleDisabledError,
  ModuleNotFoundError,
} from '../src/index.js';
import {
  ErrorHistory,
  ErrorHistoryObserver,
  ThresholdAlertObserver,
  UsageCollector,
  UsageObserver,
} from '../src/perception/index.js';

describe('AP-09 & §3.2 retired APIs (TypeScript Core)', () => {
  it('removes retired middleware, strategy, legacy approval, and NoopAuditSink exports from root', () => {
    const retired = [
      'Middleware',
      'BeforeMiddleware',
      'AfterMiddleware',
      'MiddlewareManager',
      'MiddlewareChainError',
      'RetrySignal',
      'ExecutionStrategy',
      'PipelineEngine',
      'BuiltinExecute',
      'buildStandardStrategy',
      'AlwaysDenyHandler',
      'AutoApproveHandler',
      'CallbackApprovalHandler',
      'GovernedApprovalHandler',
      'InMemoryGovernedApprovalHandler',
      'NoopAuditSink',
      'ErrorHistoryPerceptionMiddleware',
      'UsageMiddleware',
      'ThresholdAlertMiddleware',
    ];
    for (const name of retired) {
      expect(core, `Retired export core.${name} must not exist`).not.toHaveProperty(name);
    }
    for (const method of ['use', 'useAfter', 'remove', 'middlewares', 'currentStrategy', 'bindGovernedApprovalHandler']) {
      expect(Executor.prototype, `Retired Executor.${method} must not exist`).not.toHaveProperty(method);
    }
    for (const method of ['use', 'useAfter', 'remove']) {
      expect(APCore.prototype, `Retired APCore.${method} must not exist`).not.toHaveProperty(method);
    }
  });

  it('removes legacy perception middlewares and wires OutcomeObservers end-to-end', async () => {
    for (const name of ['ErrorHistoryPerceptionMiddleware', 'UsageMiddleware', 'ThresholdAlertMiddleware']) {
      expect(perception, `Retired perception.${name} must not exist`).not.toHaveProperty(name);
    }
    const history = new ErrorHistory();
    const usage = new UsageCollector();
    const alerts: unknown[] = [];

    const app = new APCore({
      outcomeObservers: [
        new ErrorHistoryObserver(history),
        new UsageObserver(usage),
        new ThresholdAlertObserver({
          threshold: { errorRateThreshold: 0.5, minSamples: 2 },
          onAlert: (ev) => alerts.push(ev),
        }),
      ],
    });
    app.module({
      id: 'demo.ok',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ v: Type.Number() }),
      execute: () => ({ v: 1 }),
    });
    app.module({
      id: 'demo.fail',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ v: Type.Number() }),
      execute: () => { throw new Error('boom'); },
    });

    expect(await app.call('demo.ok', {})).toEqual({ v: 1 });
    await expect(app.call('demo.fail', {})).rejects.toThrow();
    await expect(app.call('demo.fail', {})).rejects.toThrow();

    expect(usage.getStats('demo.ok').callCount).toBe(1);
    expect(usage.getStats('demo.fail').errorCount).toBe(2);
    expect(history.size).toBe(1);
    expect(alerts.length).toBeGreaterThanOrEqual(1);
  });

  it('keeps Core error guidance free of hardcoded system.* tool names (AP-07)', () => {
    const nf = new ModuleNotFoundError('missing.cap');
    const dis = new ModuleDisabledError('disabled.cap');
    expect(nf.aiGuidance ?? '').not.toContain('system.');
    expect(dis.aiGuidance ?? '').not.toContain('system.');
  });
});
