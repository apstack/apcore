# Core Call Baseline

A reproducible, deliberately small benchmark for the Core PEP pipeline. The module
body returns `{}`; the measurement is the governance/schema/audit machinery around
it.

## Scenarios

| Scenario | Executor | What it measures |
|---|---|---|
| `standard` | `Executor` with the default standard strategy | 11-step legacy pipeline |
| `governed` | `in_memory_governed` + `AllowAllAuthorizer` + `NoopAuditSink` | Governed Assembly call path |

No ACL, approval, or external audit sink is configured. Those are measured
separately once their fixture/host harness exists.

## Run

```bash
# Python
python/.venv/bin/python benchmarks/core/bench.py --iterations 10000 --warmup 1000

# TypeScript (build first)
pnpm --dir typescript run build
node typescript/benchmarks/core.mjs --iterations 10000 --warmup 1000

# Rust (release)
cd rust && cargo run --quiet --release --example bench_core -- 10000
```

Percentiles are per-call wall-clock microseconds, measured after a warmup. The
scripts are intentionally standalone so they do not affect normal test runs.

## Baseline — 2026-12-12

Environment:

- Apple M4 Pro, macOS 15.8.3 (24H241)
- Python 3.12, Node 26.13.1, Rust release build
- 10,000 iterations, 1,000 warmup
- Core commit: `1d3763a` (benchmark scripts added after this measurement)

| SDK | Scenario | p50 µs | p95 µs | p99 µs | mean µs |
|---|---|---:|---:|---:|---:|
| Python | standard | 183.46 | 214.83 | 250.88 | 187.56 |
| Python | governed | 323.04 | 346.33 | 387.83 | 325.77 |
| TypeScript | standard | 11.88 | 16.08 | 31.13 | 13.72 |
| TypeScript | governed | 43.42 | 62.54 | 84.79 | 47.33 |
| Rust | standard | 22.00 | 29.58 | 36.96 | 23.15 |
| Rust | governed | 12.21 | 15.12 | 15.62 | 12.58 |

Process maximum RSS under the same environment (1,000 iterations, `/usr/bin/time -l`):

| SDK | Max RSS |
|---|---:|
| Python | 42.4 MB |
| Node | 115.1 MB |
| Rust | 0.9 MB |

## Interpretation

- TypeScript has the lowest per-call cost in this harness.
- Python's synchronous bridge dominates the 180–325 µs range; it is not a
  like-for-like comparison with the async-only TS/Rust paths.
- Rust's governed path is faster than its standard 11-step path in this harness;
  the governed engine has a shorter dispatch path, while the standard strategy
  walks the pipeline.
- These are **call-path baselines**, not a claim about business throughput. The
  module does no work.
- Memory numbers include each runtime's baseline (interpreter/JIT/runtime), not
  only Core allocations.

## Not Covered Yet

- Approval-required calls (handler + credential flow).
- Audit sink failure paths and retry suppression.
- Streaming/backpressure (`stream` chunks/sec, p99 completion).
- Cold start and package footprint.
- CI regression thresholds.

Those should be added before treating this as a release gate rather than a
baseline.
