---
description: "Collect bounded usage data in Core and report application metrics and usage through APCore Kit."
---

# Metrics and Usage

!!! info "0.35 Architecture Transition"
    Core retains `UsageCollector`, `UsageMiddleware`, and `ThresholdAlertMiddleware` under `perception`. Kit owns metrics, Prometheus rendering, and usage exporters. See the [v0.34.1 Metrics and Usage page](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/metrics-and-usage.md) for the earlier APIs and the [migration ledger](../spec/0.35-migration-ledger.md) for their disposition.

## Usage collector

Core's `UsageCollector` holds a bounded sample of call outcomes, with optional time-window limits. A sample records the module ID, whether the call failed, and its elapsed time. Query the collector for counts, error rate, and average latency. Attach `UsageMiddleware` explicitly to track observed invocations, or record samples directly. The projection types are provisional. See the [Core perception contract](../spec/0.35-core-contracts.md#6-pure-memory-perception-decoupling-contract).

=== "Python"
    ```python
    from apcore.perception import UsageCollector, UsageMiddleware

    usage = UsageCollector(max_samples=1000, window_ms=60_000)
    usage.record_call("orders.submit", is_error=False, duration_ms=12)
    assert usage.summary("orders.submit").total_calls == 1
    middleware = UsageMiddleware(usage)
    ```

=== "TypeScript"
    ```typescript
    import { UsageCollector, UsageMiddleware } from "apcore-js/perception";

    const usage = new UsageCollector({ windowMs: 60_000, maxSamplesPerModule: 1000 });
    usage.recordCall("orders.submit", { isError: false, durationMs: 12 });
    console.assert(usage.getStats("orders.submit").callCount === 1);
    const middleware = new UsageMiddleware(usage);
    ```

=== "Rust"
    ```rust
    use std::sync::Arc;

    use apcore::perception::{UsageCollector, UsageMiddleware};

    let usage = Arc::new(UsageCollector::new(60_000, None));
    usage.record_call("orders.submit", false, 12.0);
    assert_eq!(usage.get_stats("orders.submit").call_count, 1);
    let middleware = UsageMiddleware::new(usage, None);
    ```

## Threshold alerts

Core's opt-in `ThresholdAlertMiddleware` checks thresholds against a `UsageCollector` and delivers alerts through a host-supplied in-memory callback. The host owns any notifications sent outside the process. See the [Core perception contract](../spec/0.35-core-contracts.md#6-pure-memory-perception-decoupling-contract).

## Prometheus export

Use Kit Ops to collect counters and histograms and render Prometheus text. The host can serve the renderer through Kit Toolkit's HTTP listener or its own endpoint. See [Kit metrics](https://apcore-kit.apstack.org/spec/observability/#3-metrics).

## Usage export

Kit Ops exposes usage projections and periodic export to a host-supplied destination. The system usage modules are also maintained by Kit. See [usage collection and export](https://apcore-kit.apstack.org/spec/observability/#4-usage-collection-and-export) and the [usage module contract](https://apcore-kit.apstack.org/spec/system-modules/#usage-module-output-contract).

<span id="storage"></span>

## Pluggable storage backends

Core's perception collectors use bounded in-memory buffers. Use the host's telemetry and storage integrations for persistent records. See [Kit observability storage guidance](https://apcore-kit.apstack.org/spec/observability/#6-retired-surfaces) and [Core audit semantics](../spec/0.35-core-contracts.md).
