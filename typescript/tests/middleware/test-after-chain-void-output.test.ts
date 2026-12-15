/**
 * OutcomeObserver handling for successful outputs and invalid empty results.
 */

import { AllowAllAuthorizer as LocalTestAuthorizer } from '../../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../../src/audit.js';
import { describe, it, expect } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Registry } from '../../src/registry/registry.js';
import { Executor } from '../../src/executor.js';
import type { OutcomeObserver } from '../../src/resources.js';

class Recorder implements OutcomeObserver {
  readonly okOutputs: Array<Record<string, unknown>> = [];
  readonly errorCodes: string[] = [];

  observe(redactedOutcome: unknown): void {
    const snap = redactedOutcome as {
      moduleOutcome: string;
      errorCode: string | null;
      redactedOutput: Record<string, unknown> | null;
    };
    if (snap.errorCode !== null || snap.moduleOutcome === 'error') {
      this.errorCodes.push(snap.errorCode ?? 'UNKNOWN');
    } else if (snap.redactedOutput !== null) {
      this.okOutputs.push(snap.redactedOutput);
    }
  }
}

class Mutator implements OutcomeObserver {
  observe(redactedOutcome: unknown): void {
    const snap = redactedOutcome as { redactedOutput: Record<string, unknown> | null };
    if (snap.redactedOutput) {
      snap.redactedOutput['replaced'] = true;
    }
  }
}

/** A module whose `execute` returns nothing at all. */
const VOID_MODULE = {
  inputSchema: Type.Object({}),
  outputSchema: Type.Object({}),
  description: 'returns nothing',
  execute: () => {
    /* void */
  },
};

const VALUE_MODULE = {
  inputSchema: Type.Object({}),
  outputSchema: Type.Object({ ok: Type.Boolean() }),
  description: 'returns a value',
  execute: () => ({ ok: true }),
};

function build() {
  const registry = new Registry();
  const executor = new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
  registry.registerInternal('executor.demo.void', VOID_MODULE);
  registry.registerInternal('executor.demo.value', VALUE_MODULE);
  return { registry, executor };
}

describe('outcome observer receives only valid execution outcomes', () => {
  it('a missing output records an error outcome and no ok output', async () => {
    const { executor } = build();
    const obs = new Recorder();
    executor.addOutcomeObserver(obs);

    await expect(executor.call('executor.demo.void', {}))
      .rejects.toMatchObject({ code: 'MODULE_EXECUTE_ERROR' });

    expect(obs.okOutputs).toHaveLength(0);
    expect(obs.errorCodes).toEqual(['MODULE_EXECUTE_ERROR']);
  });

  it('keeps the validated result when an outcome observer mutates its detached snapshot', async () => {
    const { executor } = build();
    executor.addOutcomeObserver(new Mutator());

    const result = await executor.call('executor.demo.value', {});
    expect(result).toEqual({ ok: true });
  });

  it('a module that does return a value is unaffected', async () => {
    const { executor } = build();
    const obs = new Recorder();
    executor.addOutcomeObserver(obs);

    const result = await executor.call('executor.demo.value', {});
    expect(result).toEqual({ ok: true });
    expect(obs.okOutputs).toEqual([{ ok: true }]);
  });

  it('validate() skips outcome observers — the execute step never ran', async () => {
    const { executor } = build();
    const obs = new Recorder();
    executor.addOutcomeObserver(obs);

    await executor.validate('executor.demo.void', {});
    expect(obs.okOutputs).toHaveLength(0);
    expect(obs.errorCodes).toHaveLength(0);
  });

  it('streaming notifies outcome observer once, in Phase 3, over the accumulated output', async () => {
    const { registry, executor } = build();
    const obs = new Recorder();
    executor.addOutcomeObserver(obs);
    registry.registerInternal('executor.demo.stream', {
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ n: Type.Number() }),
      description: 'streams',
      annotations: { streaming: true },
      stream: async function* () {
        yield { n: 1 };
      },
      execute: () => ({ n: 1 }),
    });

    for await (const _chunk of executor.stream('executor.demo.stream', {})) {
      /* drain */
    }
    expect(obs.okOutputs).toEqual([{ n: 1 }]);
  });
});
