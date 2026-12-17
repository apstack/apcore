---
description: "Transition reference: EventEmitter migrated to apcore-kit/runtime; Core 0.35 exposes read-only Observer hooks."
---

# Event System (Migrated to APCore Kit)

!!! info "0.35 Architecture Transition"
    In `apcore 0.35.0`, `EventEmitter` and `ApCoreEvent` moved to **`apcore-kit/runtime`** (in-memory delivery only; historical `file` and `webhook` subscriber factories are retired). Core exposes read-only **`Observer`** callbacks at Step 11. For the retired `0.34.1` Core implementation, see the [v0.34.1 Event System page](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/event-system.md). See [0.35 Migration Ledger](../spec/0.35-migration-ledger.md).

<span id="module-lifecycle-events"></span>
<span id="subscriber-factories"></span>

## Ownership Split

| Concern | Owner in `0.35` | Reference |
|---|---|---|
| Settled invocation telemetry (`Observer`, `ObserverRegistry`, `ObservationEvent`) and pure-memory perception (`ErrorHistory`, `UsageCollector`, `ThresholdAlertObserver`) | **`apcore` (Core)** | [Typed Execution Hooks](./middleware-system.md#outcome-observers) · [Error History](./error-history.md) · [Metrics & Usage](./metrics-and-usage.md) |
| In-memory framework `EventEmitter` (`ApCoreEvent`, `EventSubscriber`, lifecycle event fan-out) | **`apcore-kit/runtime`** | [APCore Kit Runtime Docs](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/) |
| External delivery (webhooks, queues, file sinks) | **Host application** | Supply host-owned subscribers or attach an `AuditSink` / `Observer` bridge |
