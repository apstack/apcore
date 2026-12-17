---
description: "Correlate Core invocations across services and log settled results with schema-driven redaction."
---

# Cookbook — Tracing and Redacted Logs

Connect the application's tracing provider at the host boundary. Pass the
incoming W3C trace context into Core, mark confidential schema fields, and
attach Kit's logging observer to the client. See [Observability](../features/observability.md)
and [Redaction](../features/redaction.md).

## 1. Configure redaction and tracing

Extract the incoming trace headers and pass the resulting parent to
`Context.create`. Configure span sampling and export in the host's
telemetry SDK. The [trace propagation examples](../features/observability.md#w3c-trace-context-propagation)
show how to extract and inject the headers in each language.

Mark fields such as credentials with `x-sensitive: true` in the module's
schema. For additional field-name or value rules, use
[configured redaction](../features/redaction.md#configured-rules-obsredaction)
and pass those rules into Core at assembly.

## 2. Mark sensitive fields and wire the logger

Register a `LoggingObserver` from Kit Ops on the Core client. These examples
install the observer on an in-memory client before registering modules.

=== "Python"

    ```python
    from apcore import APCore
    from apcore_kit.ops import ContextLogger, LoggingObserver

    client = APCore()
    client.add_outcome_observer(LoggingObserver(ContextLogger(name="user-service")))
    ```

=== "TypeScript"

    ```typescript
    import { APCore } from "apcore-js";
    import { LoggingObserver } from "apcore-kit/ops";

    const client = new APCore();
    client.addOutcomeObserver(new LoggingObserver());
    ```

=== "Rust"

    ```rust
    use apcore::APCore;
    use apcore_kit::ops::{ContextLogger, LoggingObserver};
    use std::sync::Arc;

    fn main() {
        let client = APCore::in_memory();
        client.add_outcome_observer(Arc::new(LoggingObserver::new(ContextLogger::named("user-service"))));
    }
    ```

## 3. What the log shows

The observer receives the settled invocation's redacted snapshot. Use the
module ID, trace ID, attempt ID, and error code to correlate log entries.
For audit intent and acknowledgement, supply an [audit sink](../spec/0.35-core-contracts.md#31-auditrecord-and-auditsink-protocol).

## 4. Pitfalls

Keep credentials out of free-form log messages and log only approved fields
from the redacted snapshot. If an outbound call starts an unrelated trace,
check that the host extracted the inbound trace and injected it into the
outgoing headers.

## 5. Testing redaction

Invoke a module with a distinctive test value in an `x-sensitive` property.
Capture the host log and assert that it contains the redaction marker and
omits the original value. Confirm that the module itself still receives the
original input. See the [redaction API examples](../features/redaction.md#redactionconfig-api)
for direct tests of field and value rules.

## See also

- [Typed Execution Hooks](../features/middleware-system.md#outcome-observers)
- [Metrics and Usage](../features/metrics-and-usage.md)
- [Kit Observability](https://apcore-kit.apstack.org/spec/observability/)
