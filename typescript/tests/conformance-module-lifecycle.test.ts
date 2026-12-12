import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, it, vi } from 'vitest';
import { AllowAllAuthorizer, APCore, CancelToken, Context, InMemoryAuditSink, ModuleError, type Registry } from '../src/index.js';
import { findFixturesRoot } from './spec-repo.js';

const exercises = {
  batch: exerciseBatch,
  batch_drain: exerciseBatchDrain,
  unregister: exerciseLifecycle,
  shutdown: exerciseLifecycle,
  managed_shutdown_waiter: managedShutdownWaiter,
  managed_shutdown_shared: managedShutdownShared,
  managed_batch_budget: managedBatch,
  managed_batch_stale_generation: managedBatch,
  managed_force_scope: managedForceScope,
};

interface LifecycleCase {
  id: string;
  operation: keyof typeof exercises;
  module_id: string;
  other_module_id?: string;
  drain_timeout_ms?: number;
  wait_timeout_ms?: number;
  operation_timeout_ms?: number;
  cancel_grace_ms?: number;
  expected: Record<string, unknown>;
}

// Kit runs the control-plane reloads and reports resource-shutdown events.
const cases = (JSON.parse(
  readFileSync(join(findFixturesRoot(), 'module_lifecycle.json'), 'utf-8'),
).test_cases as LifecycleCase[]).filter((testCase) => Object.hasOwn(exercises, testCase.operation));

