---
description: "Reference index for apcore subsystems: everyday application developer references (client, modules, governance, observability) and deep framework internals for SDK implementers."
---

<span id="feature-specifications"></span>

# Feature Reference

> Complete contract and 3-language (Python, TypeScript, Rust) reference for every apcore subsystem.

!!! tip "New to apcore?"
    This section is a **reference manual** — you do not need to read it cover to cover. Start with [Getting Started](../getting-started.md) and the task-oriented [User Guides](../guides/index.md), then come back here when you need exact API signatures, config keys, or edge-case behavior. For normative RFC 2119 rules, see the [Protocol Specification](../spec/protocol-spec.md).

<span id="specification-categories"></span>

## Part 1 — Everyday Reference (Application Developers)

The subsystems most application teams use directly.

<span id="foundational-protocols"></span>

### Core API & Modules
*Primary interfaces for defining, binding, and calling modules.*

- [APCore Client](./apcore-client.md) — The recommended unified entry point (`call`, `validate`, `stream`, `use`, `discover`).
- [Module Interface](./module-interface.md) — The module contract, behavioral annotations, lifecycle hooks, `preflight()`, and `preview()`.
- [Context Object](./context-object.md) — Per-invocation `trace_id`, `identity`, `call_chain`, `cancel_token`, and shared `data`.
- [Bindings (Decorator/YAML)](./decorator-bindings.md) — Function decorators and zero-code YAML bindings.
- [ID Normalization](./id-normalization.md) — Bare-name canonicalization and module-ID validation rules.

### Security & Governance
*Guardrails, caller identity, permissions, and human-in-the-loop approval.*

- [ACL System](./acl-system.md) — Default-deny pattern rules (`caller_id → target_id`), conditions, and audit logging.
- [Approval System](./approval-system.md) — Human-in-the-loop approval gate, sync/async resume, and `ExecutionPolicy`.
- [Identity System](./identity-system.md) — Caller representation (`id`, `type`, `roles`, `attrs`).
- [Call Chain Guard](./call-chain-guard.md) — Depth limits, circular-call detection, and repeat-frequency protection.
- [ACL-aware Capability Discovery](./capability-discovery.md) — Caller-scoped module summaries and schema lookup.

### Execution & Workflow
*How calls run, stream, execute in the background, or cancel.*

- [Core Executor](./core-executor.md) — The 11-step execution pipeline mechanics.
- [Execution Pipeline](./execution-pipeline.md) — The Step protocol, preset strategies, and custom pipeline steps.
- [Streaming Pipeline](./streaming.md) — Incremental output chunks and deep-merge completion.
- [Async Task Management](./async-tasks.md) — Background execution, concurrency limits, and pluggable `TaskStore`.
- [Cancellation Mechanism](./cancellation.md) — Cooperative cancellation via cancel tokens.

<span id="reliability-ops"></span>

### Reliability & Observability
*Tracing, metrics, redaction, structured errors, events, and runtime introspection.*

- [Observability](./observability.md) — W3C tracing, spans, sampling, exporters, and `ContextLogger`.
- [Redaction](./redaction.md) — Automatic redaction of `x-sensitive` fields and configured secret patterns.
- [Error & AI Guidance](./error-system.md) — Error codes and recovery fields (`retryable`, `user_fixable`, `ai_guidance`).
- [Metrics & Usage](./metrics-and-usage.md) — Call counters, latency histograms, Prometheus rendering, and usage tracking.
- [Error History](./error-history.md) — Recent-error aggregation for introspection.
- [Event System](./event-system.md) — Framework-wide async event bus and subscribers.
- [System Modules (system.*)](./system-modules.md) — Built-in health, manifest, usage, and runtime control modules.

---

<span id="framework-internals"></span>

## Part 2 — Framework Internals (Advanced & SDK Implementers)

*Lower-level infrastructure for custom extensions, multi-package hosting, and SDK authors.*

- [Registry System](./registry-system.md) — Discovery, registration, dependency ordering, and hot-reload draining.
- [Schema System](./schema-system.md) — JSON Schema Draft 2020-12 loading, `$ref` resolution, and validation.
- [Middleware System](./middleware-system.md) — Onion execution model, built-in middleware, and step middleware.
- [Extension Points](./extension-system.md) — Replacing discoverers, validators, ACL, and approval handlers.
- [Config Bus](./config-bus.md) — Unified multi-package YAML configuration and env-var binding.
- [Multi-Module Discovery](./multi-module-discovery.md) — Opt-in multi-class file scanning.
- [Artifact References](./artifact-references.md) — Opaque artifact metadata and bounded host reads.

---

For the high-level mental model, see [Core Concepts](../concepts.md) or [Architecture Design](../architecture.md).
