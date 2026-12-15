/**
 * Core governed-vs-standard call benchmark (TypeScript/JavaScript).
 *
 * Build first: pnpm --dir typescript run build
 * Run: node typescript/benchmarks/core.mjs --iterations 20000
 */
import { performance } from 'node:perf_hooks';
import {
  Registry,
  Executor,
  AllowAllAuthorizer,
  NoopAuditSink,
  InMemoryAuditSink,
  InMemoryGovernedApprovalHandler,
  STREAMING_MARKER,
} from '../dist/index.js';

const STREAM_CHUNKS = 32;

class EchoModule {
  description = 'benchmark echo';
  inputSchema = { type: 'object' };
  outputSchema = { type: 'object' };
  annotations = null;
  async execute(_inputs, _context) {
    return {};
  }
}

class ApprovalEchoModule extends EchoModule {
  description = 'benchmark approval echo';
  annotations = { requiresApproval: true };
}

class StreamEchoModule {
  [STREAMING_MARKER] = true;
  produced = 0;
  description = 'benchmark stream echo';
  inputSchema = { type: 'object' };
  outputSchema = { type: 'object' };
  annotations = { streaming: true };
  async execute(_inputs, _context) {
    return { count: STREAM_CHUNKS };
  }
  async *stream(_inputs, _context) {
    for (let index = 0; index < STREAM_CHUNKS; index++) {
      this.produced++;
      yield { index };
    }
  }
}

function percentile(sorted, p) {
  if (sorted.length === 0) return 0;
  const index = Math.min(
    sorted.length - 1,
    Math.max(0, Math.round((p / 100) * (sorted.length - 1))),
  );
  return sorted[index];
}

function stats(samplesUs) {
  const ordered = [...samplesUs].sort((a, b) => a - b);
  const totalUs = ordered.reduce((a, b) => a + b, 0);
  return {
    iterations: ordered.length,
    total_ms: totalUs / 1_000,
    mean_us: totalUs / ordered.length,
    p50_us: percentile(ordered, 50),
    p95_us: percentile(ordered, 95),
    p99_us: percentile(ordered, 99),
    max_us: ordered[ordered.length - 1],
  };
}

async function run(executor, iterations, warmup) {
  for (let i = 0; i < warmup; i++) {
    await executor.call('bench.echo', {}, null);
  }
  const samples = [];
  for (let i = 0; i < iterations; i++) {
    const t0 = performance.now();
    await executor.call('bench.echo', {}, null);
    samples.push((performance.now() - t0) * 1_000);
  }
  return stats(samples);
}

async function runApproval(executor, iterations, warmup) {
  for (let i = 0; i < warmup; i++) {
    await executor.call('bench.approval', {}, null);
  }
  const samples = [];
  for (let i = 0; i < iterations; i++) {
    const t0 = performance.now();
    await executor.call('bench.approval', {}, null);
    samples.push((performance.now() - t0) * 1_000);
  }
  return stats(samples);
}

async function runAuditFailure(executor, iterations, warmup) {
  const attempt = async () => {
    const t0 = performance.now();
    try {
      await executor.call('bench.echo', {}, null);
      throw new Error('an unacknowledged audit sink must deny the call');
    } catch (error) {
      if (error?.message === 'an unacknowledged audit sink must deny the call') {
        throw error;
      }
      return [performance.now() - t0, error?.code ?? 'UNKNOWN'];
    }
  };
  for (let i = 0; i < warmup; i++) await attempt();
  const samples = [];
  const codes = new Set();
  for (let i = 0; i < iterations; i++) {
    const [elapsedUs, code] = await attempt();
    samples.push(elapsedUs * 1_000);
    codes.add(code);
  }
  return { ...stats(samples), error_codes: [...codes].sort() };
}

