---
description: "Propagate trace context, observe settled Core outcomes, and connect host logging and telemetry."
---

# Observability

!!! info "0.35 Architecture Transition"
    Core retains trace propagation, redaction, governed audit, and opt-in in-memory perception. APCore Kit supplies host logging and metrics. The [v0.34.1 Observability page](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/observability.md) documents the earlier tracing, export, and storage APIs. See the [migration ledger](../spec/0.35-migration-ledger.md).

## Quick start

Supply an audit sink when assembling the governed executor. The sink receives redacted intent and outcome records. Use `TraceContext` to correlate calls across services. Attach a Core perception observer to collect bounded in-memory error or usage data. See [audit semantics](../spec/0.35-core-contracts.md), [Error History](./error-history.md), and [Metrics and Usage](./metrics-and-usage.md).

## Which config keys work

Kit config and the host control observability settings. Pass audit and redaction settings to Core at assembly. Configure metrics, usage export, and structured logging through the relevant Kit components. See the [Kit Configuration Specification](https://apcore-kit.apstack.org/spec/config/) and the [Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/).

## Tracing

### Tracing from configuration

Configure sampling and export in the application's telemetry SDK. A host adapter can create spans at its transport boundary, pass inbound context to Core, and inject the outgoing span ID with `TraceContext`. See [Kit tracing guidance](https://apcore-kit.apstack.org/spec/observability/#1-tracing).

### W3C trace context propagation

`TraceContext` carries a trace across process boundaries with the W3C `traceparent` / `tracestate` headers (`traceparent: 00-{trace_id}-{parent_id}-{trace_flags}`). Pass an extracted `TraceParent` to `Context.create` so the call joins the upstream trace; inject headers into outgoing requests. Behaviour, pinned by `conformance/fixtures/trace_context.json`:

- **Header names are case-insensitive** on extraction (`traceparent`, `Traceparent`, `TRACEPARENT` …); injected headers always use the lowercase names.
- **`trace_flags` is preserved**: the flags byte extracted from an inbound `traceparent` is what `inject()` emits for that trace. A root context emits `01`.
- **`tracestate` is kept in order**, capped at 32 entries; malformed entries are dropped without affecting their neighbours; an extract → inject round trip is lossless.
- **Parent ID override.** Use the explicit parent ID parameter to inject a span ID from the host's tracing SDK. The checked APIs reject a malformed override with `INVALID_PARENT_ID`.
- A context created with a valid inbound trace preserves that trace ID. An invalid or absent trace starts a new local trace. See the [trace ID format](../spec/protocol-spec.md#105-trace-id-format).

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
| Parse headers | `TraceContext.extract(headers)` | `TraceContext.extract(headers)` (plain object, `Headers` or `Map`) | `TraceContext::extract(&headers)`; `extract_context(&headers)` returns the full context | `TraceParent` or `None`/`null`; never raises |
| Build headers | `TraceContext.inject(context, parent_id=None)` | `TraceContext.inject(context, parentId?)` | `inject(&ctx)`; `inject_checked(&ctx, parent_id, trace_flags, tracestate)` | `traceparent` (+ `tracestate` when the context carries one). Bad override: Python `InvalidParentIdError` (a `ValueError`), TypeScript `Error` with `code = "INVALID_PARENT_ID"`, Rust `inject_checked` → `Err` with `ErrorCode::InvalidParentId` |
| Strict parse of one `traceparent` value | `TraceContext.from_traceparent(value)` | `TraceContext.fromTraceparent(value)` | `TraceParent::parse(value)` | `TraceParent` without `tracestate`; malformed input raises a codeless `ValueError` / `Error` (Rust: `Err` with `GENERAL_INVALID_INPUT`) |

`TraceParent` carries `version`, `trace_id`, `parent_id`, `trace_flags` and the ordered `tracestate` pairs; Rust stores `version` and `trace_flags` as `u8`, the other SDKs as two-character hex strings. Rust also has `inject_with_options`, which takes the same overrides as `inject_checked` but silently replaces a malformed `parent_id` with a fresh one — prefer `inject_checked`. All of these are synchronous and thread-safe.

## Logging

Use Kit Ops for `ContextLogger` and `ObsLoggingMiddleware`. The host chooses the logger output, and structured invocation logs can use Core's redacted context data. See [Kit structured logging](https://apcore-kit.apstack.org/spec/observability/#2-structured-logging) and [Core redaction](./redaction.md).
