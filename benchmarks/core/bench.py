"""Core governed-vs-standard call benchmark (Python).

Run from the apcore repository root:

    python/.venv/bin/python benchmarks/core/bench.py --iterations 20000

The module body is intentionally trivial; the measurement is the PEP/schema/
audit pipeline around it, not business work.
"""

from __future__ import annotations

import argparse
import json
import platform
import statistics
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "python" / "src"))

from apcore import (  # noqa: E402
    AllowAllAuthorizer,
    Executor,
    NoopAuditSink,
    Registry,
)


class EchoModule:
    description = "benchmark echo"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}
    annotations = None

    async def execute(self, inputs, context):  # noqa: ANN001, ANN201
        del inputs, context
        return {}


def percentile(sorted_ns: list[int], p: float) -> float:
    if not sorted_ns:
        return 0.0
    index = min(len(sorted_ns) - 1, max(0, round((p / 100) * (len(sorted_ns) - 1))))
    return sorted_ns[index] / 1_000.0  # microseconds


def run(executor: Executor, iterations: int, warmup: int) -> dict[str, float]:
    for _ in range(warmup):
        executor.call("bench.echo", {}, None)

    samples: list[int] = []
    start = time.perf_counter_ns()
    for _ in range(iterations):
        t0 = time.perf_counter_ns()
        executor.call("bench.echo", {}, None)
        samples.append(time.perf_counter_ns() - t0)
    total_ns = time.perf_counter_ns() - start
    samples.sort()
    return {
        "iterations": iterations,
        "total_ms": total_ns / 1_000_000,
        "mean_us": statistics.fmean(samples) / 1_000,
        "p50_us": percentile(samples, 50),
        "p95_us": percentile(samples, 95),
        "p99_us": percentile(samples, 99),
        "max_us": samples[-1] / 1_000,
    }


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--iterations", type=int, default=20000)
    parser.add_argument("--warmup", type=int, default=2000)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    registry = Registry()
    registry.register("bench.echo", EchoModule())

    standard = Executor(registry=registry)
    governed = Executor(
        registry=registry,
        governed=True,
        authorizer=AllowAllAuthorizer(),
        audit_sink=NoopAuditSink(),
    )

    result = {
        "language": "python",
        "python": platform.python_version(),
        "platform": platform.platform(),
        "iterations": args.iterations,
        "warmup": args.warmup,
        "standard": run(standard, args.iterations, args.warmup),
        "governed": run(governed, args.iterations, args.warmup),
    }
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        for scenario in ("standard", "governed"):
            row = result[scenario]
            print(
                f"{scenario:9s} p50={row['p50_us']:.2f}us "
                f"p95={row['p95_us']:.2f}us p99={row['p99_us']:.2f}us "
                f"mean={row['mean_us']:.2f}us"
            )


if __name__ == "__main__":
    main()
