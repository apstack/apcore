/**
 * Core governed-vs-standard call benchmark (TypeScript/JavaScript).
 *
 * Build first: pnpm --dir typescript run build
 * Run: node typescript/benchmarks/core.mjs --iterations 20000
 */
import { performance } from 'node:perf_hooks';
import { Registry, Executor, AllowAllAuthorizer, NoopAuditSink } from '../dist/index.js';

class EchoModule {
  description = 'benchmark echo';
  inputSchema = { type: 'object' };
  outputSchema = { type: 'object' };
  annotations = null;
  async execute(_inputs, _context) {
    return {};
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

async function run(executor, iterations, warmup) {
  for (let i = 0; i < warmup; i++) {
    await executor.call('bench.echo', {}, null);
  }
  const samples = [];
  const start = performance.now();
  for (let i = 0; i < iterations; i++) {
    const t0 = performance.now();
    await executor.call('bench.echo', {}, null);
    samples.push((performance.now() - t0) * 1_000); // microseconds
  }
  const totalMs = performance.now() - start;
  samples.sort((a, b) => a - b);
  const meanUs = samples.reduce((a, b) => a + b, 0) / samples.length;
  return {
    iterations,
    total_ms: totalMs,
    mean_us: meanUs,
    p50_us: percentile(samples, 50),
    p95_us: percentile(samples, 95),
    p99_us: percentile(samples, 99),
    max_us: samples[samples.length - 1],
  };
}

const args = process.argv.slice(2);
const iterations = Number(args[args.indexOf('--iterations') + 1]) || 20000;
const warmup = Number(args[args.indexOf('--warmup') + 1]) || 2000;

const registry = new Registry();
registry.register('bench.echo', new EchoModule());

const standard = new Executor({ registry });
const governed = new Executor({
  registry,
  governed: true,
  authorizer: new AllowAllAuthorizer(),
  auditSink: new NoopAuditSink(),
});

const result = {
  language: 'typescript',
  node: process.version,
  platform: process.platform,
  iterations,
  warmup,
  standard: await run(standard, iterations, warmup),
  governed: await run(governed, iterations, warmup),
};
console.log(JSON.stringify(result, null, 2));
