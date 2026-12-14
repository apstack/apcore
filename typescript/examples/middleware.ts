/** Normalize inputs before validation and observe the audited result (APCore 0.35). */

import assert from 'node:assert/strict';
import { Type } from '@sinclair/typebox';
import { AllowAllAuthorizer, APCore, InMemoryAuditSink } from 'apcore-js';

const trace: string[] = [];
const client = new APCore({
  authorizer: new AllowAllAuthorizer(),
  auditSink: new InMemoryAuditSink(),
  normalizers: [(moduleId, inputs) => {
    if (moduleId !== 'executor.math.add') return inputs;
    return { b: 22, ...inputs };
  }],
});

client.addOutcomeObserver({
  observe(outcome) {
    const snap = outcome as { redactedOutput?: { result?: number } | null };
    trace.push(`observed ${snap.redactedOutput?.result}`);
  },
});

client.module({
  id: 'executor.math.add',
  description: 'Add two integers',
  inputSchema: Type.Object({ a: Type.Number(), b: Type.Number() }),
  outputSchema: Type.Object({ result: Type.Number() }),
  execute: (inputs) => {
    trace.push('execute');
    return { result: (inputs.a as number) + (inputs.b as number) };
  },
});

const output = await client.call('executor.math.add', { a: 20 });
assert.deepEqual(output, { result: 42 });
assert.deepEqual(trace, ['execute', 'observed 42']);
console.log(output);
