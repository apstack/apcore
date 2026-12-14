import { describe, expect, it } from 'vitest';
import { ErrorHistory, ErrorHistoryObserver } from '../src/perception/index.js';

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

describe('ErrorHistoryObserver', () => {
  it('records error outcomes with explicit errorCode', () => {
    const history = new ErrorHistory();
    const obs = new ErrorHistoryObserver(history);
    obs.observe({
      moduleId: 'mod.a',
      moduleOutcome: 'error',
      errorCode: 'MODULE_EXECUTE_ERROR',
      errorMessage: 'boom',
    });
    const entries = history.listEntries('mod.a');
    expect(entries).toHaveLength(1);
    expect(entries[0].errorCode).toBe('MODULE_EXECUTE_ERROR');
  });

  it('defaults errorCode to MODULE_EXECUTE_ERROR when moduleOutcome is error', () => {
    const history = new ErrorHistory();
    const obs = new ErrorHistoryObserver(history);
    obs.observe({
      moduleId: 'mod.a',
      moduleOutcome: 'error',
      errorCode: null,
      errorMessage: 'generic',
    });
    expect(history.listEntries('mod.a')[0]?.errorCode).toBe('MODULE_EXECUTE_ERROR');
  });

  it('ignores successful outcomes without errorCode', () => {
    const history = new ErrorHistory();
    const obs = new ErrorHistoryObserver(history);
    obs.observe({
      moduleId: 'mod.a',
      moduleOutcome: 'ok',
      errorCode: null,
      errorMessage: null,
    });
    expect(history.listEntries('mod.a')).toHaveLength(0);
  });
});
