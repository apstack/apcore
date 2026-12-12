---
description: "MetricsCollector and MetricsMiddleware, Prometheus export, per-module usage tracking and push export, and threshold alerts."
---

# Metrics and Usage

!!! info "0.35 Architecture Transition"
    This page documents current `0.34.x` behavior. In `apcore 0.35.0`, `UsageCollector` + `UsageMiddleware` and `ThresholdAlertMiddleware` (renamed from `PlatformNotifyMiddleware`) remain in **Core under `perception/`** as opt-in, bounded-memory, zero-I/O components (subject to `0.35` field validation before `1.0` freeze). `MetricsCollector`, Prometheus export, `UsageExporter`, and optional persistent storage migrate to **`apcore-kit/ops`**; Core `StorageBackend` is **retired**. See [0.35 Migration Ledger](../spec/0.35-migration-ledger.md).

> **Normative spec:** [Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/) and the [Kit System Module Specification](https://apcore-kit.apstack.org/spec/system-modules/#usage-module-output-contract). This page describes the historical `0.34.x` implementation; it is retained for migration context.

apcore has two collectors for call statistics:

- **`MetricsCollector`** tracks Prometheus-style counters and histograms fed by `MetricsMiddleware`. The health modules and the Prometheus renderer read these metrics.
- **`UsageCollector`** groups per-module call records in hourly buckets. The usage modules, the Prometheus renderer, and `PeriodicUsageExporter` read these records.

`observability.metrics.enabled` and `observability.metrics.exporter` are inert (see [Which config keys work](./observability.md#which-config-keys-work)), so `MetricsMiddleware` is never installed automatically — construct `MetricsCollector` and add `MetricsMiddleware` yourself. When [system modules](./system-modules.md) are enabled, they create `UsageCollector`, `ErrorHistory`, and their middlewares, and honor `sys_modules.usage.retention_hours` and `sys_modules.usage.bucketing_strategy` (`hourly`).

## MetricsCollector

The collector holds counters and histograms keyed by metric name and label set, behind a lock. The standard apcore metrics ([§10.3](../spec/protocol-spec.md#103-metrics)):

| Metric | Type | Labels | Recorded by |
|---|---|---|---|
| `apcore_module_calls_total` | counter | `module_id`, `status` (`success` / `error`) | `increment_calls(module_id, status)` |
| `apcore_module_errors_total` | counter | `module_id`, `error_code` | `increment_errors(module_id, error_code)` |
| `apcore_module_duration_seconds` | histogram | `module_id` | `observe_duration(module_id, seconds)` |

| Method (Python / TypeScript) | Rust | Behaviour |
|---|---|---|
| `increment(name, labels, amount=1)` | `increment(name, labels, amount: f64)` | Add to a counter |
| `observe(name, labels, value)` | `observe(name, labels, value)` | Record a histogram observation; every bucket `>= value` and the `+Inf` bucket are incremented |
| `snapshot()` | `snapshot()` → `serde_json::Value` | Counters and histogram sums, counts and buckets |
| `reset()` | `reset()` | Clear all state |
| `export_prometheus()` / `exportPrometheus()` | `export_prometheus()` | Prometheus text exposition with `# HELP` / `# TYPE` lines, `_bucket`, `_sum`, `_count` |

Construction: Python `MetricsCollector(buckets=None)`; TypeScript `new MetricsCollector({ buckets })` or `new MetricsCollector([...buckets])`; Rust `MetricsCollector::new()`. The default histogram buckets (seconds) are `0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10, 30, 60`; custom buckets are Python and TypeScript only. A Rust `MetricsCollector` is a cheap handle over shared state, so clones feed the same counters.

**p99 from a histogram.** The health modules and `ThresholdAlertMiddleware` estimate p99 latency from the duration histogram by nearest rank over the bucket ladder. When every observation lies beyond the largest finite bucket, the estimate is that largest finite bound, never `0` (D-106) — a zero would report the slowest modules as the fastest and silence latency alerts for exactly those modules.

### MetricsMiddleware

`MetricsMiddleware(collector)` records one `apcore_module_calls_total` increment and one duration observation per call, and on failure also increments `apcore_module_errors_total` with the error's code (`ModuleError.code`, or the exception type name for other errors). Start times are kept per call, so nested calls are measured independently.

The [Observability quick start](./observability.md#quick-start) and the [Prometheus example](#prometheus-export) below show it registered on a client.

## Prometheus export

Render the current collectors to Prometheus text and pass the render callback to
the [APCore Kit Toolkit HTTP listener](https://apcore-kit.apstack.org/toolkit/).
It serves `GET /metrics`, `GET /healthz`, and `GET /readyz`. Mark the listener
ready after the application finishes startup.

The usage collector adds the rolling `apcore_usage_calls_24h` gauge, error
rate, and latency percentiles. Use the cumulative `apcore_module_calls_total`
counter for `rate()` or `increase()`.

=== "Python"
    ```python
    from apcore.perception import UsageCollector
    from apcore_kit.ops import MetricsCollector, render_prometheus_metrics

    metrics = MetricsCollector()
    usage = UsageCollector()
    print(render_prometheus_metrics(metrics, usage))
    ```

=== "TypeScript"
    ```typescript
    import { MetricsCollector, renderPrometheusMetrics } from "apcore-kit/ops";
    import { UsageCollector } from "apcore-js/perception";

    const metrics = new MetricsCollector();
    const usage = new UsageCollector();
    console.log(renderPrometheusMetrics(metrics, usage));
    ```

=== "Rust"
    ```rust
    use apcore::perception::UsageCollector;
    use apcore_kit::ops::{render_prometheus_metrics, MetricsCollector};

    fn main() {
        let metrics = MetricsCollector::new();
        let usage = UsageCollector::new();
        print!("{}", render_prometheus_metrics(&metrics, Some(&usage)));
    }
    ```

For Prometheus Operator auto-discovery, bind to an address the scraper can reach and add these pod annotations.

```yaml
annotations:
  prometheus.io/scrape: "true"
  prometheus.io/port: "9090"
  prometheus.io/path: "/metrics"
```

## Usage collector

`UsageCollector` records one entry per call — caller, latency, success — into UTC hourly buckets, and aggregates them on demand for the `system.usage.summary` and `system.usage.module` modules. `UsageMiddleware(collector)` feeds it: it notes the start time in `before()` and records success or failure with the elapsed latency in `after()` / `on_error()`. A call with no caller identity is recorded under the caller id `"unknown"`.

| Operation | Python | TypeScript | Rust |
|---|---|---|---|
| Construct | `UsageCollector(retention_hours=168, max_records_per_bucket=10000)` | `new UsageCollector({ retentionHours, maxRecordsPerBucket })` | `UsageCollector::new()`; 168 hourly buckets retained |
| Record | `record(module_id, caller_id, latency_ms, success, timestamp=None)` | `record(moduleId, callerId, latencyMs, success, timestamp?)` | `record(module_id, caller_id: Option<&str>, latency_ms, success)`; `record_at(…, when)` |
| All modules | `get_summary(period="24h")` → `list[ModuleUsageSummary]` | `getSummary(period)` | `get_summary_for_period(Option<Duration>)` → `Vec<UsageStats>` |
| One module | `get_module(module_id, period="24h")` → `ModuleUsageDetail` | `getModule(moduleId, period)` | `get_module_summary_for_period(module_id, Option<Duration>)` |
| Raw latencies / p99 | `get_latencies(module_id, period="24h")` | `getLatencies(moduleId, period)` | `get_p99_latency_ms_for_period(module_id, Option<Duration>)` |

Recording never raises — it runs on every call. The values the usage modules report are pinned by [§6.7.1](../spec/protocol-spec.md#671-usage-module-output-contract):

| Concern | Rule |
|---|---|
| Hourly bucket key | `YYYY-MM-DDTHH` in UTC (e.g. `2026-03-08T14`), emitted verbatim as `hourly_distribution[].hour` |
| `period` | Matches `^[1-9][0-9]*[hd]$`; every accessor filters records to `[now − period, now]` ([§6.7.1.1](../spec/protocol-spec.md#6711-period-is-a-filter-not-an-echo)). An invalid period is rejected; at the module boundary it is `SCHEMA_VALIDATION_ERROR`. |
| p99 | Nearest rank: `sorted[min(ceil(0.99·N), N) − 1]`, no interpolation, `0` for no samples |
| Trend | Current vs previous period: `> 1.2` rising, `< 0.8` declining, `new` / `inactive` for the zero cases, otherwise `stable` |

A module with no recorded calls is not an error: it reports zero counts, a zero-filled `hourly_distribution` and the `new` / `inactive` trend classifications.

## UsageExporter (push-style)

A Prometheus listener answers scrape requests. `PeriodicUsageExporter` polls a `UsageCollector` and passes each summary to a host-supplied `UsageExporter`. The built-in `NoopUsageExporter` discards summaries.

| | Exporter interface | Driver |
|---|---|---|
| Python | protocol with synchronous `export(summary: dict)` and `shutdown()`; `summary` is `{"modules": [...]}` for the last hour | `PeriodicUsageExporter(collector, exporter, interval_seconds=3600.0, period="1h")`; `await start()`, `await stop()` |
| TypeScript | `export(summary)` and `shutdown()`, each may return a `Promise`; `summary` is `{ modules: [...] }` for the last 24 hours | `new PeriodicUsageExporter(collector, exporter, intervalMs = 3_600_000)`; `start()`, `await stop()` |
| Rust | async trait: `export(&Value) -> Result<(), ModuleError>`, `shutdown()`; `summary` is a JSON array of every module's all-time `UsageStats` | `PeriodicUsageExporter::new(Arc<UsageCollector>, Arc<dyn UsageExporter>, Duration)`; `start().await`, `stop().await` |

- The first export happens one interval after `start()`; `start()` on a running driver does nothing.
- An `export()` failure is logged and the loop continues.
- `stop()` ends the loop and calls `exporter.shutdown()` exactly once. It is idempotent, and before `start()` it does nothing.

=== "Python"
    ```python
    import asyncio
    from typing import Any

    from apcore.perception import UsageCollector
    from apcore_kit.ops import PeriodicUsageExporter


    class PrintUsageExporter:
        def export(self, summary: dict[str, Any]) -> None:
            # Send to your sink here. Do not raise: failures should be logged.
            print(f"{len(summary['modules'])} modules")

        def shutdown(self) -> None:
            pass  # close connections, flush buffers


    async def main() -> None:
        collector = UsageCollector()
        periodic = PeriodicUsageExporter(collector, PrintUsageExporter(), interval_seconds=3600)
        await periodic.start()
        # ... application runs ...
        await periodic.stop()  # calls PrintUsageExporter.shutdown()


    asyncio.run(main())
    ```

=== "TypeScript"
    ```typescript
    import { PeriodicUsageExporter, type UsageExporter } from "apcore-kit/ops";
    import { UsageCollector } from "apcore-js/perception";

    class PrintUsageExporter implements UsageExporter {
      async export(summary: Record<string, unknown>): Promise<void> {
        // Send to your sink here.
        console.log(summary);
      }

      async shutdown(): Promise<void> {
        // Close connections, flush buffers.
      }
    }

    const collector = new UsageCollector();
    const periodic = new PeriodicUsageExporter(collector, new PrintUsageExporter(), 3_600_000);
    periodic.start();
    // ... application runs ...
    await periodic.stop(); // awaits PrintUsageExporter.shutdown()
    ```

=== "Rust"
    ```rust
    use std::sync::Arc;
    use std::time::Duration;

    use apcore::errors::ModuleError;
    use apcore::perception::UsageCollector;
    use apcore_kit::ops::{PeriodicUsageExporter, UsageExporter};
    use async_trait::async_trait;
    use serde_json::Value;

    struct PrintUsageExporter;

    #[async_trait]
    impl UsageExporter for PrintUsageExporter {
        async fn export(&self, summary: &Value) -> Result<(), ModuleError> {
            // Send to your sink here.
            println!("{summary}");
            Ok(())
        }

        async fn shutdown(&self) -> Result<(), ModuleError> {
            // Close connections, flush buffers.
            Ok(())
        }
    }

    #[tokio::main]
    async fn main() {
        let collector = Arc::new(UsageCollector::new());
        let periodic = PeriodicUsageExporter::new(
            collector,
            Arc::new(PrintUsageExporter),
            Duration::from_secs(3600),
        );
        periodic.start().await;
        // ... application runs ...
        periodic.stop().await; // calls PrintUsageExporter::shutdown()
    }
    ```

## Threshold alerts

`ThresholdAlertMiddleware` watches a `MetricsCollector` and emits [events](./event-system.md) when a module crosses a threshold. System modules install it when `sys_modules.events.enabled` is true, with thresholds from `sys_modules.events.thresholds.error_rate` (default `0.1`) and `sys_modules.events.thresholds.latency_p99_ms` (default `5000`).

| Event | Emitted when |
|---|---|
| `apcore.health.error_threshold_exceeded` | the module's error rate reaches `error_rate` |
| `apcore.health.latency_threshold_exceeded` | the module's estimated p99 latency reaches `latency_p99_ms` |
| `apcore.health.recovered` | an alerted module's error rate falls below `error_rate × 0.5` |

An alert fires once per module and does not fire again until the module has recovered, so a module hovering at the threshold does not produce an alert storm. The error rate and p99 come from the `MetricsCollector`, so `MetricsMiddleware` must be installed for alerts to fire.

## Storage

Core `MetricsCollector` storage backends and `StorageBackend` were retired in
`0.35.0`. `UsageCollector` and `ErrorHistory` keep bounded in-memory records
under `apcore/perception`; `MetricsCollector`, the Prometheus renderer, and
usage exporters live in **`apcore-kit/ops`** and own any persistence a host
needs. See the [Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/).

## See also

- [Observability](./observability.md) — tracing, logging and the config-key table
- [Error History](./error-history.md) — the Core `perception` error collector
- [System Modules](./system-modules.md) — `system.health.*` and `system.usage.*`
- [Event System](./event-system.md) — subscribing to `apcore.health.*` events
