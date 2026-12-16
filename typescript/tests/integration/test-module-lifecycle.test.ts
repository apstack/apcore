import { describe, expect, it, vi } from 'vitest';

import { CallbackAuthorizer } from '../../src/authorizer.js';
import { APCore, CancelToken, Context, Executor, Registry } from '../fixtures/node-host.js';

function gate() {
  let open!: () => void;
  const ready = new Promise<void>((resolve) => { open = resolve; });
  return { ready, open };
}

function moduleWith(overrides: Record<string, unknown> = {}) {
  return {
    description: 'Lifecycle probe',
    inputSchema: { type: 'object' },
    outputSchema: { type: 'object' },
    execute: () => ({}),
    ...overrides,
  };
}

describe('managed lifecycle hooks', () => {
  const moduleId = 'probe.managed_reload';

  it('joins a formerly forced legacy removal until its execution finalizes', async () => {
    const client = new APCore();
    const entered = gate();
    const finish = gate();
    const finalized = vi.fn();
    const onUnload = vi.fn();
    await client.register(moduleId, moduleWith({
      async execute() {
        entered.open();
        try { await finish.ready; return {}; } finally { finalized(); }
      },
      onUnload,
    }));
    const call = client.call(moduleId);
    await entered.ready;
    try {
      await expect(client.registry.safeUnregister(moduleId, 0)).resolves.toBe(false);
      expect(onUnload).toHaveBeenCalledOnce();
      expect(finalized).not.toHaveBeenCalled();
      const shutdown = client.startShutdown();
      await expect(shutdown.wait(10)).resolves.toMatchObject({ status: 'pending', modules: [
        { moduleId, outcome: 'forced_removed', activeAtUnload: 1, cleanupPending: true },
      ] });
      finish.open();
      await expect(shutdown.wait()).resolves.toMatchObject({ status: 'completed', modules: [
        { moduleId, outcome: 'forced_removed', cleanupPending: false },
      ] });
      expect(finalized).toHaveBeenCalledOnce();
      expect(onUnload).toHaveBeenCalledOnce();
    } finally {
      finish.open();
      await Promise.allSettled([call, client.shutdown()]);
    }
  });

  it('declines public registration after managed shutdown and waits for its cleanup', async () => {
    const client = new APCore();
    const finishLoad = gate();
    const unloading = gate();
    const finishUnload = gate();
    const published = vi.fn();
    const onUnload = vi.fn(async () => { unloading.open(); await finishUnload.ready; });
    client.registry.on('register', published);
    const registration = client.register(moduleId, moduleWith({ onLoad: () => finishLoad.ready, onUnload }));
    const shutdown = client.startShutdown();
    try {
      finishLoad.open();
      await unloading.ready;
      expect(published).not.toHaveBeenCalled();
      expect(client.registry.get(moduleId)).toBeNull();
      expect((await shutdown.wait(5)).status).toBe('pending');
      finishUnload.open();
      await expect(registration).rejects.toMatchObject({ code: 'GENERAL_INVALID_INPUT' });
      await shutdown.wait();
      expect(onUnload).toHaveBeenCalledOnce();
    } finally {
      finishLoad.open();
      finishUnload.open();
      await Promise.allSettled([registration, shutdown.wait()]);
    }
  });



  it('records an exception while retrieving the drain hook and still unloads', async () => {
    const client = new APCore();
    const onUnload = vi.fn();
    const target = moduleWith({ onUnload });
    Object.defineProperty(target, 'onDrain', { get() { throw new Error('Unable to obtain the drain hook'); } });
    await client.register(moduleId, target);
    const shutdown = client.startShutdown();
    await expect(shutdown.wait(20)).resolves.toMatchObject({ status: 'failed', modules: [
      { moduleId, outcome: 'failed', error: { phase: 'draining' } },
    ] });
    expect(onUnload).toHaveBeenCalledOnce();
  });



  it('cancels only the retired generation and reports physical cleanup after force', async () => {
    const client = new APCore();
    const entered = gate();
    const release = gate();
    const unloaded = gate();
    const parent = new CancelToken();
    await client.register(moduleId, moduleWith({
      async execute() { entered.open(); await release.ready; return {}; },
      onUnload() { unloaded.open(); },
    }));
    await client.register('probe.healthy', moduleWith());
    const context = Context.create(null, null, parent);
    const active = client.call(moduleId, {}, context);
    await entered.ready;
    try {
      const removal = client.startUnregisterMany([moduleId], {
        drainTimeoutMs: 0, cancelGraceMs: 0, onDrainTimeout: 'cancel_then_force',
      });
      await expect(active).rejects.toMatchObject({ code: 'EXECUTION_CANCELLED' });
      await unloaded.ready;
      expect(removal.snapshot()).toMatchObject({ status: 'pending', modules: [
        { outcome: 'forced_removed', activeAtUnload: 1, cleanupPending: true },
      ] });
      expect(parent.isCancelled).toBe(false);
      await expect(client.call('probe.healthy', {}, context)).resolves.toEqual({});
      release.open();
      await expect(removal.wait()).resolves.toMatchObject({ status: 'completed', modules: [
        { outcome: 'forced_removed', cleanupPending: false },
      ] });
    } finally {
      release.open();
      await Promise.allSettled([active]);
      await client.shutdown();
    }
  });




});

