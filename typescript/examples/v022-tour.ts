// examples/v022-tour.ts — Tour of Core typed context, streaming, observers, and async registry
// Run: node examples/v022-tour.ts

import { Type } from '@sinclair/typebox';
import {
  AllowAllAuthorizer,
  APCore,
  Context,
  ContextKey,
  FunctionModule,
  InMemoryAuditSink,
  isStreamingModule,
  Registry,
  STREAMING_MARKER,
  type OutcomeObserver,
  type StreamingModule,
} from 'apcore-js';

console.log('\n--- 1. ContextKey<T> typed context state ---');
const RequestIdKey = new ContextKey<string>('demo.requestId');
const RetryCountKey = new ContextKey<number>('demo.retryCount');

const ctx1 = Context.create();
RequestIdKey.set(ctx1, 'req-abc-123');
RetryCountKey.set(ctx1, 0);

console.log('requestId =', RequestIdKey.get(ctx1));
console.log('retryCount exists:', RetryCountKey.exists(ctx1));
const Scoped = RequestIdKey.scoped('sub');
console.log('scoped key name:', Scoped['name']);

console.log('\n--- 2. StreamingModule interface ---');
class Counter implements StreamingModule {
  readonly moduleId = 'demo.counter';
  readonly description = 'Streams integers 0..n-1';
  readonly inputSchema = Type.Object({ n: Type.Number() });
  readonly outputSchema = Type.Object({ value: Type.Number() });
  readonly [STREAMING_MARKER] = true as const;

  async execute(_inputs: Record<string, unknown>, _context: Context): Promise<Record<string, unknown>> {
    throw new Error('Use stream()');
  }

  async *stream(
    inputs: Record<string, unknown>,
    _context: Context,
  ): AsyncGenerator<Record<string, unknown>> {
    const n = inputs['n'] as number;
    for (let i = 0; i < n; i++) {
      yield { value: i };
    }
  }
}
const counter = new Counter();
console.log('isStreamingModule(counter) =', isStreamingModule(counter));
for await (const chunk of counter.stream({ n: 3 }, Context.create())) {
  console.log('  chunk:', chunk);
}

console.log('\n--- 3. Step 11 OutcomeObserver ---');
const timingObserver: OutcomeObserver = {
  observe(outcome) {
    const snap = outcome as { moduleId?: string; durationMs?: number };
    console.log('  observed module:', snap.moduleId, 'durationMs:', snap.durationMs);
  },
};

console.log('\n--- 4. Registry async deferred-publish ---');
const reg = new Registry();
class SlowLoader extends FunctionModule {
  constructor() {
    super({
      moduleId: 'demo.slow',
      description: 'Module with async onLoad',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ ok: Type.Boolean() }),
      execute: () => ({ ok: true }),
    });
  }
  async onLoad(): Promise<void> {
    await new Promise((r) => setTimeout(r, 50));
  }
}
const loadPromise = reg.register('demo.slow', new SlowLoader());
console.log('Before await: has(demo.slow) =', reg.has('demo.slow'));
await loadPromise;
console.log('After  await: has(demo.slow) =', reg.has('demo.slow'));

const client = new APCore({
  registry: reg,
  authorizer: new AllowAllAuthorizer(),
  auditSink: new InMemoryAuditSink(),
  outcomeObservers: [timingObserver],
});
await client.call('demo.slow', {});

console.log('\nCore tour complete.');
