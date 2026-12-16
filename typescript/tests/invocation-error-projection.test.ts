import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { Executor, ModuleError, Registry } from '../src/index.js';
import { resolveInvocationOutcome } from '../src/outcome.js';
import { findFixturesRoot } from './spec-repo.js';

interface Case {
  id: string;
  mode: 'invoke' | 'resolve';
  error_code: string;
  raw_message: string;
  expected: { code: string; message: string };
}

const fixture = JSON.parse(
  readFileSync(join(findFixturesRoot(), 'invocation_error_projection.json'), 'utf8'),
) as { test_cases: Case[] };

describe('structured invocation error projection', () => {
  it.each(fixture.test_cases)('$id', async (testCase) => {
    let outcome;
    if (testCase.mode === 'resolve') {
      outcome = resolveInvocationOutcome({
        invocationId: 'inv-1', attemptId: 'att-1', traceId: 'trace',
        executionState: 'not_executed', moduleOutcome: 'unknown', commitState: 'not_applicable',
        auditStatus: 'disabled', errorCode: testCase.error_code, errorMessage: testCase.raw_message,
      });
    } else {
      expect(testCase.mode).toBe('invoke');
      const registry = new Registry();
      await registry.register('demo.error', {
        description: 'Structured error probe',
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        execute() { throw new ModuleError(testCase.error_code, testCase.raw_message); },
      });
      const executor = new Executor({ registry, auditDisabled: true, localZeroConfig: true });
      outcome = await executor.invoke('demo.error', {});
    }
    expect(outcome.error?.code).toBe(testCase.expected.code);
    expect(outcome.error?.message).toBe(testCase.expected.message);
  });
});