describe('module lifecycle through APCore', () => {
  it('rejects a reserved replacement if registry shutdown starts before publication', async () => {
    const client = new APCore();
    const original = moduleWith();
    await client.register('fixture.selected', original);
    await client.register('fixture.other', moduleWith());
    const reservation = client.registry.beginReload('fixture.selected');
    const shutdown = client.startShutdown();
    try {
      expect(() => client.registry.commitReplace(reservation, moduleWith())).toThrow();
      expect(() => client.registry.beginReload('fixture.other')).toThrow();
      client.registry.abortReload(reservation);
      expect(client.registry.get('fixture.selected')).toBe(original);
      expect(client.registry.admissionsOpen(reservation.handle)).toBe(false);
    } finally {
      await shutdown.wait();
    }
  });

  it('completes an active call before ordinary unregister releases its resources', async () => {
    const client = new APCore();
    const entered = gate();
    const finish = gate();
    let released = false;
    const onUnload = vi.fn(() => { released = true; });
    await client.register('probe.slow', moduleWith({
      async execute() {
        entered.open();
        await finish.ready;
        return { usable: !released };
      },
      onUnload,
    }));

    const call = client.call('probe.slow');
    await entered.ready;
    expect(client.registry.unregister('probe.slow')).toBe(true);
    const denied = client.call('probe.slow');
    finish.open();

    await expect(denied).rejects.toMatchObject({ code: 'MODULE_NOT_FOUND' });
    await expect(call).resolves.toEqual({ usable: true });
    expect(onUnload).toHaveBeenCalledOnce();
  });

  it('rejects a paused admission when the same module object is registered again', async () => {
    const entered = gate();
    const finish = gate();
    const execute = vi.fn(() => ({ called: true }));
    const module = moduleWith({ execute });
    const authorizer = new CallbackAuthorizer(async request => {
      if (request.phase === 'post_validation' && request.inputs?.['hold'] === true) {
        entered.open();
        await finish.ready;
      }
      return { verdict: 'allow' };
    });
    const client = new APCore({ authorizer });
    await client.register('probe.transient', module);

    const waiting = client.call('probe.transient', { hold: true });
    await entered.ready;
    try {
      expect(client.registry.unregister('probe.transient')).toBe(true);
      await client.register('probe.transient', module);
    } finally {
      finish.open();
    }

    await expect(waiting).rejects.toMatchObject({
      code: 'MODULE_RELOAD_CONFLICT',
      message: expect.stringContaining('generation stale'),
    });
    expect(execute).not.toHaveBeenCalled();
    await expect(client.call('probe.transient')).resolves.toEqual({ called: true });
  });

  it('returns false for a second safe unregister while the first awaits cleanup', async () => {
    const registry = new Registry();
    const started = gate();
    const finish = gate();
    const onUnload = vi.fn(() => {
      started.open();
      return finish.ready;
    });
    await registry.register('probe.cleanup', moduleWith({ onUnload }));
    const first = registry.safeUnregister('probe.cleanup');
    await started.ready;
    const lateHook = vi.fn();
    let result: boolean | undefined;
    const late = registry.safeUnregister('probe.cleanup', 10, lateHook).then((clean) => { result = clean; });
    await Promise.resolve();
    const resultBeforeCleanup = result;
    finish.open();

    await expect(first).resolves.toBe(true);
    await late;
    expect(resultBeforeCleanup).toBe(false);
    expect(lateHook).not.toHaveBeenCalled();
    expect(onUnload).toHaveBeenCalledOnce();
  });

  it('applies batch operations in input order and retains successful registrations on error', async () => {
    const client = new APCore();
    const hooks: string[] = [];
    const first = moduleWith({
      async onLoad() { hooks.push('first:load'); },
      onUnload() { hooks.push('first:unload'); },
    });
    const second = moduleWith({ onLoad() { hooks.push('second:load'); } });
    await expect(client.registerMany([
      ['probe.first', first],
      ['probe.first', first],
      ['probe.second', second],
    ])).rejects.toMatchObject({ code: 'DUPLICATE_MODULE_ID' });
    expect(client.listModules()).toEqual(['probe.first']);
    await client.registerMany([['probe.second', second]]);

    await expect(client.unregisterMany([
      'probe.second', 'probe.missing', 'probe.first', 'probe.first',
    ])).resolves.toEqual([true, false, true, false]);
    expect(hooks).toEqual(['first:load', 'second:load', 'first:unload']);
    expect(client.listModules()).toEqual([]);
  });

  it('stops accepting calls and awaits hidden module teardown at host shutdown', async () => {
    const client = new APCore();
    const entered = gate();
    const finish = gate();
    const unloads: string[] = [];
    await client.register('probe.hidden', moduleWith({
      annotations: { discoverable: false },
      async execute() {
        entered.open();
        await finish.ready;
        return { active: unloads.length === 0 };
      },
      async onUnload() { unloads.push('hidden'); },
    }));

    const active = client.call('probe.hidden');
    await entered.ready;
    const shutdown = client.shutdown();
    const secondShutdown = client.shutdown();
    expect(secondShutdown).toBe(shutdown);
    const denied = client.call('probe.hidden');
    finish.open();

    await expect(denied).rejects.toMatchObject({ code: 'MODULE_NOT_FOUND' });
    await expect(active).resolves.toEqual({ active: true });
    await Promise.all([shutdown, secondShutdown]);
    expect(unloads).toEqual(['hidden']);
    expect(client.registry.list({ visibility: ['public', 'hidden'] })).toEqual([]);
    expect(client).not.toHaveProperty('events');
  });

  it('cleans up a registration whose onLoad was already running at host shutdown', async () => {
    const client = new APCore();
    const finishLoad = gate();
    const unloaded = vi.fn();
    const registration = client.register('probe.compiling', moduleWith({
      onLoad: () => finishLoad.ready,
      onUnload: unloaded,
    }));

    const shutdown = client.shutdown();
    expect(() => client.register('probe.late', moduleWith())).toThrow('Registry has been shut down');
    finishLoad.open();

    await registration;
    await shutdown;
    expect(unloaded).toHaveBeenCalledOnce();
    expect(client.listModules()).toEqual([]);
  });

  it('force-unloads at the shutdown drain deadline and still waits for cleanup', async () => {
    const client = new APCore();
    const entered = gate();
    const finishCall = gate();
    const finishCleanup = gate();
    const onUnload = vi.fn(() => finishCleanup.ready);
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    vi.useFakeTimers();
    try {
      await client.register('probe.stuck', moduleWith({
        async execute() {
          entered.open();
          await finishCall.ready;
          return {};
        },
        onUnload,
      }));
      const call = client.call('probe.stuck');
      await entered.ready;
      const shutdown = client.shutdown(10);
      expect(client.shutdown()).toBe(shutdown);
      let completed = false;
      void shutdown.then(() => { completed = true; });

      await vi.advanceTimersByTimeAsync(9);
      expect(onUnload).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1);
      expect(onUnload).toHaveBeenCalledOnce();
      expect(completed).toBe(false);
      finishCleanup.open();
      await shutdown;
      expect(completed).toBe(true);
      finishCall.open();
      await call;
    } finally {
      warn.mockRestore();
      vi.useRealTimers();
    }
  });

  it('bounds the drain of a registration detached before shutdown', async () => {
    vi.useFakeTimers();
    const client = new APCore();
    const onUnload = vi.fn();
    const module = moduleWith({ onUnload });
    await client.register('probe.retiring', module);
    const release = client.registry.acquireExecution('probe.retiring', module);
    try {
      expect(client.registry.unregister('probe.retiring')).toBe(true);
      const shutdown = client.shutdown(25);
      await vi.advanceTimersByTimeAsync(24);
      expect(onUnload).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1);
      expect(onUnload).toHaveBeenCalledOnce();
      await shutdown;
    } finally {
      release();
      vi.useRealTimers();
    }
  });

  it('rejects a shutdown wait from an async unload hook while independent callers can wait', async () => {
    const client = new APCore();
    const entered = gate();
    const release = gate();
    const onUnload = vi.fn(async () => {
      await Promise.resolve();
      const own = client.startShutdown();
      expect(own.snapshot().modules[0]?.activeHook).toBe('on_unload');
      await expect(own.wait(1)).rejects.toMatchObject({ code: 'GENERAL_INVALID_INPUT' });
      await expect(client.shutdown()).rejects.toMatchObject({ code: 'GENERAL_INVALID_INPUT' });
      await expect(own.wait(0)).resolves.toMatchObject({ status: 'pending' });
      entered.open();
      await release.ready;
    });
    await client.register('probe.reentry', moduleWith({ onUnload }));
    const operation = client.startShutdown();
    try {
      await entered.ready;
      await expect(operation.wait(1)).resolves.toMatchObject({ status: 'pending' });
    } finally {
      release.open();
      await operation.wait();
    }
    expect(onUnload).toHaveBeenCalledOnce();
  });

  it('keeps the legacy drain mode when an explicit operation joins and reports its unload error', async () => {
    const client = new APCore();
    const unload = vi.fn(() => { throw new Error('private error'); });
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    await client.register('probe.failed_unload', moduleWith({ onUnload: unload }));
    try {
      const legacy = client.shutdown(23);
      expect(client.shutdown(99)).toBe(legacy);
      expect(() => client.startShutdown({ onDrainTimeout: 'continue_waiting' })).toThrow('conflicts');
      const operation = client.startShutdown();
      await expect(legacy).resolves.toBeUndefined();
      await expect(operation.wait()).resolves.toMatchObject({
        status: 'failed', error: { code: 'GENERAL_INTERNAL_ERROR', phase: 'unloading' },
        modules: [{ moduleId: 'probe.failed_unload', phase: 'done', outcome: 'failed' }],
      });
      expect(unload).toHaveBeenCalledOnce();
    } finally {
      warn.mockRestore();
    }
  });

  it('validates managed options and batch IDs before changing admission', async () => {
    const client = new APCore();
    await client.register('probe.keep', moduleWith());
    for (const options of [{ drainTimeoutMs: -1 }, { eventFlushTimeoutMs: 2_147_483_648 }, { extra: true }]) {
      expect(() => client.startShutdown(options as never)).toThrow();
    }
    expect(() => client.startUnregisterMany(['probe.keep', ''])).toThrow();
    await expect(client.call('probe.keep')).resolves.toEqual({});
    const empty = client.startUnregisterMany([], { operationTimeoutMs: 0 });
    expect(empty.snapshot()).toMatchObject({ status: 'completed', modules: [] });
    await expect(empty.wait(Number.NaN)).rejects.toMatchObject({ code: 'GENERAL_INVALID_INPUT' });
    await client.shutdown();
  });

  it('aborts just one waiter without interrupting an owned shutdown', async () => {
    const client = new APCore();
    const unloaded = vi.fn();
    const module = moduleWith({ onUnload: unloaded });
    await client.register('probe.retained_call', module);
    const release = client.registry.acquireExecution('probe.retained_call', module);
    const operation = client.startShutdown({ drainTimeoutMs: 0 });
    const controller = new AbortController();
    const reason = new Error('Stop waiting');
    const abandoned = operation.wait(10_000, controller.signal);
    const retained = operation.wait();
    try {
      controller.abort(reason);
      await expect(abandoned).rejects.toBe(reason);
      await expect(operation.wait(undefined, controller.signal)).rejects.toBe(reason);
      expect(operation.snapshot()).toMatchObject({ status: 'pending' });
      expect(unloaded).not.toHaveBeenCalled();
    } finally {
      release();
      await retained;
    }
    await expect(retained).resolves.toMatchObject({ status: 'completed', operationId: operation.snapshot().operationId });
    expect(unloaded).toHaveBeenCalledOnce();
  });
});