async function runStreamSlow(executor, module, iterations) {
  const consume = async () => {
    const started = performance.now();
    const producedAtStart = module.produced;
    let chunks = 0;
    let peak = 0;
    for await (const _chunk of executor.stream('bench.stream', {}, null)) {
      chunks += 1;
      await new Promise((resolve) => setTimeout(resolve, 1));
      peak = Math.max(peak, module.produced - producedAtStart - chunks);
    }
    if (chunks !== STREAM_CHUNKS) throw new Error(`expected ${STREAM_CHUNKS} stream chunks, received ${chunks}`);
    return [performance.now() - started, peak];
  };
  for (let i = 0; i < Math.min(10, iterations); i++) await consume();
  const samples = [];
  let peak = 0;
  const wallStart = performance.now();
  for (let i = 0; i < iterations; i++) {
    const [elapsed, runPeak] = await consume();
    samples.push(elapsed * 1_000);
    peak = Math.max(peak, runPeak);
  }
  const wallMs = performance.now() - wallStart;
  return {
    ...stats(samples),
    iterations,
    chunks_per_stream: STREAM_CHUNKS,
    chunks_per_second: (iterations * STREAM_CHUNKS) / (wallMs / 1_000),
    peak_unconsumed_chunks: peak,
  };
}

async function runStream(executor, iterations, warmup) {
  const consume = async () => {
    const started = performance.now();
    let firstUs = 0;
    let chunks = 0;
    for await (const _chunk of executor.stream('bench.stream', {}, null)) {
      if (chunks === 0) firstUs = (performance.now() - started) * 1_000;
      chunks += 1;
    }
    return [firstUs, (performance.now() - started) * 1_000];
  };
  for (let i = 0; i < warmup; i++) await consume();
  const first = [];
  const totals = [];
  let chunkTotal = 0;
  const wallStart = performance.now();
  for (let i = 0; i < iterations; i++) {
    const [firstUs, totalUs] = await consume();
    first.push(firstUs);
    totals.push(totalUs);
    chunkTotal += STREAM_CHUNKS;
  }
  const wallMs = performance.now() - wallStart;
  const total = stats(totals);
  const firstOrdered = [...first].sort((a, b) => a - b);
  return {
    ...total,
    first_chunk_p50_us: percentile(firstOrdered, 50),
    first_chunk_p95_us: percentile(firstOrdered, 95),
    chunks_per_stream: STREAM_CHUNKS,
    chunks_per_second: chunkTotal / (wallMs / 1_000),
  };
}

const args = process.argv.slice(2);
const iterations = Number(args[args.indexOf('--iterations') + 1]) || 20000;
const warmup = Number(args[args.indexOf('--warmup') + 1]) || 2000;

const registry = new Registry();
registry.register('bench.echo', new EchoModule());
registry.register('bench.approval', new ApprovalEchoModule());
const streamModule = new StreamEchoModule();
registry.register('bench.stream', streamModule);

const governed = new Executor({
  registry,
  governed: true,
  authorizer: new AllowAllAuthorizer(),
  auditSink: new NoopAuditSink(),
});
const approval = new Executor({
  registry,
  governed: true,
  authorizer: new AllowAllAuthorizer(),
  auditSink: new NoopAuditSink(),
  governedApprovalHandler: new InMemoryGovernedApprovalHandler('approved'),
});
const auditFailure = new Executor({
  registry,
  governed: true,
  authorizer: new AllowAllAuthorizer(),
  auditSink: new InMemoryAuditSink({ acknowledge: false }),
});

const result = {
  language: 'typescript',
  node: process.version,
  platform: process.platform,
  iterations,
  warmup,
  governed: await run(governed, iterations, warmup),
  approval: await runApproval(approval, iterations, warmup),
  audit_failure: await runAuditFailure(auditFailure, iterations, warmup),
  stream: await runStream(governed, iterations, warmup),
  stream_slow: await runStreamSlow(governed, streamModule, Math.min(200, Math.max(20, iterations))),
};
console.log(JSON.stringify(result, null, 2));
