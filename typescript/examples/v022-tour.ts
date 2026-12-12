// examples/v022-tour.ts — Tour of v0.22.0 features
// Run: node examples/v022-tour.ts   (Node 23+, or 22.6+ with --experimental-strip-types)
//      npx tsx examples/v022-tour.ts  (any Node)
// The file is an ESM module using top-level await; ts-node is not a dependency
// of this repo.
//
// Demonstrates four Core APIs in a single runnable script.

import { AllowAllAuthorizer, NoopAuditSink } from 'apcore-js';
import { Type } from '@sinclair/typebox';
import {
  APCore,
  Context,
  ContextKey,
  FunctionModule,
  isStreamingModule,
  MiddlewareManager,
  Middleware,
  Registry,
  STREAMING_MARKER,
  type StreamingModule,
} from 'apcore-js';

// ---------------------------------------------------------------------------
// 1. ContextKey<T> typed context state (#63)
// ---------------------------------------------------------------------------
console.log('\n--- 1. ContextKey<T> typed context state (#63) ---');
const RequestIdKey = new ContextKey<string>('demo.requestId');
const RetryCountKey = new ContextKey<number>('demo.retryCount');

const ctx1 = Context.create();
RequestIdKey.set(ctx1, 'req-abc-123');
RetryCountKey.set(ctx1, 0);

console.log('requestId =', RequestIdKey.get(ctx1));
console.log('retryCount exists:', RetryCountKey.exists(ctx1));
const Scoped = RequestIdKey.scoped('sub');
console.log('scoped key name:', Scoped['name']);

// ---------------------------------------------------------------------------
// 2. StreamingModule interface (#62)
// ---------------------------------------------------------------------------
console.log('\n--- 2. StreamingModule interface (#62) ---');
class Counter implements StreamingModule {
  readonly moduleId = 'demo.counter';
  readonly description = 'Streams integers 0..n-1';
  readonly inputSchema = Type.Object({ n: Type.Number() });
  readonly outputSchema = Type.Object({ value: Type.Number() });
  readonly [STREAMING_MARKER] = true as const;

  // eslint-disable-next-line @typescript-eslint/no-unused-vars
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

// ---------------------------------------------------------------------------
// 3. Middleware duplicate detection (#64)
// ---------------------------------------------------------------------------
console.log('\n--- 3. Middleware duplicate detection (#64) ---');
const mgr = new MiddlewareManager();
class TimingMw extends Middleware {
  override before(
    _moduleId: string,
    _inputs: Record<string, unknown>,
    _context: Context,
  ): null {
    return null;
  }
}
mgr.add(new TimingMw());
// Duplicate identity (default: constructor name). Detection WARNS — it does not
// throw — so an existing application never breaks on an accidental double
// registration; the console.warn carries both registration sites.
mgr.add(new TimingMw());
console.log('Duplicate TimingMw registered — see the [apcore:middleware] warning above.');
mgr.add(new TimingMw(), { allowDuplicate: true });
console.log('Two TimingMw instances coexist via allowDuplicate.');
mgr.add(new TimingMw(), { identityKey: 'metrics-timing' });
console.log('Third TimingMw registered under custom identityKey.');

// ---------------------------------------------------------------------------
// 4. Registry async deferred-publish (#65)
// ---------------------------------------------------------------------------
console.log('\n--- 4. Registry async deferred-publish (#65) ---');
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
  // TODO: in production, async onLoad typically warms caches, opens
  // connection pools, or fetches remote schemas.
  async onLoad(): Promise<void> {
    await new Promise((r) => setTimeout(r, 50));
  }
}
const loadPromise = reg.register('demo.slow', new SlowLoader());
console.log('Before await: has(demo.slow) =', reg.has('demo.slow')); // false — deferred
await loadPromise;
console.log('After  await: has(demo.slow) =', reg.has('demo.slow')); // true

// Touch APCore to demonstrate end-to-end client wiring is unchanged.
const _client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new NoopAuditSink() });
void _client; // suppress unused

console.log('\nv0.22.0 tour complete.');
