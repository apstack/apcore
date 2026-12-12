# Core Call Baseline

A reproducible, deliberately small benchmark for the Core PEP pipeline. The
module body returns `{}`; the measurement is the governance/schema/audit
machinery around it.

## Scenarios

| Scenario | Executor | What it measures |
|---|---|---|
| `standard` | `Executor` with the default standard strategy | 11-step legacy pipeline |
| `governed` | `in_memory_governed` + `AllowAllAuthorizer` + `NoopAuditSink` | Governed Assembly call path |
| `approval` | governed + `InMemoryGovernedApprovalHandler("approved")` | Approval gate + governed audit |
| `audit_failure` | governed + a sink that returns `acknowledged: false` | Fail-closed pre-dispatch abort (`AUDIT_RESERVATION_FAILED`) |
| `stream` | governed + a 32-chunk `stream()` module | First-chunk latency, total stream time, chunks/second |

No ACL, external audit sink, or slow consumer is configured. Those are host
concerns and are measured in the host repositories.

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

### Call path (µs)

| SDK | Scenario | p50 | p95 | p99 | mean |
|---|---|---:|---:|---:|---:|
| Python | standard | 274.08 | 306.54 | 375.50 | 277.58 |
| Python | governed | 417.04 | 459.88 | 543.21 | 421.99 |
| Python | approval | 420.12 | 465.25 | 595.21 | 426.94 |
| Python | audit_failure | 329.62 | 400.71 | 534.75 | 342.58 |
| TypeScript | standard | 11.33 | 16.58 | 36.92 | 13.26 |
| TypeScript | governed | 43.25 | 52.63 | 81.63 | 45.36 |
| TypeScript | approval | 47.79 | 58.92 | 106.04 | 51.14 |
| TypeScript | audit_failure | 37.08 | 43.87 | 70.92 | 39.55 |
| Rust | standard | 19.00 | 21.88 | 28.04 | 19.33 |
| Rust | governed | 11.38 | 11.79 | 14.96 | 11.51 |
| Rust | approval | 12.25 | 12.62 | 17.79 | 12.42 |
| Rust | audit_failure | 12.25 | 12.92 | 16.17 | 12.42 |

### Streaming (32 chunks per stream)

| SDK | Total p50 | Total p95 | Total p99 | First chunk p50 | First chunk p95 | Chunks/s |
|---|---:|---:|---:|---:|---:|---:|
| Python | 5331.25 µs | 5512.12 µs | 5662.67 µs | 316.38 µs | 400.38 µs | 6,001 |
| TypeScript | 144.29 µs | 167.79 µs | 587.00 µs | 38.79 µs | 49.04 µs | 195,471 |
| Rust | 26.92 µs | 29.21 µs | 36.50 µs | 26.04 µs | 28.29 µs | 1,198,848 |

Process maximum RSS under the same environment (1,000 iterations, `/usr/bin/time -l`):

| SDK | Max RSS |
|---|---:|
| Python | 42.4 MB |
| Node | 115.1 MB |
| Rust | 0.9 MB |

## Interpretation

- TypeScript has the lowest per-call cost in this harness.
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
- The stream baseline uses a fast consumer. It measures the governed stream
  path and chunk overhead, not a slow-consumer backpressure stress test.
- These are **call-path baselines**, not a claim about business throughput. The
  module does no work.
- Memory numbers include each runtime's baseline (interpreter/JIT/runtime), not
  only Core allocations.

## Not Covered Yet

- Slow-consumer backpressure (bounded queue, drop/block policy).
- Cold start and package footprint.
- CI regression thresholds.
- Host-specific audit sinks (JSONL fsync, network sinks).
