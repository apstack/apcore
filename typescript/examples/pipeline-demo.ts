/**
 * Demonstrate the fixed 11-step governed PEP introspection and read-only trace (APCore 0.35).
 *
 * Run: node examples/pipeline-demo.ts
 */

import { AllowAllAuthorizer, APCore, InMemoryAuditSink } from 'apcore-js';
import { Type } from '@sinclair/typebox';

const client = new APCore({
  authorizer: new AllowAllAuthorizer(),
  auditSink: new InMemoryAuditSink(),
});

client.module({
  id: 'math.add',
  description: 'Add two integers',
  inputSchema: Type.Object({ a: Type.Number(), b: Type.Number() }),
  outputSchema: Type.Object({ sum: Type.Number() }),
  execute: (inputs) => ({ sum: (inputs.a as number) + (inputs.b as number) }),
});

console.log('\n=== Section 1: Read-only pipeline introspection ===');
const info = client.executor.describePipeline();
console.log(`pipeline: ${info.name} (steps: ${info.stepCount})`);

console.log('\n=== Section 2: Governed execution with trace ===');
const [result, trace] = await client.executor.callWithTrace('math.add', { a: 10, b: 5 });
console.log(`result: ${JSON.stringify(result)}`);
console.log(`steps recorded: ${trace.steps.map((s) => s.name).join(' -> ')}`);
