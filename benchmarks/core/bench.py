"""Core governed-vs-standard call benchmark (Python).

Run from the apcore repository root:

    python/.venv/bin/python benchmarks/core/bench.py --iterations 20000

The module body is intentionally trivial; the measurement is the PEP/schema/
audit pipeline around it, not business work.
"""

from __future__ import annotations

import argparse
import asyncio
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
    AuditAck,
    Executor,
    InMemoryAuditSink,
    InMemoryGovernedApprovalHandler,
    ModuleAnnotations,
    ModuleError,
    NoopAuditSink,
    Registry,
)

STREAM_CHUNKS = 32


class EchoModule:
    description = "benchmark echo"
    input_schema = {"type": "object"}
    output_schema = {"type": "object"}
    annotations = None

    async def execute(self, inputs, context):  # noqa: ANN001, ANN201
        del inputs, context
        return {}


class ApprovalEchoModule(EchoModule):
    description = "benchmark approval echo"
    annotations = ModuleAnnotations(requires_approval=True)


class StreamEchoModule:
    description = "benchmark stream echo"
    input_schema = {"type": "object"}
    output_schema = None
    annotations = ModuleAnnotations(streaming=True)

    def __init__(self) -> None:
        self.produced = 0

    async def execute(self, inputs, context):  # noqa: ANN001, ANN201
        del inputs, context
        return {"count": STREAM_CHUNKS}

    async def stream(self, inputs, context):  # noqa: ANN001, ANN201
        del inputs, context
        for index in range(STREAM_CHUNKS):
            self.produced += 1
            yield {"index": index}


class RejectingAuditSink:
    """Fail-closed sink: records but never acknowledges."""

    async def record(self, entry):  # noqa: ANN001, ANN201
        return AuditAck(acknowledged=False, record_id=entry.audit_id)


def percentile(sorted_ns: list[int], p: float) -> float:
    if not sorted_ns:
        return 0.0
    index = min(len(sorted_ns) - 1, max(0, round((p / 100) * (len(sorted_ns) - 1))))
    return sorted_ns[index] / 1_000.0  # microseconds


def stats(samples_ns: list[int]) -> dict[str, float]:
    ordered = sorted(samples_ns)
    return {
        "iterations": len(ordered),
        "total_ms": sum(ordered) / 1_000_000,
        "mean_us": statistics.fmean(ordered) / 1_000,
        "p50_us": percentile(ordered, 50),
        "p95_us": percentile(ordered, 95),
        "p99_us": percentile(ordered, 99),
        "max_us": ordered[-1] / 1_000,
    }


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
    result = stats(samples)
    result["iterations"] = iterations
    result["total_ms"] = total_ns / 1_000_000
    return result


def run_approval(executor: Executor, iterations: int, warmup: int) -> dict[str, float]:
    for _ in range(warmup):
        executor.call("bench.approval", {}, None)

    samples: list[int] = []
    for _ in range(iterations):
        t0 = time.perf_counter_ns()
        executor.call("bench.approval", {}, None)
        samples.append(time.perf_counter_ns() - t0)
    result = stats(samples)
    result["iterations"] = iterations
    return result


def run_audit_failure(executor: Executor, iterations: int, warmup: int) -> dict[str, float]:
    for _ in range(warmup):
        try:
            executor.call("bench.echo", {}, None)
        except ModuleError:
            pass

    samples: list[int] = []
    observed: set[str] = set()
    for _ in range(iterations):
        t0 = time.perf_counter_ns()
        try:
            executor.call("bench.echo", {}, None)
        except ModuleError as error:
            observed.add(error.code)
        else:  # pragma: no cover - the fixture must fail closed
            raise AssertionError("an unacknowledged audit sink must deny the call")
        samples.append(time.perf_counter_ns() - t0)
    result = stats(samples)
    result["iterations"] = iterations
    result["error_codes"] = sorted(observed)
    return result


