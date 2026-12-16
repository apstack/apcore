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

- [APCore Client](./apcore-client.md) — The recommended unified entry point (`call`, `validate`, `stream`, `register`, `@client.module`).
- [Module Interface](./module-interface.md) — The module contract, behavioral annotations, lifecycle hooks, `preflight()`, and `preview()`.
- [Context Object](./context-object.md) — Per-invocation `trace_id`, `identity`, `call_chain`, `cancel_token`, and shared `data`.
- [Bindings (Decorator/YAML)](./decorator-bindings.md) — Function decorators and zero-code YAML bindings.
- [ID Normalization](./id-normalization.md) — Bare-name canonicalization and module-ID validation rules.

### Security & Governance
*Guardrails, caller identity, permissions, and human-in-the-loop approval.*

- [Governance, Entries & Outcomes](./governance-and-entries.md) — Two-phase `Authorizer`, two-phase `AuditSink`, `BoundEntry` / `EntryScope`, `InvocationOutcome`, `CallBudget`, and `InputResume`.
- [Approval System](./approval-system.md) — Human-in-the-loop approval gate, snapshot-bound single-use resume, and `ExecutionPolicy`.
- [Identity System](./identity-system.md) — Caller representation (`id`, `type`, `roles`, `attrs`) and trusted delegation.
- [Call Chain Guard](./call-chain-guard.md) — Depth limits, circular-call detection, and repeat-frequency protection.
- [ACL-aware Capability Discovery](./capability-discovery.md) — Caller-scoped module summaries and schema lookup.
- [ACL System (APCore Kit)](./acl-system.md) — Official YAML rule engine (`caller_id → target_id`) migrated to `apcore-kit/config`.

### Execution & Workflow
*How calls run, stream, execute in the background, or cancel.*

- [Core Executor](./core-executor.md) — The fixed 11-step governed PEP pipeline mechanics.
- [Execution Pipeline](./execution-pipeline.md) — Fixed step order, `validate()` preflight, streaming admission, and `PipelineTrace`.
- [Typed Execution Hooks](./middleware-system.md) — `Normalizer`, `AdmissionGuard`, `ResourceFactory`, `UnitOfWorkFactory`, and read-only `Observer`s (replaces legacy middleware).
- [Streaming Pipeline](./streaming.md) — Incremental output chunks and deep-merge completion.
- [Cancellation Mechanism](./cancellation.md) — Cooperative cancellation via `CancelToken` and `CancelReason`.

<span id="reliability-ops"></span>

### Reliability & Observability
*Tracing, metrics, redaction, structured errors, events, and runtime introspection.*

- [Observability](./observability.md) — W3C `trace_id` propagation and Core-to-host telemetry boundaries.
- [Redaction](./redaction.md) — Automatic redaction of `x-sensitive` fields and canonical sensitive key patterns.
- [Error & AI Guidance](./error-system.md) — Error codes, `ErrorCodeRegistry`, and recovery fields (`retryable`, `user_fixable`, `ai_guidance`).
- [Metrics & Usage](./metrics-and-usage.md) — Opt-in pure-memory `UsageCollector` / `UsageObserver` and `ThresholdAlertObserver`.
- [Error History](./error-history.md) — Bounded in-memory `ErrorHistory` / `ErrorHistoryObserver` for agent introspection.

---

<span id="framework-internals"></span>

## Part 2 — Framework Internals (Advanced & SDK Implementers)

*Lower-level infrastructure for custom extensions, multi-package hosting, and SDK authors.*

- [Registry System](./registry-system.md) — Explicit in-memory registration, version slots, monotonic generations, and conditional `commit_replace()`.
- [Schema System](./schema-system.md) — JSON Schema Draft 2020-12 in-memory validation, `InMemoryRefResolver`, `to_strict_schema()`, and `SchemaExporter`.
- [Extension Points](./extension-system.md) — Direct typed Core interfaces and retirement map for `ExtensionManager`.
- [Artifact References](./artifact-references.md) — Opaque artifact metadata and bounded host reads.

## Part 3 — Migrated to APCore Kit (Transition References)

*Host-level subsystems moved out of pure-memory Core into [`apcore-kit`](https://apcore-kit.apstack.org/) in `0.35.0`.*

- [Config Bus](./config-bus.md) — `apcore-kit/config` YAML/ENV configuration bus.
- [ACL System](./acl-system.md) — `apcore-kit/config` YAML ACL rule engine implementing Core's `Authorizer`.
- [Async Task Management](./async-tasks.md) — `apcore-kit/runtime` background execution and `TaskStore`.
- [Event System](./event-system.md) — `apcore-kit/runtime` in-memory `EventEmitter` (Core uses `Observer`).
- [System Modules (system.*)](./system-modules.md) — `apcore-kit/ops` health, manifest, usage, and control modules.
- [Multi-Module Discovery](./multi-module-discovery.md) — `apcore-kit/toolkit` filesystem discovery and bindings.

---

For the high-level mental model, see [Core Concepts](../concepts.md) or [Architecture Design](../architecture.md).
