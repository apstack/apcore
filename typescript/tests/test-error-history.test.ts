import { describe, expect, it } from 'vitest';
import { Context } from '../src/context.js';
import { ModuleError, ModuleExecuteError } from '../src/errors.js';
import { ErrorHistory, ErrorHistoryPerceptionMiddleware } from '../src/perception/index.js';

it('retains the most recently observed error when history is full', () => {
  const history = new ErrorHistory({ maxEntries: 2 });
  history.record('FIRST', 'demo.probe', 'first');
  history.record('SECOND', 'demo.probe', 'second');
  history.record('FIRST', 'demo.probe', 'first');
  history.record('THIRD', 'demo.probe', 'third');

  expect(history.listEntries().map((entry) => [entry.errorCode, entry.count])).toEqual([
    ['FIRST', 2],
    ['THIRD', 1],
  ]);
});

describe('ErrorHistoryMiddleware', () => {
  it('records ModuleError on onError', () => {
    const history = new ErrorHistory();
    const mw = new ErrorHistoryPerceptionMiddleware(history);
    const ctx = Context.create();
    mw.onError('mod.a', {}, new ModuleExecuteError('mod.a', 'boom'), ctx);
    const entries = history.listEntries('mod.a');
    expect(entries).toHaveLength(1);
    expect(entries[0].errorCode).toBe('MODULE_EXECUTE_ERROR');
  });

  it('records non-ModuleError exceptions by type', () => {
    const history = new ErrorHistory();
    const mw = new ErrorHistoryPerceptionMiddleware(history);
    mw.onError('mod.a', {}, new Error('generic'), Context.create());
    expect(history.listEntries('mod.a')[0]?.errorCode).toBe('Error');
  });

  it('leaves the original failure in place', () => {
    const history = new ErrorHistory();
    const mw = new ErrorHistoryPerceptionMiddleware(history);
    expect(mw.onError('mod.a', {}, new ModuleError('E', 'msg'), Context.create())).toBeUndefined();
  });
});
