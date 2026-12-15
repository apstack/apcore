---
description: "Observability overview: config-driven and programmatic tracing, sampling, span exporters and processors, W3C trace context propagation, and the ContextLogger."
---

# Observability

!!! info "0.35 Architecture Transition"
    This page documents historical `0.34.x` behavior. In `apcore 0.35.0`, W3C `trace_id` propagation and `x-sensitive` redaction stay in **Core** alongside the unified `AuditSink` contract. `ContextLogger` migrates to **`apcore-kit/ops`**. Core Python and Rust no longer ship the historical OTLP exporter. Hosts can use standard OpenTelemetry SDKs or supply an `AuditSink`. See [0.35 Core Contracts §3](../spec/0.35-core-contracts.md#3-p0-2-unified-audit-contract-and-real-side-effect-failure-semantics) and the [0.35 Migration Ledger](../spec/0.35-migration-ledger.md).

> **Normative spec:** [Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/) for logging, metrics, and usage export; Core [protocol-spec §10.5](../spec/protocol-spec.md#105-trace-id-format) and [§10.6](../spec/protocol-spec.md#106-sensitive-data-redaction) for trace IDs and `x-sensitive` redaction. This page describes the historical `0.34.x` implementation.

apcore instruments module calls through ordinary middleware, so observability plugs into the same [middleware pipeline](./middleware-system.md) as everything else. Each concern has one page:

| Concern | Main types | Page |
|---|---|---|
| Tracing — spans, sampling, exporters, processors, W3C propagation | `TracingMiddleware`, `BatchSpanProcessor`, `TraceContext` | this page |
| Structured logging | `ContextLogger`, `ObsLoggingMiddleware` | this page |
| Metrics, usage analytics, Prometheus text, storage backends | `MetricsCollector`, `UsageCollector`, Prometheus renderer, `StorageBackend` | [Metrics and Usage](./metrics-and-usage.md) |
| Recent-error tracking and fingerprints | `ErrorHistory`, `ErrorHistoryMiddleware` | [Error History](./error-history.md) |
| Secret redaction in logs and captured I/O | `x-sensitive`, `obs.redaction.*`, `RedactionConfig` | [Redaction](./redaction.md) |

## Which config keys work

Only the keys below touch observability. The authoritative per-key status is `conformance/config_key_consumers.json`; every other spelling is undeclared and is rejected under `_config.strict`.

| Key | Status | Effect |
|---|---|---|
| `observability.tracing.enabled` | historical | `0.34.x` installed a `TracingMiddleware`; `0.35.0` hosts supply tracing |
| `observability.tracing.strategy` | live | `full` (default) · `proportional` · `error_first` · `off` |
| `observability.tracing.sampling_rate` | live | Probability used by `proportional` and `error_first` (default `1.0`) |
| `observability.tracing.exporter` | live | `stdout` (default) · `otlp` · `jaeger` |
| `observability.tracing.otlp_endpoint` | live | OTLP target; only valid with `exporter: otlp` |
| `obs.redaction.sensitive_keys` · `regex_patterns` · `replacement` · `max_regex_scan_length` | live | See [Redaction](./redaction.md#configured-rules-obsredaction) |
| `sys_modules.error_history.max_entries_per_module` · `max_total_entries` | live | Limits of the auto-created `ErrorHistory` ([Error History](./error-history.md#configuration)) |
| `sys_modules.events.thresholds.error_rate` · `latency_p99_ms` | live | Alert thresholds of `PlatformNotifyMiddleware` ([Metrics and Usage](./metrics-and-usage.md#threshold-alerts)) |
| `observability.metrics.enabled` · `observability.metrics.exporter` | **inert** | Read by nothing; deprecated ([§9.2.4](../spec/protocol-spec.md#924-deprecated-configuration-keys)). Metrics come from a `MetricsCollector` you construct. |
| `logging.level` · `logging.format` | **inert** | Withdrawn ([§9.2.4](../spec/protocol-spec.md#924-deprecated-configuration-keys)). Pass level and format to `ContextLogger` directly. |
| `sys_modules.usage.retention_hours` · `sys_modules.usage.bucketing_strategy` | live | Configures retention hours and hourly bucketing on the system-modules `UsageCollector` ([Metrics and Usage](./metrics-and-usage.md#usage-collector)). |

Keys that do not exist and are often guessed: a top-level `tracing:` block, `observability.prometheus.*`, `observability.health.*`, `observability.redaction.*`, `obs.otel.*`.

## Quick start

This legacy configuration shape applies to older SDK releases:

```yaml
# apcore.yaml
apcore:
  version: "1.0.0"

observability:
  tracing:
    enabled: true
    strategy: proportional
    sampling_rate: 0.1
    exporter: otlp
    otlp_endpoint: "http://otel-collector:4318/v1/traces"
```

For Rust 0.35, supply tracing middleware or an OpenTelemetry integration through the host. The Core client assembles in memory.

Core 0.35 does not assemble tracing, metrics or logging middleware itself. Attach
host layers explicitly: use standard OpenTelemetry SDKs (or a host `AuditSink`) for
tracing, and **`apcore-kit/ops`** for `MetricsCollector`, `MetricsMiddleware`,
`ContextLogger` and `ObsLoggingMiddleware`. See the
[Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/).

## Tracing

Core `0.35.0` keeps W3C `trace_id` propagation and `x-sensitive` redaction, and
exposes the unified `AuditSink` contract. The historical OTLP exporter,
`TracingMiddleware`, sampling strategies and batch span processor were retired;
hosts use a standard OpenTelemetry SDK or an `AuditSink`. See
[0.35 Core Contracts §3](../spec/0.35-core-contracts.md#3-p0-2-unified-audit-contract-and-real-side-effect-failure-semantics).

### W3C trace context propagation

`TraceContext` carries a trace across process boundaries with the W3C `traceparent` / `tracestate` headers (`traceparent: 00-{trace_id}-{parent_id}-{trace_flags}`). Pass an extracted `TraceParent` to `Context.create` so the call joins the upstream trace; inject headers into outgoing requests. Behaviour, pinned by `conformance/fixtures/trace_context.json`:

- **Header names are case-insensitive** on extraction (`traceparent`, `Traceparent`, `TRACEPARENT` …); injected headers always use the lowercase names.
- **`trace_flags` is preserved**: the flags byte extracted from an inbound `traceparent` is what `inject()` emits for that trace. A root context emits `01`.
- **`tracestate` is kept in order**, capped at 32 entries; malformed entries are dropped without affecting their neighbours; an extract → inject round trip is lossless.
- **`parent_id` override**: `inject()` accepts an explicit 16-lowercase-hex parent ID for callers that manage their own spans. A malformed override fails with `INVALID_PARENT_ID`. Without an override, it uses the active local span ID or generates a fresh ID when there is no active span.
- The first local span exports the incoming parent ID when `Context.create` accepts the incoming trace. An invalid or absent trace starts a new local trace. The all-zeros trace ID is invalid in W3C Trace Context, and APCore also reserves the all-f trace ID ([§10.5](../spec/protocol-spec.md#105-trace-id-format)).

=== "Python"
    ```python
    from apcore import Context, InvalidParentIdError, TraceContext

    incoming = {
        "Traceparent": "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00",
        "TRACESTATE": "vendor1=opaque1,vendor2=opaque2",
    }
    trace_parent = TraceContext.extract(incoming)
    assert trace_parent is not None and trace_parent.trace_flags == "00"

    context = Context.create(trace_parent=trace_parent)

    headers = TraceContext.inject(context)
    # {"traceparent": "00-4bf92f3577b34da6a3ce929d0e0e4736-<new parent>-00",
    #  "tracestate": "vendor1=opaque1,vendor2=opaque2"}

    headers = TraceContext.inject(context, parent_id="aaaaaaaaaaaaaaaa")
    assert headers["traceparent"].split("-")[2] == "aaaaaaaaaaaaaaaa"

    try:
        TraceContext.inject(context, parent_id="ZZZZ")
    except InvalidParentIdError as exc:
        assert exc.code == "INVALID_PARENT_ID"
    ```

=== "TypeScript"
    ```typescript
    import { Context, TraceContext } from "apcore-js";

    const incoming: Record<string, string> = {
      Traceparent: "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00",
      TRACESTATE: "vendor1=opaque1,vendor2=opaque2",
    };
    const traceParent = TraceContext.extract(incoming);
    if (traceParent === null || traceParent.traceFlags !== "00") throw new Error("unexpected");

    const context = Context.create(null, traceParent);

    let headers = TraceContext.inject(context);
    // { traceparent: "00-4bf92f3577b34da6a3ce929d0e0e4736-<new parent>-00",
    //   tracestate: "vendor1=opaque1,vendor2=opaque2" }

    headers = TraceContext.inject(context, "aaaaaaaaaaaaaaaa");
    console.assert(headers.traceparent.split("-")[2] === "aaaaaaaaaaaaaaaa");

    try {
      TraceContext.inject(context, "ZZZZ");
    } catch (err) {
      console.assert((err as { code?: string }).code === "INVALID_PARENT_ID");
    }
    ```

=== "Rust"
    ```rust
    use std::collections::HashMap;

    use apcore::context::Context;
    use apcore::errors::ErrorCode;
    use apcore::TraceContext;
    use serde_json::Value;

    fn main() {
        let mut incoming: HashMap<String, String> = HashMap::new();
        incoming.insert(
            "Traceparent".into(),
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00".into(),
        );
        incoming.insert("TRACESTATE".into(), "vendor1=opaque1,vendor2=opaque2".into());

        // `extract_context` parses traceparent AND tracestate; `extract` parses traceparent only.
        let trace_parent = TraceContext::extract_context(&incoming).expect("valid header").traceparent;
        assert_eq!(trace_parent.trace_flags, 0x00);

        let context: Context<Value> = Context::create(None, Some(trace_parent), None, None, Value::Null, None);

        let headers = TraceContext::inject(&context);
        assert_eq!(headers["tracestate"], "vendor1=opaque1,vendor2=opaque2");

        let headers = TraceContext::inject_checked(&context, Some("aaaaaaaaaaaaaaaa"), None, None).unwrap();
        assert_eq!(headers["traceparent"].split('-').nth(2), Some("aaaaaaaaaaaaaaaa"));

        let err = TraceContext::inject_checked(&context, Some("ZZZZ"), None, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidParentId);
    }
    ```

#### TraceContext API

| Operation | Python | TypeScript | Rust | Result / errors |
|---|---|---|---|---|
| Parse headers | `TraceContext.extract(headers)` | `TraceContext.extract(headers)` (plain object, `Headers` or `Map`) | `TraceContext::extract(&headers)`; `extract_context(&headers)` also fills `tracestate` | `TraceParent` or `None`/`null`; never raises |
| Build headers | `TraceContext.inject(context, parent_id=None)` | `TraceContext.inject(context, parentId?)` | `inject(&ctx)`; `inject_checked(&ctx, parent_id, trace_flags, tracestate)` | `traceparent` (+ `tracestate` when the context carries one). Bad override: Python `InvalidParentIdError` (a `ValueError`), TypeScript `Error` with `code = "INVALID_PARENT_ID"`, Rust `inject_checked` → `Err` with `ErrorCode::InvalidParentId` |
| Strict parse of one `traceparent` value | `TraceContext.from_traceparent(value)` | `TraceContext.fromTraceparent(value)` | `TraceParent::parse(value)` | `TraceParent` without `tracestate`; malformed input raises a codeless `ValueError` / `Error` (Rust: `Err` with `GENERAL_INVALID_INPUT`) |

`TraceParent` carries `version`, `trace_id`, `parent_id`, `trace_flags` and the ordered `tracestate` pairs; Rust stores `version` and `trace_flags` as `u8`, the other SDKs as two-character hex strings. Rust also has `inject_with_options`, which takes the same overrides as `inject_checked` but silently replaces a malformed `parent_id` with a fresh one — prefer `inject_checked`. All of these are synchronous and thread-safe.

## Logging

`ContextLogger` and `ObsLoggingMiddleware` moved to **`apcore-kit/ops`** in
`0.35.0`. Core exposes observer callbacks; hosts compose the Kit logger and
middleware when they need structured, correlation-aware logs. See the
[Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/).

## SDK notes

Core no longer ships an OTLP exporter in any SDK. Hosts supply tracing through a
standard OpenTelemetry SDK, and attach Kit `ops` middleware through the ordinary
`use` / `use_middleware` seam.

## See also

- [Metrics and Usage](./metrics-and-usage.md) · [Error History](./error-history.md) · [Redaction](./redaction.md)
- [Middleware System](./middleware-system.md) — hook semantics and priorities
- [Context Object](./context-object.md) — `trace_id`, `call_chain`, `data`
- [Event System](./event-system.md) — `apcore.health.*` alert events
- [Observability cookbook](../guides/cookbook-observability.md)
