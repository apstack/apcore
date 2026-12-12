# Core Call Baseline

A reproducible, deliberately small benchmark for the Core PEP pipeline. The
module body returns `{}`; the measurement is the governance/schema/audit
machinery around it.

## Scenarios

| Scenario | Executor | What it measures |
|---|---|---|
| `governed` | `in_memory_governed` + `AllowAllAuthorizer` + `NoopAuditSink` | Governed Assembly call path |
| `approval` | governed + `InMemoryGovernedApprovalHandler("approved")` | Approval gate + governed audit |
| `audit_failure` | governed + a sink that returns `acknowledged: false` | Fail-closed pre-dispatch abort (`AUDIT_RESERVATION_FAILED`) |
| `stream` | governed + a 32-chunk `stream()` module | First-chunk latency, total stream time, chunks/second |
| `stream_slow` | governed + the same module and a 1 ms per-chunk consumer | Elapsed time and peak chunks produced ahead of consumption |

The module, policy and audit fixtures run in memory. Host-level checks measure production policy, durable audit, and network transport.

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
- Core branch `refocus/0.35-integration`, after the host migrations

### Historical call path (µs)

The rows marked `standard` were measured on the former compatibility path before its removal.

| SDK | Scenario | p50 | p95 | p99 | mean |
|---|---|---:|---:|---:|---:|
| Python | standard | 271.29 | 302.83 | 338.96 | 274.18 |
| Python | governed | 415.33 | 462.58 | 589.42 | 421.60 |
| Python | approval | 422.58 | 461.42 | 524.46 | 426.89 |
| Python | audit_failure | 328.67 | 400.79 | 528.75 | 342.80 |
| TypeScript | standard | 11.50 | 16.33 | 32.17 | 13.27 |
| TypeScript | governed | 43.25 | 54.92 | 93.46 | 46.06 |
| TypeScript | approval | 48.17 | 61.00 | 104.25 | 51.59 |
| TypeScript | audit_failure | 36.83 | 43.54 | 62.58 | 39.25 |
| Rust | standard | 19.00 | 22.42 | 29.04 | 19.44 |
| Rust | governed | 11.50 | 11.92 | 15.12 | 11.61 |
| Rust | approval | 12.25 | 12.67 | 17.00 | 12.42 |
| Rust | audit_failure | 12.50 | 13.58 | 17.92 | 12.71 |

### Streaming (32 chunks per stream)

| SDK | Total p50 | Total p95 | Total p99 | First chunk p50 | First chunk p95 | Chunks/s |
|---|---:|---:|---:|---:|---:|---:|
| Python | 5229.38 µs | 5462.62 µs | 5635.25 µs | 311.58 µs | 400.83 µs | 6,096 |
| TypeScript | 147.54 µs | 169.88 µs | 626.33 µs | 39.67 µs | 50.08 µs | 203,635 |
| Rust | 34.38 µs | 37.79 µs | 44.62 µs | 13.21 µs | 13.79 µs | 925,283 |

### Streaming with a slow consumer (1 ms per chunk, 32 chunks)

A pull-based consumer awaits 1 ms per chunk. These historical timings measure
the paced consumption rate. Current runs also count chunks produced ahead of
the consumer while it is paused, reported as `peak_unconsumed_chunks`.

| SDK | Total p50 | Total p95 | Total p99 | Chunks/s |
|---|---:|---:|---:|---:|
| Python | 50.15 ms | 52.92 ms | 56.34 ms | 637 |
| TypeScript | 38.93 ms | 40.13 ms | 42.33 ms | 822 |
| Rust | 80.65 ms | 82.52 ms | 85.19 ms | 397 |

Process maximum RSS under the same environment (1,000 iterations, `/usr/bin/time -l`):

| SDK | Max RSS |
|---|---:|
| Python | 42.4 MB |
| Node | 115.1 MB |
| Rust | 0.9 MB |

## Interpretation

- Python's synchronous bridge dominates the 270–420 µs range; it is not a
  like-for-like comparison with the async-only TS/Rust paths.
- Rust's governed path is faster than its standard 11-step path in this harness;
  the governed engine has a shorter dispatch path, while the standard strategy
  walks the pipeline.
- The approval scenario is close to the governed call in all three SDKs when
  the handler returns an immediate approval. A pending/out-of-band flow costs an
  extra round trip and is measured by the host, not here.
- `audit_failure` measures the fail-closed abort path, not a successful call.
  All three SDKs report `AUDIT_RESERVATION_FAILED`.
- Use `stream` for chunk overhead. In `stream_slow`, the producer counter
  measures run-ahead in this pull pipeline and elapsed time measures the pace.
- These are **call-path baselines**, not a claim about business throughput. The
  module does no work.
- Memory numbers include each runtime's baseline (interpreter/JIT/runtime), not
  only Core allocations.

## Not Covered Yet

- Bounded-queue/drop policy under sustained overload.
- Cold start and package footprint.
- CI regression thresholds.
- Host-specific audit sinks (JSONL fsync, network sinks).