function governedClient(registry?: Registry): APCore {
  return new APCore({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
}

function signal(): { done: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  const done = new Promise<void>((settle) => { resolve = settle; });
  return { done, resolve };
}

function counter(events: string[], label?: string, initialCount: number = 0) {
  const entered = signal();
  const release = signal();
  const unloaded = signal();
  let closed = false;
  let count = initialCount;
  const record = (event: string) => { events.push(label ? `${event}:${label}` : event); };
  const module = {
    description: 'Record module lifecycle and transfer a counter',
    inputSchema: { type: 'object', properties: { hold: { type: 'boolean' } } },
    outputSchema: { type: 'object', properties: { count: { type: 'integer' } }, required: ['count'] },
    async execute(inputs: Record<string, unknown>) {
      if (inputs.hold === true) {
        entered.resolve();
        await release.done;
        if (closed) throw new Error('module resources closed during its call');
        count += 1;
        record('finish');
      }
      return { count };
    },
    onLoad() {
      if (label) record('load');
    },
    onSuspend() {
      record('suspend');
      return { count };
    },
    onUnload() {
      closed = true;
      record('unload');
      unloaded.resolve();
    },
    onResume(state: { count: number }) {
      count = state.count;
      record('resume');
    },
  };
  return { module, entered, release, unloaded };
}

async function callError(client: APCore, moduleId: string): Promise<string | null> {
  try {
    await client.call(moduleId, {});
    return null;
  } catch (error) {
    if (!(error instanceof ModuleError)) throw error;
    return error.code;
  }
}

async function admissionClosed(client: APCore, moduleId: string): Promise<string> {
  return vi.waitFor(async () => {
    const code = await callError(client, moduleId);
    expect(code).toBe('MODULE_NOT_FOUND');
    return code!;
  }, { interval: 2, timeout: 2_000 });
}

async function exerciseBatch(client: APCore, testCase: LifecycleCase, events: string[]) {
  const moduleId = testCase.module_id;
  const otherId = testCase.other_module_id!;
  let batchError: string | null = null;
  try {
    await client.registerMany([
      [moduleId, counter(events).module],
      [moduleId, counter(events).module],
      [otherId, counter(events).module],
    ]);
  } catch (error) {
    if (!(error instanceof ModuleError)) throw error;
    batchError = error.code;
  }
  const registered = client.listModules();
  const removedItems = await client.unregisterMany([moduleId, otherId, moduleId]);
  return { batch_error: batchError, registered, removed_items: removedItems, events };
}

async function exerciseBatchDrain(client: APCore, testCase: LifecycleCase, events: string[]) {
  const moduleId = testCase.module_id;
  const otherId = testCase.other_module_id!;
  const first = counter(events, 'first');
  await client.registerMany([[moduleId, first.module], [otherId, counter(events, 'second').module]]);
  const active = client.call(moduleId, { hold: true });
  let removal: Promise<boolean[]> | undefined;
  try {
    await first.entered.done;
    let finished = false;
    removal = client.unregisterMany([moduleId, otherId]).then((results) => {
      finished = true;
      return results;
    });
    const newCallError = await admissionClosed(client, moduleId);
    const otherOutput = await client.call(otherId, {});
    expect(finished).toBe(false);
    first.release.resolve();
    return {
      new_call_error: newCallError,
      other_output_during_drain: otherOutput,
      active_output: await active,
      removed_items: await removal,
      events,
    };
  } finally {
    first.release.resolve();
    await Promise.allSettled([active, removal]);
  }
}

async function exerciseLifecycle(client: APCore, testCase: LifecycleCase, events: string[]) {
  const moduleId = testCase.module_id;
  const probe = counter(events);
  await client.register(moduleId, probe.module);
  const active = client.call(moduleId, { hold: true });
  let lifecycle: Promise<unknown> | undefined;
  try {
    await probe.entered.done;
    if (testCase.operation === 'unregister') {
      const removed = client.registry.unregister(moduleId);
      const newCallError = await admissionClosed(client, moduleId);
      probe.release.resolve();
      const activeOutput = await active;
      return { removed, new_call_error: newCallError, active_output: activeOutput, events };
    }
    if (testCase.operation === 'shutdown') {
      let finished = false;
      lifecycle = client.shutdown().then(() => { finished = true; });
      const newCallError = await admissionClosed(client, moduleId);
      expect(finished).toBe(false);
      probe.release.resolve();
      const activeOutput = await active;
      await lifecycle;
      await client.shutdown();
      return { active_output: activeOutput, new_call_error: newCallError, events };
    }
    throw new Error(`Unknown Core lifecycle operation '${testCase.operation}'`);
  } finally {
    probe.release.resolve();
    await Promise.allSettled([active, lifecycle]);
  }
}

async function managedShutdownWaiter(client: APCore, testCase: LifecycleCase, events: string[]) {
  const moduleId = testCase.module_id;
  const probe = counter(events);
  await client.register(moduleId, probe.module);
  const running = client.call(moduleId, { hold: true });
  try {
    await probe.entered.done;
    const operation = client.startShutdown({ drainTimeoutMs: testCase.drain_timeout_ms });
    const newCallError = await admissionClosed(client, moduleId);
    const waitReport = await operation.wait(testCase.wait_timeout_ms);
    const drainTimedOut = await vi.waitFor(() => {
      const value = operation.snapshot().modules[0]?.drainTimedOut;
      expect(value).toBe(true);
      return value;
    });
    probe.release.resolve();
    const activeOutput = await running;
    await probe.unloaded.done;
    const final = await client.startShutdown().wait();
    return {
      wait_status: waitReport.status, drain_timed_out: drainTimedOut, new_call_error: newCallError,
      active_output: activeOutput, same_operation: waitReport.operationId === final.operationId,
      final_status: final.status, outcomes: final.modules.map(item => item.outcome), events,
    };
  } finally {
    probe.release.resolve();
    await Promise.allSettled([running]);
  }
}

async function managedShutdownShared(client: APCore, testCase: LifecycleCase, events: string[]) {
  await client.register(testCase.module_id, counter(events).module);
  const second = governedClient(client.registry);
  const firstOperation = client.startShutdown({ drainTimeoutMs: testCase.drain_timeout_ms });
  const secondOperation = second.startShutdown();
  let conflictError;
  try {
    second.startShutdown({ drainTimeoutMs: testCase.drain_timeout_ms! + 1 });
  } catch (error) {
    if (!(error instanceof ModuleError)) throw error;
    conflictError = error.code;
  }
  const [first, final] = await Promise.all([firstOperation.wait(), secondOperation.wait()]);
  expect(first).toEqual(final);
  return {
    same_operation: first.operationId === final.operationId, conflict_error: conflictError,
    final_status: final.status, outcomes: final.modules.map(item => item.outcome), events,
  };
}

async function managedBatch(client: APCore, testCase: LifecycleCase, events: string[]) {
  const { module_id: moduleId, other_module_id: otherId } = testCase;
  const first = counter(events, 'first');
  await client.registerMany([[moduleId, first.module], [otherId!, counter(events, 'second').module]]);
  const running = client.call(moduleId, { hold: true });
  try {
    await first.entered.done;
    const operation = client.registry.startUnregisterMany([moduleId, otherId!], {
      operationTimeoutMs: testCase.operation_timeout_ms,
    });
    await admissionClosed(client, moduleId);
    if (testCase.operation === 'managed_batch_stale_generation') {
      expect(client.registry.unregister(otherId!)).toBe(true);
      await client.register(otherId!, counter(events, 'replacement').module);
      first.release.resolve();
      await running;
      const final = await operation.wait();
      return {
        final_status: final.status, outcomes: final.modules.map(item => item.outcome),
        replacement_output: await client.call(otherId!, {}), events,
      };
    }
    const waitReport = await operation.wait(0);
    const otherOutput = await client.call(otherId!, {});
    const drainTimedOut = await vi.waitFor(() => {
      const value = operation.snapshot().modules[0]?.drainTimedOut;
      expect(value).toBe(true);
      return value;
    });
    first.release.resolve();
    const activeOutput = await running;
    const final = await operation.wait();
    return {
      wait_status: waitReport.status, drain_timed_out: drainTimedOut,
      other_output_during_drain: otherOutput, active_output: activeOutput,
      final_status: final.status, stop_reason: final.stopReason,
      outcomes: final.modules.map(item => item.outcome), other_output_after: await client.call(otherId!, {}), events,
    };
  } finally {
    first.release.resolve();
    await Promise.allSettled([running]);
  }
}

async function managedForceScope(client: APCore, testCase: LifecycleCase, events: string[]) {
  const moduleId = testCase.module_id;
  const otherId = testCase.other_module_id!;
  const target = counter(events);
  const sibling = counter(events, 'sibling');
  const cooperativeTarget = {
    ...target.module,
    async execute(_inputs: Record<string, unknown>, context: Context) {
      const cancelToken = context.cancelToken!;
      target.entered.resolve();
      await Promise.race([
        target.release.done,
        new Promise<void>((resolve) => cancelToken.signal.addEventListener('abort', () => resolve(), { once: true })),
      ]);
      cancelToken.check();
      return { count: 0 };
    },
  };
  await client.registerMany([[moduleId, cooperativeTarget], [otherId, sibling.module]]);
  const parent = new CancelToken();
  const context = Context.create(null, null, parent);
  const running = client.call(moduleId, { hold: true }, context).then(() => null, error => {
    if (!(error instanceof ModuleError)) throw error;
    return error.code;
  });
  const other = client.call(otherId, { hold: true }, context);
  try {
    await Promise.all([target.entered.done, sibling.entered.done]);
    const operation = client.startUnregisterMany([moduleId], {
      drainTimeoutMs: testCase.drain_timeout_ms, cancelGraceMs: testCase.cancel_grace_ms, onDrainTimeout: 'cancel_then_force',
    });
    const targetCancelError = await running;
    target.release.resolve();
    sibling.release.resolve();
    const [report, otherOutput] = await Promise.all([operation.wait(), other]);
    return {
      target_cancel_error: targetCancelError, parent_cancelled: parent.isCancelled,
      other_output_after: otherOutput, final_status: report.status, unload_count: events.filter(item => item === 'unload').length,
    };
  } finally {
    target.release.resolve();
    sibling.release.resolve();
    await Promise.allSettled([running, other]);
    await client.shutdown();
  }
}

it.each(cases)('$id', async (testCase) => {
  const result = await exercises[testCase.operation](governedClient(), testCase, []);
  expect(result).toEqual(testCase.expected);
});