async def run_stream_slow(executor: Executor, module: StreamEchoModule, iterations: int) -> dict[str, float]:
    """Measure production ahead of a consumer sleeping 1 ms per chunk."""

    async def consume() -> tuple[int, int]:
        started = time.perf_counter_ns()
        produced_at_start = module.produced
        consumed = peak = 0
        async for _chunk in executor.stream("bench.stream", {}, None):
            consumed += 1
            await asyncio.sleep(0.001)
            peak = max(peak, module.produced - produced_at_start - consumed)
        if consumed != STREAM_CHUNKS:
            raise AssertionError(f"expected {STREAM_CHUNKS} stream chunks, received {consumed}")
        return time.perf_counter_ns() - started, peak

    for _ in range(min(10, iterations)):
        await consume()

    samples: list[int] = []
    peak = 0
    wall_start = time.perf_counter_ns()
    for _ in range(iterations):
        elapsed, run_peak = await consume()
        samples.append(elapsed)
        peak = max(peak, run_peak)
    wall_ns = time.perf_counter_ns() - wall_start
    total = stats(samples)
    total["iterations"] = iterations
    total["chunks_per_stream"] = STREAM_CHUNKS
    total["chunks_per_second"] = (iterations * STREAM_CHUNKS) / (wall_ns / 1_000_000_000)
    total["peak_unconsumed_chunks"] = peak
    return total


async def run_stream(executor: Executor, iterations: int, warmup: int) -> dict[str, float]:
    async def consume() -> tuple[int, int]:
        first_ns = 0
        started = time.perf_counter_ns()
        chunks = 0
        async for _chunk in executor.stream("bench.stream", {}, None):
            if chunks == 0:
                first_ns = time.perf_counter_ns() - started
            chunks += 1
        return first_ns, time.perf_counter_ns() - started

    for _ in range(warmup):
        await consume()

    first_samples: list[int] = []
    total_samples: list[int] = []
    chunk_total = 0
    wall_start = time.perf_counter_ns()
    for _ in range(iterations):
        first_ns, total_ns = await consume()
        first_samples.append(first_ns)
        total_samples.append(total_ns)
        chunk_total += STREAM_CHUNKS
    wall_ns = time.perf_counter_ns() - wall_start
    total = stats(total_samples)
    total["first_chunk_p50_us"] = percentile(sorted(first_samples), 50)
    total["first_chunk_p95_us"] = percentile(sorted(first_samples), 95)
    total["chunks_per_stream"] = STREAM_CHUNKS
    total["chunks_per_second"] = chunk_total / (wall_ns / 1_000_000_000)
    return total


async def main_async() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--iterations", type=int, default=20000)
    parser.add_argument("--warmup", type=int, default=2000)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    registry = Registry()
    registry.register("bench.echo", EchoModule())
    registry.register("bench.approval", ApprovalEchoModule())
    stream_module = StreamEchoModule()
    registry.register("bench.stream", stream_module)

    governed = Executor(
        registry=registry,
        governed=True,
        authorizer=AllowAllAuthorizer(),
        audit_sink=NoopAuditSink(),
    )
    approval = Executor(
        registry=registry,
        governed=True,
        authorizer=AllowAllAuthorizer(),
        audit_sink=NoopAuditSink(),
        governed_approval_handler=InMemoryGovernedApprovalHandler(default_decision="approved"),
    )
    audit_failure = Executor(
        registry=registry,
        governed=True,
        authorizer=AllowAllAuthorizer(),
        audit_sink=RejectingAuditSink(),
    )

    result = {
        "language": "python",
        "python": platform.python_version(),
        "platform": platform.platform(),
        "iterations": args.iterations,
        "warmup": args.warmup,
        "governed": run(governed, args.iterations, args.warmup),
        "approval": run_approval(approval, args.iterations, args.warmup),
        "audit_failure": run_audit_failure(audit_failure, args.iterations, args.warmup),
        "stream": await run_stream(governed, args.iterations, args.warmup),
        "stream_slow": await run_stream_slow(governed, stream_module, min(200, max(20, args.iterations))),
    }
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        for scenario in (
            "governed",
            "approval",
            "audit_failure",
            "stream",
            "stream_slow",
        ):
            row = result[scenario]
            print(
                f"{scenario:13s} p50={row['p50_us']:.2f}us "
                f"p95={row['p95_us']:.2f}us p99={row['p99_us']:.2f}us "
                f"mean={row['mean_us']:.2f}us"
            )
        print(f"stream_slow peak_unconsumed_chunks={result['stream_slow']['peak_unconsumed_chunks']}")


def main() -> None:
    asyncio.run(main_async())


if __name__ == "__main__":
    main()
